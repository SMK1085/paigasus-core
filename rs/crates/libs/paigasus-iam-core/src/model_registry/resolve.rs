// SPDX-License-Identifier: Apache-2.0

//! The resolved set (spec section 5.1a): which models a caller can use, by name.

use std::collections::{BTreeMap, HashMap, HashSet};

use uuid::Uuid;

use super::{CallerScope, Grantee, OwnerScope, RecordState, RouteCredential, RouteModel, RouteSet};

/// A model with its credential. A disabled model stays in the set so that it shadows the lower
/// levels (C23). The consumer lists only active models and treats a disabled hit as not found.
#[derive(Clone, Copy, Debug)]
pub struct Resolved<'a> {
    pub model: &'a RouteModel,
    pub credential: &'a RouteCredential,
}

impl Resolved<'_> {
    /// True when the model is active.
    pub fn is_active(&self) -> bool {
        self.model.state == RecordState::Active
    }
}

/// The models that `caller` can use, by model name.
///
/// The lowest level goes in first, so a higher level overwrites a name clash (C23):
/// - Org caller: the org models.
/// - Team `t`: the org models granted to `t`, then the models of `t`.
/// - Project `p`: the org models granted to `p`, then the models of the team of `p` that are
///   granted to `p`, then the models of `p`.
///
/// A grant to a team does not reach the projects of the team (C22). A model with no credential in the set,
/// or with a credential of another owner scope, is left out, and its name is not served from a
/// lower level (fail closed, C21).
pub fn resolve(set: &RouteSet, caller: CallerScope) -> BTreeMap<&str, Resolved<'_>> {
    // Both indexes are built one time, so the cost does not grow as models times grants.
    let grantee = match caller {
        CallerScope::Org => None,
        CallerScope::Team(t) => Some(Grantee::Team(t)),
        CallerScope::Project(p) => Some(Grantee::Project(p)),
    };
    let granted: HashSet<Uuid> = set.grants.iter().filter(|g| Some(g.grantee) == grantee).map(|g| g.model_id).collect();
    let mut credentials = HashMap::with_capacity(set.credentials.len());
    for credential in &set.credentials {
        // On a duplicate id, the first credential stays.
        credentials.entry(credential.id).or_insert(credential);
    }

    let mut out = BTreeMap::new();
    let mut add_level = |keep: &dyn Fn(&RouteModel) -> bool| add(&mut out, set, &credentials, keep);
    match caller {
        CallerScope::Org => add_level(&|m| m.owner == OwnerScope::Org),
        CallerScope::Team(t) => {
            add_level(&|m| m.owner == OwnerScope::Org && granted.contains(&m.id));
            add_level(&|m| m.owner == OwnerScope::Team(t));
        }
        CallerScope::Project(p) => {
            add_level(&|m| m.owner == OwnerScope::Org && granted.contains(&m.id));
            if let Some(team) = set.project_teams.get(&p) {
                add_level(&|m| m.owner == OwnerScope::Team(*team) && granted.contains(&m.id));
            }
            add_level(&|m| m.owner == OwnerScope::Project(p));
        }
    }
    out
}

fn add<'a>(out: &mut BTreeMap<&'a str, Resolved<'a>>, set: &'a RouteSet, credentials: &HashMap<Uuid, &'a RouteCredential>, keep: &dyn Fn(&RouteModel) -> bool) {
    for model in set.models.iter().filter(|m| keep(m)) {
        // Fail closed: a missing credential, or one with another owner scope, leaves the model
        // out. The name is not served from a lower level either.
        match credentials.get(&model.credential_id) {
            Some(&credential) if credential.owner == model.owner => {
                out.insert(model.name.as_str(), Resolved { model, credential });
            }
            _ => {
                out.remove(model.name.as_str());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::model_registry::{ModelProvider, Prices, RecordState, RouteGrant};

    struct Fx {
        t: Uuid,
        p: Uuid,
        t2: Uuid,
        p2: Uuid,
        set: RouteSet,
    }

    fn fx() -> Fx {
        let (org, t, p, t2, p2) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(4), Uuid::from_u128(5));
        Fx {
            t,
            p,
            t2,
            p2,
            set: RouteSet {
                org,
                credentials: vec![],
                models: vec![],
                grants: vec![],
                project_teams: HashMap::from([(p, t), (p2, t2)]),
                scope_names: Default::default(),
            },
        }
    }

    impl Fx {
        /// Add a credential and a model of one owner. Return the model id.
        fn model(&mut self, owner: OwnerScope, name: &str) -> Uuid {
            let n = self.set.models.len() as u128 + 100;
            let cred = Uuid::from_u128(n + 1000);
            self.set.credentials.push(RouteCredential {
                id: cred,
                owner,
                provider: ModelProvider::OpenAi,
                base_url: None,
                state: RecordState::Active,
                generation: 1,
            });
            let id = Uuid::from_u128(n);
            self.set.models.push(RouteModel {
                id,
                owner,
                name: name.to_owned(),
                vendor_model: name.to_owned(),
                credential_id: cred,
                state: RecordState::Active,
                max_output_tokens: 10,
                context_window_tokens: 100,
                prices: Prices::default(),
                api_support: None,
                ask_stream_usage: false,
                created_at: Utc::now(),
            });
            id
        }
        fn grant(&mut self, model_id: Uuid, grantee: Grantee) {
            self.set.grants.push(RouteGrant { model_id, grantee });
        }
        fn keys(&self, caller: CallerScope) -> Vec<&str> {
            resolve(&self.set, caller).keys().copied().collect()
        }
    }

    #[test]
    fn an_org_caller_gets_only_org_models() {
        let mut f = fx();
        f.model(OwnerScope::Org, "a");
        f.model(OwnerScope::Org, "b");
        f.model(OwnerScope::Team(f.t), "c");
        f.model(OwnerScope::Project(f.p), "d");
        assert_eq!(f.keys(CallerScope::Org), ["a", "b"]);
    }

    #[test]
    fn a_team_caller_gets_its_own_models_and_org_models_granted_to_it() {
        let mut f = fx();
        let a = f.model(OwnerScope::Org, "a");
        f.model(OwnerScope::Org, "b");
        f.model(OwnerScope::Team(f.t), "c");
        f.model(OwnerScope::Team(f.t2), "x");
        f.model(OwnerScope::Project(f.p), "d");
        f.grant(a, Grantee::Team(f.t));
        assert_eq!(f.keys(CallerScope::Team(f.t)), ["a", "c"]);
    }

    #[test]
    fn a_project_caller_gets_own_then_team_then_org_grants() {
        let mut f = fx();
        let a = f.model(OwnerScope::Org, "a");
        f.model(OwnerScope::Org, "b");
        let c = f.model(OwnerScope::Team(f.t), "c");
        f.model(OwnerScope::Team(f.t), "e");
        f.model(OwnerScope::Project(f.p), "d");
        f.model(OwnerScope::Project(f.p2), "z");
        f.grant(a, Grantee::Project(f.p));
        f.grant(c, Grantee::Project(f.p));
        assert_eq!(f.keys(CallerScope::Project(f.p)), ["a", "c", "d"]);
    }

    #[test]
    fn a_grant_to_a_team_does_not_reach_its_projects() {
        let mut f = fx();
        let a = f.model(OwnerScope::Org, "a");
        let c = f.model(OwnerScope::Team(f.t), "c");
        f.grant(a, Grantee::Team(f.t));
        f.grant(c, Grantee::Team(f.t));
        assert!(f.keys(CallerScope::Project(f.p)).is_empty());
        // The team itself still sees the org model.
        assert_eq!(f.keys(CallerScope::Team(f.t)), ["a", "c"]);
    }

    #[test]
    fn a_team_model_granted_to_a_project_of_another_team_is_ignored() {
        let mut f = fx();
        let c = f.model(OwnerScope::Team(f.t2), "c");
        f.grant(c, Grantee::Project(f.p));
        assert!(f.keys(CallerScope::Project(f.p)).is_empty());
        // The grant does work for the project of the owning team.
        f.grant(c, Grantee::Project(f.p2));
        assert_eq!(f.keys(CallerScope::Project(f.p2)), ["c"]);
    }

    #[test]
    fn a_project_without_a_team_gets_no_team_models() {
        let mut f = fx();
        let c = f.model(OwnerScope::Team(f.t), "c");
        let unknown = Uuid::from_u128(99);
        f.grant(c, Grantee::Project(unknown));
        assert!(f.keys(CallerScope::Project(unknown)).is_empty());
    }

    #[test]
    fn the_own_level_wins_a_name_clash() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        f.model(OwnerScope::Team(f.t), "gpt-4o");
        f.grant(org_m, Grantee::Team(f.t));
        let r = resolve(&f.set, CallerScope::Team(f.t));
        assert_eq!(r["gpt-4o"].model.owner, OwnerScope::Team(f.t));
        assert_eq!(r["gpt-4o"].credential.owner, OwnerScope::Team(f.t));
    }

    #[test]
    fn a_project_model_wins_over_a_team_grant_and_a_team_grant_wins_over_an_org_grant() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        let team_m = f.model(OwnerScope::Team(f.t), "gpt-4o");
        f.grant(org_m, Grantee::Project(f.p));
        f.grant(team_m, Grantee::Project(f.p));
        let r = resolve(&f.set, CallerScope::Project(f.p));
        assert_eq!(r["gpt-4o"].model.owner, OwnerScope::Team(f.t));
        f.model(OwnerScope::Project(f.p), "gpt-4o");
        let r = resolve(&f.set, CallerScope::Project(f.p));
        assert_eq!(r["gpt-4o"].model.owner, OwnerScope::Project(f.p));
    }

    #[test]
    fn a_granted_org_model_resolves_to_the_org_credential() {
        let mut f = fx();
        let a = f.model(OwnerScope::Org, "a");
        f.grant(a, Grantee::Project(f.p));
        let r = resolve(&f.set, CallerScope::Project(f.p));
        assert_eq!(r["a"].credential.owner, OwnerScope::Org);
    }

    #[test]
    fn a_model_without_a_credential_is_left_out() {
        let mut f = fx();
        f.model(OwnerScope::Org, "a");
        f.model(OwnerScope::Org, "b");
        f.set.credentials.retain(|c| c.id != f.set.models[0].credential_id);
        assert_eq!(f.keys(CallerScope::Org), ["b"]);
    }

    #[test]
    fn a_grant_of_another_grantee_does_not_leak() {
        let mut f = fx();
        let a = f.model(OwnerScope::Org, "a");
        f.grant(a, Grantee::Team(f.t2));
        f.grant(a, Grantee::Project(f.p2));
        assert!(f.keys(CallerScope::Team(f.t)).is_empty());
        assert!(f.keys(CallerScope::Project(f.p)).is_empty());
    }

    #[test]
    fn the_first_credential_wins_when_two_have_the_same_id() {
        let mut f = fx();
        f.model(OwnerScope::Org, "a");
        let mut second = f.set.credentials[0].clone();
        second.generation = 2;
        f.set.credentials.push(second);
        assert_eq!(resolve(&f.set, CallerScope::Org)["a"].credential.generation, 1);
    }

    fn set_state(f: &mut Fx, id: Uuid, state: RecordState) {
        f.set.models.iter_mut().find(|m| m.id == id).unwrap().state = state;
    }

    #[test]
    fn a_disabled_team_model_hides_a_granted_org_model_of_the_same_name() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        let team_m = f.model(OwnerScope::Team(f.t), "gpt-4o");
        f.grant(org_m, Grantee::Team(f.t));
        set_state(&mut f, team_m, RecordState::Disabled);
        let r = resolve(&f.set, CallerScope::Team(f.t));
        assert_eq!(r["gpt-4o"].model.owner, OwnerScope::Team(f.t));
        assert_eq!(r["gpt-4o"].model.state, RecordState::Disabled);
        assert!(!r["gpt-4o"].is_active());
    }

    #[test]
    fn a_disabled_project_model_hides_team_and_org_models_of_the_same_name() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        let team_m = f.model(OwnerScope::Team(f.t), "gpt-4o");
        let proj_m = f.model(OwnerScope::Project(f.p), "gpt-4o");
        f.grant(org_m, Grantee::Project(f.p));
        f.grant(team_m, Grantee::Project(f.p));
        set_state(&mut f, proj_m, RecordState::Disabled);
        let r = resolve(&f.set, CallerScope::Project(f.p));
        assert_eq!(r["gpt-4o"].model.owner, OwnerScope::Project(f.p));
        assert!(!r["gpt-4o"].is_active());
    }

    #[test]
    fn is_active_is_true_for_an_active_model() {
        let mut f = fx();
        f.model(OwnerScope::Org, "a");
        assert!(resolve(&f.set, CallerScope::Org)["a"].is_active());
    }

    #[test]
    fn a_model_whose_credential_has_another_owner_is_left_out_and_still_shadows() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        let team_m = f.model(OwnerScope::Team(f.t), "gpt-4o");
        f.grant(org_m, Grantee::Team(f.t));
        let cred = f.set.models.iter().find(|m| m.id == team_m).unwrap().credential_id;
        f.set.credentials.iter_mut().find(|c| c.id == cred).unwrap().owner = OwnerScope::Org;
        // Fail closed: the name is not served from the lower level either.
        assert!(f.keys(CallerScope::Team(f.t)).is_empty());
    }

    #[test]
    fn a_team_model_without_a_credential_hides_a_granted_org_model_of_the_same_name() {
        let mut f = fx();
        let org_m = f.model(OwnerScope::Org, "gpt-4o");
        let team_m = f.model(OwnerScope::Team(f.t), "gpt-4o");
        f.grant(org_m, Grantee::Team(f.t));
        let cred = f.set.models.iter().find(|m| m.id == team_m).unwrap().credential_id;
        f.set.credentials.retain(|c| c.id != cred);
        assert!(f.keys(CallerScope::Team(f.t)).is_empty());
    }

    /// IAM runs `resolve()` on every route read, so the set can be large. The test does not
    /// assert a time.
    #[test]
    fn a_large_set_resolves_without_a_scan_for_each_model() {
        const MODELS: u128 = 15_000;
        const CREDENTIALS: u128 = 3_000;
        let mut f = fx();
        let p = f.p;
        for n in 0..CREDENTIALS {
            f.set.credentials.push(RouteCredential {
                id: Uuid::from_u128(1_000_000 + n),
                owner: OwnerScope::Org,
                provider: ModelProvider::OpenAi,
                base_url: None,
                state: RecordState::Active,
                generation: 1,
            });
        }
        for n in 0..MODELS {
            let id = Uuid::from_u128(100 + n);
            f.set.models.push(RouteModel {
                id,
                owner: OwnerScope::Org,
                name: format!("m{n}"),
                vendor_model: format!("m{n}"),
                credential_id: Uuid::from_u128(1_000_000 + n % CREDENTIALS),
                state: RecordState::Active,
                max_output_tokens: 10,
                context_window_tokens: 100,
                prices: Prices::default(),
                api_support: None,
                ask_stream_usage: false,
                created_at: Utc::now(),
            });
            f.grant(id, Grantee::Project(p));
        }
        let r = resolve(&f.set, CallerScope::Project(p));
        assert_eq!(r.len() as u128, MODELS);
        assert!(r.values().all(|v| v.credential.id == v.model.credential_id));
    }
}
