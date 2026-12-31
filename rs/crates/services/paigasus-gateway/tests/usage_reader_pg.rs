// SPDX-License-Identifier: Apache-2.0

//! SMA-1156: the reads of the usage store on a real Postgres.

mod support;

use std::sync::Arc;

use paigasus_gateway::adapters::usage_store::{PgUsageReader, StoreHealth};
use sea_orm::sqlx::postgres::PgConnectOptions;
use support::usage_pg;

fn options(url: &str) -> PgConnectOptions {
    url.parse().expect("a URL")
}

/// The health of a migrated store with a good ping.
fn migrated() -> Arc<StoreHealth> {
    let health = StoreHealth::new();
    health.set_migrated();
    health.set_ping(true);
    health
}

fn reader(url: &str) -> PgUsageReader {
    PgUsageReader::new(options(url), migrated())
}

async fn pool_text(reader: &PgUsageReader, sql: &'static str) -> String {
    sea_orm::sqlx::query_scalar::<_, String>(sql).fetch_one(reader.pool()).await.expect("query")
}

#[tokio::test]
async fn a_read_session_cannot_write() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let error = sea_orm::sqlx::query("INSERT INTO usage_loss_batch (id) VALUES (gen_random_uuid())")
        .execute(reader(&url).pool())
        .await
        .expect_err("a read session cannot write");
    let code = match &error {
        sea_orm::sqlx::Error::Database(database) => database.code().map(std::borrow::Cow::into_owned),
        _ => None,
    };
    assert_eq!(code.as_deref(), Some("25006"), "{error}");
}

#[tokio::test]
async fn a_read_session_is_utc_and_has_the_timeout() {
    let Some((_pg, url, _db)) = usage_pg::migrated_postgres().await else { return };
    let reader = reader(&url);
    assert_eq!(pool_text(&reader, "SHOW TimeZone").await, "UTC");
    assert_eq!(pool_text(&reader, "SHOW statement_timeout").await, "5s");
    assert_eq!(pool_text(&reader, "SHOW application_name").await, "paigasus-gateway-usage-read");
}
