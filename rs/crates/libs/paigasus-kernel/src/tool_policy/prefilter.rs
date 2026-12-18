// SPDX-License-Identifier: Apache-2.0
//! The per-(scope, key) prefilter of the generated grant rules (SMA-917).
//!
//! Cedar evaluates every policy of a set for every decision. A tenant with many grants has many
//! `grant/` forbids, and for one request at most a few of them can hold. A rule that passed the
//! structural check of `grant_shape` (a "shaped" rule) reads only `context.request.scope` or
//! `context.request.key` in its `when`, and only `action` in its `unless`. So for one
//! (scope, key), a shaped rule whose `when` is false is not satisfied for any action, any input
//! and any principal, and the decision is the same without it.
//!
//! One Cedar pass over the shaped rules, with a sentinel action that no `unless` list holds,
//! finds the rules whose `when` holds (or errors) for a (scope, key). The slice is the base set
//! (every policy that is not a shaped rule) plus those live rules. A rule that failed the
//! structural check is in the base, so it is in every slice.
//!
//! Two maps cache the result. The pair map takes a (scope, key) to its slice. The slice map takes
//! a live rule set (the sorted rule ids) to one shared slice. Many pairs have the same live set
//! (every pair that no grant matches has the empty set), so they share one `Arc<GrantSlice>`. The
//! bound caps the pair entries; at the bound both maps are cleared.
//!
//! The worst case: the number of distinct live sets is at most the number of cached pairs, so it
//! can approach the bound. That happens when many API keys each have their own key grant, because
//! each such key gives its own live set. Then the slices hold up to bound x 2 copies of the base
//! sets (a merged and an optimistic copy for each slice). The sharing helps the common case, where
//! many pairs have the same live set. It is not a guarantee.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, RwLock};

use cedar_policy::{AuthorizationError, Authorizer, Context, Entities, EntityId, EntityTypeName, EntityUid, PolicyId, PolicySet, Request, RestrictedExpression};

use super::compile::ToolPolicies;

/// The most cached (scope, key) pairs for one compiled `ToolPolicies`. At the bound, the pair map
/// and the slice map are both cleared. The slices themselves are shared by their live rule set.
pub(crate) const GRANT_SLICE_CACHE_BOUND: usize = 4096;

/// The entity type of the sentinel. It is not `Pgs::Gateway::Action`, so the sentinel is in no
/// `unless` list of `Pgs::Gateway::Action` literals, and it has no parents.
const SENTINEL_TYPE: &str = "Pgs::Gateway::Prefilter";
const SENTINEL_ID: &str = "sentinel";

/// The two maps of the cache. Worst case: the distinct live sets can approach the pair bound
/// (many keys with their own key grants), so the slice map can hold up to bound x 2 copies of the
/// base sets. The sharing helps the common case only.
#[derive(Default)]
struct Cache {
    /// scope → key → slice. Nested, so a lookup borrows the request strings.
    pairs: HashMap<String, HashMap<String, Arc<GrantSlice>>>,
    /// The number of (scope, key) entries in `pairs`.
    pair_count: usize,
    /// The sorted live rule ids → the one slice for that live set.
    slices: HashMap<Vec<PolicyId>, Arc<GrantSlice>>,
}

/// The base sets and the shaped grant rules of one compiled set, with the slice cache.
pub(crate) struct GrantIndex {
    /// The merged set without the shaped rules.
    base_merged: PolicySet,
    /// The optimistic set without the shaped rules.
    base_optimistic: PolicySet,
    /// The shaped rules, ids `tenant/grant/…`.
    rules: PolicySet,
    /// `GRANT_SLICE_CACHE_BOUND`; a smaller value in tests only. It caps the pair entries.
    bound: usize,
    cache: RwLock<Cache>,
}

/// `Clone` gives the same sets and an EMPTY cache.
impl Clone for GrantIndex {
    fn clone(&self) -> Self {
        Self {
            base_merged: self.base_merged.clone(),
            base_optimistic: self.base_optimistic.clone(),
            rules: self.rules.clone(),
            bound: self.bound,
            cache: RwLock::new(Cache::default()),
        }
    }
}

/// The counts only: the sets are large, and the cache changes under a lock.
impl fmt::Debug for GrantIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantIndex")
            .field("rules", &self.rules.policies().count())
            .field("bound", &self.bound)
            .finish_non_exhaustive()
    }
}

/// base ∪ the shaped rules whose `when` holds (or errors) for one (scope, key).
#[derive(Debug)]
pub(crate) struct GrantSlice {
    pub merged: PolicySet,
    pub optimistic: PolicySet,
}

/// The sets that one decision evaluates.
pub(crate) enum Sets<'a> {
    /// The full sets of the compiled set.
    Full(&'a ToolPolicies),
    /// The slice for the (scope, key) of the request.
    Slice(Arc<GrantSlice>),
}

impl Sets<'_> {
    /// The merged set to evaluate.
    pub fn merged(&self) -> &PolicySet {
        match self {
            Self::Full(p) => p.set(),
            Self::Slice(s) => &s.merged,
        }
    }

    /// The optimistic set to evaluate.
    pub fn optimistic(&self) -> &PolicySet {
        match self {
            Self::Full(p) => p.optimistic_set(),
            Self::Slice(s) => &s.optimistic,
        }
    }
}

/// Counts for tests and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrantPrefilter {
    /// `grant/` rules that the prefilter may leave out of a slice.
    pub shaped: usize,
    /// `grant/` rules that stay in every slice (they failed the structural check).
    pub unshaped: usize,
}

impl GrantPrefilter {
    pub(crate) fn new(shaped: usize, unshaped: usize) -> Self {
        Self { shaped, unshaped }
    }
}

impl GrantIndex {
    /// An index over `rules` (the shaped rules), with the base sets that hold every other policy.
    pub(crate) fn new(base_merged: PolicySet, base_optimistic: PolicySet, rules: PolicySet) -> Self {
        Self {
            base_merged,
            base_optimistic,
            rules,
            bound: GRANT_SLICE_CACHE_BOUND,
            cache: RwLock::new(Cache::default()),
        }
    }

    /// The slice for (scope, key), from the cache or built now. `None` (use the full sets) when
    /// a cache lock (read or write) is poisoned or the sentinel request cannot be built.
    pub(crate) fn slice(&self, scope: &str, key: &str) -> Option<Arc<GrantSlice>> {
        // A hit takes the read lock only and allocates nothing. The guard ends with the statement.
        let hit = self.cache.read().ok()?.pairs.get(scope).and_then(|keys| keys.get(key)).cloned();
        if hit.is_some() {
            return hit;
        }
        // The Cedar pass runs without a lock.
        let live = self.live(scope, key)?;
        let shared = self.cache.read().ok()?.slices.get(&live).cloned();
        let slice = match shared {
            Some(s) => s,
            // A new live set: copy the base sets once for it, without a lock.
            None => Arc::new(self.build(&live)?),
        };
        let mut cache = self.cache.write().ok()?;
        let present = cache.pairs.get(scope).is_some_and(|keys| keys.contains_key(key));
        if !present && cache.pair_count >= self.bound {
            *cache = Cache::default();
        }
        // Two threads that build the same live set keep the first slice; both are equal.
        let slice = Arc::clone(cache.slices.entry(live).or_insert(slice));
        let previous = cache.pairs.entry(scope.to_owned()).or_default().insert(key.to_owned(), Arc::clone(&slice));
        if previous.is_none() {
            cache.pair_count += 1;
        }
        Some(slice)
    }

    /// One Cedar pass over the shaped rules: the sorted ids of the live rules. A rule is live when
    /// it is in the reason set or in the error set. The sentinel action has another type and no
    /// parents, so no `unless` holds, and a shaped forbid is in the reason set exactly when its
    /// `when` holds for (scope, key). A shaped rule reads nothing else, so the principal and the
    /// resource are the sentinel too.
    fn live(&self, scope: &str, key: &str) -> Option<Vec<PolicyId>> {
        let ty = EntityTypeName::from_str(SENTINEL_TYPE).ok()?;
        let sentinel = EntityUid::from_type_name_and_id(ty, EntityId::new(SENTINEL_ID));
        let request = RestrictedExpression::new_record([
            ("scope".to_owned(), RestrictedExpression::new_string(scope.to_owned())),
            ("key".to_owned(), RestrictedExpression::new_string(key.to_owned())),
        ])
        .ok()?;
        let context = Context::from_pairs([("request".to_owned(), request)]).ok()?;
        let request = Request::new(sentinel.clone(), sentinel.clone(), sentinel, context, None).ok()?;
        let response = Authorizer::new().is_authorized(&request, &self.rules, &Entities::empty());
        let diagnostics = response.diagnostics();
        let errored = diagnostics.errors().map(|e| match e {
            AuthorizationError::PolicyEvaluationError(pe) => pe.policy_id(),
        });
        let mut live: Vec<PolicyId> = diagnostics.reason().chain(errored).cloned().collect();
        live.sort();
        live.dedup();
        Some(live)
    }

    /// The slice of a live set: `base_merged ∪ live` and `base_optimistic ∪ live`.
    fn build(&self, live: &[PolicyId]) -> Option<GrantSlice> {
        let mut merged = self.base_merged.clone();
        let mut optimistic = self.base_optimistic.clone();
        for id in live {
            let p = self.rules.policy(id)?;
            merged.add(p.clone()).ok()?;
            optimistic.add(p.clone()).ok()?;
        }
        Some(GrantSlice { merged, optimistic })
    }

    #[cfg(test)]
    pub(crate) fn set_bound(&mut self, bound: usize) {
        self.bound = bound;
    }

    /// The number of cached (scope, key) pairs.
    #[cfg(test)]
    pub(crate) fn cached(&self) -> usize {
        self.cache.read().map_or(0, |c| c.pair_count)
    }

    /// The number of distinct slices.
    #[cfg(test)]
    pub(crate) fn distinct_slices(&self) -> usize {
        self.cache.read().map_or(0, |c| c.slices.len())
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;

    use cedar_policy::PolicyId;
    use uuid::Uuid;

    use super::*;
    use crate::CedarUid;
    use crate::tool_policy::{Declared, Effect, Facts, Findings, RequestInfo, SessionInfo, ToolInput, ToolInvocation, ToolPolicies, ToolVerdict, decide, decide_tool};

    /// The floor that the gateway ships.
    const SHIPPED_FLOOR: &str = include_str!("../../../../services/paigasus-gateway/tool-policies/floor.cedar");

    const TEAM_A: &str = "prn:pgs:iam:::team/a";
    const TEAM_B: &str = "prn:pgs:iam:::team/b";
    const P1: &str = "prn:pgs:iam:::project/p1";
    const P2: &str = "prn:pgs:iam:::project/p2";
    const P3: &str = "prn:pgs:iam:::project/p3";
    const SCOPES: [&str; 8] = [TEAM_A, TEAM_B, P1, P2, P3, "prn:pgs:iam:::org/x", "prn:pgs:iam:::project/none", ""];
    const KEYS: [&str; 5] = ["key-1", "key-2", "key-3", "key-none", ""];
    const MODELS: [&str; 2] = ["m1", "m2"];
    const TOOLS: [&str; 12] = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9", "blocked_rm", "zzz"];
    const CATALOG: [&str; 11] = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9", "blocked_rm"];

    const RULE_TEAM_A: &str = "tenant/grant/team/00000000-0000-0000-0000-00000000000a";
    const RULE_TEAM_B: &str = "tenant/grant/team/00000000-0000-0000-0000-00000000000b";
    const RULE_P2: &str = "tenant/grant/project/00000000-0000-0000-0000-0000000000p2";
    const RULE_P3: &str = "tenant/grant/project/00000000-0000-0000-0000-0000000000p3";
    const RULE_KEY_12: &str = "tenant/grant/keys/0000000000000012";
    const RULE_KEY_3: &str = "tenant/grant/keys/0000000000000003";
    const RULE_ESCAPED: &str = "tenant/grant/team/00000000-0000-0000-0000-0000000000e5";
    const SHAPED: [&str; 7] = [RULE_TEAM_A, RULE_TEAM_B, RULE_P2, RULE_P3, RULE_KEY_12, RULE_KEY_3, RULE_ESCAPED];
    const MALFORMED: [&str; 4] = [
        "tenant/grant/team/bad-like",
        "tenant/grant/team/bad-action",
        "tenant/grant/project/bad-model",
        "tenant/grant/keys/bad-input",
    ];

    /// The tenant set: a permit-all, one tenant forbid, 7 rules in the generator's exact form and
    /// 4 malformed `grant/` rules that each deny only part of the pool.
    const TENANT: &str = concat!(
        "@id(\"all\") permit(principal, action, resource);\n",
        "@id(\"no-rm\") forbid(principal, action == Pgs::Gateway::Action::\"blocked_rm\", resource);\n",
        // Two team rules: the team PRN and 2 project PRNs each, overlapping in p2.
        "@id(\"grant/team/00000000-0000-0000-0000-00000000000a\") forbid (principal, action, resource) when { [\"prn:pgs:iam:::team/a\", \"prn:pgs:iam:::project/p1\", \"prn:pgs:iam:::project/p2\"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::\"t0\", Pgs::Gateway::Action::\"t1\", Pgs::Gateway::Action::\"t2\"] };\n",
        "@id(\"grant/team/00000000-0000-0000-0000-00000000000b\") forbid (principal, action, resource) when { [\"prn:pgs:iam:::team/b\", \"prn:pgs:iam:::project/p2\", \"prn:pgs:iam:::project/p3\"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::\"t2\", Pgs::Gateway::Action::\"t3\", Pgs::Gateway::Action::\"t4\"] };\n",
        // Two project rules, one without `unless`.
        "@id(\"grant/project/00000000-0000-0000-0000-0000000000p2\") forbid (principal, action, resource) when { context.request.scope == \"prn:pgs:iam:::project/p2\" } unless { action in [Pgs::Gateway::Action::\"t2\", Pgs::Gateway::Action::\"t5\"] };\n",
        "@id(\"grant/project/00000000-0000-0000-0000-0000000000p3\") forbid (principal, action, resource) when { context.request.scope == \"prn:pgs:iam:::project/p3\" };\n",
        // Two key rules, one with 2 key ids.
        "@id(\"grant/keys/0000000000000012\") forbid (principal, action, resource) when { [\"key-1\", \"key-2\"].contains(context.request.key) } unless { action in [Pgs::Gateway::Action::\"t0\", Pgs::Gateway::Action::\"t6\"] };\n",
        "@id(\"grant/keys/0000000000000003\") forbid (principal, action, resource) when { [\"key-3\"].contains(context.request.key) } unless { action in [Pgs::Gateway::Action::\"t7\"] };\n",
        // Escaped literals: `team/\u{61}` is `team/a`, `t\u{39}` is `t9`.
        "@id(\"grant/team/00000000-0000-0000-0000-0000000000e5\") forbid (principal, action, resource) when { [\"prn:\\\"x\\\\y\\u{e9}\", \"prn:pgs:iam:::team/\\u{61}\"].contains(context.request.scope) } unless { action in [Pgs::Gateway::Action::\"t\\u{39}\", Pgs::Gateway::Action::\"t0\"] };\n",
        // Malformed: valid Cedar, a `grant/` id, but not one of the generator's forms.
        "@id(\"grant/team/bad-like\") forbid (principal, action, resource) when { context.request.scope like \"prn:pgs:iam:::team/*\" };\n",
        "@id(\"grant/team/bad-action\") forbid (principal, action, resource) when { action == Pgs::Gateway::Action::\"t1\" };\n",
        "@id(\"grant/project/bad-model\") forbid (principal, action, resource) when { context.request.model == \"m2\" };\n",
        "@id(\"grant/keys/bad-input\") forbid (principal, action, resource) when { context.input has x };\n",
    );

    fn compile(tenant: &str) -> ToolPolicies {
        let floor = Arc::new(ToolPolicies::compile_floor(SHIPPED_FLOOR).expect("floor"));
        let catalog: Vec<String> = CATALOG.iter().map(|s| (*s).to_owned()).collect();
        ToolPolicies::compile(floor, tenant, &catalog).expect("tenant")
    }

    fn facts(scope: &str, key: &str, model: &str) -> Facts {
        let uid = CedarUid {
            entity_type: "Pgs::Iam::Principal".into(),
            entity_id: "u".into(),
        };
        Facts::new(uid, Uuid::nil(), RequestInfo::new(scope, "responses", model, key), SessionInfo::new("s", 1))
    }

    fn input(i: usize) -> ToolInput {
        match i {
            0 => ToolInput::Json("{}".into()),
            1 => ToolInput::Json(r#"{"x":1}"#.into()),
            _ => ToolInput::Text("free text".into()),
        }
    }

    fn has(set: &PolicySet, id: &str) -> bool {
        set.policy(&PolicyId::new(id)).is_some()
    }

    /// `decide` and `decide_tool` on `p` equal the answers of the full sets.
    fn assert_same(p: &ToolPolicies, full: &ToolPolicies, scope: &str, key: &str, model: &str, tool: &str, i: usize) {
        let f = facts(scope, key, model);
        let call = ToolInvocation::new(tool, input(i), Declared::Yes);
        let what = format!("{scope:?} {key:?} {model} {tool} {i}");
        assert_eq!(decide(&call, &f, &Findings::new(), p), decide(&call, &f, &Findings::new(), full), "decide: {what}");
        assert_eq!(decide_tool(tool, &f, &Findings::new(), p), decide_tool(tool, &f, &Findings::new(), full), "decide_tool: {what}");
    }

    fn fixture() -> &'static (ToolPolicies, ToolPolicies, ToolPolicies) {
        static FIXTURE: std::sync::OnceLock<(ToolPolicies, ToolPolicies, ToolPolicies)> = std::sync::OnceLock::new();
        FIXTURE.get_or_init(|| {
            let p = compile(TENANT);
            let full = p.without_prefilter();
            let small = compile(TENANT).with_cache_bound(2);
            (p, full, small)
        })
    }

    /// Every draw of the finite pool: scope × key × model × tool × input (2880 draws). The whole
    /// `Verdict` and `ToolVerdict` must equal the answers of the full sets, on the default
    /// instance and on an instance whose bound of 2 clears the cache all the time.
    #[test]
    fn prefiltered_decisions_equal_full_decisions() {
        let (p, full, small) = fixture();
        for scope in SCOPES {
            for key in KEYS {
                for model in MODELS {
                    for tool in TOOLS {
                        for i in 0..3 {
                            assert_same(p, full, scope, key, model, tool, i);
                            assert_same(small, full, scope, key, model, tool, i);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn pairs_with_the_same_live_set_share_one_slice() {
        let p = compile(TENANT);
        let index = p.grant_index().expect("an index");
        // 100 pairs that no grant matches: one live set (empty), one slice.
        let empty = index.slice("", "").expect("a slice");
        for n in 0..100 {
            let s = index.slice(&format!("prn:pgs:iam:::org/{n}"), &format!("key-x{n}")).expect("a slice");
            assert!(Arc::ptr_eq(&s, &empty), "pair {n}");
        }
        assert_eq!(p.cached_slices(), 101);
        assert_eq!(index.distinct_slices(), 1);
        // The empty live set is the base: no shaped rule is in it.
        assert!(SHAPED.iter().all(|id| !has(&empty.merged, id) && !has(&empty.optimistic, id)));
        // (p1, key-1) and (p1, key-2) have the same live set (team a, key rule 1).
        let a = index.slice(P1, "key-1").expect("a slice");
        let b = index.slice(P1, "key-2").expect("a slice");
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &empty));
        assert_eq!(index.distinct_slices(), 2);
        // Every pair of the pool: the slice map stays at the number of distinct live sets.
        let mut live_sets = std::collections::BTreeSet::new();
        for scope in SCOPES {
            for key in KEYS {
                live_sets.insert(slice_ids(&p, scope, key));
            }
        }
        assert!(index.distinct_slices() <= live_sets.len(), "{} > {}", index.distinct_slices(), live_sets.len());
        assert_eq!(index.distinct_slices(), live_sets.len());
    }

    #[test]
    fn the_fixture_gives_both_outcomes() {
        let p = compile(TENANT);
        let call = |tool: &str| ToolInvocation::new(tool, input(0), Declared::Yes);
        let open = facts("", "", "m1");
        assert_eq!(decide(&call("t0"), &open, &Findings::new(), &p).decision, Effect::Allow);
        assert_eq!(decide(&call("blocked_rm"), &open, &Findings::new(), &p).decision, Effect::Deny);
        // A grant denies a tool outside its list, and allows a tool in every list that holds.
        // (A team scope is denied by the malformed `like` rule, so use project p2.)
        let team = facts(P2, "", "m1");
        let denied = decide(&call("t0"), &team, &Findings::new(), &p);
        assert_eq!(denied.decision, Effect::Deny);
        assert!(denied.determining.iter().any(|r| r.id == RULE_TEAM_B["tenant/".len()..]), "{denied:?}");
        assert_eq!(decide(&call("t2"), &team, &Findings::new(), &p).decision, Effect::Allow);
        assert_eq!(decide_tool("t0", &open, &Findings::new(), &p), ToolVerdict::MayAllow);
        assert_eq!(decide_tool("t0", &team, &Findings::new(), &p), ToolVerdict::DeniedForAllInputs { by_floor: false });
        assert_eq!(decide_tool("blocked_rm", &open, &Findings::new(), &p), ToolVerdict::DeniedForAllInputs { by_floor: false });
    }

    #[test]
    fn a_malformed_grant_rule_is_never_filtered() {
        let p = compile(TENANT);
        assert_eq!(p.grant_prefilter(), GrantPrefilter { shaped: 7, unshaped: 4 });
        let full = p.without_prefilter();
        for scope in SCOPES {
            for key in KEYS {
                let sets = p.sets_for(&RequestInfo::new(scope, "responses", "m1", key));
                assert!(matches!(sets, Sets::Slice(_)), "{scope:?} {key:?}");
                for id in MALFORMED {
                    assert!(has(sets.merged(), id), "{id} {scope:?} {key:?}");
                    assert_eq!(has(sets.optimistic(), id), has(full.optimistic_set(), id), "{id} {scope:?} {key:?}");
                }
            }
        }
        // The input forbid is not optimistic; the three others are.
        assert!(!has(full.optimistic_set(), "tenant/grant/keys/bad-input"));
        assert!(has(full.optimistic_set(), "tenant/grant/team/bad-like"));
    }

    fn slice_ids(p: &ToolPolicies, scope: &str, key: &str) -> Vec<&'static str> {
        let sets = p.sets_for(&RequestInfo::new(scope, "responses", "m1", key));
        let merged: Vec<&'static str> = SHAPED.into_iter().filter(|id| has(sets.merged(), id)).collect();
        let optimistic: Vec<&'static str> = SHAPED.into_iter().filter(|id| has(sets.optimistic(), id)).collect();
        assert_eq!(merged, optimistic, "a shaped rule is in both sets or in neither");
        merged
    }

    #[test]
    fn a_matching_rule_is_in_the_slice_and_a_non_matching_rule_is_not() {
        let p = compile(TENANT);
        assert_eq!(slice_ids(&p, P2, ""), [RULE_TEAM_A, RULE_TEAM_B, RULE_P2]);
        assert_eq!(slice_ids(&p, P3, ""), [RULE_TEAM_B, RULE_P3]);
        // The escaped literal `team/\u{61}` matches `team/a`.
        assert_eq!(slice_ids(&p, TEAM_A, ""), [RULE_TEAM_A, RULE_ESCAPED]);
        assert_eq!(slice_ids(&p, "", "key-2"), [RULE_KEY_12]);
        assert_eq!(slice_ids(&p, "", "key-3"), [RULE_KEY_3]);
        assert_eq!(slice_ids(&p, P1, "key-1"), [RULE_TEAM_A, RULE_KEY_12]);
        assert!(slice_ids(&p, "", "").is_empty());
        assert!(slice_ids(&p, "prn:pgs:iam:::project/none", "key-none").is_empty());
    }

    #[test]
    fn a_tenant_policy_is_never_filtered() {
        let p = compile(TENANT);
        let shaped: Vec<PolicyId> = SHAPED.iter().map(|id| PolicyId::new(*id)).collect();
        for scope in SCOPES {
            for key in KEYS {
                let sets = p.sets_for(&RequestInfo::new(scope, "responses", "m2", key));
                for q in p.set().policies().filter(|q| !shaped.contains(q.id())) {
                    assert!(sets.merged().policy(q.id()).is_some(), "{} {scope:?} {key:?}", q.id());
                }
                for q in p.optimistic_set().policies().filter(|q| !shaped.contains(q.id())) {
                    assert!(sets.optimistic().policy(q.id()).is_some(), "{} {scope:?} {key:?}", q.id());
                }
            }
        }
    }

    #[test]
    fn the_cache_keys_on_scope_and_key() {
        let p = compile(TENANT);
        let call = ToolInvocation::new("t5", input(0), Declared::Yes);
        let rule = &RULE_KEY_12["tenant/".len()..];
        let first = decide(&call, &facts(P1, "key-1", "m1"), &Findings::new(), &p);
        assert!(first.determining.iter().any(|r| r.id == rule), "{first:?}");
        let second = decide(&call, &facts(P1, "key-3", "m1"), &Findings::new(), &p);
        assert!(!second.determining.iter().any(|r| r.id == rule), "{second:?}");
        assert!(!has(p.sets_for(&RequestInfo::new(P1, "responses", "m1", "key-3")).merged(), RULE_KEY_12));
        assert_eq!(p.cached_slices(), 2);
        // The same pair again is a hit.
        let _ = decide(&call, &facts(P1, "key-1", "m2"), &Findings::new(), &p);
        assert_eq!(p.cached_slices(), 2);
    }

    #[test]
    fn the_cache_is_bounded_and_clears_at_the_bound() {
        let p = compile(TENANT).with_cache_bound(2);
        for (n, scope) in [TEAM_A, TEAM_B, P1].into_iter().enumerate() {
            let _ = p.sets_for(&RequestInfo::new(scope, "responses", "m1", ""));
            assert_eq!(p.cached_slices(), if n < 2 { n + 1 } else { 1 }, "after {scope}");
            // The three scopes have three different live sets; the clear empties the slice map too.
            assert_eq!(p.grant_index().expect("an index").distinct_slices(), if n < 2 { n + 1 } else { 1 }, "after {scope}");
        }
        assert_eq!(GRANT_SLICE_CACHE_BOUND, 4096);
    }

    #[test]
    fn a_recompile_and_a_clone_start_with_an_empty_cache() {
        let p = compile(TENANT);
        let _ = p.sets_for(&RequestInfo::new(P1, "responses", "m1", ""));
        assert_eq!(p.cached_slices(), 1);
        assert_eq!(compile(TENANT).cached_slices(), 0);
        let c = p.clone();
        assert_eq!(c.cached_slices(), 0);
        assert_eq!(c.grant_prefilter(), p.grant_prefilter());
        assert!(matches!(c.sets_for(&RequestInfo::new(P1, "responses", "m1", "")), Sets::Slice(_)));
    }

    #[test]
    fn a_set_without_shaped_rules_uses_the_full_sets() {
        let tenant = "@id(\"all\") permit(principal, action, resource);\n@id(\"no-rm\") forbid(principal, action == Pgs::Gateway::Action::\"blocked_rm\", resource);\n";
        let p = compile(tenant);
        assert_eq!(p.grant_prefilter(), GrantPrefilter { shaped: 0, unshaped: 0 });
        assert!(matches!(p.sets_for(&RequestInfo::new(P1, "responses", "m1", "key-1")), Sets::Full(_)));
        assert_eq!(p.cached_slices(), 0);
        // Only unshaped `grant/` rules: still no index.
        let p = compile(&format!(
            "{tenant}@id(\"grant/team/bad\") forbid (principal, action, resource) when {{ context.request.model == \"m2\" }};\n"
        ));
        assert_eq!(p.grant_prefilter(), GrantPrefilter { shaped: 0, unshaped: 1 });
        assert!(matches!(p.sets_for(&RequestInfo::new(P1, "responses", "m1", "key-1")), Sets::Full(_)));
    }

    #[test]
    fn a_poisoned_cache_gives_the_full_sets() {
        let p = compile(TENANT);
        let index = p.grant_index().expect("an index");
        let _ = std::thread::scope(|s| {
            s.spawn(|| {
                let _guard = index.cache.write().expect("not yet poisoned");
                panic!("poison the cache lock");
            })
            .join()
        });
        assert!(index.cache.is_poisoned());
        assert!(matches!(p.sets_for(&RequestInfo::new(P1, "responses", "m1", "")), Sets::Full(_)));
        assert!(index.cache.read().is_err() && index.cache.write().is_err(), "both locks report the poison");
        let full = p.without_prefilter();
        for tool in TOOLS {
            assert_same(&p, &full, P2, "key-1", "m1", tool, 0);
        }
    }

    #[test]
    fn concurrent_decisions_agree() {
        let p = Arc::new(compile(TENANT).with_cache_bound(7));
        let full = p.without_prefilter();
        std::thread::scope(|s| {
            for _ in 0..8 {
                let p = Arc::clone(&p);
                let full = &full;
                s.spawn(move || {
                    for scope in SCOPES {
                        for key in KEYS {
                            for tool in TOOLS {
                                assert_same(&p, full, scope, key, "m1", tool, 0);
                            }
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn tool_policies_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ToolPolicies>();
        assert_send_sync::<GrantIndex>();
    }

    #[test]
    fn the_catalog_entities_are_borrowed() {
        let p = compile(TENANT);
        let (_, ents, _) = crate::tool_policy::compile::action_entity(&p, "t0");
        assert!(matches!(ents, Cow::Borrowed(_)));
    }
}
