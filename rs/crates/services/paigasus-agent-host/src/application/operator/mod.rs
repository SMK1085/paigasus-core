// SPDX-License-Identifier: Apache-2.0

//! The operator API (SMA-799): the view of an admin or an owner on the inboxes of an org. This
//! module holds the access rule and the store port. The rule decides who sees private data.

pub mod access;
pub mod cursor;
pub mod lists;
pub mod memory;
pub mod replay;
pub mod timers;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::ports::RepositoryError;
use uuid::Uuid;

pub use access::{Access, AccessRule, InboxFacts, OrgStanding, refuse_api_key, wire_access_rule};
pub use cursor::Cursor;
pub use lists::{
    EventContent, EventDeadReason, EventDetail, EventPage, EventQuery, EventRow, EventSummary, InboxEventStatus, InboxQuery, InboxRow, OperatedInboxView, OperatorAdmin, RunRef, RunRow, RunScope,
    RunView,
};
pub use memory::{MemoryFileRow, MemoryFileView, MemoryListView, OperatorMemory};
pub use replay::{ReplayCommand, ReplayResult, ReplayedView};
pub use timers::{ChangeOutcome, OperatorTimerKind, OperatorTimerRow, OperatorTimerStore, TimerAnswer, TimerChange, TimerFilter, TimerPage};

/// The reads and the replay of the operator API.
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

    /// One page of runs of one inbox, newest first by (time, id). The query binds the inbox, so
    /// the order of the index `run_by_time` serves it. The private columns are selected in SQL
    /// only when `private` is true.
    async fn list_inbox_runs(&self, inbox: &InboxId, private: bool, after: Option<Cursor>, limit: u32) -> Result<Vec<RunRow>, RepositoryError>;

    /// One page of runs of the inboxes of an agent, newest first by (time, id), with no private
    /// column. Each inbox reads its own page in the order of `run_by_time`. With `principal` set,
    /// only the inbox of this principal is read.
    async fn agent_run_page(&self, agent: &AgentId, principal: Option<Uuid>, after: Option<Cursor>, limit: u32) -> Result<Vec<RunRef>, RepositoryError>;

    /// The facts of the inboxes with these ids in one org. An id of another org gives no row.
    async fn inboxes_by_ids(&self, org: Uuid, ids: &[Uuid]) -> Result<Vec<InboxFacts>, RepositoryError>;

    /// The runs of `refs`, read by run id and inbox id, in one org. The private columns are
    /// selected in SQL for the rows of an inbox that is in `private`. The order of the answer is
    /// not defined.
    async fn runs_by_ids(&self, org: Uuid, refs: &[RunRef], private: &[Uuid]) -> Result<Vec<RunRow>, RepositoryError>;

    /// Does a run of the inbox have the status `running` now? The query binds the inbox. A run
    /// that crashed and that no claim has closed yet counts as running.
    async fn run_active(&self, inbox: &InboxId) -> Result<bool, RepositoryError>;

    /// Replay one dead event: the event goes back to `pending` (see [`ReplayCommand`]). The query
    /// binds the inbox. The method locks the agent, the thread and the event, in this order.
    async fn replay(&self, cmd: &ReplayCommand) -> Result<ReplayResult, RepositoryError>;
}
