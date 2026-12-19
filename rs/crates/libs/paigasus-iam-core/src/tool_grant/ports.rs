// SPDX-License-Identifier: Apache-2.0

//! The ports of the tool grants. Every `_in` method runs on the caller's transaction. A writer
//! calls `lock_state_in` first.

use std::collections::BTreeMap;

use async_trait::async_trait;
use paigasus_kernel::Prn;
use uuid::Uuid;

use super::{GrantKey, GrantModel, ResolvedSubject, StoredGrant, SubjectRef, ToolGrantSetVersion, ToolGrantState};
use crate::tool_policy::ToolEntry;
use crate::{RepositoryError, Transaction};

#[async_trait]
pub trait ToolGrantRepository: Send + Sync {
    /// Insert the state row ON CONFLICT DO NOTHING, then SELECT ... FOR UPDATE.
    async fn lock_state_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<ToolGrantState, RepositoryError>;
    async fn state(&self, org: Uuid) -> Result<ToolGrantState, RepositoryError>;
    async fn grant(&self, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError>;
    async fn grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError>;
    /// `next_revision += 1`, returns the new value.
    async fn take_revision_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError>;
    /// Replaces the row and its entries.
    async fn put_grant_in(&self, tx: &dyn Transaction, grant: &StoredGrant) -> Result<(), RepositoryError>;
    async fn delete_grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<bool, RepositoryError>;
    async fn model_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<GrantModel, RepositoryError>;
    /// The catalog and the tenant catalog revision, read with a plain SELECT of
    /// `tool_policy_state.catalog_revision` (no row lock, so the lock order does not change).
    async fn catalog_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<(Vec<ToolEntry>, u64), RepositoryError>;
    async fn tenant_live_version_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError>;
    async fn live(&self, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError>;
    /// The live version, read on the caller's transaction (sees its own writes).
    async fn live_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError>;
    async fn version(&self, org: Uuid, version: u64) -> Result<Option<ToolGrantSetVersion>, RepositoryError>;
    /// CAS: `v.version == live_version + 1` and below `VERSION_PART_LIMIT`, else
    /// `Conflict(ConflictKind::ToolPolicyVersion)`.
    async fn insert_live_version_in(&self, tx: &dyn Transaction, v: &ToolGrantSetVersion) -> Result<(), RepositoryError>;
    async fn set_generation_in(&self, tx: &dyn Transaction, org: Uuid, generator_revision: u32) -> Result<(), RepositoryError>;
    async fn orgs_with_generator_other_than(&self, generator_revision: u32) -> Result<Vec<Uuid>, RepositoryError>;
    async fn resolve_subject(&self, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError>;
    /// The same read on the caller's transaction. A grant write calls it after `lock_state_in`,
    /// because the subject can change while the write waits for the lock. It takes no lock.
    async fn resolve_subject_in(&self, tx: &dyn Transaction, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError>;
    /// ON CONFLICT DO NOTHING.
    async fn record_first_seen_in(&self, tx: &dyn Transaction, org: Uuid, names: &[String], catalog_revision: u64) -> Result<(), RepositoryError>;
    async fn first_seen(&self, org: Uuid) -> Result<BTreeMap<String, u64>, RepositoryError>;
}

#[async_trait]
pub trait ToolGrantsHook: Send + Sync {
    /// Called by CreateProject inside its transaction, after the project row is written. `corr` is
    /// the correlation id of the `ProjectCreated` event. The event of the hook carries the same id.
    async fn on_project_created(&self, tx: &dyn Transaction, org: Uuid, team: Uuid, actor: &Prn, corr: Uuid) -> Result<(), GrantHookError>;
}

#[derive(Debug, thiserror::Error)]
pub enum GrantHookError {
    #[error("the generated tool grant rules are {bytes} bytes; the limit is {limit} bytes")]
    SetTooLarge { bytes: usize, limit: usize },
    #[error("the generated tool grant rules are not valid: {0}")]
    Invalid(String),
    #[error(transparent)]
    Repository(#[from] RepositoryError),
}
