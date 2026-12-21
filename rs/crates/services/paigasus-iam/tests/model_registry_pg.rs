// SPDX-License-Identifier: Apache-2.0

//! Migration m0023 (the model registry tables) against real Postgres. Each test starts its own
//! container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use paigasus_iam::adapters::persistence::Migrator;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, RuntimeErr, Statement};
use sea_orm_migration::MigratorTrait;

const ORG: &str = "00000000-0000-0000-0000-000000000001";
const TEAM: &str = "00000000-0000-0000-0000-000000000031";
const TEAM2: &str = "00000000-0000-0000-0000-000000000032";
const PROJECT: &str = "00000000-0000-0000-0000-000000000041";
const CRED: &str = "00000000-0000-0000-0000-0000000000c1";

async fn run(db: &DatabaseConnection, sql: &str) -> Result<(), DbErr> {
    db.execute_unprepared(sql).await.map(|_| ())
}

async fn ok(db: &DatabaseConnection, sql: &str) {
    run(db, sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// The SQLSTATE of a failed statement.
fn sqlstate(e: &DbErr) -> String {
    let inner = match e {
        DbErr::Exec(RuntimeErr::SqlxError(err)) | DbErr::Query(RuntimeErr::SqlxError(err)) => err,
        other => panic!("not a SQL error: {other}"),
    };
    inner.as_database_error().and_then(|d| d.code().map(|c| c.into_owned())).expect("a database error code")
}

async fn refused(db: &DatabaseConnection, sql: &str, state: &str) {
    let e = run(db, sql).await.expect_err(&format!("expected a refusal: {sql}"));
    assert_eq!(sqlstate(&e), state, "{sql}: {e}");
}

async fn count(db: &DatabaseConnection, table: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT count(*) AS n FROM {table}")))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap()
}

async fn tables_exist(db: &DatabaseConnection) -> [bool; 3] {
    let mut out = [false; 3];
    for (i, t) in ["model_credential", "model", "model_grant"].into_iter().enumerate() {
        out[i] = db
            .query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT to_regclass('{t}') IS NOT NULL AS present")))
            .await
            .unwrap()
            .unwrap()
            .try_get::<bool>("", "present")
            .unwrap();
    }
    out
}

/// An organization, two teams and one project (in the first team).
async fn seed_tenancy(db: &DatabaseConnection) {
    ok(
        db,
        &format!(
            r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{ORG}', 'prn:pgs:iam:::organization/{ORG}', 'acme', 'Acme', 'active', now(), now())"#
        ),
    )
    .await;
    for (t, slug) in [(TEAM, "core"), (TEAM2, "ops")] {
        ok(
            db,
            &format!(
                r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
                   VALUES ('{t}', '{ORG}', 'prn:pgs:iam:::team/{t}', '{slug}', '{slug}', 'active', now(), now())"#
            ),
        )
        .await;
    }
    ok(
        db,
        &format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{PROJECT}', '{TEAM}', '{ORG}', 'prn:pgs:iam:::project/{PROJECT}', 'svc', 'Svc', 'active', now(), now())"#
        ),
    )
    .await;
}

/// A credential insert. `scope` is the extra columns and values, such as `team_id` and the id.
fn credential(id: &str, name: &str, provider: &str, base_url: &str, secret: &str, scope: (&str, &str)) -> String {
    let (cols, vals) = scope;
    format!(
        "INSERT INTO model_credential (id, org_id{cols}, name, name_key, provider, base_url, state, source_kind, sealed_secret, \
         created_at, updated_at, created_by, updated_by) \
         VALUES ('{id}', '{ORG}'{vals}, '{name}', lower('{name}'), '{provider}', {base_url}, 'active', 'sealed', {secret}, now(), now(), 'u', 'u')"
    )
}

const ORG_SCOPE: (&str, &str) = ("", "");

fn model(id: &str, name: &str, cred: &str, max_out: i32, ctx: i32, scope: (&str, &str)) -> String {
    let (cols, vals) = scope;
    format!(
        "INSERT INTO model (id, org_id{cols}, name, credential_id, vendor_model, state, max_output_tokens, context_window_tokens, \
         price_input, created_at, updated_at, created_by, updated_by) \
         VALUES ('{id}', '{ORG}'{vals}, '{name}', '{cred}', 'vendor-x', 'active', {max_out}, {ctx}, 3.0, now(), now(), 'u', 'u')"
    )
}

fn uid(n: u32) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

fn grant(id: &str, model_id: &str, team: Option<&str>, project: Option<&str>) -> String {
    let t = team.map_or("NULL".to_string(), |v| format!("'{v}'"));
    let p = project.map_or("NULL".to_string(), |v| format!("'{v}'"));
    format!(
        "INSERT INTO model_grant (id, org_id, model_id, team_id, project_id, created_at, created_by) \
         VALUES ('{id}', '{ORG}', '{model_id}', {t}, {p}, now(), 'u')"
    )
}

async fn seed_org_credential(db: &DatabaseConnection) {
    seed_tenancy(db).await;
    ok(db, &credential(CRED, "main", "anthropic", "NULL", "'\\x01'::bytea", ORG_SCOPE)).await;
}

#[tokio::test]
async fn the_migration_creates_and_drops_the_three_tables() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    assert_eq!(tables_exist(&db).await, [true; 3]);
    Migrator::down(&db, Some(support::steps_down_to("m0022_invitation"))).await.expect("m0023 down");
    assert_eq!(tables_exist(&db).await, [false; 3]);
    Migrator::up(&db, None).await.expect("m0023 up again");
    assert_eq!(tables_exist(&db).await, [true; 3]);
}

#[tokio::test]
async fn a_credential_with_a_team_and_a_project_is_refused_by_the_check() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let both = (", team_id, project_id", format!(", '{TEAM}', '{PROJECT}'"));
    refused(&db, &credential(CRED, "main", "anthropic", "NULL", "'\\x01'::bytea", (both.0, &both.1)), "23514").await;
    let team_only = (", team_id", format!(", '{TEAM}'"));
    ok(&db, &credential(CRED, "main", "anthropic", "NULL", "'\\x01'::bytea", (team_only.0, &team_only.1))).await;
}

#[tokio::test]
async fn a_sealed_credential_without_a_blob_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    refused(&db, &credential(CRED, "main", "anthropic", "NULL", "NULL", ORG_SCOPE), "23514").await;
}

#[tokio::test]
async fn an_openai_compatible_credential_without_a_base_url_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    refused(&db, &credential(CRED, "main", "openai_compatible", "NULL", "'\\x01'::bytea", ORG_SCOPE), "23514").await;
    ok(&db, &credential(CRED, "main", "openai_compatible", "'https://llm.example'", "'\\x01'::bytea", ORG_SCOPE)).await;
}

#[tokio::test]
async fn a_model_named_scripted_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    refused(&db, &model(&uid(0xa1), "scripted", CRED, 1000, 8000, ORG_SCOPE), "23514").await;
    ok(&db, &model(&uid(0xa1), "claude-sonnet", CRED, 1000, 8000, ORG_SCOPE)).await;
}

#[tokio::test]
async fn a_context_window_below_max_output_plus_two_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    refused(&db, &model(&uid(0xa1), "m1", CRED, 1000, 1001, ORG_SCOPE), "23514").await;
    ok(&db, &model(&uid(0xa1), "m1", CRED, 1000, 1002, ORG_SCOPE)).await;
    refused(&db, &model(&uid(0xa2), "m2", CRED, 1000, 2_000_001, ORG_SCOPE), "23514").await;
}

#[tokio::test]
async fn two_org_models_with_the_same_name_are_refused_and_a_team_model_with_that_name_is_accepted() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    ok(&db, &model(&uid(0xa1), "fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    refused(&db, &model(&uid(0xa2), "fast", CRED, 1000, 8000, ORG_SCOPE), "23505").await;
    // Model names keep the exact case, so a different case is a different name.
    ok(&db, &model(&uid(0xa3), "Fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    let team = (", team_id", format!(", '{TEAM}'"));
    ok(&db, &model(&uid(0xa4), "fast", CRED, 1000, 8000, (team.0, &team.1))).await;
    refused(&db, &model(&uid(0xa5), "fast", CRED, 1000, 8000, (team.0, &team.1)), "23505").await;
}

#[tokio::test]
async fn a_grant_with_neither_or_both_grantees_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    let m = uid(0xa1);
    ok(&db, &model(&m, "fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    refused(&db, &grant(&uid(0xb1), &m, None, None), "23514").await;
    refused(&db, &grant(&uid(0xb2), &m, Some(TEAM), Some(PROJECT)), "23514").await;
    ok(&db, &grant(&uid(0xb3), &m, Some(TEAM), None)).await;
}

#[tokio::test]
async fn a_duplicate_grant_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    let m = uid(0xa1);
    ok(&db, &model(&m, "fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    ok(&db, &grant(&uid(0xb1), &m, Some(TEAM), None)).await;
    refused(&db, &grant(&uid(0xb2), &m, Some(TEAM), None), "23505").await;
    ok(&db, &grant(&uid(0xb3), &m, None, Some(PROJECT))).await;
    refused(&db, &grant(&uid(0xb4), &m, None, Some(PROJECT)), "23505").await;
    ok(&db, &grant(&uid(0xb5), &m, Some(TEAM2), None)).await;
}

#[tokio::test]
async fn deleting_a_credential_that_a_model_uses_fails_with_restrict() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    ok(&db, &model(&uid(0xa1), "fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    refused(&db, &format!("DELETE FROM model_credential WHERE id = '{CRED}'"), "23503").await;
    ok(&db, &format!("DELETE FROM model WHERE id = '{}'", uid(0xa1))).await;
    ok(&db, &format!("DELETE FROM model_credential WHERE id = '{CRED}'")).await;
}

#[tokio::test]
async fn a_raw_delete_of_a_team_removes_its_models_credentials_and_the_grants_it_received() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    let team = (", team_id", format!(", '{TEAM}'"));
    let team_cred = uid(0xc2);
    ok(&db, &credential(&team_cred, "team-key", "anthropic", "NULL", "'\\x01'::bytea", (team.0, &team.1))).await;
    ok(&db, &model(&uid(0xa1), "team-model", &team_cred, 1000, 8000, (team.0, &team.1))).await;
    // An org model granted to the team, and one granted to another team, stay or go by grantee.
    let org_model = uid(0xa2);
    ok(&db, &model(&org_model, "org-model", CRED, 1000, 8000, ORG_SCOPE)).await;
    ok(&db, &grant(&uid(0xb1), &org_model, Some(TEAM), None)).await;
    ok(&db, &grant(&uid(0xb2), &org_model, Some(TEAM2), None)).await;
    // A project is a child of the team, so the project goes with the team.
    ok(&db, &grant(&uid(0xb3), &org_model, None, Some(PROJECT))).await;
    assert_eq!((count(&db, "model_credential").await, count(&db, "model").await, count(&db, "model_grant").await), (2, 2, 3));

    // Archive-only in the service. The raw delete tests the foreign keys only. The project row
    // references the team, so it goes first when its `team_id` has no cascade.
    let del = run(&db, &format!(r#"DELETE FROM "team" WHERE id = '{TEAM}'"#)).await;
    if let Err(e) = &del {
        panic!("team delete failed with SQLSTATE {}: {e}", sqlstate(e));
    }
    assert_eq!(count(&db, "model_credential").await, 1, "the team credential is gone, the org credential stays");
    assert_eq!(count(&db, "model").await, 1, "the team model is gone, the org model stays");
    assert_eq!(count(&db, "model_grant").await, 1, "only the grant to the other team stays");
}
