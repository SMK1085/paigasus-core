// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the operator API (SMA-799).

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::RepositoryError;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, QueryResult, Statement, Value};
use uuid::Uuid;

use super::time::from_micros;
use crate::application::operator::lists::DATA_JSON_MAX_BYTES;
use crate::application::operator::{EventContent, EventDeadReason, EventQuery, EventRow, EventSummary, InboxEventStatus, InboxFacts, InboxQuery, InboxRow, OperatorStore, RunQuery, RunRow};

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
/// `$4` the last inbox id of the page before or NULL, `$5` needs attention, `$6` limit.
fn inbox_list_sql() -> String {
    format!(
        "SELECT i.id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived, c.dead, c.open_approvals \
         FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
         CROSS JOIN LATERAL (SELECT \
            (SELECT count(*) FROM inbox_event e WHERE e.inbox_id = i.id AND e.status = 'dead') AS dead, \
            (SELECT count(*) FROM pending_tool_call p WHERE p.inbox_id = i.id AND {OPEN_APPROVAL}) AS open_approvals) c \
         WHERE i.org_id = $1 AND ($2::uuid IS NULL OR i.principal_id = $2) AND ($3::uuid IS NULL OR i.agent_id = $3) \
           AND ($4::uuid IS NULL OR i.id > $4) AND (NOT $5::boolean OR c.dead > 0 OR c.open_approvals > 0) \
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

/// The inboxes of an agent. `$1` agent, `$2` org, `$3` principal or NULL.
const AGENT_INBOXES_SQL: &str = "SELECT i.id, i.org_id, i.agent_id, i.principal_id, a.name AS agent_name, (a.archived_at IS NOT NULL) AS archived \
     FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
     WHERE i.agent_id = $1 AND i.org_id = $2 AND ($3::uuid IS NULL OR i.principal_id = $3) ORDER BY i.id";

/// The columns of an event summary. `e` is `inbox_event`. Times are epoch microseconds.
const EVENT_COLUMNS: &str = "e.id, e.ce_type, e.source, (EXTRACT(EPOCH FROM e.received_at) * 1000000)::bigint AS received_us, e.status, e.attempts, e.dead_reason, \
     (e.status = 'pending' AND e.parked_on IS NOT NULL) AS waiting, e.replay_count, \
     (EXTRACT(EPOCH FROM e.replayed_at) * 1000000)::bigint AS replayed_us, e.replayed_by";

/// The page condition `(time, id) < (cursor)` on the columns of `alias`. `micros` and `id` are the
/// numbers of the two parameters. The time is rebuilt from whole seconds and the rest in
/// microseconds, both exact in a float, so no rounding skips or repeats a row.
fn before_cursor(alias: &str, time_column: &str, micros: usize, id: usize) -> String {
    format!(
        "({alias}.{time_column}, {alias}.id) < ('epoch'::timestamptz + (${micros}::bigint / 1000000) * interval '1 second' \
         + (${micros}::bigint % 1000000) * interval '1 microsecond', ${id}::uuid)"
    )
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

/// A page of runs. `$1` visible inbox ids, `$2` the ids whose private columns are selected, then
/// the two numbers of the cursor when `cursor`, then the limit.
fn list_runs_sql(cursor: bool) -> String {
    let mut sql = format!(
        "SELECT {} FROM run r JOIN inbox i ON i.id = r.inbox_id WHERE r.inbox_id = ANY($1::uuid[])",
        run_columns("r.inbox_id = ANY($2::uuid[])")
    );
    let limit = if cursor {
        sql.push_str(" AND ");
        sql.push_str(&before_cursor("r", "started_at", 3, 4));
        5
    } else {
        3
    };
    sql.push_str(&format!(" ORDER BY r.started_at DESC, r.id DESC LIMIT ${limit}"));
    sql
}

fn pg(sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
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
/// compact JSON. A cut body stays as the database wrote it.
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
        rows.iter()
            .map(|row| {
                let org: Uuid = get(row, "org_id")?;
                Ok(InboxFacts {
                    inbox: InboxId::new(org, get(row, "id")?),
                    agent: AgentId::new(org, get(row, "agent_id")?),
                    agent_name: get(row, "agent_name")?,
                    agent_archived: get(row, "archived")?,
                    principal: PrincipalId::from_uuid(get(row, "principal_id")?),
                })
            })
            .collect()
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

    async fn list_runs(&self, query: &RunQuery) -> Result<Vec<RunRow>, RepositoryError> {
        let mut values: Vec<Value> = vec![query.visible.clone().into(), query.private.clone().into()];
        if let Some(after) = query.after {
            values.push(after.micros.into());
            values.push(after.id.into());
        }
        values.push(i64::from(query.limit).into());
        let sql = list_runs_sql(query.after.is_some());
        let rows = self.db.query_all_raw(pg(&sql, values)).await.map_err(store_err)?;
        rows.iter().map(to_run_row).collect()
    }
}
