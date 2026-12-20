// SPDX-License-Identifier: Apache-2.0

//! The facts of a thread that the claim and the replay of a dead event both read (spec §6.11):
//! the end of a successor chain, the locks of the deferred threads, the state of the open calls,
//! and the [`EventFacts`] of one event. One copy keeps the two paths equal. The functions take a
//! transaction and lock only what their own doc says.

use std::collections::{HashMap, HashSet};

use paigasus_agent_host_core::deferral::classify::EventFacts;
use paigasus_agent_host_core::ids::{DeferralId, InboxId, ThreadId};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseTransaction, DbErr, Statement, Value};
use uuid::Uuid;

/// `$1` = inbox, `$2` = the start threads. One row per start: the end of its successor chain, or
/// a row with `is_cycle` when the chain has a cycle.
const RESOLVE_SQL: &str = "WITH RECURSIVE chain (start_id, id, successor_id) AS ( \
       SELECT t.id, t.id, t.successor_id FROM thread t WHERE t.inbox_id = $1 AND t.id = ANY($2) \
       UNION ALL \
       SELECT c.start_id, t.id, t.successor_id \
       FROM chain c JOIN thread t ON t.id = c.successor_id AND t.inbox_id = $1 \
     ) CYCLE id SET is_cycle USING path \
     SELECT start_id, id AS end_id, is_cycle FROM chain WHERE successor_id IS NULL OR is_cycle";

/// `$1` = inbox, `$2` = threads. The threads with an open deferral among `$2`, locked in id order
/// (C28). The archive of an agent locks its deferred threads in the same order and mode.
pub(crate) const LOCK_DEFERRED_SQL: &str = "SELECT id FROM thread WHERE inbox_id = $1 AND id = ANY($2) AND open_deferral \
     ORDER BY id FOR NO KEY UPDATE";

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

fn stmt(sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// The resolved thread of each start thread of `claimable`. A start whose chain has a cycle
/// resolves to `None`: it is a data error, logged once per start.
pub(crate) async fn resolve(txn: &DatabaseTransaction, inbox: &InboxId, claimable: &[(Uuid, Option<Uuid>)]) -> Result<HashMap<Uuid, Option<Uuid>>, DbErr> {
    let starts: Vec<Uuid> = claimable.iter().filter_map(|(_, t)| *t).collect::<HashSet<_>>().into_iter().collect();
    let mut resolved = HashMap::with_capacity(starts.len());
    if starts.is_empty() {
        return Ok(resolved);
    }
    let rows = txn.query_all_raw(stmt(RESOLVE_SQL, [inbox.uuid().into(), starts.into()])).await?;
    for row in rows {
        let start: Uuid = row.try_get("", "start_id")?;
        let end: Uuid = row.try_get("", "end_id")?;
        let is_cycle: bool = row.try_get("", "is_cycle")?;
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

/// The deferred, open threads among `threads`: `Some(park_until)`, or `None` when the thread must
/// not park an event (an overdue row, or no live row). A thread that is not deferred has no entry.
/// It takes no lock.
pub(crate) async fn deferred_facts(txn: &DatabaseTransaction, inbox: Uuid, threads: Vec<Uuid>) -> Result<HashMap<Uuid, Option<i64>>, DbErr> {
    let mut deferred: HashMap<Uuid, Option<i64>> = HashMap::new();
    for row in txn.query_all_raw(stmt(DEFERRED_FACTS_SQL, [inbox.into(), threads.into()])).await? {
        let thread: Uuid = row.try_get("", "id")?;
        let overdue: bool = row.try_get("", "overdue")?;
        let park_until: Option<i64> = row.try_get("", "park_until")?;
        deferred.insert(thread, park_until.filter(|_| !overdue));
    }
    Ok(deferred)
}

/// What the facts of one event are built from.
pub(crate) struct EventParts<'a> {
    /// The id of the event, for the log line of a bad timer event.
    pub id: Uuid,
    pub source: &'a str,
    /// The `threadid` of the envelope, as text. The claim sets `thread_id` of an event to the
    /// thread of its run, so only the envelope tells which thread the event names itself.
    pub envelope_thread: Option<&'a str>,
    /// `data.deferralId` of a system timer event. Other events have none.
    pub timer_deferral: Option<&'a str>,
}

/// The [`EventFacts`] of one event. `resolved` is the end of its chain, and `facts_of` is the entry
/// of `resolved` in the map of [`deferred_facts`] (`None` when the thread is not deferred).
pub(crate) fn event_facts<'a>(parts: &EventParts<'a>, resolved: Option<Uuid>, facts_of: Option<Option<i64>>) -> EventFacts<'a> {
    EventFacts {
        source: parts.source,
        timer_deferral: parts.timer_deferral.and_then(|d| {
            let parsed = DeferralId::parse(d).ok();
            if parsed.is_none() {
                tracing::warn!(event = %parts.id, "a system timer event has a malformed deferral id; it is not an expiry event");
            }
            parsed
        }),
        decision_deferral: None,
        // An event with no `threadid` in its envelope never supersedes, also when an earlier
        // claim set its `thread_id` (spec §6.11).
        own_thread: parts.envelope_thread.and_then(|raw| ThreadId::parse(raw).ok()),
        resolved_thread: resolved.map(ThreadId::from_uuid),
        resolved_open_deferral: facts_of.is_some(),
        resolved_overdue: matches!(facts_of, Some(None)),
    }
}
