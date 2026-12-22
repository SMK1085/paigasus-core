// SPDX-License-Identifier: Apache-2.0

//! The agent timers of an inbox as the operator sees them (the agent timers issue, spec §5.2 and
//! §5.3): the port of the list and of the three changes, and its row types. The store reads and
//! changes only rows of `origin = 'agent'`.
//!
//! The order of each method of [`OperatorAdmin`]: refuse an API key, read the facts, decide the
//! access, and only then read the page size, the page token or the store. An unknown inbox gets
//! the answer of a refused caller. An admin of a person's inbox gets no note and no failure text,
//! in the list and in the answer of each change. No log line holds a note, a failure text, a cron
//! text or a zone text.

use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::ids::{InboxId, TimerId};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::timer::TimerStatus;
use paigasus_observability::names::{TimerOperatorAction, TimerOperatorResult};

use super::access::{Access, refuse_api_key};
use super::cursor::{self, Cursor};
use super::lists::{OperatorAdmin, trim_page};
use crate::application::agents::{AdminError, page_size_of};
use crate::application::auth::Caller;

/// The rows that a list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerFilter {
    /// `active` and `paused`.
    Live,
    /// `failed`.
    Failed,
}

impl TimerFilter {
    /// The word of the filter in the scope of a page token.
    fn word(self) -> &'static str {
        match self {
            TimerFilter::Live => "live",
            TimerFilter::Failed => "failed",
        }
    }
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

impl TimerChange {
    /// The `action` label of the counter.
    fn action(self) -> TimerOperatorAction {
        match self {
            TimerChange::Pause => TimerOperatorAction::Pause,
            TimerChange::Resume => TimerOperatorAction::Resume,
            TimerChange::Cancel => TimerOperatorAction::Cancel,
        }
    }

    /// The name of the RPC and the fixed text of the INFO line.
    fn log_words(self) -> (&'static str, &'static str) {
        match self {
            TimerChange::Pause => ("PauseTimer", "an agent timer was paused"),
            TimerChange::Resume => ("ResumeTimer", "an agent timer was resumed"),
            TimerChange::Cancel => ("CancelTimer", "an agent timer was cancelled"),
        }
    }
}

/// The kind of a timer, with no parse of its schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorTimerKind {
    FollowUp,
    Schedule,
}

/// One agent timer as the operator sees it. Cron and zone are raw text: no parse. `Debug` hides
/// the cron, the zone, the note and the failure text.
#[derive(Clone, PartialEq, Eq)]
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
    /// Private. The store fills it when the row has a failure text. The application removes it
    /// for an admin.
    pub failure: Option<String>,
}

impl std::fmt::Debug for OperatorTimerRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hidden = |field: &Option<String>| field.as_ref().map(|_| "<redacted>");
        f.debug_struct("OperatorTimerRow")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("status", &self.status)
            .field("created_at", &self.created_at)
            .field("scheduled_at", &self.scheduled_at)
            .field("next_fire_at", &self.next_fire_at)
            .field("last_fired_at", &self.last_fired_at)
            .field("fire_count", &self.fire_count)
            .field("fire_attempts", &self.fire_attempts)
            .field("cron", &hidden(&self.cron))
            .field("tz", &hidden(&self.tz))
            .field("note", &hidden(&self.note))
            .field("failure", &hidden(&self.failure))
            .finish()
    }
}

/// One page of agent timers of an inbox, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerPage {
    pub access: Access,
    /// With no note and no failure text when the access does not see private data.
    pub timers: Vec<OperatorTimerRow>,
    /// Empty on the last page.
    pub next_page_token: String,
}

/// One agent timer after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerAnswer {
    pub access: Access,
    /// With no note and no failure text when the access does not see private data.
    pub timer: OperatorTimerRow,
}

/// The row as a caller with `access` may see it: an access that does not see private data gets
/// no note and no failure text.
fn visible(mut row: OperatorTimerRow, access: Access) -> OperatorTimerRow {
    if !access.sees_private() {
        row.note = None;
        row.failure = None;
    }
    row
}

/// The answer for a failed timer store. It logs one ERROR line with a fixed text and no cause,
/// because a cause can hold a note, a failure text, a cron text or a zone text.
fn timer_store_failed(error: RepositoryError) -> AdminError {
    match error {
        RepositoryError::Store(_) => {
            tracing::error!("the operator timer store failed");
            AdminError::StoreUnavailable
        }
        RepositoryError::NotFound => {
            tracing::error!("the operator timer store returned NotFound");
            AdminError::Internal
        }
    }
}

/// The result label of a finished change. Every path of a change counts exactly one result.
/// The ruling: a refused caller (`Forbidden`, `InvalidToken`) counts as `forbidden`; every other
/// error (an IAM outage, a store failure) counts as `error`.
fn result_of(outcome: &Result<TimerAnswer, AdminError>) -> TimerOperatorResult {
    match outcome {
        Ok(_) => TimerOperatorResult::Changed,
        Err(AdminError::TimerNotActive) => TimerOperatorResult::NotActive,
        Err(AdminError::NotFound) => TimerOperatorResult::NotFound,
        Err(AdminError::Archived) => TimerOperatorResult::Archived,
        Err(AdminError::Forbidden | AdminError::InvalidToken) => TimerOperatorResult::Forbidden,
        // An IAM outage, a store failure, a host with no timer store, and every other variant.
        Err(_) => TimerOperatorResult::Error,
    }
}

impl OperatorAdmin {
    /// The timer store, or [`AdminError::Internal`] with one ERROR line on a host with none.
    fn timer_store(&self) -> Result<&Arc<dyn OperatorTimerStore>, AdminError> {
        self.timers.as_ref().ok_or_else(|| {
            tracing::error!("the operator API has no timer store");
            AdminError::Internal
        })
    }

    /// The agent timers of an inbox, newest first by (created_at, id). The page token is scoped
    /// to the org, the inbox and the filter.
    pub async fn list_timers(&self, caller: &Caller, inbox: &InboxId, filter: TimerFilter, page_size: u32, page_token: &str) -> Result<TimerPage, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        let timers = self.timer_store()?;
        let size = page_size_of(page_size)?;
        let scope = cursor::scope("timers", &[&inbox.org().to_string(), &inbox.uuid().to_string(), filter.word()]);
        let after = cursor::decode(page_token, &scope)?;
        let mut rows = timers.list_timers(inbox, filter, after, size + 1).await.map_err(timer_store_failed)?;
        let next = trim_page(&mut rows, size, &scope, |row| (row.created_at, row.id.uuid()));
        Ok(TimerPage {
            access,
            timers: rows.into_iter().map(|row| visible(row, access)).collect(),
            next_page_token: next.unwrap_or_default(),
        })
    }

    /// Pause, resume or cancel one agent timer of an inbox. Each call counts exactly one result,
    /// a refused caller included. A change that the store wrote makes one INFO line with the
    /// action, the caller, the inbox and the timer id.
    pub async fn change_timer(&self, caller: &Caller, inbox: &InboxId, timer: TimerId, change: TimerChange) -> Result<TimerAnswer, AdminError> {
        let outcome = self.apply_timer_change(caller, inbox, timer, change).await;
        result_of(&outcome).count(change.action());
        if outcome.is_ok() {
            let (action, text) = change.log_words();
            tracing::info!(
                action,
                principal = %caller.principal.as_prn().canonical(),
                inbox = %inbox.as_prn().canonical(),
                timer = %timer.uuid(),
                "{}",
                text
            );
        }
        outcome
    }

    async fn apply_timer_change(&self, caller: &Caller, inbox: &InboxId, timer: TimerId, change: TimerChange) -> Result<TimerAnswer, AdminError> {
        refuse_api_key(caller)?;
        let facts = self.store.inbox_facts(inbox).await?;
        let access = self.rule.inbox(caller, facts.as_ref()).await?;
        match self.timer_store()?.change_timer(inbox, timer, change).await.map_err(timer_store_failed)? {
            ChangeOutcome::Changed(row) => Ok(TimerAnswer { access, timer: visible(row, access) }),
            ChangeOutcome::NotActive => Err(AdminError::TimerNotActive),
            ChangeOutcome::NotFound => Err(AdminError::NotFound),
            ChangeOutcome::Archived => Err(AdminError::Archived),
        }
    }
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
