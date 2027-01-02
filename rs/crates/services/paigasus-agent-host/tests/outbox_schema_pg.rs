// SPDX-License-Identifier: Apache-2.0

//! The outbox tables against a real Postgres (m0009): the checks, the unique key, the sequence and
//! the `ON DELETE SET NULL` of a deleted channel.

mod support;

use paigasus_agent_host::adapters::persistence::Migrator;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use sea_orm_migration::MigratorTrait;
use support::inbox::{insert_inbox, migrated_postgres};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

const ORG: u128 = 100;
const PRINCIPAL: u128 = 20;

/// One inbox, one thread, a `completed` run, a `running` run and the delivery settings of the principal.
async fn seed(db: &DatabaseConnection) {
    insert_inbox(db, id(ORG), id(1), id(10), id(PRINCIPAL)).await;
    for sql in [
        format!("INSERT INTO thread (id, inbox_id) VALUES ('{}', '{}')", id(500), id(1)),
        format!(
            "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{}', '{}', '{}', 1, 'completed')",
            id(600),
            id(1),
            id(500)
        ),
        format!(
            "INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{}', '{}', '{}', 1, 'running')",
            id(601),
            id(1),
            id(500)
        ),
        format!("INSERT INTO delivery_settings (org_id, principal_id, updated_by) VALUES ('{}', '{}', 'test')", id(ORG), id(PRINCIPAL)),
    ] {
        db.execute_unprepared(&sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

fn channel_sql(channel: u128, kind: &str, rate: i32, secret: &str) -> String {
    format!(
        "INSERT INTO delivery_channel (id, org_id, principal_id, kind, target, rate_limit_per_hour, secret_ciphertext, updated_by) \
         VALUES ('{}', '{}', '{}', '{kind}', 'https://example.test/hook', {rate}, {secret}, 'test')",
        id(channel),
        id(ORG),
        id(PRINCIPAL)
    )
}

fn message_sql(message: u128, kind: &str, exempt: bool) -> String {
    format!(
        "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, body, payload, pacing_exempt) \
         VALUES ('{}', '{}', '{}', '{}', '{}', '{}', '{kind}', 'b', '{{}}', {exempt})",
        id(message),
        id(ORG),
        id(1),
        id(500),
        id(600),
        id(PRINCIPAL)
    )
}

fn delivery_sql(message: u128, channel: u128, state: &str, claim: &str) -> String {
    format!(
        "INSERT INTO outbox_delivery (message_id, channel_id, inbox_id, exempt, seq, state, claim_expires_at) \
         VALUES ('{}', '{}', '{}', false, 1, '{state}', {claim})",
        id(message),
        id(channel),
        id(1)
    )
}

async fn must_fail(db: &DatabaseConnection, sql: &str, constraint: &str) {
    let err = db.execute_unprepared(sql).await.expect_err(constraint);
    assert!(format!("{err}").contains(constraint), "the error must name {constraint}: {err}");
}

async fn ok(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

#[tokio::test]
async fn the_outbox_tables_exist_with_their_checks() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping outbox_schema_pg: Docker unavailable");
        return;
    };
    seed(&db).await;
    let secret = "'\\x01'::bytea";

    // 1. the channel checks
    must_fail(&db, &channel_sql(1, "sms", 10, "NULL"), "delivery_channel_kind_check").await;
    must_fail(&db, &channel_sql(1, "webhook", 0, secret), "delivery_channel_rate_check").await;
    must_fail(&db, &channel_sql(1, "webhook", 121, secret), "delivery_channel_rate_check").await;
    must_fail(&db, &channel_sql(1, "webhook", 10, "NULL"), "delivery_channel_secret_check").await;
    ok(&db, &channel_sql(1, "webhook", 10, secret)).await;

    // 2. one channel per kind
    must_fail(&db, &channel_sql(2, "webhook", 10, secret), "delivery_channel_one_per_kind").await;

    // 3. a plain message is never pacing-exempt
    must_fail(&db, &message_sql(3000, "message", true), "outbox_message_exempt_check").await;
    ok(&db, &message_sql(3000, "message", false)).await;
    ok(&db, &message_sql(3001, "approval_request", true)).await;

    // 4. the delivery checks
    must_fail(&db, &delivery_sql(3000, 1, "queued", "NULL"), "outbox_delivery_state_check").await;
    must_fail(&db, &delivery_sql(3000, 1, "sending", "NULL"), "outbox_delivery_claim_check").await;
    ok(&db, &delivery_sql(3000, 1, "pending", "NULL")).await;

    // 5. the report of a run
    must_fail(&db, &format!("UPDATE run SET report = 'loud' WHERE id = '{}'", id(600)), "run_report_check").await;
    must_fail(&db, &format!("UPDATE run SET report = 'message' WHERE id = '{}'", id(601)), "run_report_check").await;
    ok(&db, &format!("UPDATE run SET report = 'message' WHERE id = '{}'", id(600))).await;

    // 6. a deleted channel keeps its deliveries
    ok(&db, &format!("DELETE FROM delivery_channel WHERE id = '{}'", id(1))).await;
    assert!(
        support::scalar_bool(&db, "SELECT count(*) = 1 AND bool_and(channel_id IS NULL) AS v FROM outbox_delivery").await,
        "the delivery must stay with a NULL channel_id"
    );
}

#[tokio::test]
async fn seq_increases_in_insert_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping outbox_schema_pg: Docker unavailable");
        return;
    };
    seed(&db).await;
    ok(&db, &message_sql(3000, "message", false)).await;
    ok(&db, &message_sql(3001, "message", false)).await;
    let sql = format!(
        "SELECT (SELECT seq FROM outbox_message WHERE id = '{}') > (SELECT seq FROM outbox_message WHERE id = '{}') AS v",
        id(3001),
        id(3000)
    );
    assert!(support::scalar_bool(&db, &sql).await, "the second message must have the higher seq");
}

#[tokio::test]
async fn the_migration_goes_down_and_up_again() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping outbox_schema_pg: Docker unavailable");
        return;
    };
    Migrator::down(&db, Some(13))
        .await
        .expect("down of m0021, m0020, m0019, m0018, m0017, m0016, m0015, m0014, m0013, m0012, m0011, m0010 and m0009");
    for table in ["delivery_settings", "delivery_channel", "outbox_message", "outbox_delivery"] {
        let sql = format!("SELECT to_regclass('{table}') IS NULL AS v");
        assert!(support::scalar_bool(&db, &sql).await, "{table} must be dropped");
    }
    let col = "SELECT count(*) = 0 AS v FROM information_schema.columns WHERE table_name = 'run' AND column_name = 'report'";
    assert!(support::scalar_bool(&db, col).await, "run.report must be dropped");
    Migrator::up(&db, None).await.expect("up applies m0009 again");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('outbox_delivery') IS NOT NULL AS v").await);
}
