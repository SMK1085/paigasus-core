// SPDX-License-Identifier: Apache-2.0

//! Migration m0022 and `PgInvitationStore` against real Postgres (SMA-930). Each test starts its
//! own container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use paigasus_iam::adapters::id::KernelIdGenerator;
use paigasus_iam::adapters::persistence::{Migrator, PgInvitationStore, SeaOrmUnitOfWork};
use paigasus_iam_core::{
    ConflictKind, Email, INVITATION_TTL_DAYS, IdGenerator, Invitation, InvitationLink, InvitationStore, LinkHash, NodeStatus, PrincipalId, ProjectId, RepositoryError, TenancyNodeRef, UnitOfWork,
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
        link: None,
    }
}

/// Writes a `failure` key with SQL, as version 0.7.0 did. The domain has no failure since SMA-974.
async fn set_failure(db: &DatabaseConnection, id: Uuid, failure: &str) {
    raw(db, format!("UPDATE invitation SET failure = '{failure}' WHERE id = '{id}'")).await.unwrap();
}

/// Inserts the rows in one committed transaction.
async fn put(db: &DatabaseConnection, store: &PgInvitationStore, rows: &[Invitation]) {
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    for row in rows {
        store.insert_in(&*tx, row).await.unwrap();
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
    row.link = Some(link(4, row.created_at));
    put(&db, &store, std::slice::from_ref(&row)).await;
    let found = store.find(row.id).await.unwrap().expect("the row exists");
    // `timestamptz` keeps microseconds; compare the rest exactly.
    assert_eq!(
        (found.id, &found.email, &found.node, &found.role_key, &found.invited_by, found.link.as_ref().map(|l| &l.hash)),
        (row.id, &row.email, &row.node, &row.role_key, &row.invited_by, row.link.as_ref().map(|l| &l.hash))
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
    assert_eq!(row.email.match_key(), "Änna@x.io", "Rust and Postgres build the same key");
    assert!(
        !scalar_bool(&db, "SELECT email_key = 'änna@x.io' AS v FROM invitation").await,
        "the key does not lower a non-ASCII letter"
    );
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
    let ids = |found: Vec<Invitation>| found.into_iter().map(|i| i.id).collect::<Vec<_>>();
    assert_eq!(ids(store.list(&tree.team, t0, 10, 0).await.unwrap()), vec![early.id, late.id]);
    assert_eq!(ids(store.list(&tree.org, t0, 10, 0).await.unwrap()), vec![org_row.id], "a team invite is not in the org list");
    assert_eq!(ids(store.list(&tree.team, t0, 1, 1).await.unwrap()), vec![late.id], "limit and offset page the list");
}

/// The list pages by `(created_at, id)`. A user with the same email changes nothing about a row.
#[tokio::test]
async fn list_pages_in_created_order() {
    let Some((_node, db, store, tree)) = setup().await else { return };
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
    let emails = |found: &[Invitation]| found.iter().map(|i| i.email.as_str().to_string()).collect::<Vec<_>>();
    let all = store.list(&tree.org, Utc::now(), 10, 0).await.unwrap();
    assert_eq!(emails(&all), ["anna@x.io", "bob@x.io"]);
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
    let listed: Vec<Uuid> = store.list(&tree.org, now, 10, 0).await.unwrap().into_iter().map(|i| i.id).collect();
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
async fn delete_dead_in_deletes_only_an_expired_row_of_this_node() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let live = invitation("a@x.io", &tree.org, "org_member", now);
    let expired = invitation("a@x.io", &tree.team, "team_member", now - TimeDelta::days(20));
    // A row of version 0.7.0 that failed at a login, and has not expired, is not dead.
    let failed = invitation("a@x.io", &tree.project, "project_member", now);
    put(&db, &store, &[live.clone(), expired.clone(), failed.clone()]).await;
    set_failure(&db, failed.id, "email_not_verified").await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    for node in [&tree.org, &tree.team, &tree.project] {
        store.delete_dead_in(&*tx, "a@x.io", node, now).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert!(store.find(live.id).await.unwrap().is_some(), "a live row stays");
    assert!(store.find(expired.id).await.unwrap().is_none());
    assert!(store.find(failed.id).await.unwrap().is_some(), "an unexpired row stays, whatever its old failure key");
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
async fn list_breaks_a_created_at_tie_by_id() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let mut rows: Vec<Invitation> = ["a", "b", "c"].iter().map(|n| invitation(&format!("{n}@x.io"), &tree.org, "org_member", now)).collect();
    // The same `created_at`, inserted in descending id order.
    rows.sort_by_key(|r| std::cmp::Reverse(r.id));
    put(&db, &store, &rows).await;
    rows.sort_by_key(|r| r.id);
    let got: Vec<Uuid> = store.list(&tree.org, now, 10, 0).await.unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(got, rows.iter().map(|r| r.id).collect::<Vec<_>>());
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

/// Two `CreateInvitation` calls for one email and node at once: the unique index gives one
/// invite. The loser gets `invitation-already-exists`, never a backend error.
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
        assert_eq!(count(&db).await, round + 1, "round {round}");
    }
}

fn link(byte: u8, at: DateTime<Utc>) -> InvitationLink {
    InvitationLink {
        hash: LinkHash::new(vec![byte; 32]),
        // PostgreSQL stores microseconds, so a whole-link comparison needs the same precision.
        created_at: at.trunc_subsecs(6),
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
    Migrator::down(&db, Some(support::steps_down_to("m0022_invitation"))).await.expect("m0023 down");
    assert!(!scalar_bool(&db, has_cols).await);
    assert!(scalar_bool(&db, "SELECT to_regclass('uq_invitation_link_hash') IS NULL AS v").await);
    Migrator::up(&db, None).await.expect("m0023 up again");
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
    assert!(store.set_link_in(&*tx, row.id, &link(1, now), row.expires_at, &inviter()).await.unwrap());
    tx.commit().await.unwrap();
    let found = store.find_by_link_hash(&link(1, now).hash).await.unwrap().expect("the first hash finds the row");
    assert_eq!(found.id, row.id);
    assert_eq!(found.link, Some(link(1, now)));
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.set_link_in(&*tx, row.id, &link(2, now), row.expires_at, &inviter()).await.unwrap());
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
    assert!(!store.set_link_in(&*tx, Uuid::from_u128(42), &link(1, Utc::now()), Utc::now(), &inviter()).await.unwrap());
}

#[tokio::test]
async fn set_link_in_moves_expires_at_and_clears_the_old_failure_key() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let row = invitation("a@x.io", &tree.org, "org_member", now);
    put(&db, &store, std::slice::from_ref(&row)).await;
    set_failure(&db, row.id, "internal").await;
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    let later = now + TimeDelta::days(30);
    assert!(store.set_link_in(&*tx, row.id, &link(3, now), later, &inviter()).await.unwrap());
    tx.commit().await.unwrap();
    let got = store.find(row.id).await.unwrap().unwrap();
    assert_eq!(text(&db, "SELECT failure AS v FROM invitation").await, None);
    assert_eq!(got.expires_at.timestamp_micros(), later.timestamp_micros());
    assert_eq!(got.link.map(|l| l.hash), Some(link(3, now).hash));
}

#[tokio::test]
async fn set_link_in_changes_the_stored_inviter() {
    let Some((_node, db, store, tree)) = setup().await else { return };
    let now = Utc::now();
    let row = invitation("a@x.io", &tree.org, "org_member", now);
    put(&db, &store, std::slice::from_ref(&row)).await;
    let renewer = PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(78)).unwrap());
    assert_ne!(renewer.canonical(), row.invited_by.canonical());
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(store.set_link_in(&*tx, row.id, &link(4, now), row.expires_at, &renewer).await.unwrap());
    tx.commit().await.unwrap();
    let got = store.find(row.id).await.unwrap().unwrap();
    assert_eq!(got.invited_by.canonical(), renewer.canonical());
    assert_eq!(text(&db, "SELECT invited_by AS v FROM invitation").await, Some(renewer.canonical()));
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

/// SMA-974: a first login applies no invite. The inviter holds every right to give the role, so
/// the first login of version 0.7.0 would have applied the invite. The person signs in with a
/// verified email that has an open invite. The login creates the user. It writes no membership and
/// no grant, and the invite stays pending with the same link.
#[tokio::test]
async fn an_open_invite_does_nothing_at_the_first_login() {
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::authenticate_token::Provisioning;
    use paigasus_iam::application::pagination::Page;
    use paigasus_iam_core::InvitationState;

    // No `setup()`: `AppState::new` seeds the starter roles itself.
    let Some((_node, db)) = support::start_migrated_postgres().await else { return };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.expect("AppState::new");
    let admin_token = idp.bearer("invite-admin", Some("invite-admin@example.com"), "paigasus", 3600);
    let admin = Prn::parse(&support::provision_platform_admin(&state, &admin_token).await).unwrap();
    let org = support::seed_org_ref(&db).await;
    let store = PgInvitationStore::new(db.clone());
    let now = Utc::now();
    let mut row = invitation("first@example.com", &org, "org_member", now);
    row.invited_by = PrincipalId::from_prn(admin.clone());
    row.link = Some(link(7, now));
    put(&db, &store, std::slice::from_ref(&row)).await;

    let token = idp.bearer_with("first@example.com", Some("first@example.com"), "paigasus", 3600, serde_json::json!({"email_verified": true}));
    let person = state.authn.resolve(&token, Provisioning::Enabled).await.expect("the first login succeeds");

    let id = person.principal_id.uuid();
    for table in ["membership", "role_grant"] {
        let n = db
            .query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT count(*) AS n FROM {table} WHERE principal_id = '{id}'")))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        assert_eq!(n, 0, "the first login wrote a row in {table}");
    }
    let after = store.find(row.id).await.unwrap().expect("the invite stays");
    assert_eq!(after.link, row.link, "the link is unchanged");
    // At list level the invite is pending: the login did not fail it, and a user with the email
    // does not change its state.
    let listed = state.invitations.list(&admin, &org.canonical(), Page::new(None, None).unwrap()).await.unwrap();
    let listed = listed.iter().find(|i| i.id == row.id).expect("the list holds the invite");
    assert_eq!(listed.state(Utc::now()), InvitationState::Pending);
}

/// The preview and the accept of an invite link against real Postgres (SMA-974). Each test drives
/// the real `AppState`: `state.invitations` makes the invite, and `state.authn.resolve(token,
/// Provisioning::Enabled)` is the login of the person, as in the middleware. The real Cedar
/// authorizer decides on the inviter.
mod accept {
    use super::*;
    use paigasus_iam::adapters::http::AppState;
    use paigasus_iam::application::authenticate_token::Provisioning;
    use paigasus_iam::application::error::TenancyError;
    use paigasus_iam_core::{AccessRequest, Action, AuthnPrincipal, Authorizer, Effect, RequestContext};
    use serde_json::json;
    use support::MockIdp;

    /// The rounds of a race test. Each round forces the overlap, so a few rounds are enough.
    const ROUNDS: u32 = 5;

    struct Harness {
        _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
        db: DatabaseConnection,
        state: AppState,
        idp: MockIdp,
        admin: Prn,
        tree: Tree,
    }

    /// A fresh database with a platform admin, one organization, one team and one project.
    async fn harness() -> Option<Harness> {
        let (node, db) = support::start_migrated_postgres().await?;
        let idp = support::start_mock_idp().await;
        let state = AppState::new(db.clone(), &support::test_config(&idp)).await.expect("AppState::new");
        let admin = support::provision_platform_admin(&state, &idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600)).await;
        let tree = seed_tree(&db).await;
        Some(Harness {
            _node: node,
            db,
            state,
            idp,
            admin: Prn::parse(&admin).unwrap(),
            tree,
        })
    }

    async fn n(db: &DatabaseConnection, from: &str) -> i64 {
        let row = db.query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT count(*) AS n FROM {from}"))).await;
        row.unwrap().unwrap().try_get::<i64>("", "n").unwrap()
    }

    /// A third transaction that holds the row lock of one invite. The racers of a test start while it
    /// holds the lock. Every racer then waits for the lock, so the overlap is certain and not left to
    /// the scheduler (SMA-974 sweep). The holder only reads and locks, so a rollback leaves the row unchanged.
    struct RowHolder {
        tx: sea_orm::DatabaseTransaction,
        pid: i32,
    }

    impl RowHolder {
        async fn release(self) {
            self.tx.rollback().await.expect("release the row lock");
        }
    }

    /// Waits until every racer waits on `holder` inside the statement that the test protects. Panics
    /// with the reason when a racer ends early or does not block, so no verdict reads from a race that
    /// did not happen. `expected` lists `(statement pattern, number of racers)`.
    async fn expect_overlap(h: &Harness, holder: &RowHolder, expected: &[(&str, i64)], racer_finished: impl Fn() -> bool) {
        if let Err(reason) = support::race::wait_until_all_blocked_by(&h.db, holder.pid, expected, racer_finished, support::race::RACER_BLOCK_BUDGET).await {
            panic!("{reason}");
        }
    }

    /// The statement of `PgInvitationStore::lock_in`.
    const LOCK_IN: &str = "select%for update of i";

    impl Harness {
        /// A token of `email`. `verified` is the claim `email_verified`, or absent. The subject is the email.
        fn token(&self, email: &str, verified: Option<bool>) -> String {
            match verified {
                Some(v) => self.idp.bearer_with(email, Some(email), "paigasus", 3600, json!({"email_verified": v})),
                None => self.idp.bearer(email, Some(email), "paigasus", 3600),
            }
        }

        async fn login(&self, email: &str) -> AuthnPrincipal {
            self.login_with(email, Some(true)).await
        }

        async fn login_with(&self, email: &str, verified: Option<bool>) -> AuthnPrincipal {
            self.state.authn.resolve(&self.token(email, verified), Provisioning::Enabled).await.expect("login")
        }

        /// An invite made by the platform admin. Returns the id and the token text.
        async fn invite(&self, node: &TenancyNodeRef, email: &str, role_key: &str) -> (Uuid, String) {
            self.invite_by(&self.admin, node, email, role_key).await
        }

        async fn invite_by(&self, inviter: &Prn, node: &TenancyNodeRef, email: &str, role_key: &str) -> (Uuid, String) {
            let issued = self.state.invitations.create(inviter, &node.canonical(), email, role_key).await.expect("create an invite");
            (issued.invitation.id, issued.token.as_str().to_string())
        }

        /// A person with a role at one node, as an inviter. Returns the PRN.
        async fn inviter_with(&self, email: &str, node: &TenancyNodeRef, role_key: &str) -> Prn {
            let person = self.login(email).await;
            support::seed_org_role(&self.state, &person.principal_id.canonical(), &node.canonical(), role_key).await;
            person.principal_id.prn().clone()
        }

        async fn grants(&self, person: &AuthnPrincipal) -> Vec<(String, String)> {
            let grants = self.state.role_grant_store.list_by_principal(&person.principal_id).await.unwrap();
            let mut pairs: Vec<_> = grants.into_iter().map(|g| (g.role_key, g.scope.canonical_prn())).collect();
            pairs.sort();
            pairs
        }

        async fn membership_nodes(&self, person: &AuthnPrincipal) -> i64 {
            n(&self.db, &format!("membership WHERE principal_id = '{}'", person.principal_id.uuid())).await
        }

        /// Holds the row lock of the invite `id` in a third transaction.
        async fn hold_invite(&self, id: Uuid) -> RowHolder {
            let tx = self.db.begin().await.expect("begin the holder");
            tx.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, "SELECT 1 FROM invitation WHERE id = $1 FOR UPDATE", [id.into()]))
                .await
                .expect("lock the invite row");
            let pid = support::race::backend_pid(&tx).await;
            RowHolder { tx, pid }
        }

        async fn row(&self, id: Uuid) -> Option<Invitation> {
            PgInvitationStore::new(self.db.clone()).find(id).await.unwrap()
        }

        async fn may_read(&self, person: &AuthnPrincipal, node: &TenancyNodeRef) -> bool {
            let TenancyNodeRef::Organization(org) = node else { unreachable!() };
            let request = AccessRequest {
                principal: person.principal_id.prn().clone(),
                action: Action::GetOrganization,
                resource: org.prn().clone(),
                context: RequestContext::empty(),
            };
            self.state.authz.is_authorized(&request).await.unwrap().effect == Effect::Allow
        }

        fn org_uuid(&self) -> Uuid {
            self.tree.org.resource_uuid()
        }
    }

    #[tokio::test]
    async fn accept_an_org_a_team_and_a_project_invite() {
        let Some(h) = harness().await else { return };
        let person = h.login("anna@example.com").await;
        assert!(!h.may_read(&person, &h.tree.org).await);
        let (_, project) = h.invite(&h.tree.project, "anna@example.com", "project_member").await;
        let (_, team) = h.invite(&h.tree.team, "anna@example.com", "team_admin").await;
        let (_, org) = h.invite(&h.tree.org, "anna@example.com", "org_member").await;
        for (token, node) in [(&org, &h.tree.org), (&team, &h.tree.team), (&project, &h.tree.project)] {
            assert_eq!(&h.state.invitation_accept.accept(&person, token).await.unwrap(), node);
        }
        assert_eq!(h.membership_nodes(&person).await, 3);
        let mut expected = vec![
            ("org_member".to_string(), h.tree.org.canonical()),
            ("project_member".to_string(), h.tree.project.canonical()),
            ("team_admin".to_string(), h.tree.team.canonical()),
        ];
        expected.sort();
        assert_eq!(h.grants(&person).await, expected);
        assert_eq!(count(&h.db).await, 0);
        assert!(h.may_read(&person, &h.tree.org).await, "the next request sees the role");

        let who = person.principal_id.canonical();
        let own = format!("actor_prn = '{who}' AND detail::jsonb->>'source' = 'invitation'");
        assert_eq!(n(&h.db, &format!("audit_log WHERE action = 'AttachMembership' AND {own}")).await, 3);
        assert_eq!(n(&h.db, &format!("audit_log WHERE action = 'GrantRole' AND {own}")).await, 3);
        assert_eq!(
            n(&h.db, &format!("audit_log WHERE action = 'AcceptInvitation' AND outcome = 'allowed' AND actor_prn = '{who}'")).await,
            3
        );
        assert_eq!(n(&h.db, &format!("membership WHERE principal_id = '{}' AND created_by = '{who}'", person.principal_id.uuid())).await, 3);
        assert_eq!(n(&h.db, "event_outbox WHERE event_type = 'iam.membership.attached'").await, 3);
        assert_eq!(n(&h.db, "event_outbox WHERE event_type = 'iam.role.granted'").await, 3);
    }

    #[tokio::test]
    async fn an_org_admins_team_invite_attaches_the_org_membership() {
        let Some(h) = harness().await else { return };
        let boss = h.inviter_with("boss@example.com", &h.tree.org, "org_admin").await;
        let (_, token) = h.invite_by(&boss, &h.tree.team, "anna@example.com", "team_member").await;
        let person = h.login("anna@example.com").await;
        h.state.invitation_accept.accept(&person, &token).await.unwrap();
        assert_eq!(h.membership_nodes(&person).await, 2, "the org and the team");
        assert_eq!(
            n(
                &h.db,
                &format!("membership WHERE principal_id = '{}' AND org_id = '{}' AND team_id IS NULL", person.principal_id.uuid(), h.org_uuid())
            )
            .await,
            1
        );
        assert_eq!(h.grants(&person).await, vec![("team_member".to_string(), h.tree.team.canonical())], "no org role");
    }

    #[tokio::test]
    async fn a_team_admins_invite_for_a_non_member_is_refused_and_kept() {
        let Some(h) = harness().await else { return };
        let lead = h.inviter_with("lead@example.com", &h.tree.team, "team_admin").await;
        let (id, token) = h.invite_by(&lead, &h.tree.team, "anna@example.com", "team_member").await;
        let person = h.login("anna@example.com").await;
        let before = h.row(id).await;
        assert_eq!(h.state.invitation_accept.accept(&person, &token).await.unwrap_err(), TenancyError::InvitationOrgMembershipRequired);
        assert_eq!(h.row(id).await, before, "the invite stays");
        assert_eq!(h.membership_nodes(&person).await, 0);
        assert!(h.grants(&person).await.is_empty());
        assert_eq!(
            n(
                &h.db,
                "audit_log WHERE action = 'AcceptInvitation' AND outcome = 'denied' AND detail::jsonb->>'reason' = 'invitation-org-membership-required'"
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn a_team_admins_invite_for_an_org_member_works() {
        let Some(h) = harness().await else { return };
        let lead = h.inviter_with("lead@example.com", &h.tree.team, "team_admin").await;
        let (_, token) = h.invite_by(&lead, &h.tree.team, "anna@example.com", "team_member").await;
        let person = h.login("anna@example.com").await;
        support::seed_member(&h.db, &person.principal_id.canonical(), &h.tree.org).await;
        h.state.invitation_accept.accept(&person, &token).await.unwrap();
        assert_eq!(h.membership_nodes(&person).await, 2, "the old org membership and the new team membership");
        assert_eq!(h.grants(&person).await, vec![("team_member".to_string(), h.tree.team.canonical())]);
        assert_eq!(count(&h.db).await, 0);
    }

    #[tokio::test]
    async fn accept_by_a_member_who_has_the_role_is_a_no_op_that_deletes_the_row() {
        let Some(h) = harness().await else { return };
        let person = h.login("anna@example.com").await;
        let (_, first) = h.invite(&h.tree.org, "anna@example.com", "org_member").await;
        h.state.invitation_accept.accept(&person, &first).await.unwrap();
        let (id, second) = h.invite(&h.tree.org, "anna@example.com", "org_member").await;
        h.state.invitation_accept.accept(&person, &second).await.expect("an existing membership and role are no error");
        assert!(h.row(id).await.is_none());
        assert_eq!(h.membership_nodes(&person).await, 1);
        assert_eq!(h.grants(&person).await.len(), 1);
        let who = person.principal_id.canonical();
        assert_eq!(
            n(&h.db, &format!("audit_log WHERE action = 'AcceptInvitation' AND outcome = 'allowed' AND actor_prn = '{who}'")).await,
            2
        );
        assert_eq!(n(&h.db, &format!("audit_log WHERE action = 'AttachMembership' AND actor_prn = '{who}'")).await, 1);
    }

    #[tokio::test]
    async fn each_refusal_leaves_the_row_unchanged() {
        let Some(h) = harness().await else { return };
        let boss = h.inviter_with("boss@example.com", &h.tree.org, "org_admin").await;
        let (id, token) = h.invite_by(&boss, &h.tree.org, "anna@example.com", "org_member").await;
        let anna = h.login("anna@example.com").await;
        let before = h.row(id).await.expect("the row");

        let refusals = async |who: &AuthnPrincipal, reason: &str| {
            let err = h.state.invitation_accept.accept(who, &token).await.unwrap_err();
            assert_eq!(err.code(), reason);
            assert_eq!(h.row(id).await.as_ref(), Some(&before), "{reason}: the row changed");
            assert_eq!(h.membership_nodes(who).await, 0, "{reason}");
            assert!(h.grants(who).await.is_empty(), "{reason}");
            let audited = format!("audit_log WHERE action = 'AcceptInvitation' AND outcome = 'denied' AND detail::jsonb->>'reason' = '{reason}'");
            assert_eq!(n(&h.db, &audited).await, 1, "{reason}");
        };

        // Another person, with a verified email.
        let bob = h.login("bob@example.com").await;
        refusals(&bob, "invitation-email-mismatch").await;
        // The right person, with a token that the IdP does not vouch for.
        let unverified = h.login_with("anna@example.com", Some(false)).await;
        refusals(&unverified, "invitation-email-not-verified").await;
        // The inviter loses the admin role.
        for grant in h.state.role_grant_store.list_by_principal(&PrincipalId::from_prn(boss.clone())).await.unwrap() {
            h.state.role_grant_store.revoke(grant.id).await.unwrap();
        }
        refusals(&anna, "invitation-inviter-not-permitted").await;
        // The org is archived.
        h.state.orgs.archive(h.org_uuid(), &PrincipalId::from_prn(h.admin.clone())).await.expect("archive the org");
        refusals(&anna, "invitation-node-archived").await;
    }

    #[tokio::test]
    async fn renew_then_the_old_token_is_invalid() {
        let Some(h) = harness().await else { return };
        let (id, old) = h.invite(&h.tree.org, "anna@example.com", "org_member").await;
        let renewed = h.state.invitations.renew(&h.admin, id).await.unwrap();
        let person = h.login("anna@example.com").await;
        assert_eq!(h.state.invitation_accept.accept(&person, &old).await.unwrap_err(), TenancyError::InvitationInvalid);
        assert_eq!(h.state.invitation_accept.preview(&person, &old).await.unwrap_err(), TenancyError::InvitationInvalid);
        assert!(h.row(id).await.is_some());
        h.state.invitation_accept.accept(&person, renewed.token.as_str()).await.unwrap();
    }

    /// The renew of an invite whose node is archived is refused, as the create is. Nothing changes.
    #[tokio::test]
    async fn renew_on_an_archived_node_is_forbidden() {
        let Some(h) = harness().await else { return };
        let (id, token) = h.invite(&h.tree.org, "anna@example.com", "org_member").await;
        let before = h.row(id).await.expect("the row");
        h.state.orgs.archive(h.org_uuid(), &PrincipalId::from_prn(h.admin.clone())).await.expect("archive the org");
        assert_eq!(h.state.invitations.renew(&h.admin, id).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.row(id).await, Some(before), "the link and the expiry are unchanged");
        assert_eq!(n(&h.db, "audit_log WHERE action = 'RenewInvitationLink' AND outcome = 'committed'").await, 0);
        let person = h.login("anna@example.com").await;
        assert_eq!(h.state.invitation_accept.accept(&person, &token).await.unwrap_err(), TenancyError::InvitationNodeArchived);
    }

    /// Every round holds the row lock of the invite while both sides start, and releases it only when
    /// the accept waits in `lock_in` and the cancel waits in its `DELETE`. So the two overlap in every
    /// round. Exactly one of the two wins. The accept wins with the whole access, or the cancel wins
    /// and the person has nothing.
    #[tokio::test]
    async fn accept_and_cancel_at_once_agree() {
        let Some(h) = harness().await else { return };
        for round in 0..ROUNDS {
            let email = format!("cancel{round}@example.com");
            let person = h.login(&email).await;
            let (id, token) = h.invite(&h.tree.org, &email, "org_member").await;
            let holder = h.hold_invite(id).await;
            // The side that waits first gets the row first: Postgres queues the waiters of one row in order.
            // So the two orders alternate, and each round proves one branch, never both by chance.
            let accept_first = round % 2 == 0;
            let start_accept = || {
                tokio::spawn({
                    let (state, person, token) = (h.state.clone(), person.clone(), token.clone());
                    async move { state.invitation_accept.accept(&person, &token).await }
                })
            };
            let start_cancel = || {
                tokio::spawn({
                    let (state, admin) = (h.state.clone(), h.admin.clone());
                    async move { state.invitations.cancel(&admin, id).await }
                })
            };
            let (accept, cancel);
            if accept_first {
                accept = start_accept();
                expect_overlap(&h, &holder, &[(LOCK_IN, 1)], || accept.is_finished()).await;
                cancel = start_cancel();
            } else {
                cancel = start_cancel();
                expect_overlap(&h, &holder, &[("delete%", 1)], || cancel.is_finished()).await;
                accept = start_accept();
            }
            expect_overlap(&h, &holder, &[(LOCK_IN, 1), ("delete%", 1)], || accept.is_finished() || cancel.is_finished()).await;
            holder.release().await;
            let (accepted, cancelled) = (accept.await.expect("the accept task"), cancel.await.expect("the cancel task"));
            assert!(h.row(id).await.is_none(), "round {round}: the row is gone");
            match (&accepted, &cancelled) {
                (Ok(_), Err(TenancyError::NotFound)) => {
                    assert!(accept_first, "round {round}: the cancel waited first, so it must win");
                    assert_eq!(h.membership_nodes(&person).await, 1, "round {round}");
                    assert_eq!(h.grants(&person).await.len(), 1, "round {round}");
                }
                (Err(TenancyError::InvitationInvalid), Ok(())) => {
                    assert!(!accept_first, "round {round}: the accept waited first, so it must win");
                    assert_eq!(h.membership_nodes(&person).await, 0, "round {round}");
                    assert!(h.grants(&person).await.is_empty(), "round {round}");
                }
                other => panic!("round {round}: the two sides disagree: {other:?}"),
            }
        }
    }

    /// The accept waits in `lock_in` and the renew waits in its `UPDATE`, in every round. The accept wins
    /// and the renew finds no row, or the renew wins and the old token is invalid.
    #[tokio::test]
    async fn accept_and_renew_at_once_agree() {
        let Some(h) = harness().await else { return };
        for round in 0..ROUNDS {
            let email = format!("renew{round}@example.com");
            let person = h.login(&email).await;
            let (id, token) = h.invite(&h.tree.org, &email, "org_member").await;
            let holder = h.hold_invite(id).await;
            // The side that waits first gets the row first: Postgres queues the waiters of one row in order.
            // So the two orders alternate, and each round proves one branch, never both by chance.
            let accept_first = round % 2 == 0;
            let start_accept = || {
                tokio::spawn({
                    let (state, person, token) = (h.state.clone(), person.clone(), token.clone());
                    async move { state.invitation_accept.accept(&person, &token).await }
                })
            };
            let start_renew = || {
                tokio::spawn({
                    let (state, admin) = (h.state.clone(), h.admin.clone());
                    async move { state.invitations.renew(&admin, id).await }
                })
            };
            let (accept, renew);
            if accept_first {
                accept = start_accept();
                expect_overlap(&h, &holder, &[(LOCK_IN, 1)], || accept.is_finished()).await;
                renew = start_renew();
            } else {
                renew = start_renew();
                expect_overlap(&h, &holder, &[("update%", 1)], || renew.is_finished()).await;
                accept = start_accept();
            }
            expect_overlap(&h, &holder, &[(LOCK_IN, 1), ("update%", 1)], || accept.is_finished() || renew.is_finished()).await;
            holder.release().await;
            let (accepted, renewed) = (accept.await.expect("the accept task"), renew.await.expect("the renew task"));
            match (&accepted, &renewed) {
                (Ok(_), Err(TenancyError::NotFound)) => {
                    assert!(accept_first, "round {round}: the renew waited first, so it must win");
                    assert_eq!(h.membership_nodes(&person).await, 1, "round {round}");
                    assert!(h.row(id).await.is_none(), "round {round}");
                }
                (Err(TenancyError::InvitationInvalid), Ok(issued)) => {
                    assert!(!accept_first, "round {round}: the accept waited first, so it must win");
                    assert_eq!(h.membership_nodes(&person).await, 0, "round {round}");
                    assert!(h.grants(&person).await.is_empty(), "round {round}");
                    h.state.invitation_accept.accept(&person, issued.token.as_str()).await.expect("the new token works");
                }
                other => panic!("round {round}: the two sides disagree: {other:?}"),
            }
        }
    }

    /// Two accepts of one token, both waiting in `lock_in` at once in every round: one wins with one
    /// set of rows, and the other is invalid.
    #[tokio::test]
    async fn two_accepts_at_once_give_one_winner() {
        let Some(h) = harness().await else { return };
        for round in 0..ROUNDS {
            let email = format!("twice{round}@example.com");
            let person = h.login(&email).await;
            let (id, token) = h.invite(&h.tree.team, &email, "team_member").await;
            let holder = h.hold_invite(id).await;
            let start = || {
                tokio::spawn({
                    let (state, person, token) = (h.state.clone(), person.clone(), token.clone());
                    async move { state.invitation_accept.accept(&person, &token).await }
                })
            };
            let (first, second) = (start(), start());
            expect_overlap(&h, &holder, &[(LOCK_IN, 2)], || first.is_finished() || second.is_finished()).await;
            holder.release().await;
            let results = [first.await.expect("the first accept"), second.await.expect("the second accept")];
            assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "round {round}: {results:?}");
            let loser = results.iter().find_map(|r| r.as_ref().err()).unwrap();
            assert_eq!(*loser, TenancyError::InvitationInvalid, "round {round}");
            assert_eq!(h.membership_nodes(&person).await, 2, "round {round}: the org and the team, once");
            assert_eq!(h.grants(&person).await.len(), 1, "round {round}");
            let who = person.principal_id.canonical();
            assert_eq!(
                n(&h.db, &format!("audit_log WHERE action = 'AcceptInvitation' AND outcome = 'allowed' AND actor_prn = '{who}'")).await,
                1,
                "round {round}"
            );
        }
    }

    /// An admin detaches the person from the org while the person accepts a team invite. The detach
    /// holds the org membership row, uncommitted. The accept passes every check that reads the old
    /// state, then waits for that row inside the attach of the team (`FOR SHARE`). The detach commits.
    /// The accept must refuse and write one `Denied` record. It must not attach the org again, and it
    /// keeps the invite.
    #[tokio::test]
    async fn an_org_detach_during_a_team_accept_is_refused_and_keeps_the_invite() {
        use paigasus_iam::adapters::persistence::PgMembershipRepository;
        use paigasus_iam::adapters::persistence::uow::recover_txn;
        use paigasus_iam_core::MembershipRepository;

        let Some(h) = harness().await else { return };
        let lead = h.inviter_with("lead@example.com", &h.tree.team, "team_admin").await;
        let (id, token) = h.invite_by(&lead, &h.tree.team, "anna@example.com", "team_member").await;
        let person = h.login("anna@example.com").await;
        support::seed_member(&h.db, &person.principal_id.canonical(), &h.tree.org).await;
        let who = person.principal_id.uuid();
        let org_membership =
            h.db.query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                format!("SELECT id FROM membership WHERE principal_id = '{who}' AND org_id = '{}'", h.org_uuid()),
            ))
            .await
            .unwrap()
            .expect("the org membership")
            .try_get::<Uuid>("", "id")
            .unwrap();

        // The peer detaches the org membership and does not commit.
        let peer = SeaOrmUnitOfWork::new(h.db.clone()).begin().await.unwrap();
        PgMembershipRepository::new(h.db.clone()).detach_in(&*peer, org_membership).await.unwrap();
        let peer_pid = support::race::backend_pid(recover_txn(&*peer).unwrap()).await;

        let accept = tokio::spawn({
            let (state, person, token) = (h.state.clone(), person.clone(), token.clone());
            async move { state.invitation_accept.accept(&person, &token).await }
        });
        if let Err(reason) = support::race::wait_until_all_blocked_by(&h.db, peer_pid, &[("select%for share%", 1)], || accept.is_finished(), support::race::RACER_BLOCK_BUDGET).await {
            panic!("{reason}");
        }
        peer.commit().await.expect("the detach commits");

        assert_eq!(accept.await.expect("the accept task").unwrap_err(), TenancyError::InvitationOrgMembershipRequired);
        assert!(h.row(id).await.is_some(), "the invite stays");
        assert_eq!(h.membership_nodes(&person).await, 0, "the org stays detached, and the team is not attached");
        assert!(h.grants(&person).await.is_empty());
        assert_eq!(
            n(
                &h.db,
                "audit_log WHERE action = 'AcceptInvitation' AND outcome = 'denied' AND detail::jsonb->>'reason' = 'invitation-org-membership-required'"
            )
            .await,
            1
        );
        assert_eq!(
            n(&h.db, &format!("audit_log WHERE action = 'AttachMembership' AND actor_prn = '{}'", person.principal_id.canonical())).await,
            0
        );
    }

    /// A row of version 0.7.0 has no link and may hold a `failure` key. A renew gives it a link, and the person can accept it.
    #[tokio::test]
    async fn a_0_7_0_row_gets_a_link_and_can_be_accepted() {
        let Some(h) = harness().await else { return };
        let store = PgInvitationStore::new(h.db.clone());
        let mut row = invitation("anna@example.com", &h.tree.org, "org_member", Utc::now());
        row.invited_by = PrincipalId::from_prn(h.admin.clone());
        put(&h.db, &store, std::slice::from_ref(&row)).await;
        set_failure(&h.db, row.id, "node_archived").await;
        let renewed = h.state.invitations.renew(&h.admin, row.id).await.unwrap();
        let person = h.login("anna@example.com").await;
        h.state.invitation_accept.accept(&person, renewed.token.as_str()).await.unwrap();
        assert_eq!(h.membership_nodes(&person).await, 1);
        assert_eq!(h.grants(&person).await, vec![("org_member".to_string(), h.tree.org.canonical())]);
        assert_eq!(count(&h.db).await, 0);
    }
}
