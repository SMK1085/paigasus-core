// SPDX-License-Identifier: Apache-2.0

//! Migration m0024 (the model registry tables) against real Postgres. Each test starts its own
//! container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::{Migrator, PgModelRegistryRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::UnitOfWork;
use paigasus_iam_core::model_registry::{
    ApiSupport, CallerScope, CredentialRow, GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelProvider, ModelRegistryRepository, ModelRow, OwnerScope, Prices, RecordState, RouteSet, ScopeNames,
    SealedBlobs, SourceKind, parse_price, resolve,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, RuntimeErr, Statement};
use sea_orm_migration::MigratorTrait;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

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
    Migrator::down(&db, Some(support::steps_down_to("m0023_invitation_link"))).await.expect("m0024 down");
    assert_eq!(tables_exist(&db).await, [false; 3]);
    Migrator::up(&db, None).await.expect("m0024 up again");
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

fn id(n: u32) -> Uuid {
    Uuid::parse_str(&uid(n)).unwrap()
}

fn org_id() -> Uuid {
    Uuid::parse_str(ORG).unwrap()
}

fn cred_row(n: u32, owner: OwnerScope, name: &str, state: RecordState) -> CredentialRow {
    let now = Utc::now();
    CredentialRow {
        id: id(n),
        org: org_id(),
        owner,
        name: name.to_string(),
        provider: ModelProvider::Anthropic,
        base_url: None,
        state,
        source_kind: SourceKind::Sealed,
        sealed: Some(vec![1, 2, 3, n as u8]),
        secret_hint: Some("abcd".to_string()),
        generation: 1,
        created_at: now,
        updated_at: now,
        created_by: "creator".to_string(),
        updated_by: "creator".to_string(),
    }
}

fn model_row(n: u32, owner: OwnerScope, name: &str, credential: u32, state: RecordState) -> ModelRow {
    let now = Utc::now();
    ModelRow {
        id: id(n),
        org: org_id(),
        owner,
        name: name.to_string(),
        credential_id: id(credential),
        vendor_model: "vendor-x".to_string(),
        state,
        max_output_tokens: 1000,
        context_window_tokens: 8000,
        prices: Prices::default(),
        api_support: None,
        ask_stream_usage: false,
        created_at: now,
        updated_at: now,
        created_by: "creator".to_string(),
        updated_by: "creator".to_string(),
    }
}

async fn put_credential(db: &DatabaseConnection, repo: &PgModelRegistryRepository, row: &CredentialRow) {
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.upsert_credential_in(&*tx, row).await.unwrap();
    tx.commit().await.unwrap();
}

async fn put_model(db: &DatabaseConnection, repo: &PgModelRegistryRepository, row: &ModelRow) {
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.upsert_model_in(&*tx, row).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn upsert_then_list_round_trips_a_credential_and_a_model_with_prices() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let c = cred_row(0xc1, OwnerScope::Org, "Main", RecordState::Active);
    put_credential(&db, &repo, &c).await;
    let mut m = model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active);
    m.prices = Prices {
        input: Some(parse_price("0.075").unwrap()),
        output: Some(parse_price("15.000000").unwrap()),
        cache_read: Some(parse_price("0").unwrap()),
        cache_write: None,
    };
    put_model(&db, &repo, &m).await;

    let creds = repo.credentials(org_id(), OwnerScope::Org).await.unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].name, "Main");
    assert_eq!(creds[0].sealed, c.sealed);
    assert_eq!(creds[0].generation, 1);
    let models = repo.models(org_id(), OwnerScope::Org).await.unwrap();
    assert_eq!(models.len(), 1);
    let p = &models[0].row.prices;
    assert_eq!(p.input.as_ref().map(|d| d.as_str()), Some("0.075"));
    assert_eq!(p.output.as_ref().map(|d| d.as_str()), Some("15"));
    assert_eq!(p.cache_read.as_ref().map(|d| d.as_str()), Some("0"), "zero is a price");
    assert_eq!(p.cache_write, None, "absent stays absent");
    assert_eq!(repo.model_by_id(id(0xa1)).await.unwrap().unwrap().prices, *p);
    assert!(repo.model_by_id(id(0xa9)).await.unwrap().is_none());

    // An update keeps the creation stamp and the owner, and replaces the rest.
    let mut c2 = c.clone();
    c2.generation = 2;
    c2.created_by = "someone-else".to_string();
    c2.owner = OwnerScope::Team(id(0x31));
    put_credential(&db, &repo, &c2).await;
    let got = repo.credentials(org_id(), OwnerScope::Org).await.unwrap();
    assert_eq!((got[0].generation, got[0].created_by.as_str()), (2, "creator"));
    let mut m2 = m.clone();
    m2.prices.input = None;
    m2.state = RecordState::Disabled;
    put_model(&db, &repo, &m2).await;
    let got = repo.model_by_id(id(0xa1)).await.unwrap().unwrap();
    assert_eq!((got.prices.input, got.state), (None, RecordState::Disabled));

    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    assert_eq!(repo.models_using_credential_in(&*tx, id(0xc1)).await.unwrap(), vec!["fast".to_string()]);
    assert!(repo.credential_by_id_in(&*tx, org_id(), id(0xc1)).await.unwrap().is_some());
    assert!(repo.delete_model_in(&*tx, id(0xa1)).await.unwrap());
    assert!(!repo.delete_model_in(&*tx, id(0xa1)).await.unwrap());
    assert!(repo.delete_credential_in(&*tx, id(0xc1)).await.unwrap());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn grants_insert_once_count_list_and_delete() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active)).await;
    let g = |n: u32, grantee| GrantRow {
        id: id(n),
        org: org_id(),
        model_id: id(0xa1),
        grantee,
        created_at: Utc::now(),
        created_by: "u".to_string(),
    };
    let team = Grantee::Team(id(0x31));
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    assert!(repo.insert_grant_in(&*tx, &g(0xb1, team)).await.unwrap());
    assert!(!repo.insert_grant_in(&*tx, &g(0xb2, team)).await.unwrap(), "a duplicate is not inserted");
    assert!(repo.insert_grant_in(&*tx, &g(0xb3, Grantee::Project(id(0x41)))).await.unwrap());
    assert_eq!(repo.grant_count_in(&*tx, org_id()).await.unwrap(), 2);
    tx.commit().await.unwrap();
    assert_eq!(repo.grants_with_models(GrantFilter::Model(id(0xa1))).await.unwrap().0.len(), 2);
    assert_eq!(repo.grants_with_models(GrantFilter::Grantee(team)).await.unwrap().0.len(), 1);
    let tx = uow.begin().await.unwrap();
    assert!(repo.delete_grant_in(&*tx, id(0xa1), team).await.unwrap());
    assert!(!repo.delete_grant_in(&*tx, id(0xa1), team).await.unwrap());
    tx.commit().await.unwrap();
    let (grants, models) = repo.grants_with_models(GrantFilter::Grantee(team)).await.unwrap();
    assert!(grants.is_empty() && models.is_empty());
}

/// Each filter gives the grants oldest first, and each granted model one time, by name.
#[tokio::test]
async fn grants_with_models_joins_each_filter() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let (team, team2, project) = (id(0x31), id(0x32), id(0x41));
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_credential(&db, &repo, &cred_row(0xc2, OwnerScope::Org, "spare", RecordState::Disabled)).await;
    put_credential(&db, &repo, &cred_row(0xc3, OwnerScope::Team(team), "team-key", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "shared", 0xc1, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa2, OwnerScope::Team(team), "team-only", 0xc3, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa3, OwnerScope::Org, "off", 0xc1, RecordState::Disabled)).await;
    put_model(&db, &repo, &model_row(0xa4, OwnerScope::Org, "nokey", 0xc2, RecordState::Active)).await;

    // The ids fall as the creation time rises, so an order by id alone fails.
    let start = Utc::now();
    let g = |n: u32, model: u32, grantee, second: i64| GrantRow {
        id: id(n),
        org: org_id(),
        model_id: id(model),
        grantee,
        created_at: start + chrono::Duration::seconds(second),
        created_by: "u".to_string(),
    };
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    for row in [
        g(0xb5, 0xa1, Grantee::Team(team), 1),
        g(0xb4, 0xa4, Grantee::Team(team2), 2),
        g(0xb3, 0xa3, Grantee::Team(team), 3),
        g(0xb2, 0xa1, Grantee::Team(team2), 4),
        g(0xb1, 0xa2, Grantee::Project(project), 5),
    ] {
        assert!(repo.insert_grant_in(&*tx, &row).await.unwrap());
    }
    tx.commit().await.unwrap();

    let owner = |owner| GrantFilter::Owner { org: org_id(), owner };
    let read = |filter| {
        let repo = repo.clone();
        async move {
            let (grants, models) = repo.grants_with_models(filter).await.unwrap();
            let grants: Vec<Uuid> = grants.iter().map(|g| g.id).collect();
            (grants, models)
        }
    };
    let ids = |all: &[u32]| all.iter().map(|n| id(*n)).collect::<Vec<_>>();
    let row = |n: u32, owner, name: &str, state, credential_state| GrantedModelRow {
        id: id(n),
        org: org_id(),
        owner,
        name: name.to_string(),
        provider: ModelProvider::Anthropic,
        state,
        credential_state,
    };
    let on = RecordState::Active;
    let off_state = RecordState::Disabled;
    let shared = row(0xa1, OwnerScope::Org, "shared", on, on);
    let team_only = row(0xa2, OwnerScope::Team(team), "team-only", on, on);
    let off = row(0xa3, OwnerScope::Org, "off", off_state, on);
    let nokey = row(0xa4, OwnerScope::Org, "nokey", on, off_state);

    assert_eq!(read(GrantFilter::Model(id(0xa1))).await, (ids(&[0xb5, 0xb2]), vec![shared.clone()]));
    assert_eq!(read(GrantFilter::Grantee(Grantee::Team(team))).await, (ids(&[0xb5, 0xb3]), vec![off.clone(), shared.clone()]));
    assert_eq!(read(GrantFilter::Grantee(Grantee::Team(team2))).await, (ids(&[0xb4, 0xb2]), vec![nokey.clone(), shared.clone()]));
    assert_eq!(read(GrantFilter::Grantee(Grantee::Project(project))).await, (ids(&[0xb1]), vec![team_only.clone()]));
    assert_eq!(read(owner(OwnerScope::Org)).await, (ids(&[0xb5, 0xb4, 0xb3, 0xb2]), vec![nokey, off, shared]));
    assert_eq!(read(owner(OwnerScope::Team(team))).await, (ids(&[0xb1]), vec![team_only]));
    assert_eq!(read(owner(OwnerScope::Team(team2))).await, (vec![], vec![]));
    assert_eq!(read(owner(OwnerScope::Project(project))).await, (vec![], vec![]));
    assert_eq!(
        read(GrantFilter::Owner {
            org: id(0x999),
            owner: OwnerScope::Org
        })
        .await,
        (vec![], vec![])
    );
}

#[tokio::test]
async fn two_concurrent_inserts_serialise_on_the_org_lock() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());

    let tx1 = uow.begin().await.unwrap();
    repo.lock_org(&*tx1, org_id()).await.unwrap();
    assert!(repo.credentials_in(&*tx1, org_id(), OwnerScope::Org).await.unwrap().is_empty());

    let (db2, repo2) = (db.clone(), repo.clone());
    let second = tokio::spawn(async move {
        let uow2 = SeaOrmUnitOfWork::new(db2);
        let tx2 = uow2.begin().await.unwrap();
        repo2.lock_org(&*tx2, org_id()).await.unwrap();
        let seen = repo2.credentials_in(&*tx2, org_id(), OwnerScope::Org).await.unwrap().len();
        tx2.commit().await.unwrap();
        seen
    });

    let mut waiting = false;
    for _ in 0..50 {
        let n = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT count(*) AS n FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())".to_string(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        if n > 0 {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(waiting, "no ungranted advisory lock appeared within 5 s");
    assert!(!second.is_finished(), "the second lock_org must wait for the first transaction");

    repo.upsert_credential_in(&*tx1, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await.unwrap();
    tx1.commit().await.unwrap();

    // After the commit the second transaction sees the row of the first.
    assert_eq!(second.await.unwrap(), 1);
}

#[tokio::test]
async fn route_set_keeps_disabled_models_and_omits_archived_scopes_and_blobs_of_disabled_credentials() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let team = OwnerScope::Team(id(0x31));
    let team2 = OwnerScope::Team(id(0x32));
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_credential(&db, &repo, &cred_row(0xc2, OwnerScope::Org, "off", RecordState::Disabled)).await;
    put_credential(&db, &repo, &cred_row(0xc3, team2, "ops-key", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active)).await;
    // A disabled model stays in the set so that it shadows the lower levels.
    put_model(&db, &repo, &model_row(0xa2, OwnerScope::Org, "retired", 0xc1, RecordState::Disabled)).await;
    put_model(&db, &repo, &model_row(0xa3, OwnerScope::Org, "on-off-key", 0xc2, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa4, team2, "ops-model", 0xc3, RecordState::Active)).await;
    put_credential(&db, &repo, &cred_row(0xc4, team, "core-key", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa5, team, "core-model", 0xc4, RecordState::Active)).await;

    let (set, blobs) = repo.route_set(org_id()).await.unwrap();
    assert_eq!(set.org, org_id());
    let mut names: Vec<(&str, RecordState)> = set.models.iter().map(|m| (m.name.as_str(), m.state)).collect();
    names.sort_by_key(|(n, _)| *n);
    assert_eq!(
        names,
        vec![
            ("core-model", RecordState::Active),
            ("fast", RecordState::Active),
            ("on-off-key", RecordState::Active),
            ("ops-model", RecordState::Active),
            ("retired", RecordState::Disabled)
        ]
    );
    assert_eq!(set.credentials.len(), 4, "a disabled credential is in the set, with its state");
    assert!(set.credentials.iter().any(|c| c.id == id(0xc2) && c.state == RecordState::Disabled));
    assert!(blobs.contains_key(&id(0xc1)));
    assert!(!blobs.contains_key(&id(0xc2)), "no blob of a disabled credential");
    assert_eq!(blobs.len(), 3);

    // Archive team 2: its model and credential leave the set.
    ok(&db, &format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#)).await;
    let (set, blobs) = repo.route_set(org_id()).await.unwrap();
    assert!(set.models.iter().all(|m| m.name != "ops-model"));
    assert!(set.credentials.iter().all(|c| c.id != id(0xc3)));
    assert!(!blobs.contains_key(&id(0xc3)));
    assert_eq!(set.models.len(), 4);

    // Archive the org: nothing stays.
    ok(&db, &format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{ORG}'"#)).await;
    let (set, blobs) = repo.route_set(org_id()).await.unwrap();
    assert!(set.models.is_empty() && set.credentials.is_empty() && blobs.is_empty());
}

#[tokio::test]
async fn route_set_lists_the_parent_team_of_each_project_that_owns_a_model_or_receives_a_grant() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let other_project = uid(0x42);
    ok(
        &db,
        &format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{other_project}', '{TEAM2}', '{ORG}', 'prn:pgs:iam:::project/{other_project}', 'other', 'Other', 'active', now(), now())"#
        ),
    )
    .await;
    let unrelated = uid(0x43);
    ok(
        &db,
        &format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{unrelated}', '{TEAM2}', '{ORG}', 'prn:pgs:iam:::project/{unrelated}', 'unrel', 'Unrel', 'active', now(), now())"#
        ),
    )
    .await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let project = OwnerScope::Project(id(0x41));
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_credential(&db, &repo, &cred_row(0xc5, project, "proj-key", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa5, project, "proj-model", 0xc5, RecordState::Active)).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    let grant = GrantRow {
        id: id(0xb1),
        org: org_id(),
        model_id: id(0xa1),
        grantee: Grantee::Project(id(0x42)),
        created_at: Utc::now(),
        created_by: "u".to_string(),
    };
    assert!(repo.insert_grant_in(&*tx, &grant).await.unwrap());
    tx.commit().await.unwrap();

    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert_eq!(set.project_teams.len(), 2, "the unrelated project is not listed");
    assert_eq!(set.project_teams.get(&id(0x41)), Some(&id(0x31)));
    assert_eq!(set.project_teams.get(&id(0x42)), Some(&id(0x32)));
    assert_eq!(set.grants.len(), 1);
}

#[tokio::test]
async fn debug_of_a_credential_row_does_not_show_the_blob() {
    let mut c = cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active);
    // Fixed times: the text is the same on every run.
    let at = chrono::DateTime::<Utc>::from_timestamp(1_700_000_000, 0).unwrap();
    c.created_at = at;
    c.updated_at = at;
    c.sealed = Some(vec![0xde, 0xad, 0xbe, 0xef, 0x07]);
    let text = format!("{c:?}");
    assert!(text.contains("sealed: <sealed 5 bytes>"), "{text}");
    for leak in ["[222, 173, 190, 239, 7]", "222, 173", "de, ad", "dead", "0xde"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
}

#[tokio::test]
async fn route_set_leaves_out_models_and_grants_of_archived_projects_and_of_projects_in_an_archived_team() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    // PROJECT (0x41) is in TEAM. Project 0x42 is in TEAM2. Project 0x43 is in TEAM.
    for (p, team, slug) in [(0x42u32, TEAM2, "p2"), (0x43, TEAM, "p3")] {
        let p = uid(p);
        ok(
            &db,
            &format!(
                r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
                   VALUES ('{p}', '{team}', '{ORG}', 'prn:pgs:iam:::project/{p}', '{slug}', '{slug}', 'active', now(), now())"#
            ),
        )
        .await;
    }
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active)).await;
    for (n, p) in [(0xc2u32, 0x41u32), (0xc3, 0x42), (0xc4, 0x43)] {
        put_credential(&db, &repo, &cred_row(n, OwnerScope::Project(id(p)), &format!("k{n}"), RecordState::Active)).await;
        put_model(&db, &repo, &model_row(n + 0x10, OwnerScope::Project(id(p)), &format!("m{p}"), n, RecordState::Active)).await;
    }
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    for (b, p) in [(0xb1u32, 0x41u32), (0xb2, 0x42), (0xb3, 0x43)] {
        let g = GrantRow {
            id: id(b),
            org: org_id(),
            model_id: id(0xa1),
            grantee: Grantee::Project(id(p)),
            created_at: Utc::now(),
            created_by: "u".to_string(),
        };
        assert!(repo.insert_grant_in(&*tx, &g).await.unwrap());
    }
    tx.commit().await.unwrap();

    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert_eq!((set.models.len(), set.grants.len()), (4, 3));

    // An archived project: its model and the grant to it are left out.
    ok(&db, &format!(r#"UPDATE "project" SET status = 'archived' WHERE id = '{}'"#, uid(0x43))).await;
    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert!(set.models.iter().all(|m| m.name != "m67"), "{:?}", set.models.iter().map(|m| &m.name).collect::<Vec<_>>());
    assert_eq!(set.models.len(), 3);
    assert_eq!(set.grants.len(), 2);
    assert!(set.grants.iter().all(|g| g.grantee != Grantee::Project(id(0x43))));

    // An archived team: the projects in it go too, though their own status is active.
    ok(&db, &format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#)).await;
    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert!(set.models.iter().all(|m| m.owner != OwnerScope::Project(id(0x42))));
    assert_eq!(set.models.len(), 2);
    assert_eq!(set.grants.len(), 1);
    assert_eq!(set.grants[0].grantee, Grantee::Project(id(0x41)));
}

#[tokio::test]
async fn route_set_keeps_a_team_model_granted_to_a_project_and_drops_a_grant_to_an_archived_team() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let team = OwnerScope::Team(id(0x31));
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "main", RecordState::Active)).await;
    put_credential(&db, &repo, &cred_row(0xc2, team, "core-key", RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa2, team, "core-model", 0xc2, RecordState::Active)).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    let g = |n: u32, model: u32, grantee| GrantRow {
        id: id(n),
        org: org_id(),
        model_id: id(model),
        grantee,
        created_at: Utc::now(),
        created_by: "u".to_string(),
    };
    // A team model granted to a project of that team, and an org model granted to team 2.
    assert!(repo.insert_grant_in(&*tx, &g(0xb1, 0xa2, Grantee::Project(id(0x41)))).await.unwrap());
    assert!(repo.insert_grant_in(&*tx, &g(0xb2, 0xa1, Grantee::Team(id(0x32)))).await.unwrap());
    tx.commit().await.unwrap();

    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert_eq!(set.models.len(), 2);
    assert_eq!(set.grants.len(), 2, "both are active");
    assert!(set.grants.iter().any(|g| g.model_id == id(0xa2) && g.grantee == Grantee::Project(id(0x41))));

    ok(&db, &format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#)).await;
    let (set, _) = repo.route_set(org_id()).await.unwrap();
    assert_eq!(set.grants.len(), 1, "the grant to the archived team is left out");
    assert_eq!(set.grants[0].model_id, id(0xa2));
}

/// The callers that `seed_scopes` builds: the org, both teams and all three projects.
const CALLERS: [CallerScope; 6] = [
    CallerScope::Org,
    CallerScope::Team(Uuid::from_u128(0x31)),
    CallerScope::Team(Uuid::from_u128(0x32)),
    CallerScope::Project(Uuid::from_u128(0x41)),
    CallerScope::Project(Uuid::from_u128(0x42)),
    CallerScope::Project(Uuid::from_u128(0x43)),
];

/// Teams 0x31 and 0x32. Projects 0x41 and 0x43 are in team 0x31, project 0x42 is in team 0x32.
/// Each owner has one active credential. The org has one more, disabled credential (0xc2), and
/// project 0x41 has one that no model uses (0xc8).
async fn seed_scopes(db: &DatabaseConnection, repo: &PgModelRegistryRepository) {
    seed_tenancy(db).await;
    for (p, team, slug) in [(0x42u32, TEAM2, "p2"), (0x43, TEAM, "p3")] {
        let p = uid(p);
        ok(
            db,
            &format!(
                r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
                   VALUES ('{p}', '{team}', '{ORG}', 'prn:pgs:iam:::project/{p}', '{slug}', '{slug}', 'active', now(), now())"#
            ),
        )
        .await;
    }
    let team = OwnerScope::Team(id(0x31));
    let team2 = OwnerScope::Team(id(0x32));
    let project = |n: u32| OwnerScope::Project(id(n));
    for (n, owner, name, state) in [
        (0xc1, OwnerScope::Org, "main", RecordState::Active),
        (0xc2, OwnerScope::Org, "off", RecordState::Disabled),
        (0xc3, team, "core-key", RecordState::Active),
        (0xc4, team2, "ops-key", RecordState::Active),
        (0xc5, project(0x41), "p1-key", RecordState::Active),
        (0xc6, project(0x42), "p2-key", RecordState::Active),
        (0xc7, project(0x43), "p3-key", RecordState::Active),
        (0xc8, project(0x41), "unused", RecordState::Active),
    ] {
        put_credential(db, repo, &cred_row(n, owner, name, state)).await;
    }
    for (n, owner, name, credential, state) in [
        (0xa1, OwnerScope::Org, "shared", 0xc1, RecordState::Active),
        (0xa2, OwnerScope::Org, "ungranted", 0xc1, RecordState::Active),
        (0xa3, OwnerScope::Org, "off-key", 0xc2, RecordState::Active),
        (0xa4, team, "core-granted", 0xc3, RecordState::Active),
        (0xa5, team, "core-own", 0xc3, RecordState::Active),
        // A model of another team that project 0x41 has a grant for.
        (0xa6, team2, "ops-model", 0xc4, RecordState::Active),
        (0xa7, project(0x41), "shared", 0xc5, RecordState::Disabled),
        (0xa8, project(0x42), "p2-model", 0xc6, RecordState::Active),
        (0xa9, project(0x43), "p3-model", 0xc7, RecordState::Active),
    ] {
        put_model(db, repo, &model_row(n, owner, name, credential, state)).await;
    }
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    for (n, model, grantee) in [
        (0xb1, 0xa1, Grantee::Team(id(0x31))),
        (0xb2, 0xa1, Grantee::Project(id(0x41))),
        (0xb3, 0xa3, Grantee::Project(id(0x41))),
        (0xb4, 0xa4, Grantee::Project(id(0x41))),
        (0xb5, 0xa6, Grantee::Project(id(0x41))),
    ] {
        let grant = GrantRow {
            id: id(n),
            org: org_id(),
            model_id: id(model),
            grantee,
            created_at: Utc::now(),
            created_by: "u".to_string(),
        };
        assert!(repo.insert_grant_in(&*tx, &grant).await.unwrap());
    }
    tx.commit().await.unwrap();
}

fn sorted(ids: impl Iterator<Item = Uuid>) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = ids.collect();
    out.sort();
    out
}

fn ids(n: &[u32]) -> Vec<Uuid> {
    n.iter().map(|n| id(*n)).collect()
}

fn model_ids(set: &RouteSet) -> Vec<Uuid> {
    sorted(set.models.iter().map(|m| m.id))
}

async fn scoped(repo: &PgModelRegistryRepository, org: Uuid, caller: CallerScope) -> (RouteSet, HashMap<Uuid, Vec<u8>>) {
    repo.scope_route_set(org, caller, SealedBlobs::Include).await.unwrap()
}

fn empty_set(org: Uuid) -> RouteSet {
    RouteSet {
        org,
        credentials: vec![],
        models: vec![],
        grants: vec![],
        project_teams: HashMap::new(),
        scope_names: ScopeNames::default(),
    }
}

#[tokio::test]
async fn scope_route_set_reads_only_the_rows_of_the_caller() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;

    // (models, grants as (model, grantee), credentials, blobs, project_teams)
    type Expected<'a> = (&'a [u32], Vec<(u32, Grantee)>, &'a [u32], &'a [u32], &'a [(u32, u32)]);
    let to_team = Grantee::Team(id(0x31));
    let to_project = Grantee::Project(id(0x41));
    let expected: [Expected; 6] = [
        (&[0xa1, 0xa2, 0xa3], vec![], &[0xc1, 0xc2], &[0xc1], &[]),
        (&[0xa1, 0xa4, 0xa5], vec![(0xa1, to_team)], &[0xc1, 0xc3], &[0xc1, 0xc3], &[]),
        (&[0xa6], vec![], &[0xc4], &[0xc4], &[]),
        (
            &[0xa1, 0xa3, 0xa4, 0xa7],
            vec![(0xa1, to_project), (0xa3, to_project), (0xa4, to_project)],
            &[0xc1, 0xc2, 0xc3, 0xc5],
            &[0xc1, 0xc3, 0xc5],
            &[(0x41, 0x31)],
        ),
        (&[0xa8], vec![], &[0xc6], &[0xc6], &[(0x42, 0x32)]),
        (&[0xa9], vec![], &[0xc7], &[0xc7], &[(0x43, 0x31)]),
    ];
    for (caller, (models, grants, credentials, blob_ids, project_teams)) in CALLERS.into_iter().zip(expected) {
        let (set, blobs) = scoped(&repo, org_id(), caller).await;
        assert_eq!(set.org, org_id(), "{caller:?}");
        assert_eq!(model_ids(&set), ids(models), "models of {caller:?}");
        let got: HashSet<(Uuid, Grantee)> = set.grants.iter().map(|g| (g.model_id, g.grantee)).collect();
        assert_eq!(got, grants.iter().map(|(m, g)| (id(*m), *g)).collect(), "grants of {caller:?}");
        assert_eq!(set.grants.len(), grants.len(), "grants of {caller:?}");
        assert_eq!(sorted(set.credentials.iter().map(|c| c.id)), ids(credentials), "credentials of {caller:?}");
        assert_eq!(sorted(blobs.keys().copied()), ids(blob_ids), "blobs of {caller:?}");
        let teams: HashMap<Uuid, Uuid> = project_teams.iter().map(|(p, t)| (id(*p), id(*t))).collect();
        assert_eq!(set.project_teams, teams, "project_teams of {caller:?}");
    }
}

/// `(name, model, credential, model state, credential state, blob)` of each resolved model.
type ResolvedRow = (String, Uuid, Uuid, RecordState, RecordState, Option<Vec<u8>>);

fn resolved(set: &RouteSet, blobs: &HashMap<Uuid, Vec<u8>>, caller: CallerScope) -> Vec<ResolvedRow> {
    resolve(set, caller)
        .into_iter()
        .map(|(name, r)| (name.to_string(), r.model.id, r.credential.id, r.model.state, r.credential.state, blobs.get(&r.credential.id).cloned()))
        .collect()
}

#[tokio::test]
async fn scope_route_set_resolves_as_the_full_route_set() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    let (full, full_blobs) = repo.route_set(org_id()).await.unwrap();
    for caller in CALLERS {
        let (set, blobs) = scoped(&repo, org_id(), caller).await;
        let want = resolved(&full, &full_blobs, caller);
        assert!(!want.is_empty(), "{caller:?}");
        assert_eq!(resolved(&set, &blobs, caller), want, "{caller:?}");
    }
}

#[tokio::test]
async fn scope_route_set_names_the_team_and_the_project() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;

    let (project_set, _) = scoped(&repo, org_id(), CallerScope::Project(id(0x41))).await;
    assert_eq!(project_set.scope_names, names(0x31, "core", Some("Svc")));
    let (team_set, _) = scoped(&repo, org_id(), CallerScope::Team(id(0x31))).await;
    assert_eq!(team_set.scope_names, names(0x31, "core", None));
    let (org_set, _) = scoped(&repo, org_id(), CallerScope::Org).await;
    assert_eq!(org_set.scope_names, ScopeNames::default());
    assert_eq!(repo.route_set(org_id()).await.unwrap().0.scope_names, ScopeNames::default());
}

fn names(team: u32, team_name: &str, project_name: Option<&str>) -> ScopeNames {
    ScopeNames {
        team_id: Some(id(team)),
        team_name: Some(team_name.to_owned()),
        project_name: project_name.map(str::to_owned),
    }
}

#[tokio::test]
async fn scope_route_set_is_empty_for_a_scope_that_is_not_live() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    let other_org = Uuid::from_u128(2);
    for (org, caller) in [
        (org_id(), CallerScope::Team(id(0x99))),
        (org_id(), CallerScope::Project(id(0x99))),
        (other_org, CallerScope::Org),
        (other_org, CallerScope::Team(id(0x31))),
        (other_org, CallerScope::Project(id(0x41))),
    ] {
        assert_eq!(scoped(&repo, org, caller).await, (empty_set(org), HashMap::new()), "{org} {caller:?}");
    }

    let cases: [(String, &[CallerScope]); 3] = [
        (format!(r#"UPDATE "project" SET status = 'archived' WHERE id = '{}'"#, uid(0x43)), &[CALLERS[5]]),
        // Team 0x32 and project 0x42 in it. The status of the project stays active.
        (format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#), &[CALLERS[2], CALLERS[4]]),
        (format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{ORG}'"#), &[CALLERS[0], CALLERS[1], CALLERS[3]]),
    ];
    for (sql, callers) in cases {
        for caller in callers {
            assert!(!scoped(&repo, org_id(), *caller).await.0.models.is_empty(), "before the archive: {caller:?}");
        }
        ok(&db, &sql).await;
        for caller in callers {
            assert_eq!(scoped(&repo, org_id(), *caller).await, (empty_set(org_id()), HashMap::new()), "{caller:?}");
        }
    }
}

#[tokio::test]
async fn scope_route_set_follows_a_project_to_its_new_team() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    let caller = CallerScope::Project(id(0x41));
    assert_eq!(model_ids(&scoped(&repo, org_id(), caller).await.0), ids(&[0xa1, 0xa3, 0xa4, 0xa7]));

    ok(&db, &format!(r#"UPDATE "project" SET team_id = '{TEAM2}' WHERE id = '{PROJECT}'"#)).await;
    let (set, _) = scoped(&repo, org_id(), caller).await;
    assert_eq!(model_ids(&set), ids(&[0xa1, 0xa3, 0xa6, 0xa7]));
    assert_eq!(set.project_teams, HashMap::from([(id(0x41), id(0x32))]));
    assert_eq!(set.scope_names, names(0x32, "ops", Some("Svc")));
}

#[tokio::test]
async fn scope_route_set_omits_blobs_on_request() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    for caller in CALLERS {
        let (with, blobs) = scoped(&repo, org_id(), caller).await;
        let (without, none) = repo.scope_route_set(org_id(), caller, SealedBlobs::Omit).await.unwrap();
        assert!(!blobs.is_empty() && none.is_empty(), "{caller:?}");
        assert_eq!(without, with, "{caller:?}");
    }
}

/// A second active organization 0x02, with team 0x33 and project 0x44. It has one org credential
/// (0xd1) and one org model (0xe1) with the name `shared`. The team and the project have a grant.
async fn seed_second_org(db: &DatabaseConnection, repo: &PgModelRegistryRepository) {
    let (org, team, project) = (uid(0x02), uid(0x33), uid(0x44));
    ok(
        db,
        &format!(
            r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{org}', 'prn:pgs:iam:::organization/{org}', 'globex', 'Globex', 'active', now(), now())"#
        ),
    )
    .await;
    ok(
        db,
        &format!(
            r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{team}', '{org}', 'prn:pgs:iam:::team/{team}', 'core', 'Core', 'active', now(), now())"#
        ),
    )
    .await;
    ok(
        db,
        &format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{project}', '{team}', '{org}', 'prn:pgs:iam:::project/{project}', 'svc', 'Svc', 'active', now(), now())"#
        ),
    )
    .await;
    let org = id(0x02);
    let credential = CredentialRow {
        org,
        ..cred_row(0xd1, OwnerScope::Org, "main", RecordState::Active)
    };
    put_credential(db, repo, &credential).await;
    let model = ModelRow {
        org,
        ..model_row(0xe1, OwnerScope::Org, "shared", 0xd1, RecordState::Active)
    };
    put_model(db, repo, &model).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    for (n, grantee) in [(0xf1, Grantee::Team(id(0x33))), (0xf2, Grantee::Project(id(0x44)))] {
        let grant = GrantRow {
            id: id(n),
            org,
            model_id: id(0xe1),
            grantee,
            created_at: Utc::now(),
            created_by: "u".to_string(),
        };
        assert!(repo.insert_grant_in(&*tx, &grant).await.unwrap());
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn scope_route_set_reads_only_the_rows_of_the_organization() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    seed_second_org(&db, &repo).await;
    let second = id(0x02);
    for (org, models, credentials, blob_ids) in [(org_id(), &[0xa1, 0xa2, 0xa3][..], &[0xc1, 0xc2][..], &[0xc1][..]), (second, &[0xe1][..], &[0xd1][..], &[0xd1][..])] {
        let (set, blobs) = scoped(&repo, org, CallerScope::Org).await;
        assert_eq!(model_ids(&set), ids(models), "models of {org}");
        assert_eq!(sorted(set.credentials.iter().map(|c| c.id)), ids(credentials), "credentials of {org}");
        assert_eq!(sorted(blobs.keys().copied()), ids(blob_ids), "blobs of {org}");
    }
    // A team or a project of the second organization, with the id of the first organization.
    for caller in [CallerScope::Team(id(0x33)), CallerScope::Project(id(0x44))] {
        assert_eq!(model_ids(&scoped(&repo, second, caller).await.0), ids(&[0xe1]), "control: {caller:?}");
        assert_eq!(scoped(&repo, org_id(), caller).await, (empty_set(org_id()), HashMap::new()), "{caller:?}");
    }
}

/// The value of the column `model.ask_stream_usage`, read with raw SQL.
async fn stored_ask_stream_usage(db: &DatabaseConnection, model_id: Uuid) -> bool {
    let stmt = Statement::from_sql_and_values(DbBackend::Postgres, "SELECT ask_stream_usage FROM model WHERE id = $1", [model_id.into()]);
    db.query_one_raw(stmt).await.unwrap().unwrap().try_get("", "ask_stream_usage").unwrap()
}

#[tokio::test]
async fn the_ask_stream_usage_column_round_trips() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "Main", RecordState::Active)).await;
    // The first write inserts `true`. The second write updates the row to `false`.
    for value in [true, false] {
        let mut m = model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active);
        m.ask_stream_usage = value;
        put_model(&db, &repo, &m).await;
        let listed = repo.models(org_id(), OwnerScope::Org).await.unwrap();
        let (routed, _) = scoped(&repo, org_id(), CallerScope::Org).await;
        assert_eq!(
            (stored_ask_stream_usage(&db, id(0xa1)).await, listed[0].row.ask_stream_usage, routed.models[0].ask_stream_usage),
            (value, value, value)
        );
    }
}

/// A row that an IAM from before m0028 wrote reads `false`. The column default also keeps the
/// insert of such a pod valid during a rolling update.
#[tokio::test]
async fn a_row_of_an_older_version_reads_false() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    Migrator::down(&db, Some(support::steps_down_to("m0027_role_grant_agent_scope"))).await.expect("m0028 down");
    seed_org_credential(&db).await;
    ok(&db, &model(&uid(0xa1), "fast", CRED, 1000, 8000, ORG_SCOPE)).await;
    Migrator::up(&db, None).await.expect("m0028 up again");
    // The older pod writes a second model after the migration.
    ok(&db, &model(&uid(0xa2), "slow", CRED, 1000, 8000, ORG_SCOPE)).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    for n in [0xa1, 0xa2] {
        assert!(!repo.model_by_id(id(n)).await.unwrap().unwrap().ask_stream_usage, "{n:x}");
    }
}

/// `[model_grant_team_idx, model_grant_project_idx]`: true when the index exists.
async fn grantee_indexes(db: &DatabaseConnection) -> [bool; 2] {
    let mut out = [false; 2];
    for (i, name) in ["model_grant_team_idx", "model_grant_project_idx"].into_iter().enumerate() {
        let stmt = Statement::from_sql_and_values(DbBackend::Postgres, "SELECT 1 AS one FROM pg_indexes WHERE tablename = 'model_grant' AND indexname = $1", [name.into()]);
        out[i] = db.query_one_raw(stmt).await.unwrap().is_some();
    }
    out
}

#[tokio::test]
async fn the_migration_creates_and_drops_the_two_grantee_indexes() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    assert_eq!(grantee_indexes(&db).await, [true; 2]);
    Migrator::down(&db, Some(support::steps_down_to("m0024_model_registry"))).await.expect("m0025 down");
    assert_eq!(grantee_indexes(&db).await, [false; 2]);
    Migrator::up(&db, None).await.expect("m0025 up again");
    assert_eq!(grantee_indexes(&db).await, [true; 2]);
}

/// Allows every action. The registry tests below check the commit, not the policy.
struct AllowAllAuthorizer;

#[async_trait::async_trait]
impl paigasus_iam_core::Authorizer for AllowAllAuthorizer {
    async fn is_authorized(&self, _req: &paigasus_iam_core::AccessRequest) -> Result<paigasus_iam_core::Decision, paigasus_iam_core::AuthzError> {
        Ok(paigasus_iam_core::Decision {
            effect: paigasus_iam_core::Effect::Allow,
            determining_policies: vec![],
        })
    }
}

/// A put and a delete of a vendor key against Postgres: the row, one audit entry and one outbox
/// event each, committed together. No audit row holds the secret or its hint.
#[tokio::test]
async fn a_put_and_a_delete_commit_the_row_the_audit_entry_and_the_event() {
    use paigasus_iam::adapters::authz::Generations;
    use paigasus_iam::adapters::clock::SystemClock;
    use paigasus_iam::adapters::id::KernelIdGenerator;
    use paigasus_iam::adapters::persistence::{PgAuditLog, PgOrganizationRepository, PgOutbox, PgProjectRepository, PgTeamRepository};
    use paigasus_iam::application::authorize::Authorize;
    use paigasus_iam::application::models::{FileSealer, ModelLimits, ModelRegistryDeps, ModelRegistryService, SecretInput};
    use paigasus_iam::application::tenancy_nodes::TenancyNodes;
    use std::sync::Arc;
    use zeroize::Zeroizing;

    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("model.pub");
    std::fs::write(
        &key,
        [
            0x85u8, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e, 0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e, 0xaa, 0x9b, 0x4e,
            0x6a,
        ],
    )
    .unwrap();
    let gens = Generations::memory();
    let svc = ModelRegistryService::new(ModelRegistryDeps {
        repo: Arc::new(PgModelRegistryRepository::new(db.clone())),
        usage_exports: Arc::new(paigasus_iam::adapters::persistence::PgUsageExportRepository::new(db.clone())),
        scopes: TenancyNodes {
            orgs: Arc::new(PgOrganizationRepository::new(db.clone(), gens.clone())),
            teams: Arc::new(PgTeamRepository::new(db.clone(), gens.clone())),
            projects: Arc::new(PgProjectRepository::new(db.clone(), gens)),
        },
        authorize: Authorize::new(Arc::new(AllowAllAuthorizer)),
        uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
        audit: Arc::new(PgAuditLog::new(db.clone())),
        outbox: Arc::new(PgOutbox::new(false)),
        sealer: Arc::new(FileSealer::new(key)),
        limits: ModelLimits {
            max_model_credentials: 50,
            max_models: 200,
            max_model_grants: 1000,
        },
        allowed_kinds: vec!["sealed".to_owned()],
        ids: KernelIdGenerator,
        clock: SystemClock,
    });
    let actor = paigasus_kernel::Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
    let scope = paigasus_kernel::Prn::parse(&org_ref.canonical()).unwrap();
    let out = svc
        .put_credential(
            &actor,
            &scope,
            None,
            "main",
            ModelProvider::Anthropic,
            None,
            RecordState::Active,
            Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
        )
        .await
        .unwrap();
    assert!(out.created);
    assert!(svc.delete_credential(&actor, &scope, "main").await.unwrap());

    assert_eq!(count(&db, "model_credential").await, 0);
    assert_eq!(count(&db, "audit_log WHERE action IN ('PutModelCredential', 'DeleteModelCredential')").await, 2);
    assert_eq!(count(&db, "event_outbox WHERE event_type = 'iam.policy.models.changed'").await, 2);
    assert_eq!(
        count(&db, "audit_log WHERE detail::text LIKE '%TOPSECRET%' OR detail::text LIKE '%WXYZ%'").await,
        0,
        "the audit detail holds no secret and no hint"
    );
}

/// The id of the credential that `route_credential` finds, and whether it has a blob.
async fn owned(repo: &PgModelRegistryRepository, org: Uuid, owner: OwnerScope, credential: u32) -> Option<(Uuid, OwnerScope, bool)> {
    let found = repo.route_credential(org, owner, id(credential)).await.unwrap();
    found.map(|(c, blob)| (c.id, c.owner, blob.is_some()))
}

#[tokio::test]
async fn route_credential_finds_only_a_credential_that_the_scope_owns() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    seed_second_org(&db, &repo).await;
    let (team, team2) = (OwnerScope::Team(id(0x31)), OwnerScope::Team(id(0x32)));
    let project = |n| OwnerScope::Project(id(n));
    let second = id(0x02);

    // Each level finds its own credential. 0xc8 has no model. 0xc2 is disabled and has no blob.
    for (org, owner, credential, blob) in [
        (org_id(), OwnerScope::Org, 0xc1, true),
        (org_id(), OwnerScope::Org, 0xc2, false),
        (org_id(), team, 0xc3, true),
        (org_id(), project(0x41), 0xc5, true),
        (org_id(), project(0x41), 0xc8, true),
        (second, OwnerScope::Org, 0xd1, true),
    ] {
        assert_eq!(owned(&repo, org, owner, credential).await, Some((id(credential), owner, blob)), "{owner:?} {credential:x}");
    }
    let (found, _) = repo.route_credential(org_id(), OwnerScope::Org, id(0xc1)).await.unwrap().expect("found");
    let listed = scoped(&repo, org_id(), CallerScope::Org).await.0.credentials;
    assert_eq!(Some(&found), listed.iter().find(|c| c.id == id(0xc1)), "the same record as the scope read");

    // Another owner of the same organization, another organization and an unknown id.
    for (org, owner, credential) in [
        (org_id(), OwnerScope::Org, 0xc3),
        (org_id(), OwnerScope::Org, 0xc5),
        (org_id(), team, 0xc1),
        (org_id(), team, 0xc4),
        (org_id(), team, 0xc5),
        (org_id(), team2, 0xc3),
        (org_id(), project(0x41), 0xc1),
        (org_id(), project(0x41), 0xc3),
        (org_id(), project(0x42), 0xc5),
        (second, OwnerScope::Org, 0xc1),
        (org_id(), OwnerScope::Org, 0xd1),
        (second, team, 0xc3),
        (second, project(0x41), 0xc5),
        (org_id(), OwnerScope::Org, 0x99),
        (org_id(), team, 0x99),
        (org_id(), project(0x41), 0x99),
    ] {
        assert_eq!(owned(&repo, org, owner, credential).await, None, "{org} {owner:?} {credential:x}");
    }
}

#[tokio::test]
async fn route_credential_finds_nothing_in_a_scope_that_is_not_live() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    let cases = [
        (
            format!(r#"UPDATE "project" SET status = 'archived' WHERE id = '{}'"#, uid(0x43)),
            vec![(OwnerScope::Project(id(0x43)), 0xc7)],
        ),
        // Team 0x32 and project 0x42 in it. The status of the project stays active.
        (
            format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#),
            vec![(OwnerScope::Team(id(0x32)), 0xc4), (OwnerScope::Project(id(0x42)), 0xc6)],
        ),
        (
            format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{ORG}'"#),
            vec![(OwnerScope::Org, 0xc1), (OwnerScope::Team(id(0x31)), 0xc3), (OwnerScope::Project(id(0x41)), 0xc5)],
        ),
    ];
    for (sql, owners) in cases {
        for (owner, credential) in &owners {
            assert!(owned(&repo, org_id(), *owner, *credential).await.is_some(), "before the archive: {owner:?}");
        }
        ok(&db, &sql).await;
        for (owner, credential) in &owners {
            assert_eq!(owned(&repo, org_id(), *owner, *credential).await, None, "{owner:?}");
        }
    }
}

/// The text of the `api_support` column of a model, as stored.
async fn stored_api_support(db: &DatabaseConnection, model: Uuid) -> Option<String> {
    let stmt = Statement::from_sql_and_values(DbBackend::Postgres, "SELECT api_support FROM model WHERE id = $1", [model.into()]);
    db.query_one_raw(stmt).await.unwrap().expect("the model row").try_get("", "api_support").unwrap()
}

#[tokio::test]
async fn the_api_support_column_round_trips() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "Main", RecordState::Active)).await;
    let mut m = model_row(0xa1, OwnerScope::Org, "fast", 0xc1, RecordState::Active);
    // The first write is an insert. Each later write is an update of the same row.
    let cases = [
        (Some(ApiSupport::ChatCompletions), Some("chat_completions")),
        (Some(ApiSupport::Responses), Some("responses")),
        (Some(ApiSupport::Both), Some("both")),
        (None, None),
    ];
    for (value, text) in cases {
        m.api_support = value;
        put_model(&db, &repo, &m).await;
        assert_eq!(stored_api_support(&db, m.id).await.as_deref(), text, "{value:?}");
        assert_eq!(repo.model_by_id(m.id).await.unwrap().unwrap().api_support, value, "{value:?}");
        assert_eq!(repo.models(org_id(), OwnerScope::Org).await.unwrap()[0].row.api_support, value, "{value:?}");
    }
}

#[tokio::test]
async fn a_null_api_support_reads_as_none() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    // The insert does not name the column, as a row from before m0026 does not.
    ok(&db, &model(&uid(0xa1), "claude-sonnet", CRED, 1000, 8000, ORG_SCOPE)).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    assert_eq!(repo.model_by_id(id(0xa1)).await.unwrap().unwrap().api_support, None);
}

#[tokio::test]
async fn the_check_constraint_refuses_other_text() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_org_credential(&db).await;
    ok(&db, &model(&uid(0xa1), "claude-sonnet", CRED, 1000, 8000, ORG_SCOPE)).await;
    let set = |v: &str| format!("UPDATE model SET api_support = '{v}' WHERE id = '{}'", uid(0xa1));
    for bad in ["chat", "BOTH", ""] {
        refused(&db, &set(bad), "23514").await;
    }
    ok(&db, &set("both")).await;
}

#[tokio::test]
async fn models_returns_the_provider_of_the_credential() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "anthropic-key", RecordState::Active)).await;
    let mut openai = cred_row(0xc2, OwnerScope::Org, "openai-key", RecordState::Disabled);
    openai.provider = ModelProvider::OpenAi;
    put_credential(&db, &repo, &openai).await;
    put_model(&db, &repo, &model_row(0xa1, OwnerScope::Org, "a-claude", 0xc1, RecordState::Active)).await;
    put_model(&db, &repo, &model_row(0xa2, OwnerScope::Org, "b-gpt", 0xc2, RecordState::Active)).await;

    let views = repo.models(org_id(), OwnerScope::Org).await.unwrap();
    let got: Vec<_> = views.iter().map(|v| (v.row.name.as_str(), v.provider, v.api_support())).collect();
    assert_eq!(got, [("a-claude", ModelProvider::Anthropic, None), ("b-gpt", ModelProvider::OpenAi, Some(ApiSupport::Both))]);
}

#[tokio::test]
async fn route_set_carries_the_stored_api_support() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    put_credential(&db, &repo, &cred_row(0xc1, OwnerScope::Org, "Main", RecordState::Active)).await;
    let mut set_model = model_row(0xa1, OwnerScope::Org, "a-set", 0xc1, RecordState::Active);
    set_model.api_support = Some(ApiSupport::Responses);
    put_model(&db, &repo, &set_model).await;
    put_model(&db, &repo, &model_row(0xa2, OwnerScope::Org, "b-unset", 0xc1, RecordState::Active)).await;

    let expected = [Some(ApiSupport::Responses), None];
    let (full, _) = repo.route_set(org_id()).await.unwrap();
    assert_eq!(full.models.iter().map(|m| m.api_support).collect::<Vec<_>>(), expected);
    let (scoped_set, _) = scoped(&repo, org_id(), CallerScope::Org).await;
    assert_eq!(scoped_set.models.iter().map(|m| m.api_support).collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn the_migration_adds_and_drops_the_api_support_column() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let column = || async {
        let stmt = Statement::from_string(
            DbBackend::Postgres,
            "SELECT 1 AS one FROM information_schema.columns WHERE table_name = 'model' AND column_name = 'api_support'",
        );
        db.query_one_raw(stmt).await.unwrap().is_some()
    };
    assert!(column().await);
    Migrator::down(&db, Some(support::steps_down_to("m0025_model_grant_grantee_idx"))).await.expect("m0026 down");
    assert!(!column().await);
    Migrator::up(&db, None).await.expect("m0026 up again");
    assert!(column().await);
}

#[tokio::test]
async fn the_api_support_migration_keeps_the_rows_of_a_populated_model_table() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    Migrator::down(&db, Some(support::steps_down_to("m0025_model_grant_grantee_idx"))).await.expect("m0026 down");
    seed_tenancy(&db).await;
    let repo = PgModelRegistryRepository::new(db.clone());
    let mut openai = cred_row(0xc2, OwnerScope::Org, "openai-key", RecordState::Active);
    openai.provider = ModelProvider::OpenAi;
    put_credential(&db, &repo, &openai).await;
    let cred = id(0xc2).to_string();
    ok(&db, &model(&uid(0xa1), "a-gpt", &cred, 1000, 8000, ORG_SCOPE)).await;
    ok(&db, &model(&uid(0xa2), "b-gpt", &cred, 2000, 9000, ORG_SCOPE)).await;
    let rows = || async {
        let stmt = Statement::from_string(
            DbBackend::Postgres,
            "SELECT string_agg((to_jsonb(model) - 'api_support' - 'ask_stream_usage')::text, ',' ORDER BY name) AS rows FROM model",
        );
        db.query_one_raw(stmt).await.unwrap().expect("one row").try_get::<String>("", "rows").unwrap()
    };
    let before = rows().await;

    Migrator::up(&db, None).await.expect("m0026 up on a populated table");

    assert_eq!(rows().await, before);
    let stmt = Statement::from_string(DbBackend::Postgres, "SELECT count(*) AS n FROM model WHERE api_support IS NULL");
    let unset: i64 = db.query_one_raw(stmt).await.unwrap().expect("one row").try_get("", "n").unwrap();
    assert_eq!(unset, 2);
    let views = repo.models(org_id(), OwnerScope::Org).await.unwrap();
    assert_eq!(views.iter().map(|v| v.api_support()).collect::<Vec<_>>(), [Some(ApiSupport::Both); 2]);
}

/// The header of the current key: the blob version 1 and the key id `[7; 8]`.
const HEADER: [u8; 9] = [1, 7, 7, 7, 7, 7, 7, 7, 7];

/// A blob: the version, the key id and a tail.
fn blob(version: u8, key_id: u8) -> Vec<u8> {
    let mut out = vec![version];
    out.extend([key_id; 8]);
    out.extend([0xaa; 4]);
    out
}

fn row_ids(rows: &[CredentialRow]) -> Vec<Uuid> {
    rows.iter().map(|r| r.id).collect()
}

#[tokio::test]
async fn reseal_candidates_filters_on_the_header_and_pages_by_id() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_tenancy(&db).await;
    seed_second_org(&db, &repo).await;
    // `seed_second_org` owns 0xd1. Its blob does not have the header.
    for (n, org, sealed) in [
        (0xc4, org_id(), vec![1, 7, 7]),
        (0xc1, org_id(), blob(1, 7)),
        (0xc3, id(0x02), blob(2, 7)),
        (0xc2, org_id(), blob(1, 8)),
    ] {
        let row = CredentialRow {
            org,
            sealed: Some(sealed),
            ..cred_row(n, OwnerScope::Org, &format!("key-{n:x}"), RecordState::Active)
        };
        put_credential(&db, &repo, &row).await;
    }

    let all = repo.reseal_candidates(&HEADER, None, 100).await.unwrap();
    assert_eq!(row_ids(&all), ids(&[0xc2, 0xc3, 0xc4, 0xd1]));
    assert_eq!(all[0].sealed, Some(blob(1, 8)), "the row has its blob");

    let mut walked = Vec::new();
    let mut after = None;
    // One more turn than the rows, so that a query that ignores `after` cannot loop for ever.
    for _ in 0..=all.len() {
        let page = repo.reseal_candidates(&HEADER, after, 1).await.unwrap();
        assert!(page.len() <= 1, "the limit holds");
        let Some(last) = page.last() else { break };
        after = Some(last.id);
        walked.push(last.id);
    }
    assert_eq!(walked, row_ids(&all));
}

#[tokio::test]
async fn reseal_candidates_includes_disabled_and_archived() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let repo = PgModelRegistryRepository::new(db.clone());
    seed_scopes(&db, &repo).await;
    seed_second_org(&db, &repo).await;
    // 0xc2 is disabled. Then archive the second organization (0xd1), the second team (0xc4, and
    // 0xc6 of its project) and one project (0xc7).
    ok(&db, &format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{}'"#, uid(0x02))).await;
    ok(&db, &format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{TEAM2}'"#)).await;
    ok(&db, &format!(r#"UPDATE "project" SET status = 'archived' WHERE id = '{}'"#, uid(0x43))).await;

    let all = repo.reseal_candidates(&HEADER, None, 100).await.unwrap();
    assert_eq!(row_ids(&all), ids(&[0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xd1]));
}
