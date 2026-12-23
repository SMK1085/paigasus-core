// SPDX-License-Identifier: Apache-2.0

//! The isolation of the test databases that share one Postgres server (`paigasus_test_docker::postgres`).
//! Each test also passes when `PAIGASUS_TEST_POSTGRES=own` gives every database its own container.

mod support;

use paigasus_iam::adapters::persistence::Migrator;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

async fn scalar(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql)).await.unwrap().unwrap().try_get("", "v").unwrap()
}

/// The server and the port of `url`, without the database name.
fn server(url: &str) -> &str {
    url.rsplit_once('/').unwrap().0
}

/// Whether this process shares a server, by the rule of `paigasus_test_docker::postgres`. CI must share: with
/// a container for each test the suite is correct but slow, and nothing else would show it.
fn is_shared() -> bool {
    let shared = std::env::var_os("NEXTEST_RUN_ID").is_some() && std::env::var("PAIGASUS_TEST_POSTGRES").as_deref() != Ok("own");
    assert!(shared || !support::docker::in_ci(), "the tests do not share a Postgres server in CI");
    shared
}

/// Stops the server of `url`. Only for a server that the test started for itself.
async fn stop_server(url: &str) {
    let db = sea_orm::Database::connect(format!("{}/postgres", server(url))).await.unwrap();
    // The server can end this session before it answers.
    let _ = db.execute_unprepared("COPY (SELECT 1) TO PROGRAM 'kill -INT $(head -n1 $PGDATA/postmaster.pid)'").await;
}

/// Asks for a database of a run whose URL file already names `url`. The result must be on another,
/// migrated server.
async fn a_new_server_replaces(url: &str) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("another-run.url"), url).unwrap();
    let Some(pg) = support::SHARED_POSTGRES.database_of_run("another-run", dir.path()).await else {
        return;
    };
    assert_ne!(server(pg.url()), server(url));
    let db = sea_orm::Database::connect(pg.url()).await.unwrap();
    assert_eq!(support::unpublished_count(&db).await, 0);
    // The next test of that run uses the new server.
    let second = support::SHARED_POSTGRES.database_of_run("another-run", dir.path()).await.unwrap();
    assert_eq!(server(second.url()), server(pg.url()));
    let url = pg.url().to_string();
    drop((pg, second));
    stop_server(&url).await;
}

/// Docker can give the port of a stopped server to another Postgres with the same password.
#[tokio::test]
async fn a_server_of_another_run_is_not_used() {
    let Some((pg, _db)) = support::start_migrated_postgres().await else { return };
    a_new_server_replaces(&format!("{}/postgres", server(pg.url()))).await;
}

#[tokio::test]
async fn a_server_that_is_gone_is_replaced() {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    a_new_server_replaces(&format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres")).await;
}

#[tokio::test]
async fn two_databases_do_not_see_each_others_rows() {
    let Some((pg_a, a)) = support::start_migrated_postgres().await else { return };
    let Some((pg_b, b)) = support::start_migrated_postgres().await else { return };
    // Without this check the test could pass on two containers and prove nothing.
    assert_eq!(server(pg_a.url()) == server(pg_b.url()), is_shared());
    assert_ne!(pg_a.url(), pg_b.url());

    support::insert_outbox_row(&a, Uuid::from_u128(1)).await;
    assert_eq!(support::unpublished_count(&a).await, 1);
    assert_eq!(support::unpublished_count(&b).await, 0, "a row of the first database is visible in the second");

    // The same primary key is free in the second database.
    support::insert_outbox_row(&b, Uuid::from_u128(1)).await;
    a.execute_unprepared("DELETE FROM event_outbox").await.unwrap();
    assert_eq!(support::unpublished_count(&b).await, 1, "a delete in the first database reached the second");
}

/// IAM takes advisory locks with fixed keys. Two tests at the same time must not wait for each other.
#[tokio::test]
async fn an_advisory_lock_stays_in_its_database() {
    let Some((_pg_a, a)) = support::start_migrated_postgres().await else { return };
    let Some((_pg_b, b)) = support::start_migrated_postgres().await else { return };
    let try_lock = "SELECT pg_try_advisory_lock(42)::int::bigint AS v";
    assert_eq!(scalar(&a, try_lock).await, 1);
    assert_eq!(scalar(&b, try_lock).await, 1, "the lock of the first database blocks the second");
}

#[tokio::test]
async fn a_database_has_every_migration() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let applied = scalar(&db, "SELECT count(*) AS v FROM seaql_migrations").await;
    assert_eq!(applied, i64::try_from(Migrator::migrations().len()).unwrap());
}

/// A run makes about a thousand databases, so each one must go when its test ends.
#[tokio::test]
async fn a_drop_removes_the_database_with_its_open_sessions() {
    let Some((pg_a, a)) = support::start_migrated_postgres().await else { return };
    let Some((_pg_b, b)) = support::start_migrated_postgres().await else { return };
    let name = pg_a.url().rsplit_once('/').unwrap().1.to_string();
    a.ping().await.unwrap();
    drop(pg_a);
    if is_shared() {
        assert_eq!(scalar(&b, &format!("SELECT count(*) AS v FROM pg_database WHERE datname = '{name}'")).await, 0);
    }
    // A pool on a removed container tries again for 30 s, so a timeout also means "not reachable".
    let ping = tokio::time::timeout(std::time::Duration::from_secs(5), a.ping()).await;
    assert!(!matches!(ping, Ok(Ok(()))), "the pool still reaches the removed database");
}

#[tokio::test]
async fn the_opt_out_gives_another_server() {
    let Some((pg_a, _a)) = support::start_migrated_postgres().await else { return };
    let Some((pg_b, b)) = support::start_own_migrated_postgres().await else { return };
    assert_ne!(server(pg_a.url()), server(pg_b.url()));
    assert_eq!(support::unpublished_count(&b).await, 0);
}
