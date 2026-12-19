// SPDX-License-Identifier: Apache-2.0

//! The operator API (SMA-799): the view of an admin or an owner on the inboxes of an org. This
//! module holds the access rule and the store port. The rule decides who sees private data.

pub mod access;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::ports::RepositoryError;

pub use access::{Access, AccessRule, InboxFacts, OrgStanding, refuse_api_key};

/// The reads of the operator API. Later tasks add the list and replay methods.
#[async_trait]
pub trait OperatorStore: Send + Sync {
    /// The facts of one inbox. The query binds the org of `inbox` too, so a row of another org
    /// gives `None`, the same as an unknown id.
    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, RepositoryError>;
}
