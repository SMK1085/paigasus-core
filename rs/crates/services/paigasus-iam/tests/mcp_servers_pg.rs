// SPDX-License-Identifier: Apache-2.0

//! Migration m0020 and `PgMcpServerRepository` against real Postgres. Each test starts its own
//! container. The Docker gating goes through the shared policy
//! (`support::start_migrated_postgres`).

mod support;

use chrono::Utc;
use paigasus_iam::adapters::persistence::{Migrator, PgMcpServerRepository, SeaOrmUnitOfWork};
use paigasus_iam_core::UnitOfWork;
use paigasus_iam_core::tool_policy::{McpServer, McpServerRepository};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use std::time::Duration;
use uuid::Uuid;

fn server(label: &str, url: &str) -> McpServer {
    let now = Utc::now();
    McpServer {
        label: label.to_string(),
        label_key: label.to_ascii_lowercase(),
        url: url.to_string(),
        enabled: true,
        created_at: now,
        updated_at: now,
    }
}

async fn put(db: &DatabaseConnection, repo: &PgMcpServerRepository, org: Uuid, s: &McpServer) {
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    repo.upsert_in(&*tx, org, s).await.unwrap();
    tx.commit().await.unwrap();
}

async fn table_exists(db: &DatabaseConnection) -> bool {
    db.query_one_raw(Statement::from_string(DbBackend::Postgres, "SELECT to_regclass('mcp_server') IS NOT NULL AS present".to_string()))
        .await
        .unwrap()
        .unwrap()
        .try_get::<bool>("", "present")
        .unwrap()
}

#[tokio::test]
async fn the_migration_creates_and_drops_the_table() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    assert!(table_exists(&db).await);
    Migrator::down(&db, Some(support::steps_down_to("m0019_agent_policy_set"))).await.expect("m0020 down");
    assert!(!table_exists(&db).await);
    Migrator::up(&db, None).await.expect("m0020 up again");
    assert!(table_exists(&db).await);
}

#[tokio::test]
async fn upsert_then_list_round_trips_and_orders_by_label_key() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let repo = PgMcpServerRepository::new(db.clone());
    put(&db, &repo, org, &server("Zeta", "https://z.example/mcp")).await;
    put(&db, &repo, org, &server("alpha", "https://a.example/mcp")).await;
    let got = repo.list(org).await.unwrap();
    assert_eq!(got.iter().map(|s| s.label_key.as_str()).collect::<Vec<_>>(), ["alpha", "zeta"]);
    assert_eq!(got[1].label, "Zeta");
    assert_eq!(got[1].url, "https://z.example/mcp");
    assert!(got[1].enabled);

    // An upsert on the same key changes the row and keeps `created_at`.
    let first_created = got[0].created_at;
    let mut changed = server("alpha", "https://a2.example/mcp");
    changed.enabled = false;
    changed.created_at = Utc::now() + chrono::Duration::hours(1);
    put(&db, &repo, org, &changed).await;
    let got = repo.list(org).await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].url, "https://a2.example/mcp");
    assert!(!got[0].enabled);
    assert_eq!(got[0].created_at, first_created);
}

#[tokio::test]
async fn a_label_outside_the_grammar_violates_the_check() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let err = db
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("INSERT INTO mcp_server (org_id, label_key, label, url, enabled, created_at, updated_at) VALUES ('{org}', 'a b', 'a b', 'https://x', true, now(), now())"),
        ))
        .await
        .expect_err("the check must refuse the label");
    assert!(err.to_string().contains("mcp_server_label_check"), "{err}");
}

#[tokio::test]
async fn a_label_key_that_differs_from_the_lower_cased_label_violates_the_check() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let err = db
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            format!("INSERT INTO mcp_server (org_id, label_key, label, url, enabled, created_at, updated_at) VALUES ('{org}', 'other', 'Alpha', 'https://x', true, now(), now())"),
        ))
        .await
        .expect_err("the check must refuse the key");
    assert!(err.to_string().contains("mcp_server_label_key_check"), "{err}");
}

#[tokio::test]
async fn deleting_an_org_cascades() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let repo = PgMcpServerRepository::new(db.clone());
    put(&db, &repo, org, &server("one", "https://one.example")).await;
    assert_eq!(repo.list(org).await.unwrap().len(), 1);
    db.execute_raw(Statement::from_string(DbBackend::Postgres, format!(r#"DELETE FROM "organization" WHERE id = '{org}'"#)))
        .await
        .unwrap();
    assert!(repo.list(org).await.unwrap().is_empty());
}

#[tokio::test]
async fn delete_returns_false_for_an_absent_label() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let repo = PgMcpServerRepository::new(db.clone());
    put(&db, &repo, org, &server("one", "https://one.example")).await;
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let tx = uow.begin().await.unwrap();
    assert!(!repo.delete_in(&*tx, org, "absent").await.unwrap());
    assert!(repo.delete_in(&*tx, org, "one").await.unwrap());
    tx.commit().await.unwrap();
    assert!(repo.list(org).await.unwrap().is_empty());
}

#[tokio::test]
async fn two_concurrent_inserts_serialise_on_the_org_lock() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let repo = PgMcpServerRepository::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());

    let tx1 = uow.begin().await.unwrap();
    assert!(repo.list_in(&*tx1, org).await.unwrap().is_empty());

    let (db2, repo2) = (db.clone(), repo.clone());
    let second = tokio::spawn(async move {
        let uow2 = SeaOrmUnitOfWork::new(db2);
        let tx2 = uow2.begin().await.unwrap();
        let seen = repo2.list_in(&*tx2, org).await.unwrap().len();
        tx2.commit().await.unwrap();
        seen
    });

    // The second `list_in` waits on the advisory lock while the first transaction is open.
    let mut waiting = false;
    for _ in 0..50 {
        let n = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT count(*) AS n FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())".to_string(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        if n > 0 {
            waiting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(waiting, "no ungranted advisory lock appeared within 5 s");
    assert!(!second.is_finished(), "the second list_in must wait for the first transaction");

    repo.upsert_in(&*tx1, org, &server("one", "https://one.example")).await.unwrap();
    tx1.commit().await.unwrap();

    // After the commit the second transaction sees the row of the first.
    assert_eq!(second.await.unwrap(), 1);
}

/// Allows every request. The registry test needs no policy store.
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

/// A compiler that the registry never calls.
struct NoCompiler;

#[async_trait::async_trait]
impl paigasus_iam_core::tool_policy::PolicyCompiler for NoCompiler {
    fn generation(&self) -> u32 {
        1
    }

    async fn compile(&self, _req: &paigasus_iam_core::tool_policy::CompileRequest) -> Result<paigasus_iam_core::tool_policy::CompileOutcome, paigasus_iam_core::tool_policy::CompilerFailure> {
        panic!("the MCP server registry does not compile")
    }
}

/// The service on the Postgres adapters, with an allow-all authorizer and `max_mcp_servers`.
fn registry_service(
    db: &DatabaseConnection,
    max_mcp_servers: usize,
) -> paigasus_iam::application::tool_policies::ToolPolicyService<paigasus_iam::adapters::id::KernelIdGenerator, paigasus_iam::adapters::clock::SystemClock> {
    use paigasus_iam::adapters::authz::Generations;
    use paigasus_iam::adapters::persistence::{PgAgentPolicyRepository, PgAuditLog, PgOrganizationRepository, PgOutbox, PgRecompileLock, PgToolPolicies};
    use paigasus_iam::application::authorize::Authorize;
    use paigasus_iam::application::tool_policies::{ToolPolicyLimits, ToolPolicyService, ToolPolicyServiceDeps};
    use paigasus_iam_core::tool_policy::CatalogLimits;
    use std::sync::Arc;

    ToolPolicyService::new(ToolPolicyServiceDeps {
        repo: Arc::new(PgToolPolicies::new(db.clone())),
        agent_repo: Arc::new(PgAgentPolicyRepository::new(db.clone())),
        mcp: Arc::new(PgMcpServerRepository::new(db.clone())),
        orgs: Arc::new(PgOrganizationRepository::new(db.clone(), Generations::memory())),
        compiler: Arc::new(NoCompiler),
        authorize: Authorize::new(Arc::new(AllowAll)),
        uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
        audit: Arc::new(PgAuditLog::new(db.clone())),
        outbox: Arc::new(PgOutbox::new(false)),
        recompile_lock: Arc::new(PgRecompileLock::new(db.clone())),
        grants: Arc::new(paigasus_iam::application::tool_policies::grants::GrantRegenerator::new(
            Arc::new(paigasus_iam::adapters::persistence::PgToolGrants::new(db.clone())),
            Arc::new(PgOutbox::new(false)),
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
            max_mcp_servers,
        },
        ids: paigasus_iam::adapters::id::KernelIdGenerator,
        clock: paigasus_iam::adapters::clock::SystemClock,
    })
}

/// A put takes the org lock (`list_in`) before it checks the limit. Here the org is at
/// `max_mcp_servers - 1` (0 of 1). A held transaction owns the lock and adds a server. The put of
/// another label must wait for the lock, then see that server, and refuse with
/// `mcp-server-limit-exceeded`. A put that checks the limit with no lock does not wait and stores
/// a second server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_put_waits_for_the_org_lock_and_then_sees_the_limit() {
    use paigasus_iam::application::error::TenancyError;
    use paigasus_kernel::Prn;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org = support::seed_org_ref(&db).await.resource_uuid();
    let repo = PgMcpServerRepository::new(db.clone());
    let uow = SeaOrmUnitOfWork::new(db.clone());
    let svc = registry_service(&db, 1);

    let tx1 = uow.begin().await.unwrap();
    assert!(repo.list_in(&*tx1, org).await.unwrap().is_empty());

    let put = tokio::spawn(async move {
        let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
        svc.put_mcp_server(&actor, org, "second", "https://two.example/mcp", true).await
    });

    let mut waiting = false;
    for _ in 0..50 {
        let n = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SELECT count(*) AS n FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())".to_string(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        if n > 0 {
            waiting = true;
            break;
        }
        if put.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(waiting, "the put did not wait on the org lock: it checks the limit with no lock");
    assert!(!put.is_finished(), "the put must wait for the held transaction");

    repo.upsert_in(&*tx1, org, &server("first", "https://one.example/mcp")).await.unwrap();
    tx1.commit().await.unwrap();

    assert_eq!(put.await.unwrap(), Err(TenancyError::McpServerLimitExceeded));
    let got = repo.list(org).await.unwrap();
    assert_eq!(got.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["first"]);
}

/// A put and a delete against Postgres: the row, one audit entry and one outbox event each, all
/// committed together.
#[tokio::test]
async fn a_put_and_a_delete_commit_the_row_the_audit_entry_and_the_event() {
    use paigasus_kernel::Prn;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let org_ref = support::seed_org_ref(&db).await;
    let org = org_ref.resource_uuid();
    let svc = registry_service(&db, 50);
    let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();

    let got = svc.put_mcp_server(&actor, org, "GitHub", "https://mcp.example.com/secret/path", true).await.unwrap();
    assert!(got.created);
    assert_eq!(got.server.label_key, "github");
    assert!(svc.delete_mcp_server(&actor, org, "github").await.unwrap());

    let count = |sql: String| {
        let db = db.clone();
        async move {
            db.query_one_raw(Statement::from_string(DbBackend::Postgres, sql))
                .await
                .unwrap()
                .unwrap()
                .try_get_by_index::<i64>(0)
                .unwrap()
        }
    };
    assert_eq!(count(format!("SELECT count(*) FROM mcp_server WHERE org_id = '{org}'")).await, 0);
    assert_eq!(count("SELECT count(*) FROM audit_log WHERE action IN ('PutMcpServer', 'DeleteMcpServer')".to_string()).await, 2);
    assert_eq!(
        count("SELECT count(*) FROM audit_log WHERE detail::text LIKE '%secret%'".to_string()).await,
        0,
        "the audit detail holds no URL path"
    );
    assert_eq!(
        count(format!(
            "SELECT count(*) FROM event_outbox WHERE event_type = 'iam.policy.mcp_servers.changed' AND aggregate_prn = '{}'",
            org_ref.canonical()
        ))
        .await,
        2
    );
}
