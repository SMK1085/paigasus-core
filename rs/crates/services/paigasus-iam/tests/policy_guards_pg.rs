// SPDX-License-Identifier: Apache-2.0

//! The policy guards against Postgres (SMA-1120), on a real `AppState` with the real authorizer.
//!
//! - `PutPolicy` refuses a document that the policy load cannot compile. The first tests also show
//!   what such a row does when it is in the table: no later change has an effect, and a restart fails.
//! - The platform access lock puts two transactions in series, and its reads see the first commit.
//! - `PutPolicy` and `DeletePolicy` refuse a change that takes away the right of its caller to change
//!   policies, for a user and for a service account, also when two callers race.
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
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, Statement};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    app: axum::Router,
    idp: support::MockIdp,
    db: DatabaseConnection,
    state: AppState,
    admin: PrincipalId,
    /// The id of the `platform_admin` grant of `admin`.
    admin_grant: Uuid,
}

async fn fixture() -> Option<Fixture<impl Sized>> {
    let (pg, db) = support::start_migrated_postgres().await?;
    Some(fixture_on(pg, db).await)
}

/// As [`fixture`], on a server of this test only. For a test that changes the server.
async fn fixture_with_own_server() -> Option<Fixture<impl Sized>> {
    let (pg, db) = support::start_own_migrated_postgres().await?;
    Some(fixture_on(pg, db).await)
}

async fn fixture_on<P>(pg: P, db: DatabaseConnection) -> Fixture<P> {
    let (app, state, idp) = support::app_with_state(db.clone()).await;
    seed_user(&db, 9).await;
    let admin = principal(9);
    let admin_grant = u(0xad);
    grant_platform_admin(&state, admin_grant, &admin).await;
    Fixture {
        _pg: pg,
        app,
        idp,
        db,
        state,
        admin,
        admin_grant,
    }
}

/// Gives the user a linked identity, so that it counts as a platform administrator.
async fn give_identity(db: &DatabaseConnection, holder: &PrincipalId) {
    let id = holder.uuid();
    db.execute_raw(Statement::from_string(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "external_identity" (id, principal_id, issuer, subject, created_at, updated_at)
               VALUES ('{id}', '{id}', 'https://idp.example', 'subject-{id}', now(), now())"#
        ),
    ))
    .await
    .unwrap();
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

/// The ids of the policies that are not system policies, sorted.
async fn custom_policy_ids(db: &DatabaseConnection) -> Vec<String> {
    let rows = policy::Entity::find()
        .filter(policy::Column::System.eq(false))
        .order_by_asc(policy::Column::PolicyId)
        .all(db)
        .await
        .unwrap();
    rows.into_iter().map(|row| row.policy_id).collect()
}

/// Forbids each action to one principal, or to all of them.
fn forbid_all(who: Option<&PrincipalId>) -> String {
    match who {
        Some(p) => format!(r#"forbid(principal == Pgs::Iam::Principal::"{}", action, resource);"#, p.uuid()),
        None => "forbid(principal, action, resource);".to_string(),
    }
}

/// Permits the two actions that change policies to one principal.
fn permit_policy_changes(who: &PrincipalId) -> String {
    format!(
        r#"permit(principal == Pgs::Iam::Principal::"{}", action in [Pgs::Iam::Action::"PutPolicy", Pgs::Iam::Action::"DeletePolicy"], resource);"#,
        who.uuid()
    )
}

#[tokio::test]
async fn a_forbid_that_locks_out_a_platform_admin_is_refused_and_leaves_no_trace() {
    let Some(f) = fixture().await else { return };
    let before = traces(&f.db).await;

    for source in [forbid_all(None), forbid_all(Some(&f.admin))] {
        let refused = f.state.policies.put(f.admin.prn(), static_doc("wide", &source)).await;
        assert_eq!(refused, Err(TenancyError::PolicySelfLockout), "{source}");
    }

    assert_eq!(traces(&f.db).await, before);
    f.state.authorize.check(f.admin.prn(), Action::ListPolicies, &root_prn()).await.unwrap();

    // The positive control: a policy that names a different principal is permitted, and leaves its traces.
    f.state.policies.put(f.admin.prn(), static_doc("narrow", &forbid_all(Some(&principal(8))))).await.unwrap();
    assert_eq!(traces(&f.db).await, (before.0 + 1, before.1 + 1, before.2 + 1));
}

/// The caller is the service account, not the person who made its key.
#[tokio::test]
async fn the_guard_protects_a_service_account_that_signs_in_with_an_api_key() {
    let Some(f) = fixture().await else { return };
    let (_, key, account_prn) = support::gateway_key_without_grant(&f.state, f.admin.prn()).await;
    let account = PrincipalId::from_prn(Prn::parse(&account_prn).unwrap());
    grant_platform_admin(&f.state, u(0xaf), &account).await;
    let before = traces(&f.db).await;
    let body = |id: &str, source: String| Some(json!({"policy_id": id, "kind": "static", "source": source, "description": ""}));

    let (status, refused) = support::send(&f.app, "POST", "/v1/authz/policies", body("locks-out", forbid_all(Some(&account))), Some(&key)).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["error"]["code"], "policy-self-lockout");
    assert_eq!(traces(&f.db).await, before);

    let (status, created) = support::send(&f.app, "POST", "/v1/authz/policies", body("other", forbid_all(Some(&f.admin))), Some(&key)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{created}");
    assert_eq!(custom_policy_ids(&f.db).await, ["other"]);
}

/// The repair path. A stored row that does not compile must not stop the delete of another one.
#[tokio::test]
async fn one_bad_row_can_be_deleted_while_a_second_bad_row_exists() {
    let Some(f) = fixture().await else { return };
    // The authorizer keeps this snapshot, because no later load succeeds.
    f.state.authorize.check(f.admin.prn(), Action::DeletePolicy, &root_prn()).await.unwrap();
    insert_policy_row(&f.db, "bad-1", "").await;
    insert_policy_row(&f.db, "bad-2", "this is not cedar").await;

    f.state.policies.delete(f.admin.prn(), "bad-1").await.unwrap();
    assert_eq!(custom_policy_ids(&f.db).await, ["bad-2"]);
    assert!(restart(&f).await.is_err());

    f.state.policies.delete(f.admin.prn(), "bad-2").await.unwrap();
    restart(&f).await.unwrap();
}

/// An older version can store a row at the linked id of a grant of a different principal. The policy load
/// fails on that row, so the row has no effect. A platform administrator can delete it with the API.
#[tokio::test]
async fn a_row_at_the_linked_id_of_a_grant_of_a_different_principal_can_be_deleted() {
    let Some(f) = fixture().await else { return };
    seed_user(&f.db, 8).await;
    grant_platform_admin(&f.state, u(0xae), &principal(8)).await;
    // The authorizer keeps this snapshot, because no later load succeeds.
    f.state.authorize.check(f.admin.prn(), Action::DeletePolicy, &root_prn()).await.unwrap();
    let id = format!("grant:{}", u(0xae));
    insert_policy_row(&f.db, &id, &forbid_all(None)).await;
    assert!(restart(&f).await.is_err(), "the load fails on the row");

    f.state.policies.delete(f.admin.prn(), &id).await.unwrap();
    assert_eq!(custom_policy_ids(&f.db).await, Vec::<String>::new());
    restart(&f).await.unwrap();
}

/// The same row with a permit gives no right after a load. So the delete of the only real permit of the
/// caller stays a self-lockout.
#[tokio::test]
async fn a_permit_at_the_linked_id_of_a_grant_does_not_hide_a_self_lockout() {
    let Some(f) = fixture().await else { return };
    seed_user(&f.db, 8).await;
    let caller = principal(8);
    f.state.policies.put(f.admin.prn(), static_doc("custom-a", &permit_policy_changes(&caller))).await.unwrap();
    f.state.authorize.check(caller.prn(), Action::DeletePolicy, &root_prn()).await.unwrap();
    insert_policy_row(&f.db, &format!("grant:{}", f.admin_grant), &permit_policy_changes(&caller)).await;

    let refused = f.state.policies.delete(caller.prn(), "custom-a").await;
    assert_eq!(refused, Err(TenancyError::PolicySelfLockout));
}

/// An older version can store a row with `system = false` at an id that this version uses as a starter id.
/// The API can still delete the row, and a second delete finds nothing and succeeds.
#[tokio::test]
async fn a_row_at_a_starter_id_that_is_not_a_system_row_can_be_deleted() {
    let Some(f) = fixture().await else { return };
    let delete = || f.state.policies.delete(f.admin.prn(), "project_member");
    assert_eq!(delete().await, Err(TenancyError::SystemImmutable("project_member".to_string())));

    // The older version does not have the role either. With the role row, `fk_role_template` stops the delete.
    f.db.execute_unprepared("DELETE FROM role WHERE key = 'project_member'; UPDATE policy SET system = false WHERE policy_id = 'project_member'")
        .await
        .unwrap();
    assert_eq!(delete().await, Ok(()));
    assert!(policy::Entity::find_by_id("project_member").one(&f.db).await.unwrap().is_none());

    let after = traces(&f.db).await;
    assert_eq!(delete().await, Ok(()));
    assert_eq!(traces(&f.db).await, after, "the delete of an absent id leaves no trace");
}

/// The caller has its right from two custom permits, and two deletes run at the same time. Each one is
/// permitted alone. The lock puts them in series, and the second one sees the result of the first one.
///
/// Two mutations of `PgPlatformAccessGuard::lock_and_load_in` were run against this test, and it failed
/// for both:
/// - The lock removed: `the racer finished before it blocked`, and B returned `Ok(())`.
/// - The lock and the read of the policies in one statement: B blocked, and then returned `Ok(())` in
///   place of `Err(PolicySelfLockout)`. The read used the snapshot from before the wait.
#[tokio::test]
async fn two_deletes_at_the_same_time_cannot_lock_out_their_caller() {
    let Some(f) = fixture().await else { return };
    seed_user(&f.db, 8).await;
    let caller = principal(8);
    for id in ["permit-1", "permit-2"] {
        f.state.policies.put(f.admin.prn(), static_doc(id, &permit_policy_changes(&caller))).await.unwrap();
    }
    f.state.authorize.check(caller.prn(), Action::DeletePolicy, &root_prn()).await.unwrap();

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    PgPlatformAccessGuard.lock_and_load_in(&*a, &caller).await.unwrap();
    assert!(store(&f.db).delete_in(&*a, "permit-1").await.unwrap());

    let (state, b_caller) = (f.state.clone(), caller.clone());
    let mut b = tokio::spawn(async move { state.policies.delete(b_caller.prn(), "permit-2").await });
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, LOCK_STATEMENT, |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    assert_eq!(b.await.unwrap(), Err(TenancyError::PolicySelfLockout));
    assert_eq!(custom_policy_ids(&f.db).await, ["permit-2"]);
}

/// A load budget, not an expectation. The limit is 5 s, and a loaded container can make it longer
/// (`outbox_retention_concurrency_pg.rs`). Without the limit each call below waits for ever.
const LOCK_TIMEOUT_BUDGET: std::time::Duration = std::time::Duration::from_secs(45);

/// The longest time for an unrelated change while a write of a blocked row is sent again and again. A
/// change that waited behind one full [`PLATFORM_ACCESS_LOCK_TIMEOUT`] does not meet it.
const UNRELATED_BOUND: std::time::Duration = std::time::Duration::from_secs(4);

/// An operator has a transaction open that deletes the row `x`. Each write of `x` fails with the error that
/// the client can send again, and changes nothing. The same applies to the create of an id that an open
/// transaction inserts: there the wait is in the INSERT, not in the row lock.
#[tokio::test]
async fn a_policy_write_of_a_blocked_row_is_refused_and_changes_nothing() {
    let Some(f) = fixture().await else { return };
    f.state.policies.put(f.admin.prn(), static_doc("x", PERMIT)).await.unwrap();
    let before = traces(&f.db).await;

    let operator = begin(&f.db).await;
    recover_txn(&*operator)
        .unwrap()
        .execute_unprepared(&format!(
            "DELETE FROM policy WHERE policy_id = 'x'; \
             INSERT INTO policy (policy_id, kind, source, system, created_at, updated_at) VALUES ('z', 'static', '{PERMIT}', false, now(), now())"
        ))
        .await
        .unwrap();

    let (update, delete, create) = tokio::time::timeout(LOCK_TIMEOUT_BUDGET, async {
        (
            f.state.policies.put(f.admin.prn(), static_doc("x", PERMIT)).await,
            f.state.policies.delete(f.admin.prn(), "x").await,
            f.state.policies.put(f.admin.prn(), static_doc("z", PERMIT)).await,
        )
    })
    .await
    .expect("a wait for a row has no limit");
    assert_eq!([update, delete, create], [const { Err(TenancyError::PlatformAccessBusy) }; 3]);

    drop(operator);
    assert_eq!(traces(&f.db).await, before, "a refused write leaves no trace");
}

/// Two clients send a write of the blocked row `x` again as soon as it fails. Each try takes the platform
/// access lock. It must not keep that lock for the time of a normal lock wait: then the revoke of a platform
/// administrator, which takes the same lock, can fail again and again.
#[tokio::test]
async fn a_blocked_row_does_not_delay_a_root_revoke_or_a_write_of_a_different_policy() {
    let Some(f) = fixture().await else { return };
    f.state.policies.put(f.admin.prn(), static_doc("x", PERMIT)).await.unwrap();
    give_identity(&f.db, &f.admin).await;
    seed_user(&f.db, 8).await;
    grant_platform_admin(&f.state, u(0xae), &principal(8)).await;

    let operator = begin(&f.db).await;
    let pid_operator = pid_of(&*operator).await;
    recover_txn(&*operator).unwrap().execute_unprepared("DELETE FROM policy WHERE policy_id = 'x'").await.unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let retry = || {
        let (state, admin, stop) = (f.state.clone(), f.admin.clone(), stop.clone());
        tokio::spawn(async move {
            let mut results = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                results.push(state.policies.put(admin.prn(), static_doc("x", PERMIT)).await);
            }
            results
        })
    };
    let mut first = retry();
    // The race is real: a write of `x` holds the platform access lock and waits for the operator.
    support::race::expect_racer_blocked(&f.db, pid_operator, &mut first, "select \"policy\"%", |r| format!("{r:?}")).await;
    let second = retry();

    let unrelated = tokio::time::timeout(UNRELATED_BOUND, async {
        tokio::join!(f.state.roles.revoke(f.admin.prn(), u(0xae)), f.state.policies.put(f.admin.prn(), static_doc("y", PERMIT)),)
    })
    .await;
    stop.store(true, Ordering::Relaxed);

    let (revoke, put) = unrelated.expect("the unrelated changes waited for the blocked row");
    assert_eq!(revoke, Ok(()));
    assert_eq!(put, Ok(()));
    for writer in [first, second] {
        let results = writer.await.unwrap();
        assert!(results.iter().all(|r| *r == Err(TenancyError::PlatformAccessBusy)), "{results:?}");
    }
}

/// The lock of the notification queue, held until [`NotifyQueue::release`]. The setting and the lock
/// belong to the whole server, so a test that uses it needs a server of its own.
///
/// A COMMIT of a transaction that ran `NOTIFY` takes this lock and keeps it until its commit record is
/// durable. With a synchronous standby that does not exist, that moment does not come.
struct NotifyQueue {
    db: DatabaseConnection,
    holder: tokio::task::JoinHandle<()>,
}

/// The backends that wait for the setting above, or for the lock of the notification queue at COMMIT.
async fn backends(db: &DatabaseConnection, predicate: &str) -> i64 {
    let sql = format!("SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE datname = current_database() AND {predicate}");
    let row = db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql)).await.unwrap().unwrap();
    row.try_get::<i64>("", "n").unwrap()
}

const COMMIT_WAITS_FOR_THE_QUEUE: &str = "wait_event_type = 'Lock' AND wait_event = 'object' AND btrim(query) ILIKE 'commit%'";

impl NotifyQueue {
    async fn hold(db: &DatabaseConnection) -> Self {
        db.execute_unprepared("CREATE TABLE notify_holder (n int)").await.unwrap();
        db.execute_unprepared("ALTER SYSTEM SET synchronous_standby_names = 'no_such_standby'").await.unwrap();
        db.execute_unprepared("SELECT pg_reload_conf()").await.unwrap();
        let spawn = || {
            let db = db.clone();
            tokio::spawn(async move {
                let tx = begin(&db).await;
                recover_txn(&*tx)
                    .unwrap()
                    .execute_unprepared("INSERT INTO notify_holder VALUES (1); SELECT pg_notify('holder', '')")
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            })
        };
        // The reload is not instant, so a first commit can end before the setting has an effect.
        let mut holder = spawn();
        tokio::time::timeout(LOCK_TIMEOUT_BUDGET, async {
            while backends(db, "wait_event = 'SyncRep'").await == 0 {
                if holder.is_finished() {
                    holder = spawn();
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("no commit waits for the standby");
        NotifyQueue { db: db.clone(), holder }
    }

    async fn release(self) {
        self.db.execute_unprepared("ALTER SYSTEM RESET synchronous_standby_names").await.unwrap();
        self.db.execute_unprepared("SELECT pg_reload_conf()").await.unwrap();
        self.holder.await.unwrap();
    }
}

/// A different transaction that commits a `NOTIFY` holds the queue lock for a short time. A guarded change
/// must wait for it at COMMIT as each other change does, not give up after the short limit of the row locks.
#[tokio::test]
async fn a_guarded_change_waits_at_commit_for_the_notification_queue() {
    let Some(f) = fixture_with_own_server().await else { return };
    give_identity(&f.db, &f.admin).await;
    seed_user(&f.db, 8).await;
    grant_platform_admin(&f.state, u(0xae), &principal(8)).await;

    let queue = NotifyQueue::hold(&f.db).await;
    let (state, admin) = (f.state.clone(), f.admin.clone());
    let changes = tokio::spawn(async move {
        let put = state.policies.put(admin.prn(), static_doc("y", PERMIT)).await;
        (put, state.roles.revoke(admin.prn(), u(0xae)).await)
    });
    tokio::time::timeout(LOCK_TIMEOUT_BUDGET, async {
        while backends(&f.db, COMMIT_WAITS_FOR_THE_QUEUE).await == 0 {
            assert!(!changes.is_finished(), "the change ended before it waited at COMMIT");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no COMMIT waits for the queue");
    // Longer than the limit of a row lock, and shorter than the limit of the platform access lock.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    queue.release().await;

    let (put, revoke) = changes.await.unwrap();
    assert_eq!((put, revoke), (Ok(()), Ok(())));
}

/// The queue lock stays held. The COMMIT of each guarded change then fails with the error that the client
/// can send again, and changes nothing.
#[tokio::test]
async fn a_lock_timeout_at_commit_is_store_unavailable() {
    let Some(f) = fixture_with_own_server().await else { return };
    give_identity(&f.db, &f.admin).await;
    seed_user(&f.db, 8).await;
    grant_platform_admin(&f.state, u(0xae), &principal(8)).await;
    f.state.policies.put(f.admin.prn(), static_doc("x", PERMIT)).await.unwrap();
    let before = traces(&f.db).await;

    let queue = NotifyQueue::hold(&f.db).await;
    let refused = tokio::time::timeout(LOCK_TIMEOUT_BUDGET, async {
        [
            f.state.policies.put(f.admin.prn(), static_doc("y", PERMIT)).await,
            f.state.policies.delete(f.admin.prn(), "x").await,
            f.state.roles.revoke(f.admin.prn(), u(0xae)).await,
        ]
    })
    .await
    .expect("a wait at COMMIT has no limit");
    queue.release().await;

    assert_eq!(refused, [const { Err(TenancyError::PlatformAccessBusy) }; 3]);
    assert_eq!(traces(&f.db).await, before, "a refused change leaves no trace");
    f.state.roles.revoke(f.admin.prn(), u(0xae)).await.unwrap();
}

/// The other wait: a transaction holds the platform access lock and does not end.
#[tokio::test]
async fn a_wait_for_the_platform_access_lock_has_a_limit() {
    let Some(f) = fixture().await else { return };
    let holder = begin(&f.db).await;
    PgPlatformAccessGuard.lock_and_load_in(&*holder, &f.admin).await.unwrap();

    let (put, delete, revoke) = tokio::time::timeout(LOCK_TIMEOUT_BUDGET, async {
        tokio::join!(
            f.state.policies.put(f.admin.prn(), static_doc("p", PERMIT)),
            f.state.policies.delete(f.admin.prn(), "p"),
            f.state.roles.revoke(f.admin.prn(), f.admin_grant),
        )
    })
    .await
    .expect("a wait for the platform access lock has no limit");
    assert_eq!([put, delete, revoke], [const { Err(TenancyError::PlatformAccessBusy) }; 3]);
}

/// The last writes of the transaction are the event and the audit entry. The lock timeout is also in force
/// there, for example when a partition of `audit_log` is attached. The client gets the same answer.
#[tokio::test]
async fn a_lock_timeout_in_the_event_or_the_audit_insert_is_store_unavailable() {
    let Some(f) = fixture().await else { return };
    let (_, key, account_prn) = support::gateway_key_without_grant(&f.state, f.admin.prn()).await;
    grant_platform_admin(&f.state, u(0xaf), &PrincipalId::from_prn(Prn::parse(&account_prn).unwrap())).await;
    let before = traces(&f.db).await;

    for table in ["event_outbox", "audit_log"] {
        let holder = begin(&f.db).await;
        recover_txn(&*holder)
            .unwrap()
            .execute_unprepared(&format!("LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE"))
            .await
            .unwrap();

        let body = json!({"policy_id": "p", "kind": "static", "source": PERMIT, "description": ""});
        let answer = support::send_raw(&f.app, "POST", "/v1/authz/policies", Some(body), Some(&key));
        let answer = tokio::time::timeout(LOCK_TIMEOUT_BUDGET, answer).await.expect("the insert has no limit");
        assert_eq!(answer.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE, "{table}");
        assert_eq!(answer.headers()[axum::http::header::RETRY_AFTER], "5", "{table}");
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        let refused: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(refused["error"]["code"], "store-unavailable", "{table}");

        drop(holder);
        assert_eq!(traces(&f.db).await, before, "{table}: a refused write leaves no trace");
    }
}

/// SMA-1120 changed this. Two creates of one id at the same time run in series, and the second one is an
/// update: it succeeds, its text stays, and `created_at` stays from the first one. Before, the second one
/// was a `PolicyConflict`.
#[tokio::test]
async fn the_second_of_two_creates_of_one_id_at_the_same_time_is_an_update() {
    let Some(f) = fixture().await else { return };
    let before = traces(&f.db).await;
    let mut first = static_doc("one-id", PERMIT);
    first.created_at = "2026-01-02T03:04:05Z".parse().unwrap();
    let second = static_doc("one-id", r#"permit(principal, action == Pgs::Iam::Action::"GetProject", resource);"#);

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    PgPlatformAccessGuard.lock_and_load_in(&*a, &f.admin).await.unwrap();
    store(&f.db).put_in(&*a, &first).await.unwrap();

    let (state, admin, doc) = (f.state.clone(), f.admin.clone(), second.clone());
    let mut b = tokio::spawn(async move { state.policies.put(admin.prn(), doc).await });
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, LOCK_STATEMENT, |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    assert_eq!(b.await.unwrap(), Ok(()));
    let row = policy::Entity::find_by_id("one-id").one(&f.db).await.unwrap().unwrap();
    assert_eq!(row.source, second.source);
    assert_eq!(row.created_at, first.created_at);
    // One row. The event and the audit entry are of the second one, because the first one wrote no event here.
    assert_eq!(traces(&f.db).await, (before.0 + 1, before.1 + 1, before.2 + 1));
}
