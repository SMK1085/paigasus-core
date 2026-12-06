// SPDX-License-Identifier: Apache-2.0

//! The fenced flush, compaction, close and guard writes against a real Postgres (SMA-884).

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::fault::{FaultPoint, FaultStage};
use paigasus_agent_host_core::ids::{InboxId, RunId, ThreadId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::{Expected, MemoryCaps, MemoryChange, MemoryChangeSet, MemoryCommitSet, MemoryPath, MemoryScope};
use paigasus_agent_host_core::ports::{LeaseRepository, MemoryApplyError, MemoryStore, RunCommitter};
use paigasus_agent_host_core::run::{CloseThread, CommitError, CompactionRecord, FlushRecord, GuardUpdate, GuardWrite, LeaseToken, SessionRow};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::json;
use support::commit::{completed_record, scope_of};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{expire, insert_pending_event, insert_thread, snapshot};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const ORG: u128 = 1;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const PRINCIPAL: u128 = 4;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// A fault point that counts how often the committer reaches `BeforeCommit`.
struct CountingFault(AtomicUsize);

#[async_trait]
impl FaultPoint for CountingFault {
    async fn reach(&self, stage: FaultStage) {
        if stage == FaultStage::BeforeCommit {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The run, the token and the thread of the finished claim.
struct Ids {
    run: RunId,
    token: LeaseToken,
    thread: ThreadId,
}

/// One test: a migrated database, one inbox, a claimed run that the run commit finished (two
/// session rows, sequences 0 and 1), and a committer.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    handle: LeaseHandle,
    ids: Ids,
    committer: Arc<PgRunCommitter>,
    faults: Arc<CountingFault>,
}

async fn setup() -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(u(ORG), u(INBOX)), "w1", TTL).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    let faults = Arc::new(CountingFault(AtomicUsize::new(0)));
    let committer = Arc::new(PgRunCommitter::new(
        db.clone(),
        MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())),
        MemoryCaps::default(),
        faults.clone(),
    ));
    let mut record = completed_record(&claim, scope());
    record.session = (0..2)
        .map(|n| SessionRow {
            kind: "assistant_message".into(),
            payload: json!({"type": "assistant_message", "content": [{"type": "text", "text": format!("m{n}")}]}),
        })
        .collect();
    committer.commit_record(&mut handle, record).await.expect("run commit");
    let thread = ThreadId::from_uuid(Uuid::parse_str(&text(&db, "SELECT thread_id::text AS s FROM run").await).expect("thread uuid"));
    Some(Setup {
        _node: node,
        db,
        handle,
        ids: Ids {
            run: claim.run.clone(),
            token: claim.lease_token,
            thread,
        },
        committer,
        faults,
    })
}

fn scope() -> MemoryScope {
    scope_of(u(ORG), u(AGENT), u(PRINCIPAL))
}

fn path(p: &str) -> MemoryPath {
    MemoryPath::parse(p).expect("path")
}

fn put(p: &str, expected: Expected) -> MemoryCommitSet {
    let mut cs = MemoryChangeSet::new();
    cs.record(MemoryChange::Put {
        path: path(p),
        content: "note".into(),
        expected,
    });
    MemoryCommitSet::new(scope(), cs)
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn n(db: &DatabaseConnection, sql: &str) -> i64 {
    support::scalar_i64(db, sql).await
}

async fn text(db: &DatabaseConnection, sql: &str) -> String {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<String>("", "s")
        .expect("text column named s")
}

fn flush(s: &Ids, memory: MemoryCommitSet) -> FlushRecord {
    FlushRecord {
        run: s.run.clone(),
        token: s.token,
        thread: s.thread,
        memory,
    }
}

fn compaction(s: &Ids, covers_through: i64) -> CompactionRecord {
    CompactionRecord {
        run: s.run.clone(),
        token: s.token,
        thread: s.thread,
        summary: SessionRow {
            kind: "compacted".into(),
            payload: json!({"type": "compacted", "summary": "the summary"}),
        },
        covers_through,
        context_tokens: 4200,
    }
}

fn close(s: &Ids) -> CloseThread {
    CloseThread {
        run: s.run.clone(),
        token: s.token,
        thread: s.thread,
    }
}

fn guard(s: &Ids, write: GuardWrite) -> GuardUpdate {
    GuardUpdate {
        run: s.run.clone(),
        token: s.token,
        thread: s.thread,
        write,
    }
}

/// Every table that a compaction write can touch, as one text.
async fn state(s: &Setup) -> String {
    let mut out = snapshot(&s.db, u(INBOX)).await;
    out.push_str(&text(&s.db, "SELECT coalesce(string_agg(row_to_json(x)::text, '|' ORDER BY sequence), '') AS s FROM session_event x").await);
    out.push_str(
        &text(
            &s.db,
            "SELECT coalesce(string_agg(row_to_json(x)::text, '|' ORDER BY row_to_json(x)::text), '') AS s FROM memory_file x",
        )
        .await,
    );
    out
}

/// Run each of the four writes, the thread close last, and return their results.
async fn all_four(s: &mut Setup) -> [Result<(), CommitError>; 4] {
    let a = s.committer.commit_flush(&mut s.handle, flush(&s.ids, put("/memories/a.md", Expected::Absent))).await;
    let b = s.committer.commit_compaction(&mut s.handle, compaction(&s.ids, 1)).await;
    let c = s.committer.update_compaction_guard(&mut s.handle, guard(&s.ids, GuardWrite::Failed)).await.map(|_| ());
    let d = s.committer.close_thread(&mut s.handle, close(&s.ids)).await;
    [a, b, c, d]
}

#[tokio::test]
async fn commit_flush_writes_the_memory_changes() {
    let Some(mut s) = setup().await else { return };
    s.committer.commit_flush(&mut s.handle, flush(&s.ids, put("/memories/a.md", Expected::Absent))).await.expect("flush");
    let store = PgMemoryStore::new(s.db.clone());
    assert!(store.get(&scope(), &path("/memories/a.md")).await.expect("get").is_some());
    // An empty set writes nothing and succeeds.
    let empty = MemoryCommitSet::new(scope(), MemoryChangeSet::new());
    s.committer.commit_flush(&mut s.handle, flush(&s.ids, empty)).await.expect("empty flush");
    assert!(!s.handle.is_poisoned());
}

#[tokio::test]
async fn commit_flush_with_a_version_conflict_is_memory_rejected() {
    let Some(mut s) = setup().await else { return };
    s.committer.commit_flush(&mut s.handle, flush(&s.ids, put("/memories/a.md", Expected::Absent))).await.expect("seed");
    let before = state(&s).await;
    let res = s.committer.commit_flush(&mut s.handle, flush(&s.ids, put("/memories/a.md", Expected::Absent))).await;
    assert!(matches!(res, Err(CommitError::MemoryRejected(MemoryApplyError::Conflict { .. }))), "{res:?}");
    assert_eq!(state(&s).await, before);
    assert!(!s.handle.is_poisoned());
}

#[tokio::test]
async fn commit_compaction_writes_the_row_and_sets_the_guard() {
    let Some(mut s) = setup().await else { return };
    let thread = s.ids.thread.uuid();
    exec(&s.db, &format!("UPDATE thread SET compaction_failures = 2 WHERE id = '{thread}'")).await;
    s.committer.commit_compaction(&mut s.handle, compaction(&s.ids, 1)).await.expect("compaction");
    let run = s.ids.run.uuid();
    assert_eq!(
        text(
            &s.db,
            &format!(
                "SELECT kind || '|' || run_id::text || '|' || inbox_id::text || '|' || covers_through_sequence::text || '|' || sequence::text || '|' || (payload->>'summary') AS s \
                 FROM session_event WHERE thread_id = '{thread}' AND kind = 'compacted'"
            )
        )
        .await,
        format!("compacted|{run}|{}|1|2|the summary", u(INBOX))
    );
    assert_eq!(n(&s.db, &format!("SELECT compacted_at_tokens::bigint AS n FROM thread WHERE id = '{thread}'")).await, 4200);
    assert_eq!(n(&s.db, &format!("SELECT compaction_failures::bigint AS n FROM thread WHERE id = '{thread}'")).await, 0);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM session_event").await, 3);
}

#[tokio::test]
async fn commit_compaction_with_an_older_cut_is_not_compactable() {
    let Some(mut s) = setup().await else { return };
    s.committer.commit_compaction(&mut s.handle, compaction(&s.ids, 1)).await.expect("first");
    let before = state(&s).await;
    for cut in [0, 1] {
        let res = s.committer.commit_compaction(&mut s.handle, compaction(&s.ids, cut)).await;
        assert_eq!(res, Err(CommitError::NotCompactable), "cut {cut}");
    }
    assert_eq!(state(&s).await, before);
    assert!(!s.handle.is_poisoned());
}

#[tokio::test]
async fn close_thread_closes_only_that_thread() {
    let Some(mut s) = setup().await else { return };
    insert_thread(&s.db, u(INBOX), u(99)).await;
    s.committer.close_thread(&mut s.handle, close(&s.ids)).await.expect("close");
    let thread = s.ids.thread.uuid();
    assert!(support::scalar_bool(&s.db, &format!("SELECT closed AS v FROM thread WHERE id = '{thread}'")).await);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM thread WHERE closed").await, 1);
}

#[tokio::test]
async fn the_guard_counts_failures_and_clears_the_mark() {
    let Some(mut s) = setup().await else { return };
    let thread = s.ids.thread.uuid();
    exec(&s.db, &format!("UPDATE thread SET compacted_at_tokens = 500 WHERE id = '{thread}'")).await;
    assert_eq!(s.committer.update_compaction_guard(&mut s.handle, guard(&s.ids, GuardWrite::Failed)).await, Ok(1));
    assert_eq!(s.committer.update_compaction_guard(&mut s.handle, guard(&s.ids, GuardWrite::Failed)).await, Ok(2));
    assert_eq!(n(&s.db, &format!("SELECT compacted_at_tokens::bigint AS n FROM thread WHERE id = '{thread}'")).await, 500);
    assert_eq!(s.committer.update_compaction_guard(&mut s.handle, guard(&s.ids, GuardWrite::ClearMark)).await, Ok(2));
    assert!(support::scalar_bool(&s.db, &format!("SELECT compacted_at_tokens IS NULL AS v FROM thread WHERE id = '{thread}'")).await);
    assert_eq!(n(&s.db, &format!("SELECT compaction_failures::bigint AS n FROM thread WHERE id = '{thread}'")).await, 2);
}

#[tokio::test]
async fn a_stale_token_writes_nothing() {
    let Some(mut s) = setup().await else { return };
    // The lease expires and a new claim of another worker rotates the token.
    expire(&s.db, u(INBOX)).await;
    let store = PgLeaseStore::new(s.db.clone(), HB_TIMEOUT);
    let newer = store.acquire(&InboxId::new(u(ORG), u(INBOX)), "w2", TTL).await.expect("acquire").expect("some");
    assert_ne!(newer.token(), s.handle.token());
    let before = state(&s).await;
    for res in all_four(&mut s).await {
        assert_eq!(res, Err(CommitError::LeaseLost));
    }
    // A record with a token that is not the token of the handle gets no store call either.
    let mut r = close(&s.ids);
    r.token = newer.token();
    assert_eq!(s.committer.close_thread(&mut s.handle, r).await, Err(CommitError::LeaseLost));
    assert_eq!(state(&s).await, before);
}

#[tokio::test]
async fn an_expired_lease_writes_nothing() {
    let Some(mut s) = setup().await else { return };
    expire(&s.db, u(INBOX)).await;
    let before = state(&s).await;
    for res in all_four(&mut s).await {
        assert_eq!(res, Err(CommitError::LeaseLost));
    }
    assert_eq!(state(&s).await, before);
}

#[tokio::test]
async fn an_open_deferral_writes_nothing() {
    let Some(mut s) = setup().await else { return };
    exec(&s.db, "UPDATE thread SET open_deferral = true").await;
    let before = state(&s).await;
    for res in all_four(&mut s).await {
        assert_eq!(res, Err(CommitError::NotCompactable));
    }
    assert_eq!(state(&s).await, before);
    assert!(!s.handle.is_poisoned());
}

#[tokio::test]
async fn a_closed_thread_writes_nothing() {
    let Some(mut s) = setup().await else { return };
    exec(&s.db, "UPDATE thread SET closed = true").await;
    let before = state(&s).await;
    for res in all_four(&mut s).await {
        assert_eq!(res, Err(CommitError::NotCompactable));
    }
    assert_eq!(state(&s).await, before);
}

#[tokio::test]
async fn a_failed_commit_poisons_the_handle() {
    let Some(mut s) = setup().await else { return };
    exec(
        &s.db,
        "CREATE FUNCTION refuse_row() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused at commit'; END $$",
    )
    .await;
    exec(
        &s.db,
        "CREATE CONSTRAINT TRIGGER refuse_row AFTER INSERT ON session_event DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION refuse_row()",
    )
    .await;
    let res = s.committer.commit_compaction(&mut s.handle, compaction(&s.ids, 1)).await;
    assert_eq!(res, Err(CommitError::OutcomeUnknown));
    assert!(s.handle.is_poisoned());
    exec(&s.db, "DROP TRIGGER refuse_row ON session_event").await;
    // The poisoned handle sends no SQL.
    for res in all_four(&mut s).await {
        assert_eq!(res, Err(CommitError::LeaseLost));
    }
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM session_event WHERE kind = 'compacted'").await, 0);
}

#[tokio::test]
async fn every_write_reaches_the_before_commit_fault_point() {
    let Some(mut s) = setup().await else { return };
    for res in all_four(&mut s).await {
        res.expect("write");
    }
    assert_eq!(s.faults.0.load(Ordering::SeqCst), 4 + 1, "four writes and the run commit of the setup");
}
