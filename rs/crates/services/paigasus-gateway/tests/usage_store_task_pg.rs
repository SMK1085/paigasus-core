// SPDX-License-Identifier: Apache-2.0

//! The background task of the usage store on a real Postgres (SMA-1148).

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use paigasus_gateway::adapters::usage_store::{MIGRATION_LOCK_KEY, StoreHealth, StoreTaskTimes, UsageRetention, UsageStoreTask};
use sea_orm::sqlx::postgres::PgConnectOptions;
use sea_orm::{ConnectionTrait, TransactionTrait};
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, connect, scalar_i64};
use tokio::sync::watch;
use tokio::task::JoinHandle;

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
    let options: PgConnectOptions = url.parse().expect("a URL");
    let health = StoreHealth::new();
    let retention = UsageRetention { record_months: 3, rollup_months: 25 };
    let task = UsageStoreTask::new(options, retention, Duration::from_secs(60), Arc::clone(&health), times());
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
