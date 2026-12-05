// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the inbox tables. A test starts a migrated Postgres and inserts rows
//! with plain SQL.

use paigasus_agent_host::adapters::persistence::Migrator;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use sea_orm_migration::MigratorTrait;
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

/// Starts Postgres, connects and runs every migration. It returns `None` when Docker is
/// unavailable and the skip policy allows it. It prints the time of each phase (start, connect,
/// migrate) to stderr; `start_raw_postgres` prints the phases of the start.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn migrated_postgres() -> Option<(ContainerAsync<Postgres>, String, DatabaseConnection)> {
    let t0 = std::time::Instant::now();
    let (node, url) = super::start_raw_postgres().await?;
    let start = t0.elapsed();
    let t1 = std::time::Instant::now();
    let db = super::connect(&url).await;
    let connect = t1.elapsed();
    let t2 = std::time::Instant::now();
    Migrator::up(&db, None).await.expect("Migrator::up");
    eprintln!("migrated postgres phases: start {start:?}, connect {connect:?}, migrate {:?}", t2.elapsed());
    Some((node, url, db))
}

/// Inserts one `agent` row. The name is the agent uuid. A second insert of the same id does
/// nothing.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn insert_agent(db: &DatabaseConnection, org: Uuid, agent: Uuid, model: &str, instructions: &str, tools: &[&str]) {
    let tools: Vec<String> = tools.iter().map(|t| (*t).to_string()).collect();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent (id, org_id, name, model, instructions, tools) VALUES ($1, $2, $1::text, $3, $4, $5) ON CONFLICT (id) DO NOTHING",
        [agent.into(), org.into(), model.into(), instructions.into(), tools.into()],
    ))
    .await
    .expect("insert agent");
}

/// Inserts one `inbox` row. It inserts the agent row first (model `scripted`, instructions
/// `test`, no tools), and panics if the stored agent belongs to another org.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn insert_inbox(db: &DatabaseConnection, org: Uuid, id: Uuid, agent: Uuid, principal: Uuid) {
    insert_agent(db, org, agent, "scripted", "test", &[]).await;
    let same_org = super::scalar_bool(db, &format!("SELECT org_id = '{org}' AS v FROM agent WHERE id = '{agent}'")).await;
    assert!(same_org, "the agent {agent} exists in another org than {org}");
    db.execute_unprepared(&format!("INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES ('{id}', '{org}', '{agent}', '{principal}')"))
        .await
        .expect("insert inbox");
}
