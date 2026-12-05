// SPDX-License-Identifier: Apache-2.0

//! The agent policy set of an organization (SMA-793): the stored versions and the repository
//! port. A version holds the source that an administrator wrote and the Cedar text that the
//! compiler made from it. Pure value types and a port trait, with no I/O. The service crate
//! provides the adapter.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{RepositoryError, Transaction};

/// One stored version of the agent policy set of an organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPolicyVersion {
    /// The organization that owns the set.
    pub org: Uuid,
    /// The version number. The first version is 1.
    pub version: u64,
    /// The source text that the administrator wrote.
    pub source: String,
    /// The Cedar text that the compiler made from the source.
    pub cedar: String,
    /// The agent schema revision that the compiler used.
    pub schema_revision: u32,
    /// The PRN of the principal that published the version.
    pub created_by: String,
    /// The time at which the version was published.
    pub created_at: DateTime<Utc>,
}

/// The repository port for the agent policy set of an organization.
#[async_trait]
pub trait AgentPolicyRepository: Send + Sync {
    /// The live version of `org`, or `None` when the organization has no agent policy set.
    async fn live(&self, org: Uuid) -> Result<Option<AgentPolicyVersion>, RepositoryError>;

    /// Inserts `v` as live and supersedes the live row whose version is `expected`.
    /// Returns `Err(Conflict(ConflictKind::ToolPolicyVersion))` when the live version is not
    /// `expected` (0 means that there is no live row). In that case nothing changes.
    async fn insert_live_in(&self, tx: &dyn Transaction, expected: u64, v: &AgentPolicyVersion) -> Result<(), RepositoryError>;
}
