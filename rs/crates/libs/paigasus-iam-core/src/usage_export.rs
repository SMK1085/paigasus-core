// SPDX-License-Identifier: Apache-2.0

//! The usage export target of an organization (SMA-1178): the row and its repository port.
//!
//! An organization has at most one target. IAM stores the secret of the target only as a blob that
//! is sealed to the gateway.

use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::model_registry::RecordState;
use crate::ports::{RepositoryError, Transaction};

/// The kind of a target, with the fields that only this kind has. A new kind is a new variant. It
/// changes no stored row of another kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportBackend {
    /// A Langfuse project. The public key is not a secret.
    Langfuse { public_key: String },
}

impl ExportBackend {
    /// The stored text of the kind.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Langfuse { .. } => "langfuse",
        }
    }

    /// The public part of the key, for a kind that has one. It is a field of the AAD.
    pub fn public_ref(&self) -> Option<&str> {
        match self {
            Self::Langfuse { public_key } => Some(public_key),
        }
    }
}

/// One stored target.
#[derive(Clone, PartialEq, Eq)]
pub struct UsageExportRow {
    /// The organization. It is the key of the row.
    pub org: Uuid,
    /// New at each create. A target that is removed and made again has another value.
    pub target_id: Uuid,
    /// The stored form of the endpoint. The AAD binds this text byte for byte.
    pub endpoint: String,
    pub backend: ExportBackend,
    pub state: RecordState,
    /// The sealed secret.
    pub sealed: Vec<u8>,
    /// The last four characters of the secret, only for a long secret.
    pub secret_hint: Option<String>,
    pub generation: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_by: String,
}

/// `Debug` shows no blob and no hint.
impl fmt::Debug for UsageExportRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageExportRow")
            .field("org", &self.org)
            .field("target_id", &self.target_id)
            .field("endpoint", &self.endpoint)
            .field("backend", &self.backend)
            .field("state", &self.state)
            .field("sealed", &format_args!("<sealed {} bytes>", self.sealed.len()))
            .field("secret_hint", &self.secret_hint.as_ref().map(|_| "<hidden>"))
            .field("generation", &self.generation)
            .field("created_at", &self.created_at)
            .field("updated_at", &self.updated_at)
            .field("created_by", &self.created_by)
            .field("updated_by", &self.updated_by)
            .finish()
    }
}

/// The store of the targets. A write holds the lock of [`UsageExportRepository::lock_org`] from
/// its read to its commit.
#[async_trait]
pub trait UsageExportRepository: Send + Sync {
    /// The target of one organization, in any state.
    async fn target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;

    /// The target only when it is active and the organization is not archived.
    async fn live_target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;

    /// Serialises the writes of the targets of one organization.
    async fn lock_org(&self, tx: &dyn Transaction, org: Uuid) -> Result<(), RepositoryError>;

    /// [`UsageExportRepository::target`] in a transaction. It locks the row.
    async fn target_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError>;

    /// Stores `row`. The creation stamp of a stored row stays.
    async fn upsert_in(&self, tx: &dyn Transaction, row: &UsageExportRow) -> Result<(), RepositoryError>;

    /// Removes the target. `false` when there was none.
    async fn delete_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<bool, RepositoryError>;

    /// The rows whose blob does not start with `header`, by organization id, after `cursor`. It
    /// includes each state and each organization.
    async fn reseal_candidates(&self, header: &[u8; 9], cursor: Option<Uuid>, limit: u32) -> Result<Vec<UsageExportRow>, RepositoryError>;

    /// `true` when at least one blob does not start with `header`.
    async fn has_reseal_candidate(&self, header: &[u8; 9]) -> Result<bool, RepositoryError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_prints_no_blob_and_no_hint() {
        let at = DateTime::from_timestamp(0, 0).unwrap();
        let row = UsageExportRow {
            org: Uuid::from_u128(1),
            target_id: Uuid::from_u128(2),
            endpoint: "https://lf.example.com/".to_owned(),
            backend: ExportBackend::Langfuse {
                public_key: "pk-lf-public".to_owned(),
            },
            state: RecordState::Active,
            sealed: vec![0xab; 60],
            secret_hint: Some("ZZZZ".to_owned()),
            generation: 1,
            created_at: at,
            updated_at: at,
            created_by: "a".to_owned(),
            updated_by: "a".to_owned(),
        };
        let text = format!("{row:?}");
        assert!(text.contains("pk-lf-public") && text.contains("<sealed 60 bytes>"), "{text}");
        assert!(!text.contains("ZZZZ") && !text.contains("171"), "{text}");
    }
}
