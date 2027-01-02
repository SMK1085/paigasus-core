// SPDX-License-Identifier: Apache-2.0

//! The usage export target of an organization (SMA-1178): an organization sends its usage records
//! to a server of its own. IAM stores the target, with its secret sealed to the gateway. Nothing
//! sends a record yet.
//!
//! **One target.** An organization has at most one target. A team, a project and the platform
//! have none.
//!
//! **A write.** Authorize, validate, then one transaction: `lock_org`, read the row, check, the
//! seal, the write, one audit entry and one `iam.policy.usage_export.changed` event, commit.
//!
//! **The clear secret** arrives in a `Zeroizing` buffer, goes to the sealer as `&str`, and drops
//! at the end of the call. No log line, error, audit entry, event or `Debug` output holds it.

mod events;
pub mod input;
pub mod reseal;
pub mod routes;
pub mod targets;
#[cfg(test)]
mod testing;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use paigasus_iam_core::{AuditEntry, AuditLog, AuditOutcome, Clock, IdGenerator, OrganizationId, Outbox, TenancyNodeRef, Transaction, UnitOfWork, UsageExportRepository};
use paigasus_kernel::Prn;
use uuid::Uuid;

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::models::CredentialSealer;
use crate::application::tenancy_nodes::TenancyNodes;

/// The ports that [`UsageExportService::new`] takes.
pub struct UsageExportDeps<I, C> {
    pub repo: Arc<dyn UsageExportRepository>,
    /// The tenancy nodes, for the stored-PRN check of the organization.
    pub scopes: TenancyNodes,
    pub authorize: Authorize,
    pub uow: Arc<dyn UnitOfWork>,
    pub audit: Arc<dyn AuditLog>,
    pub outbox: Arc<dyn Outbox>,
    /// Seals a secret to the gateway key.
    pub sealer: Arc<dyn CredentialSealer>,
    pub ids: I,
    pub clock: C,
}

/// The usage export use cases.
pub struct UsageExportService<I: IdGenerator, C: Clock> {
    repo: Arc<dyn UsageExportRepository>,
    scopes: TenancyNodes,
    authorize: Authorize,
    uow: Arc<dyn UnitOfWork>,
    audit: Arc<dyn AuditLog>,
    outbox: Arc<dyn Outbox>,
    sealer: Arc<dyn CredentialSealer>,
    ids: I,
    clock: C,
}

/// The organization that `org` claims to be. A PRN of another resource is `invalid-prn`.
fn claimed_org(org: &Prn) -> Result<OrganizationId, TenancyError> {
    match TenancyNodeRef::from_prn(org.clone())? {
        TenancyNodeRef::Organization(id) => Ok(id),
        TenancyNodeRef::Team(_) | TenancyNodeRef::Project(_) => Err(TenancyError::InvalidPrn(org.canonical())),
    }
}

/// The organization id of an organization PRN. Another resource is `invalid-prn`.
fn org_uuid(org: &Prn) -> Result<Uuid, TenancyError> {
    claimed_org(org).map(|id| id.uuid())
}

impl<I: IdGenerator, C: Clock> UsageExportService<I, C> {
    pub fn new(deps: UsageExportDeps<I, C>) -> Self {
        Self {
            repo: deps.repo,
            scopes: deps.scopes,
            authorize: deps.authorize,
            uow: deps.uow,
            audit: deps.audit,
            outbox: deps.outbox,
            sealer: deps.sealer,
            ids: deps.ids,
            clock: deps.clock,
        }
    }

    /// The audit entry of one write. The resource is the organization. The `detail` never holds a
    /// secret, a secret hint or a sealed blob.
    #[expect(clippy::too_many_arguments, reason = "the fields of one audit entry")]
    async fn record_audit(&self, tx: &dyn Transaction, actor: &Prn, org: &Prn, action: &str, detail: serde_json::Value, corr: Uuid, now: DateTime<Utc>) -> Result<(), TenancyError> {
        let entry = AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: Some(actor.canonical()),
            action: action.to_owned(),
            resource_prn: Some(org.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: vec![],
            detail,
            correlation_id: Some(corr),
        };
        self.audit.record(tx, &entry).await?;
        Ok(())
    }
}
