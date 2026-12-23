// SPDX-License-Identifier: Apache-2.0

//! Migration m0024 (the model registry tables) against real Postgres. Each test starts its own
//! container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::{Migrator, PgModelRegistryRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::UnitOfWork;
use paigasus_iam_core::model_registry::{
    CredentialRow, GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelProvider, ModelRegistryRepository, ModelRow, OwnerScope, Prices, RecordState, SourceKind, parse_price,
};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, RuntimeErr, Statement};
use sea_orm_migration::MigratorTrait;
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
    let p = &models[0].prices;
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
