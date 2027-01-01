// SPDX-License-Identifier: Apache-2.0

//! The writer of the usage records (SMA-1148).
//!
//! One transaction holds the batch. One statement inserts the records and adds only the inserted
//! rows to the hourly sums, so a batch that goes out again after an unclear commit counts one time.
//! A second statement keeps the newest name of each team, project, service account and key.
//!
//! The writer owns one raw connection and no pool, as `db_ping.rs` of IAM does. A call takes the
//! connection out of the slot and puts it back only after a good commit, or after a clean rollback
//! of a batch that the database refused. Each other end drops it, a timeout included.
//!
//! A log line holds the SQLSTATE and the class of an error only. A Postgres message and its `DETAIL`
//! can hold data of a record.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use sea_orm::sqlx::postgres::{PgConnectOptions, PgConnection};
use sea_orm::sqlx::{ConnectOptions as _, Connection as _};
use serde::Serialize;
use tokio::sync::Mutex;
use tokio::time::Instant;
use uuid::Uuid;

use super::health::StoreHealth;
use super::sql_error::{UNDEFINED_TABLE, classify, lost_connection, sqlstate};
use crate::application::warn_limit::WarnLimiter;
use crate::domain::usage::{UsageBackend, UsageBackendError, UsageLoss, UsageRecord};

/// The longest time of one write, with the connect.
pub const WRITE_LIMIT: Duration = Duration::from_secs(30);

/// A kept connection that was idle for longer is not used again. NAT gateways and load balancers forget
/// an idle TCP connection, many of them with no reset: Azure after 240 s and AWS after 350 s by default.
/// Proxies often use 60 s. A new connection costs some milliseconds.
pub const IDLE_LIMIT: Duration = Duration::from_secs(60);

/// The longest wait for the answer to `BEGIN` on a kept connection. A live server answers in
/// milliseconds. This bounds a connection that the network dropped in less than [`IDLE_LIMIT`].
const BEGIN_LIMIT: Duration = Duration::from_secs(5);

/// The time that the close of an old connection gets.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

/// At most one warn of a failed write in each window.
const WARN_WINDOW: Duration = Duration::from_secs(60);

/// The server limits are shorter than [`WRITE_LIMIT`], so the server ends a statement first.
///
/// `idle_in_transaction_session_timeout`: between two statements of one write, the writer only sends
/// the next one. A session whose network path dropped inside a write keeps its row locks, and the
/// next try of the same batch waits for them. The server ends such a session after 10 s.
const SESSION: &str = concat!(
    "SET TIME ZONE 'UTC'; SET statement_timeout = '25s'; SET lock_timeout = '10s'; SET idle_in_transaction_session_timeout = '10s'; ",
    tcp_checks!()
);

/// The batch as one JSON array. The rollup reads the inserted rows only (`ins`), and its rows are
/// sorted, so that two replicas lock them in the same order.
const INSERT_RECORDS: &str = r"
WITH input AS (
  SELECT * FROM jsonb_to_recordset($1::jsonb) AS r(
    id uuid, occurred_at timestamptz, kind text, parent_id uuid, org_id uuid, team_id uuid, project_id uuid,
    principal_prn text, api_key_id uuid, endpoint text, stream boolean, model_name text, model_id uuid,
    model_credential_id uuid, credential_generation bigint, provider text, vendor_model text, outcome text,
    http_status smallint, error_code text, usage_source text, usage_asked boolean, input_tokens bigint,
    output_tokens bigint, cache_read_tokens bigint, cache_write_tokens bigint, price_input numeric,
    price_output numeric, price_cache_read numeric, price_cache_write numeric, cost_usd numeric,
    cost_status text, duration_ms bigint, first_byte_ms bigint, request_id uuid, correlation_id uuid)
), ins AS (
  INSERT INTO usage_record (
    id, occurred_at, kind, parent_id, org_id, team_id, project_id, principal_prn, api_key_id, endpoint, stream,
    model_name, model_id, model_credential_id, credential_generation, provider, vendor_model, outcome, http_status,
    error_code, usage_source, usage_asked, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
    price_input, price_output, price_cache_read, price_cache_write, cost_usd, cost_status, duration_ms,
    first_byte_ms, request_id, correlation_id)
  SELECT
    id, occurred_at, kind, parent_id, org_id, team_id, project_id, principal_prn, api_key_id, endpoint, stream,
    model_name, model_id, model_credential_id, credential_generation, provider, vendor_model, outcome, http_status,
    error_code, usage_source, usage_asked, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
    price_input, price_output, price_cache_read, price_cache_write, cost_usd, cost_status, duration_ms,
    first_byte_ms, request_id, correlation_id
  FROM input
  ON CONFLICT DO NOTHING
  RETURNING *
), agg AS (
  SELECT
    date_trunc('hour', occurred_at, 'UTC') AS hour, kind, org_id, team_id, project_id, principal_prn, api_key_id,
    CASE WHEN model_id IS NULL AND kind <> 'judge' THEN '' ELSE model_name END AS model_name, model_id, provider,
    count(*) AS requests,
    count(*) FILTER (WHERE outcome = 'succeeded') AS succeeded,
    count(*) FILTER (WHERE outcome = 'upstream_error') AS upstream_error,
    count(*) FILTER (WHERE outcome = 'gateway_error') AS gateway_error,
    count(*) FILTER (WHERE outcome = 'cancelled') AS cancelled,
    count(*) FILTER (WHERE outcome = 'refused') AS refused,
    count(*) FILTER (WHERE usage_source = 'estimated') AS estimated_requests,
    count(*) FILTER (WHERE cost_status = 'priced') AS priced_requests,
    count(*) FILTER (WHERE cost_status = 'no_price') AS no_price_requests,
    coalesce(sum(input_tokens), 0) AS input_tokens,
    coalesce(sum(output_tokens), 0) AS output_tokens,
    coalesce(sum(cache_read_tokens), 0) AS cache_read_tokens,
    coalesce(sum(cache_write_tokens), 0) AS cache_write_tokens,
    coalesce(sum(cost_usd), 0) AS cost_usd,
    coalesce(sum(cost_usd) FILTER (WHERE usage_source = 'estimated'), 0) AS estimated_cost_usd
  FROM ins
  GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10
)
INSERT INTO usage_hourly (
  hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider, requests,
  succeeded, upstream_error, gateway_error, cancelled, refused, estimated_requests, priced_requests,
  no_price_requests, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd,
  estimated_cost_usd)
SELECT
  hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider, requests,
  succeeded, upstream_error, gateway_error, cancelled, refused, estimated_requests, priced_requests,
  no_price_requests, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd,
  estimated_cost_usd
FROM agg
ORDER BY hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider
ON CONFLICT (hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider)
DO UPDATE SET
  requests = usage_hourly.requests + EXCLUDED.requests,
  succeeded = usage_hourly.succeeded + EXCLUDED.succeeded,
  upstream_error = usage_hourly.upstream_error + EXCLUDED.upstream_error,
  gateway_error = usage_hourly.gateway_error + EXCLUDED.gateway_error,
  cancelled = usage_hourly.cancelled + EXCLUDED.cancelled,
  refused = usage_hourly.refused + EXCLUDED.refused,
  estimated_requests = usage_hourly.estimated_requests + EXCLUDED.estimated_requests,
  priced_requests = usage_hourly.priced_requests + EXCLUDED.priced_requests,
  no_price_requests = usage_hourly.no_price_requests + EXCLUDED.no_price_requests,
  input_tokens = usage_hourly.input_tokens + EXCLUDED.input_tokens,
  output_tokens = usage_hourly.output_tokens + EXCLUDED.output_tokens,
  cache_read_tokens = usage_hourly.cache_read_tokens + EXCLUDED.cache_read_tokens,
  cache_write_tokens = usage_hourly.cache_write_tokens + EXCLUDED.cache_write_tokens,
  cost_usd = usage_hourly.cost_usd + EXCLUDED.cost_usd,
  estimated_cost_usd = usage_hourly.estimated_cost_usd + EXCLUDED.estimated_cost_usd
";

/// The newest name of each id. The last condition prevents one row update for each batch.
const UPSERT_LABELS: &str = r"
INSERT INTO usage_label (org_id, kind, id, name, seen_at)
SELECT org_id, kind, id, name, seen_at
FROM jsonb_to_recordset($1::jsonb) AS r(org_id uuid, kind text, id text, name text, seen_at timestamptz)
ORDER BY org_id, kind, id
ON CONFLICT (org_id, kind, id) DO UPDATE SET name = EXCLUDED.name, seen_at = EXCLUDED.seen_at
WHERE usage_label.seen_at < EXCLUDED.seen_at
  AND (usage_label.name <> EXCLUDED.name OR usage_label.seen_at < EXCLUDED.seen_at - interval '1 hour')
";

/// The losses of this backend have the sink `store`. The first part keeps the id of the batch in the
/// same transaction, and the numbers are added only when the id is new. So a batch whose commit answer
/// was lost counts one time. A try that runs while the first one is not yet done waits at the id.
const INSERT_LOSSES: &str = r"
WITH input AS (
  SELECT * FROM jsonb_to_recordset($1::jsonb) AS r(batch uuid, org_id uuid, hour timestamptz, reason text, records bigint)
), fresh AS (
  INSERT INTO usage_loss_batch (id) SELECT DISTINCT batch FROM input ON CONFLICT DO NOTHING RETURNING id
)
INSERT INTO usage_loss (org_id, hour, sink, reason, records)
SELECT org_id, hour, 'store', reason, records
FROM input
WHERE batch IN (SELECT id FROM fresh)
ORDER BY org_id, hour, reason
ON CONFLICT (org_id, hour, sink, reason) DO UPDATE SET records = usage_loss.records + EXCLUDED.records
";

/// One record with the column names of `usage_record` as field names. Cost and prices are text, so
/// that no float occurs.
#[derive(Serialize)]
struct RecordRow<'a> {
    id: Uuid,
    occurred_at: String,
    kind: &'static str,
    parent_id: Option<Uuid>,
    org_id: Uuid,
    team_id: Option<Uuid>,
    project_id: Option<Uuid>,
    principal_prn: Option<&'a str>,
    api_key_id: Option<Uuid>,
    endpoint: &'static str,
    stream: bool,
    model_name: &'a str,
    model_id: Option<Uuid>,
    model_credential_id: Option<Uuid>,
    credential_generation: Option<i64>,
    provider: Option<&'static str>,
    vendor_model: Option<&'a str>,
    outcome: &'static str,
    http_status: Option<i16>,
    error_code: Option<&'static str>,
    usage_source: &'static str,
    usage_asked: bool,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    price_input: Option<&'a str>,
    price_output: Option<&'a str>,
    price_cache_read: Option<&'a str>,
    price_cache_write: Option<&'a str>,
    cost_usd: Option<String>,
    cost_status: &'static str,
    duration_ms: i64,
    first_byte_ms: Option<i64>,
    request_id: Option<Uuid>,
    correlation_id: Option<Uuid>,
}

/// A number above `i64::MAX` is stored as `i64::MAX` (ruling R7).
fn bigint(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn timestamp(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl<'a> RecordRow<'a> {
    fn new(record: &'a UsageRecord) -> Self {
        RecordRow {
            id: record.id,
            occurred_at: timestamp(record.occurred_at),
            kind: record.kind.as_str(),
            parent_id: record.parent_id,
            org_id: record.org_id,
            team_id: record.team_id,
            project_id: record.project_id,
            principal_prn: record.principal_prn.as_deref(),
            api_key_id: record.api_key_id,
            endpoint: record.endpoint,
            stream: record.stream,
            model_name: &record.model_name,
            model_id: record.model_id,
            model_credential_id: record.model_credential_id,
            credential_generation: record.credential_generation,
            provider: record.provider,
            vendor_model: record.vendor_model.as_deref(),
            outcome: record.outcome.as_str(),
            http_status: record.http_status.map(|s| i16::try_from(s).unwrap_or(i16::MAX)),
            error_code: record.error_code,
            usage_source: record.usage_source.as_str(),
            usage_asked: record.usage_asked,
            input_tokens: record.tokens.input.map(bigint),
            output_tokens: record.tokens.output.map(bigint),
            cache_read_tokens: record.tokens.cache_read.map(bigint),
            cache_write_tokens: record.tokens.cache_write.map(bigint),
            price_input: record.prices.input.as_ref().map(|p| p.as_str()),
            price_output: record.prices.output.as_ref().map(|p| p.as_str()),
            price_cache_read: record.prices.cache_read.as_ref().map(|p| p.as_str()),
            price_cache_write: record.prices.cache_write.as_ref().map(|p| p.as_str()),
            cost_usd: record.cost_usd.map(|c| c.to_string()),
            cost_status: record.cost_status.as_str(),
            duration_ms: bigint(record.duration_ms),
            first_byte_ms: record.first_byte_ms.map(bigint),
            request_id: record.request_id,
            correlation_id: record.correlation_id,
        }
    }
}

#[derive(Serialize)]
struct LossRow {
    batch: Uuid,
    org_id: Uuid,
    hour: String,
    reason: &'static str,
    records: i64,
}

#[derive(Serialize)]
struct LabelRow<'a> {
    org_id: Uuid,
    kind: &'static str,
    id: &'a str,
    name: &'a str,
    seen_at: String,
}

/// The names of the batch, one for each `(organization, kind, id)`, the newest one. The map is
/// sorted, so that two replicas lock the rows in the same order. No name means no row.
fn labels(batch: &[Arc<UsageRecord>]) -> BTreeMap<(Uuid, &'static str, String), (&str, SystemTime)> {
    let mut out: BTreeMap<(Uuid, &'static str, String), (&str, SystemTime)> = BTreeMap::new();
    for record in batch {
        let names = [
            ("team", record.team_id.map(|id| id.to_string()), record.team_name.as_deref()),
            ("project", record.project_id.map(|id| id.to_string()), record.project_name.as_deref()),
            ("service_account", record.principal_prn.clone(), record.principal_name.as_deref()),
            ("api_key", record.api_key_id.map(|id| id.to_string()), record.key_prefix.as_deref()),
        ];
        for (kind, id, name) in names {
            let (Some(id), Some(name)) = (id, name) else { continue };
            let entry = out.entry((record.org_id, kind, id)).or_insert((name, record.occurred_at));
            if record.occurred_at > entry.1 {
                *entry = (name, record.occurred_at);
            }
        }
    }
    out
}

/// The writer of one replica.
pub struct PgUsageWriter {
    options: PgConnectOptions,
    /// The kept connection and the end of its last write.
    slot: Mutex<Option<(PgConnection, Instant)>>,
    idle_limit: Duration,
    health: Arc<StoreHealth>,
    limit: Duration,
    warns: WarnLimiter<()>,
}

impl PgUsageWriter {
    /// Opens no connection.
    #[must_use]
    pub fn new(options: PgConnectOptions, health: Arc<StoreHealth>) -> Self {
        Self::with_limit(options, health, WRITE_LIMIT)
    }

    /// As [`Self::new`], with another limit of one write.
    #[must_use]
    pub fn with_limit(options: PgConnectOptions, health: Arc<StoreHealth>, limit: Duration) -> Self {
        PgUsageWriter {
            // A statement log could hold data of a record.
            options: options.disable_statement_logging(),
            slot: Mutex::new(None),
            idle_limit: IDLE_LIMIT,
            health,
            limit,
            warns: WarnLimiter::new(WARN_WINDOW),
        }
    }

    /// Another idle limit than [`IDLE_LIMIT`].
    #[must_use]
    pub fn with_idle_limit(mut self, idle_limit: Duration) -> Self {
        self.idle_limit = idle_limit;
        self
    }

    async fn connect(&self) -> Result<PgConnection, sea_orm::sqlx::Error> {
        let mut connection = PgConnection::connect_with(&self.options).await?;
        sea_orm::sqlx::raw_sql(SESSION).execute(&mut connection).await?;
        Ok(connection)
    }

    /// The statements of `work` in one transaction, below the limit of one write.
    async fn transaction(&self, statements: &[(&'static str, String)]) -> Result<(), UsageBackendError> {
        // While the migration is not done, or after a loss of the tables, no connection opens.
        if !self.health.migrated() {
            return Err(UsageBackendError::Retry);
        }
        match tokio::time::timeout(self.limit, self.run(statements)).await {
            Ok(result) => result,
            Err(_) => {
                self.warn(None, UsageBackendError::Retry);
                Err(UsageBackendError::Retry)
            }
        }
    }

    /// The kept connection, unless it was idle for too long.
    async fn kept(&self, slot: &mut Option<(PgConnection, Instant)>) -> Option<PgConnection> {
        let (connection, used) = slot.take()?;
        if used.elapsed() < self.idle_limit {
            return Some(connection);
        }
        // A dead connection can hold the close. The error changes nothing.
        let _ = tokio::time::timeout(CLOSE_LIMIT, connection.close()).await;
        None
    }

    /// The network or the server can end a kept connection at any time, and the writer sees it at its
    /// next use. Before `COMMIT` nothing of the transaction stays, so a kept connection that fails at
    /// `BEGIN` or at the first statement gets one more try on a new connection, and this is no fault of
    /// the store. A failure at or after `COMMIT` has no such try: its result is not known.
    async fn run(&self, statements: &[(&'static str, String)]) -> Result<(), UsageBackendError> {
        let mut slot = self.slot.lock().await;
        let mut kept = self.kept(&mut slot).await;
        'connection: loop {
            let reused = kept.is_some();
            let mut connection = match kept.take() {
                Some(connection) => connection,
                None => self.connect().await.map_err(|e| self.failed(&e))?,
            };
            // The limit of the whole write holds for a new connection.
            let limit = if reused { BEGIN_LIMIT } else { self.limit };
            let mut transaction = match tokio::time::timeout(limit, connection.begin()).await {
                Ok(Ok(transaction)) => transaction,
                Ok(Err(e)) if reused && lost_connection(&e) => {
                    replaced();
                    continue;
                }
                Ok(Err(e)) => return Err(self.failed(&e)),
                Err(_) if reused => {
                    replaced();
                    continue;
                }
                Err(_) => {
                    self.warn(None, UsageBackendError::Retry);
                    return Err(UsageBackendError::Retry);
                }
            };
            for (index, (sql, batch)) in statements.iter().enumerate() {
                if let Err(e) = sea_orm::sqlx::query(*sql).bind(batch.as_str()).execute(&mut *transaction).await {
                    if reused && index == 0 && lost_connection(&e) {
                        replaced();
                        continue 'connection;
                    }
                    let class = self.failed(&e);
                    if transaction.rollback().await.is_ok() && class == UsageBackendError::Rejected {
                        *slot = Some((connection, Instant::now()));
                    }
                    return Err(class);
                }
            }
            transaction.commit().await.map_err(|e| self.failed(&e))?;
            *slot = Some((connection, Instant::now()));
            return Ok(());
        }
    }

    /// The class of the error, and one warn with no part of its text.
    fn failed(&self, err: &sea_orm::sqlx::Error) -> UsageBackendError {
        let class = classify(err);
        let code = sqlstate(err);
        self.warn(code.as_deref(), class);
        if code.as_deref() == Some(UNDEFINED_TABLE) {
            self.health.lose_tables();
        }
        class
    }

    fn warn(&self, sqlstate: Option<&str>, class: UsageBackendError) {
        if let Some(suppressed) = self.warns.admit((), Instant::now()) {
            tracing::warn!(sqlstate, ?class, suppressed, "a write to the usage store failed");
        }
    }
}

/// The log line of a kept connection that gets a successor. It is no fault of the store.
fn replaced() {
    tracing::info!("the kept connection to the usage store was lost; the writer opens a new one");
}

/// A text that does not serialize cannot pass later. No value of these rows gives an error.
fn json<T: Serialize>(rows: &[T]) -> Result<String, UsageBackendError> {
    serde_json::to_string(rows).map_err(|_| UsageBackendError::Rejected)
}

#[async_trait]
impl UsageBackend for PgUsageWriter {
    async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
        if batch.is_empty() {
            return Ok(());
        }
        let rows: Vec<RecordRow<'_>> = batch.iter().map(|r| RecordRow::new(r)).collect();
        let mut statements = vec![(INSERT_RECORDS, json(&rows)?)];
        let labels = labels(batch);
        if !labels.is_empty() {
            let rows: Vec<LabelRow<'_>> = labels
                .iter()
                .map(|((org_id, kind, id), (name, seen_at))| LabelRow {
                    org_id: *org_id,
                    kind,
                    id,
                    name,
                    seen_at: timestamp(*seen_at),
                })
                .collect();
            statements.push((UPSERT_LABELS, json(&rows)?));
        }
        // While the migration is not done, the health is down already.
        if !self.health.migrated() {
            return Err(UsageBackendError::Retry);
        }
        let result = self.transaction(&statements).await;
        // A refused batch shows that the store works. Only a write of records sets this (ruling R12):
        // the health says if the store takes records.
        self.health.set_write(matches!(result, Ok(()) | Err(UsageBackendError::Rejected)));
        result
    }

    async fn write_losses(&self, batch: Uuid, losses: &[UsageLoss]) -> Result<(), UsageBackendError> {
        if losses.is_empty() {
            return Ok(());
        }
        let rows: Vec<LossRow> = losses
            .iter()
            .map(|loss| LossRow {
                batch,
                org_id: loss.org_id,
                hour: timestamp(loss.hour),
                reason: loss.reason,
                records: bigint(loss.count),
            })
            .collect();
        self.transaction(&[(INSERT_LOSSES, json(&rows)?)]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::usage::TokenCounts;
    use crate::test_support::{ORG_A, usage_record};

    #[test]
    fn a_token_number_above_bigint_is_stored_as_the_largest_bigint() {
        let record = UsageRecord {
            tokens: TokenCounts {
                input: Some(u64::MAX),
                output: Some(5),
                cache_read: None,
                cache_write: None,
            },
            duration_ms: u64::MAX,
            ..usage_record(ORG_A)
        };
        let value = serde_json::to_value(RecordRow::new(&record)).unwrap();
        assert_eq!(value["input_tokens"], i64::MAX);
        assert_eq!(value["output_tokens"], 5);
        assert_eq!(value["cache_read_tokens"], serde_json::Value::Null);
        assert_eq!(value["duration_ms"], i64::MAX);
        assert_eq!(value["occurred_at"], "1970-01-01T00:00:00.000Z");
    }
}
