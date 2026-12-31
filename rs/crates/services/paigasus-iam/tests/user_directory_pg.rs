// SPDX-License-Identifier: Apache-2.0

//! Postgres coverage for SMA-928 and the batch lookup: `PgUserDirectory::search` and `get_many`
//! over real rows. It checks the scope predicate (the membership half and the role grant half),
//! the one-row-per-user rule, the literal match of the LIKE wildcards, the case rule, the keyset
//! cursor and the status. A Root grant never matches a node scope.
//!
//! The grant and `get_many` cases have the same names as the fake cases in `application/fakes.rs`.
//! The fake is `#[cfg(test)]`, so an integration test cannot call it.
//!
//! **Order parity with the fake.** The ASCII-only cases agree with `InMemoryUserDirectory`.
//! Outside ASCII, the `NAME` sort folds letter case and the `EMAIL` sort does not. A test here and
//! a fake case in `application/user_directory.rs` pin this with the same two users. Postgres
//! `lower()` and Rust `to_lowercase()` can differ for other letters.
//!
//! Runs against an ephemeral Postgres in Docker (see `tests/support/mod.rs`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::PgUserDirectory;
use paigasus_iam::adapters::persistence::entities::{principal, user};
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{
    OrganizationId, PrincipalId, PrincipalStatus, ProjectId, Sort, SortDirection, TeamId, TenancyNodeRef, UserBatchQuery, UserDirectory, UserSearchHit, UserSearchQuery, UserSortField,
};
use paigasus_kernel::Prn;
use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseConnection, DbBackend, Set, Statement};
use uuid::Uuid;

fn pid(n: u128) -> PrincipalId {
    PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
}

async fn exec(db: &DatabaseConnection, sql: String) {
    db.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, sql, [])).await.unwrap();
}

/// Seeds a principal and its `"user"` row. Raw values, so a test can use any email or name.
async fn seed_user(db: &DatabaseConnection, n: u128, email: &str, name: &str, status: &str) -> PrincipalId {
    let id = pid(n);
    let now = Utc::now();
    principal::ActiveModel {
        id: Set(id.uuid()),
        prn: Set(id.canonical()),
        kind: Set("user".to_string()),
        status: Set(status.to_string()),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db)
    .await
    .unwrap();
    user::ActiveModel {
        principal_id: Set(id.uuid()),
        email: Set(email.to_string()),
        display_name: Set(name.to_string()),
        locale: Set(None),
        timezone: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db)
    .await
    .unwrap();
    id
}

struct Tree {
    o1: TenancyNodeRef,
    t1: TenancyNodeRef,
    p1: TenancyNodeRef,
    /// A second team under O1, with its own project.
    t1b: TenancyNodeRef,
    p1b: TenancyNodeRef,
    o2: TenancyNodeRef,
    /// A team under O2 that has the same slug as `t1`, and a project under it.
    t2: TenancyNodeRef,
    p2: TenancyNodeRef,
}

async fn seed_team(db: &DatabaseConnection, org: &OrganizationId, n: u128, slug: &str) -> TeamId {
    let t = TeamId::from_parts(org.uuid(), Uuid::from_u128(n));
    exec(
        db,
        format!(
            r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', '{slug}', 'Team', 'active', now(), now())"#,
            t.uuid(),
            org.uuid(),
            t.canonical()
        ),
    )
    .await;
    t
}

async fn seed_project(db: &DatabaseConnection, team: &TeamId, n: u128, slug: &str) -> ProjectId {
    let p = ProjectId::from_parts(team.org_uuid(), Uuid::from_u128(n));
    exec(
        db,
        format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', '{}', '{slug}', 'Project', 'active', now(), now())"#,
            p.uuid(),
            team.uuid(),
            team.org_uuid(),
            p.canonical()
        ),
    )
    .await;
    p
}

async fn seed_tree(db: &DatabaseConnection) -> Tree {
    let org = |n: u128| OrganizationId::from_uuid(Uuid::from_u128(n));
    let (o1, o2) = (org(0x1000), org(0x2000));
    for (o, slug) in [(&o1, "o1"), (&o2, "o2")] {
        exec(
            db,
            format!(
                r#"INSERT INTO "organization" (id, prn, slug, name, status, created_at, updated_at)
                   VALUES ('{}', '{}', '{slug}', 'Org', 'active', now(), now())"#,
                o.uuid(),
                o.canonical()
            ),
        )
        .await;
    }
    let t1 = seed_team(db, &o1, 0x1100, "t1").await;
    let p1 = seed_project(db, &t1, 0x1110, "p1").await;
    let t1b = seed_team(db, &o1, 0x1200, "t1b").await;
    let p1b = seed_project(db, &t1b, 0x1210, "p1b").await;
    let t2 = seed_team(db, &o2, 0x2100, "t1").await;
    let p2 = seed_project(db, &t2, 0x2110, "p1").await;
    Tree {
        o1: TenancyNodeRef::Organization(o1),
        t1: TenancyNodeRef::Team(t1),
        p1: TenancyNodeRef::Project(p1),
        t1b: TenancyNodeRef::Team(t1b),
        p1b: TenancyNodeRef::Project(p1b),
        o2: TenancyNodeRef::Organization(o2),
        t2: TenancyNodeRef::Team(t2),
        p2: TenancyNodeRef::Project(p2),
    }
}

/// Eight users, one member on each node of the tree. Names sort in the order a..h.
async fn seed_members(db: &DatabaseConnection, tree: &Tree) -> Vec<PrincipalId> {
    let nodes = [&tree.o1, &tree.t1, &tree.p1, &tree.o2, &tree.t1b, &tree.p1b, &tree.t2, &tree.p2];
    let mut users = Vec::new();
    for (i, node) in nodes.into_iter().enumerate() {
        let n = 1 + i as u128;
        let u = seed_user(db, n, &format!("u{n}@x.io"), &format!("User {n}"), "active").await;
        join(db, &u, node).await;
        users.push(u);
    }
    users
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn join(db: &DatabaseConnection, who: &PrincipalId, node: &TenancyNodeRef) {
    let column = match node {
        TenancyNodeRef::Organization(_) => "org_id",
        TenancyNodeRef::Team(_) => "team_id",
        TenancyNodeRef::Project(_) => "project_id",
    };
    exec(
        db,
        format!(
            r#"INSERT INTO "membership" (id, principal_id, {column}, created_at) VALUES ('{}', '{}', '{}', now())"#,
            Uuid::from_u128(0x9000_0000 + u128::from(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))),
            who.uuid(),
            node.resource_uuid()
        ),
    )
    .await;
}

static NEXT_GRANT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Seeds a node role grant with raw SQL. `role_grant.role_key` has a foreign key to `role`, so the
/// caller first calls `support::seed_org_admin_role_row(db)`. The key `org_admin` is used at every
/// node: the SQL checks only the scope columns, not the role's scope kinds.
async fn grant(db: &DatabaseConnection, who: &PrincipalId, node: &TenancyNodeRef) {
    let (kind, column) = match node {
        TenancyNodeRef::Organization(_) => ("organization", "scope_org_id"),
        TenancyNodeRef::Team(_) => ("team", "scope_team_id"),
        TenancyNodeRef::Project(_) => ("project", "scope_project_id"),
    };
    let id = Uuid::from_u128(0x7000_0000 + u128::from(NEXT_GRANT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    exec(
        db,
        format!(
            r#"INSERT INTO "role_grant" (id, principal_id, role_key, scope_kind, scope_node_prn, {column}, linked_policy_id, created_at)
               VALUES ('{id}', '{}', 'org_admin', '{kind}', '{}', '{}', 'grant:{id}', now())"#,
            who.uuid(),
            node.canonical(),
            node.resource_uuid()
        ),
    )
    .await;
}

/// Seeds a Root grant: `scope_kind` is `root` and all three scope ids are NULL.
async fn grant_root(db: &DatabaseConnection, who: &PrincipalId) {
    let id = Uuid::from_u128(0x7000_0000 + u128::from(NEXT_GRANT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    exec(
        db,
        format!(
            r#"INSERT INTO "role_grant" (id, principal_id, role_key, scope_kind, scope_node_prn, linked_policy_id, created_at)
               VALUES ('{id}', '{}', 'org_admin', 'root', '{}', 'grant:{id}', now())"#,
            who.uuid(),
            root_prn().canonical()
        ),
    )
    .await;
}

async fn many(dir: &PgUserDirectory, who: &[PrincipalId], scope: Option<&TenancyNodeRef>) -> Vec<PrincipalId> {
    let mut got: Vec<PrincipalId> = dir
        .get_many(&UserBatchQuery {
            prns: who.to_vec(),
            scope: scope.cloned(),
        })
        .await
        .unwrap()
        .into_iter()
        .map(|u| u.principal_id)
        .collect();
    got.sort_by_key(PrincipalId::canonical);
    got
}

fn q(text: &str, scope: Option<&TenancyNodeRef>) -> UserSearchQuery {
    UserSearchQuery {
        text: text.to_string(),
        scope: scope.cloned(),
        after: None,
        limit: 50,
        sort: Sort::default(),
    }
}

fn ids(hits: &[UserSearchHit]) -> Vec<PrincipalId> {
    hits.iter().map(|h| h.user.principal_id.clone()).collect()
}

#[tokio::test]
async fn an_org_scope_returns_members_of_the_org_its_teams_and_its_projects() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    // u[0] O1, u[1] T1, u[2] P1, u[3] O2, u[4] T1b, u[5] P1b, u[6] T2, u[7] P2
    let u = seed_members(&db, &tree).await;

    let dir = PgUserDirectory::new(db.clone());
    let o1 = dir.search(&q("", Some(&tree.o1))).await.unwrap();
    assert_eq!(
        ids(&o1),
        vec![u[0].clone(), u[1].clone(), u[2].clone(), u[4].clone(), u[5].clone()],
        "O1 excludes the O2, T2 and P2 members"
    );
    let o2 = dir.search(&q("", Some(&tree.o2))).await.unwrap();
    assert_eq!(ids(&o2), vec![u[3].clone(), u[6].clone(), u[7].clone()]);
}

#[tokio::test]
async fn a_team_scope_returns_the_team_and_its_projects_only() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let u = seed_members(&db, &tree).await;

    let dir = PgUserDirectory::new(db.clone());
    let t1 = dir.search(&q("", Some(&tree.t1))).await.unwrap();
    assert_eq!(
        ids(&t1),
        vec![u[1].clone(), u[2].clone()],
        "T1 excludes the O1 member, the other O1 team's project member and the O2 tree"
    );
    let t1b = dir.search(&q("", Some(&tree.t1b))).await.unwrap();
    assert_eq!(ids(&t1b), vec![u[4].clone(), u[5].clone()]);
    let t2 = dir.search(&q("", Some(&tree.t2))).await.unwrap();
    assert_eq!(ids(&t2), vec![u[6].clone(), u[7].clone()]);
    assert_eq!(ids(&dir.search(&q("", Some(&tree.p1))).await.unwrap()), vec![u[2].clone()]);
    assert_eq!(ids(&dir.search(&q("", Some(&tree.p1b))).await.unwrap()), vec![u[5].clone()]);
    assert_eq!(ids(&dir.search(&q("", Some(&tree.p2))).await.unwrap()), vec![u[7].clone()]);
}

#[tokio::test]
async fn a_user_with_three_memberships_appears_once() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let a = seed_user(&db, 1, "a@x.io", "Ann", "active").await;
    for node in [&tree.o1, &tree.t1, &tree.p1] {
        join(&db, &a, node).await;
    }
    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("", Some(&tree.o1))).await.unwrap()), vec![a.clone()]);
    assert_eq!(ids(&dir.search(&q("", None)).await.unwrap()), vec![a]);
}

#[tokio::test]
async fn a_service_account_member_is_never_returned() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let user_id = seed_user(&db, 1, "svc-user@x.io", "svc user", "active").await;
    join(&db, &user_id, &tree.o1).await;
    // A service account is a principal of another kind, with no `"user"` row.
    let sa = pid(2);
    let now = Utc::now();
    principal::ActiveModel {
        id: Set(sa.uuid()),
        prn: Set(sa.canonical()),
        kind: Set("service_account".to_string()),
        status: Set("active".to_string()),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&db)
    .await
    .unwrap();
    join(&db, &sa, &tree.o1).await;

    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("", Some(&tree.o1))).await.unwrap()), vec![user_id]);
}

#[tokio::test]
async fn percent_underscore_and_backslash_match_literally() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let pct = seed_user(&db, 1, "p1@x.io", "100% sure", "active").await;
    let under = seed_user(&db, 2, "p2@x.io", "a_b", "active").await;
    let back = seed_user(&db, 3, "p3@x.io", "back\\slash", "active").await;
    seed_user(&db, 4, "p4@x.io", "plain", "active").await;

    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("%", None)).await.unwrap()), vec![pct]);
    assert_eq!(ids(&dir.search(&q("_", None)).await.unwrap()), vec![under]);
    assert_eq!(ids(&dir.search(&q("\\", None)).await.unwrap()), vec![back]);
}

#[tokio::test]
async fn the_match_ignores_case_outside_ascii() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let anna = seed_user(&db, 1, "änna@x.io", "Plain Name", "active").await;
    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("ÄNNA", None)).await.unwrap()), vec![anna]);
}

#[tokio::test]
async fn the_keyset_cursor_pages_without_gaps_or_repeats() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    // ASCII names only. Two users share a display name, so the prn breaks the tie.
    for (n, name) in [(1u128, "Dora"), (2, "amy"), (3, "Amy"), (4, "Zed"), (5, "bob")] {
        seed_user(&db, n, &format!("u{n}@x.io"), name, "active").await;
    }
    let dir = PgUserDirectory::new(db.clone());
    let whole = dir.search(&UserSearchQuery { limit: 10, ..q("", None) }).await.unwrap();
    let expected: Vec<(String, String)> = {
        let mut keys: Vec<(String, String)> = whole.iter().map(|h| (h.key.value.clone(), h.key.prn.clone())).collect();
        keys.sort();
        keys
    };
    let got: Vec<(String, String)> = whole.iter().map(|h| (h.key.value.clone(), h.key.prn.clone())).collect();
    assert_eq!(got, expected, "the order is (lower(display_name), prn) in byte order");
    assert_eq!(whole.len(), 5);

    let mut paged: Vec<UserSearchHit> = Vec::new();
    let mut after = None;
    for _ in 0..3 {
        let page = dir
            .search(&UserSearchQuery {
                limit: 2,
                after: after.clone(),
                ..q("", None)
            })
            .await
            .unwrap();
        after = page.last().map(|h| h.key.clone());
        paged.extend(page);
    }
    assert_eq!(paged, whole, "three pages of two equal the one page of ten");
}

#[tokio::test]
async fn every_status_is_returned() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let active = seed_user(&db, 1, "a@x.io", "Ann", "active").await;
    let disabled = seed_user(&db, 2, "b@x.io", "Bob", "disabled").await;
    let dir = PgUserDirectory::new(db.clone());
    let hits = dir.search(&q("", None)).await.unwrap();
    assert_eq!(ids(&hits), vec![active, disabled]);
    assert_eq!(hits[0].user.status, PrincipalStatus::Active);
    assert_eq!(hits[1].user.status, PrincipalStatus::Disabled);
}

#[tokio::test]
async fn a_team_grant_puts_a_user_in_the_org_scope() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let tree = seed_tree(&db).await;
    let u = seed_user(&db, 10, "u10@x.io", "User 10", "active").await;
    grant(&db, &u, &tree.t1).await;
    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("", Some(&tree.o1))).await.unwrap()), vec![u.clone()]);
    assert_eq!(ids(&dir.search(&q("", Some(&tree.t1))).await.unwrap()), vec![u.clone()]);
    assert!(dir.search(&q("", Some(&tree.o2))).await.unwrap().is_empty());
    let got = dir
        .get_many(&UserBatchQuery {
            prns: vec![u.clone()],
            scope: Some(tree.o1.clone()),
        })
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].principal_id, u);
    assert_eq!(got[0].email, "u10@x.io");
    assert!(many(&dir, &[u], Some(&tree.o2)).await.is_empty());
}

#[tokio::test]
async fn a_project_grant_puts_a_user_in_the_team_and_org_scope_only_above_it() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let tree = seed_tree(&db).await;
    let u = seed_user(&db, 11, "u11@x.io", "User 11", "active").await;
    grant(&db, &u, &tree.p1).await;
    let dir = PgUserDirectory::new(db.clone());
    for scope in [&tree.o1, &tree.t1, &tree.p1] {
        assert_eq!(ids(&dir.search(&q("", Some(scope))).await.unwrap()), vec![u.clone()]);
        assert_eq!(many(&dir, std::slice::from_ref(&u), Some(scope)).await, vec![u.clone()]);
    }
    for scope in [&tree.t1b, &tree.t2, &tree.o2] {
        assert!(dir.search(&q("", Some(scope))).await.unwrap().is_empty());
        assert!(many(&dir, std::slice::from_ref(&u), Some(scope)).await.is_empty());
    }
}

#[tokio::test]
async fn a_root_grant_puts_no_user_in_a_node_scope() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let tree = seed_tree(&db).await;
    let u = seed_user(&db, 12, "u12@x.io", "User 12", "active").await;
    grant_root(&db, &u).await;
    let dir = PgUserDirectory::new(db.clone());
    assert!(dir.search(&q("", Some(&tree.o1))).await.unwrap().is_empty());
    assert!(many(&dir, std::slice::from_ref(&u), Some(&tree.o1)).await.is_empty());
    assert_eq!(ids(&dir.search(&q("", None)).await.unwrap()), vec![u]);
}

#[tokio::test]
async fn a_user_with_a_membership_and_a_grant_appears_once() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let tree = seed_tree(&db).await;
    let u = seed_user(&db, 13, "u13@x.io", "User 13", "active").await;
    join(&db, &u, &tree.o1).await;
    grant(&db, &u, &tree.o1).await;
    grant(&db, &u, &tree.t1).await;
    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("", Some(&tree.o1))).await.unwrap()), vec![u]);
}

#[tokio::test]
async fn get_many_never_returns_a_service_account() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let user_id = seed_user(&db, 10, "u10@x.io", "User 10", "active").await;
    join(&db, &user_id, &tree.o1).await;
    let sa = pid(20);
    let now = Utc::now();
    principal::ActiveModel {
        id: Set(sa.uuid()),
        prn: Set(sa.canonical()),
        kind: Set("service_account".to_string()),
        status: Set("active".to_string()),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&db)
    .await
    .unwrap();
    join(&db, &sa, &tree.o1).await;
    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(many(&dir, &[sa.clone(), user_id.clone()], Some(&tree.o1)).await, vec![user_id.clone()]);
    assert_eq!(many(&dir, &[sa, user_id.clone()], None).await, vec![user_id]);
}

#[tokio::test]
async fn get_many_leaves_out_unknown_and_out_of_scope_prns() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let a = seed_user(&db, 30, "u30@x.io", "User 30", "active").await;
    let b = seed_user(&db, 31, "u31@x.io", "User 31", "active").await;
    join(&db, &a, &tree.o1).await;
    join(&db, &b, &tree.o2).await;
    let dir = PgUserDirectory::new(db.clone());
    let ask = [a.clone(), b.clone(), pid(999)];
    assert_eq!(many(&dir, &ask, Some(&tree.o1)).await, vec![a.clone()]);
    assert_eq!(many(&dir, &ask, None).await, vec![a, b]);
    assert!(many(&dir, &[], None).await.is_empty());
}

#[tokio::test]
async fn get_many_leaves_out_a_prn_with_a_region_slot() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let u = seed_user(&db, 10, "u10@x.io", "User 10", "active").await;
    let regional = PrincipalId::from_prn(Prn::build("iam", "eu", None, "principal", Uuid::from_u128(10)).unwrap());
    assert_ne!(regional.canonical(), u.canonical());
    let dir = PgUserDirectory::new(db.clone());
    assert!(many(&dir, &[regional], None).await.is_empty());
}

#[tokio::test]
async fn get_many_returns_each_user_once() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let tree = seed_tree(&db).await;
    let u = seed_user(&db, 10, "u10@x.io", "User 10", "active").await;
    // Distinct nodes: a unique key rejects two memberships, or two equal grants, in one node.
    join(&db, &u, &tree.o1).await;
    join(&db, &u, &tree.t1).await;
    grant(&db, &u, &tree.o1).await;
    grant(&db, &u, &tree.t1).await;
    let dir = PgUserDirectory::new(db.clone());
    let got = dir
        .get_many(&UserBatchQuery {
            prns: vec![u.clone()],
            scope: Some(tree.o1.clone()),
        })
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].principal_id, u);
}

#[tokio::test]
async fn get_many_with_two_hundred_prns_returns_every_match() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let mut real = Vec::new();
    for n in [10u128, 11, 12] {
        let u = seed_user(&db, n, &format!("u{n}@x.io"), &format!("User {n}"), "active").await;
        join(&db, &u, &tree.o1).await;
        real.push(u);
    }
    let mut ask = real.clone();
    ask.extend((0..197u128).map(|i| pid(5000 + i)));
    assert_eq!(ask.len(), 200);
    let dir = PgUserDirectory::new(db.clone());
    real.sort_by_key(PrincipalId::canonical);
    assert_eq!(many(&dir, &ask, Some(&tree.o1)).await, real);
    assert_eq!(many(&dir, &ask, None).await, real);
}

#[tokio::test]
async fn every_status_is_returned_by_get_many() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let active = seed_user(&db, 1, "a@x.io", "Ann", "active").await;
    let disabled = seed_user(&db, 2, "b@x.io", "Bob", "disabled").await;
    let dir = PgUserDirectory::new(db.clone());
    let got = dir
        .get_many(&UserBatchQuery {
            prns: vec![active.clone(), disabled.clone()],
            scope: None,
        })
        .await
        .unwrap();
    let status_of = |id: &PrincipalId| got.iter().find(|u| &u.principal_id == id).unwrap().status;
    assert_eq!(got.len(), 2);
    assert_eq!(status_of(&active), PrincipalStatus::Active);
    assert_eq!(status_of(&disabled), PrincipalStatus::Disabled);
}

/// SMA-928 end to end over the real `PgAuditLog`: a lookup that finds a user writes one audit row,
/// and a lookup that misses writes one more. Each row names the actor, the stored node and the
/// email, and records whether a user was found.
#[tokio::test]
async fn a_lookup_writes_one_audit_row_for_a_hit_and_one_for_a_miss() {
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::error::TenancyError;
    use paigasus_iam_core::{AuditFilter, AuditLog};

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("lookup-audit-admin", Some("lookup-audit-admin@example.com"), "paigasus", 3600);
    let actor_prn = support::provision_platform_admin(&state, &token).await;
    let actor = Prn::parse(&actor_prn).unwrap();
    let org = support::seed_org_ref(&db).await;
    let target = seed_user(&db, 7, "audit-target@x.io", "Target", "active").await;
    support::seed_member(&db, &target.canonical(), &org).await;

    let hit = state.user_directory.lookup_for_membership(&actor, &org.canonical(), "audit-target@x.io").await.unwrap();
    assert_eq!(hit.email, "audit-target@x.io");
    let miss = state.user_directory.lookup_for_membership(&actor, &org.canonical(), "nobody@x.io").await.unwrap_err();
    assert_eq!(miss, TenancyError::NotFound);

    let rows = paigasus_iam::adapters::persistence::PgAuditLog::new(db.clone())
        .query(&AuditFilter {
            actor_prn: None,
            resource_prn: Some(org.canonical()),
            action: Some("LookupUserForMembership".to_string()),
            outcome: None,
            from: None,
            to: None,
            cursor: None,
            limit: 50,
        })
        .await
        .unwrap()
        .entries;
    assert_eq!(rows.len(), 2, "one row for the hit and one for the miss: {rows:?}");
    let mut found: Vec<(String, bool)> = rows.iter().map(|r| (r.detail["email"].as_str().unwrap().to_string(), r.detail["found"].as_bool().unwrap())).collect();
    found.sort();
    assert_eq!(found, vec![("audit-target@x.io".to_string(), true), ("nobody@x.io".to_string(), false)]);
    assert!(rows.iter().all(|r| r.actor_prn.as_deref() == Some(actor_prn.as_str())));
}

/// SMA-930 over real Postgres: the lookup matches an email in other ASCII letter case, through
/// the expression `lower(email COLLATE "C")`. An exact match wins. One match in other case is
/// returned. Two matches in other case are `NotFound`. A non-ASCII letter does not fold.
#[tokio::test]
async fn a_lookup_matches_other_letter_case_only_when_one_user_matches() {
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::error::TenancyError;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("lookup-case-admin", Some("lookup-case-admin@example.com"), "paigasus", 3600);
    let actor = Prn::parse(&support::provision_platform_admin(&state, &token).await).unwrap();
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.canonical();
    let one = seed_user(&db, 21, "Exact@x.io", "Exact Upper", "active").await;
    let two = seed_user(&db, 22, "exact@x.io", "Exact Lower", "active").await;
    let only = seed_user(&db, 23, "Only@x.io", "Only", "active").await;
    let pair_a = seed_user(&db, 24, "Pair@x.io", "Pair A", "active").await;
    let pair_b = seed_user(&db, 25, "PAIR@x.io", "Pair B", "active").await;
    let umlaut = seed_user(&db, 26, "Äna@x.io", "Umlaut", "active").await;
    // Every user is a member of the organization, so only the email rules decide the answers.
    for user in [&one, &two, &only, &pair_a, &pair_b, &umlaut] {
        support::seed_member(&db, &user.canonical(), &org_ref).await;
    }

    let lookup = |email: &'static str| {
        let (state, actor, org) = (state.clone(), actor.clone(), org.clone());
        async move { state.user_directory.lookup_for_membership(&actor, &org, email).await }
    };
    assert_eq!(lookup("Exact@x.io").await.unwrap().principal_id, one);
    assert_eq!(lookup("exact@x.io").await.unwrap().principal_id, two);
    assert_eq!(lookup("ONLY@x.io").await.unwrap().principal_id, only);
    assert_eq!(lookup("pair@x.io").await.unwrap_err(), TenancyError::NotFound);
    assert_eq!(lookup("äna@x.io").await.unwrap_err(), TenancyError::NotFound);
}

/// SMA-974 option B over real Postgres. The lookup answers only for a user in the organization
/// that holds the target node. A user who is in another organization only gets the same answer as
/// an email with no account: `NotFound`, and an audit row that holds no user PRN.
#[tokio::test]
async fn a_lookup_answers_only_for_a_user_of_the_organization_of_the_node() {
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::error::TenancyError;
    use paigasus_iam_core::{AuditFilter, AuditLog};

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("lookup-org-admin", Some("lookup-org-admin@example.com"), "paigasus", 3600);
    let actor_prn = support::provision_platform_admin(&state, &token).await;
    let actor = Prn::parse(&actor_prn).unwrap();
    let tree = seed_tree(&db).await;
    let member = seed_user(&db, 31, "member@x.io", "Member", "active").await;
    join(&db, &member, &tree.t1).await;
    let outsider = seed_user(&db, 32, "outsider@x.io", "Outsider", "active").await;
    join(&db, &outsider, &tree.o2).await;
    let lookup = |node: &TenancyNodeRef, email: &'static str| {
        let (state, actor, node) = (state.clone(), actor.clone(), node.canonical());
        async move { state.user_directory.lookup_for_membership(&actor, &node, email).await }
    };

    // (a) A member of the organization is found from the organization, a team and a project.
    for node in [&tree.o1, &tree.t1, &tree.t1b, &tree.p1, &tree.p1b] {
        assert_eq!(lookup(node, "member@x.io").await.unwrap().principal_id, member, "node {}", node.canonical());
    }
    // (b) A user of another organization gets the answer of an unknown email, at every level.
    for node in [&tree.o1, &tree.t1, &tree.p1] {
        assert_eq!(lookup(node, "outsider@x.io").await.unwrap_err(), TenancyError::NotFound, "node {}", node.canonical());
        assert_eq!(lookup(node, "nobody@x.io").await.unwrap_err(), TenancyError::NotFound, "node {}", node.canonical());
    }
    // The other organization still finds its own user.
    assert_eq!(lookup(&tree.o2, "outsider@x.io").await.unwrap().principal_id, outsider);
    assert_eq!(lookup(&tree.t2, "member@x.io").await.unwrap_err(), TenancyError::NotFound);

    // (c) The audit row of the refused lookup is the row of a miss: no PRN, no name, no status.
    let rows = paigasus_iam::adapters::persistence::PgAuditLog::new(db.clone())
        .query(&AuditFilter {
            actor_prn: None,
            resource_prn: Some(tree.o1.canonical()),
            action: Some("LookupUserForMembership".to_string()),
            outcome: None,
            from: None,
            to: None,
            cursor: None,
            limit: 50,
        })
        .await
        .unwrap()
        .entries;
    let shape = |email: &str| {
        let row = rows.iter().find(|r| r.detail["email"] == email).unwrap_or_else(|| panic!("no audit row for {email}: {rows:?}"));
        row.detail.clone()
    };
    let (refused, unknown) = (shape("outsider@x.io"), shape("nobody@x.io"));
    assert_eq!(refused["found"], false);
    assert!(refused.get("user_prn").is_none(), "{refused}");
    let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys(&refused), keys(&unknown));
    let text = refused.to_string();
    for secret in [outsider.canonical(), "Outsider".to_string()] {
        assert!(!text.contains(&secret), "{text}");
    }
}

/// Starts the service, a platform admin and the seeded tree for the lookup tests below.
async fn lookup_world(name: &str) -> Option<(paigasus_iam::adapters::http::AppState, Prn, Tree, DatabaseConnection, impl Sized)> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let state = paigasus_iam::adapters::http::AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer(name, Some(&format!("{name}@example.com")), "paigasus", 3600);
    let actor = Prn::parse(&support::provision_platform_admin(&state, &token).await).unwrap();
    let tree = seed_tree(&db).await;
    Some((state, actor, tree, db, (node, idp)))
}

/// SMA-974 review I1. An account in another organization must not change the answer for a user of
/// this organization. Org 1 has `anna@x.io`. Org 2 has the case variant `Anna@x.io`. A lookup from
/// org 1 must answer as if the org 2 account did not exist.
#[tokio::test]
async fn an_account_of_another_organization_does_not_change_the_answer_for_a_case_variant() {
    let Some((state, actor, tree, db, _keep)) = lookup_world("lookup-variant-admin").await else {
        return;
    };
    let anna = seed_user(&db, 41, "anna@x.io", "Anna", "active").await;
    join(&db, &anna, &tree.o1).await;
    let other = seed_user(&db, 42, "Anna@x.io", "Anna Other", "active").await;
    join(&db, &other, &tree.o2).await;
    let lookup = |node: &TenancyNodeRef, email: &'static str| {
        let (state, actor, node) = (state.clone(), actor.clone(), node.canonical());
        async move { state.user_directory.lookup_for_membership(&actor, &node, email).await.map(|u| u.principal_id) }
    };
    assert_eq!(lookup(&tree.o1, "ANNA@x.io").await, Ok(anna.clone()));
    assert_eq!(lookup(&tree.o1, "Anna@x.io").await, Ok(anna.clone()), "the exact email of an outsider is no exact match here");
    assert_eq!(lookup(&tree.o1, "anna@x.io").await, Ok(anna));
    // Org 2 sees its own account for the exact email, and the one key match for the other case.
    assert_eq!(lookup(&tree.o2, "Anna@x.io").await, Ok(other.clone()));
    assert_eq!(lookup(&tree.o2, "ANNA@x.io").await, Ok(other));
}

/// SMA-974 review M1. The rule is: a membership OR a role grant on the organization or on a node
/// below it, whatever the status of that node. These cases pin the rule. A grant that stays after the
/// user left the organization counts as "in the organization".
#[tokio::test]
async fn the_organization_rule_counts_an_archived_node_and_a_grant_left_after_a_detach() {
    let Some((state, actor, tree, db, _keep)) = lookup_world("lookup-rule-admin").await else {
        return;
    };
    support::seed_org_admin_role_row(&db).await;
    let on_archived = seed_user(&db, 51, "archived@x.io", "On Archived", "active").await;
    join(&db, &on_archived, &tree.t1b).await;
    exec(&db, format!(r#"UPDATE "team" SET status = 'archived' WHERE id = '{}'"#, tree.t1b.resource_uuid())).await;
    let grant_only = seed_user(&db, 52, "grant@x.io", "Grant Only", "active").await;
    grant(&db, &grant_only, &tree.t1).await;
    let nobody = seed_user(&db, 53, "none@x.io", "No Link", "active").await;
    let _ = nobody;
    let lookup = |email: &'static str| {
        let (state, actor, node) = (state.clone(), actor.clone(), tree.o1.canonical());
        async move { state.user_directory.lookup_for_membership(&actor, &node, email).await.map(|u| u.principal_id) }
    };
    assert_eq!(lookup("archived@x.io").await, Ok(on_archived));
    assert_eq!(lookup("grant@x.io").await, Ok(grant_only));
    assert_eq!(lookup("none@x.io").await, Err(paigasus_iam::application::error::TenancyError::NotFound));
}

/// SMA-974 review M3. The filter runs before any row is read. A stored row of a user in another
/// organization that does not parse gives the answer for an unknown email, not an internal error.
#[tokio::test]
async fn a_corrupt_row_of_a_user_in_another_organization_is_not_found() {
    let Some((state, actor, tree, db, _keep)) = lookup_world("lookup-corrupt-admin").await else {
        return;
    };
    let bad = seed_user(&db, 61, "corrupt@x.io", "Corrupt", "active").await;
    join(&db, &bad, &tree.o2).await;
    exec(&db, format!(r#"UPDATE "principal" SET prn = 'not-a-prn' WHERE id = '{}'"#, bad.uuid())).await;
    let got = state.user_directory.lookup_for_membership(&actor, &tree.o1.canonical(), "corrupt@x.io").await;
    assert_eq!(got, Err(paigasus_iam::application::error::TenancyError::NotFound));
}

/// Reads the whole list in pages of `limit`. Each `after` is the key of the last row.
async fn read_all(dir: &PgUserDirectory, sort: Sort<UserSortField>, limit: u64) -> Vec<PrincipalId> {
    read_pages(dir, UserSearchQuery { sort, limit, ..q("", None) }).await
}

/// Reads all pages of `base`, from the first page.
async fn read_pages(dir: &PgUserDirectory, base: UserSearchQuery) -> Vec<PrincipalId> {
    let mut got = Vec::new();
    let mut after = None;
    for _ in 0..20 {
        let page = dir.search(&UserSearchQuery { after, ..base.clone() }).await.unwrap();
        if page.is_empty() {
            return got;
        }
        after = page.last().map(|h| h.key.clone());
        got.extend(ids(&page));
    }
    panic!("the list does not end: {base:?}");
}

#[tokio::test]
async fn each_user_sort_pages_without_gaps_or_repeats_in_both_directions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let long = format!("\"q\u{201c}{}", "\u{fc}".repeat(2000));
    for (n, email, name) in [
        (1u128, "b@x.io", "Dora"),
        (2, "B2@x.io", "amy"),
        (3, "a@x.io", "Amy"),
        (4, "\u{c4}nna@x.io", "\u{c4}rger"),
        (5, "\u{e4}nna@x.io", "bob"),
        (6, "z@x.io", long.as_str()),
    ] {
        seed_user(&db, n, email, name, "active").await;
    }
    let dir = PgUserDirectory::new(db.clone());
    for (field, ascending) in [(UserSortField::Email, [3u128, 2, 1, 6, 4, 5]), (UserSortField::Name, [6, 2, 3, 5, 1, 4])] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut expected: Vec<PrincipalId> = ascending.iter().map(|n| pid(*n)).collect();
            if direction == SortDirection::Desc {
                expected.reverse();
            }
            let sort = Sort { field, direction };
            for limit in [1, 4] {
                assert_eq!(read_all(&dir, sort, limit).await, expected, "{sort:?}, limit {limit}");
            }
        }
    }
}

#[tokio::test]
async fn the_email_sort_keeps_the_scope_and_the_query() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    for (n, email, node) in [
        (1u128, "a@x.io", &tree.o1),
        (2, "c@x.io", &tree.t1),
        (3, "b@x.io", &tree.p1),
        (4, "d@x.io", &tree.o2),
        (5, "e@y.io", &tree.o1),
    ] {
        let u = seed_user(&db, n, email, "Name", "active").await;
        join(&db, &u, node).await;
    }
    let dir = PgUserDirectory::new(db.clone());
    let sort = Sort {
        field: UserSortField::Email,
        direction: SortDirection::Desc,
    };
    let base = UserSearchQuery { sort, ..q("x.io", Some(&tree.o1)) };
    let hits = dir.search(&base).await.unwrap();
    assert_eq!(ids(&hits), vec![pid(2), pid(3), pid(1)]);
    // A later page keeps the scope and the query too.
    assert_eq!(read_pages(&dir, UserSearchQuery { limit: 1, ..base }).await, vec![pid(2), pid(3), pid(1)]);
}

/// The two users differ only by the case of a non-ASCII letter. The user with `ä` has the lower
/// PRN. The `NAME` sort folds `Ä`, so the two names are a tie and the PRN orders them. The `EMAIL`
/// sort folds only ASCII, so `Ä` comes before `ä` in byte order. The `NAME` result needs a database
/// with a UTF-8 locale.
#[tokio::test]
async fn the_name_sort_folds_a_non_ascii_letter_and_the_email_sort_does_not() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_user(&db, 1, "\u{e4}nna@x.io", "\u{e4}rger", "active").await;
    seed_user(&db, 2, "\u{c4}nna@x.io", "\u{c4}rger", "active").await;
    let dir = PgUserDirectory::new(db.clone());
    for (field, ascending) in [(UserSortField::Name, [1u128, 2]), (UserSortField::Email, [2, 1])] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut expected: Vec<PrincipalId> = ascending.iter().map(|n| pid(*n)).collect();
            if direction == SortDirection::Desc {
                expected.reverse();
            }
            let sort = Sort { field, direction };
            // A page of one row puts a cursor between the two rows.
            for limit in [1, 4] {
                assert_eq!(read_all(&dir, sort, limit).await, expected, "{sort:?}, limit {limit}");
            }
        }
    }
}

/// Two emails that differ only by ASCII case have the same sort value. The PRN orders them.
#[tokio::test]
async fn the_email_sort_breaks_a_case_tie_by_prn() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    // `B@x.io` is before `b@x.io` in byte order. Its PRN is after the PRN of `b@x.io`.
    for (n, email) in [(1u128, "c@x.io"), (3, "B@x.io"), (2, "b@x.io"), (4, "a@x.io")] {
        seed_user(&db, n, email, "Name", "active").await;
    }
    let dir = PgUserDirectory::new(db.clone());
    for (direction, expected) in [(SortDirection::Asc, [4u128, 2, 3, 1]), (SortDirection::Desc, [1, 3, 2, 4])] {
        let sort = Sort {
            field: UserSortField::Email,
            direction,
        };
        let expected: Vec<PrincipalId> = expected.iter().map(|n| pid(*n)).collect();
        // A page of one row puts a cursor between the two rows of the tie.
        for limit in [1, 4] {
            assert_eq!(read_all(&dir, sort, limit).await, expected, "{sort:?}, limit {limit}");
        }
    }
}
