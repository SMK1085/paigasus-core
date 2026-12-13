// SPDX-License-Identifier: Apache-2.0

//! `LastAdminGuard` against Postgres (SMA-932): the Postgres adapter on `PgRoleGrantStore`
//! reports whether the revoke of a grant removes the last active holder of an admin role at
//! its node. The first tests call the guard on a `SeaOrmUnitOfWork` transaction.
//!
//! The later tests call `RoleService::revoke` and `grant` of a real `AppState`, with the real
//! authorizer. They prove the refusal, and they race two transactions at one node.
//!
//! Runs against an ephemeral Postgres in Docker; the shared `support` module owns the Docker
//! policy (a missing daemon skips locally and fails in CI).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::authz::Generations;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::{audit_log, event_outbox, role_grant};
use paigasus_iam::adapters::persistence::uow::recover_txn;
use paigasus_iam::adapters::persistence::{PgRoleGrantStore, SeaOrmUnitOfWork};
use paigasus_iam::application::error::TenancyError;
use paigasus_iam_core::{EventType, GrantScope, LastAdminGuard, OrganizationId, PrincipalId, ProjectId, RoleGrant, RoleGrantStore, TeamId, TenancyNodeRef, Transaction, UnitOfWork};
use paigasus_kernel::Prn;
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, PaginatorTrait, QueryFilter, Statement};
use uuid::Uuid;

/// Seeds a `principal` row of the given kind and status.
async fn seed_principal(db: &DatabaseConnection, id: Uuid, kind: &str, status: &str) {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "principal" (id, prn, kind, status, created_at, updated_at)
               VALUES ('{id}', 'prn:pgs:iam:::principal/{id}', '{kind}', '{status}', now(), now())"#
        ),
        [],
    ))
    .await
    .unwrap();
}

async fn seed_org(db: &DatabaseConnection, org_id: Uuid) {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{org_id}', 'prn:pgs:iam:::organization/{org_id}', 'org-{org_id}', 'Org', 'active', now(), now())"#
        ),
        [],
    ))
    .await
    .unwrap();
}

async fn seed_team(db: &DatabaseConnection, org_id: Uuid, team_id: Uuid) {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{team_id}', '{org_id}', 'prn:pgs:iam::{org_id}:team/{team_id}', 'team-{team_id}', 'Team', 'active', now(), now())"#
        ),
        [],
    ))
    .await
    .unwrap();
}

async fn seed_project(db: &DatabaseConnection, org_id: Uuid, team_id: Uuid, project_id: Uuid) {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{project_id}', '{team_id}', '{org_id}', 'prn:pgs:iam::{org_id}:project/{project_id}', 'proj-{project_id}', 'Project', 'active', now(), now())"#
        ),
        [],
    ))
    .await
    .unwrap();
}

fn pid(uuid: Uuid) -> PrincipalId {
    PrincipalId::from_prn(Prn::build("iam", "", None, "principal", uuid).unwrap())
}

fn org_scope(id: Uuid) -> GrantScope {
    GrantScope::Node(TenancyNodeRef::Organization(OrganizationId::from_uuid(id)))
}

fn team_scope(org: Uuid, id: Uuid) -> GrantScope {
    GrantScope::Node(TenancyNodeRef::Team(TeamId::from_parts(org, id)))
}

fn project_scope(org: Uuid, id: Uuid) -> GrantScope {
    GrantScope::Node(TenancyNodeRef::Project(ProjectId::from_parts(org, id)))
}

/// Inserts one grant row through the store, so the scope columns follow the production code.
/// The starter roles exist because `support::app_with_state` booted an `AppState` first.
async fn insert_grant(store: &PgRoleGrantStore, id: u128, holder: Uuid, role_key: &str, scope: GrantScope) -> RoleGrant {
    let id = Uuid::from_u128(id);
    let grant = RoleGrant {
        id,
        principal: pid(holder),
        role_key: role_key.to_string(),
        scope,
        linked_policy_id: format!("grant:{id}"),
        created_at: Utc::now(),
    };
    store.grant(&grant).await.unwrap();
    grant
}

/// Runs the guard on a fresh transaction and drops it.
async fn guard(db: &DatabaseConnection, store: &PgRoleGrantStore, grant: &RoleGrant) -> bool {
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    store.removes_last_admin_in(&*tx, grant).await.unwrap()
}

/// A migrated database with the starter roles, and a store on it.
async fn fixture() -> Option<(impl Sized, DatabaseConnection, PgRoleGrantStore)> {
    let (pg, db) = support::start_migrated_postgres().await?;
    let (_router, _state, _idp) = support::app_with_state(db.clone()).await;
    let store = PgRoleGrantStore::new(db.clone(), Generations::memory());
    Some((pg, db, store))
}

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[tokio::test]
async fn the_only_active_admin_is_the_last_admin_at_every_node_kind() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let (org, team, project) = (u(0x100), u(0x110), u(0x120));
    seed_org(&db, org).await;
    seed_team(&db, org, team).await;
    seed_project(&db, org, team, project).await;
    seed_principal(&db, u(1), "user", "active").await;

    let org_grant = insert_grant(&store, 0xa1, u(1), "org_admin", org_scope(org)).await;
    let team_grant = insert_grant(&store, 0xa2, u(1), "team_admin", team_scope(org, team)).await;
    let project_grant = insert_grant(&store, 0xa3, u(1), "project_admin", project_scope(org, project)).await;

    assert!(guard(&db, &store, &org_grant).await, "org_admin");
    assert!(guard(&db, &store, &team_grant).await, "team_admin");
    assert!(guard(&db, &store, &project_grant).await, "project_admin");
}

#[tokio::test]
async fn a_second_active_admin_makes_the_guard_pass() {
    for second_kind in ["user", "service_account"] {
        let Some((_pg, db, store)) = fixture().await else { return };
        let (org, team, project) = (u(0x100), u(0x110), u(0x120));
        seed_org(&db, org).await;
        seed_team(&db, org, team).await;
        seed_project(&db, org, team, project).await;
        seed_principal(&db, u(1), "user", "active").await;
        seed_principal(&db, u(2), second_kind, "active").await;
        let cases = [
            ("org_admin", org_scope(org), 0xa1),
            ("team_admin", team_scope(org, team), 0xb1),
            ("project_admin", project_scope(org, project), 0xc1),
        ];
        for (role, scope, id) in cases {
            let first = insert_grant(&store, id, u(1), role, scope.clone()).await;
            let second = insert_grant(&store, id + 1, u(2), role, scope).await;

            assert!(!guard(&db, &store, &first).await, "{role}: first, second is a {second_kind}");
            assert!(!guard(&db, &store, &second).await, "{role}: second, first is a user");
        }
    }
}

#[tokio::test]
async fn a_disabled_second_admin_does_not_count() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let org = u(0x100);
    seed_org(&db, org).await;
    seed_principal(&db, u(1), "user", "active").await;
    seed_principal(&db, u(2), "user", "disabled").await;
    let first = insert_grant(&store, 0xa1, u(1), "org_admin", org_scope(org)).await;
    insert_grant(&store, 0xa2, u(2), "org_admin", org_scope(org)).await;

    assert!(guard(&db, &store, &first).await);
}

#[tokio::test]
async fn the_grant_of_a_disabled_holder_is_never_the_last_admin() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let org = u(0x100);
    seed_org(&db, org).await;
    seed_principal(&db, u(1), "user", "disabled").await;
    let only = insert_grant(&store, 0xa1, u(1), "org_admin", org_scope(org)).await;

    assert!(!guard(&db, &store, &only).await);
}

#[tokio::test]
async fn another_role_or_another_node_does_not_count() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let (org, other_org, team) = (u(0x100), u(0x200), u(0x110));
    seed_org(&db, org).await;
    seed_org(&db, other_org).await;
    seed_team(&db, org, team).await;
    for n in 1..=4 {
        seed_principal(&db, u(n), "user", "active").await;
    }
    let target = insert_grant(&store, 0xa1, u(1), "org_admin", org_scope(org)).await;
    insert_grant(&store, 0xa2, u(2), "org_member", org_scope(org)).await;
    insert_grant(&store, 0xa3, u(3), "org_admin", org_scope(other_org)).await;
    // A different role at a different node: it checks that neither counts, not one predicate.
    insert_grant(&store, 0xa4, u(4), "team_admin", team_scope(org, team)).await;

    assert!(guard(&db, &store, &target).await);
}

#[tokio::test]
async fn a_role_that_is_not_guarded_is_never_the_last_admin() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let org = u(0x100);
    seed_org(&db, org).await;
    seed_principal(&db, u(1), "user", "active").await;
    let member = insert_grant(&store, 0xa1, u(1), "org_member", org_scope(org)).await;
    let at_root = insert_grant(&store, 0xa2, u(1), "org_admin", GrantScope::Root).await;

    assert!(!guard(&db, &store, &member).await, "org_member");
    assert!(!guard(&db, &store, &at_root).await, "org_admin at Root");
}

#[tokio::test]
async fn a_grant_that_is_gone_is_never_the_last_admin() {
    let Some((_pg, db, store)) = fixture().await else { return };
    let org = u(0x100);
    seed_org(&db, org).await;
    seed_principal(&db, u(1), "user", "active").await;
    let only = insert_grant(&store, 0xa1, u(1), "org_admin", org_scope(org)).await;
    assert!(guard(&db, &store, &only).await, "before the delete");

    store.revoke(only.id).await.unwrap();

    assert!(!guard(&db, &store, &only).await, "after the delete");
}

/// The organization of every service test below.
const ORG: Uuid = Uuid::from_u128(0x100);

/// A booted `AppState` with the organization [`ORG`], the active users 1, 2 and 3, and a separate
/// platform admin who acts. The `_pg` and `_idp` fields keep the container and the mock IdP alive.
struct ServiceFixture<P> {
    _pg: P,
    _idp: support::MockIdp,
    db: DatabaseConnection,
    state: AppState,
    store: PgRoleGrantStore,
    actor: Prn,
}

async fn service_fixture() -> Option<ServiceFixture<impl Sized>> {
    let (pg, db) = support::start_migrated_postgres().await?;
    let (_router, state, idp) = support::app_with_state(db.clone()).await;
    seed_org(&db, ORG).await;
    for n in [1, 2, 3, 9] {
        seed_principal(&db, u(n), "user", "active").await;
    }
    let actor = pid(u(9)).prn().clone();
    support::seed_platform_admin(&state, &actor.canonical()).await;
    let store = PgRoleGrantStore::new(db.clone(), Generations::memory());
    Some(ServiceFixture {
        _pg: pg,
        _idp: idp,
        db,
        state,
        store,
        actor,
    })
}

/// The holders of `org_admin` at [`ORG`], in id order.
async fn org_admins(db: &DatabaseConnection) -> Vec<Uuid> {
    let rows = role_grant::Entity::find()
        .filter(role_grant::Column::RoleKey.eq("org_admin"))
        .filter(role_grant::Column::ScopeOrgId.eq(ORG))
        .all(db)
        .await
        .unwrap();
    let mut holders: Vec<Uuid> = rows.into_iter().map(|row| row.principal_id).collect();
    holders.sort();
    holders
}

async fn revoke_audit_rows(db: &DatabaseConnection) -> u64 {
    audit_log::Entity::find().filter(audit_log::Column::Action.eq("RevokeRole")).count(db).await.unwrap()
}

async fn revoke_events(db: &DatabaseConnection) -> u64 {
    event_outbox::Entity::find()
        .filter(event_outbox::Column::EventType.eq(EventType::RoleRevoked.as_wire()))
        .count(db)
        .await
        .unwrap()
}

async fn begin(db: &DatabaseConnection) -> Box<dyn Transaction> {
    SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap()
}

/// The backend that holds the locks of `tx`.
async fn pid_of(tx: &dyn Transaction) -> i32 {
    support::race::backend_pid(recover_txn(tx).unwrap()).await
}

/// Starts `RoleService::revoke` of `grant` on its own task, as a second caller.
fn spawn_revoke<P>(f: &ServiceFixture<P>, grant: &RoleGrant) -> tokio::task::JoinHandle<Result<(), TenancyError>> {
    let (roles, actor, id) = (f.state.roles.clone(), f.actor.clone(), grant.id);
    tokio::spawn(async move { roles.revoke(&actor, id).await })
}

/// D1: nobody bypasses the guard. A refusal leaves no trace (D7).
#[tokio::test]
async fn a_platform_admin_cannot_revoke_the_last_admin() {
    let Some(f) = service_fixture().await else { return };
    let only = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;
    let outbox_before = event_outbox::Entity::find().count(&f.db).await.unwrap();
    let audit_before = revoke_audit_rows(&f.db).await;

    assert_eq!(f.state.roles.revoke(&f.actor, only.id).await.unwrap_err(), TenancyError::LastAdmin);

    assert_eq!(org_admins(&f.db).await, [u(1)]);
    assert_eq!(event_outbox::Entity::find().count(&f.db).await.unwrap(), outbox_before);
    assert_eq!(revoke_audit_rows(&f.db).await, audit_before);
}

#[tokio::test]
async fn the_last_admin_can_be_replaced() {
    let Some(f) = service_fixture().await else { return };
    let first = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;

    f.state.roles.grant(&f.actor, &pid(u(2)).canonical(), "org_admin", &org_scope(ORG).canonical_prn()).await.unwrap();
    f.state.roles.revoke(&f.actor, first.id).await.unwrap();

    assert_eq!(org_admins(&f.db).await, [u(2)]);
    // The positive control for the tests that expect no event and no audit row.
    assert_eq!(revoke_events(&f.db).await, 1);
    assert_eq!(revoke_audit_rows(&f.db).await, 1);
}

/// Two revokes of one grant. The second one waits at the node lock, then finds no grant. It must
/// stay an idempotent success and must not emit a second event.
#[tokio::test]
async fn a_second_revoke_of_the_same_grant_emits_nothing() {
    let Some(f) = service_fixture().await else { return };
    let target = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;
    insert_grant(&f.store, 0xa2, u(2), "org_admin", org_scope(ORG)).await;

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    assert!(!f.store.removes_last_admin_in(&*a, &target).await.unwrap());
    assert!(f.store.revoke_in(&*a, target.id).await.unwrap());

    let mut b = spawn_revoke(&f, &target);
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, "select%for update%", |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    assert_eq!(b.await.unwrap(), Ok(()));
    // Transaction A calls the store directly, so it writes no event. Any event is from B.
    assert_eq!(revoke_events(&f.db).await, 0);
    assert_eq!(revoke_audit_rows(&f.db).await, 0);
    assert_eq!(org_admins(&f.db).await, [u(2)]);
}

/// The defect of SMA-932: two admins revoke each other, and each one still sees the other.
/// Transaction A removes admin 1 and stays open. Task B removes admin 2, waits at the node lock,
/// and must count again after A commits.
///
/// Two mutations of `PgRoleGrantStore::removes_last_admin_in` were run against this test, and it
/// failed for both:
/// - The lock removed: `the racer finished before it blocked`, and B returned `Ok(())`.
/// - The lock and the count in one statement: B blocked, and then returned `Ok(())` in place of
///   `Err(LastAdmin)`. The count used the snapshot from before the wait.
#[tokio::test]
async fn two_admins_cannot_revoke_each_other_at_the_same_time() {
    let Some(f) = service_fixture().await else { return };
    let first = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;
    let second = insert_grant(&f.store, 0xa2, u(2), "org_admin", org_scope(ORG)).await;

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    assert!(!f.store.removes_last_admin_in(&*a, &first).await.unwrap());
    assert!(f.store.revoke_in(&*a, first.id).await.unwrap());

    let mut b = spawn_revoke(&f, &second);
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, "select%for update%", |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    assert_eq!(b.await.unwrap(), Err(TenancyError::LastAdmin));
    assert_eq!(org_admins(&f.db).await, [u(2)]);
}

/// The foreign key of a new grant takes a key-share lock on the node row. So the revoke waits for
/// the new grant and then counts it. Without the wait, it would refuse.
#[tokio::test]
async fn a_revoke_waits_for_an_uncommitted_grant_and_counts_it() {
    let Some(f) = service_fixture().await else { return };
    let first = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;
    let id = u(0xa2);
    let incoming = RoleGrant {
        id,
        principal: pid(u(2)),
        linked_policy_id: format!("grant:{id}"),
        ..first.clone()
    };

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    f.store.grant_in(&*a, &incoming).await.unwrap();

    let mut b = spawn_revoke(&f, &first);
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, "select%for update%", |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    assert_eq!(b.await.unwrap(), Ok(()));
    assert_eq!(org_admins(&f.db).await, [u(2)]);
}

/// The opposite order: the grant waits for the node lock of the revoke. Both finish, so the two
/// lock orders do not deadlock.
#[tokio::test]
async fn a_grant_waits_for_an_uncommitted_revoke_and_then_succeeds() {
    let Some(f) = service_fixture().await else { return };
    let first = insert_grant(&f.store, 0xa1, u(1), "org_admin", org_scope(ORG)).await;
    insert_grant(&f.store, 0xa2, u(2), "org_admin", org_scope(ORG)).await;

    let a = begin(&f.db).await;
    let pid_a = pid_of(&*a).await;
    assert!(!f.store.removes_last_admin_in(&*a, &first).await.unwrap());
    assert!(f.store.revoke_in(&*a, first.id).await.unwrap());

    let (roles, actor) = (f.state.roles.clone(), f.actor.clone());
    let mut b = tokio::spawn(async move { roles.grant(&actor, &pid(u(3)).canonical(), "org_admin", &org_scope(ORG).canonical_prn()).await });
    support::race::expect_racer_blocked(&f.db, pid_a, &mut b, "insert%", |r| format!("{r:?}")).await;
    a.commit().await.unwrap();

    b.await.unwrap().unwrap();
    assert_eq!(org_admins(&f.db).await, [u(2), u(3)]);
}
