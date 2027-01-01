// SPDX-License-Identifier: Apache-2.0

//! The writer of the usage store on a real Postgres (SMA-1148): each field, a batch that goes out
//! again, the rollup, two replicas, a bad record, huge numbers, the names, and the faults.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_gateway::adapters::usage_store::{PgUsageWriter, StoreHealth};
use paigasus_gateway::application::usage_fanout::{UsageFanout, UsageQueueSettings};
use paigasus_gateway::domain::usage::{TokenCounts, UsageBackend, UsageBackendError, UsageKind, UsageLoss, UsageOutcome, UsageRecord, UsageSink, UsageSource};
use paigasus_gateway::domain::usage_cost::{CostStatus, cost_of};
use paigasus_iam_core::model_registry::{Prices, parse_price};
use sea_orm::sqlx::postgres::PgConnectOptions;
use sea_orm::{ConnectionTrait as _, DatabaseConnection, TransactionTrait as _};
use support::tcp_freeze::freeze_at;
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, execute, scalar_i64, scalar_text};
use uuid::Uuid;

/// 2026-12-05 10:00:00 UTC.
const TEN_O_CLOCK: u64 = 1_796_464_800;

fn org(n: u128) -> Uuid {
    Uuid::from_u128(0xA000 + n)
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn record(n: u128) -> UsageRecord {
    UsageRecord {
        id: Uuid::from_u128(n),
        occurred_at: at(TEN_O_CLOCK),
        kind: UsageKind::Model,
        parent_id: None,
        org_id: org(1),
        team_id: None,
        project_id: None,
        principal_prn: None,
        api_key_id: None,
        endpoint: "chat_completions",
        stream: false,
        model_name: "fast".to_owned(),
        model_id: Some(Uuid::from_u128(77)),
        model_credential_id: None,
        credential_generation: None,
        provider: Some("openai"),
        vendor_model: None,
        outcome: UsageOutcome::Succeeded,
        http_status: Some(200),
        error_code: None,
        usage_source: UsageSource::Reported,
        usage_asked: false,
        tokens: TokenCounts::default(),
        prices: Prices::default(),
        cost_usd: None,
        cost_status: CostStatus::NoTokens,
        duration_ms: 1,
        first_byte_ms: None,
        request_id: None,
        correlation_id: None,
        team_name: None,
        project_name: None,
        principal_name: None,
        key_prefix: None,
    }
}

/// `record` with a cost: `input` tokens at `price` USD for one million.
fn priced(record: UsageRecord, input: u64, price: &str) -> UsageRecord {
    let tokens = TokenCounts {
        input: Some(input),
        ..TokenCounts::default()
    };
    let prices = Prices {
        input: Some(parse_price(price).expect("a price")),
        ..Prices::default()
    };
    let (cost_usd, cost_status) = cost_of(&tokens, &prices);
    UsageRecord {
        tokens,
        prices,
        cost_usd,
        cost_status,
        ..record
    }
}

fn options(url: &str) -> PgConnectOptions {
    url.parse().expect("a URL")
}

/// A writer on `url` whose store is migrated.
fn writer(url: &str) -> (PgUsageWriter, Arc<StoreHealth>) {
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    (PgUsageWriter::new(options(url), Arc::clone(&health)), health)
}

async fn write(writer: &PgUsageWriter, records: &[UsageRecord]) -> Result<(), UsageBackendError> {
    writer.write(&records.iter().cloned().map(Arc::new).collect::<Vec<_>>()).await
}

async fn count(db: &DatabaseConnection, table: &str) -> i64 {
    scalar_i64(db, &format!("SELECT count(*)::bigint AS n FROM {table}")).await
}

async fn requests(db: &DatabaseConnection) -> i64 {
    scalar_i64(db, "SELECT coalesce(sum(requests), 0)::bigint AS n FROM usage_hourly").await
}

async fn text(db: &DatabaseConnection, sql: &str) -> String {
    scalar_text(db, sql).await.expect("a value")
}

#[tokio::test]
async fn a_record_arrives_with_each_field() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, health) = writer(&url);
    let full = UsageRecord {
        id: Uuid::from_u128(1),
        occurred_at: UNIX_EPOCH + Duration::from_millis(TEN_O_CLOCK * 1000 + 123),
        kind: UsageKind::Judge,
        parent_id: Some(Uuid::from_u128(2)),
        org_id: org(1),
        team_id: Some(Uuid::from_u128(3)),
        project_id: Some(Uuid::from_u128(4)),
        principal_prn: Some("prn:p".to_owned()),
        api_key_id: Some(Uuid::from_u128(5)),
        endpoint: "messages",
        stream: true,
        model_name: "fast \"quoted\"".to_owned(),
        model_id: Some(Uuid::from_u128(6)),
        model_credential_id: Some(Uuid::from_u128(7)),
        credential_generation: Some(8),
        provider: Some("anthropic"),
        vendor_model: Some("claude".to_owned()),
        outcome: UsageOutcome::UpstreamError,
        http_status: Some(502),
        error_code: Some("upstream-failed"),
        usage_source: UsageSource::Estimated,
        usage_asked: true,
        tokens: TokenCounts {
            input: Some(1000),
            output: Some(250),
            cache_read: Some(10),
            cache_write: Some(20),
        },
        prices: Prices {
            input: Some(parse_price("3").unwrap()),
            output: Some(parse_price("10.5").unwrap()),
            cache_read: Some(parse_price("0.000001").unwrap()),
            cache_write: Some(parse_price("0").unwrap()),
        },
        cost_usd: cost_of(
            &TokenCounts {
                input: Some(1000),
                output: Some(250),
                ..TokenCounts::default()
            },
            &Prices {
                input: Some(parse_price("3").unwrap()),
                output: Some(parse_price("11.5").unwrap()),
                ..Prices::default()
            },
        )
        .0,
        cost_status: CostStatus::Priced,
        duration_ms: 1500,
        first_byte_ms: Some(40),
        request_id: Some(Uuid::from_u128(9)),
        correlation_id: Some(Uuid::from_u128(10)),
        team_name: Some("team".to_owned()),
        project_name: Some("project".to_owned()),
        principal_name: Some("bot".to_owned()),
        key_prefix: Some("pk_1".to_owned()),
    };
    write(&writer, &[full]).await.expect("a write");
    assert!(health.up());
    let row = text(
        &db,
        "SELECT concat_ws('|', id, to_char(occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.MS'), kind, parent_id, org_id, team_id, \
         project_id, principal_prn, api_key_id, endpoint, stream, model_name, model_id, model_credential_id, credential_generation, \
         provider, vendor_model, outcome, http_status, error_code, usage_source, usage_asked, input_tokens, output_tokens, \
         cache_read_tokens, cache_write_tokens, price_input, price_output, price_cache_read, price_cache_write, cost_usd::text, \
         cost_status, duration_ms, first_byte_ms, request_id, correlation_id) AS v FROM usage_record",
    )
    .await;
    let id = |n: u128| Uuid::from_u128(n).to_string();
    let want = [
        id(1),
        "2026-12-05 10:00:00.123".to_owned(),
        "judge".to_owned(),
        id(2),
        org(1).to_string(),
        id(3),
        id(4),
        "prn:p".to_owned(),
        id(5),
        "messages".to_owned(),
        "t".to_owned(),
        "fast \"quoted\"".to_owned(),
        id(6),
        id(7),
        "8".to_owned(),
        "anthropic".to_owned(),
        "claude".to_owned(),
        "upstream_error".to_owned(),
        "502".to_owned(),
        "upstream-failed".to_owned(),
        "estimated".to_owned(),
        "t".to_owned(),
        "1000".to_owned(),
        "250".to_owned(),
        "10".to_owned(),
        "20".to_owned(),
        "3.000000".to_owned(),
        "10.500000".to_owned(),
        "0.000001".to_owned(),
        "0.000000".to_owned(),
        "0.005875000000".to_owned(),
        "priced".to_owned(),
        "1500".to_owned(),
        "40".to_owned(),
        id(9),
        id(10),
    ]
    .join("|");
    assert_eq!(row, want);
    let names = text(&db, "SELECT string_agg(concat_ws('=', kind, id, name), ',' ORDER BY kind) AS v FROM usage_label").await;
    assert_eq!(names, format!("api_key={}=pk_1,project={}=project,service_account=prn:p=bot,team={}=team", id(5), id(4), id(3)));
}

#[tokio::test]
async fn the_same_batch_two_times_counts_once() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let batch = [record(1), record(2), record(3)];
    write(&writer, &batch).await.unwrap();
    write(&writer, &batch).await.unwrap();
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (3, 3));
    write(&writer, &[record(1), record(2), record(3), record(4)]).await.unwrap();
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (4, 4));
}

#[tokio::test]
async fn a_record_two_times_in_one_batch_counts_once() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    write(&writer, &[record(1), record(1)]).await.unwrap();
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (1, 1));
}

/// Written by hand, and not built from the statement of the writer.
const ROLLUP_DIFF: &str = "
WITH want AS (
  SELECT date_trunc('hour', occurred_at, 'UTC') AS hour, kind, org_id, team_id, project_id, principal_prn, api_key_id,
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
  FROM usage_record
  GROUP BY 1, 2, 3, 4, 5, 6, 7, 8, 9, 10
), have AS (
  SELECT hour, kind, org_id, team_id, project_id, principal_prn, api_key_id, model_name, model_id, provider,
    requests, succeeded, upstream_error, gateway_error, cancelled, refused, estimated_requests, priced_requests,
    no_price_requests, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd, estimated_cost_usd
  FROM usage_hourly
)
SELECT count(*)::bigint AS n FROM (
  (SELECT * FROM want EXCEPT SELECT * FROM have) UNION ALL (SELECT * FROM have EXCEPT SELECT * FROM want)
) AS diff";

#[tokio::test]
async fn the_rollup_is_the_sum_of_the_records() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let outcomes = [
        UsageOutcome::Succeeded,
        UsageOutcome::UpstreamError,
        UsageOutcome::GatewayError,
        UsageOutcome::Cancelled,
        UsageOutcome::Refused,
    ];
    let sources = [UsageSource::Reported, UsageSource::Estimated, UsageSource::None];
    let records: Vec<UsageRecord> = (0..200u64)
        .map(|n| {
            let mut r = record(u128::from(n) + 1);
            r.occurred_at = at(TEN_O_CLOCK + (n % 3) * 3600 + n);
            r.org_id = org(u128::from(n % 2));
            r.kind = if n % 7 == 0 { UsageKind::Judge } else { UsageKind::Model };
            r.team_id = (n % 3 == 0).then(|| Uuid::from_u128(u128::from(n % 2)));
            r.project_id = (n % 5 == 0).then(|| Uuid::from_u128(u128::from(n % 4)));
            r.principal_prn = (n % 4 != 0).then(|| format!("prn:{}", n % 3));
            r.api_key_id = (n % 4 == 1).then(|| Uuid::from_u128(11));
            r.model_id = (n % 6 != 0).then(|| Uuid::from_u128(u128::from(n % 2)));
            r.model_name = format!("m{}", n % 2);
            r.provider = (n % 6 != 0).then_some("openai");
            r.outcome = outcomes[(n % 5) as usize];
            r.usage_source = sources[(n % 3) as usize];
            r.tokens = TokenCounts {
                input: Some(n),
                output: (n % 2 == 0).then_some(2 * n),
                cache_read: (n % 3 == 0).then_some(1),
                cache_write: (n % 5 == 0).then_some(3),
            };
            let (cost, status) = match n % 4 {
                0 => (None, CostStatus::NoPrice),
                1 => (None, CostStatus::NoTokens),
                _ => (
                    cost_of(
                        &TokenCounts {
                            input: Some(n + 1),
                            ..TokenCounts::default()
                        },
                        &Prices {
                            input: Some(parse_price("1.5").unwrap()),
                            ..Prices::default()
                        },
                    )
                    .0,
                    CostStatus::Priced,
                ),
            };
            r.cost_usd = cost;
            r.cost_status = status;
            r
        })
        .collect();
    for batch in records.chunks(23) {
        write(&writer, batch).await.unwrap();
    }
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (200, 200));
    assert_eq!(scalar_i64(&db, ROLLUP_DIFF).await, 0);
    assert!(count(&db, "usage_hourly").await > 20, "the records give many groups");
}

#[tokio::test]
async fn two_writers_on_the_same_rollup_rows() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (a, _) = writer(&url);
    let (b, _) = writer(&url);
    let batch = |writer: u128, round: u128, reverse: bool| {
        let mut records: Vec<UsageRecord> = (0..20u128)
            .map(|n| {
                let mut r = record(writer * 100_000 + round * 100 + n + 1);
                r.api_key_id = Some(Uuid::from_u128(n % 10));
                r.key_prefix = Some(format!("k{}", n % 10));
                r
            })
            .collect();
        if reverse {
            records.reverse();
        }
        records
    };
    let run = |writer: PgUsageWriter, id: u128, reverse: bool| async move {
        for round in 0..50u128 {
            write(&writer, &batch(id, round, reverse)).await.expect("a write");
        }
    };
    tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(run(a, 1, false), run(b, 2, true)) })
        .await
        .expect("no deadlock");
    assert_eq!((requests(&db).await, count(&db, "usage_hourly").await), (2000, 10));
}

#[tokio::test]
async fn one_bad_record_does_not_lose_the_batch() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let (writer, health) = writer(&url);
    let (fanout, tasks) = UsageFanout::start(Arc::new(writer), UsageQueueSettings::default());
    // 10^18 USD does not fit numeric(30,12).
    for r in [record(1), priced(record(2), 1_000_000_000_000_000_000, "1000000"), record(3)] {
        fanout.record(r);
    }
    tasks.drain(Duration::from_secs(20)).await;
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (2, 2));
    let rejected: u64 = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().labels().any(|l| l.key() == "reason" && l.value() == "rejected"))
        .map(|(_, _, _, value)| match value {
            DebugValue::Counter(n) => n,
            _ => 0,
        })
        .sum();
    assert_eq!(rejected, 1);
    assert!(health.up(), "a refused batch shows that the store works");
}

#[tokio::test]
async fn two_huge_token_numbers_do_not_block_the_rollup() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let with_input = |n, input| {
        let mut r = record(n);
        r.tokens.input = Some(input);
        r
    };
    write(&writer, &[with_input(1, u64::MAX), with_input(2, u64::MAX)]).await.unwrap();
    write(&writer, &[with_input(3, 5)]).await.unwrap();
    assert_eq!(text(&db, "SELECT input_tokens::text AS v FROM usage_hourly").await, "18446744073709551619");
    assert_eq!(requests(&db).await, 3);
}

#[tokio::test]
async fn a_refused_name_is_not_in_the_rollup() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let named = |n, name: &str, kind| {
        let mut r = record(n);
        r.model_id = None;
        r.model_name = name.to_owned();
        r.kind = kind;
        r
    };
    write(&writer, &[named(1, "x1", UsageKind::Model), named(2, "x2", UsageKind::Model), named(3, "j", UsageKind::Judge)])
        .await
        .unwrap();
    let rows = text(&db, "SELECT string_agg(concat_ws(':', kind, model_name, requests), ',' ORDER BY kind) AS v FROM usage_hourly").await;
    assert_eq!(rows, "judge:j:1,model::2");
}

#[tokio::test]
async fn an_older_name_does_not_replace_a_newer_one() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let named = |n, hours: u64, name: &str| {
        let mut r = record(n);
        r.occurred_at = at(TEN_O_CLOCK + hours * 3600);
        r.team_id = Some(Uuid::from_u128(1));
        r.team_name = Some(name.to_owned());
        r
    };
    write(&writer, &[named(1, 2, "new")]).await.unwrap();
    write(&writer, &[named(2, 1, "old")]).await.unwrap();
    assert_eq!(text(&db, "SELECT name AS v FROM usage_label").await, "new");
    // In one batch too.
    write(&writer, &[named(3, 4, "newest"), named(4, 3, "older")]).await.unwrap();
    assert_eq!(text(&db, "SELECT name AS v FROM usage_label").await, "newest");
}

#[tokio::test]
async fn the_hour_is_utc() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&format!("{url}?options=-c%20TimeZone%3DAsia%2FKolkata"));
    let mut r = record(1);
    r.occurred_at = UNIX_EPOCH + Duration::from_millis(TEN_O_CLOCK * 1000 + 3_599_999);
    write(&writer, &[r]).await.unwrap();
    assert_eq!(
        text(&db, "SELECT to_char(hour AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS v FROM usage_hourly").await,
        "2026-12-05 10:00"
    );
}

#[tokio::test]
async fn losses_add_up() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let loss = |reason, count| UsageLoss {
        org_id: org(1),
        hour: at(TEN_O_CLOCK),
        reason,
        count,
    };
    writer.write_losses(Uuid::from_u128(1), &[loss("queue_full", 3)]).await.unwrap();
    writer.write_losses(Uuid::from_u128(2), &[loss("queue_full", 3)]).await.unwrap();
    writer.write_losses(Uuid::from_u128(3), &[loss("rejected", 1), loss("shutdown", 2)]).await.unwrap();
    // The same batch again adds nothing.
    writer.write_losses(Uuid::from_u128(3), &[loss("rejected", 1), loss("shutdown", 2)]).await.unwrap();
    let rows = text(
        &db,
        "SELECT string_agg(concat_ws('/', sink, reason, records), ',' ORDER BY reason) AS v FROM usage_loss WHERE hour = '2026-12-05 10:00:00+00'",
    )
    .await;
    assert_eq!(rows, "store/queue_full/6,store/rejected/1,store/shutdown/2");
}

/// A listener that counts the connections and never answers.
async fn silent_server() -> (String, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("postgres://u:p@{}/usage", listener.local_addr().expect("addr"));
    let accepted = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&accepted);
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            open.push(stream);
        }
    });
    (url, accepted)
}

#[tokio::test]
async fn no_write_before_the_migration() {
    let (url, accepted) = silent_server().await;
    let writer = PgUsageWriter::new(options(&url), StoreHealth::new());
    assert_eq!(write(&writer, &[record(1)]).await, Err(UsageBackendError::Retry));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_socket_that_never_answers_gives_retry() {
    let (url, accepted) = silent_server().await;
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    assert!(health.up());
    let writer = PgUsageWriter::with_limit(options(&url), Arc::clone(&health), Duration::from_millis(300));
    let started = std::time::Instant::now();
    assert_eq!(write(&writer, &[record(1)]).await, Err(UsageBackendError::Retry));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!health.up());
    assert_eq!(write(&writer, &[record(1)]).await, Err(UsageBackendError::Retry));
    assert_eq!(accepted.load(Ordering::SeqCst), 2, "the next call opens a new connection");
}

#[tokio::test]
async fn no_log_holds_a_value() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let (logs, _capture) = paigasus_logging::test_support::capture_logs();
    let mut bad = priced(record(2), 1_000_000_000_000_000_000, "1000000");
    bad.model_name = "canary-model".to_owned();
    bad.principal_name = Some("canary-name".to_owned());
    bad.principal_prn = Some("canary-prn".to_owned());
    let (good_writer, _) = writer(&url);
    assert_eq!(write(&good_writer, &[bad.clone()]).await, Err(UsageBackendError::Rejected));
    let (refused, _) = writer(&url.replace("postgres:postgres@", "postgres:canary-pw@"));
    assert_eq!(write(&refused, &[bad]).await, Err(UsageBackendError::Refused));
    let text = logs.text();
    assert!(text.contains("a write to the usage store failed") && text.contains("22003"), "{text}");
    for secret in ["canary-pw", "canary-model", "canary-name", "canary-prn", &org(1).to_string()] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}

/// The count of rows of one table survives a rollback: a refused batch leaves nothing.
#[tokio::test]
async fn a_refused_batch_writes_nothing_and_the_writer_goes_on() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let bad = priced(record(2), 1_000_000_000_000_000_000, "1000000");
    assert_eq!(write(&writer, &[record(1), bad]).await, Err(UsageBackendError::Rejected));
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (0, 0));
    write(&writer, &[record(1)]).await.unwrap();
    assert_eq!(count(&db, "usage_record").await, 1);
    // A dropped table is a fault that can pass later.
    execute(&db, "ALTER TABLE usage_label RENAME TO usage_label_gone").await;
    let mut named = record(5);
    named.team_id = Some(Uuid::from_u128(1));
    named.team_name = Some("t".to_owned());
    assert_eq!(write(&writer, &[named]).await, Err(UsageBackendError::Retry));
    assert_eq!(count(&db, "usage_record").await, 1, "the transaction holds the records and the names");
}

/// SMA-1148: a failed write of the losses does not make the store down, and the numbers go out again with
/// no traffic. The worker has no other reason to call the store after that.
#[tokio::test]
async fn a_failed_write_of_losses_leaves_the_store_up_and_goes_out_again() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    execute(
        &db,
        "CREATE FUNCTION refuse_loss() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'no' USING ERRCODE = '57014'; END $$",
    )
    .await;
    execute(&db, "CREATE TRIGGER refuse_loss BEFORE INSERT ON usage_loss FOR EACH ROW EXECUTE FUNCTION refuse_loss()").await;
    let (writer, health) = writer(&url);
    let writer = Arc::new(CountingLosses {
        inner: writer,
        calls: AtomicUsize::new(0),
    });
    let settings = UsageQueueSettings {
        max_retry_delay: Duration::from_millis(200),
        ..UsageQueueSettings::default()
    };
    let (fanout, _tasks) = UsageFanout::start(writer.clone(), settings);
    // A name with a NUL byte is refused by the database, so this record is a loss. The other one is good.
    fanout.record(UsageRecord {
        model_name: "a\u{0}b".to_owned(),
        ..record(1)
    });
    fanout.record(record(2));
    until("a failed write of the losses", || writer.calls.load(Ordering::SeqCst) >= 2).await;
    assert!(health.up(), "the records are written, so the store is up");
    assert_eq!(count(&db, "usage_loss").await, 0);
    execute(&db, "DROP TRIGGER refuse_loss ON usage_loss").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while count(&db, "usage_loss").await == 0 {
        assert!(std::time::Instant::now() < deadline, "the losses did not arrive");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(scalar_i64(&db, "SELECT sum(records)::bigint AS n FROM usage_loss").await, 1, "one time");
    assert!(health.up());
}

/// The writer, with a count of the calls of `write_losses`.
struct CountingLosses {
    inner: PgUsageWriter,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl UsageBackend for CountingLosses {
    async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
        self.inner.write(batch).await
    }

    async fn write_losses(&self, batch: Uuid, losses: &[UsageLoss]) -> Result<(), UsageBackendError> {
        let result = self.inner.write_losses(batch, losses).await;
        self.calls.fetch_add(1, Ordering::SeqCst);
        result
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A forwarder that loses the answer of one commit: of the first transaction that names `marker`. The
/// server gets the `COMMIT` and ends it, and the client gets a closed connection.
async fn lose_one_commit(url: &str, marker: &'static str) -> (String, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (head, tail) = url.rsplit_once('@').expect("a user");
    let (address, path) = tail.split_once('/').expect("a database");
    let target = address.to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let gate = format!("{head}@{}/{path}", listener.local_addr().expect("address"));
    let lost = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&lost);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (target, count) = (target.clone(), Arc::clone(&count));
            tokio::spawn(async move {
                let mut server = tokio::net::TcpStream::connect(target).await.expect("connect");
                let holds = |bytes: &[u8], part: &str| bytes.windows(part.len()).any(|w| w == part.as_bytes());
                let (mut up, mut down) = (vec![0; 65_536], vec![0; 65_536]);
                let mut marked = false;
                loop {
                    tokio::select! {
                        n = client.read(&mut up) => {
                            let Ok(n @ 1..) = n else { return };
                            marked |= holds(&up[..n], marker);
                            if server.write_all(&up[..n]).await.is_err() {
                                return;
                            }
                            if marked && holds(&up[..n], "COMMIT") && count.load(Ordering::SeqCst) == 0 {
                                count.store(1, Ordering::SeqCst);
                                // The answer of the server says that the commit is done.
                                let _ = server.read(&mut down).await;
                                return;
                            }
                        }
                        n = server.read(&mut down) => {
                            let Ok(n @ 1..) = n else { return };
                            if client.write_all(&down[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    (gate, lost)
}

/// A writer whose sessions have the name `usage-writer`, so that a test can find them.
fn named_writer(url: &str) -> (PgUsageWriter, Arc<StoreHealth>) {
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    (PgUsageWriter::new(options(url).application_name("usage-writer"), Arc::clone(&health)), health)
}

const WRITER_PIDS: &str = "SELECT coalesce(string_agg(pid::text, ',' ORDER BY pid), '') AS v FROM pg_stat_activity WHERE datname = current_database() AND application_name = 'usage-writer'";

/// The server ends each session of the writer, as a restart or an idle limit of a pooler does.
async fn kill_writer(db: &DatabaseConnection) {
    execute(
        db,
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = current_database() AND application_name = 'usage-writer'",
    )
    .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !text(db, WRITER_PIDS).await.is_empty() {
        assert!(std::time::Instant::now() < deadline, "the session of the writer ends");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// SMA-1148: the server closed the kept connection while the writer was idle. The next batch is stored
/// at once, and nothing reports a fault of the store.
#[tokio::test]
async fn a_killed_idle_connection_is_no_fault_of_the_store() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, health) = named_writer(&url);
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    kill_writer(&db).await;
    let (logs, _capture) = paigasus_logging::test_support::capture_logs();
    assert_eq!(write(&writer, &[record(2)]).await, Ok(()));
    assert_eq!(count(&db, "usage_record").await, 2);
    kill_writer(&db).await;
    let loss = UsageLoss {
        org_id: org(1),
        hour: at(TEN_O_CLOCK),
        reason: "queue_full",
        count: 3,
    };
    assert_eq!(writer.write_losses(Uuid::from_u128(9), std::slice::from_ref(&loss)).await, Ok(()));
    assert!(health.up(), "the store stays up");
    assert!(!logs.text().contains("a write to the usage store failed"), "{}", logs.text());
}

/// SMA-1148: a NAT gateway forgot the kept connection and sends no reset.
#[tokio::test]
async fn a_silently_dropped_connection_is_replaced() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (address, _) = url.rsplit_once('@').expect("a user").1.split_once('/').expect("a database");
    let gate = TcpGate::new(tokio::net::lookup_host(address).await.expect("resolve").next().expect("an address"), GateMode::Forward).await;
    let (writer, health) = writer(&format!("{}?sslmode=disable", gate.url_of(&url)));
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    gate.drop_open_silently();
    let start = std::time::Instant::now();
    assert_eq!(write(&writer, &[record(2)]).await, Ok(()));
    assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
    assert!(health.up(), "the store stays up");
    assert_eq!(count(&db, "usage_record").await, 2);
}

/// SMA-1148: after an idle time the writer opens a new connection, before the network can drop the old one.
#[tokio::test]
async fn an_idle_connection_is_not_used_again() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = named_writer(&url);
    let writer = writer.with_idle_limit(Duration::from_secs(1));
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    let first = text(&db, WRITER_PIDS).await;
    assert_eq!(write(&writer, &[record(2)]).await, Ok(()));
    assert_eq!(text(&db, WRITER_PIDS).await, first, "a connection that was just used stays");
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(write(&writer, &[record(3)]).await, Ok(()));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let now = text(&db, WRITER_PIDS).await;
        if !now.is_empty() && !now.contains(',') && now != first {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{first} then {now}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A forwarder that closes the connection in place of the first packet that holds `marker`, so the
/// server does not get it.
async fn cut_at(url: &str, marker: &'static str) -> (String, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (head, tail) = url.rsplit_once('@').expect("a user");
    let (address, path) = tail.split_once('/').expect("a database");
    let target = address.to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let gate = format!("{head}@{}/{path}", listener.local_addr().expect("address"));
    let cuts = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&cuts);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (target, count) = (target.clone(), Arc::clone(&count));
            tokio::spawn(async move {
                let mut server = tokio::net::TcpStream::connect(target).await.expect("connect");
                let (mut up, mut down) = (vec![0; 65_536], vec![0; 65_536]);
                loop {
                    tokio::select! {
                        n = client.read(&mut up) => {
                            let Ok(n @ 1..) = n else { return };
                            let marked = up[..n].windows(marker.len()).any(|w| w == marker.as_bytes());
                            if marked && count.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                                return;
                            }
                            if server.write_all(&up[..n]).await.is_err() {
                                return;
                            }
                        }
                        n = server.read(&mut down) => {
                            let Ok(n @ 1..) = n else { return };
                            if client.write_all(&down[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    (gate, cuts)
}

fn marked_record(n: u128) -> UsageRecord {
    UsageRecord {
        model_name: "the-marked-model".to_owned(),
        ..record(n)
    }
}

/// SMA-1148: the kept connection is lost after `BEGIN`, at the first statement. Nothing of the
/// transaction stays, so the writer tries it on a new connection.
#[tokio::test]
async fn a_connection_lost_at_the_first_statement_is_replaced() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, cuts) = cut_at(&url, "the-marked-model").await;
    let (writer, health) = writer(&format!("{gate}?sslmode=disable"));
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    assert_eq!(write(&writer, &[marked_record(2)]).await, Ok(()));
    assert_eq!(cuts.load(Ordering::SeqCst), 1);
    assert!(health.up());
    assert_eq!(count(&db, "usage_record").await, 2);
}

/// SMA-1148: the answer of the commit on a kept connection is lost. The writer does not know the
/// result, so it reports the fault and does not try again by itself. The next try adds nothing.
#[tokio::test]
async fn a_lost_commit_answer_on_a_kept_connection_is_a_fault() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, lost) = lose_one_commit(&url, "the-marked-model").await;
    let (writer, _health) = writer(&format!("{gate}?sslmode=disable"));
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    assert_eq!(write(&writer, &[marked_record(2)]).await, Err(UsageBackendError::Retry));
    assert_eq!(lost.load(Ordering::SeqCst), 1);
    assert_eq!(write(&writer, &[marked_record(2)]).await, Ok(()));
    assert_eq!(count(&db, "usage_record").await, 2);
    assert_eq!(scalar_i64(&db, "SELECT sum(requests)::bigint AS n FROM usage_hourly").await, 2);
}

/// SMA-1148: the commit of the losses is done and its answer is lost. The next try counts nothing again.
#[tokio::test]
async fn losses_whose_commit_answer_is_lost_count_one_time() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, lost) = lose_one_commit(&url, "INSERT INTO usage_loss").await;
    let (writer, _health) = writer(&format!("{gate}?sslmode=disable"));
    let writer = Arc::new(CountingLosses {
        inner: writer,
        calls: AtomicUsize::new(0),
    });
    let settings = UsageQueueSettings {
        max_retry_delay: Duration::from_millis(200),
        ..UsageQueueSettings::default()
    };
    let (fanout, _tasks) = UsageFanout::start(writer.clone(), settings);
    fanout.record(UsageRecord {
        model_name: "a\u{0}b".to_owned(),
        ..record(1)
    });
    fanout.record(record(2));
    until("two writes of the losses", || writer.calls.load(Ordering::SeqCst) >= 2).await;
    assert_eq!(lost.load(Ordering::SeqCst), 1, "the answer of one commit is lost");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(scalar_i64(&db, "SELECT sum(records)::bigint AS n FROM usage_loss").await, 1);
}

/// The measurement of finding 3: an insert that waits for the default partition while the maintainer
/// attaches the month. It returns the error that the writer of that insert gets.
#[tokio::test]
async fn an_insert_during_an_attach_is_not_a_refused_record() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let version = text(&db, "SELECT current_setting('server_version') AS v").await;
    let (writer, _health) = writer(&url);
    let writer = Arc::new(writer);
    for (n, parent, column) in [(1, "usage_record", "occurred_at"), (2, "usage_hourly", "hour")] {
        let (from, to) = ("TIMESTAMPTZ '2026-12-01 00:00:00+00'", "TIMESTAMPTZ '2027-01-01 00:00:00+00'");
        let name = format!("{parent}_2026_12");
        let change = db.begin().await.expect("begin");
        for statement in [
            format!("LOCK TABLE {parent}_default IN ACCESS EXCLUSIVE MODE"),
            format!("CREATE TABLE {name} (LIKE {parent} INCLUDING DEFAULTS INCLUDING CONSTRAINTS)"),
            format!("WITH moved AS (DELETE FROM {parent}_default WHERE {column} >= {from} AND {column} < {to} RETURNING *) INSERT INTO {name} SELECT * FROM moved"),
        ] {
            change.execute_unprepared(&statement).await.expect("statement");
        }
        let task = Arc::clone(&writer);
        let insert = tokio::spawn(async move { write(&task, &[record(n)]).await });
        let waiting = "SELECT count(*)::bigint AS n FROM pg_locks WHERE NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while scalar_i64(&db, waiting).await == 0 {
            assert!(std::time::Instant::now() < deadline, "the insert does not wait");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        change
            .execute_unprepared(&format!("ALTER TABLE {parent} ATTACH PARTITION {name} FOR VALUES FROM ({from}) TO ({to})"))
            .await
            .expect("attach");
        change.commit().await.expect("commit");
        let first = insert.await.expect("no panic");
        assert_ne!(first, Err(UsageBackendError::Rejected), "Postgres {version}, {parent}");
        if first.is_err() {
            write(&writer, &[record(n)]).await.expect("the next try");
        }
    }
    assert_eq!(count(&db, "usage_record").await, 2);
    assert_eq!(requests(&db).await, 2);
}

/// A real CHECK violation stays `Rejected`, so that one bad record does not hold the queue.
#[tokio::test]
async fn a_check_violation_is_a_refused_record() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let (writer, _health) = writer(&url);
    let bad = UsageRecord {
        endpoint: "no_such_endpoint",
        ..record(1)
    };
    assert_eq!(write(&writer, &[bad]).await, Err(UsageBackendError::Rejected));
}

const IN_TRANSACTION: &str = "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE datname = current_database() AND application_name = 'usage-writer' AND state = 'idle in transaction'";

/// SMA-1156: the network path drops with no reset inside a write. The server ends the session, so
/// its row locks go, and the batch arrives on the next try.
#[tokio::test]
async fn a_writer_session_lost_in_a_transaction_ends_on_the_server() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, frozen) = freeze_at(&url, "INSERT INTO usage_label").await;
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    let writer = PgUsageWriter::with_limit(options(&gate).application_name("usage-writer"), Arc::clone(&health), Duration::from_secs(3));
    let batch = [UsageRecord {
        team_id: Some(Uuid::from_u128(5)),
        team_name: Some("a team".to_owned()),
        ..record(1)
    }];
    assert_eq!(write(&writer, &batch).await, Err(UsageBackendError::Retry));
    assert_eq!(frozen.load(Ordering::SeqCst), 1);
    assert_eq!(scalar_i64(&db, IN_TRANSACTION).await, 1, "the session is in its transaction");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while scalar_i64(&db, IN_TRANSACTION).await != 0 {
        assert!(std::time::Instant::now() < deadline, "the server ends the lost session");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(write(&writer, &batch).await, Ok(()));
    assert!(health.up(), "the store stays up");
    assert_eq!((count(&db, "usage_record").await, requests(&db).await), (1, 1));
}

/// SMA-1156: each session of the writer has the checks of its TCP path and the idle limit. A
/// trigger reads them in the session of the writer.
#[tokio::test]
async fn a_writer_session_has_the_checks_of_a_lost_path() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    execute(&db, "CREATE TABLE seen (v text)").await;
    execute(
        &db,
        "CREATE FUNCTION see() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         INSERT INTO seen VALUES (concat_ws(' ', current_setting('idle_in_transaction_session_timeout'), current_setting('tcp_keepalives_idle'), \
         current_setting('tcp_keepalives_interval'), current_setting('tcp_keepalives_count'), current_setting('tcp_user_timeout'))); \
         RETURN NEW; END $$",
    )
    .await;
    execute(&db, "CREATE TRIGGER see BEFORE INSERT ON usage_record FOR EACH ROW EXECUTE FUNCTION see()").await;
    let (writer, _health) = writer(&url);
    assert_eq!(write(&writer, &[record(1)]).await, Ok(()));
    assert_eq!(text(&db, "SELECT v FROM seen").await, "10s 30 10 3 15000");
}
