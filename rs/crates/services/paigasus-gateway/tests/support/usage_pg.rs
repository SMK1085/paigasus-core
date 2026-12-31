// SPDX-License-Identifier: Apache-2.0

//! The Postgres server of the usage store tests (SMA-1148). The tests of this crate share one
//! server in a nextest run, and each test gets a database of its own. Outside nextest each test
//! gets its own container.
//!
//! The decision to skip or to fail when Docker is missing is in `paigasus_test_docker`.

use paigasus_gateway::adapters::usage_store::Migrator;
use paigasus_test_docker::postgres::{Suite, TestPostgres, postgres_image, start_container};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use sea_orm_migration::MigratorTrait;

const SHARED_POSTGRES: Suite = Suite {
    name: "gateway",
    migrate: |db| {
        Box::pin(async move {
            Migrator::up(db, None).await.expect("migrate the template database");
        })
    },
};

/// A container for this test only, with no migration.
pub async fn own_empty_postgres() -> Option<(TestPostgres, String)> {
    let (node, url, _db) = start_container("usage_pg", postgres_image, ConnectOptions::new).await?;
    Some((TestPostgres::own(node, url.clone()), url))
}

/// Keeps the database of a test.
pub type Guard = TestPostgres;

/// The server guard, the URL and a pool of one test database.
pub type TestDb = (TestPostgres, String, DatabaseConnection);

/// A migrated database for this test and a pool on it. `None` when Docker is missing and the
/// policy allows a skip.
pub async fn migrated_postgres() -> Option<TestDb> {
    match SHARED_POSTGRES.connected().await {
        Some(shared) => shared.map(|(pg, db)| {
            let url = pg.url().to_owned();
            (pg, url, db)
        }),
        None => {
            let (pg, url) = own_empty_postgres().await?;
            let db = connect(&url).await;
            Migrator::up(&db, None).await.expect("Migrator::up");
            Some((pg, url, db))
        }
    }
}

/// An empty database for a test that runs the migrations itself.
pub async fn empty_postgres() -> Option<(TestPostgres, String)> {
    match SHARED_POSTGRES.empty_database().await {
        Some(shared) => shared.map(|pg| {
            let url = pg.url().to_owned();
            (pg, url)
        }),
        None => own_empty_postgres().await,
    }
}

/// A pool on the database.
pub async fn connect(url: &str) -> DatabaseConnection {
    Database::connect(url.to_owned()).await.expect("connect")
}

/// Runs `sql`, and panics on an error.
pub async fn execute(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.expect("execute");
}

/// The column `n` of a query that returns one bigint.
pub async fn scalar_i64(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<i64>("", "n")
        .expect("a bigint column with the name n")
}

/// The column `v` of a query that returns at most one row of text.
pub async fn scalar_text(db: &DatabaseConnection, sql: &str) -> Option<String> {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned()))
        .await
        .expect("query")?
        .try_get::<Option<String>>("", "v")
        .expect("a text column with the name v")
}
