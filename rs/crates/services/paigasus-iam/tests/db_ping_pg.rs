// SPDX-License-Identifier: Apache-2.0

//! The shared ping and the monitor's own pool against real Postgres (SMA-937).

mod support;

use std::time::Duration;

use paigasus_iam::adapters::db_health::DatabasePing;
use paigasus_iam::adapters::persistence::{PgDatabasePing, ping_database};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, Statement};

#[tokio::test]
async fn the_own_pool_pings_a_live_database() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let ping = PgDatabasePing::connect_lazy(&support::connection_url(&node).await, Duration::from_secs(2)).await.unwrap();
    assert!(ping.ping().await.is_ok());
}

#[tokio::test]
async fn the_own_pool_ignores_a_full_request_pool() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let url = support::connection_url(&node).await;
    let mut options = ConnectOptions::new(url.clone());
    options.max_connections(1);
    let request_pool = Database::connect(options).await.unwrap();
    let held = sea_orm::TransactionTrait::begin(&request_pool).await.unwrap();
    let _ = held.execute_raw(Statement::from_string(held.get_database_backend(), "SELECT 1")).await.unwrap();

    let ping = PgDatabasePing::connect_lazy(&url, Duration::from_secs(2)).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), ping.ping()).await.expect("ping did not finish in 2 s");
    assert!(result.is_ok(), "{result:?}");
    drop(held);
}

#[tokio::test]
async fn ping_database_is_the_readiness_statement() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    ping_database(&db).await.unwrap();
}

#[tokio::test]
async fn the_own_pool_does_not_log_its_sql() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let url = support::connection_url(&node).await;
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let ping = PgDatabasePing::connect_lazy(&url, Duration::from_secs(2)).await.unwrap();
    assert!(ping.ping().await.is_ok());
    let text = logs.text();
    assert!(!text.contains("SELECT 1"), "the monitor pool logged its SQL: {text}");
}
