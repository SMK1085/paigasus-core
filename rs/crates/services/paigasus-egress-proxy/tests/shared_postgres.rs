// SPDX-License-Identifier: Apache-2.0

//! The databases that the tests of this crate get from the shared Postgres server
//! (`paigasus_test_docker::postgres`). `paigasus-iam` tests the rest of that module.

mod support;

use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement};

/// The server and the port of `url`, without the database name.
fn server(url: &str) -> &str {
    url.rsplit_once('/').unwrap().0
}

async fn tables(db: &DatabaseConnection) -> i64 {
    let sql = "SELECT count(*) AS n FROM pg_tables WHERE schemaname = 'public'";
    let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.unwrap().unwrap();
    row.try_get("", "n").unwrap()
}

/// CI must share the server: with a container for each test the suite is correct but slow, and
/// nothing else would show it.
#[tokio::test]
async fn each_form_gives_its_own_database() {
    let Some((a, db_a)) = support::migrated_postgres().await else { return };
    let Some((b, _db_b)) = support::migrated_postgres().await else { return };
    let Some((c, db_c)) = support::empty_postgres().await else { return };
    let shared = std::env::var_os("NEXTEST_RUN_ID").is_some() && std::env::var("PAIGASUS_TEST_POSTGRES").as_deref() != Ok("own");
    assert!(shared || !paigasus_test_docker::in_ci(), "the tests do not share a Postgres server in CI");
    assert_eq!(server(a.url()) == server(b.url()), shared);
    assert_eq!(server(a.url()) == server(c.url()), shared);
    assert_ne!(a.url(), b.url());
    assert!(tables(&db_a).await > 0, "the migrated database has no table");
    assert_eq!(tables(&db_c).await, 0, "the empty database has a table");
}
