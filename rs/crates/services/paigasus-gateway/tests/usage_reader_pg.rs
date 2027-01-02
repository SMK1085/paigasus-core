// SPDX-License-Identifier: Apache-2.0

//! SMA-1156: the reads of the usage store on a real Postgres.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway::adapters::usage_store::{Migrator, PgUsageReader, StoreHealth};
use paigasus_gateway::domain::usage::{UsageBackend as _, UsageKind, UsageLoss, UsageOutcome, UsageRecord, UsageSource};
use paigasus_gateway::domain::usage_cost::CostStatus;
use paigasus_gateway::domain::usage_read::{
    BreakdownOrder, BreakdownRow, Bucket, CallsFilter, Dimension, Facet, Facets, FacetsQuery, Losses, ReadFilter, ReadRange, RecordKey, RecordPage, RecordsQuery, ReportQuery, StoredRecord, Totals,
    UsageReadError, UsageReader, UsageReport, UsageScope, UsageView,
};
use paigasus_iam_core::model_registry::{Prices, parse_price};
use paigasus_logging::test_support::capture_logs;
use sea_orm::sqlx::postgres::PgConnectOptions;
use sea_orm::{ConnectionTrait as _, DatabaseConnection, TransactionTrait as _};
use sea_orm_migration::MigratorTrait as _;
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, execute, scalar_i64, scalar_text};
use support::usage_seed::{
    A, B, TEN, api_key, at, december, expected, lost, model, of_judge, of_key, org, person, project, range, record, seed_two_tenants, service_account, team, tenant, time, tokens, v7, with_model,
    write, writer,
};
use uuid::Uuid;

const ALL_DIMENSIONS: [Dimension; 5] = [Dimension::Model, Dimension::ApiKey, Dimension::Team, Dimension::Project, Dimension::Principal];

fn options(url: &str) -> PgConnectOptions {
    url.parse().expect("a URL")
}

/// The health of a migrated store with a good ping.
fn migrated() -> Arc<StoreHealth> {
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    health
}

fn reader(url: &str) -> PgUsageReader {
    PgUsageReader::new(options(url), migrated())
}

async fn pool_text(reader: &PgUsageReader, sql: &'static str) -> String {
    sea_orm::sqlx::query_scalar::<_, String>(sql).fetch_one(reader.pool()).await.expect("query")
}

#[tokio::test]
async fn a_read_session_cannot_write() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let error = sea_orm::sqlx::query("INSERT INTO usage_loss_batch (id) VALUES (gen_random_uuid())")
        .execute(reader(&url).pool())
        .await
        .expect_err("a read session cannot write");
    let code = match &error {
        sea_orm::sqlx::Error::Database(database) => database.code().map(std::borrow::Cow::into_owned),
        _ => None,
    };
    assert_eq!(code.as_deref(), Some("25006"), "{error}");
}

#[tokio::test]
async fn a_read_session_is_utc_and_has_the_timeout() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let reader = reader(&url);
    assert_eq!(pool_text(&reader, "SHOW TimeZone").await, "UTC");
    assert_eq!(pool_text(&reader, "SHOW statement_timeout").await, "5s");
    assert_eq!(pool_text(&reader, "SHOW application_name").await, "paigasus-gateway-usage-read");
    for (setting, value) in [
        ("SHOW idle_in_transaction_session_timeout", "10s"),
        ("SHOW idle_session_timeout", "2min"),
        ("SHOW tcp_keepalives_idle", "30"),
        ("SHOW tcp_keepalives_interval", "10"),
        ("SHOW tcp_keepalives_count", "3"),
        ("SHOW tcp_user_timeout", "15000"),
    ] {
        assert_eq!(pool_text(&reader, setting).await, value, "{setting}");
    }
}

/// The view of the whole organization.
fn org_view(o: u128) -> UsageView {
    UsageView::after_read_usage(UsageScope::Organization { org: org(o) }, org(o)).expect("a view")
}

fn team_view(o: u128, team_id: Uuid) -> UsageView {
    UsageView::after_read_usage(UsageScope::Team { org: org(o), team: team_id }, org(o)).expect("a view")
}

fn project_view(o: u128, project_id: Uuid) -> UsageView {
    UsageView::after_read_usage(UsageScope::Project { org: org(o), project: project_id }, org(o)).expect("a view")
}

fn own_view(o: u128, n: u128) -> UsageView {
    UsageView::after_read_own_usage(org(o), person(o, n))
}

fn calls(calls: CallsFilter) -> ReadFilter {
    ReadFilter { calls, ..ReadFilter::default() }
}

fn query(range: ReadRange, filter: ReadFilter, breakdowns: &[Dimension]) -> ReportQuery {
    ReportQuery {
        range,
        filter,
        breakdowns: breakdowns.to_vec(),
        breakdown_limit: 10,
        breakdown_order: BreakdownOrder::Requests,
    }
}

async fn report(reader: &PgUsageReader, view: &UsageView, query: &ReportQuery) -> UsageReport {
    reader.report(view, query).await.expect("a report")
}

fn rows(report: &UsageReport, dimension: Dimension) -> &[BreakdownRow] {
    &report.breakdowns.iter().find(|b| b.dimension == dimension).expect("the dimension").rows
}

fn other(report: &UsageReport, dimension: Dimension) -> Option<&Totals> {
    report.breakdowns.iter().find(|b| b.dimension == dimension).expect("the dimension").other.as_ref()
}

fn row_ids(report: &UsageReport, dimension: Dimension) -> Vec<String> {
    rows(report, dimension).iter().map(|r| r.id.clone()).collect()
}

fn model_ids(numbers: &[u128]) -> Vec<String> {
    numbers.iter().map(|n| model(*n).to_string()).collect()
}

/// A migrated database, its URL, a pool and a reader.
async fn database() -> Option<(support::usage_pg::TestDb, PgUsageReader)> {
    let (pg, url, db) = usage_pg::migrated_postgres().await?;
    let reader = reader(&url);
    Some(((pg, url, db), reader))
}

// ---- the pool ----

#[tokio::test]
async fn a_new_reader_opens_no_connection() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let address = listener.local_addr().expect("an address");
    let _reader = reader(&format!("postgres://u:p@{address}/usage?sslmode=disable"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(listener.accept().expect_err("no connection").kind(), std::io::ErrorKind::WouldBlock);
}

#[tokio::test]
async fn a_store_that_is_not_migrated_is_unavailable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let address = listener.local_addr().expect("an address");
    let health = StoreHealth::new();
    health.set_ping(true);
    let reader = PgUsageReader::new(options(&format!("postgres://u:p@{address}/usage?sslmode=disable")), health);
    let view = org_view(A);
    let unavailable = Some(UsageReadError::Unavailable);
    assert_eq!(reader.report(&view, &query(december(), ReadFilter::default(), &[])).await.err(), unavailable);
    let facets = FacetsQuery {
        range: december(),
        calls: CallsFilter::User,
    };
    assert_eq!(reader.facets(&view, &facets).await.err(), unavailable);
    assert_eq!(reader.records(&view, &page_query(10, None)).await.err(), unavailable);
    assert_eq!(reader.record(&view, v7(time(TEN), 1)).await.err(), unavailable);
    assert_eq!(listener.accept().expect_err("no connection").kind(), std::io::ErrorKind::WouldBlock);
}

/// The sessions of the reader on the database of this test.
const READ_SESSIONS: &str = "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE datname = current_database() AND application_name = 'paigasus-gateway-usage-read'";

/// Waits until a session of the reader waits for a lock.
async fn wait_for_a_blocked_read(db: &sea_orm::DatabaseConnection) {
    for _ in 0..200 {
        if scalar_i64(db, &format!("{READ_SESSIONS} AND wait_event_type = 'Lock'")).await > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no read waits for the lock");
}

#[tokio::test]
async fn a_slow_statement_is_too_slow() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let reader = PgUsageReader::with_limits(options(&url), migrated(), Duration::from_millis(100), Duration::from_secs(60));
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_hourly IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let got = reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[])).await;
    assert_eq!(got.err(), Some(UsageReadError::TooSlow));
    lock.rollback().await.expect("rollback");
    assert!(reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[])).await.is_ok());
}

/// A gate in front of the database, and a reader through it.
async fn gated(url: &str) -> (TcpGate, PgUsageReader) {
    let address = url.rsplit_once('@').and_then(|(_, tail)| tail.split('/').next()).expect("an address").to_owned();
    let target = tokio::net::lookup_host(address).await.expect("resolve").next().expect("an address");
    let gate = TcpGate::new(target, GateMode::Forward).await;
    let reader = reader(&gate.url_of(url));
    (gate, reader)
}

#[tokio::test]
async fn a_database_that_is_gone_is_unavailable_and_then_works_again() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, reader) = gated(&url).await;
    let empty = query(december(), ReadFilter::default(), &[]);
    report(&reader, &org_view(A), &empty).await;
    gate.set(GateMode::Closed);
    assert_eq!(reader.report(&org_view(A), &empty).await.err(), Some(UsageReadError::Unavailable));
    gate.set(GateMode::Forward);
    report(&reader, &org_view(A), &empty).await;
}

#[tokio::test]
async fn a_connection_that_the_network_forgot_is_no_fault() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, reader) = gated(&url).await;
    let empty = query(december(), ReadFilter::default(), &[]);
    report(&reader, &org_view(A), &empty).await;
    // The connection goes back to the pool in a task.
    tokio::time::sleep(Duration::from_millis(300)).await;
    gate.drop_open_silently();
    // With no check of the connection, the read gets no answer at all.
    tokio::time::timeout(Duration::from_secs(10), report(&reader, &org_view(A), &empty))
        .await
        .expect("the read hangs on the forgotten connection");
}

#[tokio::test]
async fn a_connection_that_the_server_ended_is_no_fault() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let reader = reader(&url);
    let empty = query(december(), ReadFilter::default(), &[]);
    report(&reader, &org_view(A), &empty).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ended = scalar_i64(
        &db,
        "SELECT count(pg_terminate_backend(pid))::bigint AS n FROM pg_stat_activity \
         WHERE datname = current_database() AND application_name = 'paigasus-gateway-usage-read'",
    )
    .await;
    assert_eq!(ended, 1);
    report(&reader, &org_view(A), &empty).await;
}

#[tokio::test]
async fn an_idle_connection_is_not_used_again() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let reader = PgUsageReader::with_limits(options(&url), migrated(), Duration::from_secs(5), Duration::from_secs(1));
    let first = pool_text(&reader, "SELECT pg_backend_pid()::text").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(pool_text(&reader, "SELECT pg_backend_pid()::text").await, first);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_ne!(pool_text(&reader, "SELECT pg_backend_pid()::text").await, first);
}

#[tokio::test]
async fn a_dropped_read_gives_its_connection_back() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let reader = Arc::new(reader(&url));
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_hourly IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let reads: Vec<_> = (0..8)
        .map(|_| {
            let reader = Arc::clone(&reader);
            tokio::spawn(async move { reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[])).await })
        })
        .collect();
    wait_for_a_blocked_read(&db).await;
    for read in &reads {
        read.abort();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    // The server still runs the statements of the dropped reads, and no new session replaces them.
    let sessions = scalar_i64(&db, READ_SESSIONS).await;
    assert!(sessions <= 4, "{sessions} read sessions");
    lock.rollback().await.expect("rollback");
    let empty = query(december(), ReadFilter::default(), &[]);
    let view = org_view(A);
    let (a, b, c, d) = tokio::join!(reader.report(&view, &empty), reader.report(&view, &empty), reader.report(&view, &empty), reader.report(&view, &empty));
    assert!(a.is_ok() && b.is_ok() && c.is_ok() && d.is_ok());
}

/// The path drops with no reset while four statements run. No read waits with no end, and no read
/// keeps its place in the pool.
#[tokio::test]
async fn four_silent_reads_do_not_block_the_next_read() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let (gate, reader) = gated(&url).await;
    let reader = Arc::new(reader);
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_hourly IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let reads: Vec<_> = (0..4)
        .map(|_| {
            let reader = Arc::clone(&reader);
            tokio::spawn(async move { reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[])).await })
        })
        .collect();
    let waiting = "SELECT count(*)::bigint AS n FROM pg_stat_activity \
        WHERE datname = current_database() AND application_name = 'paigasus-gateway-usage-read' AND wait_event_type = 'Lock'";
    for _ in 0..100 {
        if scalar_i64(&db, waiting).await == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(scalar_i64(&db, waiting).await, 4, "four statements run");
    gate.drop_open_silently();
    lock.rollback().await.expect("rollback");
    for read in reads {
        let got = tokio::time::timeout(Duration::from_secs(12), read).await.expect("the read waits with no end").expect("the task");
        assert_eq!(got.err(), Some(UsageReadError::Unavailable));
    }
    // At once: the four connections are closed and hold no place.
    report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[])).await;
    // The server saw no close. It ends each session that stays in its transaction, and with it the
    // snapshot and the locks of that session.
    let in_transaction = "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE datname = current_database() \
        AND application_name = 'paigasus-gateway-usage-read' AND state = 'idle in transaction'";
    // The reads ended no later than 6 s after their statements, and the limit is 10 s.
    for _ in 0..60 {
        if scalar_i64(&db, in_transaction).await == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("{} sessions stay in a transaction", scalar_i64(&db, in_transaction).await);
}

const READER_SESSIONS: &str = "SELECT coalesce(string_agg(pid::text, ',' ORDER BY pid), '') AS v FROM pg_stat_activity \
    WHERE datname = current_database() AND application_name = 'paigasus-gateway-usage-read'";

/// Waits until `count` statements of the reader wait on a lock.
async fn wait_for_blocked_reads(db: &DatabaseConnection, count: i64) {
    let waiting = "SELECT count(*)::bigint AS n FROM pg_stat_activity \
        WHERE datname = current_database() AND application_name = 'paigasus-gateway-usage-read' AND wait_event_type = 'Lock'";
    for _ in 0..200 {
        if scalar_i64(db, waiting).await == count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{count} statements do not wait");
}

/// Each statement is inside the server limit, and the sum of them is not. The server stops the
/// read first, so the answer is "too slow" and the connections stay.
#[tokio::test]
async fn a_read_over_its_budget_is_too_slow_and_keeps_its_connection() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let sums = db.begin().await.expect("begin");
    sums.execute_unprepared("LOCK TABLE usage_hourly IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let names = db.begin().await.expect("begin");
    names.execute_unprepared("LOCK TABLE usage_label IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let reader = Arc::new(reader);
    let reads: Vec<_> = (0..4)
        .map(|_| {
            let reader = Arc::clone(&reader);
            tokio::spawn(async move { reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[Dimension::Team])).await })
        })
        .collect();
    wait_for_blocked_reads(&db, 4).await;
    let sessions = scalar_text(&db, READER_SESSIONS).await.expect("sessions");
    assert_eq!(sessions.split(',').count(), 4);
    tokio::time::sleep(Duration::from_millis(3500)).await;
    sums.rollback().await.expect("rollback");
    for read in reads {
        let got = tokio::time::timeout(Duration::from_secs(12), read).await.expect("an end").expect("the task");
        assert_eq!(got.err(), Some(UsageReadError::TooSlow));
    }
    names.rollback().await.expect("rollback");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(scalar_text(&db, READER_SESSIONS).await.as_deref(), Some(sessions.as_str()), "the same four sessions");
}

/// A caller can put a foreign organization in a PRN where a check is missing. The time of such a
/// read must not tell whether that organization lost records: with no proof, the losses are not
/// read. A lock stands for the time of that read.
#[tokio::test]
async fn a_view_with_no_proof_never_reads_the_losses() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_loss IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    for view in [team_view(B, team(A, 1)), project_view(B, project(A, 1))] {
        let report = reader.report(&view, &query(december(), ReadFilter::default(), &[])).await;
        assert_eq!(report.map(|r| r.losses), Ok(Losses::default()), "{:?}", view.scope());
        let page = reader.records(&view, &page_query(10, None)).await;
        assert_eq!(page.map(|p| p.losses), Ok(Losses::default()), "{:?}", view.scope());
    }
    lock.rollback().await.expect("rollback");
}

#[tokio::test]
async fn a_read_does_not_change_the_health() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let health = migrated();
    let reader = PgUsageReader::new(options(&url), Arc::clone(&health));
    assert!(health.up());
    execute(&db, "DROP TABLE usage_hourly").await;
    let got = reader.report(&org_view(A), &query(december(), ReadFilter::default(), &[])).await;
    assert_eq!(got.err(), Some(UsageReadError::Unavailable));
    assert!(health.up() && health.migrated(), "a read changed the health");
}

#[tokio::test]
async fn a_failed_read_logs_no_url_and_no_message() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    execute(&db, "DROP TABLE usage_hourly").await;
    let (logs, _guard) = capture_logs();
    let reader = reader(&url);
    let filter = ReadFilter {
        model_name: Some("canary-model".to_owned()),
        ..ReadFilter::default()
    };
    assert!(reader.report(&org_view(A), &query(december(), filter, &[])).await.is_err());
    let text = logs.text();
    assert!(text.contains("a read of the usage store failed") && text.contains("42P01"), "{text}");
    for secret in ["canary-model", "postgres://", "usage_hourly", "does not exist", &org(A).to_string()] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}

// ---- the report ----

#[tokio::test]
async fn isolation_report() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records = seed_two_tenants(&url).await;
    let all = query(december(), calls(CallsFilter::All), &ALL_DIMENSIONS);
    for (o, prefix, foreign) in [(A, "a-", "b-"), (B, "b-", "a-")] {
        type Select = Box<dyn Fn(&UsageRecord) -> bool>;
        let cases: [(UsageView, Select); 3] = [
            (org_view(o), Box::new(move |r| r.org_id == org(o))),
            (team_view(o, team(o, 1)), Box::new(move |r| r.org_id == org(o) && r.team_id == Some(team(o, 1)))),
            (project_view(o, project(o, 2)), Box::new(move |r| r.org_id == org(o) && r.project_id == Some(project(o, 2)))),
        ];
        for (view, select) in cases {
            let got = report(&reader, &view, &all).await;
            assert_eq!(got.totals, expected(&records, &select), "{view:?} {:?}", view.scope());
            assert_eq!(got.included_kinds, [UsageKind::Model, UsageKind::Judge]);
            let series: i64 = got.series.iter().map(|p| p.totals.requests).sum();
            assert_eq!(series, got.totals.requests);
            for breakdown in &got.breakdowns {
                let sum: i64 = breakdown.rows.iter().map(|r| r.totals.requests).sum();
                assert_eq!(sum, got.totals.requests, "{:?}", breakdown.dimension);
                for row in &breakdown.rows {
                    assert!(!row.name.starts_with(foreign) && !row.key_prefix.starts_with(foreign), "{row:?}");
                    assert!(!row.name.ends_with(if o == A { "-b" } else { "-a" }), "{row:?}");
                }
            }
            let ids = row_ids(&got, Dimension::Team);
            for other_org in [A, B].into_iter().filter(|x| *x != o) {
                for n in [1, 2] {
                    assert!(!ids.contains(&team(other_org, n).to_string()));
                }
            }
            let names: Vec<&str> = rows(&got, Dimension::ApiKey).iter().filter(|r| !r.id.is_empty()).map(|r| r.name.as_str()).collect();
            assert!(!names.is_empty() && names.iter().all(|n| n.starts_with(prefix)), "{names:?}");
        }
    }
    // The rows of a team hold only that team.
    let got = report(&reader, &team_view(A, team(A, 1)), &all).await;
    assert_eq!(row_ids(&got, Dimension::Team), [team(A, 1).to_string()]);
    assert_eq!(rows(&got, Dimension::Team)[0].name, "a-team-1");
    assert_eq!(row_ids(&got, Dimension::Project), [project(A, 1).to_string()]);
    assert_eq!(rows(&got, Dimension::Project)[0].name, "a-project-1");
}

#[tokio::test]
async fn a_team_with_a_foreign_organization_slot_is_empty() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let all = query(december(), calls(CallsFilter::All), &ALL_DIMENSIONS);
    for view in [team_view(B, team(A, 1)), project_view(B, project(A, 1))] {
        let got = report(&reader, &view, &all).await;
        assert_eq!(got.totals, Totals::default(), "{:?}", view.scope());
        assert!(got.breakdowns.iter().all(|b| b.rows.is_empty() && b.other.is_none()));
        // Organization B has losses. The team is not its team.
        assert_eq!(got.losses, Losses { some_missing: false, records: None });
    }
}

#[tokio::test]
async fn the_own_view_has_only_own_model_calls() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records = seed_two_tenants(&url).await;
    let own = |r: &UsageRecord| r.principal_prn == Some(person(A, 1));
    for filter in [CallsFilter::User, CallsFilter::All] {
        let got = report(&reader, &own_view(A, 1), &query(december(), calls(filter), &ALL_DIMENSIONS)).await;
        assert_eq!(got.totals, expected(&records, own));
        assert_eq!(got.totals.requests, 1);
        assert_eq!(got.included_kinds, [UsageKind::Model]);
        assert_eq!(got.excluded_system_requests, None);
        assert_eq!(row_ids(&got, Dimension::Principal), [person(A, 1)]);
        assert_eq!(rows(&got, Dimension::Principal)[0].name, "", "the gateway has no name of a person");
        assert_eq!(row_ids(&got, Dimension::ApiKey), [""]);
        assert_eq!(rows(&got, Dimension::ApiKey)[0].name, "");
    }
    let system = report(&reader, &own_view(A, 1), &query(december(), calls(CallsFilter::System), &ALL_DIMENSIONS)).await;
    assert_eq!(system.totals, Totals::default());
    assert!(system.included_kinds.is_empty());
}

#[tokio::test]
async fn a_filter_for_another_principal_is_empty_in_the_own_view() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    for filter in [
        ReadFilter {
            principal_prn: Some(person(A, 2)),
            ..ReadFilter::default()
        },
        ReadFilter {
            principal_prn: Some(service_account(A, 1)),
            ..ReadFilter::default()
        },
        ReadFilter {
            team_id: Some(team(A, 1)),
            ..ReadFilter::default()
        },
        ReadFilter {
            api_key_id: Some(api_key(A, 1)),
            ..ReadFilter::default()
        },
    ] {
        let got = report(&reader, &own_view(A, 1), &query(december(), filter, &ALL_DIMENSIONS)).await;
        assert_eq!(got.totals, Totals::default());
        assert!(got.breakdowns.iter().all(|b| b.rows.is_empty()));
    }
}

#[tokio::test]
async fn each_filter_of_a_report_selects() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records = seed_two_tenants(&url).await;
    type Select = Box<dyn Fn(&UsageRecord) -> bool>;
    let cases: Vec<(ReadFilter, Select)> = vec![
        (
            ReadFilter {
                team_id: Some(team(A, 1)),
                ..ReadFilter::default()
            },
            Box::new(|r| r.team_id == Some(team(A, 1))),
        ),
        (
            ReadFilter {
                project_id: Some(project(A, 2)),
                ..ReadFilter::default()
            },
            Box::new(|r| r.project_id == Some(project(A, 2))),
        ),
        (
            ReadFilter {
                api_key_id: Some(api_key(A, 2)),
                ..ReadFilter::default()
            },
            Box::new(|r| r.api_key_id == Some(api_key(A, 2))),
        ),
        (
            ReadFilter {
                principal_prn: Some(person(A, 2)),
                ..ReadFilter::default()
            },
            Box::new(|r| r.principal_prn == Some(person(A, 2))),
        ),
        (
            ReadFilter {
                model_name: Some("slow".to_owned()),
                ..ReadFilter::default()
            },
            Box::new(|r| r.model_name == "slow"),
        ),
    ];
    for (filter, select) in cases {
        let got = report(&reader, &org_view(A), &query(december(), filter.clone(), &[])).await;
        let want = expected(&records, |r| r.org_id == org(A) && r.kind == UsageKind::Model && select(r));
        assert!(want.requests > 0);
        assert_eq!(got.totals, want, "{:?}", filter.team_id);
    }
    // A filter for another team of a team view is empty.
    let filter = ReadFilter {
        team_id: Some(team(A, 2)),
        ..ReadFilter::default()
    };
    let got = report(&reader, &team_view(A, team(A, 1)), &query(december(), filter, &[])).await;
    assert_eq!(got.totals, Totals::default());
}

/// Model `n` of `count` has `count - n + 1` calls, each with a different cost.
fn many_models(count: u128) -> Vec<UsageRecord> {
    (1..=count)
        .flat_map(|n| (0..=count - n).map(move |call| with_model(tokens(record(A, n * 100 + call, TEN), 1000 + call as u64, Some("0.000007")), n, &format!("m{n}"))))
        .collect()
}

#[tokio::test]
async fn the_breakdown_and_other_sum_to_the_totals() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let mut records = many_models(12);
    records[0].outcome = UsageOutcome::Cancelled;
    records[0].usage_source = UsageSource::Estimated;
    let last = records.len() - 1;
    records[last] = with_model(record(A, 9999, TEN), 12, "m12");
    write(&url, &records).await;
    let got = report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[Dimension::Model])).await;
    assert_eq!(got.totals, expected(&records, |_| true));
    let numbers: Vec<u128> = (1..=10).collect();
    assert_eq!(row_ids(&got, Dimension::Model), model_ids(&numbers));
    for (n, row) in numbers.iter().zip(rows(&got, Dimension::Model)) {
        assert_eq!(row.totals, expected(&records, |r| r.model_id == Some(model(*n))), "model {n}");
        assert_eq!(row.name, format!("m{n}"));
    }
    let rest = expected(&records, |r| r.model_id == Some(model(11)) || r.model_id == Some(model(12)));
    assert_eq!(other(&got, Dimension::Model), Some(&rest));
}

#[tokio::test]
async fn other_is_absent_when_the_rows_are_complete() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &many_models(10)).await;
    let got = report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[Dimension::Model])).await;
    assert_eq!(rows(&got, Dimension::Model).len(), 10);
    assert_eq!(other(&got, Dimension::Model), None);
}

/// One call of model `n`, at `price` when there is one, the `call`-th of the model.
fn call(n: u128, call: u128, price: Option<&str>) -> UsageRecord {
    with_model(tokens(record(A, n * 100 + call, TEN), 1_000_000, price), n, &format!("m{n}"))
}

async fn model_order(records: &[UsageRecord], order: BreakdownOrder) -> Option<UsageReport> {
    let ((_pg, url, _db), reader) = database().await?;
    write(&url, records).await;
    let mut query = query(december(), ReadFilter::default(), &[Dimension::Model]);
    query.breakdown_order = order;
    Some(report(&reader, &org_view(A), &query).await)
}

#[tokio::test]
async fn equal_requests_have_a_stable_order() {
    let records = [call(3, 0, None), call(1, 0, None), call(2, 0, None)];
    let Some(got) = model_order(&records, BreakdownOrder::Requests).await else { return };
    assert_eq!(row_ids(&got, Dimension::Model), model_ids(&[1, 2, 3]));
}

#[tokio::test]
async fn the_order_by_cost_puts_the_expensive_model_first() {
    let mut records: Vec<UsageRecord> = (1..=11).flat_map(|n| [call(n, 0, Some("1")), call(n, 1, Some("1"))]).collect();
    records.push(call(12, 0, Some("1000")));
    let Some(got) = model_order(&records, BreakdownOrder::Cost).await else { return };
    assert_eq!(rows(&got, Dimension::Model)[0].id, model(12).to_string());
    let Some(got) = model_order(&records, BreakdownOrder::Requests).await else { return };
    assert!(!row_ids(&got, Dimension::Model).contains(&model(12).to_string()));
    assert_eq!(other(&got, Dimension::Model).and_then(|t| t.cost_usd.clone()).as_deref(), Some("1002"));
}

#[tokio::test]
async fn a_row_with_no_price_is_after_a_row_with_the_cost_zero() {
    let mut records: Vec<UsageRecord> = (0..5).map(|n| call(1, n, None)).collect();
    records.push(call(2, 0, Some("0")));
    let Some(got) = model_order(&records, BreakdownOrder::Cost).await else { return };
    assert_eq!(row_ids(&got, Dimension::Model), model_ids(&[2, 1]));
    assert_eq!(rows(&got, Dimension::Model)[0].totals.cost_usd.as_deref(), Some("0"));
    assert_eq!(rows(&got, Dimension::Model)[1].totals.cost_usd, None);
}

#[tokio::test]
async fn a_row_with_some_priced_requests_sorts_by_its_known_cost() {
    let records = [call(1, 0, Some("1")), call(2, 0, Some("5")), call(2, 1, None), call(2, 2, None), call(3, 0, Some("10"))];
    let Some(got) = model_order(&records, BreakdownOrder::Cost).await else { return };
    assert_eq!(row_ids(&got, Dimension::Model), model_ids(&[3, 2, 1]));
}

#[tokio::test]
async fn equal_costs_sort_by_requests_and_then_by_id() {
    let records = [call(2, 0, Some("2")), call(1, 0, Some("2")), call(3, 0, Some("1")), call(3, 1, Some("1"))];
    let Some(got) = model_order(&records, BreakdownOrder::Cost).await else { return };
    assert_eq!(row_ids(&got, Dimension::Model), model_ids(&[3, 1, 2]));
}

#[tokio::test]
async fn both_orders_have_the_same_totals() {
    let records = many_models(12);
    let Some(by_requests) = model_order(&records, BreakdownOrder::Requests).await else { return };
    let Some(by_cost) = model_order(&records, BreakdownOrder::Cost).await else { return };
    assert_eq!(by_requests.totals, expected(&records, |_| true));
    assert_eq!(by_cost.totals, by_requests.totals);
    for got in [by_requests, by_cost] {
        let listed: i64 = rows(&got, Dimension::Model).iter().map(|r| r.totals.requests).sum();
        assert_eq!(listed + other(&got, Dimension::Model).expect("other").requests, got.totals.requests);
    }
}

#[tokio::test]
async fn each_bucket_is_present_also_in_the_future() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[record(A, 1, TEN)]).await;
    let got = report(&reader, &org_view(A), &query(range("2031-01-01T00:00:00Z", "2031-01-02T00:00:00Z"), ReadFilter::default(), &[])).await;
    assert_eq!((got.bucket, got.series.len()), (Bucket::Hour, 24));
    assert!(got.series.iter().all(|p| p.totals == Totals::default()));
    // The range rounds to whole hours.
    let got = report(&reader, &org_view(A), &query(range("2026-12-05T10:30:00Z", "2026-12-05T11:30:00Z"), ReadFilter::default(), &[])).await;
    let starts: Vec<_> = got.series.iter().map(|p| (p.start, p.totals.requests)).collect();
    assert_eq!(starts, [(at("2026-12-05T10:00:00Z"), 1), (at("2026-12-05T11:00:00Z"), 0)]);
}

#[tokio::test]
async fn a_day_bucket_is_a_utc_day() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let midnight = TEN + 14 * 3600;
    write(&url, &[record(A, 1, midnight - 1), record(A, 2, midnight), record(A, 3, midnight + 1)]).await;
    let got = report(&reader, &org_view(A), &query(range("2026-12-05T00:00:00Z", "2026-12-09T00:00:00Z"), ReadFilter::default(), &[])).await;
    assert_eq!(got.bucket, Bucket::Day);
    let days: Vec<_> = got.series.iter().map(|p| (p.start, p.totals.requests)).collect();
    assert_eq!(
        days,
        [
            (at("2026-12-05T00:00:00Z"), 1),
            (at("2026-12-06T00:00:00Z"), 2),
            (at("2026-12-07T00:00:00Z"), 0),
            (at("2026-12-08T00:00:00Z"), 0),
        ]
    );
}

#[tokio::test]
async fn no_price_gives_no_cost() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[tokens(record(A, 1, TEN), 5, None), tokens(record(B, 1, TEN), 5, Some("0"))]).await;
    let all = query(december(), ReadFilter::default(), &[]);
    let got = report(&reader, &org_view(A), &all).await;
    assert_eq!((got.totals.cost_usd, got.totals.estimated_cost_usd, got.totals.no_price_requests), (None, None, 1));
    let got = report(&reader, &org_view(B), &all).await;
    assert_eq!(got.totals.cost_usd.as_deref(), Some("0"));
    assert_eq!(got.totals.estimated_cost_usd.as_deref(), Some("0"));
}

#[tokio::test]
async fn a_sum_over_i64_is_clamped() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[tokens(record(A, 1, TEN), u64::MAX, None), tokens(record(A, 2, TEN), u64::MAX, None)]).await;
    let got = report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[Dimension::Model])).await;
    assert_eq!(got.totals.input_tokens, i64::MAX);
    assert_eq!(rows(&got, Dimension::Model)[0].totals.input_tokens, i64::MAX);
}

#[tokio::test]
async fn an_unknown_model_has_an_empty_id_and_a_judge_model_keeps_its_name() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let unknown = UsageRecord {
        model_id: None,
        model_name: "invented".to_owned(),
        ..record(A, 1, TEN)
    };
    write(&url, &[unknown, of_judge(A, 1, record(A, 2, TEN))]).await;
    let got = report(&reader, &org_view(A), &query(december(), calls(CallsFilter::All), &[Dimension::Model])).await;
    let models: Vec<_> = rows(&got, Dimension::Model).iter().map(|r| (r.id.as_str(), r.name.as_str())).collect();
    assert_eq!(models, [("", ""), ("", "judge-a")]);
}

#[tokio::test]
async fn system_calls_are_counted_when_they_are_left_out() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    for (view, calls_filter, want) in [
        (org_view(A), CallsFilter::User, Some(2)),
        (team_view(A, team(A, 1)), CallsFilter::User, Some(1)),
        (org_view(A), CallsFilter::System, None),
        (org_view(A), CallsFilter::All, None),
        (own_view(A, 1), CallsFilter::User, None),
    ] {
        let got = report(&reader, &view, &query(december(), calls(calls_filter), &[])).await;
        assert_eq!(got.excluded_system_requests, want, "{:?} {calls_filter:?}", view.scope());
    }
}

#[tokio::test]
async fn losses_have_a_number_only_at_the_organization() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let losses = async |view: UsageView, range: ReadRange| report(&reader, &view, &query(range, ReadFilter::default(), &[])).await.losses;
    let number = i64::try_from(lost(A)).expect("small");
    assert_eq!(
        losses(org_view(A), december()).await,
        Losses {
            some_missing: true,
            records: Some(number)
        }
    );
    let unnumbered = Losses { some_missing: true, records: None };
    assert_eq!(losses(team_view(A, team(A, 1)), december()).await, unnumbered);
    assert_eq!(losses(project_view(A, project(A, 2)), december()).await, unnumbered);
    assert_eq!(losses(own_view(A, 1), december()).await, unnumbered);
    let later = range("2026-12-06T00:00:00Z", "2026-12-07T00:00:00Z");
    assert_eq!(
        losses(org_view(A), later).await,
        Losses {
            some_missing: false,
            records: Some(0)
        }
    );
    assert_eq!(losses(team_view(A, team(A, 1)), later).await, Losses { some_missing: false, records: None });
}

/// SMA-1173: `system_shed` is a loss of a judge record only. It does not count in a view that
/// reads no system call, so a member does not read that requests are missing.
#[tokio::test]
async fn a_shed_judge_record_is_no_loss_of_a_user_view() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &tenant(A)).await;
    let loss = async |batch: u128, reason: &'static str, count: u64| {
        let loss = UsageLoss {
            org_id: org(A),
            hour: time(TEN),
            reason,
            count,
        };
        writer(&url).write_losses(Uuid::from_u128(batch), &[loss]).await.expect("write the loss");
    };
    let losses = async |view: UsageView, choice: CallsFilter| {
        let report = report(&reader, &view, &query(december(), calls(choice), &[])).await;
        let records = RecordsQuery {
            filter: calls(choice),
            ..page_query(10, None)
        };
        let page = page(&reader, &view, &records).await;
        assert_eq!(report.losses, page.losses, "{choice:?}");
        report.losses
    };
    let some = |records: Option<u64>| Losses {
        some_missing: true,
        records: records.map(|n| i64::try_from(n).expect("small")),
    };
    let none = |records: Option<i64>| Losses { some_missing: false, records };

    loss(0x5ed, "system_shed", 5).await;
    assert_eq!(losses(org_view(A), CallsFilter::User).await, none(Some(0)));
    assert_eq!(losses(team_view(A, team(A, 1)), CallsFilter::User).await, none(None));
    for choice in [CallsFilter::User, CallsFilter::All, CallsFilter::System] {
        assert_eq!(losses(own_view(A, 1), choice).await, none(None), "{choice:?}");
    }
    assert_eq!(losses(org_view(A), CallsFilter::System).await, some(Some(5)));
    assert_eq!(losses(org_view(A), CallsFilter::All).await, some(Some(5)));

    // The control: each other reason counts in each view, also when it lost judge records.
    loss(0x9f, "queue_full", 3).await;
    assert_eq!(losses(org_view(A), CallsFilter::User).await, some(Some(3)));
    assert_eq!(losses(own_view(A, 1), CallsFilter::User).await, some(None));
    assert_eq!(losses(org_view(A), CallsFilter::System).await, some(Some(8)));
    assert_eq!(losses(org_view(A), CallsFilter::All).await, some(Some(8)));
}

/// A call that found no route, with the model name that the client sent.
fn unrouted(n: u128, name: &str) -> UsageRecord {
    UsageRecord {
        model_id: None,
        model_name: name.to_owned(),
        outcome: UsageOutcome::Refused,
        ..record(A, n, TEN)
    }
}

/// The views of the team and the project 9 of organization `o`.
fn views_of_node_9(o: u128) -> [UsageView; 2] {
    [team_view(o, team(A, 9)), project_view(o, project(A, 9))]
}

async fn losses_of(reader: &PgUsageReader, view: &UsageView) -> (bool, bool) {
    let report = report(reader, view, &query(december(), ReadFilter::default(), &[])).await;
    let page = page(reader, view, &page_query(10, None)).await;
    (report.losses.some_missing, page.losses.some_missing)
}

/// The team lost each of its records, so no row names it. IAM is the only proof.
#[tokio::test]
async fn a_verified_scope_shows_a_loss_with_no_stored_row() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    for scope in [UsageScope::Team { org: org(A), team: team(A, 9) }, UsageScope::Project { org: org(A), project: project(A, 9) }] {
        assert_eq!(losses_of(&reader, &UsageView::after_verified_read_usage(scope)).await, (true, true), "{scope:?}");
        // What remains: with no proof and no stored row there is no bit.
        assert_eq!(losses_of(&reader, &UsageView::after_read_usage(scope, org(A)).expect("a view")).await, (false, false), "{scope:?}");
    }
}

fn of_node_9() -> UsageRecord {
    UsageRecord {
        team_id: Some(team(A, 9)),
        project_id: Some(project(A, 9)),
        ..record(A, 90, TEN)
    }
}

/// A stored call with no name makes no label.
#[tokio::test]
async fn a_stored_record_with_no_name_proves_the_node_of_a_loss() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    write(&url, &[of_node_9()]).await;
    execute(&db, "DELETE FROM usage_hourly WHERE team_id IS NOT NULL").await;
    for view in views_of_node_9(A) {
        assert_eq!(losses_of(&reader, &view).await, (true, true), "{:?}", view.scope());
    }
    // Organization B has losses too, and learns nothing about the node of A.
    for view in views_of_node_9(B) {
        assert_eq!(losses_of(&reader, &view).await, (false, false), "{:?}", view.scope());
    }
}

/// The hourly sums stay longer than the single records.
#[tokio::test]
async fn an_hourly_row_proves_the_node_of_a_loss() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    write(&url, &[of_node_9()]).await;
    execute(&db, "DELETE FROM usage_record").await;
    for view in views_of_node_9(A) {
        assert_eq!(losses_of(&reader, &view).await, (true, true), "{:?}", view.scope());
    }
    for view in views_of_node_9(B) {
        assert_eq!(losses_of(&reader, &view).await, (false, false), "{:?}", view.scope());
    }
}

fn model_filter(name: &str) -> ReadFilter {
    ReadFilter {
        model_name: Some(name.to_owned()),
        ..calls(CallsFilter::All)
    }
}

async fn filtered(reader: &PgUsageReader, filter: ReadFilter) -> (Result<i64, UsageReadError>, usize) {
    let report = reader.report(&org_view(A), &query(december(), filter.clone(), &[])).await;
    let page = page(reader, &org_view(A), &RecordsQuery { filter, ..page_query(200, None) }).await;
    (report.map(|r| r.totals.requests), page.records.len())
}

/// The hourly sums have no name of a call with no route. A report must not answer 0.
#[tokio::test]
async fn a_name_that_only_records_hold_is_no_silent_zero() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let mut records: Vec<UsageRecord> = (1..=37).map(|n| unrouted(n, "gpt-5o")).collect();
    records.push(of_key(A, 1, record(A, 100, TEN)));
    write(&url, &records).await;
    assert_eq!(filtered(&reader, model_filter("gpt-5o")).await, (Err(UsageReadError::FilterNotPossible), 37));
    assert_eq!(filtered(&reader, model_filter("never-sent")).await, (Ok(0), 0));
    assert_eq!(filtered(&reader, model_filter("fast")).await, (Ok(1), 1));
    // The name is in the organization, but no call of the team has it.
    let of_team = ReadFilter {
        team_id: Some(team(A, 1)),
        ..model_filter("gpt-5o")
    };
    assert_eq!(filtered(&reader, of_team).await, (Ok(0), 0));
}

/// An empty model name is the bucket of the calls with no route. The breakdown gives that value.
#[tokio::test]
async fn the_unknown_model_bucket_is_the_same_in_both_reads() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[unrouted(1, "gpt-5o"), unrouted(2, "other"), of_judge(A, 1, record(A, 3, TEN)), record(A, 4, TEN)]).await;
    assert_eq!(filtered(&reader, model_filter("")).await, (Ok(2), 2));
}

/// A refused call can name a model that other calls used. The report counts the routed calls only.
/// The record list has both. This is the documented difference.
#[tokio::test]
async fn a_routed_name_counts_only_routed_calls_in_a_report() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[record(A, 1, TEN), unrouted(2, "fast")]).await;
    assert_eq!(filtered(&reader, model_filter("fast")).await, (Ok(1), 2));
}

#[tokio::test]
async fn a_nul_character_is_invalid_input_and_no_store_fault() {
    let Some(((_pg, _url, _db), reader)) = database().await else { return };
    let (logs, _guard) = capture_logs();
    let bad = "a\0b";
    let invalid = Some(UsageReadError::InvalidInput);
    for filter in [
        ReadFilter {
            model_name: Some(bad.to_owned()),
            ..ReadFilter::default()
        },
        ReadFilter {
            principal_prn: Some(bad.to_owned()),
            ..ReadFilter::default()
        },
    ] {
        assert_eq!(reader.report(&org_view(A), &query(december(), filter.clone(), &[])).await.err(), invalid);
        assert_eq!(reader.records(&org_view(A), &RecordsQuery { filter, ..page_query(10, None) }).await.err(), invalid);
    }
    let own = UsageView::after_read_own_usage(org(A), bad.to_owned());
    assert_eq!(reader.report(&own, &query(december(), ReadFilter::default(), &[])).await.err(), invalid);
    let facets = FacetsQuery {
        range: december(),
        calls: CallsFilter::User,
    };
    assert_eq!(reader.facets(&own, &facets).await.err(), invalid);
    assert_eq!(reader.records(&own, &page_query(10, None)).await.err(), invalid);
    assert_eq!(reader.record(&own, v7(time(TEN), 1)).await.err(), invalid);
    assert!(!logs.text().contains("a read of the usage store failed"), "{}", logs.text());
}

/// A database that cannot hold a character of a filter refuses it with SQLSTATE class 22.
#[tokio::test]
async fn a_value_that_the_database_refuses_is_invalid_input() {
    // Its own server: the test makes a database, which the shared server does not permit.
    let Some((_pg, url)) = usage_pg::own_empty_postgres().await else { return };
    let db = usage_pg::connect(&url).await;
    let name = "latin";
    execute(&db, &format!("CREATE DATABASE {name} TEMPLATE template0 ENCODING 'LATIN1' LC_COLLATE 'C' LC_CTYPE 'C'")).await;
    let (server, _) = url.rsplit_once('/').expect("a database URL");
    let latin = format!("{server}/{name}");
    Migrator::up(&usage_pg::connect(&latin).await, None).await.expect("migrate");
    let (logs, _guard) = capture_logs();
    let got = reader(&latin).report(&org_view(A), &query(december(), model_filter("\u{20AC}"), &[])).await;
    assert_eq!(got.err(), Some(UsageReadError::InvalidInput));
    assert!(!logs.text().contains("a read of the usage store failed"), "{}", logs.text());
}

/// The last proof reads each hourly row of the organization. A slow one shows no loss, and the
/// page still comes. A lock stands for the slow read.
#[tokio::test]
async fn a_slow_proof_of_a_loss_does_not_fail_the_read() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let view = team_view(A, team(A, 9));
    for table in ["usage_hourly", "usage_record"] {
        let lock = db.begin().await.expect("begin");
        lock.execute_unprepared(&format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE")).await.expect("lock");
        // Each read does not need the locked table for its own rows.
        let losses = if table == "usage_hourly" {
            reader.records(&view, &page_query(10, None)).await.map(|page| page.losses)
        } else {
            reader.report(&view, &query(december(), ReadFilter::default(), &[Dimension::Team])).await.map(|report| report.losses)
        };
        assert_eq!(losses, Ok(Losses { some_missing: false, records: None }), "{table}");
        lock.rollback().await.expect("rollback");
    }
}

/// The check of the model filter reads the records. A slow check gives the zero of the sums.
#[tokio::test]
async fn a_slow_check_of_the_model_filter_gives_zero() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    write(&url, &[unrouted(1, "gpt-5o")]).await;
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_record IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let got = reader.report(&org_view(A), &query(december(), model_filter("gpt-5o"), &[])).await;
    assert_eq!(got.map(|report| report.totals.requests), Ok(0));
    lock.rollback().await.expect("rollback");
}

#[tokio::test]
async fn a_range_without_a_partition_is_empty() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[record(A, 1, TEN)]).await;
    let old = range("2020-01-01T00:00:00Z", "2020-02-01T00:00:00Z");
    let got = report(&reader, &org_view(A), &query(old, ReadFilter::default(), &ALL_DIMENSIONS)).await;
    assert_eq!((got.totals, got.series.len()), (Totals::default(), 31));
    // A row of a month with no partition is in the default partition, and the report reads it.
    let got = report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[])).await;
    assert_eq!(got.totals.requests, 1);
}

#[tokio::test]
async fn one_snapshot() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let lock = db.begin().await.expect("begin");
    lock.execute_unprepared("LOCK TABLE usage_label IN ACCESS EXCLUSIVE MODE").await.expect("lock");
    let reader = Arc::new(reader);
    let task = {
        let reader = Arc::clone(&reader);
        tokio::spawn(async move { report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &[Dimension::Team, Dimension::Model])).await })
    };
    wait_for_a_blocked_read(&db).await;
    lock.execute_unprepared(&format!("UPDATE usage_loss SET records = records + 100 WHERE org_id = '{}'", org(A)))
        .await
        .expect("a later loss");
    lock.execute_unprepared(&format!("UPDATE usage_hourly SET requests = requests + 100 WHERE org_id = '{}'", org(A)))
        .await
        .expect("a later write");
    lock.commit().await.expect("commit");
    let got = task.await.expect("the report");
    assert_eq!(got.losses.records, Some(i64::try_from(lost(A)).expect("small")), "the losses are of a later snapshot");
    assert_eq!(got.totals.requests, 5);
    let teams: i64 = rows(&got, Dimension::Team).iter().map(|r| r.totals.requests).sum();
    assert_eq!(teams, got.totals.requests);
}

#[tokio::test]
async fn hostile_filter_values_are_data() {
    let Some(((_pg, url, db), reader)) = database().await else { return };
    let long = "x".repeat(128);
    let names = ["' OR 1=1 --", "%", "_", long.as_str()];
    let records: Vec<UsageRecord> = (1..).zip(names).map(|(n, name)| with_model(record(A, n, TEN), n, name)).collect();
    write(&url, &records).await;
    for name in names {
        let filter = ReadFilter {
            model_name: Some(name.to_owned()),
            ..ReadFilter::default()
        };
        let got = report(&reader, &org_view(A), &query(december(), filter, &[])).await;
        assert_eq!(got.totals.requests, 1, "{name}");
    }
    let filter = ReadFilter {
        principal_prn: Some("x'; DROP TABLE usage_hourly; --".to_owned()),
        ..ReadFilter::default()
    };
    assert_eq!(report(&reader, &org_view(A), &query(december(), filter, &[])).await.totals.requests, 0);
    assert_eq!(scalar_i64(&db, "SELECT count(*)::bigint AS n FROM usage_hourly").await, 4);
}

#[tokio::test]
async fn a_name_with_hidden_characters_is_returned_unchanged() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let name = "a\u{202E}b\u{200B}c\nd";
    let mut hidden = of_key(A, 1, record(A, 1, TEN));
    hidden.team_name = Some(name.to_owned());
    hidden.principal_name = Some(name.to_owned());
    write(&url, &[hidden]).await;
    let got = report(&reader, &org_view(A), &query(december(), ReadFilter::default(), &ALL_DIMENSIONS)).await;
    assert_eq!(rows(&got, Dimension::Team)[0].name, name);
    assert_eq!(rows(&got, Dimension::ApiKey)[0].name, name);
    assert_eq!(rows(&got, Dimension::ApiKey)[0].key_prefix, "a-key-1");
    assert_eq!(rows(&got, Dimension::Principal)[0].name, name);
}

// ---- the facets ----

async fn facets(reader: &PgUsageReader, view: &UsageView, calls: CallsFilter) -> Facets {
    reader.facets(view, &FacetsQuery { range: december(), calls }).await.expect("facets")
}

fn facet(id: &str, name: &str, key_prefix: &str) -> Facet {
    Facet {
        id: id.to_owned(),
        name: name.to_owned(),
        key_prefix: key_prefix.to_owned(),
    }
}

#[tokio::test]
async fn isolation_facets() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let key = |o: u128, n: u128, p: &str| facet(&api_key(o, n).to_string(), &format!("{p}-account-{n}"), &format!("{p}-key-{n}"));
    for (o, p) in [(A, "a"), (B, "b")] {
        let got = facets(&reader, &org_view(o), CallsFilter::All).await;
        assert_eq!(got.included_kinds, [UsageKind::Model, UsageKind::Judge]);
        // By requests, then by id and name.
        let models: Vec<&str> = got.models.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(models, ["fast".to_owned(), format!("judge-{o:x}"), "slow".to_owned()]);
        assert_eq!(got.models[1].id, "");
        assert_eq!(got.api_keys, [key(o, 1, p), key(o, 2, p)]);
        assert_eq!(
            got.teams,
            [facet(&team(o, 1).to_string(), &format!("{p}-team-1"), ""), facet(&team(o, 2).to_string(), &format!("{p}-team-2"), "")]
        );
        assert_eq!(
            got.projects,
            [
                facet(&project(o, 1).to_string(), &format!("{p}-project-1"), ""),
                facet(&project(o, 2).to_string(), &format!("{p}-project-2"), "")
            ]
        );

        let got = facets(&reader, &team_view(o, team(o, 2)), CallsFilter::All).await;
        assert_eq!(got.api_keys, [key(o, 2, p)]);
        assert_eq!(got.teams, [facet(&team(o, 2).to_string(), &format!("{p}-team-2"), "")]);
        assert_eq!(got.projects, [facet(&project(o, 2).to_string(), &format!("{p}-project-2"), "")]);
        let got = facets(&reader, &project_view(o, project(o, 1)), CallsFilter::All).await;
        assert_eq!(got.api_keys, [key(o, 1, p)]);
        assert_eq!(got.teams, [facet(&team(o, 1).to_string(), &format!("{p}-team-1"), "")]);
    }
    // A foreign organization slot reads nothing.
    let got = facets(&reader, &team_view(B, team(A, 1)), CallsFilter::All).await;
    assert!(got.models.is_empty() && got.api_keys.is_empty() && got.teams.is_empty() && got.projects.is_empty());
}

#[tokio::test]
async fn facets_have_at_most_200_entries() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records: Vec<UsageRecord> = (1..=201).map(|n| with_model(record(A, n, TEN), n, &format!("m{n}"))).collect();
    write(&url, &records).await;
    let got = facets(&reader, &org_view(A), CallsFilter::User).await;
    assert_eq!(got.models.len(), 200);
    // The model with the largest id is the one that the limit leaves out.
    assert!(!got.models.iter().any(|f| f.id == model(201).to_string()));
}

#[tokio::test]
async fn the_own_view_lists_no_key_of_another_principal() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let got = facets(&reader, &own_view(A, 2), CallsFilter::All).await;
    assert!(got.api_keys.is_empty() && got.teams.is_empty() && got.projects.is_empty(), "{got:?}");
    assert_eq!(got.models, [facet(&model(2).to_string(), "slow", "")]);
    assert_eq!(got.included_kinds, [UsageKind::Model]);
}

#[tokio::test]
async fn facets_follow_the_calls_filter() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    seed_two_tenants(&url).await;
    let got = facets(&reader, &org_view(A), CallsFilter::System).await;
    assert_eq!(got.models, [facet("", "judge-a", "")]);
    assert!(got.api_keys.is_empty());
    let got = facets(&reader, &org_view(A), CallsFilter::User).await;
    assert!(got.models.iter().all(|f| !f.id.is_empty()), "{got:?}");
    let got = facets(&reader, &own_view(A, 1), CallsFilter::System).await;
    assert!(got.models.is_empty() && got.included_kinds.is_empty());
}

#[tokio::test]
async fn facets_round_the_range_to_whole_hours() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    write(&url, &[record(A, 1, TEN)]).await;
    let query = FacetsQuery {
        range: range("2026-12-05T10:30:00Z", "2026-12-05T10:45:00Z"),
        calls: CallsFilter::User,
    };
    let got = reader.facets(&org_view(A), &query).await.expect("facets");
    assert_eq!(got.models, [facet(&model(1).to_string(), "fast", "")]);
}

// ---- the records ----

fn page_query(page_size: u32, before: Option<RecordKey>) -> RecordsQuery {
    RecordsQuery {
        range: december(),
        filter: calls(CallsFilter::All),
        outcome: None,
        only_no_price: false,
        only_estimated: false,
        request_id: None,
        page_size,
        before,
    }
}

async fn page(reader: &PgUsageReader, view: &UsageView, query: &RecordsQuery) -> RecordPage {
    reader.records(view, query).await.expect("records")
}

fn ids(records: &[StoredRecord]) -> Vec<Uuid> {
    records.iter().map(|r| r.id).collect()
}

/// The ids of the records that `select` keeps, newest first.
fn newest_first(records: &[UsageRecord], select: impl Fn(&UsageRecord) -> bool) -> Vec<Uuid> {
    let mut kept: Vec<&UsageRecord> = records.iter().filter(|r| select(r)).collect();
    kept.sort_by_key(|r| (r.occurred_at, r.id));
    kept.iter().rev().map(|r| r.id).collect()
}

#[tokio::test]
async fn isolation_records() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records = seed_two_tenants(&url).await;
    type Select = Box<dyn Fn(&UsageRecord) -> bool>;
    for (o, p) in [(A, "a"), (B, "b")] {
        let cases: [(UsageView, Select); 4] = [
            (org_view(o), Box::new(move |r| r.org_id == org(o))),
            (team_view(o, team(o, 1)), Box::new(move |r| r.org_id == org(o) && r.team_id == Some(team(o, 1)))),
            (project_view(o, project(o, 2)), Box::new(move |r| r.org_id == org(o) && r.project_id == Some(project(o, 2)))),
            (own_view(o, 1), Box::new(move |r| r.principal_prn == Some(person(o, 1)))),
        ];
        for (view, select) in cases {
            let got = page(&reader, &view, &page_query(200, None)).await;
            let want = newest_first(&records, &select);
            assert!(!want.is_empty());
            assert_eq!(ids(&got.records), want, "{:?}", view.scope());
            for record in &got.records {
                assert_eq!(record.org_id, org(o));
                for name in [&record.team_name, &record.project_name, &record.principal_name, &record.key_prefix].into_iter().flatten() {
                    assert!(name.starts_with(&format!("{p}-")), "{name}");
                }
            }
        }
    }
    for view in [team_view(B, team(A, 1)), project_view(B, project(A, 1))] {
        let got = page(&reader, &view, &page_query(200, None)).await;
        assert!(got.records.is_empty() && got.next.is_none());
        assert_eq!(got.losses, Losses { some_missing: false, records: None });
    }
    let org_page = page(&reader, &org_view(A), &page_query(200, None)).await;
    assert_eq!(org_page.losses, Losses { some_missing: true, records: Some(3) });
    assert_eq!(org_page.included_kinds, [UsageKind::Model, UsageKind::Judge]);
}

#[tokio::test]
async fn isolation_record() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records = seed_two_tenants(&url).await;
    let id = |o: u128, n: usize| tenant(o)[n].id;
    // Index 0: team 1 and account 1. 2: team 2. 3: person 1. 4: person 2. 5: the judge of team 1.
    for n in 0..records.len() / 2 {
        let got = reader.record(&org_view(A), id(A, n)).await.expect("read").expect("a record of the organization");
        assert_eq!(got.id, id(A, n));
    }
    for (view, hidden) in [
        (org_view(A), id(B, 0)),
        (org_view(B), id(A, 0)),
        (team_view(A, team(A, 1)), id(A, 2)),
        (team_view(B, team(A, 1)), id(A, 0)),
        (project_view(A, project(A, 2)), id(A, 0)),
        (project_view(B, project(A, 1)), id(A, 0)),
        (own_view(A, 1), id(A, 4)),
        (own_view(A, 1), id(A, 0)),
        (own_view(A, 1), id(A, 5)),
        (own_view(B, 1), id(A, 3)),
        (org_view(A), v7(time(TEN), 0xdead)),
    ] {
        assert_eq!(reader.record(&view, hidden).await.expect("read"), None, "{:?} {hidden}", view.scope());
    }
    assert!(reader.record(&team_view(A, team(A, 1)), id(A, 0)).await.expect("read").is_some());
    assert!(reader.record(&own_view(A, 1), id(A, 3)).await.expect("read").is_some());
}

#[tokio::test]
async fn each_column_of_a_record_is_read() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let prices = Prices {
        input: Some(parse_price("2.5").expect("a price")),
        output: Some(parse_price("0.000001").expect("a price")),
        cache_read: Some(parse_price("0").expect("a price")),
        cache_write: None,
    };
    let tokens = paigasus_gateway::domain::usage::TokenCounts {
        input: Some(1_000_000),
        output: Some(3),
        cache_read: Some(7),
        cache_write: None,
    };
    let (cost_usd, cost_status) = paigasus_gateway::domain::usage_cost::cost_of(&tokens, &prices);
    let written = UsageRecord {
        parent_id: Some(Uuid::from_u128(5)),
        endpoint: "messages",
        stream: true,
        model_credential_id: Some(Uuid::from_u128(6)),
        credential_generation: Some(4),
        vendor_model: Some("vendor".to_owned()),
        outcome: UsageOutcome::UpstreamError,
        http_status: Some(502),
        error_code: Some("upstream-error"),
        usage_source: UsageSource::Estimated,
        usage_asked: true,
        tokens,
        prices,
        cost_usd,
        cost_status,
        duration_ms: 42,
        first_byte_ms: Some(9),
        request_id: Some(Uuid::from_u128(8)),
        correlation_id: Some(Uuid::from_u128(9)),
        ..of_key(A, 1, record(A, 1, TEN))
    };
    write(&url, std::slice::from_ref(&written)).await;
    let got = reader.record(&org_view(A), written.id).await.expect("read").expect("the record");
    let want = StoredRecord {
        id: written.id,
        occurred_at: at("2026-12-05T10:00:00Z"),
        kind: UsageKind::Model,
        parent_id: Some(Uuid::from_u128(5)),
        org_id: org(A),
        team_id: Some(team(A, 1)),
        project_id: Some(project(A, 1)),
        principal_prn: Some(service_account(A, 1)),
        api_key_id: Some(api_key(A, 1)),
        endpoint: "messages".to_owned(),
        stream: true,
        model_name: "fast".to_owned(),
        model_id: Some(model(1)),
        model_credential_id: Some(Uuid::from_u128(6)),
        credential_generation: Some(4),
        provider: Some("openai".to_owned()),
        vendor_model: Some("vendor".to_owned()),
        outcome: UsageOutcome::UpstreamError,
        http_status: Some(502),
        error_code: Some("upstream-error".to_owned()),
        usage_source: UsageSource::Estimated,
        usage_asked: true,
        input_tokens: Some(1_000_000),
        output_tokens: Some(3),
        cache_read_tokens: Some(7),
        cache_write_tokens: None,
        price_input: Some("2.5".to_owned()),
        price_output: Some("0.000001".to_owned()),
        price_cache_read: Some("0".to_owned()),
        price_cache_write: None,
        cost_usd: cost_usd.map(|c| c.to_string()),
        cost_status: CostStatus::Priced,
        duration_ms: 42,
        first_byte_ms: Some(9),
        request_id: Some(Uuid::from_u128(8)),
        correlation_id: Some(Uuid::from_u128(9)),
        team_name: Some("a-team-1".to_owned()),
        project_name: Some("a-project-1".to_owned()),
        principal_name: Some("a-account-1".to_owned()),
        key_prefix: Some("a-key-1".to_owned()),
    };
    assert!(got == want, "a field differs: {:?}", (got.price_input, got.price_output, got.price_cache_read, got.cost_usd));
}

#[tokio::test]
async fn a_missing_token_count_is_absent_and_not_zero() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let written = record(A, 1, TEN);
    write(&url, std::slice::from_ref(&written)).await;
    let got = reader.record(&org_view(A), written.id).await.expect("read").expect("the record");
    assert_eq!((got.input_tokens, got.output_tokens, got.cost_usd.as_deref(), got.price_input.as_deref()), (None, None, None, None));
    assert_eq!(got.cost_status, CostStatus::NoTokens);
    assert_eq!((got.team_name, got.principal_name, got.key_prefix), (None, None, None));
}

/// Reads all pages of `size` records.
async fn all_pages(reader: &PgUsageReader, view: &UsageView, size: u32) -> (Vec<Uuid>, usize) {
    let (mut got, mut before, mut pages) = (Vec::new(), None, 0);
    loop {
        let next = page(reader, view, &page_query(size, before)).await;
        got.extend(ids(&next.records));
        pages += 1;
        match next.next {
            Some(key) => before = Some(key),
            None => return (got, pages),
        }
        assert!(pages < 100, "the pages do not end");
    }
}

#[tokio::test]
async fn pages_with_equal_times_lose_no_record() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records: Vec<UsageRecord> = (1..=30).map(|n| record(A, n, TEN)).collect();
    write(&url, &records).await;
    let (got, pages) = all_pages(&reader, &org_view(A), 7).await;
    assert_eq!(got, newest_first(&records, |_| true));
    assert_eq!(pages, 5);
}

#[tokio::test]
async fn the_last_page_has_no_next_key() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records: Vec<UsageRecord> = (1..=14).map(|n| record(A, n, TEN + n as u64)).collect();
    write(&url, &records).await;
    let (got, pages) = all_pages(&reader, &org_view(A), 7).await;
    assert_eq!((got.len(), pages), (14, 2));
    let first = page(&reader, &org_view(A), &page_query(7, None)).await;
    let last = first.records.last().expect("a record");
    assert_eq!(
        first.next,
        Some(RecordKey {
            occurred_at: last.occurred_at,
            id: last.id
        })
    );
}

#[tokio::test]
async fn new_records_between_pages_do_not_move_the_page() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let records: Vec<UsageRecord> = (1..=10).map(|n| record(A, n, TEN + n as u64)).collect();
    write(&url, &records).await;
    let all = newest_first(&records, |_| true);
    let first = page(&reader, &org_view(A), &page_query(4, None)).await;
    write(&url, &[record(A, 100, TEN + 100), record(A, 101, TEN + 101)]).await;
    let second = page(&reader, &org_view(A), &page_query(4, first.next)).await;
    assert_eq!(ids(&second.records), all[4..8]);
}

#[tokio::test]
async fn each_filter_selects() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let mut records = seed_two_tenants(&url).await;
    let requested = UsageRecord {
        request_id: Some(Uuid::from_u128(0x99)),
        ..record(A, 50, TEN + 3600)
    };
    write(&url, std::slice::from_ref(&requested)).await;
    records.push(requested);
    type Select = Box<dyn Fn(&UsageRecord) -> bool>;
    let base = || page_query(200, None);
    let with = |filter: ReadFilter| RecordsQuery { filter, ..base() };
    let all = || calls(CallsFilter::All);
    let cases: Vec<(&str, RecordsQuery, Select)> = vec![
        ("user calls", with(calls(CallsFilter::User)), Box::new(|r| r.kind == UsageKind::Model)),
        ("system calls", with(calls(CallsFilter::System)), Box::new(|r| r.kind == UsageKind::Judge)),
        ("team", with(ReadFilter { team_id: Some(team(A, 1)), ..all() }), Box::new(|r| r.team_id == Some(team(A, 1)))),
        (
            "project",
            with(ReadFilter {
                project_id: Some(project(A, 2)),
                ..all()
            }),
            Box::new(|r| r.project_id == Some(project(A, 2))),
        ),
        (
            "key",
            with(ReadFilter {
                api_key_id: Some(api_key(A, 2)),
                ..all()
            }),
            Box::new(|r| r.api_key_id == Some(api_key(A, 2))),
        ),
        (
            "principal",
            with(ReadFilter {
                principal_prn: Some(person(A, 2)),
                ..all()
            }),
            Box::new(|r| r.principal_prn == Some(person(A, 2))),
        ),
        (
            "model",
            with(ReadFilter {
                model_name: Some("slow".to_owned()),
                ..all()
            }),
            Box::new(|r| r.model_name == "slow"),
        ),
        (
            "outcome",
            RecordsQuery {
                outcome: Some(UsageOutcome::Cancelled),
                ..base()
            },
            Box::new(|r| r.outcome == UsageOutcome::Cancelled),
        ),
        ("no price", RecordsQuery { only_no_price: true, ..base() }, Box::new(|r| r.cost_status == CostStatus::NoPrice)),
        ("estimated", RecordsQuery { only_estimated: true, ..base() }, Box::new(|r| r.usage_source == UsageSource::Estimated)),
        (
            "request id",
            RecordsQuery {
                request_id: Some(Uuid::from_u128(0x99)),
                ..base()
            },
            Box::new(|r| r.request_id == Some(Uuid::from_u128(0x99))),
        ),
        (
            "range",
            RecordsQuery {
                // The record list uses the exact times.
                range: range("2026-12-05T10:00:02Z", "2026-12-05T10:00:05Z"),
                ..base()
            },
            Box::new(|r| r.occurred_at >= time(TEN + 2) && r.occurred_at < time(TEN + 5)),
        ),
    ];
    for (label, query, select) in cases {
        let got = page(&reader, &org_view(A), &query).await;
        let want = newest_first(&records, |r| r.org_id == org(A) && select(r));
        assert!(!want.is_empty(), "{label}");
        assert_eq!(ids(&got.records), want, "{label}");
    }
}

#[tokio::test]
async fn an_id_that_is_not_version_7_is_not_found() {
    let Some(((_pg, url, _db), reader)) = database().await else { return };
    let mut written = record(A, 1, TEN);
    written.id = Uuid::from_u128(1);
    write(&url, &[written]).await;
    assert_eq!(reader.record(&org_view(A), Uuid::from_u128(1)).await.expect("read"), None);
}
