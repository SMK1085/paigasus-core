// SPDX-License-Identifier: Apache-2.0

//! The claim of a batch of events (spec §8.4, §8.4.1). One transaction rotates the token, locks
//! the lease row, moves exhausted events to `dead`, resolves the threads, groups one batch and
//! opens one run for it.
//!
//! On an inbox with deferred tool calls (spec §6.11), the same transaction also closes a deferred
//! thread with a dead event (C28), and parks the events that wait on a deferred thread (C33).
//!
//! Lock order: the lease row, then the deferred threads of the dead events (`FOR NO KEY UPDATE`,
//! in id order), then the dead events, then the pending call rows, the expiry timers and the
//! parked events of those threads (the thread-close cleanup), then the events that the claim
//! parks or marks. The claim locks no thread row after it locks an event row. Its other thread
//! references (the run insert, the thread of a marked event) take only `FOR KEY SHARE`, which
//! `FOR NO KEY UPDATE` does not block.
//!
//! The archive of an agent locks the agent row, then its deferred threads in id order, then their
//! rows, timers and parked events. It takes no lease, and the claim never locks an agent row. So
//! the claim and the archive cannot wait on each other in a cycle. The run commit and compaction
//! hold the lease, so they never run during a claim of the same inbox. The reply endpoint locks
//! one pending call row and then inserts an event, which takes only `FOR KEY SHARE` on the thread.
//! The step that finds the dead events of a deferred thread reads them first with no lock (step
//! 3), locks their threads, and only then moves the events to `dead`. The lease keeps that set of
//! events stable between the read and the update.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::deferral::classify::{EventFacts, parks_at_claim};
use paigasus_agent_host_core::ids::{DeferralId, InboxId, RunId, ThreadId};
use paigasus_agent_host_core::lease::{ClaimError, LeaseHandle};
use paigasus_agent_host_core::ports::ClaimRepository;
use paigasus_agent_host_core::run::LeaseToken;
use paigasus_agent_host_core::timer::TIMER_SOURCE_SYSTEM;
use paigasus_observability::names::{self, InboxDeadReason, LeaseLostOperation};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseTransaction, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::take::ttl_micros;
use super::{PgLeaseStore, commit_or_poison, lock_live_lease, lost};
use crate::adapters::id::mint_uuid;
use crate::adapters::persistence::inbox_repository::{event_columns, row_to_event};
use crate::adapters::persistence::pending_calls::{CleanupCounts, close_thread_with_cleanup};

/// The `last_error` of an event that a claim moves to `dead`.
pub const DEAD_REASON: &str = "max attempts reached without a commit";

/// `$1` = inbox, `$2` = token. Zero rows means that the lease is lost. A rotation makes every
/// run of the old token stale, so its events are free again.
const ROTATE_SQL: &str = "UPDATE inbox_lease SET token = token + 1 \
     WHERE inbox_id = $1 AND token = $2 AND expires_at > clock_timestamp() RETURNING token";

/// `$1` = inbox, `$2` = token. No row means that the lease is lost.
const LOCK_SQL: &str = "SELECT token FROM inbox_lease \
     WHERE inbox_id = $1 AND token = $2 AND expires_at > clock_timestamp() FOR UPDATE";

/// The "free" rule of §8.4 step 4 on the alias `e`, with `$2` = the current token. A run of a
/// crashed worker has an old token, so its events are free with no reaper.
macro_rules! free {
    () => {
        "(e.claimed_run_id IS NULL OR NOT EXISTS (SELECT 1 FROM run r \
          WHERE r.id = e.claimed_run_id AND r.status = 'running' AND r.lease_token = $2))"
    };
}

/// The exhausted events (§8.4.1) on the alias `e`, with `$1` = inbox, `$2` = token and `$3` = max
/// attempts.
macro_rules! exhausted {
    () => {
        concat!("e.inbox_id = $1 AND e.status = 'pending' AND e.not_before <= now() AND e.attempts >= $3 AND ", free!())
    };
}

/// `$1` = inbox, `$2` = token, `$3` = max attempts. The events that `DEAD_SQL` moves, read with no
/// lock, so that the claim can lock their deferred threads first (C28).
const EXHAUSTED_SQL: &str = concat!("SELECT e.id, e.thread_id FROM inbox_event e WHERE ", exhausted!());

/// `$1` = inbox, `$2` = token, `$3` = max attempts, `$4` = `DEAD_REASON` (§8.4.1). The error of
/// the last failure stays; `DEAD_REASON` fills only an empty `last_error` (SMA-790 §6.9).
const DEAD_SQL: &str = concat!(
    "UPDATE inbox_event e SET status = 'dead', dead_reason = 'max_attempts', last_error = COALESCE(e.last_error, $4) WHERE ",
    exhausted!(),
    " RETURNING e.attempts"
);

/// `$1` = inbox, `$2` = threads. The threads with an open deferral among `$2`, locked in id order
/// (C28). The archive of an agent locks its deferred threads in the same order and mode.
const LOCK_DEFERRED_SQL: &str = "SELECT id FROM thread WHERE inbox_id = $1 AND id = ANY($2) AND open_deferral \
     ORDER BY id FOR NO KEY UPDATE";

/// `$1` = inbox, `$2` = token, `$3` = max attempts, `$4` = `TIMER_SOURCE_SYSTEM`. The claimable
/// events, the oldest first, with the source, the `threadid` of the envelope and, for a system
/// timer event, `data.deferralId`.
const CLAIMABLE_SQL: &str = concat!(
    "SELECT e.id, e.thread_id, e.source, e.envelope ->> 'threadid' AS envelope_thread, \
            CASE WHEN e.source = $4 THEN e.envelope -> 'data' ->> 'deferralId' END AS timer_deferral \
     FROM inbox_event e \
     WHERE e.inbox_id = $1 AND e.status = 'pending' AND e.not_before <= now() AND e.attempts < $3 AND ",
    free!(),
    " ORDER BY e.received_at, e.id"
);

/// `$1` = inbox, `$2` = the start threads. One row per start: the end of its successor chain, or
/// a row with `is_cycle` when the chain has a cycle.
const RESOLVE_SQL: &str = "WITH RECURSIVE chain (start_id, id, successor_id) AS ( \
       SELECT t.id, t.id, t.successor_id FROM thread t WHERE t.inbox_id = $1 AND t.id = ANY($2) \
       UNION ALL \
       SELECT c.start_id, t.id, t.successor_id \
       FROM chain c JOIN thread t ON t.id = c.successor_id AND t.inbox_id = $1 \
     ) CYCLE id SET is_cycle USING path \
     SELECT start_id, id AS end_id, is_cycle FROM chain WHERE successor_id IS NULL OR is_cycle";

/// `$1` = inbox, `$2` = threads. The facts of each thread among `$2` that has an open deferral
/// and is not closed: `overdue` when an open row has `expires_at <= statement_timestamp()`, and
/// `park_until` in
/// Unix seconds: the earliest `expires_at` of the open rows, or, when no row is open, the latest
/// `expires_at` of the live rows. `park_until` is `NULL` when the thread has no live row. The
/// claim can wait for a lock after its transaction starts, so `now()` can be too early: a row that
/// expired during the wait must count as overdue.
///
/// It takes no lock. Only the run commit, compaction and the archive close a thread. The first
/// two hold the lease, so they do not run during a claim. The archive makes the inbox no
/// candidate, so an event that a claim parks on an archived thread is never claimed anyway.
const DEFERRED_FACTS_SQL: &str = "SELECT t.id, \
       EXISTS (SELECT 1 FROM pending_tool_call p WHERE p.inbox_id = t.inbox_id AND p.thread_id = t.id \
               AND p.state = 'open' AND p.expires_at <= statement_timestamp()) AS overdue, \
       EXTRACT(EPOCH FROM COALESCE( \
         (SELECT min(p.expires_at) FROM pending_tool_call p WHERE p.inbox_id = t.inbox_id AND p.thread_id = t.id AND p.state = 'open'), \
         (SELECT max(p.expires_at) FROM pending_tool_call p WHERE p.inbox_id = t.inbox_id AND p.thread_id = t.id AND p.state <> 'resolved') \
       ))::bigint AS park_until \
     FROM thread t WHERE t.inbox_id = $1 AND t.id = ANY($2) AND t.open_deferral AND NOT t.closed";

/// The minimum wait of a parked event, in seconds. The park time can be in the past: the latest
/// `expires_at` of a decided row whose resume keeps failing, for example. A past `not_before`
/// makes the inbox a candidate again at once, and each claim then parks the same event again.
/// The minimum wait stops that loop. The re-park of a waiting run uses the same minimum.
pub(crate) const PARK_MIN_WAIT_SECS: i64 = 60;

/// `$1` = inbox, `$2` = the deferred thread, `$3` = the park time in Unix seconds, `$4` = the
/// events, `$5` = `PARK_MIN_WAIT_SECS`. The events wait on the thread until the park time, and at
/// least `$5` seconds after the write (`clock_timestamp()`, not the start of the transaction).
/// `attempts` does not change: no run claimed them.
const PARK_SQL: &str = "UPDATE inbox_event SET parked_on = $2, \
       not_before = GREATEST(to_timestamp($3::bigint), clock_timestamp() + ($5::bigint * interval '1 second')) \
     WHERE inbox_id = $1 AND id = ANY($4) AND status = 'pending'";

/// `$1` = thread, `$2` = thread ttl in microseconds, `$3` = inbox.
const LIVENESS_SQL: &str = "SELECT closed, open_deferral, \
       (last_run_at IS NULL OR last_run_at >= now() - ($2::bigint * interval '1 microsecond')) AS recent, \
       last_run_at IS NULL AS never_run \
     FROM thread WHERE id = $1 AND inbox_id = $3";

/// `$1` = thread, `$2` = inbox, `$3` = predecessor or `NULL`.
const INSERT_THREAD_SQL: &str = "INSERT INTO thread (id, inbox_id, predecessor_id) VALUES ($1, $2, $3)";

/// `$1` = run, `$2` = inbox, `$3` = thread, `$4` = token.
const INSERT_RUN_SQL: &str = "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ($1, $2, $3, $4, 'running')";

/// `$1` = run, `$2` = the claimed events.
const INSERT_RUN_EVENT_SQL: &str = "INSERT INTO run_event (run_id, event_id) SELECT $1, unnest($2::uuid[])";

/// `$1` = run, `$2` = thread, `$3` = inbox, `$4` = the claimed events. The events stay `pending`.
/// A claimed event is not parked any more: an unpark of its old thread must not cancel the
/// back-off of its run, and must not wait on its row lock.
const MARK_SQL: &str = concat!(
    "UPDATE inbox_event SET claimed_run_id = $1, thread_id = $2, attempts = attempts + 1, parked_on = NULL \
     WHERE inbox_id = $3 AND id = ANY($4) RETURNING ",
    event_columns!()
);

fn store(e: impl std::fmt::Display) -> ClaimError {
    ClaimError::Store(e.to_string())
}

fn stmt(sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// The outcome of the transaction, before the commit.
#[allow(clippy::large_enum_variant, reason = "one short-lived value for each claim; the claim is not boxed")]
enum Step {
    /// The lease is lost. Roll back.
    Lost,
    /// Commit. `token` is the current token, `dead` the attempts of each event moved to `dead`.
    /// `cleanup` counts the approval rows that the dead-event cleanup resolved, and `closed` names
    /// each thread that it closed, with its abandoned rows. The caller counts and logs them after
    /// the commit.
    Commit {
        token: LeaseToken,
        dead: Vec<i32>,
        claim: Option<Claim>,
        cleanup: CleanupCounts,
        closed: Vec<(Uuid, u64)>,
    },
}

impl PgLeaseStore {
    /// Claim one batch of events under the lease of `handle` (spec §8.4). `Ok(None)` means that no
    /// event is claimable; the lease is still held. A `COMMIT` error, or a claim future that the
    /// caller drops during the `COMMIT`, leaves the outcome unknown, so it poisons the handle.
    pub async fn claim_events(&self, handle: &mut LeaseHandle, cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError> {
        handle.check_claim()?;
        let txn = self.db.begin().await.map_err(store)?;
        match claim_in(&txn, handle, cfg).await? {
            Step::Lost => {
                txn.rollback().await.map_err(store)?;
                lost(LeaseLostOperation::Claim);
                Err(ClaimError::LeaseLost)
            }
            Step::Commit { token, dead, claim, cleanup, closed } => {
                // The database may have rotated the token and opened the run. If the commit fails
                // or the caller drops this future during it, the handle keeps the old token and no
                // open claim, so it is poisoned (as in the run commit).
                commit_or_poison(handle, txn.commit()).await.map_err(store)?;
                handle.record_claim(token, claim.as_ref().map(|c| c.run.clone()));
                // The commit succeeded, so the rows that the cleanup resolved count now.
                let inbox = handle.inbox().uuid();
                for (thread, abandoned) in closed {
                    tracing::error!(
                        inbox = %inbox,
                        thread = %thread,
                        abandoned,
                        "an event of a thread with deferred tool calls is dead; the thread is closed"
                    );
                }
                cleanup.record(None);
                if !dead.is_empty() {
                    InboxDeadReason::MaxAttempts.count(u64::try_from(dead.len()).unwrap_or(u64::MAX));
                }
                for attempts in dead {
                    metrics::histogram!(names::AGENT_HOST_EVENT_ATTEMPTS).record(f64::from(attempts));
                }
                if claim.is_some() {
                    metrics::counter!(names::AGENT_HOST_CLAIMS_TOTAL).increment(1);
                }
                Ok(claim)
            }
        }
    }
}

#[async_trait]
impl ClaimRepository for PgLeaseStore {
    async fn claim(&self, handle: &mut LeaseHandle, cfg: &ClaimConfig) -> Result<Option<Claim>, ClaimError> {
        self.claim_events(handle, cfg).await
    }
}

/// Steps 1 to 8 of §8.4 in the open transaction.
async fn claim_in(txn: &DatabaseTransaction, handle: &LeaseHandle, cfg: &ClaimConfig) -> Result<Step, ClaimError> {
    let inbox = handle.inbox().uuid();

    // Step 1: lock the lease row of the handle's token and check the expiry after the lock is held
    // (ADR-0028 (b)). Then rotate the token, except on the first claim after a take.
    let mut token = handle.token();
    if !lock_live_lease(txn, inbox, token).await.map_err(store)? {
        return Ok(Step::Lost);
    }
    if handle.needs_rotation() {
        let Some(row) = txn.query_one_raw(stmt(ROTATE_SQL, [inbox.into(), token.0.into()])).await.map_err(store)? else {
            return Ok(Step::Lost);
        };
        token = LeaseToken(row.try_get("", "token").map_err(store)?);
    }

    // Step 2: check the lease row with the current token. Step 1 holds the row lock, so this does
    // not wait.
    if txn.query_one_raw(stmt(LOCK_SQL, [inbox.into(), token.0.into()])).await.map_err(store)?.is_none() {
        return Ok(Step::Lost);
    }

    // Step 3: move exhausted events to `dead`. First lock the deferred threads of those events
    // (C28), then lock the events: the archive locks a thread before the events parked on it.
    let max_attempts = i64::from(cfg.max_attempts);
    let deferred = lock_dead_deferrals(txn, handle.inbox(), token, max_attempts).await?;
    let dead = txn
        .query_all_raw(stmt(DEAD_SQL, [inbox.into(), token.0.into(), max_attempts.into(), DEAD_REASON.into()]))
        .await
        .map_err(store)?
        .iter()
        .map(|row| row.try_get::<i32>("", "attempts").map_err(store))
        .collect::<Result<Vec<_>, _>>()?;

    // Step 3a (C28): close each locked deferred thread with the thread-close cleanup. It unparks
    // the events of the thread, so step 4 can claim them.
    let (cleanup, closed) = close_dead_deferrals(txn, handle.inbox(), &deferred).await?;

    // Step 4: the claimable events, the oldest first.
    let rows = txn
        .query_all_raw(stmt(CLAIMABLE_SQL, [inbox.into(), token.0.into(), max_attempts.into(), TIMER_SOURCE_SYSTEM.into()]))
        .await
        .map_err(store)?;
    let mut candidates: Vec<Candidate> = Vec::with_capacity(rows.len());
    for row in rows {
        candidates.push(Candidate {
            id: row.try_get("", "id").map_err(store)?,
            thread: row.try_get("", "thread_id").map_err(store)?,
            source: row.try_get("", "source").map_err(store)?,
            envelope_thread: row.try_get("", "envelope_thread").map_err(store)?,
            timer_deferral: row.try_get("", "timer_deferral").map_err(store)?,
        });
    }
    if candidates.is_empty() {
        return Ok(Step::Commit {
            token,
            dead,
            claim: None,
            cleanup,
            closed,
        });
    }
    let mut claimable: Vec<(Uuid, Option<Uuid>)> = candidates.iter().map(|c| (c.id, c.thread)).collect();

    // Step 5: resolve each thread to the end of its successor chain.
    let resolved = resolve(txn, handle.inbox(), &claimable).await?;
    let key = |thread: Option<Uuid>| thread.and_then(|t| resolved.get(&t).copied().flatten());

    // Step 5a (C33): park the events that wait on a deferred thread, so they do not block the
    // inbox. If no event is left, commit the parking and claim nothing.
    let parked = park(txn, inbox, &candidates, &key).await?;
    claimable.retain(|(id, _)| !parked.contains(id));
    let Some(&(_, oldest_thread)) = claimable.first() else {
        return Ok(Step::Commit {
            token,
            dead,
            claim: None,
            cleanup,
            closed,
        });
    };

    // Step 6: the group of the oldest event.
    let group = key(oldest_thread);
    let limit = usize::try_from(cfg.batch_limit).unwrap_or(usize::MAX);
    let events: Vec<Uuid> = claimable.iter().filter(|(_, t)| key(*t) == group).map(|(id, _)| *id).take(limit).collect();
    let (thread, fresh_thread) = run_thread(txn, inbox, group, cfg).await?;

    // Step 7: the run and one `run_event` row per event.
    let run = mint_uuid();
    txn.execute_raw(stmt(INSERT_RUN_SQL, [run.into(), inbox.into(), thread.into(), token.0.into()])).await.map_err(store)?;
    txn.execute_raw(stmt(INSERT_RUN_EVENT_SQL, [run.into(), events.clone().into()])).await.map_err(store)?;

    // Step 8: mark the events. They stay `pending`; their thread becomes the run's thread.
    let rows = txn
        .query_all_raw(stmt(MARK_SQL, [run.into(), thread.into(), inbox.into(), events.clone().into()]))
        .await
        .map_err(store)?;
    let mut marked = HashMap::with_capacity(rows.len());
    for row in &rows {
        let event = row_to_event(row, handle.inbox()).map_err(|e| ClaimError::Store(e.0))?;
        marked.insert(event.id.uuid(), event);
    }
    let events = events
        .iter()
        .map(|id| marked.remove(id).ok_or_else(|| ClaimError::Store(format!("claimed event {id} was not marked"))))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(Step::Commit {
        token,
        dead,
        cleanup,
        closed,
        claim: Some(Claim {
            run: RunId::new(handle.inbox().org(), run),
            thread: ThreadId::from_uuid(thread),
            lease_token: token,
            fresh_thread,
            events,
        }),
    })
}

/// One claimable event, as step 4 reads it.
struct Candidate {
    id: Uuid,
    thread: Option<Uuid>,
    source: String,
    /// The `threadid` of the envelope, as text. The claim sets `thread_id` of an event to the
    /// thread of its run, so only the envelope tells which thread the event names itself.
    envelope_thread: Option<String>,
    /// `data.deferralId` of a system timer event. Other events have none.
    timer_deferral: Option<String>,
}

/// Step 3 (C28): the deferred threads that the exhausted events resolve to, locked in id order
/// before `DEAD_SQL` locks the events. The lease keeps the set of exhausted events the same until
/// `DEAD_SQL` runs: only a claim or a run commit of this inbox changes `attempts` or `status`.
async fn lock_dead_deferrals(txn: &DatabaseTransaction, inbox: &InboxId, token: LeaseToken, max_attempts: i64) -> Result<Vec<Uuid>, ClaimError> {
    let rows = txn
        .query_all_raw(stmt(EXHAUSTED_SQL, [inbox.uuid().into(), token.0.into(), max_attempts.into()]))
        .await
        .map_err(store)?;
    let mut exhausted: Vec<(Uuid, Option<Uuid>)> = Vec::with_capacity(rows.len());
    for row in rows {
        exhausted.push((row.try_get("", "id").map_err(store)?, row.try_get("", "thread_id").map_err(store)?));
    }
    let resolved = resolve(txn, inbox, &exhausted).await?;
    let threads: Vec<Uuid> = resolved.values().filter_map(|t| *t).collect::<BTreeSet<_>>().into_iter().collect();
    if threads.is_empty() {
        return Ok(Vec::new());
    }
    let rows = txn.query_all_raw(stmt(LOCK_DEFERRED_SQL, [inbox.uuid().into(), threads.into()])).await.map_err(store)?;
    rows.iter().map(|row| row.try_get("", "id").map_err(store)).collect()
}

/// Step 3a (C28): close each deferred thread of `threads` (a dead event resolves to it) with the
/// thread-close cleanup (spec §6.12, C35). The live rows get the outcome `abandoned`: no hash
/// check ran, so no row is `refused`. Its session holds a call with no result, so the next event
/// of the thread goes to a successor thread. It logs nothing: it returns each closed thread with
/// its abandoned rows, and the caller logs them after the commit.
async fn close_dead_deferrals(txn: &DatabaseTransaction, inbox: &InboxId, threads: &[Uuid]) -> Result<(CleanupCounts, Vec<(Uuid, u64)>), ClaimError> {
    let mut total = CleanupCounts::default();
    let mut closed = Vec::with_capacity(threads.len());
    for &thread in threads {
        let counts = close_thread_with_cleanup(txn, inbox.uuid(), thread, &[]).await.map_err(store)?;
        closed.push((thread, counts.abandoned));
        total.add(counts);
    }
    Ok((total, closed))
}

/// Step 5a (C33): park every event of `candidates` that waits on a deferred thread. It sets
/// `parked_on` and `not_before` and returns the ids of the parked events. An event of a thread
/// with an overdue open row is not parked (Parking item 5): the claim takes it, and the
/// resolution step then expires the row. An event of a deferred thread with no live row is not
/// parked either: no row can wake it.
async fn park(txn: &DatabaseTransaction, inbox: Uuid, candidates: &[Candidate], key: &impl Fn(Option<Uuid>) -> Option<Uuid>) -> Result<HashSet<Uuid>, ClaimError> {
    let threads: Vec<Uuid> = candidates.iter().filter_map(|c| key(c.thread)).collect::<BTreeSet<_>>().into_iter().collect();
    if threads.is_empty() {
        return Ok(HashSet::new());
    }
    // The deferred threads: `Some(park_until)`, or `None` when the thread must not park an event.
    let mut deferred: HashMap<Uuid, Option<i64>> = HashMap::new();
    for row in txn.query_all_raw(stmt(DEFERRED_FACTS_SQL, [inbox.into(), threads.into()])).await.map_err(store)? {
        let thread: Uuid = row.try_get("", "id").map_err(store)?;
        let overdue: bool = row.try_get("", "overdue").map_err(store)?;
        let park_until: Option<i64> = row.try_get("", "park_until").map_err(store)?;
        deferred.insert(thread, park_until.filter(|_| !overdue));
    }
    if deferred.is_empty() {
        return Ok(HashSet::new());
    }

    let mut by_thread: BTreeMap<Uuid, (i64, Vec<Uuid>)> = BTreeMap::new();
    for c in candidates {
        let resolved = key(c.thread);
        let facts_of = resolved.and_then(|t| deferred.get(&t).copied());
        let facts = EventFacts {
            source: &c.source,
            timer_deferral: c.timer_deferral.as_deref().and_then(|d| {
                let parsed = DeferralId::parse(d).ok();
                if parsed.is_none() {
                    tracing::warn!(event = %c.id, "a system timer event has a malformed deferral id; it is not an expiry event");
                }
                parsed
            }),
            decision_deferral: None,
            // An event with no `threadid` in its envelope never supersedes, also when an earlier
            // claim set its `thread_id` (spec §6.11).
            own_thread: c.envelope_thread.as_deref().and_then(|raw| ThreadId::parse(raw).ok()),
            resolved_thread: resolved.map(ThreadId::from_uuid),
            resolved_open_deferral: facts_of.is_some(),
            resolved_overdue: matches!(facts_of, Some(None)),
        };
        if let (true, Some(thread), Some(Some(until))) = (parks_at_claim(&facts), resolved, facts_of) {
            by_thread.entry(thread).or_insert_with(|| (until, Vec::new())).1.push(c.id);
        }
    }
    let mut parked = HashSet::new();
    for (thread, (until, events)) in by_thread {
        parked.extend(events.iter().copied());
        txn.execute_raw(stmt(PARK_SQL, [inbox.into(), thread.into(), until.into(), events.into(), PARK_MIN_WAIT_SECS.into()]))
            .await
            .map_err(store)?;
    }
    Ok(parked)
}

/// The resolved thread of each start thread of `claimable`. A start whose chain has a cycle
/// resolves to `None`: it is a data error, logged once per start.
async fn resolve(txn: &DatabaseTransaction, inbox: &InboxId, claimable: &[(Uuid, Option<Uuid>)]) -> Result<HashMap<Uuid, Option<Uuid>>, ClaimError> {
    let starts: Vec<Uuid> = claimable.iter().filter_map(|(_, t)| *t).collect::<HashSet<_>>().into_iter().collect();
    let mut resolved = HashMap::with_capacity(starts.len());
    if starts.is_empty() {
        return Ok(resolved);
    }
    let rows = txn.query_all_raw(stmt(RESOLVE_SQL, [inbox.uuid().into(), starts.into()])).await.map_err(store)?;
    for row in rows {
        let start: Uuid = row.try_get("", "start_id").map_err(store)?;
        let end: Uuid = row.try_get("", "end_id").map_err(store)?;
        let is_cycle: bool = row.try_get("", "is_cycle").map_err(store)?;
        if is_cycle {
            if resolved.insert(start, None) != Some(None) {
                tracing::warn!(inbox = %inbox.uuid(), thread = %start, "the successor chain of a thread has a cycle; its events are claimed as having no thread");
            }
        } else {
            resolved.entry(start).or_insert(Some(end));
        }
    }
    Ok(resolved)
}

/// The thread of the run and its `fresh_thread` flag. A live resolved thread is used as it is. A
/// thread that is not live gets a new successor thread, and no thread gets a new thread.
///
/// A thread is live when it is not closed and it ran in the last `thread_ttl`, or it has an open
/// deferral (A6): an approval that comes after the ttl resumes the same thread.
async fn run_thread(txn: &DatabaseTransaction, inbox: Uuid, resolved: Option<Uuid>, cfg: &ClaimConfig) -> Result<(Uuid, bool), ClaimError> {
    if let Some(thread) = resolved {
        let row = txn
            .query_one_raw(stmt(LIVENESS_SQL, [thread.into(), ttl_micros(cfg.thread_ttl).into(), inbox.into()]))
            .await
            .map_err(store)?
            .ok_or_else(|| ClaimError::Store(format!("resolved thread {thread} is gone")))?;
        let closed: bool = row.try_get("", "closed").map_err(store)?;
        let open_deferral: bool = row.try_get("", "open_deferral").map_err(store)?;
        let recent: bool = row.try_get("", "recent").map_err(store)?;
        let never_run: bool = row.try_get("", "never_run").map_err(store)?;
        if !closed && (recent || open_deferral) {
            return Ok((thread, never_run));
        }
    }
    let new = mint_uuid();
    txn.execute_raw(stmt(INSERT_THREAD_SQL, [new.into(), inbox.into(), resolved.into()])).await.map_err(store)?;
    Ok((new, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn handle() -> LeaseHandle {
        LeaseHandle::new(InboxId::new(Uuid::nil(), Uuid::nil()), LeaseToken(1), "h".to_owned())
    }

    #[tokio::test]
    async fn a_commit_that_the_caller_drops_poisons_the_handle() {
        let mut h = handle();
        let pending = std::future::pending::<Result<(), String>>();
        let outcome = tokio::time::timeout(Duration::from_millis(20), commit_or_poison(&mut h, pending)).await;
        assert!(outcome.is_err(), "the commit never returns");
        assert!(h.is_poisoned());
    }

    #[tokio::test]
    async fn a_failed_commit_poisons_and_a_good_commit_does_not() {
        let mut h = handle();
        assert_eq!(commit_or_poison(&mut h, async { Ok::<(), String>(()) }).await, Ok(()));
        assert!(!h.is_poisoned());
        assert!(commit_or_poison(&mut h, async { Err::<(), String>("x".into()) }).await.is_err());
        assert!(h.is_poisoned());
    }
}
