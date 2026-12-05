// SPDX-License-Identifier: Apache-2.0

//! `PgAgentPolicyRepository` and migration m0019 against real Postgres (SMA-793). Each test
//! starts its own container and seeds one organization.
//!
//! The Docker gating goes through the shared policy (`support::start_migrated_postgres`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::{Migrator, PgAgentPolicyRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::agent_policy::{AgentPolicyRepository, AgentPolicyVersion};
use paigasus_iam_core::{ConflictKind, RepositoryError, UnitOfWork};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use uuid::Uuid;

async fn seed_org(db: &DatabaseConnection) -> Uuid {
    support::seed_org_ref(db).await.resource_uuid()
}

fn version(org: Uuid, n: u64) -> AgentPolicyVersion {
    AgentPolicyVersion {
        org,
        version: n,
        source: format!("// source v{n}"),
        cedar: format!("// cedar v{n}"),
        schema_revision: 1,
        created_by: "tester".into(),
        created_at: Utc::now(),
    }
}

async fn insert(db: &DatabaseConnection, expected: u64, v: &AgentPolicyVersion) -> Result<(), RepositoryError> {
    let repo = PgAgentPolicyRepository::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.insert_live_in(&*tx, expected, v).await?;
    tx.commit().await.unwrap();
    Ok(())
}

#[tokio::test]
async fn no_row_gives_none() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    assert!(PgAgentPolicyRepository::new(db).live(org).await.unwrap().is_none());
}

#[tokio::test]
async fn a_first_insert_with_expected_zero_is_live() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let v = version(org, 1);
    insert(&db, 0, &v).await.unwrap();
    let live = PgAgentPolicyRepository::new(db).live(org).await.unwrap().unwrap();
    assert_eq!((live.version, live.org, live.schema_revision), (1, org, 1));
    assert_eq!((live.source.as_str(), live.cedar.as_str(), live.created_by.as_str()), ("// source v1", "// cedar v1", "tester"));
    assert_eq!(live.created_at.timestamp_micros(), v.created_at.timestamp_micros());
}

#[tokio::test]
async fn a_second_insert_supersedes_the_first() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    insert(&db, 0, &version(org, 1)).await.unwrap();
    insert(&db, 1, &version(org, 2)).await.unwrap();
    let live = PgAgentPolicyRepository::new(db.clone()).live(org).await.unwrap().unwrap();
    assert_eq!(live.version, 2);
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT version, status FROM agent_policy_set WHERE org_id = '{org}' ORDER BY version"),
        ))
        .await
        .unwrap();
    let got: Vec<(i64, String)> = rows.iter().map(|r| (r.try_get("", "version").unwrap(), r.try_get("", "status").unwrap())).collect();
    assert_eq!(got, vec![(1, "superseded".to_string()), (2, "live".to_string())]);
}

#[tokio::test]
async fn a_stale_expected_version_is_a_conflict() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    insert(&db, 0, &version(org, 1)).await.unwrap();
    insert(&db, 1, &version(org, 2)).await.unwrap();
    // The live version is 2, so a writer that expects 1 is stale.
    let err = insert(&db, 1, &version(org, 2)).await.unwrap_err();
    assert!(matches!(err, RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), "{err:?}");
    // An expected version with no live row is a conflict too.
    let err = insert(&db, 5, &version(org, 6)).await.unwrap_err();
    assert!(matches!(err, RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), "{err:?}");
    // Nothing changed.
    assert_eq!(PgAgentPolicyRepository::new(db).live(org).await.unwrap().unwrap().version, 2);
}

#[tokio::test]
async fn two_first_inserts_race_to_one_winner() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    let repo = PgAgentPolicyRepository::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx_a = uow.begin().await.unwrap();
    let tx_b = uow.begin().await.unwrap();
    repo.insert_live_in(&*tx_a, 0, &version(org, 1)).await.unwrap();
    // The second writer blocks on the primary key until the first commits.
    let db_b = db.clone();
    let racer = tokio::spawn(async move {
        let repo = PgAgentPolicyRepository::new(db_b);
        repo.insert_live_in(&*tx_b, 0, &version(org, 1)).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    tx_a.commit().await.unwrap();
    let err = racer.await.unwrap().unwrap_err();
    assert!(matches!(err, RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), "{err:?}");
    assert_eq!(repo.live(org).await.unwrap().unwrap().version, 1);
}

#[tokio::test]
async fn m0019_down_drops_the_table_and_up_makes_it_again() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let exists = |db: DatabaseConnection| async move {
        db.query_one_raw(Statement::from_string(DbBackend::Postgres, "SELECT to_regclass('agent_policy_set') IS NOT NULL AS present".to_string()))
            .await
            .unwrap()
            .unwrap()
            .try_get::<bool>("", "present")
            .unwrap()
    };
    assert!(exists(db.clone()).await);
    Migrator::down(&db, Some(support::steps_down_to("m0018_tool_policy_judge"))).await.expect("m0019 down");
    assert!(!exists(db.clone()).await);
    Migrator::up(&db, None).await.expect("m0019 up again");
    assert!(exists(db.clone()).await);
}

#[tokio::test]
async fn an_expected_version_of_u64_max_is_a_conflict() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    // `expected + 1` overflows. The adapter must answer with a conflict, not panic.
    let err = insert(&db, u64::MAX, &version(org, 1)).await.unwrap_err();
    assert!(matches!(err, RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), "{err:?}");
}

#[tokio::test]
async fn a_version_that_is_not_expected_plus_one_is_a_conflict() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = seed_org(&db).await;
    insert(&db, 0, &version(org, 1)).await.unwrap();
    for (expected, number) in [(1, 3), (1, 1), (0, 2)] {
        let err = insert(&db, expected, &version(org, number)).await.unwrap_err();
        assert!(matches!(err, RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), "{expected} {number}: {err:?}");
    }
    assert_eq!(PgAgentPolicyRepository::new(db).live(org).await.unwrap().unwrap().version, 1);
}
