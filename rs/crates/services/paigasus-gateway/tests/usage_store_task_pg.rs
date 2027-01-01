// SPDX-License-Identifier: Apache-2.0

//! The background task of the usage store on a real Postgres (SMA-1148).

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use paigasus_gateway::adapters::usage_store::{MIGRATION_LOCK_KEY, PgUsageWriter, StoreHealth, StoreTaskTimes, UsageRetention, UsageStoreTask};
use paigasus_gateway::application::usage_fanout::{UsageFanout, UsageQueueSettings};
use paigasus_gateway::domain::usage::{TokenCounts, UsageBackend as _, UsageKind, UsageOutcome, UsageRecord, UsageSink, UsageSource};
use paigasus_gateway::domain::usage_cost::CostStatus;
use paigasus_iam_core::model_registry::Prices;
use sea_orm::sqlx::postgres::PgConnectOptions;
use sea_orm::{ConnectionTrait, TransactionTrait};
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, connect, execute, scalar_i64};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

fn times() -> StoreTaskTimes {
    StoreTaskTimes {
        ping: Duration::from_millis(100),
        ping_limit: Duration::from_millis(500),
        tick: Duration::from_secs(3600),
        retry: Duration::from_millis(50),
    }
}

/// The task on `url`, its health and the sender that stops it.
fn spawn(url: &str) -> (JoinHandle<()>, Arc<StoreHealth>, watch::Sender<()>) {
    spawn_with(url, times())
}

fn spawn_with(url: &str, times: StoreTaskTimes) -> (JoinHandle<()>, Arc<StoreHealth>, watch::Sender<()>) {
    let options: PgConnectOptions = url.parse().expect("a URL");
    let health = StoreHealth::new();
    let retention = UsageRetention { record_months: 3, rollup_months: 25 };
    let task = UsageStoreTask::new(options, retention, Duration::from_secs(60), Arc::clone(&health), times);
    let (stop, rx) = watch::channel(());
    (tokio::spawn(task.run(rx)), health, stop)
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn stop_within(task: JoinHandle<()>, stop: watch::Sender<()>) {
    stop.send(()).expect("a receiver");
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("the task ends").expect("no panic");
}

#[tokio::test]
async fn the_task_migrates_and_then_the_store_is_up() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (task, health, stop) = spawn(&url);
    until("up", || health.up()).await;
    let db = connect(&url).await;
    let month = Utc::now().format("%Y_%m");
    assert_eq!(scalar_i64(&db, &format!("SELECT (to_regclass('usage_record_{month}') IS NOT NULL)::int::bigint AS n")).await, 1);
    stop_within(task, stop).await;
}

#[tokio::test]
async fn a_wrong_address_does_not_end_the_task() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr");
    let (task, health, stop) = spawn(&format!("postgres://u:p@{closed}/usage"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!task.is_finished() && !health.up() && !health.migrated());
    stop_within(task, stop).await;
}

#[tokio::test]
async fn the_shutdown_ends_a_wait_for_the_lock() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let holder = connect(&url).await;
    let held = holder.begin().await.expect("begin");
    held.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({MIGRATION_LOCK_KEY})")).await.expect("lock");
    let (task, health, stop) = spawn(&url);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!health.migrated());
    stop_within(task, stop).await;
    held.rollback().await.expect("release");
}

/// The host and port of a test database URL.
fn address(url: &str) -> SocketAddr {
    let (_, tail) = url.rsplit_once('@').expect("a user");
    tail.split('/').next().expect("an address").parse().expect("an address")
}

#[tokio::test]
async fn up_goes_to_0_when_the_server_goes_away() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let gate = TcpGate::new(address(&url), GateMode::Forward).await;
    let (task, health, stop) = spawn(&gate.url_of(&url));
    until("up", || health.up()).await;
    gate.set(GateMode::Closed);
    until("down when the server is closed", || !health.up()).await;
    gate.set(GateMode::Forward);
    until("up again", || health.up()).await;
    gate.set(GateMode::Silent);
    until("down when the server is silent", || !health.up()).await;
    stop_within(task, stop).await;
}

fn record(n: u128) -> UsageRecord {
    UsageRecord {
        id: Uuid::from_u128(n),
        occurred_at: std::time::SystemTime::now(),
        kind: UsageKind::Model,
        parent_id: None,
        org_id: Uuid::from_u128(1),
        team_id: None,
        project_id: None,
        principal_prn: None,
        api_key_id: None,
        endpoint: "chat_completions",
        stream: false,
        model_name: "fast".to_owned(),
        model_id: None,
        model_credential_id: None,
        credential_generation: None,
        provider: None,
        vendor_model: None,
        outcome: UsageOutcome::Succeeded,
        http_status: Some(200),
        error_code: None,
        usage_source: UsageSource::None,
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

/// Each table of the store, with the table of the migrations: the state of a new or an empty database.
const DROP_ALL: &str = "DROP TABLE usage_record, usage_hourly, usage_label, usage_loss, usage_loss_batch, gateway_usage_migrations";

/// The number of records of the store. -1 while the table does not exist.
async fn records(db: &sea_orm::DatabaseConnection) -> i64 {
    if scalar_i64(db, "SELECT (to_regclass('usage_record') IS NOT NULL)::int::bigint AS n").await == 0 {
        return -1;
    }
    scalar_i64(db, "SELECT count(*)::bigint AS n FROM usage_record").await
}

async fn until_records(db: &sea_orm::DatabaseConnection, want: i64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let have = records(db).await;
        if have == want {
            return;
        }
        assert!(Instant::now() < deadline, "want {want} records, have {have}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// SMA-1148: a database that loses its tables while the gateway runs gets them again with no restart, and
/// the batch that met the loss is stored one time.
#[tokio::test]
async fn lost_tables_come_back_and_the_held_batch_arrives_one_time() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (task, health, stop) = spawn(&url);
    until("up", || health.up()).await;
    let writer = PgUsageWriter::new(url.parse().expect("a URL"), Arc::clone(&health));
    let (fanout, _tasks) = UsageFanout::start(Arc::new(writer), UsageQueueSettings::default());
    let db = connect(&url).await;
    fanout.record(record(1));
    until_records(&db, 1).await;
    execute(&db, DROP_ALL).await;
    fanout.record(record(2));
    until_records(&db, 1).await;
    until("up again", || health.up()).await;
    assert_eq!(scalar_i64(&db, "SELECT sum(requests)::bigint AS n FROM usage_hourly").await, 1);
    fanout.record(record(3));
    until_records(&db, 2).await;
    stop_within(task, stop).await;
}

/// The maintenance tick finds the loss with no traffic.
#[tokio::test]
async fn a_tick_that_finds_no_tables_migrates_again() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (task, health, stop) = spawn_with(
        &url,
        StoreTaskTimes {
            tick: Duration::from_millis(200),
            ..times()
        },
    );
    until("up", || health.up()).await;
    let db = connect(&url).await;
    execute(&db, DROP_ALL).await;
    until_records(&db, 0).await;
    until("up again", || health.up()).await;
    stop_within(task, stop).await;
}

/// The table of the migrations says that the tables exist, and one does not. The gateway does not say that
/// the store is up, and it drops nothing.
#[tokio::test]
async fn one_lost_table_keeps_the_store_down() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (logs, _capture) = paigasus_logging::test_support::capture_logs();
    let (task, health, stop) = spawn_with(
        &url,
        StoreTaskTimes {
            tick: Duration::from_millis(200),
            ..times()
        },
    );
    until("up", || health.up()).await;
    let db = connect(&url).await;
    execute(&db, "DROP TABLE usage_record").await;
    until("down", || !health.up()).await;
    until("the cause", || logs.text().contains("a table of the store is missing")).await;
    assert!(!health.migrated() && !health.up());
    assert_eq!(scalar_i64(&db, "SELECT (to_regclass('usage_hourly') IS NOT NULL)::int::bigint AS n").await, 1);
    stop_within(task, stop).await;
}

/// SMA-1148: a failed maintenance tick of the start goes again after the `retry` time, not after the `tick`
/// time. Else the records of one hour go into the default partitions.
#[tokio::test]
async fn a_failed_tick_of_the_start_goes_again_soon() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    let holder = db.begin().await.expect("begin");
    // The tick of the start cannot lock the default partition, and its lock time ends.
    holder.execute_unprepared("LOCK TABLE usage_record_default IN ACCESS SHARE MODE").await.expect("lock");
    let (task, health, stop) = spawn_with(
        &url,
        StoreTaskTimes {
            retry: Duration::from_millis(200),
            ..times()
        },
    );
    let month = format!("usage_record_{}", Utc::now().format("%Y_%m"));
    let exists = format!("SELECT (to_regclass('{month}') IS NOT NULL)::int::bigint AS n");
    // The hourly table of the next month is the last change of a tick. Then the tick of the start failed.
    let next = Utc::now().checked_add_months(chrono::Months::new(1)).expect("a month").format("%Y_%m");
    let done = format!("SELECT (to_regclass('usage_hourly_{next}') IS NOT NULL)::int::bigint AS n");
    let deadline = Instant::now() + Duration::from_secs(60);
    while scalar_i64(&db, &done).await == 0 {
        assert!(Instant::now() < deadline, "no first tick");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(health.migrated());
    assert_eq!(scalar_i64(&db, &exists).await, 0, "the tick of the start failed");
    holder.rollback().await.expect("release");
    let deadline = Instant::now() + Duration::from_secs(30);
    while scalar_i64(&db, &exists).await == 0 {
        assert!(Instant::now() < deadline, "no new tick");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop_within(task, stop).await;
}

/// SMA-1148: a maintenance tick that waits does not hold the records. The store is up, and the writer writes
/// into the default partitions while the tick of the start runs.
#[tokio::test]
async fn a_tick_that_waits_does_not_hold_the_writer() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    // The lock of the partition changes: each change of the tick waits 5 s for it, so the tick runs 20 s or more.
    let holder = db.begin().await.expect("begin");
    holder.execute_unprepared("SELECT pg_advisory_xact_lock(5581149)").await.expect("lock");
    let (task, health, stop) = spawn(&url);
    let started = Instant::now();
    until("up", || health.up()).await;
    assert!(started.elapsed() < Duration::from_secs(4), "up after {:?}", started.elapsed());
    let writer = PgUsageWriter::new(url.parse().expect("a URL"), Arc::clone(&health));
    writer.write(&[Arc::new(record(1))]).await.expect("a write during the tick");
    assert_eq!(scalar_i64(&db, "SELECT count(*)::bigint AS n FROM usage_record_default").await, 1);
    holder.rollback().await.expect("release");
    stop_within(task, stop).await;
}

/// SMA-1148: the network forgot the connection of the ping and sends no reset. One ping must not show
/// a healthy store as down.
#[tokio::test]
async fn a_silently_dropped_ping_connection_is_no_fault_of_the_store() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let (address, _) = url.rsplit_once('@').expect("a user").1.split_once('/').expect("a database");
    let gate = TcpGate::new(tokio::net::lookup_host(address).await.expect("resolve").next().expect("an address"), GateMode::Forward).await;
    let (task, health, stop) = spawn(&format!("{}?sslmode=disable", gate.url_of(&url)));
    until("up", || health.up()).await;
    // The tick of the start ends, and the ping has its connection.
    tokio::time::sleep(Duration::from_secs(3)).await;
    gate.drop_open_silently();
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        assert!(health.up(), "the store stays up");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    stop_within(task, stop).await;
}

/// SMA-1156: the sessions of the ping and of the maintainer have the checks of their TCP path, and
/// a change of the maintainer has the idle limit. A trigger reads them in the session of the first
/// tick, which moves the record out of the default partition.
#[tokio::test]
async fn the_sessions_of_the_task_have_the_checks_of_a_lost_path() {
    let Some((_pg, url, db)) = usage_pg::migrated_postgres().await else { return };
    execute(&db, "CREATE TABLE seen (v text)").await;
    execute(
        &db,
        "CREATE FUNCTION see() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         INSERT INTO seen VALUES (concat_ws(' ', current_setting('idle_in_transaction_session_timeout'), current_setting('tcp_keepalives_idle'), \
         current_setting('tcp_keepalives_interval'), current_setting('tcp_keepalives_count'), current_setting('tcp_user_timeout'))); \
         RETURN OLD; END $$",
    )
    .await;
    execute(&db, "CREATE TRIGGER see BEFORE DELETE ON usage_record_default FOR EACH ROW EXECUTE FUNCTION see()").await;
    execute(
        &db,
        "INSERT INTO usage_record (id, occurred_at, kind, org_id, endpoint, stream, model_name, outcome, usage_source, usage_asked, cost_status, duration_ms) \
         VALUES (gen_random_uuid(), now(), 'model', '00000000-0000-0000-0000-000000000001', 'chat_completions', false, 'm', 'succeeded', 'none', false, 'no_tokens', 1)",
    )
    .await;
    let (task, health, stop) = spawn(&url);
    until("up", || health.up()).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    // The last statement of the ping session: a ping sends no statement of its own.
    let ping = "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE datname = current_database() AND state = 'idle' \
                AND query LIKE 'SET tcp_keepalives_idle%'";
    while scalar_i64(&db, "SELECT count(*)::bigint AS n FROM seen").await == 0 || scalar_i64(&db, ping).await == 0 {
        assert!(Instant::now() < deadline, "a move and a ping");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(usage_pg::scalar_text(&db, "SELECT v FROM seen").await.as_deref(), Some("10s 30 10 3 15000"));
    stop_within(task, stop).await;
}
