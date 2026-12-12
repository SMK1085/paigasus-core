// SPDX-License-Identifier: Apache-2.0

//! Helpers for the Postgres-backed test binaries of this crate. Each binary compiles this file
//! on its own. The decision to skip or to fail when Docker is missing lives once, in
//! `paigasus_test_docker::start_or_skip`.

use std::time::Duration;

use sea_orm::{Database, DatabaseConnection};
use testcontainers::{ContainerAsync, ImageExt as _};
use testcontainers_modules::postgres::Postgres;

// Only some test binaries seed the agent-host schema.
#[allow(dead_code, reason = "used by the binaries that need the agent-host schema")]
pub mod schema;

/// How long a fresh Postgres container has to accept connections.
const PG_READY_BUDGET: Duration = Duration::from_secs(90);
/// How long the start waits for the host port of Postgres.
const PG_PORT_BUDGET: Duration = Duration::from_secs(30);

/// `start_postgres`, then the real agent-host migrations (decision D1, ruling F8). The agent host
/// owns the lock-guarded runner, so the sidecar tests use that and not `Migrator::up`.
#[allow(dead_code, reason = "used by the binaries that need the agent-host schema")]
pub async fn migrated_postgres() -> Option<(ContainerAsync<Postgres>, DatabaseConnection)> {
    let (node, db) = start_postgres().await?;
    paigasus_agent_host::adapters::persistence::migration_lock::migrate_under_lock(&db, Duration::from_secs(60))
        .await
        .expect("migrate");
    Some((node, db))
}

/// An empty Postgres and a connection to it, or `None` when the Docker policy skips. It returns
/// once the server accepts a connection: the image logs "ready" once before a restart.
pub async fn start_postgres() -> Option<(ContainerAsync<Postgres>, DatabaseConnection)> {
    let node = paigasus_test_docker::start_or_skip(Postgres::default().with_tag("16-alpine"), "start_postgres").await?;
    let port = paigasus_test_docker::try_mapped_port(&node, 5432, "postgres", PG_PORT_BUDGET).await.expect("postgres port");
    let url = format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres");
    let deadline = tokio::time::Instant::now() + PG_READY_BUDGET;
    loop {
        match Database::connect(url.clone()).await {
            Ok(db) => return Some((node, db)),
            Err(e) if tokio::time::Instant::now() >= deadline => panic!("postgres did not accept connections within {PG_READY_BUDGET:?}: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}
