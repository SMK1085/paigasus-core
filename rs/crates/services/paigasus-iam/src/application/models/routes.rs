// SPDX-License-Identifier: Apache-2.0

//! `ListAvailableModels`, `GetScopeModelRoutes`, `GetRouteCredential` and `GetModelRoutes`
//! (SMA-986, spec sections 5.1a and 5.2; SMA-1014).
//!
//! **`list_available`.** The scope of the call is the scope of the caller. An API key uses its
//! own `scope_prn`; a `requested_scope` that differs is refused. An OIDC caller names the scope
//! in `requested_scope`. The root scope has no models and is refused. The result holds only
//! ACTIVE models after shadowing: a disabled model hides the lower levels of the same name
//! (C23), and then it is not listed itself. It reads only the rows of the caller scope, and no
//! sealed blob.
//!
//! **`scope_model_routes`.** The gateway reads the routes of one caller scope. The result holds the
//! models that `resolve()` gives, and only the credentials and blobs of these models. A disabled
//! model stays in the result, and so does a disabled credential, with no blob. The raw rows can hold
//! a credential that `resolve()` rejects, so the use case never returns them.
//!
//! **`route_credential`.** The gateway reads one stored credential to test a vendor key. The scope
//! must own the credential. Models and grants have no effect. An unknown id, another owner and a
//! scope that is not live give the same error.
//!
//! **`model_routes`.** Deprecated, for an old gateway. The gateway reads all states, so that it can
//! answer a disabled model with 404. The sealed blobs come from `route_set` for ACTIVE credentials
//! only.
//!
//! **A1.** The result of `list_available` holds no credential id, no base URL, no price and no
//! sealed blob.

use std::collections::{BTreeMap, HashMap};

use paigasus_iam_core::model_registry::{
    ApiSupport, CallerScope, ModelProvider, OwnerScope, RecordState, RouteCredential, RouteModel, RouteSet, ScopeNames, SealedBlobs, effective_api_support, resolve,
};
use paigasus_iam_core::{Action, Clock, Credential, IdGenerator, OrganizationId, TenancyNodeRef};
use paigasus_kernel::Prn;
use uuid::Uuid;

use super::ModelRegistryService;
use crate::application::error::TenancyError;

/// A model that a caller can use, as `ListAvailableModels` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableModel {
    pub name: String,
    pub provider: ModelProvider,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    /// The scope that owns the model.
    pub owner: OwnerScope,
    /// The organization of the owner scope. A team or a project PRN needs it.
    pub org: Uuid,
    /// The value that applies to the model. `None` for a provider that has no such setting.
    pub api_support: Option<ApiSupport>,
}

/// The routes of one caller scope, as `GetScopeModelRoutes` returns them.
#[derive(Clone, PartialEq, Eq)]
pub struct ScopeModelRoutes {
    /// The organization of the scope. A team or a project PRN needs it.
    pub org: Uuid,
    /// The models that the scope can use, sorted by name.
    pub models: Vec<RouteModel>,
    /// The credentials that `models` use, each one time, sorted by id.
    pub credentials: Vec<RouteCredential>,
    /// The sealed blob of each active credential in `credentials`.
    pub blobs: HashMap<Uuid, Vec<u8>>,
    /// The team and the names of the scope.
    pub scope_names: ScopeNames,
}

/// `Debug` shows the credential ids of the blobs, and no blob.
impl std::fmt::Debug for ScopeModelRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeModelRoutes")
            .field("org", &self.org)
            .field("models", &self.models)
            .field("credentials", &self.credentials)
            .field("blobs", &self.blobs.keys().collect::<Vec<_>>())
            .field("scope_names", &self.scope_names)
            .finish()
    }
}

/// One stored credential, as `GetRouteCredential` returns it.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredRouteCredential {
    /// The organization of the scope. A team or a project PRN needs it.
    pub org: Uuid,
    pub credential: RouteCredential,
    /// The sealed blob. `None` for a disabled credential.
    pub blob: Option<Vec<u8>>,
}

/// `Debug` says only that there is a blob.
impl std::fmt::Debug for StoredRouteCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredRouteCredential")
            .field("org", &self.org)
            .field("credential", &self.credential)
            .field("sealed", &self.blob.is_some())
            .finish()
    }
}

/// The organization and the level of a tenancy PRN that names a scope. Root, another kind and a
/// team or project PRN with no org are `invalid-prn`.
pub(super) fn scope_of(scope: &Prn) -> Result<(Uuid, OwnerScope), TenancyError> {
    Ok(match TenancyNodeRef::from_prn(scope.clone())? {
        TenancyNodeRef::Organization(id) => (id.uuid(), OwnerScope::Org),
        TenancyNodeRef::Team(id) => (id.org_uuid(), OwnerScope::Team(id.uuid())),
        TenancyNodeRef::Project(id) => (id.org_uuid(), OwnerScope::Project(id.uuid())),
    })
}

fn caller_of(scope: OwnerScope) -> CallerScope {
    match scope {
        OwnerScope::Org => CallerScope::Org,
        OwnerScope::Team(t) => CallerScope::Team(t),
        OwnerScope::Project(p) => CallerScope::Project(p),
    }
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    /// The active models that the caller of `credential` can use at its scope, sorted by name.
    /// Authorized as `ReadModels` at the stored PRN of the scope.
    pub async fn list_available(&self, actor: &Prn, credential: &Credential, requested_scope: Option<&Prn>) -> Result<Vec<AvailableModel>, TenancyError> {
        let scope = match credential {
            Credential::ApiKey { scope_prn, .. } => {
                let own = Prn::parse(scope_prn).map_err(|_| TenancyError::Forbidden)?;
                if let Some(requested) = requested_scope
                    && requested.canonical() != own.canonical()
                {
                    return Err(TenancyError::Forbidden);
                }
                own
            }
            Credential::Oidc { .. } => requested_scope.cloned().ok_or(TenancyError::MissingRequiredField("scope_prn"))?,
        };
        // Root, or a PRN of another kind, has no models.
        TenancyNodeRef::from_prn(scope.clone()).map_err(|_| TenancyError::Forbidden)?;
        let owner = self.owner_of(actor, &scope, Action::ReadModels, "ListAvailableModels").await?;
        let caller = caller_of(owner.scope);
        let (set, _) = self.repo.scope_route_set(owner.org, caller, SealedBlobs::Omit).await?;
        // Keep the models after shadowing: active model, active credential.
        let mut out: Vec<AvailableModel> = resolve(&set, caller)
            .into_values()
            .filter(|r| r.is_active() && r.credential.state == RecordState::Active)
            .map(|r| AvailableModel {
                name: r.model.name.clone(),
                provider: r.credential.provider,
                max_output_tokens: r.model.max_output_tokens,
                context_window_tokens: r.model.context_window_tokens,
                owner: r.model.owner,
                org: owner.org,
                api_support: effective_api_support(r.credential.provider, r.model.api_support),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// The routes of one caller scope: an organization, a team or a project. Authorized as
    /// `ReadModelRoutes` at the organization that the scope PRN names, before any read. A scope that
    /// does not exist gives an empty result.
    pub async fn scope_model_routes(&self, actor: &Prn, scope: &Prn) -> Result<ScopeModelRoutes, TenancyError> {
        let (org, level) = scope_of(scope)?;
        let caller = caller_of(level);
        self.authorize.check(actor, Action::ReadModelRoutes, OrganizationId::from_uuid(org).prn()).await?;
        let (set, mut sealed) = self.repo.scope_route_set(org, caller, SealedBlobs::Include).await?;
        let mut models = Vec::new();
        let mut used = BTreeMap::new();
        // `resolve()` gives the models in the order of their names.
        for r in resolve(&set, caller).into_values() {
            models.push(r.model.clone());
            used.insert(r.credential.id, r.credential.clone());
        }
        let blobs = used.keys().filter_map(|id| sealed.remove_entry(id)).collect();
        Ok(ScopeModelRoutes {
            org,
            models,
            credentials: used.into_values().collect(),
            blobs,
            scope_names: set.scope_names.clone(),
        })
    }

    /// The credential `id` that the scope itself owns. Authorized as `ReadModelRoutes` at the
    /// organization that the scope PRN names, before any read. An id that the scope does not own,
    /// and a scope that is not live, give `model-credential-not-found`.
    pub async fn route_credential(&self, actor: &Prn, scope: &Prn, id: Uuid) -> Result<StoredRouteCredential, TenancyError> {
        let (org, owner) = scope_of(scope)?;
        self.authorize.check(actor, Action::ReadModelRoutes, OrganizationId::from_uuid(org).prn()).await?;
        let (credential, blob) = self.repo.route_credential(org, owner, id).await?.ok_or(TenancyError::ModelCredentialNotFound)?;
        Ok(StoredRouteCredential { org, credential, blob })
    }

    /// The route set of `org` with the sealed blobs of its active credentials. Authorized as
    /// `ReadModelRoutes` at the organization.
    pub async fn model_routes(&self, actor: &Prn, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), TenancyError> {
        self.authorize.check(actor, Action::ReadModelRoutes, OrganizationId::from_uuid(org).prn()).await?;
        Ok(self.repo.route_set(org).await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paigasus_iam_core::authz::model::root_prn;
    use paigasus_iam_core::model_registry::Grantee;
    use paigasus_iam_core::{ApiKeyId, Issuer, OrganizationId, ProjectId, TeamId};
    use zeroize::Zeroizing;

    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryModelRegistry, SeqIds, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use crate::application::models::models::{ApiSupportInput, ModelInput, PriceInput};
    use crate::application::models::{FileSealer, ModelLimits, ModelRegistryDeps, SecretInput};

    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";

    struct H {
        svc: ModelRegistryService<SeqIds, FixedClock>,
        authz: FakeAuthorizer,
        org: OrganizationId,
        team: TeamId,
        team2: TeamId,
        project: ProjectId,
        actor: Prn,
        _dir: tempfile::TempDir,
    }

    impl H {
        fn org_prn(&self) -> Prn {
            self.org.prn().clone()
        }
        fn key(&self, scope: &Prn) -> Credential {
            Credential::ApiKey {
                key_id: ApiKeyId::from_uuid(Uuid::from_u128(7)),
                expires_at: None,
                scope_prn: scope.canonical(),
                key_prefix: String::new(),
                principal_name: String::new(),
            }
        }
    }

    fn harness() -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let team = seed_team(&store, &org, 200);
        let team2 = seed_team(&store, &org, 201);
        let project = seed_project(&store, &team, 300);
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("model.pub");
        let bytes: Vec<u8> = (0..PK1.len()).step_by(2).map(|i| u8::from_str_radix(&PK1[i..i + 2], 16).unwrap()).collect();
        std::fs::write(&key_path, bytes).unwrap();
        let authz = FakeAuthorizer::default();
        let svc = ModelRegistryService::new(ModelRegistryDeps {
            repo: Arc::new(InMemoryModelRegistry::default()),
            usage_exports: Arc::new(crate::application::fakes::InMemoryUsageExports::new(&Default::default())),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(FakeUnitOfWork::default()),
            audit: Arc::new(FakeAuditLog::default()),
            outbox: Arc::new(FakeOutbox::default()),
            sealer: Arc::new(FileSealer::new(key_path)),
            limits: ModelLimits {
                max_model_credentials: 50,
                max_models: 200,
                max_model_grants: 1000,
            },
            allowed_kinds: vec!["sealed".to_owned()],
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        let h = H {
            svc,
            authz,
            org,
            team,
            team2,
            project,
            actor: Prn::build("iam", "", None, "principal", Uuid::from_u128(9)).unwrap(),
            _dir: dir,
        };
        for scope in [h.org_prn(), h.team.prn().clone(), h.team2.prn().clone(), h.project.prn().clone()] {
            h.authz.allow(Action::ManageModels, &scope);
        }
        h.authz.allow(Action::ReadModels, &h.org_prn());
        h
    }

    /// A model in `scope` with its own credential. Returns the model id.
    async fn model_in(h: &H, scope: &Prn, name: &str, model_state: RecordState, cred_state: RecordState) -> Uuid {
        let cred = h
            .svc
            .put_credential(
                &h.actor,
                scope,
                None,
                &format!("k-{name}"),
                ModelProvider::Anthropic,
                None,
                cred_state,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id;
        h.svc
            .put_model(
                &h.actor,
                scope,
                ModelInput {
                    name: name.to_owned(),
                    credential_id: cred,
                    vendor_model: "claude-sonnet-4-5".to_owned(),
                    state: model_state,
                    max_output_tokens: 8192,
                    context_window_tokens: 200_000,
                    prices: PriceInput::default(),
                    api_support: ApiSupportInput::Absent,
                    ask_stream_usage: None,
                },
            )
            .await
            .unwrap()
            .record
            .row
            .id
    }

    async fn grant(h: &H, model: Uuid, grantee: &Prn) {
        h.authz.allow(Action::ManageModelGrants, &h.org_prn());
        h.svc.put_grant(&h.actor, model, grantee).await.unwrap();
    }

    fn names(v: &[AvailableModel]) -> Vec<&str> {
        v.iter().map(|m| m.name.as_str()).collect()
    }

    #[tokio::test]
    async fn a_team_key_lists_its_own_and_granted_models() {
        let h = harness();
        let granted = model_in(&h, &h.org_prn(), "org-granted", RecordState::Active, RecordState::Active).await;
        model_in(&h, &h.org_prn(), "org-ungranted", RecordState::Active, RecordState::Active).await;
        model_in(&h, h.team.prn(), "team-own", RecordState::Active, RecordState::Active).await;
        model_in(&h, h.team2.prn(), "other-team", RecordState::Active, RecordState::Active).await;
        grant(&h, granted, h.team.prn()).await;
        h.authz.allow(Action::ReadModels, h.team.prn());

        let got = h.svc.list_available(&h.actor, &h.key(h.team.prn()), None).await.unwrap();
        assert_eq!(names(&got), ["org-granted", "team-own"]);
        assert_eq!(got[0].owner, OwnerScope::Org);
        assert_eq!(got[1].owner, OwnerScope::Team(h.team.uuid()));
        assert_eq!(got[1].provider, ModelProvider::Anthropic);
        assert_eq!(got[1].max_output_tokens, 8192);
        assert_eq!(got[1].context_window_tokens, 200_000);
        // A matching requested scope is accepted.
        assert_eq!(h.svc.list_available(&h.actor, &h.key(h.team.prn()), Some(h.team.prn())).await.unwrap(), got);
    }

    #[tokio::test]
    async fn list_available_gives_the_effective_api_support() {
        let h = harness();
        model_in(&h, &h.org_prn(), "a-claude", RecordState::Active, RecordState::Active).await;
        let cred = h
            .svc
            .put_credential(
                &h.actor,
                &h.org_prn(),
                None,
                "oa",
                ModelProvider::OpenAi,
                None,
                RecordState::Active,
                Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
            )
            .await
            .unwrap()
            .record
            .id;
        for (name, api_support) in [("b-unset", ApiSupportInput::Absent), ("c-chat", ApiSupportInput::Set(ApiSupport::ChatCompletions))] {
            let input = ModelInput {
                name: name.to_owned(),
                credential_id: cred,
                vendor_model: "gpt-4o".to_owned(),
                state: RecordState::Active,
                max_output_tokens: 8192,
                context_window_tokens: 200_000,
                prices: PriceInput::default(),
                api_support,
                ask_stream_usage: None,
            };
            h.svc.put_model(&h.actor, &h.org_prn(), input).await.unwrap();
        }

        let got = h.svc.list_available(&h.actor, &h.key(&h.org_prn()), None).await.unwrap();
        assert_eq!(names(&got), ["a-claude", "b-unset", "c-chat"]);
        let values: Vec<_> = got.iter().map(|m| m.api_support).collect();
        assert_eq!(values, [None, Some(ApiSupport::Both), Some(ApiSupport::ChatCompletions)]);
    }

    #[tokio::test]
    async fn a_model_with_a_disabled_credential_is_not_listed() {
        let h = harness();
        model_in(&h, &h.org_prn(), "off", RecordState::Active, RecordState::Disabled).await;
        model_in(&h, &h.org_prn(), "on", RecordState::Active, RecordState::Active).await;
        let got = h.svc.list_available(&h.actor, &h.key(&h.org_prn()), None).await.unwrap();
        assert_eq!(names(&got), ["on"]);
    }

    #[tokio::test]
    async fn a_disabled_team_model_hides_a_granted_org_model_of_the_same_name() {
        let h = harness();
        let org_model = model_in(&h, &h.org_prn(), "gpt-4o", RecordState::Active, RecordState::Active).await;
        grant(&h, org_model, h.team.prn()).await;
        model_in(&h, h.team.prn(), "gpt-4o", RecordState::Disabled, RecordState::Active).await;
        h.authz.allow(Action::ReadModels, h.team.prn());

        let team = h.svc.list_available(&h.actor, &h.key(h.team.prn()), None).await.unwrap();
        assert!(team.is_empty(), "the disabled team model shadows the org model: {team:?}");
        // The org still lists its own model.
        let org = h.svc.list_available(&h.actor, &h.key(&h.org_prn()), None).await.unwrap();
        assert_eq!(names(&org), ["gpt-4o"]);
    }

    #[tokio::test]
    async fn an_api_key_cannot_ask_for_another_scope() {
        let h = harness();
        h.authz.allow(Action::ReadModels, h.team.prn());
        let err = h.svc.list_available(&h.actor, &h.key(h.team.prn()), Some(&h.org_prn())).await;
        assert_eq!(err, Err(TenancyError::Forbidden));
        let err = h.svc.list_available(&h.actor, &h.key(h.team.prn()), Some(h.team2.prn())).await;
        assert_eq!(err, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn a_root_key_is_denied() {
        let h = harness();
        h.authz.allow(Action::ReadModels, &root_prn());
        let err = h.svc.list_available(&h.actor, &h.key(&root_prn()), None).await;
        assert_eq!(err, Err(TenancyError::Forbidden));
        // An OIDC caller that asks for the root scope is refused the same way.
        let oidc = Credential::Oidc {
            issuer: Issuer::parse("https://idp.example.test").unwrap(),
            subject: "u".to_owned(),
            expires_at: chrono::Utc::now(),
            authorized_party: None,
            email: paigasus_iam_core::TokenEmail::absent(),
        };
        assert_eq!(h.svc.list_available(&h.actor, &oidc, Some(&root_prn())).await, Err(TenancyError::Forbidden));
        // An OIDC caller must name a scope.
        assert_eq!(h.svc.list_available(&h.actor, &oidc, None).await, Err(TenancyError::MissingRequiredField("scope_prn")));
    }

    #[tokio::test]
    async fn a_gateway_user_key_can_list() {
        let h = harness();
        model_in(&h, h.project.prn(), "proj-model", RecordState::Active, RecordState::Active).await;
        // The key holds only `ReadModels` at its project.
        h.authz.allow(Action::ReadModels, h.project.prn());
        let got = h.svc.list_available(&h.actor, &h.key(h.project.prn()), None).await.unwrap();
        assert_eq!(names(&got), ["proj-model"]);
        // Without the action the call is refused.
        let h2 = harness();
        assert_eq!(h2.svc.list_available(&h2.actor, &h2.key(h2.project.prn()), None).await, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn model_routes_needs_read_model_routes_and_an_org_admin_is_denied() {
        let h = harness();
        let m = model_in(&h, &h.org_prn(), "m", RecordState::Active, RecordState::Active).await;
        let off = model_in(&h, h.team.prn(), "off", RecordState::Disabled, RecordState::Active).await;
        grant(&h, m, h.team.prn()).await;
        // The org admin holds ManageModels and ReadModels, not ReadModelRoutes.
        assert_eq!(h.svc.model_routes(&h.actor, h.org.uuid()).await.unwrap_err(), TenancyError::Forbidden);
        assert!(h.authz.checks().contains(&(Action::ReadModelRoutes, h.org_prn().canonical())));

        h.authz.allow(Action::ReadModelRoutes, &h.org_prn());
        let (set, blobs) = h.svc.model_routes(&h.actor, h.org.uuid()).await.unwrap();
        // All states: the disabled model is there. The set has the grant.
        assert!(set.models.iter().any(|x| x.id == off && x.state == RecordState::Disabled));
        assert!(set.models.iter().any(|x| x.id == m));
        assert!(set.grants.iter().any(|g| g.model_id == m && g.grantee == Grantee::Team(h.team.uuid())));
        assert_eq!(blobs.len(), 2);
    }

    #[tokio::test]
    async fn scope_model_routes_needs_read_model_routes_at_the_organization_of_the_scope() {
        let h = harness();
        // The org admin holds ManageModels and ReadModels, not ReadModelRoutes.
        for scope in [h.org_prn(), h.team.prn().clone(), h.project.prn().clone()] {
            h.authz.allow(Action::ReadModels, &scope);
            assert_eq!(h.svc.scope_model_routes(&h.actor, &scope).await.unwrap_err(), TenancyError::Forbidden);
            assert_eq!(h.authz.checks().last(), Some(&(Action::ReadModelRoutes, h.org_prn().canonical())), "{}", scope.canonical());
        }
    }

    #[tokio::test]
    async fn scope_model_routes_returns_the_resolved_models_and_only_their_credentials() {
        let h = harness();
        let hit = model_in(&h, &h.org_prn(), "hit", RecordState::Active, RecordState::Active).await;
        // The project model of the same name hides this org model, so its credential is not used.
        let hidden = model_in(&h, &h.org_prn(), "shadowed", RecordState::Active, RecordState::Active).await;
        model_in(&h, &h.org_prn(), "ungranted", RecordState::Active, RecordState::Active).await;
        let own = model_in(&h, h.project.prn(), "shadowed", RecordState::Active, RecordState::Active).await;
        let off = model_in(&h, h.project.prn(), "off", RecordState::Disabled, RecordState::Active).await;
        let cred_off = model_in(&h, h.project.prn(), "cred-off", RecordState::Active, RecordState::Disabled).await;
        grant(&h, hit, h.project.prn()).await;
        grant(&h, hidden, h.project.prn()).await;
        h.authz.allow(Action::ReadModelRoutes, &h.org_prn());

        let got = h.svc.scope_model_routes(&h.actor, h.project.prn()).await.unwrap();
        assert_eq!(got.org, h.org.uuid());
        let listed: Vec<(&str, Uuid, RecordState)> = got.models.iter().map(|m| (m.name.as_str(), m.id, m.state)).collect();
        assert_eq!(
            listed,
            [
                ("cred-off", cred_off, RecordState::Active),
                ("hit", hit, RecordState::Active),
                ("off", off, RecordState::Disabled),
                ("shadowed", own, RecordState::Active),
            ]
        );
        let mut used: Vec<Uuid> = got.models.iter().map(|m| m.credential_id).collect();
        used.sort();
        assert_eq!(got.credentials.iter().map(|c| c.id).collect::<Vec<_>>(), used, "only the used credentials, sorted by id");
        let disabled = got.models[0].credential_id;
        assert!(got.credentials.iter().any(|c| c.id == disabled && c.state == RecordState::Disabled));
        let mut with_blob: Vec<Uuid> = got.blobs.keys().copied().collect();
        with_blob.sort();
        used.retain(|id| *id != disabled);
        assert_eq!(with_blob, used, "each used active credential has a blob, and no other has one");
    }

    #[tokio::test]
    async fn scope_model_routes_returns_a_shared_credential_one_time() {
        let h = harness();
        model_in(&h, &h.org_prn(), "first", RecordState::Active, RecordState::Active).await;
        h.authz.allow(Action::ReadModelRoutes, &h.org_prn());
        let credential = h.svc.scope_model_routes(&h.actor, &h.org_prn()).await.unwrap().models[0].credential_id;
        h.svc
            .put_model(
                &h.actor,
                &h.org_prn(),
                ModelInput {
                    name: "second".to_owned(),
                    credential_id: credential,
                    vendor_model: "claude-sonnet-4-5".to_owned(),
                    state: RecordState::Active,
                    max_output_tokens: 8192,
                    context_window_tokens: 200_000,
                    prices: PriceInput::default(),
                    api_support: ApiSupportInput::Absent,
                    ask_stream_usage: None,
                },
            )
            .await
            .unwrap();
        let got = h.svc.scope_model_routes(&h.actor, &h.org_prn()).await.unwrap();
        assert_eq!(got.models.len(), 2);
        assert_eq!(got.credentials.iter().map(|c| c.id).collect::<Vec<_>>(), [credential]);
        assert_eq!(got.blobs.len(), 1);
    }

    #[tokio::test]
    async fn scope_model_routes_of_an_unknown_team_is_empty() {
        let h = harness();
        model_in(&h, &h.org_prn(), "m", RecordState::Active, RecordState::Active).await;
        h.authz.allow(Action::ReadModelRoutes, &h.org_prn());
        let unknown = TeamId::from_parts(h.org.uuid(), Uuid::from_u128(0xdead));
        let got = h.svc.scope_model_routes(&h.actor, unknown.prn()).await.unwrap();
        assert!(got.models.is_empty() && got.credentials.is_empty() && got.blobs.is_empty(), "{got:?}");
        // The control: the org of the same call is not empty.
        assert_eq!(h.svc.scope_model_routes(&h.actor, &h.org_prn()).await.unwrap().models.len(), 1);
    }

    #[tokio::test]
    async fn route_credential_checks_read_model_routes_before_it_reads() {
        let h = harness();
        model_in(&h, &h.org_prn(), "m", RecordState::Active, RecordState::Active).await;
        // The org admin holds ManageModels and ReadModels, not ReadModelRoutes. The answer is the
        // same for an id that does not exist.
        for scope in [h.org_prn(), h.team.prn().clone(), h.project.prn().clone()] {
            h.authz.allow(Action::ReadModels, &scope);
            assert_eq!(h.svc.route_credential(&h.actor, &scope, Uuid::from_u128(0xdead)).await.unwrap_err(), TenancyError::Forbidden);
            assert_eq!(h.authz.checks().last(), Some(&(Action::ReadModelRoutes, h.org_prn().canonical())), "{}", scope.canonical());
        }
    }

    #[tokio::test]
    async fn route_credential_returns_the_stored_credential_of_the_scope() {
        let h = harness();
        model_in(&h, h.project.prn(), "off", RecordState::Active, RecordState::Disabled).await;
        model_in(&h, &h.org_prn(), "on", RecordState::Active, RecordState::Active).await;
        h.authz.allow(Action::ReadModelRoutes, &h.org_prn());
        let (set, _) = h.svc.model_routes(&h.actor, h.org.uuid()).await.unwrap();
        let of = |owner| set.credentials.iter().find(|c| c.owner == owner).expect("a credential").clone();
        let (org_key, project_key) = (of(OwnerScope::Org), of(OwnerScope::Project(h.project.uuid())));

        let got = h.svc.route_credential(&h.actor, &h.org_prn(), org_key.id).await.unwrap();
        assert_eq!((got.org, &got.credential, got.blob.is_some()), (h.org.uuid(), &org_key, true));
        let shown = format!("{got:?}");
        assert!(shown.contains("sealed: true") && !shown.contains("blob"), "{shown}");
        let got = h.svc.route_credential(&h.actor, h.project.prn(), project_key.id).await.unwrap();
        assert_eq!((&got.credential, got.blob), (&project_key, None), "a disabled credential has no blob");

        for (scope, id) in [
            (h.org_prn(), project_key.id),
            (h.project.prn().clone(), org_key.id),
            (h.team.prn().clone(), org_key.id),
            (h.org_prn(), Uuid::from_u128(0xdead)),
        ] {
            assert_eq!(
                h.svc.route_credential(&h.actor, &scope, id).await.unwrap_err(),
                TenancyError::ModelCredentialNotFound,
                "{}",
                scope.canonical()
            );
        }
    }

    #[tokio::test]
    async fn route_credential_refuses_a_scope_that_is_not_a_tenancy_node() {
        let h = harness();
        let got = h.svc.route_credential(&h.actor, &root_prn(), Uuid::from_u128(1)).await.unwrap_err();
        assert!(matches!(got, TenancyError::InvalidPrn(_)), "{got:?}");
        assert!(h.authz.checks().is_empty());
    }
}
