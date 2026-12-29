// SPDX-License-Identifier: Apache-2.0

//! The memory reads and writes of the operator API against a real database (SMA-799 PR 3, Tasks 3
//! and 4): the list, one file, the access order, `run_active`, the writes, the log line and the counter.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::agents::{AdminError, MemoryLimit};
use paigasus_agent_host::application::auth::{Caller, CallerKind, MANAGE_AGENTS_ACTION};
use paigasus_agent_host::application::operator::{Access, AccessRule, OperatorAdmin, OperatorMemory, OperatorStore};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::memory::{Expected, FileRule, MemoryCaps, MemoryCommitSet, MemoryDir, MemoryPath, MemoryScope, MemoryVersion, MemoryWorkspace, checked_put};
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{MemoryApplyError, MemoryEntry, MemoryFile, MemoryStore, MemoryStoreError, MemoryUsage, PrincipalCheck, PrincipalCheckError};
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use support::inbox::{insert_inbox, migrated_postgres};
use support::stub_iam::StubIam;
use uuid::Uuid;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn oidc(principal: u128, orgs: &[Uuid]) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(u(principal)),
        credential: CallerCredential::Bearer("token".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: orgs.to_vec(),
            issuer: String::new(),
            authorized_party: None,
        },
    }
}

fn api_key(principal: u128) -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(u(principal)),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::ApiKey {
            scope_prn: format!("prn:pgs:iam:::organization/{}", u(1)),
            key_id: "key-1".to_owned(),
        },
    }
}

/// A store that counts the reads and passes them on.
struct Counting {
    inner: PgMemoryStore,
    reads: AtomicUsize,
}

#[async_trait]
impl MemoryStore for Counting {
    async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.get(scope, path).await
    }
    async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.list(scope, dir).await
    }
    async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.usage(scope).await
    }
    async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError> {
        self.inner.apply(set, caps).await
    }
    async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError> {
        self.inner.delete_scope(scope).await
    }
}

struct Setup {
    counting: Arc<Counting>,
    caps: MemoryCaps,
}

impl Setup {
    fn new(db: &DatabaseConnection) -> Self {
        Self {
            counting: Arc::new(Counting {
                inner: PgMemoryStore::new(db.clone()),
                reads: AtomicUsize::new(0),
            }),
            caps: MemoryCaps::default(),
        }
    }

    fn admin(&self, db: &DatabaseConnection, iam: StubIam) -> OperatorAdmin {
        let iam: Arc<dyn Iam> = Arc::new(iam);
        let memory = OperatorMemory {
            store: self.counting.clone(),
            caps: self.caps,
        };
        OperatorAdmin::new(Arc::new(PgOperatorStore::new(db.clone())), AccessRule::new(iam, None), memory)
    }

    /// The operator of an owner (a member with no role) and of an admin of org 1.
    fn owner_ops(&self, db: &DatabaseConnection) -> OperatorAdmin {
        self.admin(db, StubIam::unprovisioned().allowing(false))
    }

    fn admin_ops(&self, db: &DatabaseConnection) -> OperatorAdmin {
        self.admin(db, StubIam::unprovisioned().granting(u(1), &[MANAGE_AGENTS_ACTION]))
    }

    fn reads(&self) -> usize {
        self.counting.reads.load(Ordering::SeqCst)
    }

    async fn write(&self, agent: u128, principal: u128, path: &str, content: &str) {
        let scope = MemoryScope::new(AgentId::new(u(1), u(agent)), PrincipalId::from_uuid(u(principal)));
        let set = checked_put(self.counting.as_ref(), &scope, &self.caps, path, content.to_owned(), Expected::Absent)
            .await
            .expect("checked put");
        self.counting.apply(&set, &self.caps).await.expect("apply");
    }
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn run_with(db: &DatabaseConnection, inbox: u128, id: u128, status: &str) {
    let thread = u(inbox + 0x1_0000);
    exec(db, &format!("INSERT INTO thread (id, inbox_id) VALUES ('{thread}', '{}') ON CONFLICT DO NOTHING", u(inbox))).await;
    exec(
        db,
        &format!(
            "INSERT INTO run (id, inbox_id, thread_id, lease_token, status, started_at) VALUES ('{}', '{}', '{thread}', 1, '{status}', now())",
            u(id),
            u(inbox)
        ),
    )
    .await;
}

/// The run flag of the list and of the file: both must agree.
async fn active(ops: &OperatorAdmin, owner: &Caller) -> bool {
    let list = ops.list_memory(owner, &inbox_id(2)).await.expect("list").run_active;
    let get = ops.get_memory(owner, &inbox_id(2), "/a.md").await.expect("get").run_active;
    assert_eq!(list, get);
    list
}

fn inbox_id(inbox: u128) -> InboxId {
    InboxId::new(u(1), u(inbox))
}

#[tokio::test]
async fn the_list_gives_path_and_size_in_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/b.md", "bb").await;
    setup.write(3, 4, "/a/z.md", "").await;
    setup.write(3, 4, "/a.md", "é").await;
    let view = setup.owner_ops(&db).list_memory(&oidc(4, &[u(1)]), &inbox_id(2)).await.expect("list");
    let got: Vec<(String, u64)> = view.files.iter().map(|f| (f.path.as_str().to_owned(), f.size_bytes)).collect();
    assert_eq!(got, [("/a.md".to_owned(), 2), ("/a/z.md".to_owned(), 0), ("/b.md".to_owned(), 2)]);
    assert_eq!((view.access, view.run_active, view.max_file_bytes), (Access::Owner, false, 65_536));
}

#[tokio::test]
async fn an_admin_lists_and_cannot_get() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "secret").await;
    let ops = setup.admin_ops(&db);
    let admin = oidc(9, &[u(1)]);
    let view = ops.list_memory(&admin, &inbox_id(2)).await.expect("list");
    assert_eq!((view.access, view.files.len()), (Access::Admin, 1));
    assert_eq!(ops.get_memory(&admin, &inbox_id(2), "/a.md").await.map(|_| ()), Err(AdminError::Forbidden));
    // Valid, bad and missing path: the same answer.
    for path in ["/missing.md", "no-slash", "/a/../b", ""] {
        assert_eq!(ops.get_memory(&admin, &inbox_id(2), path).await.map(|_| ()), Err(AdminError::Forbidden), "{path}");
    }
    // The owner reads the file with its version.
    let file = setup.owner_ops(&db).get_memory(&oidc(4, &[u(1)]), &inbox_id(2), "/a.md").await.expect("owner get");
    assert_eq!((file.content.as_str(), file.access), ("secret", Access::Owner));
    assert!(!file.version.as_str().is_empty());
}

#[tokio::test]
async fn a_refused_caller_causes_no_memory_read() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "x").await;
    let before = setup.reads();
    // A stranger with no role, an unknown inbox and an API key.
    let ops = setup.owner_ops(&db);
    let stranger = oidc(7, &[u(1)]);
    assert_eq!(ops.list_memory(&stranger, &inbox_id(2)).await.map(|_| ()), Err(AdminError::Forbidden));
    assert_eq!(ops.get_memory(&stranger, &inbox_id(2), "/a.md").await.map(|_| ()), Err(AdminError::Forbidden));
    assert_eq!(ops.get_memory(&stranger, &inbox_id(2), "bad path").await.map(|_| ()), Err(AdminError::Forbidden));
    assert_eq!(ops.get_memory(&oidc(4, &[u(1)]), &inbox_id(99), "/a.md").await.map(|_| ()), Err(AdminError::Forbidden));
    assert_eq!(ops.list_memory(&api_key(4), &inbox_id(2)).await.map(|_| ()), Err(AdminError::Forbidden));
    assert_eq!(ops.get_memory(&api_key(4), &inbox_id(2), "/a.md").await.map(|_| ()), Err(AdminError::Forbidden));
    // A plain admin gets Forbidden, not InvalidMemoryFile, for a bad path.
    assert_eq!(
        setup.admin_ops(&db).get_memory(&oidc(9, &[u(1)]), &inbox_id(2), "bad path").await.map(|_| ()),
        Err(AdminError::Forbidden)
    );
    assert_eq!(setup.reads(), before, "no memory read");
}

#[tokio::test]
async fn a_missing_file_is_not_found() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let owner = oidc(4, &[u(1)]);
    let ops = setup.owner_ops(&db);
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/missing.md").await.map(|_| ()), Err(AdminError::NotFound));
    // An owner with a bad path gets the rule, and the answer holds the rule only.
    assert!(matches!(ops.get_memory(&owner, &inbox_id(2), "bad path").await, Err(AdminError::InvalidMemoryFile(_))));
}

#[tokio::test]
async fn an_archived_agent_permits_reads() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "kept").await;
    exec(&db, &format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(3))).await;
    let owner = oidc(4, &[u(1)]);
    let ops = setup.owner_ops(&db);
    assert_eq!(ops.list_memory(&owner, &inbox_id(2)).await.expect("list").files.len(), 1);
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/a.md").await.expect("get").content, "kept");
}

#[tokio::test]
async fn run_active_is_true_only_for_a_running_run_of_this_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    insert_inbox(&db, u(1), u(5), u(3), u(6)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "x").await;
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    assert!(!active(&ops, &owner).await, "no run");
    run_with(&db, 5, 0x50, "running").await;
    assert!(!active(&ops, &owner).await, "a running run of another inbox");
    run_with(&db, 2, 0x20, "completed").await;
    assert!(!active(&ops, &owner).await, "a finished run");
    run_with(&db, 2, 0x21, "running").await;
    assert!(active(&ops, &owner).await, "a running run");
}

#[tokio::test]
async fn two_inboxes_of_one_agent_do_not_share_memory() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    insert_inbox(&db, u(1), u(5), u(3), u(6)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/mine.md", "four").await;
    setup.write(3, 6, "/other.md", "six").await;
    let ops = setup.owner_ops(&db);
    let four = oidc(4, &[u(1)]);
    let six = oidc(6, &[u(1)]);
    let list = ops.list_memory(&four, &inbox_id(2)).await.expect("list");
    assert_eq!(list.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["/mine.md"]);
    assert_eq!(ops.get_memory(&four, &inbox_id(2), "/other.md").await.map(|_| ()), Err(AdminError::NotFound));
    assert_eq!(ops.get_memory(&six, &inbox_id(5), "/other.md").await.expect("six").content, "six");
    // Caller six cannot read inbox 2.
    assert_eq!(ops.get_memory(&six, &inbox_id(2), "/mine.md").await.map(|_| ()), Err(AdminError::Forbidden));
}

#[tokio::test]
async fn run_active_binds_the_org_of_the_inbox() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    run_with(&db, 2, 0x20, "running").await;
    let store = PgOperatorStore::new(db.clone());
    assert!(store.run_active(&inbox_id(2)).await.expect("right org"));
    // The same inbox id with another org must not see the running run.
    let wrong_org = InboxId::new(u(99), u(2));
    assert!(!store.run_active(&wrong_org).await.expect("wrong org"), "a wrong org must not see the run");
}

// ---- the writes (Task 4) --------------------------------------------------------------------------

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use object_store::memory::InMemory;
use paigasus_agent_host::adapters::memory_s3::S3MemoryStore;
use paigasus_agent_host::adapters::memory_s3::keys::KeyPrefix;
use paigasus_logging::test_support::capture_logs;
use std::time::Duration;

const PATH: &str = "/notes/todo.md";

fn scope_of_inbox(agent: u128, principal: u128) -> MemoryScope {
    MemoryScope::new(AgentId::new(u(1), u(agent)), PrincipalId::from_uuid(u(principal)))
}

/// The version of a file that the owner reads.
async fn version_of(ops: &OperatorAdmin, owner: &Caller, path: &str) -> MemoryVersion {
    ops.get_memory(owner, &inbox_id(2), path).await.expect("get").version
}

async fn put(ops: &OperatorAdmin, who: &Caller, path: &str, content: &str, expected: Option<Expected>) -> Result<(), AdminError> {
    ops.put_memory(who, &inbox_id(2), path, content.to_owned(), expected).await
}

fn admin_over(db: &DatabaseConnection, store: Arc<dyn MemoryStore>, caps: MemoryCaps, iam: StubIam, kinds: Option<Arc<dyn PrincipalCheck>>) -> OperatorAdmin {
    let iam: Arc<dyn Iam> = Arc::new(iam);
    OperatorAdmin::new(Arc::new(PgOperatorStore::new(db.clone())), AccessRule::new(iam, kinds), OperatorMemory { store, caps })
}

/// A store whose calls fail with a text that holds a path.
struct Failing {
    inner: PgMemoryStore,
    fail_reads: bool,
    apply: Option<MemoryApplyError>,
}

const SECRET: &str = "/secret/path.md";

#[async_trait]
impl MemoryStore for Failing {
    async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError> {
        if self.fail_reads {
            return Err(MemoryStoreError::Store(SECRET.to_owned()));
        }
        self.inner.get(scope, path).await
    }
    async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
        if self.fail_reads {
            return Err(MemoryStoreError::Store(SECRET.to_owned()));
        }
        self.inner.list(scope, dir).await
    }
    async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError> {
        self.inner.usage(scope).await
    }
    async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError> {
        match &self.apply {
            Some(e) => Err(e.clone()),
            None => self.inner.apply(set, caps).await,
        }
    }
    async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError> {
        self.inner.delete_scope(scope).await
    }
}

#[tokio::test]
async fn an_owner_creates_edits_and_deletes_a_file() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    let text = "\n\r\na é\u{1F600}\n";
    put(&ops, &owner, PATH, text, Some(Expected::Absent)).await.expect("create");
    // The agent reads the same bytes through its workspace.
    let mut ws = MemoryWorkspace::new(setup.counting.clone(), scope_of_inbox(3, 4), setup.caps);
    assert_eq!(ws.read(&MemoryPath::parse(PATH).unwrap()).await.expect("agent read").as_deref(), Some(text));
    let v1 = version_of(&ops, &owner, PATH).await;
    put(&ops, &owner, PATH, "second", Some(Expected::Version(v1.clone()))).await.expect("update");
    let file = ops.get_memory(&owner, &inbox_id(2), PATH).await.expect("get");
    assert_eq!(file.content, "second");
    assert_ne!(file.version, v1);
    ops.delete_memory(&owner, &inbox_id(2), PATH, file.version.as_str()).await.expect("delete");
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), PATH).await.map(|_| ()), Err(AdminError::NotFound));
    // An empty file is a file.
    put(&ops, &owner, "/empty.md", "", Some(Expected::Absent)).await.expect("empty");
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/empty.md").await.expect("get").content, "");
}

#[tokio::test]
async fn a_service_account_admin_writes_the_memory_of_the_inbox_principal() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    struct Kinds;
    #[async_trait]
    impl PrincipalCheck for Kinds {
        async fn check(&self, _principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
            Ok(PrincipalStanding {
                in_org: true,
                active: true,
                kind: PrincipalKind::ServiceAccount,
            })
        }
    }
    let kinds: Arc<dyn PrincipalCheck> = Arc::new(Kinds);
    let ops = admin_over(&db, setup.counting.clone(), setup.caps, StubIam::unprovisioned().granting(u(1), &[MANAGE_AGENTS_ACTION]), Some(kinds));
    let admin = oidc(9, &[u(1)]);
    put(&ops, &admin, PATH, "from the admin", Some(Expected::Absent)).await.expect("admin create");
    // The row has the principal of the inbox. No row has the principal of the admin.
    let rows = setup.counting.inner.list(&scope_of_inbox(3, 4), &MemoryDir::root()).await.expect("list");
    assert_eq!(rows.len(), 1);
    assert!(setup.counting.inner.list(&scope_of_inbox(3, 9), &MemoryDir::root()).await.expect("list").is_empty());
    let count: i64 = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT count(*) AS n FROM memory_file WHERE principal_id = '{}'", u(9)),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap();
    assert_eq!(count, 0, "the scope of the admin stays empty");
    let version = version_of(&ops, &admin, PATH).await;
    ops.delete_memory(&admin, &inbox_id(2), PATH, version.as_str()).await.expect("admin delete");
    assert!(setup.counting.inner.list(&scope_of_inbox(3, 4), &MemoryDir::root()).await.expect("list").is_empty());
}

#[tokio::test]
async fn a_plain_admin_and_a_stranger_cannot_write() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "secret").await;
    let before = setup.reads();
    let admin_ops = setup.admin_ops(&db);
    let admin = oidc(9, &[u(1)]);
    for path in [PATH, "bad path", ""] {
        assert_eq!(put(&admin_ops, &admin, path, "x", Some(Expected::Absent)).await, Err(AdminError::Forbidden), "{path}");
        assert_eq!(put(&admin_ops, &admin, path, "x", None).await, Err(AdminError::Forbidden), "{path}");
        assert_eq!(admin_ops.delete_memory(&admin, &inbox_id(2), path, "v").await, Err(AdminError::Forbidden), "{path}");
    }
    let ops = setup.owner_ops(&db);
    assert_eq!(put(&ops, &oidc(7, &[u(1)]), PATH, "x", Some(Expected::Absent)).await, Err(AdminError::Forbidden));
    assert_eq!(put(&ops, &api_key(4), PATH, "x", Some(Expected::Absent)).await, Err(AdminError::Forbidden));
    assert_eq!(ops.delete_memory(&api_key(4), &inbox_id(2), "/a.md", "v").await, Err(AdminError::Forbidden));
    assert_eq!(ops.delete_memory(&oidc(4, &[u(1)]), &inbox_id(99), "/a.md", "v").await, Err(AdminError::Forbidden));
    assert_eq!(setup.reads(), before, "no memory read");
    let owner = oidc(4, &[u(1)]);
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/a.md").await.expect("get").content, "secret");
}

#[tokio::test]
async fn the_order_runs_expectation_then_path_then_content() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    // No expectation: InvalidField, also with a bad path and with a NUL.
    assert_eq!(put(&ops, &owner, "bad path", "x", None).await, Err(AdminError::InvalidField("expected")));
    assert_eq!(put(&ops, &owner, PATH, "x", None).await, Err(AdminError::InvalidField("expected")));
    // An empty version is not valid.
    let empty = Some(Expected::Version(MemoryVersion::new("")));
    assert_eq!(put(&ops, &owner, PATH, "x", empty).await, Err(AdminError::InvalidField("expected")));
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), PATH, "").await, Err(AdminError::InvalidField("version")));
    // Path before content.
    assert_eq!(
        put(&ops, &owner, "bad path", "a\0b", Some(Expected::Absent)).await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathInvalid))
    );
    assert_eq!(put(&ops, &owner, PATH, "a\0b", Some(Expected::Absent)).await, Err(AdminError::InvalidMemoryFile(FileRule::ContentNul)));
    assert_eq!(
        ops.delete_memory(&owner, &inbox_id(2), "bad path", "v").await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathInvalid))
    );
    // A directory rule on a create.
    put(&ops, &owner, "/d/x.md", "x", Some(Expected::Absent)).await.expect("create");
    assert_eq!(
        put(&ops, &owner, "/d", "x", Some(Expected::Absent)).await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathIsDirectory))
    );
    assert_eq!(
        put(&ops, &owner, "/d/x.md/y", "x", Some(Expected::Absent)).await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathUnderFile))
    );
}

#[tokio::test]
async fn a_stale_version_conflicts_and_changes_nothing() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    put(&ops, &owner, PATH, "one", Some(Expected::Absent)).await.expect("create");
    let stale = version_of(&ops, &owner, PATH).await;
    put(&ops, &owner, PATH, "two", Some(Expected::Version(stale.clone()))).await.expect("update");
    assert_eq!(put(&ops, &owner, PATH, "three", Some(Expected::Version(stale.clone()))).await, Err(AdminError::MemoryConflict));
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), PATH, stale.as_str()).await, Err(AdminError::MemoryConflict));
    // An unknown version is a conflict.
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), PATH, "no-such-version").await, Err(AdminError::MemoryConflict));
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), PATH).await.expect("get").content, "two");
    // A create over an existing file conflicts.
    assert_eq!(put(&ops, &owner, PATH, "four", Some(Expected::Absent)).await, Err(AdminError::MemoryConflict));
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), PATH).await.expect("get").content, "two");
}

#[tokio::test]
async fn a_delete_of_a_missing_file_conflicts() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), "/missing.md", "v1").await, Err(AdminError::MemoryConflict));
    // An update of a missing file conflicts too.
    let version = Some(Expected::Version(MemoryVersion::new("v1")));
    assert_eq!(put(&ops, &owner, "/missing.md", "x", version).await, Err(AdminError::MemoryConflict));
}

/// A store that holds each `apply` at a barrier. Both creates then finish their checks before
/// either one applies, so the overlap is certain.
struct Gate {
    inner: PgMemoryStore,
    barrier: tokio::sync::Barrier,
}

#[async_trait]
impl MemoryStore for Gate {
    async fn get(&self, scope: &MemoryScope, path: &MemoryPath) -> Result<Option<MemoryFile>, MemoryStoreError> {
        self.inner.get(scope, path).await
    }
    async fn list(&self, scope: &MemoryScope, dir: &MemoryDir) -> Result<Vec<MemoryEntry>, MemoryStoreError> {
        self.inner.list(scope, dir).await
    }
    async fn usage(&self, scope: &MemoryScope) -> Result<MemoryUsage, MemoryStoreError> {
        self.inner.usage(scope).await
    }
    async fn apply(&self, set: &MemoryCommitSet, caps: &MemoryCaps) -> Result<(), MemoryApplyError> {
        self.barrier.wait().await;
        self.inner.apply(set, caps).await
    }
    async fn delete_scope(&self, scope: &MemoryScope) -> Result<(), MemoryStoreError> {
        self.inner.delete_scope(scope).await
    }
}

#[tokio::test]
async fn two_creates_at_the_same_time_give_one_conflict() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let gate = Arc::new(Gate {
        inner: PgMemoryStore::new(db.clone()),
        barrier: tokio::sync::Barrier::new(2),
    });
    let ops = admin_over(&db, gate, MemoryCaps::default(), StubIam::unprovisioned().allowing(false), None);
    let owner = oidc(4, &[u(1)]);
    let (a, b) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(put(&ops, &owner, PATH, "a", Some(Expected::Absent)), put(&ops, &owner, PATH, "b", Some(Expected::Absent)))
    })
    .await
    .expect("both creates reach apply");
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count(), 1, "{a:?} {b:?}");
    let (winner, loser, text) = if a.is_ok() { (a, b, "a") } else { (b, a, "b") };
    assert_eq!((winner, loser), (Ok(()), Err(AdminError::MemoryConflict)));
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), PATH).await.expect("get").content, text, "the text of the winner stays");
}

#[tokio::test]
async fn each_limit_gives_its_name() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let mut setup = Setup::new(&db);
    setup.caps = MemoryCaps {
        max_file_bytes: 10,
        max_store_bytes: 15,
        max_store_files: 2,
        max_loaded_file_bytes: 8,
    };
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    assert_eq!(
        put(&ops, &owner, "/big.md", "01234567890", Some(Expected::Absent)).await,
        Err(AdminError::MemoryLimit(MemoryLimit::FileBytes))
    );
    put(&ops, &owner, "/a.md", "0123456789", Some(Expected::Absent)).await.expect("a");
    assert_eq!(
        put(&ops, &owner, "/b.md", "012345", Some(Expected::Absent)).await,
        Err(AdminError::MemoryLimit(MemoryLimit::StoreBytes))
    );
    put(&ops, &owner, "/b.md", "01", Some(Expected::Absent)).await.expect("b");
    assert_eq!(put(&ops, &owner, "/c.md", "0", Some(Expected::Absent)).await, Err(AdminError::MemoryLimit(MemoryLimit::StoreFiles)));
}

#[tokio::test]
async fn an_over_full_store_can_still_shrink() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let mut setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "0123456789").await;
    setup.write(3, 4, "/b.md", "0123456789").await;
    // The host limit drops under the stored size: the store is over full.
    setup.caps = MemoryCaps {
        max_file_bytes: 10,
        max_store_bytes: 12,
        max_store_files: 1,
        max_loaded_file_bytes: 8,
    };
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    let version = version_of(&ops, &owner, "/a.md").await;
    put(&ops, &owner, "/a.md", "01", Some(Expected::Version(version))).await.expect("a shrinking update");
    let version = version_of(&ops, &owner, "/b.md").await;
    ops.delete_memory(&owner, &inbox_id(2), "/b.md", version.as_str()).await.expect("a delete");
    // The store holds one file, and the limit is one file: a create is refused.
    assert_eq!(put(&ops, &owner, "/c.md", "0", Some(Expected::Absent)).await, Err(AdminError::MemoryLimit(MemoryLimit::StoreFiles)));
}

#[tokio::test]
async fn an_archived_agent_refuses_both_writes() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "kept").await;
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    let version = version_of(&ops, &owner, "/a.md").await;
    exec(&db, &format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(3))).await;
    let before = setup.reads();
    for path in ["/a.md", "/new.md", "bad path", ""] {
        assert_eq!(put(&ops, &owner, path, "x", Some(Expected::Absent)).await, Err(AdminError::Archived), "{path}");
        assert_eq!(put(&ops, &owner, path, "x", None).await, Err(AdminError::Archived), "{path}");
        assert_eq!(ops.delete_memory(&owner, &inbox_id(2), path, version.as_str()).await, Err(AdminError::Archived), "{path}");
    }
    assert_eq!(setup.reads(), before, "an archived agent causes no memory read");
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/a.md").await.expect("read").content, "kept");
}

#[tokio::test]
async fn a_run_that_wrote_the_same_path_conflicts_at_its_commit() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    setup.write(3, 4, "/a.md", "start").await;
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    let scope = scope_of_inbox(3, 4);
    // The run reads the file and writes it through its workspace, as a run does.
    let path = MemoryPath::parse("/a.md").unwrap();
    let mut ws = MemoryWorkspace::new(setup.counting.clone(), scope, setup.caps);
    assert_eq!(ws.read(&path).await.expect("run read").as_deref(), Some("start"));
    ws.write(&path, "run text".to_owned()).await.expect("run write");
    // The owner saves.
    let seen = version_of(&ops, &owner, "/a.md").await;
    put(&ops, &owner, "/a.md", "owner text", Some(Expected::Version(seen))).await.expect("owner save");
    // The commit of the run uses the old version.
    let set = ws.take_changes();
    let store = PgMemoryStore::new(db.clone());
    let txn = db.begin().await.expect("begin");
    let result = store.apply_in(&txn, &set, &setup.caps).await;
    assert!(matches!(result, Err(MemoryApplyError::Conflict { .. })), "{result:?}");
    txn.rollback().await.expect("rollback");
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), "/a.md").await.expect("get").content, "owner text");
}

async fn s3_ops(db: &DatabaseConnection) -> (OperatorAdmin, Arc<dyn MemoryStore>) {
    let store: Arc<dyn MemoryStore> = Arc::new(S3MemoryStore::new(Arc::new(InMemory::new()), KeyPrefix::parse("mem").unwrap(), Duration::from_secs(10)));
    let ops = admin_over(db, store.clone(), MemoryCaps::default(), StubIam::unprovisioned().allowing(false), None);
    (ops, store)
}

#[tokio::test]
async fn the_s3_adapter_gives_the_same_answers() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let (ops, _store) = s3_ops(&db).await;
    let owner = oidc(4, &[u(1)]);
    put(&ops, &owner, PATH, "one", Some(Expected::Absent)).await.expect("create");
    assert_eq!(put(&ops, &owner, PATH, "again", Some(Expected::Absent)).await, Err(AdminError::MemoryConflict));
    let stale = version_of(&ops, &owner, PATH).await;
    put(&ops, &owner, PATH, "two", Some(Expected::Version(stale.clone()))).await.expect("update");
    assert_eq!(put(&ops, &owner, PATH, "three", Some(Expected::Version(stale.clone()))).await, Err(AdminError::MemoryConflict));
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), PATH, stale.as_str()).await, Err(AdminError::MemoryConflict));
    assert_eq!(ops.delete_memory(&owner, &inbox_id(2), "/missing.md", "v").await, Err(AdminError::MemoryConflict));
    // The directory rows.
    assert_eq!(
        put(&ops, &owner, "/notes", "x", Some(Expected::Absent)).await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathIsDirectory))
    );
    assert_eq!(
        put(&ops, &owner, "/notes/todo.md/y", "x", Some(Expected::Absent)).await,
        Err(AdminError::InvalidMemoryFile(FileRule::PathUnderFile))
    );
    assert_eq!(
        put(&ops, &owner, "/big.md", &"x".repeat(65_537), Some(Expected::Absent)).await,
        Err(AdminError::MemoryLimit(MemoryLimit::FileBytes))
    );
    let version = version_of(&ops, &owner, PATH).await;
    ops.delete_memory(&owner, &inbox_id(2), PATH, version.as_str()).await.expect("delete");
    assert_eq!(ops.get_memory(&owner, &inbox_id(2), PATH).await.map(|_| ()), Err(AdminError::NotFound));
}

/// An operator over a store that fails.
fn failing_ops(db: &DatabaseConnection, fail_reads: bool, apply: Option<MemoryApplyError>) -> OperatorAdmin {
    let store = Arc::new(Failing {
        inner: PgMemoryStore::new(db.clone()),
        fail_reads,
        apply,
    });
    admin_over(db, store, MemoryCaps::default(), StubIam::unprovisioned().allowing(false), None)
}

#[tokio::test]
async fn a_store_that_fails_gives_store_unavailable() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let owner = oidc(4, &[u(1)]);
    let paths = MemoryPath::parse(SECRET).unwrap();
    let cap = paigasus_agent_host_core::memory::CapError::File {
        path: paths.clone(),
        size: 9,
        limit: 1,
    };
    let applies = [
        MemoryApplyError::Store(SECRET.to_owned()),
        MemoryApplyError::Partial {
            applied: 1,
            failed_at: paths.clone(),
            cause: Box::new(MemoryApplyError::Store(SECRET.to_owned())),
        },
    ];
    for apply in applies {
        let ops = failing_ops(&db, false, Some(apply));
        assert_eq!(put(&ops, &owner, PATH, "x", Some(Expected::Absent)).await, Err(AdminError::StoreUnavailable));
        assert_eq!(ops.delete_memory(&owner, &inbox_id(2), PATH, "v").await, Err(AdminError::StoreUnavailable));
    }
    // A read that fails inside the check of a create.
    let ops = failing_ops(&db, true, None);
    assert_eq!(put(&ops, &owner, PATH, "x", Some(Expected::Absent)).await, Err(AdminError::StoreUnavailable));
    // A cap error, also inside a Partial, gives the limit and never its text.
    let ops = failing_ops(
        &db,
        false,
        Some(MemoryApplyError::Partial {
            applied: 0,
            failed_at: paths,
            cause: Box::new(MemoryApplyError::CapExceeded(cap)),
        }),
    );
    let err = put(&ops, &owner, PATH, "x", Some(Expected::Absent)).await.expect_err("limit");
    assert_eq!(err, AdminError::MemoryLimit(MemoryLimit::FileBytes));
    assert!(!format!("{err:?}").contains("secret"));
}

/// The INFO and ERROR lines of the host. The capture is at TRACE, so it also holds the lines of the
/// libraries (`sqlx::query` and others). The tests check all of them for the secrets, and count
/// only these lines.
fn host_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| (l.contains(" INFO ") || l.contains(" ERROR ")) && !l.contains("sqlx::")).collect()
}

#[tokio::test]
async fn a_write_logs_one_line_with_no_path_and_no_content() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    let secret_content = "TOPSECRET-CONTENT";
    // The success.
    let (logs, guard) = capture_logs();
    put(&ops, &owner, "/secret-dir/secret-file.md", secret_content, Some(Expected::Absent)).await.expect("create");
    let text = logs.text();
    drop(guard);
    let lines = host_lines(&text);
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("INFO") && lines[0].contains("PutMemoryFile"), "{text}");
    assert!(lines[0].contains(&owner.principal.as_prn().canonical()), "{text}");
    assert!(lines[0].contains(&inbox_id(2).as_prn().canonical()), "{text}");
    // The delete logs its own action.
    let version = version_of(&ops, &owner, "/secret-dir/secret-file.md").await;
    let (logs, guard) = capture_logs();
    ops.delete_memory(&owner, &inbox_id(2), "/secret-dir/secret-file.md", version.as_str()).await.expect("delete");
    let delete = logs.text();
    drop(guard);
    assert_eq!(host_lines(&delete).len(), 1, "{delete}");
    assert!(delete.contains("DeleteMemoryFile"), "{delete}");
    // A conflict, a limit, a bad path and a store failure.
    let (logs, guard) = capture_logs();
    assert_eq!(
        put(&ops, &owner, "/secret-dir/secret-file.md", secret_content, Some(Expected::Version(MemoryVersion::new("x")))).await,
        Err(AdminError::MemoryConflict)
    );
    assert_eq!(
        put(&ops, &owner, "/secret-dir/secret-file.md", &secret_content.repeat(10_000), Some(Expected::Absent)).await,
        Err(AdminError::MemoryLimit(MemoryLimit::FileBytes))
    );
    assert!(put(&ops, &owner, "/secret dir", secret_content, Some(Expected::Absent)).await.is_err());
    let failing = failing_ops(&db, false, Some(MemoryApplyError::Store(SECRET.to_owned())));
    assert_eq!(
        put(&failing, &owner, "/secret-dir/secret-file.md", secret_content, Some(Expected::Absent)).await,
        Err(AdminError::StoreUnavailable)
    );
    let partial = failing_ops(
        &db,
        false,
        Some(MemoryApplyError::Partial {
            applied: 1,
            failed_at: MemoryPath::parse(SECRET).unwrap(),
            cause: Box::new(MemoryApplyError::Store(SECRET.to_owned())),
        }),
    );
    assert_eq!(partial.delete_memory(&owner, &inbox_id(2), "/secret-dir/secret-file.md", "v").await, Err(AdminError::StoreUnavailable));
    let rest = logs.text();
    drop(guard);
    let rest_lines = host_lines(&rest);
    assert!(rest_lines.iter().all(|l| l.contains("ERROR") && l.contains("the memory store failed")), "{rest}");
    assert_eq!(rest_lines.len(), 2, "one ERROR line for each store failure: {rest}");
    for text in [&text, &delete, &rest] {
        for needle in ["secret", "SECRET", "TOPSECRET", "path.md", "/notes"] {
            assert!(!text.contains(needle), "{needle} in {text}");
        }
    }
}

type Series = std::collections::BTreeMap<(String, String), u64>;

fn edit_series(recorder: &DebuggingRecorder) -> Series {
    let mut out = Series::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let DebugValue::Counter(n) = value else { continue };
        if key.key().name() != names::AGENT_HOST_MEMORY_EDITS_TOTAL {
            continue;
        }
        let label = |name: &str| key.key().labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
        *out.entry((label("action"), label("result"))).or_default() += n;
    }
    out
}

#[tokio::test]
async fn each_write_counts_one_result() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_inbox(&db, u(1), u(2), u(3), u(4)).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    names::MemoryEditResult::prime_all();
    let setup = Setup::new(&db);
    let ops = setup.owner_ops(&db);
    let owner = oidc(4, &[u(1)]);
    // The refused callers count nothing.
    let stranger = oidc(7, &[u(1)]);
    let _ = put(&ops, &stranger, PATH, "x", Some(Expected::Absent)).await;
    let _ = put(&ops, &api_key(4), PATH, "x", Some(Expected::Absent)).await;
    let _ = setup.admin_ops(&db).delete_memory(&oidc(9, &[u(1)]), &inbox_id(2), PATH, "v").await;
    let _ = ops.delete_memory(&owner, &inbox_id(99), PATH, "v").await;
    assert!(edit_series(&recorder).values().all(|n| *n == 0), "a refused caller counts nothing");
    // One call for each result of an owner, and for each way to reach it.
    put(&ops, &owner, PATH, "one", Some(Expected::Absent)).await.expect("done"); // put done
    let _ = put(&ops, &owner, PATH, "two", Some(Expected::Absent)).await; // put conflict
    let _ = put(&ops, &owner, "bad path", "x", Some(Expected::Absent)).await; // put invalid
    let _ = put(&ops, &owner, PATH, &"x".repeat(65_537), Some(Expected::Absent)).await; // put limit
    let version = version_of(&ops, &owner, PATH).await;
    let _ = ops.delete_memory(&owner, &inbox_id(2), "/missing.md", "v").await; // delete conflict
    let _ = ops.delete_memory(&owner, &inbox_id(2), "bad path", "v").await; // delete invalid
    let _ = put(&ops, &owner, PATH, "x", None).await; // put invalid: no expectation
    let _ = put(&ops, &owner, PATH, "x", Some(Expected::Version(MemoryVersion::new("")))).await; // put invalid: empty version
    let _ = ops.delete_memory(&owner, &inbox_id(2), PATH, "").await; // delete invalid: empty version
    let _ = put(&failing_ops(&db, true, None), &owner, PATH, "x", Some(Expected::Absent)).await; // put error: a read fails
    let failing = failing_ops(&db, false, Some(MemoryApplyError::Store(SECRET.to_owned())));
    let _ = put(&failing, &owner, PATH, "x", Some(Expected::Absent)).await; // put error
    let _ = failing.delete_memory(&owner, &inbox_id(2), PATH, "v").await; // delete error
    ops.delete_memory(&owner, &inbox_id(2), PATH, version.as_str()).await.expect("delete done"); // delete done
    exec(&db, &format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", u(3))).await;
    let _ = put(&ops, &owner, PATH, "x", Some(Expected::Absent)).await; // put archived
    let _ = ops.delete_memory(&owner, &inbox_id(2), PATH, "v").await; // delete archived
    let got = edit_series(&recorder);
    let want: Series = [
        ("put", "done"),
        ("put", "conflict"),
        ("put", "invalid"),
        ("put", "limit"),
        ("put", "archived"),
        ("put", "error"),
        ("delete", "done"),
        ("delete", "conflict"),
        ("delete", "invalid"),
        ("delete", "archived"),
        ("delete", "error"),
    ]
    .into_iter()
    .map(|(a, r)| {
        (
            (a.to_owned(), r.to_owned()),
            match (a, r) {
                ("put", "invalid") => 3,
                ("put", "error") => 2,
                ("delete", "invalid") => 2,
                _ => 1,
            },
        )
    })
    .chain([(("delete".to_owned(), "limit".to_owned()), 0)])
    .collect();
    assert_eq!(got, want);
}
