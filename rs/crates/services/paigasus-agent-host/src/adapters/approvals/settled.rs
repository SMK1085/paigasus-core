// SPDX-License-Identifier: Apache-2.0

//! What a commit settled for the approval rows: the counters and the log lines of spec 6.15.
//!
//! A transaction collects a [`Settled`] while it runs and calls [`Settled::announce`] only after
//! `COMMIT` returned. A transaction that rolls back drops the value and counts and logs nothing.
//!
//! A log line holds the ids of the row, the deferral id, the run id and the tool name through
//! `log_tool_name`. It never holds the token, the URL path of the approval routes, the raw
//! arguments, the display copy or the prompt. `RowLog` has no field for any of them.

use paigasus_agent_host_core::deferral::ResolutionOutcome;
use paigasus_agent_host_core::ids::{DeferralId, PendingCallId};
use uuid::Uuid;

use super::metrics::{count_requests, count_resolutions};
use crate::adapters::helikon::permissions::log_tool_name;
use crate::adapters::persistence::pending_calls::CleanupCounts;

/// The identity of one approval row for a log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLog {
    pub id: PendingCallId,
    pub deferral_id: DeferralId,
    pub tool: String,
}

impl RowLog {
    #[must_use]
    pub fn new(id: PendingCallId, deferral_id: DeferralId, tool: &str) -> Self {
        Self {
            id,
            deferral_id,
            tool: tool.to_owned(),
        }
    }
}

/// The effects of one committed transaction on the approval rows.
#[derive(Debug, Clone, Default)]
pub struct Settled {
    /// Rows that the defer commit wrote.
    pub deferred: Vec<RowLog>,
    /// Rows that the resolution step moved to a new state (`expired`, `superseded`, `executing`).
    pub moved: Vec<(RowLog, &'static str)>,
    /// Rows that the resolution step found with an args hash that the session does not hold.
    pub mismatched: Vec<RowLog>,
    /// Rows that reached `resolved` with the guarded update of a resuming run.
    pub resolved: Vec<(RowLog, ResolutionOutcome)>,
    /// Rows that the thread-close cleanup resolved.
    pub cleanup: CleanupCounts,
    /// The agent of the inbox is archived: a deferred run ended as `stopped`, not `deferred`.
    pub archived: bool,
}

impl Settled {
    /// Count and log the effects. Call it after the commit succeeded, and only then. `run` is the
    /// run of the commit.
    pub fn announce(self, run: Uuid) {
        count_requests(u64::try_from(self.deferred.len()).unwrap_or(u64::MAX));
        for row in &self.deferred {
            tracing::info!(row = %row.id.uuid(), deferral_id = row.deferral_id.as_str(), run = %run, tool = log_tool_name(&row.tool), "a deferred tool call waits for an approval");
        }
        for (row, state) in &self.moved {
            tracing::info!(row = %row.id.uuid(), deferral_id = row.deferral_id.as_str(), run = %run, tool = log_tool_name(&row.tool), state = *state, "a deferred tool call changed state");
        }
        for row in &self.mismatched {
            tracing::warn!(row = %row.id.uuid(), deferral_id = row.deferral_id.as_str(), run = %run, tool = log_tool_name(&row.tool), "the args hash of a deferred tool call does not match its session; the thread closed");
        }
        for (row, outcome) in &self.resolved {
            count_resolutions(*outcome, 1);
            if *outcome == ResolutionOutcome::OutcomeUnknown {
                tracing::warn!(row = %row.id.uuid(), deferral_id = row.deferral_id.as_str(), run = %run, tool = log_tool_name(&row.tool), "the outcome of an approved tool call is unknown");
            } else {
                tracing::info!(row = %row.id.uuid(), deferral_id = row.deferral_id.as_str(), run = %run, tool = log_tool_name(&row.tool), outcome = outcome.as_str(), "a deferred tool call is resolved");
            }
        }
        self.cleanup.record(Some(run));
    }
}
