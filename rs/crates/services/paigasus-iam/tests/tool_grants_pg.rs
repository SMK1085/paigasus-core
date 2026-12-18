// SPDX-License-Identifier: Apache-2.0

//! Migration m0021 (the tool grant tables) against real Postgres (SMA-917). Each test starts its
//! own container and seeds one organization.
//!
//! Runs against an ephemeral Postgres in Docker. In CI (`CI` env set) a missing Docker daemon is
//! a HARD FAILURE; on a Docker-less laptop the test skips (returns) with a note.

mod support;

use paigasus_iam::adapters::persistence::Migrator;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

const TABLES: [&str; 5] = ["tool_grant_state", "tool_grant", "tool_grant_entry", "tool_grant_set_version", "tool_catalog_first_seen"];

async fn raw(db: &DatabaseConnection, sql: String) -> Result<(), sea_orm::DbErr> {
    db.execute_raw(Statement::from_string(DbBackend::Postgres, sql)).await.map(|_| ())
}

async fn table_exists(db: &DatabaseConnection, table: &str) -> bool {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT to_regclass('{table}') IS NOT NULL AS present")))
        .await
        .unwrap()
        .unwrap()
        .try_get::<bool>("", "present")
        .unwrap()
}

async fn down_to_m0020(db: &DatabaseConnection) {
    Migrator::down(db, Some(support::steps_down_to("m0020_mcp_server"))).await.expect("down to m0020");
}

#[tokio::test]
async fn m0021_creates_the_grant_tables_and_backfills_first_seen() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    down_to_m0020(&db).await;
    for t in TABLES {
        assert!(!table_exists(&db, t).await, "{t} must not exist at m0020");
    }
    let org = support::seed_org_ref(&db).await.resource_uuid();
    raw(
        &db,
        format!(
            "INSERT INTO tool_catalog_entry (org_id, name_key, display_name, kind, input_schema, cedar_input_type, dropped_fields, source, created_at, updated_at) \
             VALUES ('{org}', 'web_search', 'web_search', 'custom', NULL, '{{}}'::jsonb, '[]'::jsonb, 'manual', now(), now())"
        ),
    )
    .await
    .unwrap();
    Migrator::up(&db, None).await.expect("m0021 up");
    for t in TABLES {
        assert!(table_exists(&db, t).await, "{t} must exist after m0021");
    }
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT name_key, catalog_revision FROM tool_catalog_first_seen WHERE org_id = '{org}'"),
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String>("", "name_key").unwrap(), "web_search");
    assert_eq!(rows[0].try_get::<i64>("", "catalog_revision").unwrap(), 0);
}

#[tokio::test]
async fn m0021_refuses_a_live_tenant_set_with_a_grant_id() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    down_to_m0020(&db).await;
    let org = support::seed_org_ref(&db).await.resource_uuid();
    raw(
        &db,
        format!(
            "INSERT INTO tool_policy_set_version (kind, org_id, version, source, compiled, compiler_generation, schema_revision, catalog_revision, status, origin, created_by, created_at) \
             VALUES ('tenant', '{org}', 1, '@id(\"grant/x\") forbid(principal, action, resource);', '\\x00', 1, 3, 0, 'live', 'save', 't', now())"
        ),
    )
    .await
    .unwrap();
    let err = Migrator::up(&db, None).await.expect_err("m0021 must refuse the live set");
    let text = err.to_string();
    assert!(text.contains("reserved @id prefix \"grant/\""), "unexpected error: {text}");
    assert!(text.contains(&org.to_string()), "the error must name the organization: {text}");
}

#[tokio::test]
async fn m0021_down_drops_the_tables() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    for t in TABLES {
        assert!(table_exists(&db, t).await, "{t} must exist at the tip");
    }
    down_to_m0020(&db).await;
    for t in TABLES {
        assert!(!table_exists(&db, t).await, "{t} must be gone after down");
    }
    Migrator::up(&db, None).await.expect("m0021 up again");
    assert!(table_exists(&db, "tool_grant_set_version").await);
}

#[tokio::test]
async fn a_grant_version_at_the_limit_is_refused_by_the_check() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org: Uuid = support::seed_org_ref(&db).await.resource_uuid();
    let insert = |version: i64| {
        format!(
            "INSERT INTO tool_grant_set_version (org_id, version, cedar, bytes, origin, created_at, created_by) \
             VALUES ('{org}', {version}, '', 0, 'grant_change', now(), 't')"
        )
    };
    raw(&db, insert(4_294_967_295)).await.expect("the largest legal version is accepted");
    let err = raw(&db, insert(4_294_967_296)).await.expect_err("2^32 must be refused");
    assert!(err.to_string().contains("violates check constraint"), "unexpected error: {err}");
}
