// SPDX-License-Identifier: Apache-2.0

//! `LastAdminGuard` against Postgres (SMA-932): the Postgres adapter on `PgRoleGrantStore`
//! reports whether the revoke of a grant removes the last active holder of an admin role at
//! its node. Each test calls the guard on a `SeaOrmUnitOfWork` transaction.
//!
//! The seed helpers are file-local on purpose: the race tests of the next task live in this
//! file and reuse them.
//!
//! Runs against an ephemeral Postgres in Docker; the shared `support` module owns the Docker
//! policy (a missing daemon skips locally and fails in CI).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::authz::Generations;
use paigasus_iam::adapters::persistence::{PgRoleGrantStore, SeaOrmUnitOfWork};
use paigasus_iam_core::{GrantScope, LastAdminGuard, OrganizationId, PrincipalId, ProjectId, RoleGrant, RoleGrantStore, TeamId, TenancyNodeRef, UnitOfWork};
use paigasus_kernel::Prn;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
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
