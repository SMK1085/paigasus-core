// SPDX-License-Identifier: Apache-2.0

//! The policy guards against Postgres (SMA-1120), on a real `AppState` with the real authorizer.
//!
//! - `PutPolicy` refuses a document that the policy load cannot compile. The first tests also show
//!   what such a row does when it is in the table: no later change has an effect, and a restart fails.
//! - The platform access lock puts two transactions in series, and its reads see the first commit.
//!
//! Runs against an ephemeral Postgres in Docker; the shared `support` module owns the Docker
//! policy (a missing daemon skips locally and fails in CI).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::authz::Generations;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::{audit_log, event_outbox, policy};
use paigasus_iam::adapters::persistence::uow::recover_txn;
use paigasus_iam::adapters::persistence::{PgPlatformAccessGuard, PgPolicyStore, SeaOrmUnitOfWork};
use paigasus_iam::application::error::TenancyError;
use paigasus_iam_core::authz::model::{PolicyKind, root_prn};
use paigasus_iam_core::{Action, GrantScope, PlatformAccessGuard, PolicyDocument, PolicyStore, PrincipalId, RoleGrant, Transaction, UnitOfWork};
use paigasus_kernel::Prn;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, Statement};
use uuid::Uuid;

/// One harmless statement. It permits an action that no test here relies on.
const PERMIT: &str = r#"permit(principal, action == Pgs::Iam::Action::"GetTeam", resource);"#;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn principal(n: u128) -> PrincipalId {
    PrincipalId::from_prn(Prn::build("iam", "", None, "principal", u(n)).unwrap())
}

fn static_doc(policy_id: &str, source: &str) -> PolicyDocument {
    let now = Utc::now();
    PolicyDocument {
        policy_id: policy_id.to_string(),
        kind: PolicyKind::Static,
        source: source.to_string(),
        description: "a test policy".to_string(),
        system: false,
        created_at: now,
        updated_at: now,
    }
}

async fn seed_user(db: &DatabaseConnection, n: u128) {
    let id = u(n);
    db.execute_raw(Statement::from_string(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "principal" (id, prn, kind, status, created_at, updated_at)
               VALUES ('{id}', 'prn:pgs:iam:::principal/{id}', 'user', 'active', now(), now())"#
        ),
    ))
    .await
    .unwrap();
}

/// Writes a static policy row with SQL, as an older version or an operator could. No guard runs.
async fn insert_policy_row(db: &DatabaseConnection, policy_id: &str, source: &str) {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r#"INSERT INTO "policy" (policy_id, kind, source, system, created_at, updated_at) VALUES ($1, 'static', $2, false, now(), now())"#,
        [policy_id.into(), source.into()],
    ))
    .await
    .unwrap();
}

/// The traces that a policy write leaves: rows, events, and committed audit entries.
async fn traces(db: &DatabaseConnection) -> (u64, u64, u64) {
    (
        policy::Entity::find().count(db).await.unwrap(),
        event_outbox::Entity::find().count(db).await.unwrap(),
        audit_log::Entity::find()
            .filter(audit_log::Column::Action.is_in(["PutPolicy", "DeletePolicy"]))
            .filter(audit_log::Column::Outcome.eq("committed"))
            .count(db)
            .await
            .unwrap(),
    )
}

/// A booted `AppState` with the user 9, who is a platform administrator. The `_pg` field keeps the
/// container alive.
struct Fixture<P> {
    _pg: P,
    idp: support::MockIdp,
    db: DatabaseConnection,
    state: AppState,
    admin: PrincipalId,
    /// The id of the `platform_admin` grant of `admin`.
    admin_grant: Uuid,
}

async fn fixture() -> Option<Fixture<impl Sized>> {
    let (pg, db) = support::start_migrated_postgres().await?;
    let (_router, state, idp) = support::app_with_state(db.clone()).await;
    seed_user(&db, 9).await;
    let admin = principal(9);
    let admin_grant = u(0xad);
    grant_platform_admin(&state, admin_grant, &admin).await;
    Some(Fixture {
        _pg: pg,
        idp,
        db,
        state,
        admin,
        admin_grant,
    })
}

async fn grant_platform_admin(state: &AppState, id: Uuid, holder: &PrincipalId) {
    let grant = RoleGrant {
        id,
        principal: holder.clone(),
        role_key: "platform_admin".to_string(),
        scope: GrantScope::Root,
        linked_policy_id: format!("grant:{id}"),
        created_at: Utc::now(),
    };
    state.role_grant_store.grant(&grant).await.unwrap();
}

/// What a new IAM process does with the rows of `f`: the error of its start, if it does not start.
async fn restart<P>(f: &Fixture<P>) -> Result<(), String> {
    AppState::new(f.db.clone(), &support::test_config(&f.idp)).await.map(|_| ()).map_err(|e| e.to_string())
}

/// The three documents of the design that IAM accepted before SMA-1120 and that its load cannot
/// compile: the id, the text.
fn documents_that_do_not_compile(admin_grant: Uuid) -> [(String, String); 3] {
    [
        ("two-statements".to_string(), format!("{PERMIT}\n{PERMIT}")),
        ("empty".to_string(), String::new()),
        (format!("grant:{admin_grant}"), PERMIT.to_string()),
    ]
}

/// Before SMA-1120, `PutPolicy` accepted each of these three documents, and the next load failed.
#[tokio::test]
async fn put_policy_refuses_a_document_that_the_load_cannot_compile() {
    let mut accepted = Vec::new();
    for case in 0..3 {
        let Some(f) = fixture().await else { return };
        let (id, source) = documents_that_do_not_compile(f.admin_grant)[case].clone();
        let before = traces(&f.db).await;

        match f.state.policies.put(f.admin.prn(), static_doc(&id, &source)).await {
            Err(TenancyError::PolicyInvalid(_)) => {
                assert_eq!(traces(&f.db).await, before, "{id}");
                f.state.snapshot().reload_if_stale().await.unwrap();
                restart(&f).await.unwrap();
            }
            other => accepted.push(format!(
                "{id}: put gave {other:?}; then the reload gives {:?}, and a restart gives {:?}",
                f.state.snapshot().reload_if_stale().await,
                restart(&f).await
            )),
        }
    }
    assert!(accepted.is_empty(), "{accepted:#?}");
}

/// Why the check exists. One row that does not compile, written with SQL, stops IAM for all: the
/// reload fails and the old snapshot stays, so a new grant gives no right. A restart fails.
#[tokio::test]
async fn a_stored_row_that_does_not_compile_stops_the_policy_load() {
    for case in 0..3 {
        let Some(f) = fixture().await else { return };
        let (id, source) = documents_that_do_not_compile(f.admin_grant)[case].clone();
        // The positive control: the snapshot follows a grant, and a restart succeeds.
        f.state.authorize.check(f.admin.prn(), Action::ListPolicies, &root_prn()).await.unwrap();
        restart(&f).await.unwrap();

        insert_policy_row(&f.db, &id, &source).await;
        seed_user(&f.db, 8).await;
        grant_platform_admin(&f.state, u(0xae), &principal(8)).await;

        assert!(f.state.snapshot().reload_if_stale().await.is_err(), "{id}: the reload must fail");
        let late = f.state.authorize.check(principal(8).prn(), Action::ListPolicies, &root_prn()).await;
        assert_eq!(late, Err(TenancyError::Forbidden), "{id}: a grant after the bad row has no effect");
        assert!(restart(&f).await.is_err(), "{id}: the first load is fatal");
    }
}

async fn begin(db: &DatabaseConnection) -> Box<dyn Transaction> {
    SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap()
}

/// The backend that holds the locks of `tx`.
async fn pid_of(tx: &dyn Transaction) -> i32 {
    support::race::backend_pid(recover_txn(tx).unwrap()).await
}

/// The statement in which a second taker of the platform access lock waits.
const LOCK_STATEMENT: &str = "select pg_advisory_xact_lock%";

fn store(db: &DatabaseConnection) -> PgPolicyStore {
    PgPolicyStore::new(db.clone(), Generations::memory())
}

#[tokio::test]
async fn the_lock_makes_a_second_reader_wait_and_then_see_the_new_row() {
    let Some(f) = fixture().await else { return };
    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    PgPlatformAccessGuard.lock_and_load_in(&*a, &f.admin).await.unwrap();
    store(&f.db).put_in(&*a, &static_doc("custom-a", PERMIT)).await.unwrap();

    let (db, admin) = (f.db.clone(), f.admin.clone());
    let mut b = tokio::spawn(async move {
        let tx = begin(&db).await;
        PgPlatformAccessGuard.lock_and_load_in(&*tx, &admin).await.unwrap()
    });
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, LOCK_STATEMENT, |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    let seen = b.await.unwrap();
    assert!(seen.policies.iter().any(|p| p.policy_id == "custom-a"), "the read must be a new statement after the lock");
    assert_eq!(seen.caller_grants.len(), 1);
}

#[tokio::test]
async fn the_guard_reads_all_policies_and_only_the_grants_of_the_caller() {
    let Some(f) = fixture().await else { return };
    seed_user(&f.db, 8).await;
    seed_user(&f.db, 7).await;
    grant_platform_admin(&f.state, u(0xae), &principal(8)).await;

    let tx = begin(&f.db).await;
    let seen = PgPlatformAccessGuard.lock_and_load_in(&*tx, &f.admin).await.unwrap();
    assert_eq!(seen.policies.len() as u64, policy::Entity::find().count(&f.db).await.unwrap());
    assert_eq!(seen.caller_grants.iter().map(|g| g.id).collect::<Vec<_>>(), [f.admin_grant]);

    // The same transaction can take the lock again: `RevokeRole` and a policy change use one key.
    assert!(PgPlatformAccessGuard.lock_and_load_in(&*tx, &principal(7)).await.unwrap().caller_grants.is_empty());
}

/// A later version can write a grant with a scope kind that this version does not know. It gives no right,
/// and it must not stop a policy change.
#[tokio::test]
async fn the_guard_leaves_out_a_row_that_this_version_cannot_read() {
    let Some(f) = fixture().await else { return };
    insert_policy_row(&f.db, "unreadable", PERMIT).await;
    f.db.execute_unprepared(
        "ALTER TABLE role_grant DROP CONSTRAINT IF EXISTS ck_role_grant_scope_kind, DROP CONSTRAINT IF EXISTS ck_role_grant_scope; \
         ALTER TABLE policy DROP CONSTRAINT IF EXISTS ck_policy_kind; \
         UPDATE policy SET kind = 'later' WHERE policy_id = 'unreadable'; \
         UPDATE role_grant SET scope_kind = 'later'",
    )
    .await
    .unwrap();

    let tx = begin(&f.db).await;
    let seen = PgPlatformAccessGuard.lock_and_load_in(&*tx, &f.admin).await.unwrap();
    assert!(!seen.policies.is_empty());
    assert!(!seen.policies.iter().any(|p| p.policy_id == "unreadable"));
    assert!(seen.caller_grants.is_empty());
}
