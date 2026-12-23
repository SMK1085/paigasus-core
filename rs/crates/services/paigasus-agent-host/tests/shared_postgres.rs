// SPDX-License-Identifier: Apache-2.0

//! The databases that the tests of this crate get from the shared Postgres server
//! (`paigasus_test_docker::postgres`). `paigasus-iam` tests the rest of that module.

mod support;

use paigasus_agent_host::adapters::persistence::{MIGRATION_TABLE, Migrator};
use sea_orm_migration::MigratorTrait;
use support::inbox::{migrated_postgres, own_migrated_postgres};

/// The server and the port of `url`, without the database name.
fn server(url: &str) -> &str {
    url.rsplit_once('/').unwrap().0
}

/// Two migrated databases, an empty one and one on its own server. CI must share the server: with a
/// container for each test the suite is correct but slow, and nothing else would show it.
#[tokio::test]
async fn each_form_gives_its_own_database() {
    let Some((_a, url_a, a)) = migrated_postgres().await else { return };
    let Some((_b, url_b, b)) = migrated_postgres().await else { return };
    let Some((_c, url_c)) = support::empty_postgres().await else { return };
    let Some((_d, url_d, _db)) = own_migrated_postgres().await else { return };
    let shared = std::env::var_os("NEXTEST_RUN_ID").is_some() && std::env::var("PAIGASUS_TEST_POSTGRES").as_deref() != Ok("own");
    assert!(shared || !paigasus_test_docker::in_ci(), "the tests do not share a Postgres server in CI");
    assert_eq!(server(&url_a) == server(&url_b), shared);
    assert_eq!(server(&url_a) == server(&url_c), shared);
    assert_ne!(server(&url_a), server(&url_d));

    let count = format!("SELECT count(*) AS n FROM {MIGRATION_TABLE}");
    assert_eq!(support::scalar_i64(&a, &count).await, i64::try_from(Migrator::migrations().len()).unwrap());
    support::inbox::insert_inbox(&a, uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2), uuid::Uuid::from_u128(3), uuid::Uuid::from_u128(4)).await;
    assert_eq!(support::scalar_i64(&a, "SELECT count(*) AS n FROM inbox").await, 1);
    assert_eq!(
        support::scalar_i64(&b, "SELECT count(*) AS n FROM inbox").await,
        0,
        "a row of the first database is visible in the second"
    );

    let c = support::connect(&url_c).await;
    let tables = "SELECT count(*) AS n FROM pg_tables WHERE schemaname = 'public'";
    assert_eq!(support::scalar_i64(&c, tables).await, 0, "the empty database has a table");
}
