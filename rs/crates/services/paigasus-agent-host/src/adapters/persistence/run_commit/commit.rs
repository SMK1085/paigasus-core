// SPDX-License-Identifier: Apache-2.0

//! The full commit (Completed, Stopped, Deferred) and the failure commit (Deterministic) of a run
//! (spec §6.8).
//!
//! One attempt is one transaction at READ COMMITTED, in this step order:
//!
//! 1. lock the lease row, then check its expiry after the lock is held (`lock_lease`);
//!    Step 1a, a deferred commit, and a full commit with timer changes: lock the agent row
//!    `FOR SHARE`. When the agent of a deferred commit is archived, the run is `stopped` with
//!    `ARCHIVED_STOP`, step 4 closes the thread with the cleanup, and step 5b writes nothing: no
//!    pending call row, no timer and no approval request. Step 5a writes the messages of the
//!    agent, as for a completed run of an archived agent. When the agent is archived, step 5c
//!    writes no timer change. Lock order: lease row, agent row, run row, thread row. The archive
//!    locks the agent row, then the thread rows, then the timer rows in id order, and never a
//!    lease or run row;
//! 2. move the run out of `running`, fenced by its token, `RETURNING thread_id`;
//! 3. full commit only: `write_session`;
//! 4. full commit only: the thread (`last_run_at`, the successor link), then, for a resuming run,
//!    step 4b: the rows of the deferred turn go to `resolved` with their outcomes, their expiry
//!    timers are cancelled, `open_deferral` is cleared and the parked events are unparked
//!    (`resolve_calls`, spec §6.11). Lock order: the thread row, then the pending call rows in id
//!    order, then their timers, then the parked events. Step 5b can set `open_deferral` again;
//!    failure commit only: close
//!    the thread when the record asks for it, with the thread-close cleanup
//!    (`close_thread_with_cleanup`: the live pending call rows, their expiry timers, the
//!    `open_deferral` flag and the parked events);
//! 5. the memory scope check, then `apply_in` when the memory set is not empty.
//!    Step 5a, full commit only: `write_outbox` writes the messages and their deliveries;
//!    Step 5b, deferred commit only: the pending call rows, `thread.open_deferral`, the expiry
//!    timers and the approval requests (`approvals::defer_step`);
//!    Step 5c, full commit only: the timer changes of the run (`PgTimerStore::apply_in`), when
//!    they are not empty and the agent is not archived. `apply_in` runs in its own savepoint and
//!    takes the lease row lock that step 1 already holds. It cancels in ascending timer id order,
//!    as the archive does. A refusal rolls back the whole transaction;
//! 6. full commit: the passed events go to `done`; failure commit: the back-off of each event;
//! 7. COMMIT through `commit_or_poison`. The metrics are counted after it.
//!
//! The thread of every step after step 2 is the `thread_id` that step 2 returns, never a value of
//! the caller: the schema ties `session_event.run_id` and `thread_id` only to the same inbox.

use paigasus_agent_host_core::fault::FaultStage;
use paigasus_agent_host_core::ids::{EventId, InboxId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::MemoryCommitSet;
use paigasus_agent_host_core::ports::MemoryApplyError;
use paigasus_agent_host_core::run::{CommitError, Committed, RunClass, RunRecord, RunUsage, replace_nul};
use paigasus_agent_host_core::timer::{ApplyError, TimerChanges};
use paigasus_observability::names::{self, LeaseLostOperation};
use paigasus_telemetry::set_error_status;
use sea_orm::{ConnectionTrait, DatabaseTransaction, TransactionTrait};
use tracing::Instrument as _;
use uuid::Uuid;

use super::approvals::{DeferFacts, GUARD_MISMATCH, defer_step};
use super::outbox::{OutboxCounts, OutboxWrite, write_outbox};
use super::{PgRunCommitter, check_handle, db_err, lock_lease, retry_events, stmt, usage_values};
use crate::adapters::approvals::settled::Settled;
use crate::adapters::memory_commit::MemoryCommit;
use crate::adapters::persistence::lease_store::{commit_or_poison, lost};
use crate::adapters::persistence::pending_calls::{close_thread_with_cleanup, resolve_calls};
use crate::adapters::persistence::session_store::write_session;

/// The attempts of one commit: the first one and at most 2 retries after a `Store` error.
pub(super) const STORE_ATTEMPTS: u32 = 3;

/// `$1` = run, `$2` = token, `$3` = status, `$4` = final output, `$5` = error (the stop reason),
/// `$6`..`$10` = the token usage, `$11` = the run report (`message` or `silent`). No row means "already committed or lease lost".
const RUN_DONE_SQL: &str = "UPDATE run SET status = $3, finished_at = now(), final_output = $4, error = $5, \
     input_tokens = $6, output_tokens = $7, cached_input_tokens = $8, reasoning_tokens = $9, cache_creation_input_tokens = $10, report = $11 \
     WHERE id = $1 AND status = 'running' AND lease_token = $2 RETURNING thread_id";

/// `$1` = run, `$2` = token, `$3` = error, `$4`..`$8` = the token usage in the order of
/// `usage_values`. The token columns hold the usage of the model calls of the run, or null when no
/// call reported usage (SMA-905).
const RUN_FAILED_SQL: &str = "UPDATE run SET status = 'failed', finished_at = now(), error_class = 'deterministic', error = $3, \
     input_tokens = $4, output_tokens = $5, cached_input_tokens = $6, reasoning_tokens = $7, cache_creation_input_tokens = $8 \
     WHERE id = $1 AND status = 'running' AND lease_token = $2 RETURNING thread_id";

/// `$1` = thread, `$2` = inbox. Returns the predecessor of the thread.
const THREAD_SQL: &str = "UPDATE thread SET last_run_at = now() WHERE id = $1 AND inbox_id = $2 RETURNING predecessor_id";

/// `$1` = predecessor, `$2` = inbox, `$3` = the successor. An existing successor stays.
const SUCCESSOR_SQL: &str = "UPDATE thread SET successor_id = $3 WHERE id = $1 AND inbox_id = $2 AND successor_id IS NULL";

/// `$1` = inbox, `$2` = org, `$3` = agent, `$4` = principal. No row means that the memory set is
/// not of the scope of the inbox.
const SCOPE_SQL: &str = "SELECT id FROM inbox WHERE id = $1 AND org_id = $2 AND agent_id = $3 AND principal_id = $4";

/// `$1` = run, `$2` = the passed events. Only the passed events of this run.
const DONE_SQL: &str = "UPDATE inbox_event SET status = 'done' \
     WHERE id = ANY($2) AND claimed_run_id = $1 AND status = 'pending' RETURNING id, attempts";

/// `$1` = inbox. Locks the agent row of the inbox `FOR SHARE`. That lock conflicts with the
/// archive `UPDATE` of the agent, so a deferred run or a run with timer changes cannot commit its
/// rows after an archive that did not see them (C43, A6). `FOR KEY SHARE` does not conflict with that update.
const LOCK_AGENT_SQL: &str = "SELECT a.archived_at IS NOT NULL AS archived FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
     WHERE i.id = $1 FOR SHARE OF a";

/// The stop reason of a deferred run whose agent is archived. The run asks for no approval.
const ARCHIVED_STOP: &str = "the agent is archived: the deferred tool calls are not sent for approval";

/// The text of the scope refusal.
const SCOPE_REFUSED: &str = "the memory scope is not the scope of the inbox";
/// The fixed text of the guard arm for an external memory store. No key, URL or path is in it.
const EXTERNAL_REFUSED: &str = "the worker cannot commit an external memory store";
/// The refusal of a deferred run on a host with no `[approvals]`. The permission gate denies a
/// deferral first, so this is a host defect.
pub(super) const NO_APPROVALS: &str = "a deferred run needs [approvals]";
/// The refusal of a run with timer changes on a committer with no timer store. The host wires
/// the store, so this is a host defect.
const NO_TIMERS: &str = "a run with timer changes needs a timer store";
/// The refusal of timer changes that are not valid for the inbox. These are bugs.
const TIMERS_REFUSED: &str = "the timer changes of the run are not valid";

/// What the steps of one attempt wrote: the events that went to `done` with their attempts, the
/// counts of the model messages and the counts of the approval requests.
type StepsOut = (Vec<(Uuid, i32)>, OutboxCounts, OutboxCounts, Settled);

impl PgRunCommitter {
    /// Commit the end of a run in one fenced transaction (spec §6.8).
    ///
    /// A `Store` error before COMMIT retries the whole transaction at most 2 times. `LeaseLost`,
    /// `MemoryRejected`, an unencodable text and `OutcomeUnknown` are never retried. The keeper,
    /// not this method, calls `record_complete` on the handle.
    ///
    /// The commit is the span `agent_host.run.commit`, with one child span
    /// `agent_host.run.commit.attempt` for each attempt (spec §7.3). A failed attempt has the
    /// status `Error`.
    pub async fn commit_record(&self, h: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError> {
        async move {
            check_handle(h, &r.run, r.token, LeaseLostOperation::Commit)?;
            let r = without_nul(r);
            let mut attempt = 1;
            loop {
                let span = tracing::info_span!("agent_host.run.commit.attempt", paigasus.commit.attempt = attempt, otel.status_description = tracing::field::Empty);
                let result = self.attempt(h, &r).instrument(span.clone()).await;
                if let Err(e) = &result {
                    set_error_status(&span, error_class(e));
                }
                match result {
                    Err(e @ CommitError::Store(_)) if !e.is_unencodable() && attempt < STORE_ATTEMPTS => attempt += 1,
                    other => return other,
                }
            }
        }
        .instrument(tracing::info_span!("agent_host.run.commit"))
        .await
    }

    /// One transaction: steps 1 to 7.
    async fn attempt(&self, h: &mut LeaseHandle, r: &RunRecord) -> Result<Committed, CommitError> {
        let txn = self.db.begin().await.map_err(db_err)?;
        let (done, outbox, approvals, settled) = match self.steps(&txn, h.inbox(), r).await {
            Ok(out) => out,
            Err(e) => {
                let _ = txn.rollback().await;
                match &e {
                    CommitError::LeaseLost => lost(LeaseLostOperation::Commit),
                    CommitError::MemoryRejected(MemoryApplyError::Conflict { .. }) => {
                        metrics::counter!(names::AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL).increment(1);
                    }
                    _ => {}
                }
                return Err(e);
            }
        };
        self.faults.reach(FaultStage::BeforeCommit).await;
        // Step 7. A failed COMMIT, or a future that the caller drops, leaves the outcome unknown,
        // and the handle is poisoned.
        commit_or_poison(h, txn.commit()).await.map_err(|_| CommitError::OutcomeUnknown)?;
        let mut ids = Vec::with_capacity(done.len());
        for (id, attempts) in done {
            metrics::histogram!(names::AGENT_HOST_EVENT_ATTEMPTS).record(f64::from(attempts));
            ids.push(EventId::from_uuid(id));
        }
        if !matches!(r.class, RunClass::Deterministic { .. }) {
            metrics::counter!(names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL, "kind" => "message").increment(outbox.messages);
            metrics::counter!(names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL, "kind" => "approval_request").increment(approvals.messages);
            metrics::counter!(names::AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL).increment(outbox.undeliverable + approvals.undeliverable);
            metrics::counter!(names::AGENT_HOST_RUN_REPORTS_TOTAL, "report" => report_of(r)).increment(1);
        }
        // The commit succeeded, so the counters and the log lines of the approval rows run now.
        let archived = settled.archived;
        settled.announce(r.run.uuid());
        Ok(Committed {
            run: r.run.clone(),
            done: ids,
            agent_archived: archived,
        })
    }

    /// Steps 1 to 6 in the open transaction. It returns the events that went to `done`, with
    /// their attempts, and the counts of the two outbox writes.
    async fn steps(&self, txn: &DatabaseTransaction, inbox_id: &InboxId, r: &RunRecord) -> Result<StepsOut, CommitError> {
        let inbox = inbox_id.uuid();
        let run = r.run.uuid();
        let token = r.token.0;

        // Step 1: lock the lease row and check the token and the expiry.
        if !lock_lease(txn, inbox, r.token).await? {
            return Err(CommitError::LeaseLost);
        }

        // Step 1a, a deferred commit, and a full commit with timer changes: lock the agent row.
        // An archived agent gets no approval request and no timer change. A deferred run stops,
        // and step 4 closes the thread with the cleanup.
        let lock_agent = match &r.class {
            RunClass::Deferred { .. } => true,
            RunClass::Completed { .. } | RunClass::Stopped { .. } => !r.timers.is_empty(),
            RunClass::Deterministic { .. } => false,
        };
        let agent_is_archived = lock_agent && agent_archived(txn, inbox).await?;
        let archived = matches!(r.class, RunClass::Deferred { .. }) && agent_is_archived;

        // Step 2: move the run out of `running`, fenced by its token.
        let run_row = match &r.class {
            RunClass::Deferred { output, usage, .. } if archived => {
                txn.query_one_raw(run_done(run, token, "stopped", output.clone(), Some(ARCHIVED_STOP.to_string()), usage, report_of(r)))
                    .await
            }
            RunClass::Completed { output, usage } => txn.query_one_raw(run_done(run, token, "completed", output.clone(), None, usage, report_of(r))).await,
            RunClass::Stopped { output, reason, usage } => txn.query_one_raw(run_done(run, token, "stopped", output.clone(), Some(reason.clone()), usage, report_of(r))).await,
            RunClass::Deferred { output, usage, .. } => txn.query_one_raw(run_done(run, token, "deferred", output.clone(), None, usage, report_of(r))).await,
            RunClass::Deterministic { error, usage, .. } => txn.query_one_raw(run_failed(run, token, error, usage.as_ref())).await,
        }
        .map_err(db_err)?;
        let Some(run_row) = run_row else {
            return Err(CommitError::LeaseLost);
        };
        let thread: Uuid = run_row.try_get("", "thread_id").map_err(db_err)?;

        // What the approval rows settled in this transaction. The caller announces it after COMMIT.
        let mut settled = Settled { archived, ..Settled::default() };

        // Steps 3 and 4.
        match &r.class {
            RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. } => {
                write_session(txn, inbox, thread, run, &r.nonce, &r.session).await.map_err(db_err)?;
                if let Some(row) = txn.query_one_raw(stmt(THREAD_SQL, [thread.into(), inbox.into()])).await.map_err(db_err)? {
                    let predecessor: Option<Uuid> = row.try_get("", "predecessor_id").map_err(db_err)?;
                    if let Some(predecessor) = predecessor {
                        txn.execute_raw(stmt(SUCCESSOR_SQL, [predecessor.into(), inbox.into(), thread.into()])).await.map_err(db_err)?;
                    }
                }
                // Step 4b, resuming run only: the rows of the deferred turn go to `resolved`, their
                // timers are cancelled, `open_deferral` is cleared and the parked events are
                // unparked (spec §6.11). It runs before the archive close and before step 5b, so
                // a resumed run that defers again sets `open_deferral` again in step 5b.
                if !r.resolved.is_empty() {
                    let report = resolve_calls(txn, inbox, thread, run, &r.resolved).await.map_err(db_err)?;
                    if !report.stale.is_empty() {
                        for id in &report.stale {
                            tracing::error!(run_id = %run, pending_call = %id.uuid(), "a pending call row did not have the expected state at the resolving commit");
                        }
                        return Err(CommitError::Refused(GUARD_MISMATCH.to_string()));
                    }
                    settled.resolved = report.resolved;
                }
                if archived {
                    tracing::warn!(run_id = %run, "a deferred run of an archived agent stops, and its thread closes");
                    settled.cleanup.add(close_thread_with_cleanup(txn, inbox, thread, &[]).await.map_err(db_err)?);
                }
            }
            RunClass::Deterministic { .. } => {
                // The next claim then starts a fresh thread. The cleanup ends an open deferral of
                // the thread too (C35): a resuming run that fills the context window ends here.
                if r.close_thread {
                    settled.cleanup.add(close_thread_with_cleanup(txn, inbox, thread, &[]).await.map_err(db_err)?);
                }
            }
        }

        // Step 5: the memory set.
        self.apply_memory(txn, inbox, &r.memory).await?;

        // Step 5a: the outbox. A failure commit writes none.
        let outbox = match &r.class {
            RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. } => {
                let writes = r.outbox.iter().map(OutboxWrite::message).collect::<Result<Vec<_>, CommitError>>()?;
                write_outbox(txn, inbox, thread, run, &writes)
                    .instrument(tracing::info_span!("agent_host.outbox.write", paigasus.outbox.message_count = r.outbox.len()))
                    .await?
            }
            RunClass::Deterministic { .. } => OutboxCounts::default(),
        };

        // Step 5b: the deferred calls.
        let approvals = match &r.class {
            RunClass::Deferred { calls, .. } if !archived => {
                let issuer = self.approvals.as_deref().ok_or_else(|| CommitError::Refused(NO_APPROVALS.to_string()))?;
                let facts = DeferFacts {
                    inbox: inbox_id.clone(),
                    thread: ThreadId::from_uuid(thread),
                    run: r.run.clone(),
                };
                let (counts, rows) = defer_step(txn, issuer, &facts, calls)
                    .instrument(tracing::info_span!("agent_host.approvals.defer", paigasus.approvals.call_count = calls.len()))
                    .await?;
                settled.deferred = rows;
                counts
            }
            _ => OutboxCounts::default(),
        };

        // Step 5c: the timer changes. A failure commit writes none: a retry makes new timer ids.
        let full = matches!(r.class, RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. });
        if full && !r.timers.is_empty() {
            if agent_is_archived {
                // The archive cancelled the live timers. The run commit drops the changes and logs
                // the counts only.
                tracing::info!(
                    run_id = %run,
                    inserts = r.timers.inserts.len(),
                    cancels = r.timers.cancels.len(),
                    "the agent is archived, so the run commit drops the timer changes of the run"
                );
            } else {
                self.apply_timers(txn, inbox_id, run, &r.timers).instrument(tracing::info_span!("agent_host.timers.apply")).await?;
            }
        }

        // Step 6: the events.
        match &r.class {
            RunClass::Completed { .. } | RunClass::Stopped { .. } | RunClass::Deferred { .. } => {
                let passed: Vec<Uuid> = r.passed.iter().map(EventId::uuid).collect();
                let rows = txn.query_all_raw(stmt(DONE_SQL, [run.into(), passed.into()])).await.map_err(db_err)?;
                let done = rows
                    .iter()
                    .map(|row| Ok((row.try_get::<Uuid>("", "id").map_err(db_err)?, row.try_get::<i32>("", "attempts").map_err(db_err)?)))
                    .collect::<Result<Vec<_>, CommitError>>()?;
                Ok((done, outbox, approvals, settled))
            }
            RunClass::Deterministic { error, retry, .. } => {
                retry_events(txn, run, retry, error).await?;
                Ok((Vec::new(), outbox, approvals, settled))
            }
        }
    }

    /// Step 5: the scope of the set must be the scope of the inbox row. Then `apply_in`, when the
    /// set has a change or a guard.
    pub(super) async fn apply_memory(&self, txn: &DatabaseTransaction, inbox: Uuid, set: &MemoryCommitSet) -> Result<(), CommitError> {
        let scope = &set.scope;
        let values = [inbox.into(), scope.org().into(), scope.agent().uuid().into(), scope.principal().uuid().into()];
        if txn.query_one_raw(stmt(SCOPE_SQL, values)).await.map_err(db_err)?.is_none() {
            return Err(CommitError::Store(SCOPE_REFUSED.to_string()));
        }
        if set.is_empty() {
            return Ok(());
        }
        let applied = match &self.memory {
            MemoryCommit::InTransaction(store) => store.apply_in(txn, set, &self.caps).await,
            // A guard, not a feature: `Config::validate` refuses the S3 store when the worker pool
            // starts, until the run-commit semantics of an external store are decided. It writes
            // nothing.
            MemoryCommit::External(_) => return Err(CommitError::Store(EXTERNAL_REFUSED.to_string())),
        };
        applied.map_err(|e| match e {
            MemoryApplyError::Conflict { .. } | MemoryApplyError::CapExceeded(_) => CommitError::MemoryRejected(e),
            MemoryApplyError::Store(_) | MemoryApplyError::Partial { .. } => CommitError::Store(e.to_string()),
        })
    }
}

impl PgRunCommitter {
    /// Step 5c: write the timer changes with `PgTimerStore::apply_in` in the run transaction
    /// (spec §4.3). A limit or a store error is a transient `Store` error. An insert for another
    /// inbox or an insert that is not valid is `Refused`, with one `error` log line that names
    /// the variant only.
    async fn apply_timers(&self, txn: &DatabaseTransaction, inbox: &InboxId, run: Uuid, changes: &TimerChanges) -> Result<(), CommitError> {
        let Some((store, caps)) = &self.timers else {
            tracing::error!(run_id = %run, "a run with timer changes has no timer store to commit them");
            return Err(CommitError::Refused(NO_TIMERS.to_string()));
        };
        match store.apply_in(txn, inbox, caps, changes.clone()).await {
            Ok(_) => Ok(()),
            Err(e @ (ApplyError::CapExceeded { .. } | ApplyError::BudgetExceeded { .. } | ApplyError::LeaseMissing | ApplyError::Store(_))) => Err(CommitError::Store(e.to_string())),
            Err(ApplyError::InboxMismatch { .. }) => Err(refuse_timers(run, "inbox_mismatch")),
            Err(ApplyError::InvalidInsert { .. }) => Err(refuse_timers(run, "invalid_insert")),
        }
    }
}

/// The refusal of the timer changes of `run`. The log line names the variant, never a timer.
fn refuse_timers(run: Uuid, variant: &'static str) -> CommitError {
    tracing::error!(run_id = %run, variant, "the run commit refused the timer changes of the run");
    CommitError::Refused(TIMERS_REFUSED.to_string())
}

/// Step 1a: lock the agent row of `inbox` and read its archive flag.
async fn agent_archived(txn: &DatabaseTransaction, inbox: Uuid) -> Result<bool, CommitError> {
    let row = txn
        .query_one_raw(stmt(LOCK_AGENT_SQL, [inbox.into()]))
        .await
        .map_err(db_err)?
        .ok_or_else(|| CommitError::Store("the agent of the inbox is missing".to_string()))?;
    row.try_get("", "archived").map_err(db_err)
}

/// The status description of a failed commit attempt: a fixed class, never the error text.
fn error_class(e: &CommitError) -> &'static str {
    match e {
        CommitError::LeaseLost => "lease_lost",
        CommitError::OutcomeUnknown => "outcome_unknown",
        CommitError::MemoryRejected(_) => "memory_rejected",
        CommitError::Store(_) => "store",
        CommitError::NotCompactable => "not_compactable",
        CommitError::Refused(_) => "refused",
    }
}

/// The run report of a full commit: `message` when the run queued a message, else `silent`. An
/// approval request is not in `r.outbox`, so it does not count: the report says what the agent sent.
fn report_of(r: &RunRecord) -> &'static str {
    if r.outbox.is_empty() { "silent" } else { "message" }
}

/// The step-2 statement of a full commit.
fn run_done(run: Uuid, token: i64, status: &str, output: Option<String>, reason: Option<String>, usage: &RunUsage, report: &str) -> sea_orm::Statement {
    let [input, output_tokens, cached, reasoning, cache_creation] = usage_values(Some(usage));
    stmt(
        RUN_DONE_SQL,
        [
            run.into(),
            token.into(),
            status.into(),
            output.into(),
            reason.into(),
            input,
            output_tokens,
            cached,
            reasoning,
            cache_creation,
            report.into(),
        ],
    )
}

/// The step-2 statement of a deterministic failure.
fn run_failed(run: Uuid, token: i64, error: &str, usage: Option<&RunUsage>) -> sea_orm::Statement {
    let [input, output, cached, reasoning, cache_creation] = usage_values(usage);
    stmt(RUN_FAILED_SQL, [run.into(), token.into(), error.into(), input, output, cached, reasoning, cache_creation])
}

/// The record with U+0000 replaced in the output, the error, the stop reason and each message. `write_session`
/// replaces it in the session rows.
fn without_nul(mut r: RunRecord) -> RunRecord {
    for m in &mut r.outbox {
        m.body = replace_nul(&m.body);
        m.subject = m.subject.as_deref().map(replace_nul);
    }
    r.class = match r.class {
        RunClass::Completed { output, usage } => RunClass::Completed {
            output: output.as_deref().map(replace_nul),
            usage,
        },
        RunClass::Stopped { output, reason, usage } => RunClass::Stopped {
            output: output.as_deref().map(replace_nul),
            reason: replace_nul(&reason),
            usage,
        },
        RunClass::Deferred { output, usage, calls } => RunClass::Deferred {
            output: output.as_deref().map(replace_nul),
            usage,
            calls: calls
                .into_iter()
                .map(|mut c| {
                    c.tool = replace_nul(&c.tool);
                    c.prompt = replace_nul(&c.prompt);
                    c.handoff_path = c.handoff_path.iter().map(|p| replace_nul(p)).collect();
                    c
                })
                .collect(),
        },
        RunClass::Deterministic { error, retry, usage } => RunClass::Deterministic {
            error: replace_nul(&error),
            retry,
            usage,
        },
    };
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_agent_host_core::ids::RunId;
    use paigasus_agent_host_core::memory::{MemoryChangeSet, MemoryScope};
    use paigasus_agent_host_core::run::LeaseToken;

    fn record(class: RunClass) -> RunRecord {
        let scope = MemoryScope::new(
            paigasus_agent_host_core::ids::AgentId::new(Uuid::nil(), Uuid::nil()),
            paigasus_agent_host_core::ids::PrincipalId::from_uuid(Uuid::nil()),
        );
        RunRecord {
            run: RunId::new(Uuid::nil(), Uuid::nil()),
            token: LeaseToken(1),
            passed: Vec::new(),
            class,
            session: Vec::new(),
            nonce: "n".into(),
            close_thread: false,
            memory: MemoryCommitSet::new(scope, MemoryChangeSet::new()),
            outbox: Vec::new(),
            resolved: Vec::new(),
            timers: paigasus_agent_host_core::timer::TimerChanges::default(),
        }
    }

    #[test]
    fn nul_is_replaced_in_the_output_the_reason_and_the_error() {
        let stopped = without_nul(record(RunClass::Stopped {
            output: Some("a\u{0}".into()),
            reason: "b\u{0}".into(),
            usage: RunUsage::default(),
        }));
        assert_eq!(
            stopped.class,
            RunClass::Stopped {
                output: Some("a\u{FFFD}".into()),
                reason: "b\u{FFFD}".into(),
                usage: RunUsage::default(),
            }
        );
        let call = paigasus_agent_host_core::deferral::approval::DeferredCall {
            deferral_id: paigasus_agent_host_core::ids::DeferralId::parse("d1").unwrap(),
            call_id: paigasus_agent_host_core::ids::CallId::parse("c1").unwrap(),
            tool: "t\u{0}".into(),
            handoff_path: vec!["h\u{0}".into()],
            prompt: "p\u{0}".into(),
            redacted_args: serde_json::json!({}),
            args_hash: paigasus_agent_host_core::deferral::ArgsHash::from_bytes([0; 32]),
        };
        let deferred = without_nul(record(RunClass::Deferred {
            output: Some("o\u{0}".into()),
            usage: RunUsage::default(),
            calls: vec![call.clone()],
        }));
        let RunClass::Deferred { output, calls, .. } = deferred.class else { panic!("deferred") };
        assert_eq!(output.as_deref(), Some("o\u{FFFD}"));
        assert_eq!((calls[0].tool.as_str(), calls[0].prompt.as_str()), ("t\u{FFFD}", "p\u{FFFD}"));
        assert_eq!(calls[0].handoff_path, ["h\u{FFFD}"]);
        let failed = without_nul(record(RunClass::Deterministic {
            error: "c\u{0}".into(),
            retry: Vec::new(),
            usage: Some(RunUsage::default()),
        }));
        assert_eq!(
            failed.class,
            RunClass::Deterministic {
                error: "c\u{FFFD}".into(),
                retry: Vec::new(),
                usage: Some(RunUsage::default()),
            }
        );
    }
}
