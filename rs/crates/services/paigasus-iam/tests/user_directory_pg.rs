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
    o2: TenancyNodeRef,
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
    let t1 = TeamId::from_parts(o1.uuid(), Uuid::from_u128(0x1100));
    exec(
        db,
        format!(
            r#"INSERT INTO "team" (id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', 't1', 'Team', 'active', now(), now())"#,
            t1.uuid(),
            o1.uuid(),
            t1.canonical()
        ),
    )
    .await;
    let p1 = ProjectId::from_parts(o1.uuid(), Uuid::from_u128(0x1110));
    exec(
        db,
        format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', '{}', 'p1', 'Project', 'active', now(), now())"#,
            p1.uuid(),
            t1.uuid(),
            o1.uuid(),
            p1.canonical()
        ),
    )
    .await;
    Tree {
        o1: TenancyNodeRef::Organization(o1),
        t1: TenancyNodeRef::Team(t1),
        p1: TenancyNodeRef::Project(p1),
        o2: TenancyNodeRef::Organization(o2),
    }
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
    let (a, b, c, d) = (
        seed_user(&db, 1, "a@x.io", "Ann", "active").await,
        seed_user(&db, 2, "b@x.io", "Bob", "active").await,
        seed_user(&db, 3, "c@x.io", "Cy", "active").await,
        seed_user(&db, 4, "d@x.io", "Di", "active").await,
    );
    join(&db, &a, &tree.o1).await;
    join(&db, &b, &tree.t1).await;
    join(&db, &c, &tree.p1).await;
    join(&db, &d, &tree.o2).await;

    let dir = PgUserDirectory::new(db.clone());
    let hits = dir.search(&q("", Some(&tree.o1))).await.unwrap();
    assert_eq!(ids(&hits), vec![a, b, c]);
}

#[tokio::test]
async fn a_team_scope_returns_the_team_and_its_projects_only() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let tree = seed_tree(&db).await;
    let (a, b, c) = (
        seed_user(&db, 1, "a@x.io", "Ann", "active").await,
        seed_user(&db, 2, "b@x.io", "Bob", "active").await,
        seed_user(&db, 3, "c@x.io", "Cy", "active").await,
    );
    join(&db, &a, &tree.o1).await;
    join(&db, &b, &tree.t1).await;
    join(&db, &c, &tree.p1).await;

    let dir = PgUserDirectory::new(db.clone());
    assert_eq!(ids(&dir.search(&q("", Some(&tree.t1))).await.unwrap()), vec![b, c.clone()]);
    assert_eq!(ids(&dir.search(&q("", Some(&tree.p1))).await.unwrap()), vec![c]);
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
