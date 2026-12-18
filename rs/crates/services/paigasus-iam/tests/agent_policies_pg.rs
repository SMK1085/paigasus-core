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

/// An outbox whose enqueue always fails.
struct FailingOutbox;

#[async_trait::async_trait]
impl paigasus_iam_core::Outbox for FailingOutbox {
    async fn enqueue(&self, _tx: &dyn paigasus_iam_core::Transaction, _ev: &paigasus_iam_core::DomainEvent) -> Result<(), RepositoryError> {
        Err(RepositoryError::Backend(Box::new(std::io::Error::other("outbox down"))))
    }
}

/// A compiler that the agent set never calls.
struct NoCompiler;

#[async_trait::async_trait]
impl paigasus_iam_core::tool_policy::PolicyCompiler for NoCompiler {
    fn generation(&self) -> u32 {
        1
    }

    async fn compile(&self, _req: &paigasus_iam_core::tool_policy::CompileRequest) -> Result<paigasus_iam_core::tool_policy::CompileOutcome, paigasus_iam_core::tool_policy::CompilerFailure> {
        unreachable!("the agent policy set does not use the tool policy compiler")
    }
}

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

/// The service stores the version and enqueues the event in one transaction. An enqueue that
/// fails after `insert_live_in` must leave no stored row.
#[tokio::test]
async fn an_outbox_failure_after_the_insert_leaves_no_stored_row() {
    use paigasus_iam::adapters::authz::Generations;
    use paigasus_iam::adapters::clock::SystemClock;
    use paigasus_iam::adapters::id::KernelIdGenerator;
    use paigasus_iam::adapters::persistence::{PgAuditLog, PgOrganizationRepository, PgRecompileLock, PgToolPolicies};
    use paigasus_iam::application::authorize::Authorize;
    use paigasus_iam::application::tool_policies::{ToolPolicyLimits, ToolPolicyService, ToolPolicyServiceDeps, WriteResult};
    use paigasus_iam_core::tool_policy::CatalogLimits;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let actor = paigasus_kernel::Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
    let make = |outbox: std::sync::Arc<dyn paigasus_iam_core::Outbox>| {
        ToolPolicyService::new(ToolPolicyServiceDeps {
            repo: std::sync::Arc::new(PgToolPolicies::new(db.clone())),
            agent_repo: std::sync::Arc::new(PgAgentPolicyRepository::new(db.clone())),
            mcp: std::sync::Arc::new(paigasus_iam::adapters::persistence::PgMcpServerRepository::new(db.clone())),
            orgs: std::sync::Arc::new(PgOrganizationRepository::new(db.clone(), Generations::memory())),
            compiler: std::sync::Arc::new(NoCompiler),
            authorize: Authorize::new(std::sync::Arc::new(AllowAll)),
            uow: std::sync::Arc::new(SeaOrmUnitOfWork::new(db.clone())),
            audit: std::sync::Arc::new(PgAuditLog::new(db.clone())),
            outbox: outbox.clone(),
            recompile_lock: std::sync::Arc::new(PgRecompileLock::new(db.clone())),
            grants: std::sync::Arc::new(paigasus_iam::application::tool_policies::grants::GrantRegenerator::new(
                std::sync::Arc::new(paigasus_iam::adapters::persistence::PgToolGrants::new(db.clone())),
                outbox.clone(),
                paigasus_iam::application::tool_policies::grants::GrantLimits {
                    max_grant_bytes: 524_288,
                    max_names: 500,
                },
                paigasus_iam::adapters::id::KernelIdGenerator,
                paigasus_iam::adapters::clock::SystemClock,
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
    };
    let source = "@id(\"allow-all\")\npermit(principal, action, resource);\n";
    let good = make(std::sync::Arc::new(paigasus_iam::adapters::persistence::PgOutbox::new(false)));
    let WriteResult::Accepted(first) = good.put_agent_set(&actor, org, source, 0).await.unwrap() else {
        panic!("the first put is accepted");
    };
    assert_eq!(first.version, 1);

    let failing = make(std::sync::Arc::new(FailingOutbox));
    assert!(failing.put_agent_set(&actor, org, source, 1).await.is_err());
    // The earlier version is still live, and no version 2 row exists.
    assert_eq!(good.get_agent_set(&actor, org).await.unwrap().version, 1);
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("SELECT version, status FROM agent_policy_set WHERE org_id = '{org}' ORDER BY version"),
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
}
