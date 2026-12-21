// SPDX-License-Identifier: Apache-2.0

//! Migration m0022 and `PgInvitationStore` against real Postgres (SMA-930). Each test starts its
//! own container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use chrono::{DateTime, TimeDelta, Utc};
use paigasus_iam::adapters::id::KernelIdGenerator;
use paigasus_iam::adapters::persistence::pg_invitations::{USER_EXISTS_JOIN_SQL, USER_HAS_EMAIL_SQL};
use paigasus_iam::adapters::persistence::{Migrator, PgInvitationStore, SeaOrmUnitOfWork};
use paigasus_iam_core::{
    ConflictKind, Email, INVITATION_TTL_DAYS, IdGenerator, Invitation, InvitationFailure, InvitationLink, InvitationStore, LinkHash, NodeStatus, PrincipalId, ProjectId, RepositoryError,
    TenancyNodeRef, UnitOfWork,
};
use paigasus_kernel::Prn;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, TransactionTrait};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

async fn raw(db: &DatabaseConnection, sql: String) -> Result<(), sea_orm::DbErr> {
    db.execute_raw(Statement::from_string(DbBackend::Postgres, sql)).await.map(|_| ())
}

async fn scalar_bool(db: &DatabaseConnection, sql: &str) -> bool {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_string()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<bool>("", "v")
        .unwrap()
}

/// Makes the `policy` and `role` rows that `fk_invitation_role` needs. Idempotent.
async fn seed_role(db: &DatabaseConnection, key: &str) {
    raw(
        db,
        format!(
            r#"INSERT INTO "policy" (policy_id, kind, source, system, created_at, updated_at)
               VALUES ('{key}', 'template', 'permit(principal == ?principal, action, resource in ?resource);', false, now(), now())
               ON CONFLICT DO NOTHING"#
        ),
    )
    .await
    .unwrap();
    raw(
        db,
        format!(r#"INSERT INTO "role" (key, template_id, scope_kinds, system, created_at) VALUES ('{key}', '{key}', '[]', false, now()) ON CONFLICT DO NOTHING"#),
    )
    .await
    .unwrap();
}

/// A tenancy tree: one organization, one team and one project.
struct Tree {
    org: TenancyNodeRef,
    team: TenancyNodeRef,
    project: TenancyNodeRef,
}

async fn seed_tree(db: &DatabaseConnection) -> Tree {
    let org = support::seed_org_ref(db).await;
    let team = support::seed_team_ref(db, &org).await;
    let id: ProjectId = KernelIdGenerator.new_project_id(org.resource_uuid());
    raw(
        db,
        format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', '{}', 'project-{}', 'Test Project', 'active', now(), now())"#,
            id.uuid(),
            team.resource_uuid(),
            org.resource_uuid(),
            id.canonical(),
            id.uuid().simple()
        ),
    )
    .await
    .unwrap();
    Tree {
        org,
        team,
        project: TenancyNodeRef::Project(id),
    }
}

fn new_id() -> Uuid {
    KernelIdGenerator.new_membership_id()
}

fn inviter() -> PrincipalId {
    PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(77)).unwrap())
}

fn invitation(email: &str, node: &TenancyNodeRef, role_key: &str, created_at: DateTime<Utc>) -> Invitation {
    Invitation {
        id: KernelIdGenerator.new_membership_id(),
        email: Email::parse(email).unwrap(),
        node: node.clone(),
        role_key: role_key.to_string(),
        invited_by: inviter(),
        created_at,
        expires_at: created_at + TimeDelta::days(INVITATION_TTL_DAYS),
        failure: None,
        link: None,
    }
}

/// Inserts the rows in one committed transaction. A row with a `failure` gets it by `set_failure_in`.
async fn put(db: &DatabaseConnection, store: &PgInvitationStore, rows: &[Invitation]) {
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    for row in rows {
        store.insert_in(&*tx, row).await.unwrap();
        // `insert_in` never writes a failure. Only `set_failure_in` does.
        if let Some(failure) = row.failure {
            store.set_failure_in(&*tx, row.id, failure).await.unwrap();
        }
    }
    tx.commit().await.unwrap();
}

async fn seed_user(db: &DatabaseConnection, email: &str) {
    let id = new_id();
    support::seed_bare_principal_row(db, id).await;
    raw(
        db,
        format!(r#"INSERT INTO "user" (principal_id, email, display_name, created_at, updated_at) VALUES ('{id}', '{email}', 'U', now(), now())"#),
    )
    .await
    .unwrap();
}

async fn setup() -> Option<(testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>, DatabaseConnection, PgInvitationStore, Tree)> {
    let (node, db) = support::start_migrated_postgres().await?;
    for role in ["org_admin", "org_member", "team_member", "project_member"] {
        seed_role(&db, role).await;
    }
    let tree = seed_tree(&db).await;
    let store = PgInvitationStore::new(db.clone());
    Some((node, db, store, tree))
}

async fn count(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, "SELECT count(*) AS n FROM invitation".to_string()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap()
}

#[tokio::test]
async fn the_migration_creates_and_drops_the_table_and_the_index() {
    let Some((_node, db, _store, _tree)) = setup().await else { return };
    assert!(scalar_bool(&db, "SELECT to_regclass('invitation') IS NOT NULL AND to_regclass('ix_user_email_lower') IS NOT NULL AS v").await);
    Migrator::down(&db, Some(support::steps_down_to("m0021_tool_grants"))).await.expect("m0022 down");
    assert!(scalar_bool(&db, "SELECT to_regclass('invitation') IS NULL AND to_regclass('ix_user_email_lower') IS NULL AS v").await);
    Migrator::up(&db, None).await.expect("m0022 up again");
    assert!(scalar_bool(&db, "SELECT to_regclass('invitation') IS NOT NULL AND to_regclass('ix_user_email_lower') IS NOT NULL AS v").await);
}

const USER_INDEX: &str = "ix_user_email_lower";

/// `None`: no such index. `Some((valid, oid))`: the index exists, with `pg_index.indisvalid`.
async fn user_index(db: &DatabaseConnection) -> Option<(bool, i64)> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT i.indisvalid, i.indexrelid::bigint AS oid FROM pg_index i WHERE i.indexrelid = to_regclass('public.{USER_INDEX}')"),
        ))
        .await
        .unwrap()?;
    Some((row.try_get("", "indisvalid").unwrap(), row.try_get("", "oid").unwrap()))
}

/// A database with every migration before m0022.
async fn before_m0022() -> Option<(testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>, DatabaseConnection)> {
    let (node, db) = support::start_raw_postgres().await?;
    let before = Migrator::migrations().iter().position(|m| m.name() == "m0022_invitation").expect("m0022 is registered");
    Migrator::up(&db, Some(u32::try_from(before).unwrap())).await.expect("the migrations before m0022 must apply");
    assert_eq!(user_index(&db).await, None);
    Some((node, db))
}

#[tokio::test]
async fn m0022_up_down_up_keeps_a_valid_index() {
    let Some((_node, db)) = before_m0022().await else { return };
    Migrator::up(&db, Some(1)).await.expect("m0022 must apply");
    assert!(user_index(&db).await.expect("after up").0);
    Migrator::down(&db, Some(1)).await.expect("m0022 down must succeed");
    assert_eq!(user_index(&db).await, None, "after down");
    Migrator::up(&db, Some(1)).await.expect("m0022 must apply again");
    assert!(user_index(&db).await.expect("after the second up").0);
}

/// The operator command of the m0022 module docs, run before the upgrade. `CONCURRENTLY` runs
/// outside a transaction, so this also proves that the command works on the old schema.
#[tokio::test]
async fn m0022_keeps_an_index_that_an_operator_built() {
    let Some((_node, db)) = before_m0022().await else { return };
    seed_user(&db, "Anna@x.io").await;
    db.execute_unprepared(r#"CREATE INDEX CONCURRENTLY ix_user_email_lower ON "user" (lower(email COLLATE "C"));"#)
        .await
        .unwrap();
    let built = user_index(&db).await.expect("the operator built the index");
    Migrator::up(&db, Some(1)).await.expect("m0022 must accept the index");
    assert_eq!(user_index(&db).await, Some(built), "m0022 must not build the index again");
    assert!(scalar_bool(&db, "SELECT to_regclass('invitation') IS NOT NULL AS v").await);
}

/// A failed `CREATE INDEX CONCURRENTLY` leaves an INVALID index, and the planner ignores it.
#[tokio::test]
async fn m0022_refuses_an_invalid_leftover_index() {
    let Some((_node, db)) = before_m0022().await else { return };
    db.execute_unprepared(r#"CREATE INDEX ix_user_email_lower ON "user" (lower(email COLLATE "C"));"#).await.unwrap();
    db.execute_unprepared(&format!("UPDATE pg_index SET indisvalid = false WHERE indexrelid = '{USER_INDEX}'::regclass;"))
        .await
        .unwrap();
    assert!(!user_index(&db).await.unwrap().0, "sanity: the leftover index is INVALID");

    let err = Migrator::up(&db, Some(1)).await.expect_err("m0022 must refuse an INVALID index");
    let msg = err.to_string();
    assert!(msg.contains(USER_INDEX) && msg.contains("INVALID"), "the error must name the index and the cause: {msg}");
    assert!(scalar_bool(&db, "SELECT to_regclass('invitation') IS NULL AS v").await, "the refused migration leaves no table");
}

/// Without `COLLATE "C"` the index is valid, but the queries of IAM cannot use it.
#[tokio::test]
async fn m0022_refuses_a_valid_index_with_another_definition() {
    let Some((_node, db)) = before_m0022().await else { return };
    db.execute_unprepared(r#"CREATE INDEX ix_user_email_lower ON "user" (lower(email));"#).await.unwrap();

    let err = Migrator::up(&db, Some(1)).await.expect_err("m0022 must refuse a valid index with the wrong definition");
    let msg = err.to_string();
    assert!(msg.contains(USER_INDEX) && msg.contains("does not match"), "the error must name the index and the cause: {msg}");
    assert!(msg.contains("Found: CREATE INDEX"), "the error must show the found definition: {msg}");
}

#[tokio::test]
async fn a_row_round_trips_through_insert_and_find() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let mut row = invitation("Anna@X.io", &tree.team, "team_member", Utc::now());
    row.failure = Some(InvitationFailure::NodeArchived);
    put(&db, &store, std::slice::from_ref(&row)).await;
    let found = store.find(row.id).await.unwrap().expect("the row exists");
    // `timestamptz` keeps microseconds; compare the rest exactly.
    assert_eq!(
        (found.id, &found.email, &found.node, &found.role_key, &found.invited_by, found.failure),
        (row.id, &row.email, &row.node, &row.role_key, &row.invited_by, row.failure)
    );
    assert_eq!(found.email.as_str(), "Anna@X.io", "the email keeps its letter case");
    assert_eq!(found.created_at.timestamp_micros(), row.created_at.timestamp_micros());
    assert_eq!(found.expires_at.timestamp_micros(), row.expires_at.timestamp_micros());
    assert!(store.find(new_id()).await.unwrap().is_none());
}

/// Rust and Postgres must lower only the ASCII letters. `Ä` keeps its case in both, so the CHECK
/// constraint accepts the row and the match key finds it.
#[tokio::test]
async fn a_non_ascii_email_keeps_its_non_ascii_letters_in_the_key() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let row = invitation("ÄNNA@X.io", &tree.org, "org_member", Utc::now());
    put(&db, &store, std::slice::from_ref(&row)).await;
    assert!(scalar_bool(&db, "SELECT email = 'ÄNNA@X.io' AND email_key = 'Änna@x.io' AS v FROM invitation").await);
    let found = store.live("Änna@x.io", Utc::now()).await.unwrap();
    assert_eq!(found.iter().map(|i| (i.id, i.email.as_str())).collect::<Vec<_>>(), vec![(row.id, "ÄNNA@X.io")]);
    assert!(store.live("änna@x.io", Utc::now()).await.unwrap().is_empty(), "the key does not lower a non-ASCII letter");
}

#[tokio::test]
async fn a_second_row_for_the_same_key_and_node_is_a_conflict() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    for node in [&tree.org, &tree.team, &tree.project] {
        let role = match node {
            TenancyNodeRef::Organization(_) => "org_member",
            TenancyNodeRef::Team(_) => "team_member",
            TenancyNodeRef::Project(_) => "project_member",
        };
        put(&db, &store, &[invitation("A@x.io", node, role, Utc::now())]).await;
        let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
        let err = store.insert_in(&*tx, &invitation("a@X.io", node, role, Utc::now())).await.expect_err("the key repeats");
        assert!(matches!(err, RepositoryError::Conflict(ConflictKind::InvitationExists)), "{node:?}: {err:?}");
    }
}

#[tokio::test]
async fn the_same_email_on_two_nodes_is_allowed() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    put(
        &db,
        &store,
        &[invitation("a@x.io", &tree.org, "org_member", Utc::now()), invitation("a@x.io", &tree.team, "team_member", Utc::now())],
    )
    .await;
    assert_eq!(count(&db).await, 2);
}

#[tokio::test]
async fn a_row_with_two_nodes_or_a_stored_user_exists_is_refused_by_the_database() {
    let Some((_node, db, _store, tree)) = setup().await else { return };
    let (org, team) = (tree.org.resource_uuid(), tree.team.resource_uuid());
    let two_nodes = raw(
        &db,
        format!(
            "INSERT INTO invitation (id, email, email_key, org_id, team_id, role_key, invited_by, created_at, expires_at) VALUES ('{}', 'a@x.io', 'a@x.io', '{org}', '{team}', 'org_member', 'p', now(), now())",
            new_id()
        ),
    )
    .await;
    assert!(two_nodes.unwrap_err().to_string().contains("ck_invitation_one_node"));
    let stored = raw(
        &db,
        format!("INSERT INTO invitation (id, email, email_key, org_id, role_key, invited_by, created_at, expires_at, failure) VALUES ('{}', 'a@x.io', 'a@x.io', '{org}', 'org_member', 'p', now(), now(), 'user_exists')", new_id()),
    )
    .await;
    assert!(stored.unwrap_err().to_string().contains("ck_invitation_failure"));
    let wrong_key = raw(
        &db,
        format!(
            "INSERT INTO invitation (id, email, email_key, org_id, role_key, invited_by, created_at, expires_at) VALUES ('{}', 'A@x.io', 'A@x.io', '{org}', 'org_member', 'p', now(), now())",
            new_id()
        ),
    )
    .await;
    assert!(wrong_key.unwrap_err().to_string().contains("ck_invitation_email_key"));
}

#[tokio::test]
async fn list_returns_only_the_exact_node_in_created_order() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let t0 = Utc::now();
    let late = invitation("late@x.io", &tree.team, "team_member", t0 + TimeDelta::seconds(5));
    let early = invitation("early@x.io", &tree.team, "team_member", t0);
    let org_row = invitation("org@x.io", &tree.org, "org_member", t0);
    let project_row = invitation("project@x.io", &tree.project, "project_member", t0);
    put(&db, &store, &[late.clone(), early.clone(), org_row.clone(), project_row]).await;
    let ids = |views: Vec<paigasus_iam_core::InvitationView>| views.into_iter().map(|v| v.invitation.id).collect::<Vec<_>>();
    assert_eq!(ids(store.list(&tree.team, t0, 10, 0).await.unwrap()), vec![early.id, late.id]);
    assert_eq!(ids(store.list(&tree.org, t0, 10, 0).await.unwrap()), vec![org_row.id], "a team invite is not in the org list");
    assert_eq!(ids(store.list(&tree.team, t0, 1, 1).await.unwrap()), vec![late.id], "limit and offset page the list");
}

#[tokio::test]
async fn list_reports_user_exists_for_a_different_letter_case() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    seed_user(&db, "Anna@x.io").await;
    put(
        &db,
        &store,
        &[
            invitation("anna@x.io", &tree.org, "org_member", Utc::now()),
            invitation("bob@x.io", &tree.org, "org_member", Utc::now()),
        ],
    )
    .await;
    let views = store.list(&tree.org, Utc::now(), 10, 0).await.unwrap();
    let flag = |email: &str| views.iter().find(|v| v.invitation.email.as_str() == email).unwrap().user_exists;
    assert!(flag("anna@x.io"));
    assert!(!flag("bob@x.io"));
}

/// Two users whose emails differ only in letter case both match the key of one invite. The list
/// must return that invite one time, with and without paging (the LATERAL join has `LIMIT 1`).
#[tokio::test]
async fn list_returns_an_invite_one_time_when_two_users_match_its_key() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    seed_user(&db, "Anna@x.io").await;
    seed_user(&db, "ANNA@x.io").await;
    let first = Utc::now() - TimeDelta::seconds(10);
    put(
        &db,
        &store,
        &[
            invitation("anna@x.io", &tree.org, "org_member", first),
            invitation("bob@x.io", &tree.org, "org_member", first + TimeDelta::seconds(1)),
        ],
    )
    .await;
    let emails = |views: &[paigasus_iam_core::InvitationView]| views.iter().map(|v| v.invitation.email.as_str().to_string()).collect::<Vec<_>>();
    let all = store.list(&tree.org, Utc::now(), 10, 0).await.unwrap();
    assert_eq!(emails(&all), ["anna@x.io", "bob@x.io"]);
    assert!(all[0].user_exists);
    assert_eq!(emails(&store.list(&tree.org, Utc::now(), 1, 0).await.unwrap()), ["anna@x.io"]);
    assert_eq!(emails(&store.list(&tree.org, Utc::now(), 1, 1).await.unwrap()), ["bob@x.io"]);
    assert!(store.list(&tree.org, Utc::now(), 10, 2).await.unwrap().is_empty());
}

#[tokio::test]
async fn list_and_purge_drop_rows_past_the_retention() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let ttl = TimeDelta::days(INVITATION_TTL_DAYS);
    // `expires_at` is `created_at` plus the TTL, so these rows expired 30 d + 1 s, 30 d and 29 d ago.
    let gone = invitation("gone@x.io", &tree.org, "org_member", now - ttl - TimeDelta::days(30) - TimeDelta::seconds(1));
    let edge = invitation("edge@x.io", &tree.org, "org_member", now - ttl - TimeDelta::days(30));
    let kept = invitation("kept@x.io", &tree.org, "org_member", now - ttl - TimeDelta::days(29));
    put(&db, &store, &[gone.clone(), edge.clone(), kept.clone()]).await;
    let listed: Vec<Uuid> = store.list(&tree.org, now, 10, 0).await.unwrap().into_iter().map(|v| v.invitation.id).collect();
    assert!(!listed.contains(&gone.id), "past the retention");
    assert!(listed.contains(&edge.id) && listed.contains(&kept.id));
    assert_eq!(count(&db).await, 3, "a read deletes nothing");
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    store.purge_in(&*tx, now).await.unwrap();
    tx.commit().await.unwrap();
    assert!(store.find(gone.id).await.unwrap().is_none());
    assert!(store.find(edge.id).await.unwrap().is_some() && store.find(kept.id).await.unwrap().is_some());
}

#[tokio::test]
async fn purge_skips_a_row_that_another_transaction_locks() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let old = invitation("old@x.io", &tree.org, "org_member", now - TimeDelta::days(100));
    put(&db, &store, std::slice::from_ref(&old)).await;
    // A first transaction holds the row. The purge of a second one must not wait for it.
    let holder = db.begin().await.unwrap();
    holder
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM invitation WHERE id = $1 FOR UPDATE",
            [old.id.into()],
        ))
        .await
        .unwrap();
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), store.purge_in(&*tx, now))
        .await
        .expect("the purge must not wait")
        .unwrap();
    tx.commit().await.unwrap();
    assert!(store.find(old.id).await.unwrap().is_some(), "the locked row stays");
    holder.rollback().await.unwrap();
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    store.purge_in(&*tx, now).await.unwrap();
    tx.commit().await.unwrap();
    assert!(store.find(old.id).await.unwrap().is_none());
}

#[tokio::test]
async fn live_excludes_an_expired_and_a_failed_row() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let live = invitation("a@x.io", &tree.org, "org_member", now);
    let mut failed = invitation("a@x.io", &tree.team, "team_member", now);
    failed.failure = Some(InvitationFailure::Internal);
    let expired = invitation("a@x.io", &tree.project, "project_member", now - TimeDelta::days(20));
    let other = invitation("b@x.io", &tree.org, "org_member", now);
    put(&db, &store, &[live.clone(), failed, expired.clone(), other]).await;
    let ids = |rows: Vec<Invitation>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
    assert_eq!(ids(store.live("a@x.io", now).await.unwrap()), vec![live.id]);
    // At the exact expiry time the row is not live.
    assert!(store.live("a@x.io", live.expires_at).await.unwrap().is_empty());
    assert_eq!(
        ids(store.live("a@x.io", expired.expires_at - TimeDelta::seconds(1)).await.unwrap()).len(),
        2,
        "live reads by the time that the caller gives"
    );
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert_eq!(ids(store.live_in(&*tx, "a@x.io", now).await.unwrap()), vec![live.id]);
}

#[tokio::test]
async fn live_in_returns_rows_in_id_order() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let mut rows = vec![
        invitation("a@x.io", &tree.org, "org_member", now),
        invitation("a@x.io", &tree.team, "team_member", now),
        invitation("a@x.io", &tree.project, "project_member", now),
    ];
    // Insert in descending id order, so that the order of the result needs the ORDER BY.
    rows.sort_by_key(|r| std::cmp::Reverse(r.id));
    put(&db, &store, &rows).await;
    rows.sort_by_key(|r| r.id);
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    let got: Vec<Uuid> = store.live_in(&*tx, "a@x.io", now).await.unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(got, rows.iter().map(|r| r.id).collect::<Vec<_>>());
}

#[tokio::test]
async fn delete_dead_in_deletes_only_an_expired_or_failed_row_of_this_node() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let live = invitation("a@x.io", &tree.org, "org_member", now);
    let expired = invitation("a@x.io", &tree.team, "team_member", now - TimeDelta::days(20));
    let mut failed = invitation("a@x.io", &tree.project, "project_member", now);
    failed.failure = Some(InvitationFailure::EmailNotVerified);
    put(&db, &store, &[live.clone(), expired.clone(), failed.clone()]).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    for node in [&tree.org, &tree.team, &tree.project] {
        store.delete_dead_in(&*tx, "a@x.io", node, now).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert!(store.find(live.id).await.unwrap().is_some(), "a live row stays");
    assert!(store.find(expired.id).await.unwrap().is_none());
    assert!(store.find(failed.id).await.unwrap().is_none());
}

#[tokio::test]
async fn set_failure_in_stores_the_key_and_refuses_user_exists_before_the_statement() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let row = invitation("a@x.io", &tree.org, "org_member", Utc::now());
    put(&db, &store, std::slice::from_ref(&row)).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.set_failure_in(&*tx, row.id, InvitationFailure::UserExists).await.is_err());
    // The refusal sent no statement, so the transaction still works.
    store.set_failure_in(&*tx, row.id, InvitationFailure::InviterNotPermitted).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(store.find(row.id).await.unwrap().unwrap().failure, Some(InvitationFailure::InviterNotPermitted));
}

#[tokio::test]
async fn delete_in_reports_false_for_a_missing_row() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let row = invitation("a@x.io", &tree.org, "org_member", Utc::now());
    put(&db, &store, std::slice::from_ref(&row)).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.delete_in(&*tx, row.id).await.unwrap());
    assert!(!store.delete_in(&*tx, row.id).await.unwrap());
    assert!(!store.delete_in(&*tx, new_id()).await.unwrap());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn user_has_email_in_compares_the_lower_case_key() {
    let Some((_node, db, store, _tree)) = setup().await else { return };
    seed_user(&db, "Anna@X.io").await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.user_has_email_in(&*tx, "anna@x.io").await.unwrap());
    assert!(!store.user_has_email_in(&*tx, "bob@x.io").await.unwrap());
    assert!(
        !store.user_has_email_in(&*tx, "Anna@X.io").await.unwrap(),
        "the key is already lower case; a mixed-case key does not match"
    );
}

#[tokio::test]
async fn lock_email_in_blocks_a_second_transaction_until_the_first_ends() {
    let Some((_node, db, store, _tree)) = setup().await else { return };
    let first = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    store.lock_email_in(&*first, "a@x.io").await.unwrap();
    let second = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    // Another key does not wait.
    tokio::time::timeout(std::time::Duration::from_secs(10), store.lock_email_in(&*second, "b@x.io"))
        .await
        .expect("another key must not wait")
        .unwrap();
    let waiting = tokio::time::timeout(std::time::Duration::from_millis(500), store.lock_email_in(&*second, "a@x.io")).await;
    assert!(waiting.is_err(), "the same key must wait for the first transaction");
}

#[tokio::test]
async fn lock_node_in_reports_none_for_a_missing_node_and_the_effective_status() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let status = |node: TenancyNodeRef| {
        let (uow, store) = (&uow, &store);
        async move {
            let tx = uow.begin().await.unwrap();
            store.lock_node_in(&*tx, &node).await.unwrap()
        }
    };
    for node in [&tree.org, &tree.team, &tree.project] {
        assert_eq!(status(node.clone()).await, Some(NodeStatus::Active));
    }
    let gone_team = TenancyNodeRef::Team(KernelIdGenerator.new_team_id(tree.org.resource_uuid()));
    let gone_project = TenancyNodeRef::Project(KernelIdGenerator.new_project_id(tree.org.resource_uuid()));
    let gone_org = TenancyNodeRef::Organization(KernelIdGenerator.new_organization_id());
    for node in [gone_org, gone_team, gone_project] {
        assert_eq!(status(node).await, None);
    }
}

#[tokio::test]
async fn lock_node_in_reports_an_archived_parent() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    raw(&db, format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{}'"#, tree.org.resource_uuid()))
        .await
        .unwrap();
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert_eq!(store.lock_node_in(&*tx, &tree.project).await.unwrap(), Some(NodeStatus::Archived), "project active, org archived");
    assert_eq!(store.lock_node_in(&*tx, &tree.team).await.unwrap(), Some(NodeStatus::Archived));
    assert_eq!(store.lock_node_in(&*tx, &tree.org).await.unwrap(), Some(NodeStatus::Archived));
}

#[tokio::test]
async fn lock_node_in_holds_a_share_lock_that_blocks_an_archive() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert_eq!(store.lock_node_in(&*tx, &tree.project).await.unwrap(), Some(NodeStatus::Active));
    // The archive of the org must wait for the lock on a parent.
    let archive = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        raw(&db, format!(r#"UPDATE "organization" SET status = 'archived' WHERE id = '{}'"#, tree.org.resource_uuid())),
    )
    .await;
    assert!(archive.is_err(), "the update must wait for the share lock");
}

#[tokio::test]
async fn deleting_a_node_or_a_role_deletes_its_invites() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    put(
        &db,
        &store,
        &[
            invitation("a@x.io", &tree.org, "org_member", now),
            invitation("a@x.io", &tree.team, "team_member", now),
            invitation("a@x.io", &tree.project, "project_member", now),
            invitation("b@x.io", &tree.org, "org_admin", now),
        ],
    )
    .await;
    raw(&db, format!(r#"DELETE FROM "project" WHERE id = '{}'"#, tree.project.resource_uuid())).await.unwrap();
    assert_eq!(count(&db).await, 3);
    raw(&db, format!(r#"DELETE FROM "team" WHERE id = '{}'"#, tree.team.resource_uuid())).await.unwrap();
    assert_eq!(count(&db).await, 2);
    raw(&db, r#"DELETE FROM "role" WHERE key = 'org_admin'"#.to_string()).await.unwrap();
    assert_eq!(count(&db).await, 1, "a retired role takes its invites with it");
    // The org delete needs its dependents gone first in real use; here the invite must cascade.
    raw(&db, format!(r#"DELETE FROM "organization" WHERE id = '{}'"#, tree.org.resource_uuid())).await.unwrap();
    assert_eq!(count(&db).await, 0);
}

#[tokio::test]
async fn the_email_lookup_uses_the_expression_index() {
    let Some((_node, db, _store, _tree)) = setup().await else { return };
    seed_user(&db, "Anna@x.io").await;
    // `enable_seqscan` is a session setting, so the plan runs on one transaction.
    let txn = db.begin().await.unwrap();
    txn.execute_raw(Statement::from_string(DbBackend::Postgres, "SET LOCAL enable_seqscan = off".to_string()))
        .await
        .unwrap();
    let plan = txn
        .query_all_raw(Statement::from_sql_and_values(DbBackend::Postgres, format!("EXPLAIN {USER_HAS_EMAIL_SQL}"), ["anna@x.io".into()]))
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get_by_index::<String>(0).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(plan.contains("ix_user_email_lower"), "the plan must name the expression index:\n{plan}");
    let list_plan = txn
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("EXPLAIN SELECT (ux.present IS NOT NULL) FROM invitation i {USER_EXISTS_JOIN_SQL}"),
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get_by_index::<String>(0).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(list_plan.contains("ix_user_email_lower"), "the list statement must use the expression index:\n{list_plan}");
}

#[tokio::test]
async fn list_breaks_a_created_at_tie_by_id() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let mut rows: Vec<Invitation> = ["a", "b", "c"].iter().map(|n| invitation(&format!("{n}@x.io"), &tree.org, "org_member", now)).collect();
    // The same `created_at`, inserted in descending id order.
    rows.sort_by_key(|r| std::cmp::Reverse(r.id));
    put(&db, &store, &rows).await;
    rows.sort_by_key(|r| r.id);
    let got: Vec<Uuid> = store.list(&tree.org, now, 10, 0).await.unwrap().into_iter().map(|v| v.invitation.id).collect();
    assert_eq!(got, rows.iter().map(|r| r.id).collect::<Vec<_>>());
}

#[tokio::test]
async fn live_in_takes_row_locks() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let row = invitation("a@x.io", &tree.org, "org_member", now);
    put(&db, &store, std::slice::from_ref(&row)).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let first = uow.begin().await.unwrap();
    assert_eq!(store.live_in(&*first, "a@x.io", now).await.unwrap().len(), 1);
    let second = uow.begin().await.unwrap();
    let (store2, id) = (store.clone(), row.id);
    let delete = tokio::spawn(async move {
        let deleted = store2.delete_in(&*second, id).await.unwrap();
        (second, deleted)
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!delete.is_finished(), "the delete must wait for the row lock of live_in");
    first.commit().await.unwrap();
    let (second, deleted) = tokio::time::timeout(std::time::Duration::from_secs(10), delete)
        .await
        .expect("the delete must end after the commit")
        .unwrap();
    assert!(deleted);
    second.commit().await.unwrap();
}

/// Two creates, for the emails `a` and `b`. Each has an old row (past the retention) that the
/// other's `purge_in` can take: the `a` row at the org of `a`, the `b` row at the team of `b`.
/// `holder` locks the `a` row first, so that the purge of the first create skips it and the purge
/// of the second create takes it. That splits the two old rows between the creates. Returns the
/// results of the two creates.
async fn two_creates(dead_first: bool) -> Option<(Result<(), RepositoryError>, Result<(), RepositoryError>)> {
    use std::time::Duration;
    let (_node, db, store, tree) = setup().await?;
    let now = Utc::now();
    let old = now - TimeDelta::days(100);
    let row_a = invitation("a@x.io", &tree.org, "org_member", old);
    let row_b = invitation("b@x.io", &tree.team, "team_member", old);
    put(&db, &store, &[row_a.clone(), row_b.clone()]).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    type Tx = Box<dyn paigasus_iam_core::Transaction>;
    // One step of a create, on its own task. It gives the transaction back.
    let dead = |store: PgInvitationStore, tx: Tx, key: &'static str, node: TenancyNodeRef| async move {
        let r = store.delete_dead_in(&*tx, key, &node, now).await;
        (tx, r)
    };
    let purge = |store: PgInvitationStore, tx: Tx| async move {
        let r = store.purge_in(&*tx, now).await;
        (tx, r)
    };
    let holder = db.begin().await.unwrap();
    holder
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM invitation WHERE id = $1 FOR UPDATE",
            [row_a.id.into()],
        ))
        .await
        .unwrap();
    let (tx1, tx2) = (uow.begin().await.unwrap(), uow.begin().await.unwrap());
    let settle = || tokio::time::sleep(Duration::from_millis(300));
    let (r1, r2);
    if dead_first {
        // Create 1 waits for the holder at its first step. Create 2 deletes its own row.
        let t1 = tokio::spawn(dead(store.clone(), tx1, "a@x.io", tree.org.clone()));
        settle().await;
        let (tx2, ok) = dead(store.clone(), tx2, "b@x.io", tree.team.clone()).await;
        ok.unwrap();
        holder.rollback().await.unwrap();
        let (tx1, ok) = t1.await.unwrap();
        ok.unwrap();
        let (tx1, p1) = tokio::time::timeout(Duration::from_secs(10), purge(store.clone(), tx1)).await.expect("purge 1 must not wait");
        let (tx2, p2) = tokio::time::timeout(Duration::from_secs(10), purge(store.clone(), tx2)).await.expect("purge 2 must not wait");
        r1 = match p1 {
            Ok(()) => tx1.commit().await,
            Err(e) => Err(e),
        };
        r2 = match p2 {
            Ok(()) => tx2.commit().await,
            Err(e) => Err(e),
        };
    } else {
        // The purge of create 1 takes the `b` row and skips the `a` row. Then the holder ends and
        // the purge of create 2 takes the `a` row and skips the `b` row. Then each `delete_dead_in`
        // waits for the row that the other create holds.
        let (tx1, p1) = purge(store.clone(), tx1).await;
        p1.unwrap();
        holder.rollback().await.unwrap();
        let (tx2, p2) = purge(store.clone(), tx2).await;
        p2.unwrap();
        let t1 = tokio::spawn(dead(store.clone(), tx1, "a@x.io", tree.org.clone()));
        let t2 = tokio::spawn(dead(store.clone(), tx2, "b@x.io", tree.team.clone()));
        let end = |h: tokio::task::JoinHandle<(Tx, Result<(), RepositoryError>)>| async move {
            let (tx, r) = tokio::time::timeout(Duration::from_secs(20), h).await.expect("no deadlock check ended the wait").unwrap();
            match r {
                Ok(()) => tx.commit().await,
                Err(e) => Err(e),
            }
        };
        let (a, b) = tokio::join!(end(t1), end(t2));
        r1 = a;
        r2 = b;
    }
    Some((r1, r2))
}

#[tokio::test]
async fn delete_dead_then_purge_lets_two_creates_commit() {
    let Some((r1, r2)) = two_creates(true).await else { return };
    r1.expect("create 1 commits");
    r2.expect("create 2 commits");
}

/// The negative control of the test above: the reversed order deadlocks, and Postgres aborts one create.
#[tokio::test]
async fn purge_then_delete_dead_deadlocks_two_creates() {
    let Some((r1, r2)) = two_creates(false).await else { return };
    assert!(r1.is_err() || r2.is_err(), "the reversed order must make Postgres abort one create");
}

/// Two `CreateInvitation` calls for one email and node at once: the email lock and the unique index
/// give one invite. The loser gets `invitation-already-exists`, never a backend error.
#[tokio::test]
async fn two_creates_at_once_give_one_invite() {
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::error::TenancyError;

    let Some((_node, db)) = support::start_migrated_postgres().await else { return };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("race-admin", Some("race-admin@example.com"), "paigasus", 3600);
    let admin = support::provision_platform_admin(&state, &token).await;
    let admin = Prn::parse(&admin).unwrap();
    let org = support::seed_org_ref(&db).await;
    let store = PgInvitationStore::new(db.clone());
    for round in 0..5 {
        let email = format!("race{round}@x.io");
        let (node, upper) = (org.canonical(), email.to_uppercase());
        let (a, b) = tokio::join!(
            state.invitations.create(&admin, &node, &email, "org_member"),
            state.invitations.create(&admin, &node, &upper, "org_member"),
        );
        let results = [a, b];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "round {round}: {results:?}");
        let loser = results.iter().find_map(|r| r.as_ref().err()).unwrap();
        assert_eq!(*loser, TenancyError::InvitationAlreadyExists, "round {round}");
        assert_eq!(store.live(&email, Utc::now()).await.unwrap().len(), 1, "round {round}");
    }
}

fn link(byte: u8, at: DateTime<Utc>) -> InvitationLink {
    InvitationLink {
        hash: LinkHash::new(vec![byte; 32]),
        created_at: at,
    }
}

async fn text(db: &DatabaseConnection, sql: &str) -> Option<String> {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql.to_string()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<Option<String>>("", "v")
        .unwrap()
}

/// A database with every migration before m0023.
async fn before_m0023() -> Option<(testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>, DatabaseConnection)> {
    let (node, db) = support::start_raw_postgres().await?;
    let before = Migrator::migrations().iter().position(|m| m.name() == "m0023_invitation_link").expect("m0023 is registered");
    Migrator::up(&db, Some(u32::try_from(before).unwrap())).await.expect("the migrations before m0023 must apply");
    Some((node, db))
}

#[tokio::test]
async fn m0023_clears_the_failure_of_a_0_7_0_row() {
    let Some((_node, db)) = before_m0023().await else { return };
    for role in ["org_member"] {
        seed_role(&db, role).await;
    }
    let org = support::seed_org_ref(&db).await;
    let id = new_id();
    raw(
        &db,
        format!(
            r#"INSERT INTO invitation (id, email, email_key, org_id, role_key, invited_by, created_at, expires_at, failure)
               VALUES ('{id}', 'a@x.io', 'a@x.io', '{}', 'org_member', 'prn:pgs:iam:::principal/{id}', now(), now() + interval '1 day', 'email_not_verified')"#,
            org.resource_uuid()
        ),
    )
    .await
    .unwrap();
    Migrator::up(&db, None).await.expect("m0023 must apply");
    assert_eq!(text(&db, "SELECT failure AS v FROM invitation").await, None);
    assert!(scalar_bool(&db, "SELECT link_hash IS NULL AND link_created_at IS NULL AS v FROM invitation").await);
}

#[tokio::test]
async fn m0023_down_and_up_again() {
    let Some((_node, db, _store, _tree)) = setup().await else { return };
    let has_cols = "SELECT (SELECT count(*) FROM information_schema.columns WHERE table_name = 'invitation' AND column_name IN ('link_hash', 'link_created_at')) = 2 AS v";
    assert!(scalar_bool(&db, has_cols).await);
    Migrator::down(&db, Some(1)).await.expect("m0023 down");
    assert!(!scalar_bool(&db, has_cols).await);
    assert!(scalar_bool(&db, "SELECT to_regclass('uq_invitation_link_hash') IS NULL AS v").await);
    Migrator::up(&db, Some(1)).await.expect("m0023 up again");
    assert!(scalar_bool(&db, has_cols).await);
    assert!(scalar_bool(&db, "SELECT to_regclass('uq_invitation_link_hash') IS NOT NULL AS v").await);
}

#[tokio::test]
async fn find_by_link_hash_finds_only_the_current_hash() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let row = invitation("a@x.io", &tree.org, "org_member", now);
    put(&db, &store, std::slice::from_ref(&row)).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.set_link_in(&*tx, row.id, &link(1, now), row.expires_at).await.unwrap());
    tx.commit().await.unwrap();
    let found = store.find_by_link_hash(&link(1, now).hash).await.unwrap().expect("the first hash finds the row");
    assert_eq!(found.id, row.id);
    assert_eq!(found.link, Some(link(1, now)));
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.set_link_in(&*tx, row.id, &link(2, now), row.expires_at).await.unwrap());
    tx.commit().await.unwrap();
    assert!(store.find_by_link_hash(&link(1, now).hash).await.unwrap().is_none());
    assert_eq!(store.find_by_link_hash(&link(2, now).hash).await.unwrap().map(|i| i.id), Some(row.id));
}

#[tokio::test]
async fn a_second_row_with_the_same_link_hash_is_refused() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let mut a = invitation("a@x.io", &tree.org, "org_member", now);
    a.link = Some(link(5, now));
    let mut b = invitation("b@x.io", &tree.org, "org_member", now);
    b.link = Some(link(5, now));
    put(&db, &store, &[a]).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.insert_in(&*tx, &b).await.is_err(), "the unique index must refuse the same hash");
}

#[tokio::test]
async fn set_link_in_reports_false_for_a_missing_row() {
    let Some((_node, db, store, _tree)) = setup().await else { return };
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(!store.set_link_in(&*tx, Uuid::from_u128(42), &link(1, Utc::now()), Utc::now()).await.unwrap());
}

#[tokio::test]
async fn set_link_in_moves_expires_at_and_clears_failure() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let row = invitation("a@x.io", &tree.org, "org_member", now);
    put(&db, &store, std::slice::from_ref(&row)).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    store.set_failure_in(&*tx, row.id, InvitationFailure::Internal).await.unwrap();
    let later = now + TimeDelta::days(30);
    assert!(store.set_link_in(&*tx, row.id, &link(3, now), later).await.unwrap());
    tx.commit().await.unwrap();
    let got = store.find(row.id).await.unwrap().unwrap();
    assert_eq!(got.failure, None);
    assert_eq!(got.expires_at.timestamp_micros(), later.timestamp_micros());
    assert_eq!(got.link.map(|l| l.hash), Some(link(3, now).hash));
}

#[tokio::test]
async fn lock_in_returns_none_for_a_deleted_row() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let row = invitation("a@x.io", &tree.org, "org_member", Utc::now());
    put(&db, &store, std::slice::from_ref(&row)).await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert_eq!(store.lock_in(&*tx, row.id).await.unwrap().map(|i| i.id), Some(row.id));
    assert!(store.delete_in(&*tx, row.id).await.unwrap());
    assert!(store.lock_in(&*tx, row.id).await.unwrap().is_none());
}

#[tokio::test]
async fn is_member_and_has_grant_see_exactly_one_node() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let person = new_id();
    support::seed_bare_principal_row(&db, person).await;
    let principal = PrincipalId::from_uuid(person);
    raw(
        &db,
        format!(
            r#"INSERT INTO membership (id, principal_id, org_id, created_at) VALUES ('{}', '{person}', '{}', now())"#,
            new_id(),
            tree.org.resource_uuid()
        ),
    )
    .await
    .unwrap();
    raw(
        &db,
        format!(
            r#"INSERT INTO role_grant (id, principal_id, role_key, scope_kind, scope_node_prn, scope_org_id, linked_policy_id, created_at)
               VALUES ('{}', '{person}', 'org_member', 'organization', '{}', '{}', 'grant:x', now())"#,
            new_id(),
            tree.org.canonical(),
            tree.org.resource_uuid()
        ),
    )
    .await
    .unwrap();
    assert!(store.is_member(&principal, &tree.org).await.unwrap());
    assert!(!store.is_member(&principal, &tree.team).await.unwrap());
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.is_member_in(&*tx, &principal, &tree.org).await.unwrap());
    assert!(!store.is_member_in(&*tx, &principal, &tree.team).await.unwrap(), "an org membership is not a team membership");
    assert!(store.has_grant_in(&*tx, &principal, "org_member", &tree.org).await.unwrap());
    assert!(!store.has_grant_in(&*tx, &principal, "org_member", &tree.team).await.unwrap());
    assert!(!store.has_grant_in(&*tx, &principal, "team_member", &tree.org).await.unwrap());
}
