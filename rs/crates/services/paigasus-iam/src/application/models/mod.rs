// SPDX-License-Identifier: Apache-2.0

//! `ModelRegistryService`: the models and vendor keys of each organization, team and project
//! (SMA-986, spec sections 5.1 to 5.3).
//!
//! **The scope.** Every method takes the owner scope as a PRN: an organization, a team or a
//! project. [`ModelRegistryService::owner_of`] loads the stored node (`NotFound` when it does not
//! exist), authorizes the action at the STORED PRN, and refuses a caller PRN that differs from it
//! (`TenancyNodes::resolve_and_authorize`). So the organization of a write always comes from
//! storage, never from the caller.
//!
//! **A write.** Authorize, validate, then one transaction: `lock_org`, read the rows of the owner
//! scope, the duplicate and the limit checks, the seal, the upsert or the delete, one audit entry
//! and one `iam.policy.models.changed` event, commit. The event and the audit entry share one
//! correlation id.
//!
//! **A reseal is different** ([`reseal`], SMA-994). It authorizes at Root, and it writes the audit
//! entry but sends no event. The vendor key does not change, and a gateway opens the old blob until
//! it loads the new one. One event for each credential would empty the route caches of all gateways.
//!
//! **No row of another organization.** The repository methods that take only an id
//! (`upsert_credential_in`, `delete_credential_in`) have no org guard. So a write takes the row
//! from `credentials_in(org, owner)` of the stored owner scope, and checks its org and owner again
//! before it changes or deletes it (A2). A reseal reads the row by id and organization, and checks
//! its owner.
//!
//! **The clear key** (A1). It arrives in a `Zeroizing` buffer ([`SecretInput::Value`]), goes to
//! the sealer as `&str`, and drops at the end of the handler. No log line, error, audit entry,
//! event or `Debug` output holds it.

pub mod credentials;
mod events;
pub mod grants;
#[expect(clippy::module_inception, reason = "the plan names this file models/models.rs")]
pub mod models;
pub mod reseal;
pub mod routes;
pub mod sealer;

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use paigasus_iam_core::model_registry::{ModelRegistryRepository, OwnerScope};
use paigasus_iam_core::{Action, AuditEntry, AuditLog, AuditOutcome, Clock, IdGenerator, OrganizationId, Outbox, TenancyNodeRef, Transaction, UnitOfWork, UsageExportRepository};
use paigasus_kernel::Prn;
use uuid::Uuid;
use zeroize::Zeroizing;

pub use self::sealer::{CredentialSealer, FileSealer, SealerError, UnconfiguredSealer};
use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::tenancy_nodes::TenancyNodes;

/// The limits of the model registry, from `[models]` in the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelLimits {
    /// The most vendor keys of one owner scope.
    pub max_model_credentials: usize,
    /// The most models of one owner scope.
    pub max_models: usize,
    /// The most model grants of one organization.
    pub max_model_grants: usize,
}

/// The ports and values that [`ModelRegistryService::new`] takes.
pub struct ModelRegistryDeps<I, C> {
    pub repo: Arc<dyn ModelRegistryRepository>,
    /// The usage export targets, for the marker row of the reseal list (SMA-1178).
    pub usage_exports: Arc<dyn UsageExportRepository>,
    /// The tenancy nodes, for the stored-PRN check of the owner scope.
    pub scopes: TenancyNodes,
    pub authorize: Authorize,
    pub uow: Arc<dyn UnitOfWork>,
    pub audit: Arc<dyn AuditLog>,
    pub outbox: Arc<dyn Outbox>,
    /// Seals a vendor key to the gateway key.
    pub sealer: Arc<dyn CredentialSealer>,
    pub limits: ModelLimits,
    /// `model_credentials.allowed_source_kinds`.
    pub allowed_kinds: Vec<String>,
    pub ids: I,
    pub clock: C,
}

/// The model registry use cases.
pub struct ModelRegistryService<I: IdGenerator, C: Clock> {
    uow: Arc<dyn UnitOfWork>,
    repo: Arc<dyn ModelRegistryRepository>,
    usage_exports: Arc<dyn UsageExportRepository>,
    authorize: Authorize,
    audit: Arc<dyn AuditLog>,
    outbox: Arc<dyn Outbox>,
    ids: Arc<I>,
    clock: Arc<C>,
    sealer: Arc<dyn CredentialSealer>,
    limits: ModelLimits,
    allowed_kinds: Vec<String>,
    scopes: TenancyNodes,
}

/// An accepted put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutOutcome<T> {
    /// The record as stored.
    pub record: T,
    /// `true` when the name was new in the owner scope.
    pub created: bool,
}

/// The secret of a credential, as the request gave it.
pub enum SecretInput {
    /// A clear vendor key. It is sealed at once and dropped at the end of the handler.
    Value(Zeroizing<String>),
    /// A source kind that the request named, but that this IAM has no field for. It is always
    /// refused with `model-credential-source-unsupported`.
    Kind(String),
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(_) => f.write_str("SecretInput::Value(<redacted>)"),
            Self::Kind(kind) => f.debug_tuple("SecretInput::Kind").field(kind).finish(),
        }
    }
}

/// The change of the base URL in a secret replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseUrlChange {
    /// Keep the stored base URL.
    Keep,
    /// Store this base URL.
    Set(String),
    /// Remove the base URL.
    Clear,
}

/// The owner scope of a request, as storage holds it.
#[derive(Debug, Clone)]
struct Owner {
    org: Uuid,
    scope: OwnerScope,
    /// The stored PRN of the scope node: the resource of the audit entry.
    resource: Prn,
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    pub fn new(deps: ModelRegistryDeps<I, C>) -> Self {
        Self {
            uow: deps.uow,
            repo: deps.repo,
            usage_exports: deps.usage_exports,
            authorize: deps.authorize,
            audit: deps.audit,
            outbox: deps.outbox,
            ids: Arc::new(deps.ids),
            clock: Arc::new(deps.clock),
            sealer: deps.sealer,
            limits: deps.limits,
            allowed_kinds: deps.allowed_kinds,
            scopes: deps.scopes,
        }
    }

    /// Loads the scope node of `scope`, authorizes `action` at its stored PRN, and returns its
    /// organization and owner scope. A PRN that is not an organization, a team or a project is
    /// `invalid-prn`. An unknown node is `NotFound`.
    async fn owner_of(&self, actor: &Prn, scope: &Prn, action: Action, operation: &'static str) -> Result<Owner, TenancyError> {
        let claimed = TenancyNodeRef::from_prn(scope.clone())?;
        let stored = self.scopes.resolve_and_authorize(&self.authorize, actor, action, &claimed, operation).await?;
        Ok(match stored {
            TenancyNodeRef::Organization(id) => Owner {
                org: id.uuid(),
                scope: OwnerScope::Org,
                resource: id.prn().clone(),
            },
            TenancyNodeRef::Team(id) => Owner {
                org: id.org_uuid(),
                scope: OwnerScope::Team(id.uuid()),
                resource: id.prn().clone(),
            },
            TenancyNodeRef::Project(id) => Owner {
                org: id.org_uuid(),
                scope: OwnerScope::Project(id.uuid()),
                resource: id.prn().clone(),
            },
        })
    }

    /// The audit entry and the event of one registry write, with one correlation id. The
    /// `detail` never holds a secret, a secret hint or a sealed blob.
    #[expect(clippy::too_many_arguments, reason = "the fields of one audit entry and one event, as record_mcp_write")]
    async fn record_model_write(&self, tx: &dyn Transaction, actor: &Prn, scope: &Prn, org: Uuid, action: &str, detail: serde_json::Value, corr: Uuid, now: DateTime<Utc>) -> Result<(), TenancyError> {
        let org_id = OrganizationId::from_uuid(org);
        self.outbox.enqueue(tx, &events::models_changed(&*self.ids, corr, actor, org_id.prn(), org, now)).await?;
        self.record_model_audit(tx, actor, scope, action, detail, corr, now).await
    }

    /// The audit entry of one registry write, with no event. Only a reseal calls it directly. The
    /// `detail` never holds a secret, a secret hint or a sealed blob.
    #[expect(clippy::too_many_arguments, reason = "the fields of one audit entry")]
    async fn record_model_audit(&self, tx: &dyn Transaction, actor: &Prn, scope: &Prn, action: &str, detail: serde_json::Value, corr: Uuid, now: DateTime<Utc>) -> Result<(), TenancyError> {
        let entry = AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: Some(actor.canonical()),
            action: action.to_owned(),
            resource_prn: Some(scope.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: vec![],
            detail,
            correlation_id: Some(corr),
        };
        self.audit.record(tx, &entry).await?;
        Ok(())
    }
}
