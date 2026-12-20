// SPDX-License-Identifier: Apache-2.0

//! The memory reads of the operator API against a real database (SMA-799 PR 3, Task 3): the list,
//! one file, the access order and `run_active`.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::agents::AdminError;
use paigasus_agent_host::application::auth::{Caller, CallerKind, MANAGE_AGENTS_ACTION};
use paigasus_agent_host::application::operator::{Access, AccessRule, OperatorAdmin, OperatorMemory, OperatorStore};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::memory::{Expected, MemoryCaps, MemoryCommitSet, MemoryDir, MemoryPath, MemoryScope, checked_put};
use paigasus_agent_host_core::ports::{MemoryApplyError, MemoryEntry, MemoryFile, MemoryStore, MemoryStoreError, MemoryUsage};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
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
