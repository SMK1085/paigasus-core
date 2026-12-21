// SPDX-License-Identifier: Apache-2.0

//! The agent timers of an inbox as the operator sees them (the agent timers issue, spec §5.2 and
//! §5.3): the port of the list and of the three changes, and its row types. The store reads and
//! changes only rows of `origin = 'agent'`.

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::ids::{InboxId, TimerId};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::timer::TimerStatus;

use super::Cursor;

/// The rows that a list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerFilter {
    /// `active` and `paused`.
    Live,
    /// `failed`.
    Failed,
}

/// A change of an operator on one timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerChange {
    /// `active` to `paused`.
    Pause,
    /// `paused` to `active`, or to `failed` when the schedule cannot be computed.
    Resume,
    /// `active` or `paused` to `cancelled`.
    Cancel,
}

/// The kind of a timer, with no parse of its schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorTimerKind {
    FollowUp,
    Schedule,
}

/// One agent timer as the operator sees it. Cron and zone are raw text: no parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperatorTimerRow {
    pub id: TimerId,
    pub kind: OperatorTimerKind,
    pub status: TimerStatus,
    pub created_at: Timestamp,
    pub scheduled_at: Timestamp,
    pub next_fire_at: Timestamp,
    pub last_fired_at: Option<Timestamp>,
    pub fire_count: u64,
    pub fire_attempts: u32,
    pub cron: Option<String>,
    pub tz: Option<String>,
    /// Private. The store always fills it. The application removes it for an admin.
    pub note: Option<String>,
    /// Private. The store fills it when the row has a failure text.
    pub failure: Option<String>,
}

/// The result of a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeOutcome {
    /// The store wrote the change. The row is the state after the change.
    Changed(OperatorTimerRow),
    /// The status of the timer does not allow the change.
    NotActive,
    /// No inbox, or no agent timer with this id in the inbox.
    NotFound,
    /// The agent of the inbox is archived.
    Archived,
}

/// The reads and the changes of the agent timers of an inbox.
#[async_trait]
pub trait OperatorTimerStore: Send + Sync {
    /// Newest first by (created_at, id). `after` is the last row of the previous page.
    async fn list_timers(&self, inbox: &InboxId, filter: TimerFilter, after: Option<Cursor>, limit: u32) -> Result<Vec<OperatorTimerRow>, RepositoryError>;

    /// One change in one transaction. The store locks the agent of the inbox (`FOR SHARE`), then
    /// the timer row (`FOR UPDATE`), as the archive does.
    async fn change_timer(&self, inbox: &InboxId, timer: TimerId, change: TimerChange) -> Result<ChangeOutcome, RepositoryError>;
}
