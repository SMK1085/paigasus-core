// SPDX-License-Identifier: Apache-2.0

//! Runs, leases and run outcomes.

use std::time::Duration;

use crate::deferral::approval::DeferredCall;
use crate::deferral::{PendingToolCallState, ResolutionOutcome};
use crate::ids::{DeferralId, EventId, InboxId, PendingCallId, RunId, ThreadId};
use crate::memory::MemoryCommitSet;
use crate::outbox::QueuedMessage;
use crate::ports::MemoryApplyError;
use crate::timer::TimerChanges;

/// The fencing token of a lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseToken(pub i64);

/// The status of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    Completed,
    Deferred,
    Stopped,
    Failed,
    Screened,
    Discarded,
    /// The run waits for a decision on a deferred call. It did not call the model.
    Waiting,
    /// The run had nothing to do: its trigger found no live deferred call.
    Skipped,
}

impl RunStatus {
    /// The text of the status in the `status` column of the run table.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Deferred => "deferred",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Screened => "screened",
            Self::Discarded => "discarded",
            Self::Waiting => "waiting",
            Self::Skipped => "skipped",
        }
    }
}

/// A run of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub id: RunId,
    pub inbox: InboxId,
    pub token: LeaseToken,
    pub events: Vec<EventId>,
    pub status: RunStatus,
    pub final_output: Option<String>,
}

/// The token usage of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    /// The tokens that the provider wrote to its prompt cache.
    pub cache_creation_input_tokens: u64,
    pub reasoning_tokens: u64,
}

/// One row to append to the session of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub kind: String,
    pub payload: serde_json::Value,
}

/// One committed session row as the reader returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRow {
    pub sequence: i64,
    pub run: RunId,
    pub row: SessionRow,
}

/// The compaction state of a thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThreadGuard {
    /// The number of failed compactions in a row.
    pub failures: u32,
    /// The context size at the last compaction that is done, when a mark is set.
    pub compacted_at_tokens: Option<u32>,
    /// True when the thread has an open deferral.
    pub open_deferral: bool,
    /// True when the thread is closed.
    pub closed: bool,
}

/// An event that returns to the inbox after a delay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDelay {
    pub event: EventId,
    pub delay: Duration,
}

/// How a run ended, as the committer records it.
#[derive(Debug, Clone, PartialEq)]
pub enum RunClass {
    Completed {
        output: Option<String>,
        usage: RunUsage,
    },
    Stopped {
        output: Option<String>,
        reason: String,
        usage: RunUsage,
    },
    /// The run stopped on tool calls that wait for a human approval. The commit writes one pending
    /// call row, one expiry timer and one approval request for each call.
    Deferred {
        output: Option<String>,
        usage: RunUsage,
        calls: Vec<DeferredCall>,
    },
    /// `usage` is the usage of the model calls of the run. `None` writes null token columns.
    Deterministic {
        error: String,
        retry: Vec<EventDelay>,
        usage: Option<RunUsage>,
    },
}

/// Everything that one run commit writes.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    pub run: RunId,
    pub token: LeaseToken,
    pub passed: Vec<EventId>,
    pub class: RunClass,
    pub session: Vec<SessionRow>,
    pub nonce: String,
    pub close_thread: bool,
    pub memory: MemoryCommitSet,
    /// The messages that the run queued. A `Completed`, `Stopped` or `Deferred` commit writes them in
    /// its own transaction. A `Deterministic` commit writes none.
    pub outbox: Vec<QueuedMessage>,
    /// The rows of the deferred turn that a resuming run resolves (spec §6.11). A `Completed`,
    /// `Stopped` or `Deferred` commit moves each one to `resolved` with its outcome. A
    /// `Deterministic` commit does not read it. Empty for a run that does not resume.
    pub resolved: Vec<ResolvedCall>,
    /// The timer changes of the run. A `Completed`, `Stopped` or `Deferred` commit writes them in
    /// step 5c, when the agent is not archived. A `Deterministic` commit writes none: a retry
    /// makes new timer ids. Empty for a run that changes no timer.
    pub timers: TimerChanges,
}

/// One row of the deferred turn, as the full commit of a resuming run resolves it (spec §6.11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCall {
    pub id: PendingCallId,
    pub deferral_id: DeferralId,
    /// The state of the row at the start of the run, after the resolution step. The guarded
    /// update changes the row only when it still has this state (spec §6.2).
    pub expected: PendingToolCallState,
    pub outcome: ResolutionOutcome,
}

/// An event that the screen flagged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlaggedEvent {
    pub event: EventId,
    pub detector: String,
    pub reason: String,
}

impl FlaggedEvent {
    /// The `last_error` text of the event.
    pub fn last_error(&self) -> String {
        format!("screened: {}: {}", self.detector, self.reason)
    }
}

/// The events that the screen flagged in one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenOut {
    pub run: RunId,
    pub token: LeaseToken,
    pub flagged: Vec<FlaggedEvent>,
    /// True when every event of the run is flagged.
    pub all: bool,
}

/// The result of `RunCommitter::screen_out`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenResult {
    /// Every event is flagged. The run is closed.
    AllScreened,
    /// Some events remain. The run continues with them.
    Continue,
}

/// A run that goes back to the inbox with a delay for its events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackOff {
    pub run: RunId,
    pub token: LeaseToken,
    pub error: String,
    pub retry: Vec<EventDelay>,
    /// The usage of the model calls of the run. `None` writes null token columns.
    pub usage: Option<RunUsage>,
}

/// The memory changes of a flush turn. The flush runs before a compaction (SMA-884).
#[derive(Debug, Clone, PartialEq)]
pub struct FlushRecord {
    pub run: RunId,
    pub token: LeaseToken,
    pub thread: ThreadId,
    pub memory: MemoryCommitSet,
}

/// One compaction: the summary row, and the last sequence that the summary covers.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionRecord {
    pub run: RunId,
    pub token: LeaseToken,
    pub thread: ThreadId,
    /// The row of kind `compacted`. Its payload is a Helikon `Compacted` payload.
    pub summary: SessionRow,
    pub covers_through: i64,
    /// The size of the context in tokens at this compaction.
    pub context_tokens: u32,
}

/// Close a thread after a rotation. The next claim starts a fresh thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseThread {
    pub run: RunId,
    pub token: LeaseToken,
    pub thread: ThreadId,
}

/// A change of the compaction guard of a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardWrite {
    /// Count one failed compaction.
    Failed,
    /// Clear `compacted_at_tokens`.
    ClearMark,
}

/// A write to the compaction guard of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardUpdate {
    pub run: RunId,
    pub token: LeaseToken,
    pub thread: ThreadId,
    pub write: GuardWrite,
}

/// The result of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub run: RunId,
    pub done: Vec<EventId>,
    /// The agent of the inbox is archived, so a deferred run ended as `stopped` and not as
    /// `deferred`. It is `false` for every other run.
    pub agent_archived: bool,
}

/// A commit failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommitError {
    /// The lease token is not the current token.
    #[error("the lease is lost")]
    LeaseLost,
    /// The connection broke during the commit. The store may or may not have committed.
    #[error("the commit outcome is unknown")]
    OutcomeUnknown,
    /// The memory store refused the change set.
    #[error("memory refused: {0}")]
    MemoryRejected(MemoryApplyError),
    /// The store failed.
    #[error("store error: {0}")]
    Store(String),
    /// The thread has an open deferral, is closed, or has a newer summary. Nothing was written.
    #[error("the thread cannot be compacted now")]
    NotCompactable,
    /// A host defect makes the record impossible to commit, for example a deferred run with no
    /// approval issuer. Nothing was written. A retry cannot help: the caller commits a
    /// deterministic failure with this text.
    #[error("{0}")]
    Refused(String),
}

/// The prefix of a `CommitError::Store` text for a text that the store cannot encode.
pub const UNENCODABLE_PREFIX: &str = "unencodable text: ";

impl CommitError {
    /// True when the store refused the text as not encodable.
    pub fn is_unencodable(&self) -> bool {
        matches!(self, Self::Store(text) if text.starts_with(UNENCODABLE_PREFIX))
    }

    /// True when the record cannot commit, so the caller commits a deterministic failure in its
    /// place: an unencodable text or a refusal.
    pub fn needs_failure_commit(&self) -> bool {
        self.is_unencodable() || matches!(self, Self::Refused(_))
    }
}

/// Replace every U+0000 with U+FFFD. Postgres `text` cannot hold U+0000.
pub fn replace_nul(text: &str) -> String {
    text.replace('\u{0}', "\u{FFFD}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPath;
    use uuid::Uuid;

    #[test]
    fn run_status_texts_are_the_column_values() {
        use RunStatus::*;
        let all = [Running, Completed, Deferred, Stopped, Failed, Screened, Discarded, Waiting, Skipped];
        let texts: Vec<_> = all.iter().map(RunStatus::as_str).collect();
        assert_eq!(texts, ["running", "completed", "deferred", "stopped", "failed", "screened", "discarded", "waiting", "skipped"]);
    }

    #[test]
    fn a_memory_rejection_text_holds_no_path() {
        let path = MemoryPath::parse("/people/secret-name.md").unwrap();
        let e = CommitError::MemoryRejected(MemoryApplyError::Conflict { path });
        assert_eq!(e.to_string(), "memory refused: memory conflict");
    }

    #[test]
    fn only_the_unencodable_prefix_is_unencodable() {
        assert!(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")).is_unencodable());
        assert!(!CommitError::Store("connection reset".into()).is_unencodable());
        assert!(!CommitError::LeaseLost.is_unencodable());
    }

    #[test]
    fn a_refusal_or_an_unencodable_text_needs_a_failure_commit() {
        assert!(CommitError::Refused("x".into()).needs_failure_commit());
        assert!(CommitError::Store(format!("{UNENCODABLE_PREFIX}22P05")).needs_failure_commit());
        assert!(!CommitError::Store("connection reset".into()).needs_failure_commit());
        assert!(!CommitError::OutcomeUnknown.needs_failure_commit());
        assert_eq!(CommitError::Refused("a deferred run needs [approvals]".into()).to_string(), "a deferred run needs [approvals]");
    }

    #[test]
    fn replace_nul_changes_only_nul() {
        assert_eq!(replace_nul("a\u{0}b"), "a\u{FFFD}b");
        assert_eq!(replace_nul("plain <x>"), "plain <x>");
    }

    #[test]
    fn a_flagged_event_names_its_detector_in_last_error() {
        let f = FlaggedEvent {
            event: EventId::from_uuid(Uuid::from_u128(1)),
            detector: "pii".into(),
            reason: "an email".into(),
        };
        assert_eq!(f.last_error(), "screened: pii: an email");
    }
}
