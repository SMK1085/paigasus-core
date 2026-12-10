// SPDX-License-Identifier: Apache-2.0

//! The MCP server registry of an organization: the domain type and the storage port.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{RepositoryError, Transaction};

/// One registered MCP server of an organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// The label as the caller wrote it.
    pub label: String,
    /// The lower-case key of the label. It is unique in one organization.
    pub label_key: String,
    pub url: String,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Storage of the MCP servers of an organization.
#[async_trait]
pub trait McpServerRepository: Send + Sync {
    /// The servers of an organization, sorted by `label_key`.
    async fn list(&self, org: Uuid) -> Result<Vec<McpServer>, RepositoryError>;
    /// Like `list`, on the caller's transaction. It takes an advisory lock on the organization
    /// and `FOR UPDATE` on its rows. Two concurrent writers then cannot both pass a count limit.
    async fn list_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Vec<McpServer>, RepositoryError>;
    /// Insert a server, or update the label, URL and enabled flag of the server with the same
    /// `label_key`. The first `created_at` stays.
    async fn upsert_in(&self, tx: &dyn Transaction, org: Uuid, server: &McpServer) -> Result<(), RepositoryError>;
    /// Delete a server. Returns `false` when no such server exists.
    async fn delete_in(&self, tx: &dyn Transaction, org: Uuid, label_key: &str) -> Result<bool, RepositoryError>;
}
