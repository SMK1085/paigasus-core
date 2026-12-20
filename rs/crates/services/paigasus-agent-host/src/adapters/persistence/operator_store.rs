// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the operator API (SMA-799).

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::classify::{EventClass, classify_event, parks_at_claim};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::timer::TIMER_SOURCE_SYSTEM;
use paigasus_observability::names::EventReplayResult;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, QueryResult, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::thread_facts::{self, EventParts};
use super::time::from_micros;
use crate::application::operator::Cursor;
use crate::application::operator::lists::DATA_JSON_MAX_BYTES;
use crate::application::operator::{
    EventContent, EventDeadReason, EventQuery, EventRow, EventSummary, InboxEventStatus, InboxFacts, InboxQuery, InboxRow, OperatorStore, ReplayCommand, ReplayResult, RunRef, RunRow,
};

/// The facts of an inbox of one org, with the name and the archive flag of its agent.
const INBOX_FACTS_SQL: &str = "SELECT i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, \
     (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE i.id = $1 AND i.org_id = $2";

fn store_err(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

/// Read a column of a row, or a [`RepositoryError`] that names only the column.
fn get<T: sea_orm::TryGetable>(row: &QueryResult, column: &str) -> Result<T, RepositoryError> {
    row.try_get("", column).map_err(|e| RepositoryError::Store(format!("the column {column} cannot be read: {e}")))
}

/// A number from a `bigint` or `integer` column that must not be negative.
fn unsigned(value: i64, column: &str) -> Result<u64, RepositoryError> {
    u64::try_from(value).map_err(|_| RepositoryError::Store(format!("the column {column} is negative")))
}

/// The open approvals of an inbox: the rule of the approval queue.
const OPEN_APPROVAL: &str = "p.state = 'open' AND p.decision IS NULL AND p.expires_at > now()";

/// A page of inboxes with the exact counts. `$1` org, `$2` principal or NULL, `$3` agent or NULL,
/// `$4` the last inbox id of the page before or NULL, `$5` needs attention, `$6` limit. An archived agent never needs attention: no worker reads its events.
fn inbox_list_sql() -> String {
    format!(
        "SELECT i.id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived, c.dead, c.open_approvals \
         FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
         CROSS JOIN LATERAL (SELECT \
            (SELECT count(*) FROM inbox_event e WHERE e.inbox_id = i.id AND e.status = 'dead') AS dead, \
            (SELECT count(*) FROM pending_tool_call p WHERE p.inbox_id = i.id AND {OPEN_APPROVAL}) AS open_approvals) c \
         WHERE i.org_id = $1 AND ($2::uuid IS NULL OR i.principal_id = $2) AND ($3::uuid IS NULL OR i.agent_id = $3) \
           AND ($4::uuid IS NULL OR i.id > $4) AND (NOT $5::boolean OR (a.archived_at IS NULL AND (c.dead > 0 OR c.open_approvals > 0))) \
         ORDER BY i.id LIMIT $6"
    )
}

/// The counts of one inbox. `$1` inbox, `$2` org.
fn inbox_counts_sql() -> String {
    format!(
        "SELECT (SELECT count(*) FROM inbox_event e WHERE e.inbox_id = i.id AND e.status = 'dead') AS dead, \
                (SELECT count(*) FROM pending_tool_call p WHERE p.inbox_id = i.id AND {OPEN_APPROVAL}) AS open_approvals \
         FROM inbox i WHERE i.id = $1 AND i.org_id = $2"
    )
}

/// Does a run of the inbox run now? `$1` inbox, `$2` org. The org is bound through the inbox row,
/// as `list_inbox_runs` does.
const RUN_ACTIVE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM run r JOIN inbox i ON i.id = r.inbox_id WHERE r.inbox_id = $1 AND i.org_id = $2 AND r.status = 'running') AS active";

/// The inboxes of an agent. `$1` agent, `$2` org, `$3` principal or NULL.
const AGENT_INBOXES_SQL: &str = "SELECT i.id, i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
     WHERE i.agent_id = $1 AND i.org_id = $2 AND ($3::uuid IS NULL OR i.principal_id = $3) ORDER BY i.id";

/// The columns of an event summary. `e` is `inbox_event`. Times are epoch microseconds.
const EVENT_COLUMNS: &str = "e.id, e.ce_type, e.source, (EXTRACT(EPOCH FROM e.received_at) * 1000000)::bigint AS received_us, e.status, e.attempts, e.dead_reason, \
     (e.status = 'pending' AND e.parked_on IS NOT NULL) AS waiting, e.replay_count, \
     (EXTRACT(EPOCH FROM e.replayed_at) * 1000000)::bigint AS replayed_us, e.replayed_by";

/// The page condition `(time, id) <op> (cursor)` on the columns of `alias`, with `op` as `<` or
/// `>`. `micros` and `id` are the numbers of the two parameters. The time is rebuilt from whole
/// seconds and the rest in microseconds, both exact in a float, so no rounding skips or repeats a
/// row.
pub(super) fn beyond_cursor(alias: &str, time_column: &str, op: &str, micros: usize, id: usize) -> String {
    format!(
        "({alias}.{time_column}, {alias}.id) {op} ('epoch'::timestamptz + (${micros}::bigint / 1000000) * interval '1 second' \
         + (${micros}::bigint % 1000000) * interval '1 microsecond', ${id}::uuid)"
    )
}

/// The page condition `(time, id) < (cursor)`: newest first.
fn before_cursor(alias: &str, time_column: &str, micros: usize, id: usize) -> String {
    beyond_cursor(alias, time_column, "<", micros, id)
}

/// The query of a page of events. `$1` inbox, then the status when `status`, then the two
/// numbers of the cursor when `cursor`, then the limit. It is public so that a test can run
/// `EXPLAIN` on the exact text.
#[must_use]
pub fn list_events_sql(status: bool, cursor: bool) -> String {
    let mut next = 2;
    let mut sql = format!("SELECT {EVENT_COLUMNS} FROM inbox_event e WHERE e.inbox_id = $1");
    if status {
        sql.push_str(&format!(" AND e.status = ${next}"));
        next += 1;
    }
    if cursor {
        sql.push_str(" AND ");
        sql.push_str(&before_cursor("e", "received_at", next, next + 1));
        next += 2;
    }
    sql.push_str(&format!(" ORDER BY e.received_at DESC, e.id DESC LIMIT ${next}"));
    sql
}

/// One event of an inbox. `$1` event, `$2` inbox, `$3` private. The four content columns are NULL
/// unless `$3` is true, so a private text never leaves Postgres for an admin. The text of `data` is
/// cut to its first characters in SQL (a character is at least one byte, so the cut keeps every
/// allowed byte), and the byte length is read apart.
fn get_event_sql() -> String {
    format!(
        "SELECT {EVENT_COLUMNS}, \
            CASE WHEN $3::boolean THEN coalesce(e.envelope ->> 'subject', '') END AS subject, \
            CASE WHEN $3::boolean THEN coalesce(e.last_error, '') END AS last_error, \
            CASE WHEN $3::boolean THEN left(coalesce((e.envelope -> 'data')::text, ''), {DATA_JSON_MAX_BYTES}) END AS data_text, \
            CASE WHEN $3::boolean THEN octet_length(coalesce((e.envelope -> 'data')::text, ''))::bigint END AS data_bytes \
         FROM inbox_event e WHERE e.id = $1 AND e.inbox_id = $2"
    )
}

/// The columns of a run. `private` is a SQL condition: when it is true for the row, the two
/// private columns are selected.
fn run_columns(private: &str) -> String {
    format!(
        "r.id, r.inbox_id, i.org_id, r.status, r.report, r.error_class, (EXTRACT(EPOCH FROM r.started_at) * 1000000)::bigint AS started_us, \
         (EXTRACT(EPOCH FROM r.finished_at) * 1000000)::bigint AS finished_us, r.input_tokens, r.output_tokens, \
         CASE WHEN {private} THEN r.final_output END AS final_output, CASE WHEN {private} THEN r.error END AS error"
    )
}

/// The last runs that claimed an event. `$1` event, `$2` inbox, `$3` private, `$4` limit.
fn event_runs_sql() -> String {
    format!(
        "SELECT {} FROM run_event re JOIN run r ON r.id = re.run_id AND r.inbox_id = $2 JOIN inbox i ON i.id = r.inbox_id \
         WHERE re.event_id = $1 ORDER BY r.started_at DESC, r.id DESC LIMIT $4",
        run_columns("$3::boolean")
    )
}

/// A page of runs of one inbox. `$1` inbox, `$2` org, `$3` private, then the two numbers of the
/// cursor when `cursor`, then the limit. The equality on `r.inbox_id` lets Postgres read the index
/// `run_by_time` in order, so no sort step reads the runs of the inbox. It is public so that a test
/// can run `EXPLAIN` on the exact text.
#[must_use]
pub fn list_inbox_runs_sql(cursor: bool) -> String {
    let mut sql = format!(
        "SELECT {} FROM run r JOIN inbox i ON i.id = r.inbox_id WHERE r.inbox_id = $1 AND i.org_id = $2",
        run_columns("$3::boolean")
    );
    let limit = if cursor {
        sql.push_str(" AND ");
        sql.push_str(&before_cursor("r", "started_at", 4, 5));
        6
    } else {
        4
    };
    sql.push_str(&format!(" ORDER BY r.started_at DESC, r.id DESC LIMIT ${limit}"));
    sql
}

/// A page of the runs of an agent, with no private column. `$1` agent, `$2` org, `$3` principal or
/// NULL, then the two numbers of the cursor when `cursor`, then the limit. Each inbox reads its
/// own page in the order of `run_by_time` (LATERAL with a limit), and the outer query merges them.
/// It is public so that a test can run `EXPLAIN` on the exact text.
#[must_use]
pub fn agent_run_page_sql(cursor: bool) -> String {
    let (limit, cursor_sql) = if cursor {
        (6, format!(" AND {}", before_cursor("r", "started_at", 4, 5)))
    } else {
        (4, String::new())
    };
    format!(
        "SELECT x.id, x.inbox_id, (EXTRACT(EPOCH FROM x.started_at) * 1000000)::bigint AS started_us \
         FROM inbox i CROSS JOIN LATERAL ( \
             SELECT r.id, r.inbox_id, r.started_at FROM run r WHERE r.inbox_id = i.id{cursor_sql} \
             ORDER BY r.started_at DESC, r.id DESC LIMIT ${limit}) x \
         WHERE i.agent_id = $1 AND i.org_id = $2 AND ($3::uuid IS NULL OR i.principal_id = $3) \
         ORDER BY x.started_at DESC, x.id DESC LIMIT ${limit}"
    )
}

/// The facts of inboxes by id. `$1` org, `$2` ids.
const INBOXES_BY_IDS_SQL: &str = "SELECT i.id, i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id WHERE i.org_id = $1 AND i.id = ANY($2::uuid[])";

/// Runs by run id and inbox id. `$1` run ids, `$2` the inbox ids of the same positions, `$3` org,
/// `$4` the inbox ids whose private columns are selected.
fn runs_by_ids_sql() -> String {
    format!(
        "SELECT {} FROM unnest($1::uuid[], $2::uuid[]) AS k(run_id, inbox_id) \
         JOIN run r ON r.id = k.run_id AND r.inbox_id = k.inbox_id JOIN inbox i ON i.id = r.inbox_id AND i.org_id = $3",
        run_columns("r.inbox_id = ANY($4::uuid[])")
    )
}

fn pg(sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

fn to_facts(row: &QueryResult) -> Result<InboxFacts, RepositoryError> {
    let org: Uuid = get(row, "org_id")?;
    Ok(InboxFacts {
        inbox: InboxId::new(org, get(row, "id")?),
        agent: AgentId::new(org, get(row, "agent_id")?),
        agent_name: get(row, "agent_name")?,
        agent_archived: get(row, "archived")?,
        principal: PrincipalId::from_uuid(get(row, "principal_id")?),
    })
}

fn to_time(micros: i64) -> Result<jiff::Timestamp, RepositoryError> {
    from_micros(micros).map_err(|e| RepositoryError::Store(e.0))
}

fn to_event_summary(row: &QueryResult) -> Result<EventSummary, RepositoryError> {
    let status = match get::<String>(row, "status")?.as_str() {
        "pending" => InboxEventStatus::Pending,
        "done" => InboxEventStatus::Done,
        "dead" => InboxEventStatus::Dead,
        other => return Err(RepositoryError::Store(format!("an unknown event status: {other}"))),
    };
    let dead_reason = match get::<Option<String>>(row, "dead_reason")?.as_deref() {
        None => None,
        Some("max_attempts") => Some(EventDeadReason::MaxAttempts),
        Some("screened") => Some(EventDeadReason::Screened),
        Some(other) => return Err(RepositoryError::Store(format!("an unknown dead reason: {other}"))),
    };
    let attempts: i32 = get(row, "attempts")?;
    let replay_count: i32 = get(row, "replay_count")?;
    Ok(EventSummary {
        id: get(row, "id")?,
        event_type: get(row, "ce_type")?,
        source: get(row, "source")?,
        received_at: to_time(get(row, "received_us")?)?,
        status,
        attempts: unsigned(i64::from(attempts), "attempts").map(|n| n as u32)?,
        dead_reason,
        waiting_on_approval: get(row, "waiting")?,
        replay_count: unsigned(i64::from(replay_count), "replay_count").map(|n| n as u32)?,
        replayed_at: get::<Option<i64>>(row, "replayed_us")?.map(to_time).transpose()?,
        replayed_by: get(row, "replayed_by")?,
    })
}

fn to_run_row(row: &QueryResult) -> Result<RunRow, RepositoryError> {
    let tokens = |column: &str| get::<Option<i64>>(row, column)?.map(|n| unsigned(n, column)).transpose();
    Ok(RunRow {
        id: get(row, "id")?,
        inbox: InboxId::new(get(row, "org_id")?, get(row, "inbox_id")?),
        status: get(row, "status")?,
        report: get(row, "report")?,
        error_class: get(row, "error_class")?,
        started_at: to_time(get(row, "started_us")?)?,
        finished_at: get::<Option<i64>>(row, "finished_us")?.map(to_time).transpose()?,
        input_tokens: tokens("input_tokens")?,
        output_tokens: tokens("output_tokens")?,
        final_output: get(row, "final_output")?,
        error: get(row, "error")?,
    })
}

/// Cut `text` to at most `max` bytes, on a character border.
fn cut_on_border(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// The content of an event from the four private columns. A body that fits is written again as
/// compact JSON. A cut body stays as the database wrote it. The write-again reads each number as an
/// `f64`, as the worker does when it reads the event (`inbox_repository.rs`): the operator sees the
/// number that the agent sees. A decimal with more digits than an `f64` holds can differ from the stored text.
fn to_content(row: &QueryResult) -> Result<Option<EventContent>, RepositoryError> {
    let Some(subject) = get::<Option<String>>(row, "subject")? else {
        return Ok(None);
    };
    let mut data: String = get::<Option<String>>(row, "data_text")?.unwrap_or_default();
    let bytes = unsigned(get::<Option<i64>>(row, "data_bytes")?.unwrap_or(0), "data_bytes")?;
    let truncated = bytes > DATA_JSON_MAX_BYTES as u64;
    if truncated {
        cut_on_border(&mut data, DATA_JSON_MAX_BYTES);
    } else if let Ok(value) = serde_json::from_str::<serde_json::Value>(&data) {
        data = value.to_string();
    }
    Ok(Some(EventContent {
        subject,
        data_json: data,
        data_truncated: truncated,
        last_error: get::<Option<String>>(row, "last_error")?.unwrap_or_default(),
    }))
}

// ---- replay ------------------------------------------------------------------------------------
//
// Lock order of the paths that lock thread rows (each path takes its locks in this order):
//
// | path    | order                                                                         |
// |---------|-------------------------------------------------------------------------------|
// | claim   | lease, deferred threads of dead events, the events it moves, pending call rows |
// | commit  | lease, agent `FOR SHARE`, run, thread, pending call rows, timers, events       |
// | approve | one pending call row, then an event insert (`FOR KEY SHARE` on the thread)    |
// | archive | agent `UPDATE`, deferred threads, pending call rows, timers, parked events    |
// | replay  | agent `FOR SHARE`, thread `FOR NO KEY UPDATE`, event `FOR UPDATE`              |
//
// The replay takes the agent before the thread, as the commit and the archive do. The thread
// comes before the event, as in the claim. The replay locks no lease and no pending call row.

/// How often one replay starts again after the end of the thread chain moved.
pub const REPLAY_ATTEMPTS: usize = 3;

/// `$1` = event, `$2` = inbox, `$3` = `TIMER_SOURCE_SYSTEM`, `$4` = org. The event with no lock.
const REPLAY_READ_SQL: &str = "SELECT e.thread_id, e.source, e.envelope ->> 'threadid' AS envelope_thread, \
       CASE WHEN e.source = $3 THEN e.envelope -> 'data' ->> 'deferralId' END AS timer_deferral, i.agent_id \
     FROM inbox_event e JOIN inbox i ON i.id = e.inbox_id WHERE e.id = $1 AND e.inbox_id = $2 AND i.org_id = $4";

/// `$1` = org, `$2` = agent. `FOR SHARE`, not `FOR KEY SHARE`: the archive changes `archived_at`,
/// which is no key column, and only `FOR SHARE` waits for that update.
const REPLAY_LOCK_AGENT_SQL: &str = "SELECT archived_at IS NOT NULL AS archived FROM agent WHERE org_id = $1 AND id = $2 FOR SHARE";

/// `$1` = thread, `$2` = inbox. The thread is locked also when it is not deferred.
const REPLAY_LOCK_THREAD_SQL: &str = "SELECT id FROM thread WHERE id = $1 AND inbox_id = $2 FOR NO KEY UPDATE";

/// `$1` = event, `$2` = inbox. After a wait, READ COMMITTED returns the newest version of the row.
const REPLAY_LOCK_EVENT_SQL: &str = "SELECT status, thread_id FROM inbox_event WHERE id = $1 AND inbox_id = $2 FOR UPDATE";

/// `$1` = inbox, `$2` = thread. Open calls that can still get a decision.
const REPLAY_OPEN_CALLS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM pending_tool_call WHERE inbox_id = $1 AND thread_id = $2 \
     AND state = 'open' AND expires_at > statement_timestamp()) AS open";

/// `$1` = event, `$2` = inbox, `$3` = the PRN of the caller. Only a `dead` row changes. The event is as new, with no claim,
/// no park, no error and no death. The attempts start at 0. `thread_id` and `received_at` stay.
fn replay_update_sql() -> String {
    format!(
        "UPDATE inbox_event e SET status = 'pending', attempts = 0, not_before = statement_timestamp(), claimed_run_id = NULL, parked_on = NULL, \
           last_error = NULL, dead_reason = NULL, replay_count = replay_count + 1, replayed_at = statement_timestamp(), replayed_by = $3 \
         WHERE e.id = $1 AND e.inbox_id = $2 AND e.status = 'dead' RETURNING {EVENT_COLUMNS}"
    )
}

/// The end of one attempt.
#[allow(clippy::large_enum_variant, reason = "one short-lived value for each replay; it is not boxed")]
enum Replay {
    /// Commit this result when it is `Replayed`, and roll back for any other.
    Done(ReplayResult),
    /// The end of the thread chain changed while the replay waited. Roll back and start again.
    Moved,
}

async fn replay_once(db: &DatabaseConnection, cmd: &ReplayCommand) -> Result<Replay, RepositoryError> {
    let txn = db.begin().await.map_err(store_err)?;
    let step = replay_in(&txn, cmd).await;
    match step {
        Ok(Replay::Done(result @ ReplayResult::Replayed { .. })) => {
            txn.commit().await.map_err(store_err)?;
            Ok(Replay::Done(result))
        }
        other => {
            txn.rollback().await.map_err(store_err)?;
            other
        }
    }
}

async fn replay_in(txn: &DatabaseTransaction, cmd: &ReplayCommand) -> Result<Replay, RepositoryError> {
    let (org, inbox) = (cmd.inbox.org(), cmd.inbox.uuid());

    // Step 1: read the event with no lock.
    let read = pg(REPLAY_READ_SQL, [cmd.event.into(), inbox.into(), TIMER_SOURCE_SYSTEM.into(), org.into()]);
    let Some(row) = txn.query_one_raw(read).await.map_err(store_err)? else {
        return Ok(Replay::Done(ReplayResult::NotFound));
    };
    let thread: Option<Uuid> = get(&row, "thread_id")?;
    let source: String = get(&row, "source")?;
    let envelope_thread: Option<String> = get(&row, "envelope_thread")?;
    let timer_deferral: Option<String> = get(&row, "timer_deferral")?;
    let agent: Uuid = get(&row, "agent_id")?;

    // Step 2: the agent, so that an archive and a replay take the agent before the thread.
    let locked = txn.query_one_raw(pg(REPLAY_LOCK_AGENT_SQL, [org.into(), agent.into()])).await.map_err(store_err)?;
    if locked.map(|r| get::<bool>(&r, "archived")).transpose()?.unwrap_or(true) {
        return Ok(Replay::Done(ReplayResult::Archived));
    }

    // Step 3: the end of the thread chain, locked also when it is not deferred. A second look
    // after the lock tells if the chain moved while the lock waited.
    let starts = [(cmd.event, thread)];
    let end = thread_facts::resolve(txn, &cmd.inbox, &starts)
        .await
        .map_err(store_err)?
        .get(&thread.unwrap_or_default())
        .copied()
        .flatten();
    if let Some(end) = end {
        txn.execute_raw(pg(REPLAY_LOCK_THREAD_SQL, [end.into(), inbox.into()])).await.map_err(store_err)?;
        let again = thread_facts::resolve(txn, &cmd.inbox, &starts)
            .await
            .map_err(store_err)?
            .get(&thread.unwrap_or_default())
            .copied()
            .flatten();
        if again != Some(end) {
            return Ok(Replay::Moved);
        }
    }

    // Step 4: lock the event. A second replay waits here, and then sees `pending`.
    let locked = txn.query_one_raw(pg(REPLAY_LOCK_EVENT_SQL, [cmd.event.into(), inbox.into()])).await.map_err(store_err)?;
    let Some(locked) = locked else {
        return Ok(Replay::Done(ReplayResult::NotFound));
    };
    if get::<String>(&locked, "status")? != "dead" {
        return Ok(Replay::Done(ReplayResult::NotDead));
    }
    if get::<Option<Uuid>>(&locked, "thread_id")? != thread {
        return Ok(Replay::Moved);
    }

    // Step 5: the class of the event, with the facts of the claim.
    let facts_of = match end {
        Some(end) => thread_facts::deferred_facts(txn, inbox, vec![end]).await.map_err(store_err)?.get(&end).copied(),
        None => None,
    };
    let parts = EventParts {
        id: cmd.event,
        source: &source,
        envelope_thread: envelope_thread.as_deref(),
        timer_deferral: timer_deferral.as_deref(),
    };
    let facts = thread_facts::event_facts(&parts, end, facts_of);
    if let (EventClass::Superseding, Some(end), false) = (classify_event(&facts), end, cmd.may_end_approval) {
        let open = txn.query_one_raw(pg(REPLAY_OPEN_CALLS_SQL, [inbox.into(), end.into()])).await.map_err(store_err)?;
        if open.map(|r| get::<bool>(&r, "open")).transpose()?.unwrap_or(false) {
            return Ok(Replay::Done(ReplayResult::EndsApproval));
        }
    }

    // Step 6: the update. Step 7: the claim does the parking, and the flag only tells it.
    let updated = txn
        .query_one_raw(pg(&replay_update_sql(), [cmd.event.into(), inbox.into(), cmd.by.clone().into()]))
        .await
        .map_err(store_err)?;
    // The lock makes this impossible. The `status` condition is the second guard.
    let Some(updated) = updated else {
        return Ok(Replay::Done(ReplayResult::NotDead));
    };
    Ok(Replay::Done(ReplayResult::Replayed {
        event: EventRow {
            summary: to_event_summary(&updated)?,
            content: None,
        },
        waiting_on_approval: parks_at_claim(&facts),
    }))
}

/// The label of the metric for an answer. Each call that reaches the store counts one result.
fn replay_label(result: &Result<ReplayResult, RepositoryError>) -> EventReplayResult {
    match result {
        Ok(ReplayResult::Replayed { .. }) => EventReplayResult::Replayed,
        Ok(ReplayResult::NotDead) => EventReplayResult::NotDead,
        Ok(ReplayResult::Archived) => EventReplayResult::Archived,
        Ok(ReplayResult::EndsApproval) => EventReplayResult::EndsApproval,
        Ok(ReplayResult::NotFound) => EventReplayResult::NotFound,
        Err(_) => EventReplayResult::Error,
    }
}

async fn replay_with_retry(db: &DatabaseConnection, cmd: &ReplayCommand) -> Result<ReplayResult, RepositoryError> {
    for _ in 0..REPLAY_ATTEMPTS {
        match replay_once(db, cmd).await? {
            Replay::Done(result) => return Ok(result),
            Replay::Moved => {}
        }
    }
    Err(RepositoryError::Store(format!("the thread of the event kept changing during {REPLAY_ATTEMPTS} attempts")))
}

/// The Postgres [`OperatorStore`].
#[derive(Debug, Clone)]
pub struct PgOperatorStore {
    db: DatabaseConnection,
}

impl PgOperatorStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl OperatorStore for PgOperatorStore {
    async fn inbox_facts(&self, inbox: &InboxId) -> Result<Option<InboxFacts>, RepositoryError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, INBOX_FACTS_SQL, [inbox.uuid().into(), inbox.org().into()]);
        let Some(row) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Ok(None);
        };
        let org: Uuid = row.try_get("", "org_id").map_err(store_err)?;
        let agent: Uuid = row.try_get("", "agent_id").map_err(store_err)?;
        let principal: Uuid = row.try_get("", "principal_id").map_err(store_err)?;
        Ok(Some(InboxFacts {
            inbox: InboxId::new(org, inbox.uuid()),
            agent: AgentId::new(org, agent),
            agent_name: row.try_get("", "agent_name").map_err(store_err)?,
            agent_archived: row.try_get("", "archived").map_err(store_err)?,
            principal: PrincipalId::from_uuid(principal),
        }))
    }

    async fn list_inboxes(&self, query: &InboxQuery) -> Result<Vec<InboxRow>, RepositoryError> {
        let values = [
            query.org.into(),
            query.principal.into(),
            query.agent.into(),
            query.after.into(),
            query.needs_attention.into(),
            i64::from(query.limit).into(),
        ];
        let rows = self.db.query_all_raw(pg(&inbox_list_sql(), values)).await.map_err(store_err)?;
        rows.iter()
            .map(|row| {
                let agent: Uuid = get(row, "agent_id")?;
                Ok(InboxRow {
                    facts: InboxFacts {
                        inbox: InboxId::new(query.org, get(row, "id")?),
                        agent: AgentId::new(query.org, agent),
                        agent_name: get(row, "agent_name")?,
                        agent_archived: get(row, "archived")?,
                        principal: PrincipalId::from_uuid(get(row, "principal_id")?),
                    },
                    dead_events: unsigned(get(row, "dead")?, "dead")?,
                    open_approvals: unsigned(get(row, "open_approvals")?, "open_approvals")?,
                })
            })
            .collect()
    }

    async fn inbox_counts(&self, inbox: &InboxId) -> Result<(u64, u64), RepositoryError> {
        let stmt = pg(&inbox_counts_sql(), [inbox.uuid().into(), inbox.org().into()]);
        let Some(row) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Err(RepositoryError::NotFound);
        };
        Ok((unsigned(get(&row, "dead")?, "dead")?, unsigned(get(&row, "open_approvals")?, "open_approvals")?))
    }

    async fn agent_inboxes(&self, agent: &AgentId, principal: Option<Uuid>) -> Result<Vec<InboxFacts>, RepositoryError> {
        let stmt = pg(AGENT_INBOXES_SQL, [agent.uuid().into(), agent.org().into(), principal.into()]);
        let rows = self.db.query_all_raw(stmt).await.map_err(store_err)?;
        rows.iter().map(to_facts).collect()
    }

    async fn list_events(&self, query: &EventQuery) -> Result<Vec<EventSummary>, RepositoryError> {
        let mut values: Vec<Value> = vec![query.inbox.uuid().into()];
        if let Some(status) = query.status {
            values.push(status.as_str().into());
        }
        if let Some(after) = query.after {
            values.push(after.micros.into());
            values.push(after.id.into());
        }
        values.push(i64::from(query.limit).into());
        let sql = list_events_sql(query.status.is_some(), query.after.is_some());
        let rows = self.db.query_all_raw(pg(&sql, values)).await.map_err(store_err)?;
        rows.iter().map(to_event_summary).collect()
    }

    async fn get_event(&self, inbox: &InboxId, event: Uuid, private: bool) -> Result<Option<EventRow>, RepositoryError> {
        let stmt = pg(&get_event_sql(), [event.into(), inbox.uuid().into(), private.into()]);
        let Some(row) = self.db.query_one_raw(stmt).await.map_err(store_err)? else {
            return Ok(None);
        };
        Ok(Some(EventRow {
            summary: to_event_summary(&row)?,
            content: if private { to_content(&row)? } else { None },
        }))
    }

    async fn event_runs(&self, inbox: &InboxId, event: Uuid, private: bool, limit: u32) -> Result<Vec<RunRow>, RepositoryError> {
        let stmt = pg(&event_runs_sql(), [event.into(), inbox.uuid().into(), private.into(), i64::from(limit).into()]);
        let rows = self.db.query_all_raw(stmt).await.map_err(store_err)?;
        rows.iter().map(to_run_row).collect()
    }

    async fn list_inbox_runs(&self, inbox: &InboxId, private: bool, after: Option<Cursor>, limit: u32) -> Result<Vec<RunRow>, RepositoryError> {
        let mut values: Vec<Value> = vec![inbox.uuid().into(), inbox.org().into(), private.into()];
        if let Some(after) = after {
            values.push(after.micros.into());
            values.push(after.id.into());
        }
        values.push(i64::from(limit).into());
        let rows = self.db.query_all_raw(pg(&list_inbox_runs_sql(after.is_some()), values)).await.map_err(store_err)?;
        rows.iter().map(to_run_row).collect()
    }

    async fn agent_run_page(&self, agent: &AgentId, principal: Option<Uuid>, after: Option<Cursor>, limit: u32) -> Result<Vec<RunRef>, RepositoryError> {
        let mut values: Vec<Value> = vec![agent.uuid().into(), agent.org().into(), principal.into()];
        if let Some(after) = after {
            values.push(after.micros.into());
            values.push(after.id.into());
        }
        values.push(i64::from(limit).into());
        let rows = self.db.query_all_raw(pg(&agent_run_page_sql(after.is_some()), values)).await.map_err(store_err)?;
        rows.iter()
            .map(|row| {
                Ok(RunRef {
                    id: get(row, "id")?,
                    inbox: InboxId::new(agent.org(), get(row, "inbox_id")?),
                    started_at: to_time(get(row, "started_us")?)?,
                })
            })
            .collect()
    }

    async fn inboxes_by_ids(&self, org: Uuid, ids: &[Uuid]) -> Result<Vec<InboxFacts>, RepositoryError> {
        let rows = self.db.query_all_raw(pg(INBOXES_BY_IDS_SQL, [org.into(), ids.to_vec().into()])).await.map_err(store_err)?;
        rows.iter().map(to_facts).collect()
    }

    async fn runs_by_ids(&self, org: Uuid, refs: &[RunRef], private: &[Uuid]) -> Result<Vec<RunRow>, RepositoryError> {
        let runs: Vec<Uuid> = refs.iter().map(|r| r.id).collect();
        let inboxes: Vec<Uuid> = refs.iter().map(|r| r.inbox.uuid()).collect();
        let stmt = pg(&runs_by_ids_sql(), [runs.into(), inboxes.into(), org.into(), private.to_vec().into()]);
        let rows = self.db.query_all_raw(stmt).await.map_err(store_err)?;
        rows.iter().map(to_run_row).collect()
    }

    async fn run_active(&self, inbox: &InboxId) -> Result<bool, RepositoryError> {
        let Some(row) = self.db.query_one_raw(pg(RUN_ACTIVE_SQL, [inbox.uuid().into(), inbox.org().into()])).await.map_err(store_err)? else {
            return Err(RepositoryError::NotFound);
        };
        get(&row, "active")
    }

    async fn replay(&self, cmd: &ReplayCommand) -> Result<ReplayResult, RepositoryError> {
        let result = replay_with_retry(&self.db, cmd).await;
        replay_label(&result).count();
        result
    }
}
