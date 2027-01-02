// SPDX-License-Identifier: Apache-2.0

//! The table `usage_export_target` (migration m0029) and its repository against real Postgres
//! (SMA-1178). The Docker gating goes through the shared policy.

mod support;

use chrono::{DateTime, Utc};
use paigasus_iam::adapters::persistence::{Migrator, PgUsageExportRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::model_registry::RecordState;
use paigasus_iam_core::{ExportBackend, UnitOfWork, UsageExportRepository, UsageExportRow};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

async fn run(db: &DatabaseConnection, sql: &str) -> Result<(), DbErr> {
    db.execute_unprepared(sql).await.map(|_| ())
}

async fn ok(db: &DatabaseConnection, sql: &str) {
    run(db, sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn org(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

async fn seed_org(db: &DatabaseConnection, n: u128) {
    let id = org(n);
    ok(
        db,
        &format!(
            r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{id}', 'prn:pgs:iam:::organization/{id}', 'org-{n}', 'Org', 'active', now(), now())"#
        ),
    )
    .await;
}

async fn set_status(db: &DatabaseConnection, n: u128, status: &str) {
    ok(db, &format!(r#"UPDATE "organization" SET status = '{status}' WHERE id = '{}'"#, org(n))).await;
}

async fn count(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, "SELECT count(*) AS n FROM usage_export_target"))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap()
}

/// The columns of a raw insert, each one as SQL text.
#[derive(Clone)]
struct Insert {
    kind: &'static str,
    endpoint: String,
    public_ref: String,
    state: &'static str,
    sealed: String,
    hint: &'static str,
    generation: i64,
}

impl Default for Insert {
    fn default() -> Self {
        Self {
            kind: "langfuse",
            endpoint: "https://lf.example.com/".to_owned(),
            public_ref: "'pk-lf-1'".to_owned(),
            state: "active",
            sealed: "decode(repeat('ab', 58), 'hex')".to_owned(),
            hint: "NULL",
            generation: 1,
        }
    }
}

impl Insert {
    fn sql(&self, n: u128) -> String {
        format!(
            "INSERT INTO usage_export_target (org_id, target_id, kind, endpoint, public_ref, state, sealed_secret, secret_hint, generation, \
             created_at, updated_at, created_by, updated_by) \
             VALUES ('{}', gen_random_uuid(), '{}', '{}', {}, '{}', {}, {}, {}, now(), now(), 'u', 'u')",
            org(n),
            self.kind,
            self.endpoint,
            self.public_ref,
            self.state,
            self.sealed,
            self.hint,
            self.generation
        )
    }
}

/// The name of the constraint that refused `sql`.
async fn refused_by(db: &DatabaseConnection, sql: &str, constraint: &str) {
    let error = run(db, sql).await.expect_err(&format!("expected a refusal: {sql}")).to_string();
    assert!(error.contains(constraint), "{sql}: {error}");
}

#[tokio::test]
async fn the_checks_refuse_bad_rows() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    seed_org(&db, 2).await;
    let good = Insert::default();
    let bad: [(Insert, &str); 10] = [
        (Insert { kind: "otlp", ..good.clone() }, "usage_export_target_kind_check"),
        (
            Insert {
                endpoint: String::new(),
                ..good.clone()
            },
            "usage_export_target_endpoint_check",
        ),
        (
            Insert {
                endpoint: "x".repeat(2049),
                ..good.clone()
            },
            "usage_export_target_endpoint_check",
        ),
        (
            Insert {
                public_ref: "NULL".to_owned(),
                ..good.clone()
            },
            "usage_export_target_public_ref_check",
        ),
        (
            Insert {
                public_ref: "''".to_owned(),
                ..good.clone()
            },
            "usage_export_target_public_ref_check",
        ),
        (
            Insert {
                public_ref: format!("'{}'", "k".repeat(201)),
                ..good.clone()
            },
            "usage_export_target_public_ref_check",
        ),
        (Insert { state: "paused", ..good.clone() }, "usage_export_target_state_check"),
        (
            Insert {
                sealed: "decode(repeat('ab', 57), 'hex')".to_owned(),
                ..good.clone()
            },
            "usage_export_target_sealed_secret_check",
        ),
        (Insert { hint: "'abcde'", ..good.clone() }, "usage_export_target_secret_hint_check"),
        (Insert { generation: 0, ..good.clone() }, "usage_export_target_generation_check"),
    ];
    for (row, constraint) in bad {
        refused_by(&db, &row.sql(1), constraint).await;
    }
    assert_eq!(count(&db).await, 0);
    // The limits themselves are accepted, so the refusals above are the limits.
    ok(&db, &good.sql(1)).await;
    let widest = Insert {
        endpoint: "x".repeat(2048),
        public_ref: format!("'{}'", "k".repeat(200)),
        hint: "'abcd'",
        ..good
    };
    ok(&db, &widest.sql(2)).await;
}

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(secs, 0).unwrap()
}

const HEADER: [u8; 9] = [1, 7, 7, 7, 7, 7, 7, 7, 7];
const OTHER: [u8; 9] = [1, 8, 8, 8, 8, 8, 8, 8, 8];

fn blob(header: [u8; 9]) -> Vec<u8> {
    let mut blob = header.to_vec();
    blob.resize(80, 0xab);
    blob
}

fn row(n: u128, state: RecordState) -> UsageExportRow {
    UsageExportRow {
        org: org(n),
        target_id: Uuid::from_u128(1_000 + n),
        endpoint: "https://lf.example.com/".to_owned(),
        backend: ExportBackend::Langfuse { public_key: "pk-lf-1".to_owned() },
        state,
        sealed: blob(HEADER),
        secret_hint: Some("WXYZ".to_owned()),
        generation: 1,
        created_at: at(10),
        updated_at: at(10),
        created_by: "creator".to_owned(),
        updated_by: "creator".to_owned(),
    }
}

async fn upsert(db: &DatabaseConnection, repo: &PgUsageExportRepository, row: &UsageExportRow) {
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    repo.lock_org(&*tx, row.org).await.unwrap();
    repo.upsert_in(&*tx, row).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn one_target_for_each_organization() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let repo = PgUsageExportRepository::new(db.clone());
    let first = row(1, RecordState::Active);
    upsert(&db, &repo, &first).await;
    assert_eq!(repo.target(org(1)).await.unwrap(), Some(first.clone()));
    refused_by(&db, &Insert::default().sql(1), "usage_export_target_pkey").await;

    let changed = UsageExportRow {
        endpoint: "https://other.example.com/".to_owned(),
        state: RecordState::Disabled,
        sealed: blob(OTHER),
        secret_hint: None,
        generation: 2,
        created_at: at(99),
        updated_at: at(20),
        created_by: "other".to_owned(),
        updated_by: "other".to_owned(),
        ..first.clone()
    };
    upsert(&db, &repo, &changed).await;
    assert_eq!(count(&db).await, 1);
    let want = UsageExportRow {
        created_at: first.created_at,
        created_by: first.created_by.clone(),
        ..changed
    };
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert_eq!(repo.target_in(&*tx, org(1)).await.unwrap(), Some(want));
    assert!(repo.delete_in(&*tx, org(1)).await.unwrap());
    assert!(!repo.delete_in(&*tx, org(1)).await.unwrap());
    assert_eq!(repo.target_in(&*tx, org(1)).await.unwrap(), None);
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_deleted_organization_row_removes_its_target() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    seed_org(&db, 2).await;
    let repo = PgUsageExportRepository::new(db.clone());
    upsert(&db, &repo, &row(1, RecordState::Active)).await;
    upsert(&db, &repo, &row(2, RecordState::Active)).await;
    ok(&db, &format!(r#"DELETE FROM "organization" WHERE id = '{}'"#, org(1))).await;
    assert_eq!(repo.target(org(1)).await.unwrap(), None);
    assert!(repo.target(org(2)).await.unwrap().is_some());
}

#[tokio::test]
async fn the_migration_goes_down_and_up_again() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    ok(&db, &Insert::default().sql(1)).await;
    Migrator::down(&db, Some(support::steps_down_to("m0028_model_ask_stream_usage"))).await.expect("m0029 down");
    assert!(run(&db, "SELECT 1 FROM usage_export_target").await.is_err(), "the table is dropped");
    Migrator::up(&db, None).await.expect("m0029 up");
    assert_eq!(count(&db).await, 0);
}

#[tokio::test]
async fn a_live_target_is_active_and_not_archived() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    seed_org(&db, 2).await;
    let repo = PgUsageExportRepository::new(db.clone());
    let active = row(1, RecordState::Active);
    upsert(&db, &repo, &active).await;
    upsert(&db, &repo, &row(2, RecordState::Disabled)).await;
    assert_eq!(repo.live_target(org(1)).await.unwrap(), Some(active.clone()));
    assert_eq!(repo.live_target(org(2)).await.unwrap(), None);
    assert_eq!(repo.live_target(org(3)).await.unwrap(), None);
    set_status(&db, 1, "archived").await;
    assert_eq!(repo.live_target(org(1)).await.unwrap(), None);
    assert_eq!(repo.target(org(1)).await.unwrap(), Some(active.clone()), "the row stays");
    set_status(&db, 1, "active").await;
    assert_eq!(repo.live_target(org(1)).await.unwrap(), Some(active));
}

#[tokio::test]
async fn reseal_candidates_include_disabled_and_archived_rows() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let repo = PgUsageExportRepository::new(db.clone());
    for n in 1..=4 {
        seed_org(&db, n).await;
    }
    let rows = [row(1, RecordState::Active), row(2, RecordState::Disabled), row(3, RecordState::Active)];
    for r in &rows {
        upsert(&db, &repo, r).await;
    }
    set_status(&db, 3, "archived").await;
    // A row of the current key is no candidate.
    upsert(
        &db,
        &repo,
        &UsageExportRow {
            sealed: blob(OTHER),
            ..row(4, RecordState::Active)
        },
    )
    .await;

    assert_eq!(repo.reseal_candidates(&OTHER, None, 10).await.unwrap(), rows.to_vec());
    assert!(repo.has_reseal_candidate(&OTHER).await.unwrap());
    let mut cursor = None;
    let mut seen = Vec::new();
    while let [one] = repo.reseal_candidates(&OTHER, cursor, 1).await.unwrap().as_slice() {
        seen.push(one.org);
        cursor = Some(one.org);
    }
    assert_eq!(seen, [org(1), org(2), org(3)]);

    for r in &rows {
        upsert(&db, &repo, &UsageExportRow { sealed: blob(OTHER), ..r.clone() }).await;
    }
    assert_eq!(repo.reseal_candidates(&OTHER, None, 10).await.unwrap(), vec![]);
    assert!(!repo.has_reseal_candidate(&OTHER).await.unwrap());
}
