// SPDX-License-Identifier: Apache-2.0

//! The Postgres store of the agent timers of the operator API (the agent timers issue, spec §5.2
//! and §5.3). Every statement on `timer` binds the inbox and `origin = 'agent'`.
//!
//! The list reads plain columns only and never parses a cron or a zone, so a row that the
//! scheduler failed for an unknown zone or an invalid cron still shows. A change is one
//! transaction that locks the agent of the inbox with `FOR SHARE`, then the timer row with
//! `FOR UPDATE`. The archive locks in the same order, so one of the two runs first as a whole.

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{InboxId, TimerId};
use paigasus_agent_host_core::ports::{RepositoryError, TzResolver};
use paigasus_agent_host_core::timer::{ResumeError, TimerKind, TimerStatus, plan_resume};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, QueryResult, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::operator_store::beyond_cursor;
use super::scheduler::{db_clock_in, failure_text, walk_category};
use super::time::{from_micros, to_micros};
use super::timer_rows::{TIMER_COLUMNS, civil_param, row_to_view};
use crate::application::operator::{ChangeOutcome, Cursor, OperatorTimerKind, OperatorTimerRow, OperatorTimerStore, TimerChange, TimerFilter};

/// The columns of the operator view of `timer t`. Times are epoch microseconds. Cron and zone are
/// plain text.
const OPERATOR_COLUMNS: &str = "t.id, t.kind, t.status, t.cron, t.tz, t.note, t.failure, t.fire_count, t.fire_attempts::bigint AS fire_attempts, \
     (EXTRACT(EPOCH FROM t.created_at) * 1000000)::bigint AS created_us, \
     (EXTRACT(EPOCH FROM t.scheduled_at) * 1000000)::bigint AS scheduled_us, \
     (EXTRACT(EPOCH FROM t.next_fire_at) * 1000000)::bigint AS next_fire_us, \
     (EXTRACT(EPOCH FROM t.last_fired_at) * 1000000)::bigint AS last_fired_us";

/// The agent of an inbox, locked with `FOR SHARE`. `$1` inbox, `$2` org.
const LOCK_AGENT_SQL: &str = "SELECT a.archived_at IS NOT NULL AS archived FROM inbox i JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
     WHERE i.id = $1 AND i.org_id = $2 FOR SHARE OF a";

/// The row of an agent timer after a change. `$1` timer, `$2` inbox.
fn reread_sql() -> String {
    format!("SELECT {OPERATOR_COLUMNS} FROM timer t WHERE t.id = $1 AND t.inbox_id = $2 AND t.origin = 'agent'")
}

/// The agent timer row, locked with `FOR UPDATE`, with every column for the decode of a resume.
/// `$1` timer, `$2` inbox.
fn lock_timer_sql() -> String {
    format!("SELECT {TIMER_COLUMNS} FROM timer t WHERE t.id = $1 AND t.inbox_id = $2 AND t.origin = 'agent' FOR UPDATE")
}

/// Pause or cancel. `$1` timer, `$2` the new status.
const SET_STATUS_SQL: &str = "UPDATE timer SET status = $2, updated_at = now() WHERE id = $1 AND origin = 'agent'";

/// A resume that ends as `failed`. `$1` timer, `$2` the failure text.
const FAIL_SQL: &str = "UPDATE timer SET status = 'failed', failure = $2, updated_at = now() WHERE id = $1 AND origin = 'agent'";

/// A timestamp from the epoch microseconds of parameter `n`, exact: whole seconds plus the rest.
fn micros_param(n: usize) -> String {
    format!("('epoch'::timestamptz + (${n}::bigint / 1000000) * interval '1 second' + (${n}::bigint % 1000000) * interval '1 microsecond')")
}

/// A resume that ends as `active`. `$1` timer, `$2` and `$3` the epoch microseconds of
/// `scheduled_at` and `next_fire_at`, `$4` and `$5` the slot of a schedule. A follow-up binds NULL
/// for the slot, so it keeps the stored NULL.
///
/// The COALESCE depends on `plan_resume`: it gives `Some(next_slot)` for each schedule and `None`
/// for each follow-up. If it gave `None` for a schedule, the stored slot would stay old while
/// `next_fire_at` moves. `resume` checks this rule with a `debug_assert!`.
fn resume_sql() -> String {
    format!(
        "UPDATE timer SET status = 'active', fire_attempts = 0, scheduled_at = {}, next_fire_at = {}, \
         next_slot = COALESCE($4::timestamp, next_slot), next_slot_second = COALESCE($5, next_slot_second), updated_at = now() \
         WHERE id = $1 AND origin = 'agent'",
        micros_param(2),
        micros_param(3)
    )
}

/// One page of the list. `$1` inbox, `$2` org, then the two numbers of the cursor when `cursor`,
/// then the limit. The status filter is fixed text, so the partial index
/// `timer_inbox_agent_listed` serves both filters.
fn list_sql(filter: TimerFilter, cursor: bool) -> String {
    let status = match filter {
        TimerFilter::Live => "t.status IN ('active', 'paused')",
        TimerFilter::Failed => "t.status = 'failed'",
    };
    let mut sql = format!(
        "SELECT {OPERATOR_COLUMNS} FROM timer t JOIN inbox i ON i.id = t.inbox_id \
         WHERE t.inbox_id = $1 AND i.org_id = $2 AND t.origin = 'agent' AND {status}"
    );
    let limit = if cursor {
        sql.push_str(" AND ");
        sql.push_str(&beyond_cursor("t", "created_at", "<", 3, 4));
        5
    } else {
        3
    };
    sql.push_str(&format!(" ORDER BY t.created_at DESC, t.id DESC LIMIT ${limit}"));
    sql
}

fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

fn store_err(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

/// Read a column, or an error that names only the column.
fn get<T: sea_orm::TryGetable>(row: &QueryResult, column: &str) -> Result<T, RepositoryError> {
    row.try_get("", column).map_err(|e| RepositoryError::Store(format!("the column {column} cannot be read: {e}")))
}

fn time(row: &QueryResult, column: &str) -> Result<jiff::Timestamp, RepositoryError> {
    from_micros(get(row, column)?).map_err(|e| RepositoryError::Store(format!("the column {column} is not a valid time: {}", e.0)))
}

/// A status word. A word that the host does not know is a store error.
fn status(raw: &str) -> Result<TimerStatus, RepositoryError> {
    TimerStatus::parse(raw).ok_or_else(|| RepositoryError::Store(format!("unknown timer status {raw:?}")))
}

/// Map a row with `OPERATOR_COLUMNS`. No parse of the cron or the zone.
fn operator_row(row: &QueryResult) -> Result<OperatorTimerRow, RepositoryError> {
    let kind: String = get(row, "kind")?;
    let kind = match kind.as_str() {
        "follow_up" => OperatorTimerKind::FollowUp,
        "schedule" => OperatorTimerKind::Schedule,
        other => return Err(RepositoryError::Store(format!("unknown timer kind {other:?}"))),
    };
    let fire_count: i64 = get(row, "fire_count")?;
    let fire_attempts: i64 = get(row, "fire_attempts")?;
    let last_fired: Option<i64> = get(row, "last_fired_us")?;
    Ok(OperatorTimerRow {
        id: TimerId::from_uuid(get(row, "id")?),
        kind,
        status: status(&get::<String>(row, "status")?)?,
        created_at: time(row, "created_us")?,
        scheduled_at: time(row, "scheduled_us")?,
        next_fire_at: time(row, "next_fire_us")?,
        last_fired_at: last_fired
            .map(from_micros)
            .transpose()
            .map_err(|e| RepositoryError::Store(format!("the column last_fired_us is not a valid time: {}", e.0)))?,
        fire_count: u64::try_from(fire_count).map_err(|_| RepositoryError::Store("the column fire_count is negative".to_string()))?,
        fire_attempts: u32::try_from(fire_attempts).map_err(|_| RepositoryError::Store("the column fire_attempts is out of range".to_string()))?,
        cron: get(row, "cron")?,
        tz: get(row, "tz")?,
        note: Some(get(row, "note")?),
        failure: get(row, "failure")?,
    })
}

/// The Postgres implementation of [`OperatorTimerStore`].
pub struct PgOperatorTimerStore {
    db: DatabaseConnection,
    tz: Arc<dyn TzResolver>,
    walk_bound: u32,
}

impl PgOperatorTimerStore {
    /// `walk_bound` is the most steps of the walk to the next slot on a resume, as for the
    /// scheduler.
    #[must_use]
    pub fn new(db: DatabaseConnection, tz: Arc<dyn TzResolver>, walk_bound: u32) -> Self {
        Self { db, tz, walk_bound }
    }

    async fn change_in(&self, txn: &DatabaseTransaction, inbox: &InboxId, timer: TimerId, change: TimerChange) -> Result<ChangeOutcome, RepositoryError> {
        let (org, inbox_id, id) = (inbox.org(), inbox.uuid(), timer.uuid());

        // Step 1: the agent, as the archive locks it first.
        let Some(agent) = txn.query_one_raw(stmt(LOCK_AGENT_SQL, vec![inbox_id.into(), org.into()])).await.map_err(store_err)? else {
            return Ok(ChangeOutcome::NotFound);
        };
        if get::<bool>(&agent, "archived")? {
            return Ok(ChangeOutcome::Archived);
        }

        // Step 2: the timer row of this inbox, of origin `agent`.
        let Some(row) = txn.query_one_raw(stmt(&lock_timer_sql(), vec![id.into(), inbox_id.into()])).await.map_err(store_err)? else {
            return Ok(ChangeOutcome::NotFound);
        };
        let current = status(&get::<String>(&row, "status")?)?;

        // Step 3: the status check.
        let allowed = match change {
            TimerChange::Pause => current == TimerStatus::Active,
            TimerChange::Resume => current == TimerStatus::Paused,
            TimerChange::Cancel => current.is_live(),
        };
        if !allowed {
            return Ok(ChangeOutcome::NotActive);
        }

        // Step 4: the write.
        match change {
            TimerChange::Pause => self.set_status(txn, id, TimerStatus::Paused).await?,
            TimerChange::Cancel => self.set_status(txn, id, TimerStatus::Cancelled).await?,
            TimerChange::Resume => self.resume(txn, id, org, &row).await?,
        }

        // Step 5: the row after the change.
        let row = txn
            .query_one_raw(stmt(&reread_sql(), vec![id.into(), inbox_id.into()]))
            .await
            .map_err(store_err)?
            .ok_or_else(|| RepositoryError::Store("the changed timer row is gone".to_string()))?;
        Ok(ChangeOutcome::Changed(operator_row(&row)?))
    }

    async fn set_status(&self, txn: &DatabaseTransaction, id: Uuid, to: TimerStatus) -> Result<(), RepositoryError> {
        txn.execute_raw(stmt(SET_STATUS_SQL, vec![id.into(), to.as_str().into()])).await.map_err(store_err)?;
        Ok(())
    }

    /// The resume of a locked `paused` row. `now` is `clock_timestamp()`, read after the agent
    /// lock and the timer lock, not the start of the transaction: a slot that passes while the
    /// resume waits for a lock is then missed and does not fire. Each time that the resume writes
    /// comes from this one `now` (`updated_at` is the transaction time, as for every change). A
    /// schedule that cannot be computed becomes `failed` with the category of the scheduler.
    async fn resume(&self, txn: &DatabaseTransaction, id: Uuid, org: Uuid, row: &QueryResult) -> Result<(), RepositoryError> {
        let now = db_clock_in(txn).await.map_err(store_err)?;
        let planned = match row_to_view(row, org, self.tz.as_ref()) {
            Err(e) => Err(e.category),
            Ok(view) => plan_resume(&view.timer, now, self.walk_bound).map_err(|ResumeError::Walk(e)| walk_category(&e)).inspect(|plan| {
                // `resume_sql` keeps the stored slot when the plan has none (its COALESCE).
                debug_assert_eq!(
                    plan.next_slot.is_some(),
                    matches!(view.timer.kind(), TimerKind::Schedule { .. }),
                    "plan_resume gives a slot for a schedule only"
                );
            }),
        };
        match planned {
            Err(category) => {
                // Only the category and the id: never the cron, the zone or the note.
                tracing::warn!(timer_id = %id, category, "the resume set the timer to failed: its schedule cannot be computed");
                txn.execute_raw(stmt(FAIL_SQL, vec![id.into(), failure_text(category).into()])).await.map_err(store_err)?;
            }
            Ok(plan) => {
                let slot = plan.next_slot.map(|s| civil_param(s.civil));
                let second = plan.next_slot.map(|s| s.second);
                txn.execute_raw(stmt(
                    &resume_sql(),
                    vec![id.into(), to_micros(plan.scheduled_at).into(), to_micros(plan.next_fire_at).into(), slot.into(), second.into()],
                ))
                .await
                .map_err(store_err)?;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl OperatorTimerStore for PgOperatorTimerStore {
    async fn list_timers(&self, inbox: &InboxId, filter: TimerFilter, after: Option<Cursor>, limit: u32) -> Result<Vec<OperatorTimerRow>, RepositoryError> {
        let mut values: Vec<Value> = vec![inbox.uuid().into(), inbox.org().into()];
        if let Some(c) = after {
            values.push(c.micros.into());
            values.push(c.id.into());
        }
        values.push(i64::from(limit).into());
        let rows = self.db.query_all_raw(stmt(&list_sql(filter, after.is_some()), values)).await.map_err(store_err)?;
        rows.iter().map(operator_row).collect()
    }

    async fn change_timer(&self, inbox: &InboxId, timer: TimerId, change: TimerChange) -> Result<ChangeOutcome, RepositoryError> {
        let txn = self.db.begin().await.map_err(store_err)?;
        // Every path ends with an explicit commit or rollback: a drop of an open transaction can
        // panic.
        match self.change_in(&txn, inbox, timer, change).await {
            Ok(outcome @ ChangeOutcome::Changed(_)) => {
                txn.commit().await.map_err(store_err)?;
                Ok(outcome)
            }
            other => {
                // Keep the first answer. A failed rollback is logged with its error only, never
                // with a row text, and it does not replace the first error.
                if let Err(e) = txn.rollback().await {
                    tracing::error!(error = %e, "the rollback of an operator timer change failed");
                }
                other
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_binds_the_origin_and_orders_newest_first() {
        for filter in [TimerFilter::Live, TimerFilter::Failed] {
            for cursor in [false, true] {
                let sql = list_sql(filter, cursor);
                assert!(sql.contains("t.origin = 'agent'"), "{sql}");
                assert!(sql.contains("i.org_id = $2"), "{sql}");
                assert!(
                    sql.ends_with(if cursor {
                        "ORDER BY t.created_at DESC, t.id DESC LIMIT $5"
                    } else {
                        "ORDER BY t.created_at DESC, t.id DESC LIMIT $3"
                    }),
                    "{sql}"
                );
            }
        }
        assert!(list_sql(TimerFilter::Live, false).contains("t.status IN ('active', 'paused')"));
        assert!(list_sql(TimerFilter::Failed, false).contains("t.status = 'failed'"));
    }

    #[test]
    fn every_timer_statement_binds_the_origin() {
        for sql in [reread_sql(), lock_timer_sql(), SET_STATUS_SQL.to_string(), FAIL_SQL.to_string(), resume_sql()] {
            assert!(sql.contains("origin = 'agent'"), "{sql}");
        }
    }
}
