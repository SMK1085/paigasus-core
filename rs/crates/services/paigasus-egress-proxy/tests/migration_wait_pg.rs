// SPDX-License-Identifier: Apache-2.0

//! The wait for the agent-host migration against a real Postgres.

mod support;

use std::time::Duration;

use paigasus_egress_core::control::REQUIRED_MIGRATION;
use paigasus_egress_proxy::migrations::wait_for_migrations;
use sea_orm::{ConnectionTrait as _, DatabaseConnection};

const POLL: Duration = Duration::from_millis(50);

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.expect(sql);
}

async fn create_table(db: &DatabaseConnection) {
    exec(db, "CREATE TABLE agent_host_migrations (version varchar PRIMARY KEY, applied_at bigint)").await;
}

#[tokio::test]
async fn the_wait_ends_when_the_migration_row_exists() {
    let Some((_node, db)) = support::start_postgres().await else { return };
    create_table(&db).await;
    exec(&db, "INSERT INTO agent_host_migrations VALUES ('m0011_older', 0)").await;
    let waiter = db.clone();
    let wait = tokio::spawn(async move { wait_for_migrations(&waiter, POLL).await });
    // An older migration does not end the wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!wait.is_finished(), "the wait ended before the required row existed");
    exec(&db, &format!("INSERT INTO agent_host_migrations VALUES ('{REQUIRED_MIGRATION}', 0)")).await;
    tokio::time::timeout(Duration::from_secs(2), wait).await.expect("the wait ends within 2 s").unwrap();
}

#[tokio::test]
async fn a_missing_table_does_not_end_the_wait() {
    let Some((_node, db)) = support::start_postgres().await else { return };
    let waiter = db.clone();
    let wait = tokio::spawn(async move { wait_for_migrations(&waiter, POLL).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!wait.is_finished(), "the wait ended with no table");
    // Positive control: the table and the row appear, and the same wait ends.
    create_table(&db).await;
    exec(&db, &format!("INSERT INTO agent_host_migrations VALUES ('{REQUIRED_MIGRATION}', 0)")).await;
    tokio::time::timeout(Duration::from_secs(2), wait).await.expect("the wait ends within 2 s").unwrap();
}
