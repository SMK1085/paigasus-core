// SPDX-License-Identifier: Apache-2.0

//! Migration m0021 (the tool grant tables) against real Postgres (SMA-917). Each test starts its
//! own container and seeds one organization.
//!
//! Runs against an ephemeral Postgres in Docker. In CI (`CI` env set) a missing Docker daemon is
//! a HARD FAILURE; on a Docker-less laptop the test skips (returns) with a note.

mod support;

use std::collections::BTreeSet;

use chrono::Utc;
use paigasus_iam::adapters::id::KernelIdGenerator;
use paigasus_iam::adapters::persistence::uow::recover_txn;
use paigasus_iam::adapters::persistence::{Migrator, PgServiceAccountRepository, PgToolGrants, PgToolPolicies, SeaOrmUnitOfWork};
use paigasus_iam_core::tool_grant::{GrantKey, GrantLevel, GrantOrigin, StoredGrant, SubjectKind, SubjectRef, ToolGrantRepository, ToolGrantSetVersion, ToolGrantState};
use paigasus_iam_core::tool_policy::{HeldStatus, HeldVersion, ToolPolicyRepository, ToolPolicySetKey, ToolPolicyVersion, VersionOrigin, VersionStatus, failed_report};
use paigasus_iam_core::{ApiKeyId, ConflictKind, IdGenerator, ProjectId, RepositoryError, ServiceAccountRepository, TeamId, TenancyNodeRef, UnitOfWork};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

const TABLES: [&str; 5] = ["tool_grant_state", "tool_grant", "tool_grant_entry", "tool_grant_set_version", "tool_catalog_first_seen"];

async fn raw(db: &DatabaseConnection, sql: String) -> Result<(), sea_orm::DbErr> {
    db.execute_raw(Statement::from_string(DbBackend::Postgres, sql)).await.map(|_| ())
}

async fn table_exists(db: &DatabaseConnection, table: &str) -> bool {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT to_regclass('{table}') IS NOT NULL AS present")))
        .await
        .unwrap()
        .unwrap()
        .try_get::<bool>("", "present")
        .unwrap()
}

async fn down_to_m0020(db: &DatabaseConnection) {
    Migrator::down(db, Some(support::steps_down_to("m0020_mcp_server"))).await.expect("down to m0020");
}

#[tokio::test]
async fn m0021_creates_the_grant_tables_and_backfills_first_seen() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    down_to_m0020(&db).await;
    for t in TABLES {
        assert!(!table_exists(&db, t).await, "{t} must not exist at m0020");
    }
    let org = support::seed_org_ref(&db).await.resource_uuid();
    raw(
        &db,
        format!(
            "INSERT INTO tool_catalog_entry (org_id, name_key, display_name, kind, input_schema, cedar_input_type, dropped_fields, source, created_at, updated_at) \
             VALUES ('{org}', 'web_search', 'web_search', 'custom', NULL, '{{}}'::jsonb, '[]'::jsonb, 'manual', now(), now())"
        ),
    )
    .await
    .unwrap();
    Migrator::up(&db, None).await.expect("m0021 up");
    for t in TABLES {
        assert!(table_exists(&db, t).await, "{t} must exist after m0021");
    }
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT name_key, catalog_revision FROM tool_catalog_first_seen WHERE org_id = '{org}'"),
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String>("", "name_key").unwrap(), "web_search");
    assert_eq!(rows[0].try_get::<i64>("", "catalog_revision").unwrap(), 0);
}

async fn store_live_set(db: &DatabaseConnection, org: Uuid, source: &str) {
    raw(
        db,
        format!(
            "INSERT INTO tool_policy_set_version (kind, org_id, version, source, compiled, compiler_generation, schema_revision, catalog_revision, status, origin, created_by, created_at) \
             VALUES ('tenant', '{org}', 1, $src${source}$src$, '\\x00', 1, 3, 0, 'live', 'save', 't', now())"
        ),
    )
    .await
    .unwrap();
}

/// Stores `source` as the live tenant set of a new org at m0020, then runs m0021.
async fn m0021_over_a_live_set(source: &str) -> Option<(Uuid, Result<(), sea_orm::DbErr>)> {
    let (_node, db) = support::start_migrated_postgres().await?;
    down_to_m0020(&db).await;
    let org = support::seed_org_ref(&db).await.resource_uuid();
    store_live_set(&db, org, source).await;
    let result = Migrator::up(&db, None).await;
    assert_eq!(table_exists(&db, "tool_grant").await, result.is_ok(), "the tables exist only after a successful step");
    Some((org, result))
}

#[tokio::test]
async fn m0021_refuses_a_live_tenant_set_with_a_grant_id() {
    let Some((org, result)) = m0021_over_a_live_set("@id(\"grant/x\") forbid(principal, action, resource);").await else {
        return;
    };
    let text = result.expect_err("m0021 must refuse the live set").to_string();
    assert!(text.contains("reserved @id prefix \"grant/\""), "unexpected error: {text}");
    assert!(text.contains(&org.to_string()), "the error must name the organization: {text}");
}

#[tokio::test]
async fn m0021_accepts_a_grant_id_that_is_only_in_a_comment() {
    let source = "// The old form was @id(\"grant/x\").\n@id(\"all\") permit(principal, action, resource);";
    let Some((_org, result)) = m0021_over_a_live_set(source).await else {
        return;
    };
    result.expect("a comment is not an id");
}

#[tokio::test]
async fn m0021_refuses_a_grant_id_text_in_a_set_that_does_not_parse() {
    let source = "// @id(\"grant/x\")\n@id(\"all\") permit(principal, action, resource";
    let Some((org, result)) = m0021_over_a_live_set(source).await else {
        return;
    };
    let text = result.expect_err("m0021 must refuse a set that it cannot read").to_string();
    assert!(text.contains("reserved @id prefix \"grant/\""), "unexpected error: {text}");
    assert!(text.contains("does not parse"), "the error must tell the cause: {text}");
    assert!(text.contains(&org.to_string()), "the error must name the organization: {text}");
}

/// A candidate that passes does not end the check: a later org with a real id still stops the step.
#[tokio::test]
async fn m0021_checks_every_candidate() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    down_to_m0020(&db).await;
    let mut orgs = [seed_org(&db).await, seed_org(&db).await];
    orgs.sort();
    let sources = [
        "// @id(\"grant/x\")\n@id(\"all\") permit(principal, action, resource);",
        "@id(\"grant/x\") forbid(principal, action, resource);",
    ];
    for (org, source) in orgs.iter().zip(sources) {
        store_live_set(&db, *org, source).await;
    }
    let text = Migrator::up(&db, None).await.expect_err("the second set has a reserved id").to_string();
    assert!(text.contains(&orgs[1].to_string()), "the error must name the second organization: {text}");
}

#[tokio::test]
async fn m0021_down_drops_the_tables() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    for t in TABLES {
        assert!(table_exists(&db, t).await, "{t} must exist at the tip");
    }
    down_to_m0020(&db).await;
    for t in TABLES {
        assert!(!table_exists(&db, t).await, "{t} must be gone after down");
    }
    Migrator::up(&db, None).await.expect("m0021 up again");
    assert!(table_exists(&db, "tool_grant_set_version").await);
}

#[tokio::test]
async fn a_grant_version_at_the_limit_is_refused_by_the_check() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org: Uuid = support::seed_org_ref(&db).await.resource_uuid();
    let insert = |version: i64| {
        format!(
            "INSERT INTO tool_grant_set_version (org_id, version, cedar, bytes, origin, created_at, created_by) \
             VALUES ('{org}', {version}, '', 0, 'grant_change', now(), 't')"
        )
    };
    raw(&db, insert(4_294_967_295)).await.expect("the largest legal version is accepted");
    let err = raw(&db, insert(4_294_967_296)).await.expect_err("2^32 must be refused");
    assert!(err.to_string().contains("violates check constraint"), "unexpected error: {err}");
}

// --- PgToolGrants (SMA-917 Task 11) -------------------------------------------------------------

async fn seed_org(db: &DatabaseConnection) -> Uuid {
    support::seed_org_ref(db).await.resource_uuid()
}

fn grant(org: Uuid, kind: SubjectKind, id: Uuid, names: &[&str], revision: u64) -> StoredGrant {
    StoredGrant {
        key: GrantKey { org, kind, id },
        names: names.iter().map(|n| (*n).to_owned()).collect::<BTreeSet<_>>(),
        revision,
        set_by: "prn:pgs:iam:::principal/x".to_owned(),
        set_at_level: GrantLevel::Team,
        catalog_revision: 4,
        updated_at: Utc::now(),
    }
}

async fn seed_project(db: &DatabaseConnection, org: Uuid, team: &TenancyNodeRef, status: &str) -> TenancyNodeRef {
    let id = KernelIdGenerator.new_project_id(org);
    let uuid = id.uuid();
    raw(
        db,
        format!(
            "INSERT INTO \"project\" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at) \
             VALUES ('{uuid}', '{team}', '{org}', '{prn}', 'p-{slug}', 'P', '{status}', now(), now())",
            team = team.resource_uuid(),
            prn = id.canonical(),
            slug = uuid.simple(),
        ),
    )
    .await
    .unwrap();
    TenancyNodeRef::Project(id)
}

async fn seed_key(db: &DatabaseConnection, org: &TenancyNodeRef, scope: &TenancyNodeRef, status: &str) -> ApiKeyId {
    let (p, sa) = support::sample_sa(&format!("grants-bot-{}", fresh().simple()), org.clone());
    PgServiceAccountRepository::new(db.clone()).create(&p, &sa).await.unwrap();
    let id = KernelIdGenerator.new_api_key_id();
    let (o, t, pr) = match scope {
        TenancyNodeRef::Organization(i) => (Some(i.uuid()), None, None),
        TenancyNodeRef::Team(i) => (None, Some(i.uuid()), None),
        TenancyNodeRef::Project(i) => (None, None, Some(i.uuid())),
    };
    let sql_uuid = |u: Option<Uuid>| u.map_or("NULL".to_owned(), |u| format!("'{u}'"));
    raw(
        db,
        format!(
            "INSERT INTO api_key (id, service_account_id, scope_org_id, scope_team_id, scope_project_id, prefix, key_hash, status, created_at) \
             VALUES ('{}', '{}', {}, {}, {}, 'pgs_{}', '{}', '{status}', now())",
            id.uuid(),
            p.id.uuid(),
            sql_uuid(o),
            sql_uuid(t),
            sql_uuid(pr),
            id,
            id,
        ),
    )
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn lock_state_blocks_a_second_locker_until_commit() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());

    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    tx.commit().await.unwrap();

    let first = uow.begin().await.unwrap();
    repo.lock_state_in(&*first, org).await.unwrap();
    let first_pid = support::race::backend_pid(recover_txn(&*first).unwrap()).await;

    let (db2, repo2) = (db.clone(), repo.clone());
    let mut second = tokio::spawn(async move {
        let tx = SeaOrmUnitOfWork::new(db2).begin().await.unwrap();
        let st = repo2.lock_state_in(&*tx, org).await.unwrap();
        tx.commit().await.unwrap();
        st.next_revision
    });
    support::race::expect_racer_blocked(&db, first_pid, &mut second, "select live_version, next_revision%", |r| format!("{r:?}")).await;

    assert_eq!(repo.take_revision_in(&*first, org).await.unwrap(), 1);
    first.commit().await.unwrap();
    assert_eq!(second.await.unwrap(), 1, "the second locker reads the committed state");
}

#[tokio::test]
async fn lock_state_makes_a_missing_row() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    assert_eq!(
        repo.state(org).await.unwrap(),
        ToolGrantState {
            live_version: 0,
            next_revision: 0,
            generator_revision: 0
        }
    );
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    let st = repo.lock_state_in(&*tx, org).await.unwrap();
    assert_eq!(
        st,
        ToolGrantState {
            live_version: 0,
            next_revision: 0,
            generator_revision: 0
        }
    );
    tx.commit().await.unwrap();
    let rows = db
        .query_all_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT 1 AS x FROM tool_grant_state WHERE org_id = '{org}'")))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    // A missing organization is not found, not a backend error.
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    assert!(matches!(repo.lock_state_in(&*tx, fresh()).await, Err(RepositoryError::NotFound)));
}

#[tokio::test]
async fn a_revision_is_never_reused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    let id = fresh();
    let r1 = repo.take_revision_in(&*tx, org).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Team, id, &["a"], r1)).await.unwrap();
    let r2 = repo.take_revision_in(&*tx, org).await.unwrap();
    assert_eq!((r1, r2), (1, 2));
    assert!(repo.delete_grant_in(&*tx, &GrantKey { org, kind: SubjectKind::Team, id }).await.unwrap());
    assert!(!repo.delete_grant_in(&*tx, &GrantKey { org, kind: SubjectKind::Team, id }).await.unwrap());
    assert_eq!(repo.take_revision_in(&*tx, org).await.unwrap(), 3);
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn put_and_read_a_grant_round_trips() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let id = fresh();
    let key = GrantKey { org, kind: SubjectKind::Team, id };
    assert_eq!(repo.grant(&key).await.unwrap(), None);

    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    let mut g = grant(org, SubjectKind::Team, id, &["web_search", "github.create_issue"], 1);
    repo.put_grant_in(&*tx, &g).await.unwrap();
    assert_eq!(repo.grant_in(&*tx, &key).await.unwrap().map(|s| s.names), Some(g.names.clone()), "visible inside the transaction");
    tx.commit().await.unwrap();
    let read = repo.grant(&key).await.unwrap().expect("stored");
    assert_eq!(
        (read.names.clone(), read.revision, read.set_by.clone(), read.set_at_level, read.catalog_revision),
        (g.names.clone(), 1, g.set_by.clone(), GrantLevel::Team, 4)
    );

    // A second put replaces the row and its entries.
    let tx = uow.begin().await.unwrap();
    g.names = ["only".to_owned()].into_iter().collect();
    g.revision = 2;
    g.set_at_level = GrantLevel::Org;
    repo.put_grant_in(&*tx, &g).await.unwrap();
    tx.commit().await.unwrap();
    let read = repo.grant(&key).await.unwrap().unwrap();
    assert_eq!((read.names, read.revision, read.set_at_level), (g.names.clone(), 2, GrantLevel::Org));

    // A version row: the origin text parses back.
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    let v = ToolGrantSetVersion {
        org,
        version: 1,
        cedar: "// grants".to_owned(),
        origin: GrantOrigin::TenancyChange,
        created_by: "t".to_owned(),
        created_at: Utc::now(),
    };
    repo.insert_live_version_in(&*tx, &v).await.unwrap();
    tx.commit().await.unwrap();
    let live = repo.live(org).await.unwrap().expect("live");
    assert_eq!((live.version, live.cedar.as_str(), live.origin), (1, "// grants", GrantOrigin::TenancyChange));
    assert_eq!(repo.version(org, 1).await.unwrap().unwrap().origin, GrantOrigin::TenancyChange);
    assert_eq!(repo.version(org, 2).await.unwrap(), None);
    let stored: String = db
        .query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT origin FROM tool_grant_set_version WHERE org_id = '{org}'")))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "origin")
        .unwrap();
    assert_eq!(GrantOrigin::parse(&stored), Some(GrantOrigin::TenancyChange));
}

/// The row and the names of a grant come from one statement. A lock on the entry table holds the
/// reader while the writer stores revision 2. A read in two statements would give revision 1 with
/// the names of revision 2.
#[tokio::test]
async fn a_grant_read_never_mixes_two_revisions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let first = grant(org, SubjectKind::Team, fresh(), &["alpha"], 1);
    let key = first.key;
    let tx = uow.begin().await.unwrap();
    repo.put_grant_in(&*tx, &first).await.unwrap();
    tx.commit().await.unwrap();

    let writer = uow.begin().await.unwrap();
    let txn = recover_txn(&*writer).unwrap();
    let writer_pid = support::race::backend_pid(txn).await;
    txn.execute_raw(Statement::from_string(DbBackend::Postgres, "LOCK TABLE tool_grant_entry IN ACCESS EXCLUSIVE MODE"))
        .await
        .unwrap();
    let reader = tokio::spawn({
        let repo = repo.clone();
        async move { repo.grant(&key).await }
    });
    // `support::race` looks for row locks only. This reader waits for a table lock.
    let deadline = std::time::Instant::now() + support::race::RACER_BLOCK_BUDGET;
    loop {
        let blocked: i64 = db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT count(*)::bigint AS n FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
                [writer_pid.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        if blocked > 0 {
            break;
        }
        assert!(!reader.is_finished(), "the reader finished before it waited for the table lock");
        assert!(std::time::Instant::now() < deadline, "the reader did not wait for the table lock");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let second = StoredGrant {
        revision: 2,
        names: BTreeSet::from(["beta".to_owned()]),
        ..first
    };
    repo.put_grant_in(&*writer, &second).await.unwrap();
    writer.commit().await.unwrap();

    let read = reader.await.unwrap().unwrap().expect("stored");
    assert_eq!((read.revision, read.names), (2, second.names));
}

/// A grant with no names is a grant. It is not the same as no grant.
#[tokio::test]
async fn an_empty_grant_reads_as_an_empty_set() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let empty = grant(org, SubjectKind::Team, fresh(), &[], 1);
    assert_eq!(repo.grant(&empty.key).await.unwrap(), None);
    let tx = uow.begin().await.unwrap();
    repo.put_grant_in(&*tx, &empty).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(repo.grant(&empty.key).await.unwrap().expect("stored").names, BTreeSet::new());
}

#[tokio::test]
async fn catalog_in_returns_the_tenant_catalog_revision() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    assert_eq!(repo.catalog_in(&*tx, org).await.unwrap().1, 0, "no state row: revision 0");
    tx.commit().await.unwrap();

    raw(
        &db,
        format!("INSERT INTO tool_policy_state (set_key, kind, org_id, catalog_revision) VALUES ('tenant:{org}', 'tenant', '{org}', 7)"),
    )
    .await
    .unwrap();
    raw(
        &db,
        format!(
            "INSERT INTO tool_catalog_entry (org_id, name_key, display_name, kind, input_schema, cedar_input_type, dropped_fields, source, created_at, updated_at) \
             VALUES ('{org}', 'web_search', 'web_search', 'custom', NULL, '{{}}'::jsonb, '[]'::jsonb, 'manual', now(), now())"
        ),
    )
    .await
    .unwrap();
    // A held tool-policy row lock does not block `catalog_in`: it takes no row lock.
    let holder = uow.begin().await.unwrap();
    PgToolPolicies::new(db.clone()).lock_state_in(&*holder, &ToolPolicySetKey::Tenant(org)).await.unwrap();
    let tx = uow.begin().await.unwrap();
    let (tools, revision) = tokio::time::timeout(std::time::Duration::from_secs(5), repo.catalog_in(&*tx, org))
        .await
        .expect("catalog_in must not wait for the lock")
        .unwrap();
    assert_eq!(revision, 7);
    assert_eq!(tools.iter().map(|t| t.name.name_key.as_str()).collect::<Vec<_>>(), ["web_search"]);
    assert_eq!(repo.tenant_live_version_in(&*tx, org).await.unwrap(), 0);
    tx.commit().await.unwrap();
    holder.commit().await.unwrap();
}

#[tokio::test]
async fn model_in_lists_archived_projects_and_flags_revoked_keys() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let team = support::seed_team_ref(&db, &org_ref).await;
    let other_team = support::seed_team_ref(&db, &org_ref).await;
    let p_live = seed_project(&db, org, &team, "active").await;
    let p_old = seed_project(&db, org, &team, "archived").await;
    let _p_other = seed_project(&db, org, &other_team, "active").await;
    let k_live = seed_key(&db, &org_ref, &team, "active").await;
    let k_dead = seed_key(&db, &org_ref, &p_live, "revoked").await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Team, team.resource_uuid(), &["a"], 1)).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Project, p_live.resource_uuid(), &["b"], 2)).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Key, k_live.uuid(), &["c"], 3)).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Key, k_dead.uuid(), &[], 4)).await.unwrap();
    let model = repo.model_in(&*tx, org).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(model.teams.len(), 1);
    assert_eq!(model.teams[0].team, team.resource_uuid());
    assert_eq!(model.teams[0].team_prn, TeamId::from_parts(org, team.resource_uuid()).canonical());
    let mut want = vec![p_live.canonical(), p_old.canonical()];
    want.sort();
    let mut got = model.teams[0].project_prns.clone();
    got.sort();
    assert_eq!(got, want, "archived projects are listed; other teams' projects are not");
    assert_eq!(model.projects.len(), 1);
    assert_eq!(model.projects[0].project_prn, ProjectId::from_parts(org, p_live.resource_uuid()).canonical());
    assert_eq!(model.keys.len(), 2);
    let by_id = |id: &ApiKeyId| model.keys.iter().find(|k| k.key_id == id.to_string()).expect("key in model");
    assert!(!by_id(&k_live).revoked);
    assert!(by_id(&k_dead).revoked);
    assert!(by_id(&k_dead).names.is_empty());
}

#[tokio::test]
async fn model_in_sees_a_project_written_earlier_in_the_same_transaction() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let team = support::seed_team_ref(&db, &org_ref).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Team, team.resource_uuid(), &["a"], 1)).await.unwrap();
    let id = KernelIdGenerator.new_project_id(org);
    let txn = recover_txn(&*tx).unwrap();
    txn.execute_raw(Statement::from_string(
        DbBackend::Postgres,
        format!(
            "INSERT INTO \"project\" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at) VALUES ('{}', '{}', '{org}', '{}', 'inside', 'P', 'active', now(), now())",
            id.uuid(),
            team.resource_uuid(),
            id.canonical()
        ),
    ))
    .await
    .unwrap();
    let model = repo.model_in(&*tx, org).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(model.teams[0].project_prns, vec![id.canonical()]);
}

#[tokio::test]
async fn live_in_sees_a_version_written_earlier_in_the_same_transaction() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    assert!(repo.live_in(&*tx, org).await.unwrap().is_none());
    let v = ToolGrantSetVersion {
        org,
        version: 1,
        cedar: "// inside\n".to_owned(),
        origin: GrantOrigin::GrantChange,
        created_by: "t".to_owned(),
        created_at: Utc::now(),
    };
    repo.insert_live_version_in(&*tx, &v).await.unwrap();
    let seen = repo.live_in(&*tx, org).await.unwrap().expect("the version written in this transaction");
    assert_eq!(seen.version, 1);
    assert_eq!(seen.cedar, "// inside\n");
    assert!(repo.live(org).await.unwrap().is_none(), "the pool does not see the uncommitted version");
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn insert_live_version_is_a_compare_and_set() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let v = |n: u64| ToolGrantSetVersion {
        org,
        version: n,
        cedar: format!("// v{n}"),
        origin: GrantOrigin::GrantChange,
        created_by: "t".to_owned(),
        created_at: Utc::now(),
    };
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    assert!(matches!(
        repo.insert_live_version_in(&*tx, &v(2)).await,
        Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion))
    ));
    repo.insert_live_version_in(&*tx, &v(1)).await.unwrap();
    repo.insert_live_version_in(&*tx, &v(2)).await.unwrap();
    assert!(matches!(
        repo.insert_live_version_in(&*tx, &v(2)).await,
        Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion))
    ));
    tx.commit().await.unwrap();
    // The limit: 2^32 is refused even when it follows the live version.
    raw(&db, format!("UPDATE tool_grant_state SET live_version = 4294967295 WHERE org_id = '{org}'")).await.unwrap();
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    assert!(matches!(
        repo.insert_live_version_in(&*tx, &v(4_294_967_296)).await,
        Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion))
    ));
    tx.commit().await.unwrap();
    assert_eq!(repo.state(org).await.unwrap().live_version, 4_294_967_295);
}

#[tokio::test]
async fn generation_and_first_seen() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    repo.set_generation_in(&*tx, org, 5).await.unwrap();
    repo.record_first_seen_in(&*tx, org, &["a".to_owned(), "b".to_owned()], 3).await.unwrap();
    repo.record_first_seen_in(&*tx, org, &["a".to_owned(), "c".to_owned()], 5).await.unwrap();
    tx.commit().await.unwrap();
    let seen = repo.first_seen(org).await.unwrap();
    assert_eq!(seen.get("a"), Some(&3), "the first revision stays");
    assert_eq!(seen.get("b"), Some(&3));
    assert_eq!(seen.get("c"), Some(&5));
    assert_eq!(repo.state(org).await.unwrap().generator_revision, 5);
    assert_eq!(repo.orgs_with_generator_other_than(5).await.unwrap(), Vec::<Uuid>::new());
    assert_eq!(repo.orgs_with_generator_other_than(6).await.unwrap(), vec![org]);
}

#[tokio::test]
async fn first_seen_keeps_the_first_revision() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    for rev in [3, 5] {
        let tx = uow.begin().await.unwrap();
        repo.record_first_seen_in(&*tx, org, &["tool".to_owned()], rev).await.unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(repo.first_seen(org).await.unwrap().get("tool"), Some(&3));
}

#[tokio::test]
async fn resolve_subject_follows_the_table() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let org_prn = org_ref.canonical();
    let team = support::seed_team_ref(&db, &org_ref).await;
    let project = seed_project(&db, org, &team, "active").await;
    let key_org = seed_key(&db, &org_ref, &org_ref, "active").await;
    let key_team = seed_key(&db, &org_ref, &team, "active").await;
    let key_project = seed_key(&db, &org_ref, &project, "revoked").await;
    let repo = PgToolGrants::new(db.clone());
    let node = |n: &TenancyNodeRef| {
        SubjectRef::Node(match n {
            TenancyNodeRef::Team(i) => i.prn().clone(),
            TenancyNodeRef::Project(i) => i.prn().clone(),
            TenancyNodeRef::Organization(i) => i.prn().clone(),
        })
    };
    let team_key = GrantKey {
        org,
        kind: SubjectKind::Team,
        id: team.resource_uuid(),
    };
    let project_key = GrantKey {
        org,
        kind: SubjectKind::Project,
        id: project.resource_uuid(),
    };

    let t = repo.resolve_subject(&node(&team)).await.unwrap().expect("team");
    assert_eq!(
        (t.key, t.own_prn.canonical(), t.parent_prn.canonical(), t.org_prn.canonical()),
        (team_key, team.canonical(), org_prn.clone(), org_prn.clone())
    );
    assert_eq!((t.team_prn.is_none(), t.ancestors.is_empty(), t.archived, t.revoked), (true, true, false, false));

    let p = repo.resolve_subject(&node(&project)).await.unwrap().expect("project");
    assert_eq!(
        (p.key, p.own_prn.canonical(), p.parent_prn.canonical(), p.org_prn.canonical()),
        (project_key, project.canonical(), team.canonical(), org_prn.clone())
    );
    assert_eq!((p.team_prn.map(|x| x.canonical()), p.ancestors.clone(), p.archived), (Some(team.canonical()), vec![team_key], false));

    let k = repo.resolve_subject(&SubjectRef::Key(key_org)).await.unwrap().expect("org key");
    assert_eq!(
        k.key,
        GrantKey {
            org,
            kind: SubjectKind::Key,
            id: key_org.uuid()
        }
    );
    assert_eq!(
        (
            k.own_prn.canonical(),
            k.parent_prn.canonical(),
            k.org_prn.canonical(),
            k.team_prn.is_none(),
            k.ancestors.is_empty(),
            k.revoked
        ),
        (org_prn.clone(), org_prn.clone(), org_prn.clone(), true, true, false)
    );

    let k = repo.resolve_subject(&SubjectRef::Key(key_team)).await.unwrap().expect("team key");
    assert_eq!(
        (k.own_prn.canonical(), k.parent_prn.canonical(), k.team_prn.map(|x| x.canonical()), k.ancestors),
        (team.canonical(), team.canonical(), Some(team.canonical()), vec![team_key])
    );

    let k = repo.resolve_subject(&SubjectRef::Key(key_project)).await.unwrap().expect("project key");
    assert_eq!(
        (k.own_prn.canonical(), k.parent_prn.canonical(), k.team_prn.map(|x| x.canonical()), k.ancestors, k.revoked),
        (project.canonical(), project.canonical(), Some(team.canonical()), vec![project_key, team_key], true)
    );

    // `parent_archived` is the state of the node at `parent_prn`, not of the subject.
    let parents = async |subjects: [SubjectRef; 4]| {
        let mut out = Vec::new();
        for subject in subjects {
            out.push(repo.resolve_subject(&subject).await.unwrap().unwrap().parent_archived);
        }
        out
    };
    let four = || [node(&team), node(&project), SubjectRef::Key(key_team), SubjectRef::Key(key_org)];
    assert_eq!(parents(four()).await, [false; 4]);

    // An archived team archives its project and its keys.
    raw(&db, format!("UPDATE \"team\" SET status = 'archived' WHERE id = '{}'", team.resource_uuid())).await.unwrap();
    assert!(repo.resolve_subject(&node(&project)).await.unwrap().unwrap().archived);
    assert!(repo.resolve_subject(&node(&team)).await.unwrap().unwrap().archived);
    assert!(repo.resolve_subject(&SubjectRef::Key(key_project)).await.unwrap().unwrap().archived);
    assert!(!repo.resolve_subject(&SubjectRef::Key(key_org)).await.unwrap().unwrap().archived);
    assert_eq!(parents(four()).await, [false, true, true, false]);

    // A project archived by its own status, in an active team, is archived.
    raw(&db, format!("UPDATE \"team\" SET status = 'active' WHERE id = '{}'", team.resource_uuid())).await.unwrap();
    assert!(!repo.resolve_subject(&node(&project)).await.unwrap().unwrap().archived);
    raw(&db, format!("UPDATE \"project\" SET status = 'archived' WHERE id = '{}'", project.resource_uuid())).await.unwrap();
    assert!(repo.resolve_subject(&node(&project)).await.unwrap().unwrap().archived);
    assert!(!repo.resolve_subject(&node(&team)).await.unwrap().unwrap().archived);
    assert_eq!(parents(four()).await, [false; 4]);
    raw(&db, format!("UPDATE \"project\" SET status = 'active' WHERE id = '{}'", project.resource_uuid())).await.unwrap();
    // An archived organization archives its team, its project and its keys.
    raw(&db, format!("UPDATE \"organization\" SET status = 'archived' WHERE id = '{org}'")).await.unwrap();
    assert!(repo.resolve_subject(&node(&team)).await.unwrap().unwrap().archived);
    assert!(repo.resolve_subject(&node(&project)).await.unwrap().unwrap().archived);
    assert!(repo.resolve_subject(&SubjectRef::Key(key_org)).await.unwrap().unwrap().archived);
    assert!(repo.resolve_subject(&SubjectRef::Key(key_team)).await.unwrap().unwrap().archived);
    assert_eq!(parents(four()).await, [true; 4]);

    // A forged project PRN (another org in the slot) gives None.
    let forged_project = ProjectId::from_parts(fresh(), project.resource_uuid());
    assert_eq!(repo.resolve_subject(&SubjectRef::Node(forged_project.prn().clone())).await.unwrap(), None);
    // A forged node PRN (another org in the slot), an unknown node and an unknown key give None.
    let forged = TeamId::from_parts(fresh(), team.resource_uuid());
    assert_eq!(repo.resolve_subject(&SubjectRef::Node(forged.prn().clone())).await.unwrap(), None);
    let missing = TeamId::from_parts(org, fresh());
    assert_eq!(repo.resolve_subject(&SubjectRef::Node(missing.prn().clone())).await.unwrap(), None);
    assert_eq!(repo.resolve_subject(&SubjectRef::Key(KernelIdGenerator.new_api_key_id())).await.unwrap(), None);
}

fn live_version_row(key: ToolPolicySetKey, version: u64) -> ToolPolicyVersion {
    ToolPolicyVersion {
        key,
        version,
        source: "// v".to_owned(),
        compiled: vec![1],
        compiler_generation: 1,
        schema_revision: 1,
        catalog_revision: Some(0),
        status: VersionStatus::Live,
        origin: VersionOrigin::Save,
        created_by: "t".to_owned(),
        created_at: Utc::now(),
    }
}

fn held_version_row(key: ToolPolicySetKey, version: u64) -> HeldVersion {
    HeldVersion {
        key,
        version,
        base_version: 1,
        source: "// h".to_owned(),
        compiled: None,
        compiler_generation: 1,
        schema_revision: 1,
        catalog_revision: Some(0),
        status: HeldStatus::Held,
        report: failed_report(vec![]),
        created_by: "t".to_owned(),
        created_at: Utc::now(),
    }
}

async fn set_tenant_counters(db: &DatabaseConnection, org: Uuid, n: u64) {
    raw(db, format!("UPDATE tool_policy_state SET live_version = {n}, last_version = {n} WHERE set_key = 'tenant:{org}'"))
        .await
        .unwrap();
}

fn assert_limit_refusal(err: RepositoryError) {
    match err {
        RepositoryError::Backend(inner) => assert!(inner.to_string().contains("a tenant version reached the limit of 2^32"), "unexpected message: {inner}"),
        other => panic!("expected a Backend refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_tenant_version_at_the_limit_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let key = ToolPolicySetKey::Tenant(org);
    let repo = PgToolPolicies::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    tx.commit().await.unwrap();

    // Positive control: 2^32 - 1 follows 2^32 - 2 and is accepted.
    set_tenant_counters(&db, org, 4_294_967_294).await;
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    repo.insert_live_version_in(&*tx, &live_version_row(key, 4_294_967_295)).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(repo.state(&key).await.unwrap().live_version, 4_294_967_295);

    // 2^32 follows 2^32 - 1 and is refused, and the state does not move.
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    assert_limit_refusal(repo.insert_live_version_in(&*tx, &live_version_row(key, 4_294_967_296)).await.expect_err("2^32 must be refused"));
    drop(tx);
    assert_eq!(repo.state(&key).await.unwrap().live_version, 4_294_967_295);
}

#[tokio::test]
async fn a_held_tenant_version_at_the_limit_is_refused() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let key = ToolPolicySetKey::Tenant(org);
    let repo = PgToolPolicies::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    tx.commit().await.unwrap();

    set_tenant_counters(&db, org, 4_294_967_294).await;
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    repo.insert_held_in(&*tx, &held_version_row(key, 4_294_967_295)).await.unwrap();
    tx.commit().await.unwrap();

    let st = repo.state(&key).await.unwrap();
    assert_eq!((st.last_version, st.live_version), (4_294_967_295, 4_294_967_294), "the held insert moves only last_version");
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, &key).await.unwrap();
    assert_limit_refusal(repo.insert_held_in(&*tx, &held_version_row(key, 4_294_967_296)).await.expect_err("2^32 must be refused"));
    drop(tx);
    assert_eq!(repo.state(&key).await.unwrap().last_version, 4_294_967_295);
}

fn fresh() -> Uuid {
    KernelIdGenerator.new_api_key_id().uuid()
}

/// An authorizer that allows every request.
struct AllowAll;

#[async_trait::async_trait]
impl paigasus_iam_core::Authorizer for AllowAll {
    async fn is_authorized(&self, _req: &paigasus_iam_core::AccessRequest) -> Result<paigasus_iam_core::Decision, paigasus_iam_core::AuthzError> {
        Ok(paigasus_iam_core::Decision {
            effect: paigasus_iam_core::Effect::Allow,
            determining_policies: vec![],
        })
    }
}

/// A compiler that is never called: the org has no live tenant set.
struct UnusedCompiler;

#[async_trait::async_trait]
impl paigasus_iam_core::tool_policy::PolicyCompiler for UnusedCompiler {
    fn generation(&self) -> u32 {
        1
    }

    async fn compile(&self, _req: &paigasus_iam_core::tool_policy::CompileRequest) -> Result<paigasus_iam_core::tool_policy::CompileOutcome, paigasus_iam_core::tool_policy::CompilerFailure> {
        panic!("a catalog write with no live tenant set must not compile");
    }
}

/// A real `ToolPolicyService` on the Postgres adapters, as in `tool_policies_pg.rs`.
fn tool_policy_service(db: &DatabaseConnection) -> paigasus_iam::application::tool_policies::ToolPolicyService<KernelIdGenerator, paigasus_iam::adapters::clock::SystemClock> {
    use paigasus_iam::adapters::authz::Generations;
    use paigasus_iam::adapters::clock::SystemClock;
    use paigasus_iam::adapters::persistence::{PgAgentPolicyRepository, PgAuditLog, PgMcpServerRepository, PgOrganizationRepository, PgOutbox, PgRecompileLock};
    use paigasus_iam::application::authorize::Authorize;
    use paigasus_iam::application::tool_policies::grants::{GrantLimits, GrantRegenerator};
    use paigasus_iam::application::tool_policies::{ToolPolicyLimits, ToolPolicyService, ToolPolicyServiceDeps};
    use paigasus_iam_core::tool_policy::CatalogLimits;
    use std::sync::Arc;

    ToolPolicyService::new(ToolPolicyServiceDeps {
        repo: Arc::new(PgToolPolicies::new(db.clone())),
        agent_repo: Arc::new(PgAgentPolicyRepository::new(db.clone())),
        mcp: Arc::new(PgMcpServerRepository::new(db.clone())),
        orgs: Arc::new(PgOrganizationRepository::new(db.clone(), Generations::memory())),
        compiler: Arc::new(UnusedCompiler),
        authorize: Authorize::new(Arc::new(AllowAll)),
        uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
        audit: Arc::new(PgAuditLog::new(db.clone())),
        outbox: Arc::new(PgOutbox::new(false)),
        recompile_lock: Arc::new(PgRecompileLock::new(db.clone())),
        grants: Arc::new(GrantRegenerator::new(
            Arc::new(PgToolGrants::new(db.clone())),
            Arc::new(PgOutbox::new(false)),
            GrantLimits {
                max_grant_bytes: 524_288,
                max_names: 500,
            },
            KernelIdGenerator,
            SystemClock,
        )),
        limits: ToolPolicyLimits {
            catalog: CatalogLimits::default(),
            max_source_bytes: 65_536,
            max_window_ms: 3_600_000,
            max_catalog_response_bytes: 2_097_152,
            history_conditions: false,
            max_mcp_servers: 50,
        },
        ids: KernelIdGenerator,
        clock: SystemClock,
    })
}

/// The lock order of a catalog write (spec section 5.7): the tenant `tool_policy_state` row
/// first, the `tool_grant_state` row second. A holder of the grants lock blocks the catalog
/// write INSIDE the grants lock statement, and the writer already holds the tenant row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_catalog_write_takes_the_tenant_lock_before_the_grants_lock() {
    use paigasus_iam::application::tool_policies::WriteResult;
    use paigasus_iam_core::tool_policy::ToolKind;
    use paigasus_kernel::Prn;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let svc = tool_policy_service(&db);
    let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();

    // The state row exists first, so the racer blocks on the row lock and not on the insert. The tenant row exists too, so the NOWAIT probe sees it.
    let seed = uow.begin().await.unwrap();
    repo.lock_state_in(&*seed, org).await.unwrap();
    PgToolPolicies::new(db.clone()).lock_state_in(&*seed, &ToolPolicySetKey::Tenant(org)).await.unwrap();
    seed.commit().await.unwrap();

    // Tx A holds the grants lock.
    let holder = uow.begin().await.unwrap();
    repo.lock_state_in(&*holder, org).await.unwrap();
    let holder_pid = support::race::backend_pid(recover_txn(&*holder).unwrap()).await;

    let mut racer = tokio::spawn(async move { svc.put_tool(&actor, org, "alpha", ToolKind::Custom, None, 0).await });
    support::race::expect_racer_blocked(&db, holder_pid, &mut racer, "select live_version, next_revision%", |r| format!("{r:?}")).await;

    // The blocked writer already holds the tenant row: a probe cannot lock it.
    let probe = uow.begin().await.unwrap();
    let held = recover_txn(&*probe)
        .unwrap()
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT 1 FROM tool_policy_state WHERE org_id = '{org}' FOR UPDATE NOWAIT"),
        ))
        .await;
    assert!(held.is_err(), "the tenant tool_policy_state row must be locked by the blocked writer");
    drop(probe);

    holder.commit().await.unwrap();
    let outcome = racer.await.unwrap().unwrap();
    assert!(matches!(outcome, WriteResult::Accepted(_)), "{outcome:?}");
    let seen = repo.first_seen(org).await.unwrap();
    assert_eq!(seen.get("alpha"), Some(&1));
}

/// A grant save never takes the tenant `tool_policy_state` row (spec section 5.7): a holder of
/// that row does not block `put_tool_grant`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_grant_save_never_locks_the_tenant_state() {
    use paigasus_iam::application::tool_policies::WriteResult;
    use paigasus_iam_core::tool_policy::ToolKind;
    use paigasus_kernel::Prn;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let team = support::seed_team_ref(&db, &org_ref).await;
    let svc = tool_policy_service(&db);
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
    let put = svc.put_tool(&actor, org, "alpha", ToolKind::Custom, None, 0).await.unwrap();
    assert!(matches!(put, WriteResult::Accepted(_)), "{put:?}");

    // A raw transaction holds the tenant state row for the whole save.
    let holder = uow.begin().await.unwrap();
    PgToolPolicies::new(db.clone()).lock_state_in(&*holder, &ToolPolicySetKey::Tenant(org)).await.unwrap();

    let subject = SubjectRef::Node(Prn::parse(&team.canonical()).unwrap());
    let saved = tokio::time::timeout(std::time::Duration::from_secs(20), svc.put_tool_grant(&actor, &subject, &["alpha".to_owned()], 0))
        .await
        .expect("a grant save must not wait for the tenant state row")
        .unwrap();
    assert!(matches!(saved, WriteResult::Accepted(_)), "{saved:?}");
    holder.commit().await.unwrap();
    let stored = PgToolGrants::new(db.clone())
        .grant(&GrantKey {
            org,
            kind: SubjectKind::Team,
            id: team.resource_uuid(),
        })
        .await
        .unwrap()
        .expect("the grant is stored");
    assert_eq!(stored.names, BTreeSet::from(["alpha".to_owned()]));
    assert_eq!(stored.catalog_revision, 1);
}

/// The grant rule generator of the sweep tests: the same adapters as `tool_policy_service`.
fn sweep_regenerator(db: &DatabaseConnection) -> paigasus_iam::application::tool_policies::grants::GrantRegenerator<KernelIdGenerator, paigasus_iam::adapters::clock::SystemClock> {
    use paigasus_iam::adapters::clock::SystemClock;
    use paigasus_iam::adapters::persistence::PgOutbox;
    use paigasus_iam::application::tool_policies::grants::{GrantLimits, GrantRegenerator};

    GrantRegenerator::new(
        std::sync::Arc::new(PgToolGrants::new(db.clone())),
        std::sync::Arc::new(PgOutbox::new(false)),
        GrantLimits {
            max_grant_bytes: 524_288,
            max_names: 500,
        },
        KernelIdGenerator,
        SystemClock,
    )
}

/// An org with a catalog tool `alpha`, a team grant row and no grants version, at generator
/// revision 0 (as an org that an older IAM release left behind).
async fn org_at_an_old_generator_revision(db: &DatabaseConnection) -> Uuid {
    use paigasus_iam::application::tool_policies::WriteResult;
    use paigasus_iam_core::tool_policy::ToolKind;
    use paigasus_kernel::Prn;

    let org_ref = support::seed_org_ref(db).await;
    let org = org_ref.resource_uuid();
    let team = support::seed_team_ref(db, &org_ref).await;
    let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
    let put = tool_policy_service(db).put_tool(&actor, org, "alpha", ToolKind::Custom, None, 0).await.unwrap();
    assert!(matches!(put, WriteResult::Accepted(_)), "{put:?}");
    let repo = PgToolGrants::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    repo.put_grant_in(&*tx, &grant(org, SubjectKind::Team, team.resource_uuid(), &["alpha"], 1)).await.unwrap();
    repo.set_generation_in(&*tx, org, 0).await.unwrap();
    tx.commit().await.unwrap();
    assert!(repo.live(org).await.unwrap().is_none(), "the setup leaves no grants version");
    org
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sweep_regenerates_an_org_at_an_older_generator_revision() {
    use paigasus_iam_core::tool_grant::TOOL_GRANT_GENERATOR_REVISION;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = org_at_an_old_generator_revision(&db).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let repo = PgToolGrants::new(db.clone());

    assert_eq!(sweep_regenerator(&db).sweep_generator_revision(&uow).await.unwrap(), 1);
    let live = repo.live(org).await.unwrap().expect("the sweep wrote a version");
    assert_eq!(live.version, 1);
    assert_eq!(live.origin, GrantOrigin::Regenerate);
    assert_eq!(repo.state(org).await.unwrap().generator_revision, TOOL_GRANT_GENERATOR_REVISION);
    // Nothing is left to sweep.
    assert_eq!(sweep_regenerator(&db).sweep_generator_revision(&uow).await.unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sweep_writes_no_version_for_identical_text() {
    use paigasus_iam_core::tool_grant::TOOL_GRANT_GENERATOR_REVISION;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = org_at_an_old_generator_revision(&db).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let repo = PgToolGrants::new(db.clone());
    let regen = sweep_regenerator(&db);
    assert_eq!(regen.sweep_generator_revision(&uow).await.unwrap(), 1);

    let tx = uow.begin().await.unwrap();
    repo.lock_state_in(&*tx, org).await.unwrap();
    repo.set_generation_in(&*tx, org, 0).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(regen.sweep_generator_revision(&uow).await.unwrap(), 1, "processed, text unchanged");
    assert_eq!(repo.live(org).await.unwrap().expect("live").version, 1, "no version 2");
    assert!(repo.version(org, 2).await.unwrap().is_none(), "version 2 was not stored");
    assert_eq!(repo.state(org).await.unwrap().generator_revision, TOOL_GRANT_GENERATOR_REVISION);
}
