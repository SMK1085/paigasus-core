// SPDX-License-Identifier: Apache-2.0

//! The table `usage_export_target` (migration m0029) and its repository against real Postgres
//! (SMA-1178). The Docker gating goes through the shared policy.

mod support;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam::adapters::authz::Generations;
use paigasus_iam::adapters::clock::SystemClock;
use paigasus_iam::adapters::id::KernelIdGenerator;
use paigasus_iam::adapters::persistence::{Migrator, PgAuditLog, PgOrganizationRepository, PgOutbox, PgProjectRepository, PgTeamRepository, PgUsageExportRepository, SeaOrmUnitOfWork};
use paigasus_iam::application::authorize::Authorize;
use paigasus_iam::application::error::TenancyError;
use paigasus_iam::application::models::FileSealer;
use paigasus_iam::application::tenancy_nodes::TenancyNodes;
use paigasus_iam::application::usage_export::input::PutTarget;
use paigasus_iam::application::usage_export::reseal::UsageExportResealInput;
use paigasus_iam::application::usage_export::{UsageExportDeps, UsageExportService};
use paigasus_iam_core::model_registry::RecordState;
use paigasus_iam_core::{
    AccessRequest, AuditEntry, AuditFilter, AuditLog, AuditPage, Authorizer, AuthzError, Decision, Effect, ExportBackend, RepositoryError, Transaction, UnitOfWork, UsageExportRepository,
    UsageExportRow,
};
use paigasus_kernel::Prn;
use paigasus_model_seal::{RecipientPublicKey, UsageExportAad, blob_key_id, seal_usage_export};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement};
use sea_orm_migration::MigratorTrait;
use tempfile::TempDir;
use uuid::Uuid;
use zeroize::Zeroizing;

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

// --- the use cases on real Postgres ---------------------------------------------------------------

/// Allows every action. These tests check the transaction, not the policy. With `archive`, the
/// check also archives the organization, so the archive falls between the check and the write.
struct AllowAll {
    archive: Option<(DatabaseConnection, u128)>,
}

#[async_trait]
impl Authorizer for AllowAll {
    async fn is_authorized(&self, _req: &AccessRequest) -> Result<Decision, AuthzError> {
        if let Some((db, n)) = &self.archive {
            set_status(db, *n, "archived").await;
        }
        Ok(Decision {
            effect: Effect::Allow,
            determining_policies: vec![],
        })
    }
}

struct FailingAudit;

#[async_trait]
impl AuditLog for FailingAudit {
    async fn record_out_of_band(&self, _e: &AuditEntry) -> Result<(), RepositoryError> {
        unimplemented!("a write audits inside its transaction")
    }

    async fn record(&self, _tx: &dyn Transaction, _e: &AuditEntry) -> Result<(), RepositoryError> {
        Err(RepositoryError::Backend(Box::new(std::io::Error::other("audit sink down"))))
    }

    async fn query(&self, _f: &AuditFilter) -> Result<AuditPage, RepositoryError> {
        unimplemented!("no test queries")
    }
}

type Service = UsageExportService<KernelIdGenerator, SystemClock>;

// RFC 7748 section 6.1 public key (Alice).
const PK: [u8; 32] = [
    0x85, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e, 0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e, 0xaa, 0x9b, 0x4e, 0x6a,
];

fn service(db: &DatabaseConnection, dir: &TempDir, authorizer: AllowAll, audit: Arc<dyn AuditLog>) -> Service {
    let key = dir.path().join("model.pub");
    std::fs::write(&key, PK).unwrap();
    let gens = Generations::memory();
    UsageExportService::new(UsageExportDeps {
        repo: Arc::new(PgUsageExportRepository::new(db.clone())),
        scopes: TenancyNodes {
            orgs: Arc::new(PgOrganizationRepository::new(db.clone(), gens.clone())),
            teams: Arc::new(PgTeamRepository::new(db.clone(), gens.clone())),
            projects: Arc::new(PgProjectRepository::new(db.clone(), gens)),
        },
        authorize: Authorize::new(Arc::new(authorizer)),
        uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
        audit,
        outbox: Arc::new(PgOutbox::new(false)),
        sealer: Arc::new(FileSealer::new(key)),
        ids: KernelIdGenerator,
        clock: SystemClock,
    })
}

fn plain_service(db: &DatabaseConnection, dir: &TempDir) -> Service {
    service(db, dir, AllowAll { archive: None }, Arc::new(PgAuditLog::new(db.clone())))
}

fn org_prn(n: u128) -> Prn {
    Prn::parse(&format!("prn:pgs:iam:::organization/{}", org(n))).unwrap()
}

fn actor() -> Prn {
    Prn::build("iam", "", None, "principal", Uuid::from_u128(9)).unwrap()
}

fn input(secret: Option<&str>, state: RecordState) -> PutTarget {
    PutTarget {
        endpoint: "https://lf.example.com".to_owned(),
        backend: Some(ExportBackend::Langfuse { public_key: "pk-lf-1".to_owned() }),
        state: Some(state),
        secret: secret.map(|s| Zeroizing::new(s.to_owned())),
    }
}

async fn scalar(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_owned()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap()
}

/// Waits until one session of this database waits for a lock.
async fn wait_for_a_blocked_lock(db: &DatabaseConnection) {
    let waiting = "SELECT count(*) AS n FROM pg_locks WHERE NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
    for _ in 0..200 {
        if scalar(db, waiting).await > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no session waits for a lock");
}

// RFC 7748 section 6.1 public key (Bob).
const NEW_PK: [u8; 32] = [
    0xde, 0x9e, 0xdb, 0x7d, 0x7b, 0x7d, 0xc1, 0xb4, 0xd3, 0x5b, 0x61, 0xc2, 0xec, 0xe4, 0x35, 0x37, 0x3f, 0x83, 0x43, 0xc8, 0x5b, 0x78, 0x67, 0x4d, 0xad, 0xfc, 0x7e, 0x14, 0x6f, 0x88, 0x2b, 0x4f,
];

fn aad_of(row: &UsageExportRow, generation: i64) -> UsageExportAad<'_> {
    UsageExportAad {
        org: row.org,
        target_id: row.target_id,
        generation,
        kind: row.backend.kind(),
        endpoint: &row.endpoint,
        public_ref: row.backend.public_ref(),
    }
}

#[tokio::test]
async fn a_put_commits_row_audit_and_event_together() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let dir = TempDir::new().unwrap();
    let events = "SELECT count(*) AS n FROM event_outbox WHERE event_type = 'iam.policy.usage_export.changed'";
    let audits = "SELECT count(*) AS n FROM audit_log WHERE action = 'PutUsageExportTarget'";

    let failing = service(&db, &dir, AllowAll { archive: None }, Arc::new(FailingAudit));
    assert_eq!(failing.put(&actor(), &org_prn(1), input(Some("sk-lf-1"), RecordState::Active)).await, Err(TenancyError::Internal));
    assert_eq!((count(&db).await, scalar(&db, events).await, scalar(&db, audits).await), (0, 0, 0));

    let svc = plain_service(&db, &dir);
    let row = svc.put(&actor(), &org_prn(1), input(Some("sk-lf-1"), RecordState::Active)).await.unwrap();
    assert_eq!((count(&db).await, scalar(&db, events).await, scalar(&db, audits).await), (1, 1, 1));
    assert_eq!(svc.get(&actor(), &org_prn(1)).await, Ok(Some(row)));
}

#[tokio::test]
async fn two_creates_give_one_row() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let dir = TempDir::new().unwrap();
    let svc = plain_service(&db, &dir);
    // Several rounds: one round alone can run the two puts one after the other.
    for round in 0..8 {
        let (actor, org) = (actor(), org_prn(1));
        let (a, b) = tokio::join!(
            svc.put(&actor, &org, input(Some("sk-lf-a"), RecordState::Active)),
            svc.put(&actor, &org, input(Some("sk-lf-b"), RecordState::Active)),
        );
        let (a, b) = (a.expect("the first put"), b.expect("the second put"));
        let mut generations = [a.generation, b.generation];
        generations.sort_unstable();
        assert_eq!(generations, [1, 2], "round {round}");
        assert_eq!(a.target_id, b.target_id, "round {round}");
        assert_eq!(count(&db).await, 1);
        assert_eq!(svc.delete(&actor, &org).await, Ok(true));
    }
}

#[tokio::test]
async fn a_state_change_after_a_delete_needs_a_secret() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let dir = TempDir::new().unwrap();
    let svc = Arc::new(plain_service(&db, &dir));
    svc.put(&actor(), &org_prn(1), input(Some("sk-lf-1"), RecordState::Active)).await.unwrap();

    // Another writer holds the lock and removes the target.
    let repo = PgUsageExportRepository::new(db.clone());
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    repo.lock_org(&*tx, org(1)).await.unwrap();
    assert!(repo.delete_in(&*tx, org(1)).await.unwrap());

    let blocked = svc.clone();
    let put = tokio::spawn(async move { blocked.put(&actor(), &org_prn(1), input(None, RecordState::Disabled)).await });
    wait_for_a_blocked_lock(&db).await;
    tx.commit().await.unwrap();

    assert_eq!(put.await.unwrap(), Err(TenancyError::UsageExportSecretRequired));
    assert_eq!(count(&db).await, 0);
}

#[tokio::test]
async fn an_archive_during_a_put_gives_no_route() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let dir = TempDir::new().unwrap();
    let svc = service(&db, &dir, AllowAll { archive: Some((db.clone(), 1)) }, Arc::new(PgAuditLog::new(db.clone())));
    svc.put(&actor(), &org_prn(1), input(Some("sk-lf-1"), RecordState::Active)).await.expect("the put");
    let repo = PgUsageExportRepository::new(db.clone());
    assert!(repo.target(org(1)).await.unwrap().is_some(), "the target can be stored");
    assert_eq!(repo.live_target(org(1)).await.unwrap(), None);
}

/// A replace that commits between the list and the reseal wins: the reseal sees another
/// generation under the lock and writes nothing.
#[tokio::test]
async fn a_replace_during_a_reseal_wins() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    seed_org(&db, 1).await;
    let dir = TempDir::new().unwrap();
    let svc = Arc::new(plain_service(&db, &dir));
    let old = svc.put(&actor(), &org_prn(1), input(Some("sk-lf-old"), RecordState::Active)).await.unwrap();
    // The new recipient key (RFC 7748 section 6.1, Bob).
    let new_pk = RecipientPublicKey::from_bytes(NEW_PK);
    std::fs::write(dir.path().join("model.pub"), NEW_PK).unwrap();
    let reseal = UsageExportResealInput {
        org: org_prn(1),
        target_id: old.target_id,
        expected_generation: old.generation,
        expected_key_id: blob_key_id(&old.sealed).unwrap(),
        sealed: seal_usage_export(&new_pk, &aad_of(&old, old.generation + 1), "sk-lf-old").unwrap(),
    };

    // A replace holds the lock and commits another generation.
    let repo = PgUsageExportRepository::new(db.clone());
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    repo.lock_org(&*tx, org(1)).await.unwrap();
    let replaced = UsageExportRow {
        generation: old.generation + 1,
        sealed: blob(OTHER),
        ..old.clone()
    };
    repo.upsert_in(&*tx, &replaced).await.unwrap();

    let blocked = svc.clone();
    let task = tokio::spawn(async move { blocked.reseal(&actor(), reseal).await });
    wait_for_a_blocked_lock(&db).await;
    tx.commit().await.unwrap();

    assert_eq!(task.await.unwrap(), Err(TenancyError::UsageExportTargetChanged));
    assert_eq!(repo.target(org(1)).await.unwrap().unwrap().sealed, blob(OTHER));
}
