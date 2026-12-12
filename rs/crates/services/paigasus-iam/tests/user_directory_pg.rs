// SPDX-License-Identifier: Apache-2.0

//! Postgres coverage for SMA-928: `PgUserDirectory::search` over real rows. It checks the scope
//! predicates, the one-row-per-user rule, the literal match of the LIKE wildcards, the case
//! rule, the keyset cursor and the status.
//!
//! **Order parity with the fake.** The ASCII-only cases agree with `InMemoryUserDirectory`.
//! Postgres `lower()` and Rust `to_lowercase()` differ outside ASCII, so the order test uses
//! ASCII names only.
//!
//! Runs against an ephemeral Postgres in Docker (see `tests/support/mod.rs`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::PgUserDirectory;
use paigasus_iam::adapters::persistence::entities::{principal, user};
use paigasus_iam_core::{OrganizationId, PrincipalId, PrincipalStatus, ProjectId, TeamId, TenancyNodeRef, UserDirectory, UserSearchHit, UserSearchQuery};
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

fn q(text: &str, scope: Option<&TenancyNodeRef>) -> UserSearchQuery {
    UserSearchQuery {
        text: text.to_string(),
        scope: scope.cloned(),
        after: None,
        limit: 50,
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
        let mut keys: Vec<(String, String)> = whole.iter().map(|h| (h.key.name_key.clone(), h.key.prn.clone())).collect();
        keys.sort();
        keys
    };
    let got: Vec<(String, String)> = whole.iter().map(|h| (h.key.name_key.clone(), h.key.prn.clone())).collect();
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
    seed_user(&db, 7, "audit-target@x.io", "Target", "active").await;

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
        .unwrap();
    assert_eq!(rows.len(), 2, "one row for the hit and one for the miss: {rows:?}");
    let mut found: Vec<(String, bool)> = rows.iter().map(|r| (r.detail["email"].as_str().unwrap().to_string(), r.detail["found"].as_bool().unwrap())).collect();
    found.sort();
    assert_eq!(found, vec![("audit-target@x.io".to_string(), true), ("nobody@x.io".to_string(), false)]);
    assert!(rows.iter().all(|r| r.actor_prn.as_deref() == Some(actor_prn.as_str())));
}
