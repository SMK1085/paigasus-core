// SPDX-License-Identifier: Apache-2.0

//! The operator API (SMA-799): the view of an admin or an owner on the inboxes of an org. This
//! module holds the access rule and the store port. The rule decides who sees private data.

pub mod access;
pub mod cursor;
pub mod lists;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::ports::RepositoryError;
use uuid::Uuid;

pub use access::{Access, AccessRule, InboxFacts, OrgStanding, refuse_api_key};
pub use cursor::Cursor;
pub use lists::{
    EventContent, EventDeadReason, EventDetail, EventPage, EventQuery, EventRow, EventSummary, InboxEventStatus, InboxQuery, InboxRow, OperatedInboxView, OperatorAdmin, RunQuery, RunRow, RunScope,
    RunView,
};

/// The reads of the operator API. Later tasks add the list and replay methods.
#[async_trait]
pub trait OperatorStore: Send + Sync {
    /// The facts of one inbox. The query binds the org of `inbox` too, so a row of another org
    /// gives `None`, the same as an unknown id.
    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, RepositoryError>;

    /// One page of inboxes of an org in order of inbox id, with the exact counts. The query binds
    /// the org, and the agent filter too.
    async fn list_inboxes(&self, query: &InboxQuery) -> Result<Vec<InboxRow>, RepositoryError>;

    /// The count of dead events and the count of open approvals of one inbox.
    async fn inbox_counts(&self, inbox: &InboxId) -> Result<(u64, u64), RepositoryError>;

    /// The inboxes of an agent, of one principal when `principal` is set. The query binds the org.
    async fn agent_inboxes(&self, agent: &AgentId, principal: Option<Uuid>) -> Result<Vec<InboxFacts>, RepositoryError>;

    /// One page of events of an inbox, newest first by (time, id). No private column.
    async fn list_events(&self, query: &EventQuery) -> Result<Vec<EventSummary>, RepositoryError>;

    /// One event of an inbox. The query binds the inbox. The content is selected in SQL only when
    /// `private` is true.
    async fn get_event(&self, inbox: &InboxId, event: Uuid, private: bool) -> Result<Option<EventRow>, RepositoryError>;

    /// The last `limit` runs of an inbox that claimed an event, newest first. The private columns
    /// are selected in SQL only when `private` is true.
    async fn event_runs(&self, inbox: &InboxId, event: Uuid, private: bool, limit: u32) -> Result<Vec<RunRow>, RepositoryError>;

    /// One page of runs of the inboxes in `query.visible`, newest first by (time, id). The private
    /// columns are selected for each row, by the inbox of the row.
    async fn list_runs(&self, query: &RunQuery) -> Result<Vec<RunRow>, RepositoryError>;
}
