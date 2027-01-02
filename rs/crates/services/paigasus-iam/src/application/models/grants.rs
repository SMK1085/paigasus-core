// SPDX-License-Identifier: Apache-2.0

//! The grants of the model registry: put, delete and list (SMA-986, spec section 5.1).
//!
//! **The rules of a grant.** An org model goes to a team or a project of the org. A team model
//! goes only to a project of that team. A project model cannot be granted. A model in the
//! `disabled` state can be granted. Cedar does not check the grantee, so the service does.
//!
//! **The scope.** A grant is authorized as `ManageModelGrants` at the owner scope of the MODEL.
//! The service loads the model by id, builds the PRN of its owner scope, and `owner_of` loads the
//! stored node and authorizes at the stored PRN.
//!
//! **A2.** `model_by_id` and `grants_with_models` do not limit their rows to the org of the
//! caller. So the service checks them before it uses them. A model that it loads by id gets the
//! organization and owner scope check. A grant row and a listed model get the organization check.
//! For a list by owner, the `Owner` filter limits the rows to the stored organization and scope.
//! A put reads the model again in its transaction, after `lock_org`.
//!
//! **A grantee.** The grantee is loaded from storage. A grantee that does not exist, has another
//! org or another team than the rules allow, or has a PRN that differs from the stored PRN, is
//! `model-grant-invalid`. An organization is never a grantee.

use paigasus_iam_core::model_registry::{GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelRow, OwnerScope};
use paigasus_iam_core::{Action, Clock, IdGenerator, OrganizationId, ProjectId, TeamId, TenancyNodeRef};
use paigasus_kernel::Prn;
use serde_json::json;
use uuid::Uuid;

use super::{ModelRegistryService, Owner, PutOutcome};
use crate::application::error::TenancyError;

/// What `list_grants` lists the grants of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantSubject {
    /// The grants of one model.
    Model(Uuid),
    /// The grants that one team or project received.
    Grantee(Prn),
    /// The grants of the models that one scope owns.
    Owner(Prn),
}

/// The answer of `list_grants`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantList {
    /// The grants, oldest first.
    pub grants: Vec<GrantRow>,
    /// Each model of `grants` one time, by name.
    pub models: Vec<GrantedModelRow>,
}

/// A grantee, as storage holds it.
struct StoredGrantee {
    grantee: Grantee,
    org: Uuid,
    /// The team of a project grantee.
    team: Option<Uuid>,
    prn: Prn,
}

/// The PRN of an owner scope of `org`.
pub(super) fn scope_prn(org: Uuid, owner: OwnerScope) -> Prn {
    match owner {
        OwnerScope::Org => OrganizationId::from_uuid(org).prn().clone(),
        OwnerScope::Team(t) => TeamId::from_parts(org, t).prn().clone(),
        OwnerScope::Project(p) => ProjectId::from_parts(org, p).prn().clone(),
    }
}

/// A2: a row that a grant call reads must belong to the stored owner scope of the model.
fn check_model_owner(model: &ModelRow, owner: &Owner) -> Result<(), TenancyError> {
    if model.org != owner.org || model.owner != owner.scope {
        tracing::error!(model_id = %model.id, "a model row is not in the owner scope that its grant call authorized");
        return Err(TenancyError::Internal);
    }
    Ok(())
}

/// A2: a grant row must belong to the org of its model.
fn check_grant_org(grant: &GrantRow, owner: &Owner) -> Result<(), TenancyError> {
    if grant.org != owner.org {
        tracing::error!(grant_id = %grant.id, "a grant row is not in the organization of its model");
        return Err(TenancyError::Internal);
    }
    Ok(())
}

/// A2: a listed model must belong to the org of its grant call.
fn check_listed_model_org(model: &GrantedModelRow, owner: &Owner) -> Result<(), TenancyError> {
    if model.org != owner.org {
        tracing::error!(model_id = %model.id, "a granted model row is not in the organization of its grant call");
        return Err(TenancyError::Internal);
    }
    Ok(())
}

/// The rule of spec section 5.1: may `grantee` receive a grant of a model of `owner`?
fn check_rule(owner: &Owner, grantee: &StoredGrantee) -> Result<(), TenancyError> {
    if grantee.org != owner.org {
        return Err(TenancyError::ModelGrantInvalid);
    }
    match (owner.scope, grantee.grantee) {
        (OwnerScope::Org, _) => Ok(()),
        (OwnerScope::Team(t), Grantee::Project(_)) if grantee.team == Some(t) => Ok(()),
        _ => Err(TenancyError::ModelGrantInvalid),
    }
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    /// Loads the model of a grant call and authorizes `action` at its stored owner scope.
    async fn model_and_owner(&self, actor: &Prn, model_id: Uuid, action: Action, operation: &'static str) -> Result<(ModelRow, Owner), TenancyError> {
        let model = self.repo.model_by_id(model_id).await?.ok_or(TenancyError::NotFound)?;
        let owner = self.owner_of(actor, &scope_prn(model.org, model.owner), action, operation).await?;
        check_model_owner(&model, &owner)?;
        Ok((model, owner))
    }

    /// Loads a grantee node from storage. Only a team or a project is a grantee. A node that does
    /// not exist, or whose stored PRN differs from `prn`, is `model-grant-invalid`.
    async fn stored_grantee(&self, prn: &Prn) -> Result<StoredGrantee, TenancyError> {
        let stored = match TenancyNodeRef::from_prn(prn.clone())? {
            TenancyNodeRef::Organization(_) => return Err(TenancyError::ModelGrantInvalid),
            TenancyNodeRef::Team(id) => {
                let node = self.scopes.teams.find(id.uuid()).await?.ok_or(TenancyError::ModelGrantInvalid)?.node;
                StoredGrantee {
                    grantee: Grantee::Team(node.id.uuid()),
                    org: node.id.org_uuid(),
                    team: None,
                    prn: node.id.prn().clone(),
                }
            }
            TenancyNodeRef::Project(id) => {
                let node = self.scopes.projects.find(id.uuid()).await?.ok_or(TenancyError::ModelGrantInvalid)?.node;
                StoredGrantee {
                    grantee: Grantee::Project(node.id.uuid()),
                    org: node.id.org_uuid(),
                    team: Some(node.team_id.uuid()),
                    prn: node.id.prn().clone(),
                }
            }
        };
        if stored.prn.canonical() != prn.canonical() {
            return Err(TenancyError::ModelGrantInvalid);
        }
        Ok(stored)
    }

    /// Grants a model to a team or a project. Authorized as `ManageModelGrants` at the owner
    /// scope of the model. `created` is `false` when the grant exists; then nothing is written.
    /// The 1001st grant of an organization is `model-grant-limit-exceeded`.
    pub async fn put_grant(&self, actor: &Prn, model_id: Uuid, grantee: &Prn) -> Result<PutOutcome<GrantRow>, TenancyError> {
        let (_, owner) = self.model_and_owner(actor, model_id, Action::ManageModelGrants, "PutModelGrant").await?;
        let stored = self.stored_grantee(grantee).await?;
        check_rule(&owner, &stored)?;

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        // The org advisory lock serializes every writer of this org, so the model and its grants
        // cannot change between this read and the write below. The reads run on `tx`, the
        // connection that holds the lock: a pool read would need a second connection, and writers
        // that wait for the lock can hold every connection of the pool.
        let model = self.repo.model_by_id_in(&*tx, model_id).await?.ok_or(TenancyError::NotFound)?;
        check_model_owner(&model, &owner)?;
        let existing = self.repo.grants_of_model_in(&*tx, model_id).await?;
        for g in &existing {
            check_grant_org(g, &owner)?;
        }
        if let Some(found) = existing.into_iter().find(|g| g.grantee == stored.grantee) {
            // Nothing to write: drop the transaction, with no audit entry and no event.
            return Ok(PutOutcome { record: found, created: false });
        }
        if self.repo.grant_count_in(&*tx, owner.org).await? >= self.limits.max_model_grants {
            return Err(TenancyError::ModelGrantLimitExceeded);
        }
        let now = self.clock.now();
        let row = GrantRow {
            id: self.ids.new_model_record_id(),
            org: owner.org,
            model_id,
            grantee: stored.grantee,
            created_at: now,
            created_by: actor.canonical(),
        };
        if !self.repo.insert_grant_in(&*tx, &row).await? {
            return Ok(PutOutcome { record: row, created: false });
        }
        let detail = json!({"model_id": model.id, "model": model.name, "grantee": stored.prn.canonical()});
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "PutModelGrant", detail, corr, now).await?;
        tx.commit().await?;
        Ok(PutOutcome { record: row, created: true })
    }

    /// Removes a grant. `Ok(false)` when no such grant exists; then nothing is written.
    /// Authorized as `ManageModelGrants` at the owner scope of the model.
    pub async fn delete_grant(&self, actor: &Prn, model_id: Uuid, grantee: &Prn) -> Result<bool, TenancyError> {
        let (_, owner) = self.model_and_owner(actor, model_id, Action::ManageModelGrants, "DeleteModelGrant").await?;
        let stored = self.stored_grantee(grantee).await?;
        if stored.org != owner.org {
            return Err(TenancyError::ModelGrantInvalid);
        }

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, owner.org).await?;
        let model = self.repo.model_by_id_in(&*tx, model_id).await?.ok_or(TenancyError::NotFound)?;
        check_model_owner(&model, &owner)?;
        let now = self.clock.now();
        if !self.repo.delete_grant_in(&*tx, model_id, stored.grantee).await? {
            return Ok(false);
        }
        let detail = json!({"model_id": model.id, "model": model.name, "grantee": stored.prn.canonical()});
        self.record_model_write(&*tx, actor, &owner.resource, owner.org, "DeleteModelGrant", detail, corr, now).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// The grants of one model, the grants that one team or project received, or the grants of
    /// the models that one scope owns, with the granted models. Authorized as `ReadModels` at the
    /// owner scope of the model, at the grantee, or at the owner scope. A project owns no grants.
    pub async fn list_grants(&self, actor: &Prn, subject: GrantSubject) -> Result<GrantList, TenancyError> {
        let (owner, filter) = match subject {
            GrantSubject::Model(id) => {
                let (_, owner) = self.model_and_owner(actor, id, Action::ReadModels, "ListModelGrants").await?;
                (owner, GrantFilter::Model(id))
            }
            GrantSubject::Grantee(prn) => {
                let owner = self.owner_of(actor, &prn, Action::ReadModels, "ListModelGrants").await?;
                let grantee = match owner.scope {
                    OwnerScope::Org => return Err(TenancyError::ModelGrantInvalid),
                    OwnerScope::Team(t) => Grantee::Team(t),
                    OwnerScope::Project(p) => Grantee::Project(p),
                };
                (owner, GrantFilter::Grantee(grantee))
            }
            GrantSubject::Owner(prn) => {
                let owner = self.owner_of(actor, &prn, Action::ReadModels, "ListModelGrants").await?;
                let filter = GrantFilter::Owner { org: owner.org, owner: owner.scope };
                (owner, filter)
            }
        };
        let (grants, models) = self.repo.grants_with_models(filter).await?;
        for g in &grants {
            check_grant_org(g, &owner)?;
        }
        for m in &models {
            check_listed_model_org(m, &owner)?;
        }
        Ok(GrantList { grants, models })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryModelRegistry, SeqIds, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use crate::application::models::models::{ApiSupportInput, ModelInput, PriceInput};
    use crate::application::models::{FileSealer, ModelLimits, ModelRegistryDeps, SecretInput};
    use async_trait::async_trait;
    use paigasus_iam_core::model_registry::{
        CallerScope, CredentialRow, GrantFilter, GrantedModelRow, ModelProvider, ModelRegistryRepository, ModelView, RecordState, RouteCredential, RouteSet, SealedBlobs,
    };
    use paigasus_iam_core::{EventType, RepositoryError, Transaction};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use zeroize::Zeroizing;

    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";

    struct H {
        svc: ModelRegistryService<SeqIds, FixedClock>,
        authz: FakeAuthorizer,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        store: TenancyStore,
        org: OrganizationId,
        org_b: OrganizationId,
        team: TeamId,
        team2: TeamId,
        team_b: TeamId,
        project: ProjectId,
        project2: ProjectId,
        project_b: ProjectId,
        actor: Prn,
        _dir: tempfile::TempDir,
    }

    impl H {
        fn org_prn(&self) -> Prn {
            self.org.prn().clone()
        }
    }

    fn harness() -> H {
        harness_with(|repo| Arc::new(repo))
    }

    fn harness_with(wrap: impl FnOnce(InMemoryModelRegistry) -> Arc<dyn ModelRegistryRepository>) -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let org_b = seed_org(&store, 101);
        let team = seed_team(&store, &org, 200);
        let team2 = seed_team(&store, &org, 201);
        let team_b = seed_team(&store, &org_b, 202);
        let project = seed_project(&store, &team, 300);
        let project2 = seed_project(&store, &team2, 301);
        let project_b = seed_project(&store, &team_b, 302);
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("model.pub");
        let bytes: Vec<u8> = (0..PK1.len()).step_by(2).map(|i| u8::from_str_radix(&PK1[i..i + 2], 16).unwrap()).collect();
        std::fs::write(&key_path, bytes).unwrap();
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let svc = ModelRegistryService::new(ModelRegistryDeps {
            repo: wrap(InMemoryModelRegistry::default()),
            usage_exports: Arc::new(crate::application::fakes::InMemoryUsageExports::new(&Default::default())),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            outbox: Arc::new(outbox.clone()),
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
            audit,
            outbox,
            uow,
            store,
            org,
            org_b,
            team,
            team2,
            team_b,
            project,
            project2,
            project_b,
            actor: Prn::build("iam", "", None, "principal", Uuid::from_u128(9)).unwrap(),
            _dir: dir,
        };
        // The fake authorizer keys on the action and the resource only. A test allows
        // `ManageModelGrants` where it needs it, so a missing grant shows as `Forbidden`.
        h.authz.allow(Action::ManageModels, &h.org_prn());
        h.authz.allow(Action::ReadModels, &h.org_prn());
        h
    }

    /// A model in `scope`, made by the harness actor. The actor needs `ManageModels` there.
    async fn model_in(h: &H, scope: &Prn, name: &str, state: RecordState) -> Uuid {
        let cred = h
            .svc
            .put_credential(
                &h.actor,
                scope,
                None,
                &format!("k-{name}"),
                ModelProvider::Anthropic,
                None,
                RecordState::Active,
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
                    state,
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

    async fn org_model(h: &H) -> Uuid {
        model_in(h, &h.org_prn(), "m", RecordState::Active).await
    }

    async fn team_model(h: &H) -> Uuid {
        h.authz.allow(Action::ManageModels, h.team.prn());
        model_in(h, h.team.prn(), "tm", RecordState::Active).await
    }

    fn allow_grants_at(h: &H, scope: &Prn) {
        h.authz.allow(Action::ManageModelGrants, scope);
        h.authz.allow(Action::ReadModels, scope);
    }

    async fn grants_of(h: &H, model: Uuid) -> Vec<GrantRow> {
        h.svc.list_grants(&h.actor, GrantSubject::Model(model)).await.unwrap().grants
    }

    #[tokio::test]
    async fn an_org_model_can_be_granted_to_a_team_and_to_a_project() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        let commits = h.uow.commits();
        let audit_before = h.audit.0.lock().unwrap().len();
        let events_before = h.outbox.0.lock().unwrap().len();

        let to_team = h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        assert!(to_team.created);
        assert_eq!(to_team.record.grantee, Grantee::Team(h.team.uuid()));
        assert_eq!(to_team.record.org, h.org.uuid());
        assert_eq!(to_team.record.model_id, m);
        // An org model goes to a project of ANY team of the org.
        let to_project = h.svc.put_grant(&h.actor, m, h.project2.prn()).await.unwrap();
        assert!(to_project.created);
        assert_eq!(to_project.record.grantee, Grantee::Project(h.project2.uuid()));

        assert_eq!(h.uow.commits(), commits + 2);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), audit_before + 2);
        let entry = audit.last().unwrap();
        assert_eq!(entry.action, "PutModelGrant");
        assert_eq!(entry.resource_prn.as_deref(), Some(h.org.canonical().as_str()));
        assert_eq!(entry.detail["grantee"], h.project2.canonical());
        assert_eq!(entry.detail["model"], "m");
        assert!(!entry.detail.to_string().contains("TOPSECRET"));
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), events_before + 2);
        let ev = events.last().unwrap();
        assert_eq!(ev.event_type, EventType::ModelsChanged);
        assert_eq!(ev.correlation_id, entry.correlation_id);

        assert_eq!(grants_of(&h, m).await.len(), 2);
        // The grants that a grantee received: authorized at the grantee.
        h.authz.allow(Action::ReadModels, h.team.prn());
        let received = h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.team.prn().clone())).await.unwrap();
        assert_eq!(received.grants, vec![to_team.record]);
        assert_eq!(received.models.iter().map(|r| (r.id, r.name.as_str())).collect::<Vec<_>>(), [(m, "m")]);
        // Two grants of one model give one model entry.
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Model(m)).await.unwrap().models.len(), 1);
    }

    #[tokio::test]
    async fn a_team_model_to_a_project_of_another_team_fails_with_grant_invalid() {
        let h = harness();
        let m = team_model(&h).await;
        allow_grants_at(&h, h.team.prn());
        let commits = h.uow.commits();
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project2.prn()).await, Err(TenancyError::ModelGrantInvalid));
        // A team is not a grantee of a team model either, not even its own.
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team2.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.uow.commits(), commits);
        assert!(grants_of(&h, m).await.is_empty());
        // The project of the own team is fine: the same model, the same caller.
        assert!(h.svc.put_grant(&h.actor, m, h.project.prn()).await.unwrap().created);
    }

    #[tokio::test]
    async fn a_project_model_cannot_be_granted() {
        let h = harness();
        h.authz.allow(Action::ManageModels, h.project.prn());
        allow_grants_at(&h, h.project.prn());
        let m = model_in(&h, h.project.prn(), "pm", RecordState::Active).await;
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project2.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn a_grant_to_a_node_of_another_org_fails() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team_b.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project_b.prn()).await, Err(TenancyError::ModelGrantInvalid));
        // An organization is never a grantee.
        assert_eq!(h.svc.put_grant(&h.actor, m, h.org_b.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, m, &h.org_prn()).await, Err(TenancyError::ModelGrantInvalid));
        // A node that does not exist is invalid too.
        let ghost = TeamId::from_parts(h.org.uuid(), Uuid::from_u128(4040));
        assert_eq!(h.svc.put_grant(&h.actor, m, ghost.prn()).await, Err(TenancyError::ModelGrantInvalid));
        // A real team under a forged org slot: the stored PRN differs.
        let forged = TeamId::from_parts(h.org_b.uuid(), h.team.uuid());
        assert_eq!(h.svc.put_grant(&h.actor, m, forged.prn()).await, Err(TenancyError::ModelGrantInvalid));
        // The delete rule is the same.
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.team_b.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn a_grant_cannot_reference_a_model_of_another_org() {
        let h = harness();
        let model_a = org_model(&h).await;
        // The caller manages grants in org B only. The check is at the owner scope of the model,
        // which is org A.
        allow_grants_at(&h, h.org_b.prn());
        assert_eq!(h.svc.put_grant(&h.actor, model_a, h.team_b.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete_grant(&h.actor, model_a, h.team_b.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Model(model_a)).await.map(|v| (v.grants.len(), v.models.len())), Ok((0, 0)));
        assert!(h.authz.checks().contains(&(Action::ManageModelGrants, h.org.canonical())));
        // A caller who may manage grants in both orgs still cannot cross: the grantee of org B
        // is not in org A, and a model of org B does not take a grantee of org A.
        allow_grants_at(&h, &h.org_prn());
        assert_eq!(h.svc.put_grant(&h.actor, model_a, h.team_b.prn()).await, Err(TenancyError::ModelGrantInvalid));
        h.authz.allow(Action::ManageModels, h.org_b.prn());
        let model_b = model_in(&h, h.org_b.prn(), "mb", RecordState::Active).await;
        assert_eq!(h.svc.put_grant(&h.actor, model_b, h.team.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert_eq!(h.svc.put_grant(&h.actor, model_b, h.project.prn()).await, Err(TenancyError::ModelGrantInvalid));
        assert!(h.svc.put_grant(&h.actor, model_b, h.team_b.prn()).await.unwrap().created);
        assert!(grants_of(&h, model_a).await.is_empty());
        assert_eq!(grants_of(&h, model_b).await.len(), 1);
    }

    #[tokio::test]
    async fn an_unknown_model_is_not_found() {
        let h = harness();
        allow_grants_at(&h, &h.org_prn());
        let ghost = Uuid::from_u128(777);
        assert_eq!(h.svc.put_grant(&h.actor, ghost, h.team.prn()).await, Err(TenancyError::NotFound));
        assert_eq!(h.svc.delete_grant(&h.actor, ghost, h.team.prn()).await, Err(TenancyError::NotFound));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Model(ghost)).await, Err(TenancyError::NotFound));
    }

    #[tokio::test]
    async fn a_project_admin_cannot_make_a_grant() {
        let h = harness();
        h.authz.allow(Action::ManageModels, h.project.prn());
        h.authz.allow(Action::ReadModels, h.project.prn());
        let m = model_in(&h, h.project.prn(), "pm", RecordState::Active).await;
        // A project admin has no ManageModelGrants: the call stops at the authorizer, before the
        // rule of the grantee.
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project2.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.project2.prn()).await, Err(TenancyError::Forbidden));
        assert!(h.authz.checks().contains(&(Action::ManageModelGrants, h.project.canonical())));
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn a_team_admin_can_grant_a_team_model_to_its_project() {
        let h = harness();
        let m = team_model(&h).await;
        // The team admin has the grant at the team and nowhere else.
        allow_grants_at(&h, h.team.prn());
        let got = h.svc.put_grant(&h.actor, m, h.project.prn()).await.unwrap();
        assert!(got.created);
        assert_eq!(got.record.grantee, Grantee::Project(h.project.uuid()));
        assert_eq!(got.record.created_by, h.actor.canonical());
        let entry = h.audit.0.lock().unwrap().last().unwrap().clone();
        assert_eq!(entry.resource_prn.as_deref(), Some(h.team.canonical().as_str()));
        assert!(h.authz.checks().contains(&(Action::ManageModelGrants, h.team.canonical())));
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.project.prn()).await, Ok(true));
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn a_team_admin_cannot_grant_an_org_model() {
        let h = harness();
        let m = org_model(&h).await;
        // The grant is at the team only. The model is an org model, so the check is at the org.
        allow_grants_at(&h, h.team.prn());
        assert_eq!(h.svc.put_grant(&h.actor, m, h.project.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.project.prn()).await, Err(TenancyError::Forbidden));
        assert!(h.authz.checks().contains(&(Action::ManageModelGrants, h.org.canonical())));
        // The harness has ReadModels at the org, so the list works and shows nothing was written.
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn a_disabled_model_can_be_granted() {
        let h = harness();
        let m = model_in(&h, &h.org_prn(), "off", RecordState::Disabled).await;
        allow_grants_at(&h, &h.org_prn());
        assert!(h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap().created);
        assert_eq!(grants_of(&h, m).await.len(), 1);
    }

    #[tokio::test]
    async fn the_1001st_grant_is_refused() {
        let h = harness();
        allow_grants_at(&h, &h.org_prn());
        let m = org_model(&h).await;
        let mut teams = Vec::new();
        for n in 0..1001u128 {
            teams.push(seed_team(&h.store, &h.org, 10_000 + n));
        }
        for t in &teams[..1000] {
            assert!(h.svc.put_grant(&h.actor, m, t.prn()).await.unwrap().created);
        }
        let commits = h.uow.commits();
        let audit = h.audit.0.lock().unwrap().len();
        assert_eq!(h.svc.put_grant(&h.actor, m, teams[1000].prn()).await, Err(TenancyError::ModelGrantLimitExceeded));
        assert_eq!(h.uow.commits(), commits);
        assert_eq!(h.audit.0.lock().unwrap().len(), audit);
        assert_eq!(grants_of(&h, m).await.len(), 1000);
        // An existing grant is not a new grant: it is not refused at the limit.
        assert!(!h.svc.put_grant(&h.actor, m, teams[0].prn()).await.unwrap().created);
        // The count is for each org: org B still takes a grant.
        h.authz.allow(Action::ManageModels, h.org_b.prn());
        allow_grants_at(&h, h.org_b.prn());
        let mb = model_in(&h, h.org_b.prn(), "mb", RecordState::Active).await;
        assert!(h.svc.put_grant(&h.actor, mb, h.team_b.prn()).await.unwrap().created);
        // A delete frees one place.
        assert_eq!(h.svc.delete_grant(&h.actor, m, teams[0].prn()).await, Ok(true));
        assert!(h.svc.put_grant(&h.actor, m, teams[1000].prn()).await.unwrap().created);
    }

    #[tokio::test]
    async fn a_second_identical_grant_returns_created_false() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        let first = h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        let commits = h.uow.commits();
        let audit = h.audit.0.lock().unwrap().len();
        let events = h.outbox.0.lock().unwrap().len();
        let second = h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        assert!(!second.created);
        assert_eq!(second.record, first.record);
        assert_eq!(h.uow.commits(), commits);
        assert_eq!(h.audit.0.lock().unwrap().len(), audit);
        assert_eq!(h.outbox.0.lock().unwrap().len(), events);
        assert_eq!(grants_of(&h, m).await.len(), 1);
    }

    #[tokio::test]
    async fn delete_removes_the_grant_and_an_absent_grant_writes_nothing() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        let commits = h.uow.commits();
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.team.prn()).await, Ok(false));
        assert_eq!(h.uow.commits(), commits);
        h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.team.prn()).await, Ok(true));
        assert_eq!(h.audit.0.lock().unwrap().last().unwrap().action, "DeleteModelGrant");
        assert_eq!(h.outbox.0.lock().unwrap().last().unwrap().event_type, EventType::ModelsChanged);
        assert!(grants_of(&h, m).await.is_empty());
    }

    #[tokio::test]
    async fn list_grants_by_grantee_needs_read_models_at_the_grantee() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        h.svc.put_grant(&h.actor, m, h.project.prn()).await.unwrap();
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.project.prn().clone())).await, Err(TenancyError::Forbidden));
        h.authz.allow(Action::ReadModels, h.project.prn());
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.project.prn().clone())).await.unwrap().grants.len(), 1);
        // An organization has no received grants.
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.org_prn())).await, Err(TenancyError::ModelGrantInvalid));
    }

    #[tokio::test]
    async fn list_by_owner_authorizes_read_models_at_the_owner() {
        let h = harness();
        let org_m = org_model(&h).await;
        let team_m = team_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        allow_grants_at(&h, h.team.prn());
        let org_grant = h.svc.put_grant(&h.actor, org_m, h.team2.prn()).await.unwrap().record;
        let team_grant = h.svc.put_grant(&h.actor, team_m, h.project.prn()).await.unwrap().record;

        let by_org = h.svc.list_grants(&h.actor, GrantSubject::Owner(h.org_prn())).await.unwrap();
        assert_eq!(by_org.grants, vec![org_grant]);
        assert_eq!(by_org.models.iter().map(|m| (m.id, m.owner)).collect::<Vec<_>>(), [(org_m, OwnerScope::Org)]);
        let by_team = h.svc.list_grants(&h.actor, GrantSubject::Owner(h.team.prn().clone())).await.unwrap();
        assert_eq!(by_team.grants, vec![team_grant]);
        assert_eq!(by_team.models.iter().map(|m| (m.id, m.owner)).collect::<Vec<_>>(), [(team_m, OwnerScope::Team(h.team.uuid()))]);
        assert!(h.authz.checks().contains(&(Action::ReadModels, h.team.canonical())));

        // No ReadModels at the other team, or in the other org.
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Owner(h.team2.prn().clone())).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Owner(h.org_b.prn().clone())).await, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn list_by_owner_of_a_project_is_empty() {
        let h = harness();
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        h.svc.put_grant(&h.actor, m, h.project.prn()).await.unwrap();
        // The authorization check is first: a project owns no grants, but a denied caller learns nothing.
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Owner(h.project.prn().clone())).await, Err(TenancyError::Forbidden));
        h.authz.allow(Action::ReadModels, h.project.prn());
        let got = h.svc.list_grants(&h.actor, GrantSubject::Owner(h.project.prn().clone())).await;
        assert_eq!(got, Ok(GrantList { grants: vec![], models: vec![] }));
    }

    #[tokio::test]
    async fn a_grantee_reader_sees_a_disabled_model_by_name() {
        let h = harness();
        let m = model_in(&h, &h.org_prn(), "off", RecordState::Disabled).await;
        allow_grants_at(&h, &h.org_prn());
        h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        // The reader of the grantee has no right at the owner scope of the model.
        h.authz.allow(Action::ReadModels, h.team.prn());
        let got = h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.team.prn().clone())).await.unwrap();
        assert_eq!(
            got.models,
            vec![GrantedModelRow {
                id: m,
                org: h.org.uuid(),
                owner: OwnerScope::Org,
                name: "off".to_owned(),
                provider: ModelProvider::Anthropic,
                state: RecordState::Disabled,
                credential_state: RecordState::Active,
            }]
        );
    }

    #[tokio::test]
    async fn a_listed_model_of_another_org_from_the_repository_is_refused() {
        let (h, repo) = faulty_with(usize::MAX, false);
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        h.authz.allow(Action::ReadModels, h.team.prn());
        h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap();
        repo.wrong_listed_model_org.store(true, Ordering::SeqCst);
        for subject in [GrantSubject::Model(m), GrantSubject::Grantee(h.team.prn().clone()), GrantSubject::Owner(h.org_prn())] {
            assert_eq!(h.svc.list_grants(&h.actor, subject).await, Err(TenancyError::Internal));
        }
    }

    /// Delegates to the in-memory repository. `model_by_id` returns the real row on the first
    /// call and a row of another org on later calls, and the grant reads rewrite the org of
    /// their rows: repository defects that the guards of the service must catch.
    struct Faulty {
        inner: InMemoryModelRegistry,
        model_calls: AtomicUsize,
        flip_model_after: usize,
        wrong_grant_org: bool,
        /// `lock_org` ran. With `pool_after_lock`, a pool read (not `_in`) after it fails: in
        /// production it needs a second connection while the lock holder keeps one.
        locked: AtomicBool,
        pool_after_lock: AtomicBool,
        /// `grants_with_models` rewrites the org of its model rows.
        wrong_listed_model_org: AtomicBool,
    }

    impl Faulty {
        /// Fail each pool read after the next `lock_org`, from now on.
        fn arm_pool_after_lock(&self) {
            self.locked.store(false, Ordering::SeqCst);
            self.pool_after_lock.store(true, Ordering::SeqCst);
        }

        fn pool_read(&self) -> Result<(), RepositoryError> {
            if self.pool_after_lock.load(Ordering::SeqCst) && self.locked.load(Ordering::SeqCst) {
                return Err(RepositoryError::Backend("a pool read after lock_org".into()));
            }
            Ok(())
        }

        async fn faulted_model(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
            let call = self.model_calls.fetch_add(1, Ordering::SeqCst);
            let mut row = self.inner.model_by_id(id).await?;
            if call >= self.flip_model_after
                && let Some(r) = row.as_mut()
            {
                r.owner = OwnerScope::Team(Uuid::from_u128(4242));
            }
            Ok(row)
        }

        fn fault_grants(&self, rows: &mut [GrantRow]) {
            if self.wrong_grant_org {
                for r in rows {
                    r.org = Uuid::from_u128(999);
                }
            }
        }
    }

    #[async_trait]
    impl ModelRegistryRepository for Faulty {
        async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError> {
            self.locked.store(true, Ordering::SeqCst);
            self.inner.lock_org(tx, org).await
        }
        async fn credentials_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.inner.credentials_in(tx, org, owner).await
        }
        async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.inner.credentials(org, owner).await
        }
        async fn credential_by_id_in(&self, tx: &dyn Transaction, org: Uuid, id: Uuid) -> Result<Option<CredentialRow>, RepositoryError> {
            self.inner.credential_by_id_in(tx, org, id).await
        }
        async fn upsert_credential_in(&self, tx: &dyn Transaction, row: &CredentialRow) -> Result<(), RepositoryError> {
            self.inner.upsert_credential_in(tx, row).await
        }
        async fn delete_credential_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
            self.inner.delete_credential_in(tx, id).await
        }
        async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError> {
            self.inner.reseal_candidates(header, after, limit).await
        }
        async fn models_in(&self, tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelRow>, RepositoryError> {
            self.inner.models_in(tx, org, owner).await
        }
        async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError> {
            self.inner.models(org, owner).await
        }
        async fn models_using_credential_in(&self, tx: &dyn Transaction, credential_id: Uuid) -> Result<Vec<String>, RepositoryError> {
            self.inner.models_using_credential_in(tx, credential_id).await
        }
        async fn model_by_id(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
            self.pool_read()?;
            self.faulted_model(id).await
        }
        /// The same fault as `model_by_id`, with one shared call count.
        async fn model_by_id_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
            self.faulted_model(id).await
        }
        async fn upsert_model_in(&self, tx: &dyn Transaction, row: &ModelRow) -> Result<(), RepositoryError> {
            self.inner.upsert_model_in(tx, row).await
        }
        async fn delete_model_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
            self.inner.delete_model_in(tx, id).await
        }
        /// The same grant fault as `grants_with_models`.
        async fn grants_of_model_in(&self, tx: &dyn Transaction, model_id: Uuid) -> Result<Vec<GrantRow>, RepositoryError> {
            let mut rows = self.inner.grants_of_model_in(tx, model_id).await?;
            self.fault_grants(&mut rows);
            Ok(rows)
        }
        async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError> {
            self.pool_read()?;
            let (mut grants, mut models) = self.inner.grants_with_models(filter).await?;
            self.fault_grants(&mut grants);
            if self.wrong_listed_model_org.load(Ordering::SeqCst) {
                for m in &mut models {
                    m.org = Uuid::from_u128(999);
                }
            }
            Ok((grants, models))
        }
        async fn grant_count_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<usize, RepositoryError> {
            self.inner.grant_count_in(tx, org).await
        }
        async fn insert_grant_in(&self, tx: &dyn Transaction, row: &GrantRow) -> Result<bool, RepositoryError> {
            self.inner.insert_grant_in(tx, row).await
        }
        async fn delete_grant_in(&self, tx: &dyn Transaction, model_id: Uuid, grantee: Grantee) -> Result<bool, RepositoryError> {
            self.inner.delete_grant_in(tx, model_id, grantee).await
        }
        async fn route_set(&self, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
            self.inner.route_set(org).await
        }
        async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
            self.inner.scope_route_set(org, caller, blobs).await
        }
        async fn route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError> {
            self.inner.route_credential(org, owner, id).await
        }
    }

    fn faulty(flip_model_after: usize, wrong_grant_org: bool) -> H {
        faulty_with(flip_model_after, wrong_grant_org).0
    }

    /// [`faulty`], and the repository, to arm its pool fault.
    fn faulty_with(flip_model_after: usize, wrong_grant_org: bool) -> (H, Arc<Faulty>) {
        let cell: Arc<std::sync::OnceLock<Arc<Faulty>>> = Arc::default();
        let seen = Arc::clone(&cell);
        let h = harness_with(move |inner| {
            let repo = Arc::new(Faulty {
                inner,
                model_calls: AtomicUsize::new(0),
                flip_model_after,
                wrong_grant_org,
                locked: AtomicBool::new(false),
                pool_after_lock: AtomicBool::new(false),
                wrong_listed_model_org: AtomicBool::new(false),
            });
            seen.set(Arc::clone(&repo)).unwrap_or_else(|_| panic!("one repository"));
            repo
        });
        let repo = Arc::clone(cell.get().expect("the harness built the repository"));
        (h, repo)
    }

    /// The reads of `put_grant` and `delete_grant` after `lock_org` run on the transaction. A
    /// pool read there needs a second connection, and writers that wait for the lock can hold the
    /// whole pool, so the lock holder would wait for the pool timeout.
    #[tokio::test]
    async fn the_grant_writes_read_on_the_transaction_after_the_lock() {
        let (h, repo) = faulty_with(usize::MAX, false);
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        repo.arm_pool_after_lock();
        assert!(h.svc.put_grant(&h.actor, m, h.team.prn()).await.expect("no pool read after the lock").created);
        repo.arm_pool_after_lock();
        assert!(!h.svc.put_grant(&h.actor, m, h.team.prn()).await.expect("no pool read after the lock").created);
        repo.arm_pool_after_lock();
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.team.prn()).await, Ok(true));
    }

    #[tokio::test]
    async fn a_model_row_that_changed_owner_inside_the_transaction_is_refused() {
        // `put_model` does not read by id. The first read of `put_grant` is call 0. The read
        // after `lock_org` is call 1, and it returns a row with another owner.
        let h = faulty(1, false);
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        let commits = h.uow.commits();
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::Internal));
        assert_eq!(h.uow.commits(), commits);
        h.authz.allow(Action::ReadModels, h.team.prn());
        let received = h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.team.prn().clone())).await;
        assert_eq!(received, Ok(GrantList { grants: vec![], models: vec![] }), "no grant was stored");
    }

    #[tokio::test]
    async fn a_model_row_of_another_owner_from_the_repository_is_refused_on_every_call() {
        let h = faulty(0, false);
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        // The row names a team that does not exist: the stored-node check refuses it first.
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::NotFound));
        assert_eq!(h.svc.delete_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::NotFound));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Model(m)).await, Err(TenancyError::NotFound));
    }

    #[tokio::test]
    async fn a_grant_row_of_another_org_from_the_repository_is_refused() {
        let h = faulty(usize::MAX, true);
        let m = org_model(&h).await;
        allow_grants_at(&h, &h.org_prn());
        h.authz.allow(Action::ReadModels, h.team.prn());
        // The first put finds no grant. The grant is stored with the right org.
        assert!(h.svc.put_grant(&h.actor, m, h.team.prn()).await.unwrap().created);
        // The repository now reports the row with another org: the guard refuses it, on the
        // second put, on the list by model and on the list by grantee.
        assert_eq!(h.svc.put_grant(&h.actor, m, h.team.prn()).await, Err(TenancyError::Internal));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Model(m)).await, Err(TenancyError::Internal));
        assert_eq!(h.svc.list_grants(&h.actor, GrantSubject::Grantee(h.team.prn().clone())).await, Err(TenancyError::Internal));
    }
}
