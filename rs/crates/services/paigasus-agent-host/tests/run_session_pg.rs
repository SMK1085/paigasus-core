// SPDX-License-Identifier: Apache-2.0

//! The session store and `PgRunSession` against a real Postgres (spec §6.6).
//!
//! The Helikon sessions testkit runs in two setups: `PgRunSession` as it is (the appends stay in
//! the buffer), and a write-through wrapper whose `append` calls `write_session` in its own
//! transaction under a per-thread advisory lock and reads back through a new `PgRunSession`.

mod support;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::helikon::session::{PgRunSession, UserTurns, to_session_row};
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::ports::{AgentRunner, CallCounter, FlushEnd, FlushSpec, RunEnd, RunLimits, RunSpec, UserTurn};
use paigasus_agent_host_core::agent::AgentDefinition;
use paigasus_agent_host_core::context::ContextPolicy;
use paigasus_agent_host_core::ids::{AgentId, ThreadId};
use paigasus_agent_host_core::memory::conformance::fresh_scope;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryWorkspace};
use paigasus_agent_host_core::ports::SessionReader;
use paigasus_agent_host_core::run::{RunUsage, SessionRow};
use paigasus_helikon::core::{ContentPart, ConversationSnapshot, FinishReason, Item, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest, SequenceId, Session, SessionError, SessionEvent};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, SqlErr, Statement, TransactionTrait};
use serde_json::json;
use support::inbox::migrated_postgres;
use support::session::{CutModel, Fixture, fixture};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn row(n: usize) -> SessionRow {
    SessionRow {
        kind: "user_message".into(),
        payload: json!({"type": "user_message", "content": [{"type": "text", "text": format!("m{n}")}], "ts": "2026-11-22T00:00:00Z"}),
    }
}

async fn sequences(db: &DatabaseConnection, thread: Uuid) -> Vec<i64> {
    let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, "SELECT sequence FROM session_event WHERE thread_id = $1 ORDER BY sequence", [thread.into()]);
    db.query_all_raw(stmt)
        .await
        .expect("read sequences")
        .iter()
        .map(|r| r.try_get::<i64>("", "sequence").expect("sequence"))
        .collect()
}

/// The second setup of spec §6.6: every `append` is its own committed `write_session`.
struct WriteThrough {
    db: DatabaseConnection,
    fx: Fixture,
}

impl WriteThrough {
    fn reader(&self) -> PgRunSession {
        PgRunSession::new(self.db.clone(), ThreadId::from_uuid(self.fx.thread), false)
    }
}

#[async_trait]
impl Session for WriteThrough {
    async fn append(&self, events: &[SessionEvent]) -> Result<(), SessionError> {
        let rows: Vec<SessionRow> = events.iter().map(to_session_row).collect::<Result<_, _>>().map_err(SessionError::backend)?;
        let txn = self.db.begin().await.map_err(SessionError::backend)?;
        let lock = Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))",
            [self.fx.thread.to_string().into()],
        );
        let written = async {
            txn.execute_raw(lock).await?;
            write_session(&txn, self.fx.inbox, self.fx.thread, self.fx.run, "N", &rows).await
        }
        .await;
        match written {
            Ok(_) => txn.commit().await.map_err(SessionError::backend),
            Err(e) => {
                txn.rollback().await.map_err(SessionError::backend)?;
                Err(SessionError::backend(e))
            }
        }
    }

    async fn events(&self, since: Option<SequenceId>) -> Result<Vec<SessionEvent>, SessionError> {
        self.reader().events(since).await
    }

    async fn snapshot(&self) -> Result<ConversationSnapshot, SessionError> {
        self.reader().snapshot().await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_testkit_passes_against_the_buffered_session() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    paigasus_helikon_sessions_testkit::run_all(|| {
        let db = db.clone();
        async move { Arc::new(PgRunSession::new(db, ThreadId::from_uuid(Uuid::new_v4()), true)) as Arc<dyn Session> }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_testkit_passes_against_the_write_through_session() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    paigasus_helikon_sessions_testkit::run_all(|| {
        let db = db.clone();
        async move {
            let fx = fixture(&db).await;
            Arc::new(WriteThrough { db, fx }) as Arc<dyn Session>
        }
    })
    .await;
}

#[tokio::test]
async fn write_session_numbers_from_the_last_sequence() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    for rows in [vec![row(0), row(1)], vec![row(2), row(3), row(4)]] {
        let txn = db.begin().await.expect("begin");
        let n = write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &rows).await.expect("write");
        assert_eq!(n, rows.len());
        txn.commit().await.expect("commit");
    }
    assert_eq!(sequences(&db, fx.thread).await, vec![0, 1, 2, 3, 4]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_writer_of_one_number_fails() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let first = db.begin().await.expect("begin first");
    write_session(&first, fx.inbox, fx.thread, fx.run, "N", &[row(0)]).await.expect("first write");

    // The second writer reads `next = 0` (the first row is not committed) and then waits on the
    // primary key of the first, uncommitted row.
    let second = db.begin().await.expect("begin second");
    let (inbox, thread, run) = (fx.inbox, fx.thread, fx.run);
    let writer = tokio::spawn(async move {
        let result = write_session(&second, inbox, thread, run, "N", &[row(1)]).await;
        second.rollback().await.expect("rollback second");
        result
    });
    wait_for_a_lock_waiter(&db).await;
    first.commit().await.expect("commit first");

    let err: DbErr = writer.await.expect("join").expect_err("the second writer must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))), "expected 23505, got {err:?}");
    assert_eq!(sequences(&db, fx.thread).await, vec![0]);
}

/// Wait until one backend waits on a lock: then the second writer has read `next` and waits on
/// the insert.
async fn wait_for_a_lock_waiter(db: &DatabaseConnection) {
    for _ in 0..500 {
        if support::scalar_bool(db, "SELECT count(*) > 0 AS v FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND datname = current_database()").await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the second writer never waited on a lock");
}

#[tokio::test]
async fn an_unreadable_row_is_a_session_error() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    db.execute_unprepared(&format!(
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) \
         VALUES ('{}', '{}', 0, '{}', 'from_the_future', '{{\"type\": \"from_the_future\"}}')",
        fx.inbox, fx.thread, fx.run
    ))
    .await
    .expect("insert row");
    let err = PgRunSession::new(db, ThreadId::from_uuid(fx.thread), false).events(None).await.unwrap_err();
    assert!(matches!(err, SessionError::Backend(_)), "{err:?}");
}

fn buffered(text: &str) -> SessionEvent {
    SessionEvent::UserMessage {
        content: vec![ContentPart::Text { text: text.into() }],
        ts: jiff::Timestamp::from_second(1_700_000_000).expect("ts"),
    }
}

fn texts(events: &[SessionEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| match e {
            SessionEvent::UserMessage { content, .. } => match content.first() {
                Some(ContentPart::Text { text }) => text.clone(),
                other => panic!("expected a text part, got {other:?}"),
            },
            other => panic!("expected a user message, got {other:?}"),
        })
        .collect()
}

/// The path of every run after the first on a thread: committed rows and a buffer together.
/// Positions start at 0 over the combined list and `since` is exclusive, so `SequenceId(1)` (the
/// last committed row) gives the two buffered events.
#[tokio::test]
async fn the_buffer_follows_the_committed_events() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &[row(0), row(1)]).await.expect("write");
    txn.commit().await.expect("commit");

    let session = PgRunSession::new(db, ThreadId::from_uuid(fx.thread), false);
    session.append(&[buffered("b0"), buffered("b1")]).await.expect("append");

    assert_eq!(texts(&session.events(None).await.expect("events")), ["m0", "m1", "b0", "b1"]);
    assert_eq!(texts(&session.events(Some(SequenceId(1))).await.expect("events since 1")), ["b0", "b1"]);
    assert_eq!(texts(&session.events(Some(SequenceId(2))).await.expect("events since 2")), ["b1"]);
    assert_eq!(session.snapshot().await.expect("snapshot").messages.len(), 4);

    assert_eq!(texts(&session.take_buffer()), ["b0", "b1"]);
    assert_eq!(texts(&session.events(None).await.expect("events after take")), ["m0", "m1"]);
}

/// `history_len` counts the projected items and reads the committed events once: the session
/// keeps that read, so a row that a later transaction commits is not seen by the same session.
#[tokio::test]
async fn history_len_counts_the_projected_rows_and_reads_once() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &[row(0), row(1)]).await.expect("write");
    txn.commit().await.expect("commit");

    let session = PgRunSession::new(db.clone(), ThreadId::from_uuid(fx.thread), false);
    assert_eq!(session.history_len().await.expect("history_len"), 2);

    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &[row(2)]).await.expect("write third");
    txn.commit().await.expect("commit third");

    assert_eq!(session.history_len().await.expect("history_len again"), 2, "the read is kept");
    assert_eq!(session.snapshot().await.expect("snapshot").messages.len(), 2, "snapshot reuses the read");
    assert_eq!(texts(&session.events(None).await.expect("events")), ["m0", "m1"], "events reuse the read");

    let fresh = PgRunSession::new(db, ThreadId::from_uuid(fx.thread), false);
    assert_eq!(fresh.history_len().await.expect("history_len, new session"), 3);
    assert_eq!(texts(&fresh.events(None).await.expect("events, new session")), ["m0", "m1", "m2"]);
}

/// The memo changes nothing that the session returns: the same events in the same order with
/// the same bytes, before and after the first read, and the buffer still follows the committed events.
#[tokio::test]
async fn the_memo_returns_the_same_events_on_every_call() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &[row(0), row(1)]).await.expect("write");
    txn.commit().await.expect("commit");

    let session = PgRunSession::new(db, ThreadId::from_uuid(fx.thread), false);
    session.append(&[buffered("b0")]).await.expect("append");
    let bytes = |events: &[SessionEvent]| serde_json::to_vec(events).expect("serialize");
    let first = bytes(&session.events(None).await.expect("first read"));
    assert_eq!(session.history_len().await.expect("history_len"), 2);
    let second = bytes(&session.events(None).await.expect("second read"));
    assert_eq!(first, second, "a repeated read gives the same bytes");
    assert_eq!(texts(&session.events(None).await.expect("events")), ["m0", "m1", "b0"]);

    // The memo holds the committed events only: an append after the first read is still seen.
    session.append(&[buffered("b1")]).await.expect("append after the first read");
    assert_eq!(texts(&session.events(None).await.expect("events after the append")), ["m0", "m1", "b0", "b1"]);
    assert_eq!(session.history_len().await.expect("history_len after the append"), 2, "the buffer is not history");
}

/// An agent with the `memory` tool and the scripted model.
fn scripted_agent() -> AgentDefinition {
    AgentDefinition {
        id: AgentId::new(Uuid::new_v4(), Uuid::new_v4()),
        name: "worker".to_owned(),
        model_id: "scripted".to_owned(),
        instructions: "Use the memory tool.".to_owned(),
        tool_names: vec!["memory".to_owned()],
        context: ContextPolicy::default(),
    }
}

/// A runner whose registry holds `model` as `scripted`.
fn runner(db: &DatabaseConnection, model: ScriptedModel) -> HelikonAgentRunner {
    let mut models = ModelRegistry::default();
    models.register("scripted", SharedModel::new(model));
    HelikonAgentRunner::new(db.clone(), Arc::new(models), support::permissions::test_policy())
}

/// A run spec on `thread` with a fresh workspace. It also returns the workspace.
fn run_spec(db: &DatabaseConnection, thread: Uuid, fresh_thread: bool, memory: Option<&str>) -> (RunSpec, Arc<tokio::sync::Mutex<MemoryWorkspace>>) {
    let store = Arc::new(PgMemoryStore::new(db.clone()));
    let workspace = Arc::new(tokio::sync::Mutex::new(MemoryWorkspace::new(store, fresh_scope(), MemoryCaps::default())));
    let spec = RunSpec {
        defer: std::sync::Arc::new(paigasus_agent_host::adapters::approvals::gate::RunDeferGate::none()),
        resume: None,
        sandbox: None,
        outbox: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::outbox::workspace::OutboxWorkspace::closed())),
        timers: std::sync::Arc::new(tokio::sync::Mutex::new(paigasus_agent_host_core::timer::TimerWorkspace::closed())),
        agent: scripted_agent(),
        run: support::permissions::any_run(),
        principal: support::permissions::any_principal(),
        calls: CallCounter::default(),
        thread: ThreadId::from_uuid(thread),
        fresh_thread,
        turn: UserTurn {
            memory: memory.map(str::to_owned),
            events: "<event-N n=\"0\">{}</event-N>".to_owned(),
        },
        workspace: workspace.clone(),
        cancel: CancellationToken::new(),
        limits: RunLimits {
            max_turns: 16,
            timeout: Duration::from_secs(60),
        },
    };
    (spec, workspace)
}

/// The number of text parts of a stored `user_message` row.
fn text_parts(row: &SessionRow) -> usize {
    row.payload["content"].as_array().expect("content").iter().filter(|p| p["type"] == "text").count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scripted_run_returns_its_session_with_the_memory_part() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let model = ScriptedModel::new(vec![vec![(
        "c1".into(),
        "memory".into(),
        json!({"command": "create", "path": "/memories/tasks/t1.md", "file_text": "step 1 done"}),
    )]]);
    let (spec, workspace) = run_spec(&db, Uuid::new_v4(), true, Some("<memory-N>notes</memory-N>"));
    let out = runner(&db, model).run(spec).await;

    match &out.end {
        RunEnd::Completed { output, .. } => assert_eq!(output, "done"),
        other => panic!("expected a completed run, got {other:?}"),
    }
    let first = out.session.first().expect("the session holds the user turn");
    assert_eq!(first.kind, "user_message");
    // `write_session` removes the memory part only at the write (spec §6.4).
    assert_eq!(text_parts(first), 2, "{:?}", first.payload);
    assert!(out.session.iter().any(|r| r.kind == "tool_called"), "the memory call is in the session: {:?}", out.session);
    assert_eq!(workspace.lock().await.take_changes().changes.len(), 1, "the memory create is buffered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_without_memory_text_has_one_user_text_part() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = runner(&db, ScriptedModel::new(vec![])).run(spec).await;
    assert!(matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    assert_eq!(text_parts(out.session.first().expect("the user turn")), 1);
}

/// Review Focus 5 (F13): Helikon reports a failed session read as `RunError::Other`, so an
/// unreadable committed row ends the run as transient, before the model loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_read_error_is_transient() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    db.execute_unprepared(&format!(
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) \
         VALUES ('{}', '{}', 0, '{}', 'from_the_future', '{{\"type\": \"from_the_future\"}}')",
        fx.inbox, fx.thread, fx.run
    ))
    .await
    .expect("insert row");
    let (spec, _workspace) = run_spec(&db, fx.thread, false, None);
    let out = runner(&db, ScriptedModel::new(vec![])).run(spec).await;
    match &out.end {
        RunEnd::Transient { error, retry_after: None } => assert!(error.contains("from_the_future"), "the read error is the cause: {error}"),
        other => panic!("expected a transient end, got {other:?}"),
    }
    assert!(out.session.is_empty(), "{:?}", out.session);
}

/// A run that reaches `max_turns` is deterministic and returns no session rows: only a full
/// commit writes the session (spec §6.7).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_max_turns_end_is_deterministic_with_no_session_rows() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let view = || vec![("c".to_owned(), "memory".to_owned(), json!({"command": "view", "path": "/memories"}))];
    let (mut spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    spec.limits.max_turns = 1;
    let out = runner(&db, ScriptedModel::new(vec![view(), view()])).run(spec).await;
    assert!(matches!(out.end, RunEnd::Deterministic { close_thread: false, .. }), "{:?}", out.end);
    assert!(out.session.is_empty(), "{:?}", out.session);
}

/// The ends of a cut model turn, through the real runner. The error text shows that the run reached
/// the variant that the case names. A stream with tool calls and no `Finish` event is a link fault
/// (transient). A turn that the model ended with a bad reason is deterministic and does not close
/// the thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_model_turn_has_the_class_of_its_finish_reason() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let malformed = || FinishReason::MalformedOutput("malformed_tool_use".to_owned());
    // (the case, the model, deterministic, a part of the error text)
    let cases = [
        (
            "no finish",
            CutModel::in_a_tool_call(None),
            false,
            "the model stream ended with no finish reason, so the tool calls were not run",
        ),
        (
            "length",
            CutModel::in_a_tool_call(Some(FinishReason::Length)),
            true,
            "the model turn ended with Length, so the tool calls were not run",
        ),
        (
            "content filter",
            CutModel::in_a_tool_call(Some(FinishReason::ContentFilter)),
            true,
            "the model turn ended with ContentFilter, so the tool calls were not run",
        ),
        (
            "malformed output with a call",
            CutModel::in_a_tool_call(Some(malformed())),
            true,
            "the model turn ended with MalformedOutput(\"malformed_tool_use\"), so the tool calls were not run",
        ),
        (
            "malformed output with no call",
            CutModel::in_the_text(malformed()),
            true,
            "the model turn ended with MalformedOutput(\"malformed_tool_use\") and held no complete tool call",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, model, deterministic, text) in cases {
        let mut models = ModelRegistry::default();
        models.register("scripted", SharedModel::new(model));
        let (spec, workspace) = run_spec(&db, Uuid::new_v4(), true, None);
        let out = HelikonAgentRunner::new(db.clone(), Arc::new(models), support::permissions::test_policy()).run(spec).await;
        let (error, is_deterministic) = match &out.end {
            RunEnd::Transient { error, retry_after: None } => (error.as_str(), false),
            RunEnd::Deterministic { error, close_thread: false } => (error.as_str(), true),
            other => panic!("{name}: {other:?}"),
        };
        assert!(error.contains(text), "{name}: {error}");
        assert!(out.session.is_empty(), "{name}: {:?}", out.session);
        assert_eq!(workspace.lock().await.take_changes().changes.len(), 1, "{name}: the first turn ran its memory create");
        // Collected, so that one run shows every case that has the wrong class.
        if is_deterministic != deterministic {
            wrong.push((name, out.end));
        }
    }
    assert!(wrong.is_empty(), "wrong class: {wrong:?}");
}

#[tokio::test]
async fn an_unregistered_model_is_transient() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = HelikonAgentRunner::new(db.clone(), Arc::new(ModelRegistry::default()), support::permissions::test_policy())
        .run(spec)
        .await;
    assert_eq!(
        out.end,
        RunEnd::Transient {
            error: "the model of the agent is not registered".to_owned(),
            retry_after: None
        }
    );
    assert!(out.session.is_empty());
}

/// SMA-986 C13: while the live catalog has no list (IAM was down at boot), a run on an
/// unregistered model is transient with the reason `model-registry-unavailable`. After the first
/// list, an unregistered model gives the old text again.
#[tokio::test]
async fn an_unregistered_model_before_the_first_list_is_model_registry_unavailable() {
    use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
    use support::stub_iam::{StubIam, catalog_gateway};

    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(ModelRegistry::default());
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).with_catalog(Uuid::new_v4(), Vec::new()));
    let catalog = Arc::new(ModelCatalog::new(iam, Arc::clone(&registry), &catalog_gateway(dir.path())).unwrap());
    let runner = HelikonAgentRunner::new(db.clone(), Arc::clone(&registry), support::permissions::test_policy()).with_catalog(Arc::clone(&catalog));

    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = runner.run(spec).await;
    assert_eq!(
        out.end,
        RunEnd::Transient {
            error: "model-registry-unavailable".to_owned(),
            retry_after: None
        }
    );

    catalog.refresh_once().await.unwrap();
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = runner.run(spec).await;
    assert_eq!(
        out.end,
        RunEnd::Transient {
            error: "the model of the agent is not registered".to_owned(),
            retry_after: None
        }
    );
}

/// SMA-986 C13: with the catalog, an agent outside the host org does not run, even on a model
/// that the host serves. The run ends as for an unknown model, so it never spends the host org's
/// key.
#[tokio::test]
async fn an_agent_outside_the_host_org_does_not_run() {
    use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
    use support::stub_iam::{StubIam, catalog_gateway};

    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let mut registry = ModelRegistry::default();
    registry.register(spec.agent.model_id.clone(), SharedModel::new(ScriptedModel::new(vec![])));
    let registry = Arc::new(registry);
    let host_org = Uuid::new_v4();
    assert_ne!(spec.agent.id.org(), host_org);
    let iam = Arc::new(StubIam::api_key(Uuid::from_u128(0x10)).with_catalog(host_org, Vec::new()));
    let catalog = Arc::new(ModelCatalog::new(iam, Arc::clone(&registry), &catalog_gateway(dir.path())).unwrap());
    catalog.refresh_once().await.unwrap();
    let out = HelikonAgentRunner::new(db.clone(), registry, support::permissions::test_policy()).with_catalog(catalog).run(spec).await;
    assert_eq!(
        out.end,
        RunEnd::Transient {
            error: "the model of the agent is not registered".to_owned(),
            retry_after: None
        }
    );
    assert!(out.session.is_empty(), "the agent did not run");
}

/// The counter value and the histogram samples of the overhead families, from one snapshot.
fn overhead_metrics(recorder: &DebuggingRecorder) -> (Option<u64>, Vec<f64>) {
    let (mut breaches, mut samples) = (None, Vec::new());
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        match (key.key().name(), value) {
            ("agent_host_overhead_budget_breaches_total", DebugValue::Counter(n)) => breaches = Some(n),
            ("agent_host_run_overhead_tokens", DebugValue::Histogram(values)) => samples = values.into_iter().map(|v| v.into_inner()).collect(),
            _ => {}
        }
    }
    (breaches, samples)
}

/// The runner records the overhead of every run, and counts a breach of the budget. The default
/// current-thread runtime keeps the whole run on the thread of the local recorder.
#[tokio::test]
async fn a_run_records_its_overhead_and_counts_a_breach() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let runner = runner(&db, ScriptedModel::new(vec![]));

    // The default budget is far above this overhead: one sample, no breach.
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, Some("<memory-N>notes</memory-N>"));
    assert!(matches!(runner.run(spec).await.end, RunEnd::Completed { .. }));
    let (breaches, samples) = overhead_metrics(&recorder);
    assert_eq!(breaches, None);
    assert_eq!(samples.len(), 1);
    // 20 characters of instructions (5) and 26 of memory text (7), and the tool definition.
    assert!(samples[0] > 12.0, "{samples:?}");

    // A budget of 1 token is below it: the same sample, and one breach.
    let (mut spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, Some("<memory-N>notes</memory-N>"));
    spec.agent.context.overhead_budget_tokens = 1;
    assert!(matches!(runner.run(spec).await.end, RunEnd::Completed { .. }));
    let (breaches, samples) = overhead_metrics(&recorder);
    assert_eq!(breaches, Some(1));
    // A snapshot drains the histogram, so this is the sample of the second run only.
    assert_eq!(samples.len(), 1);
}

/// A model that reports one `Usage` snapshot and ends the turn, or that fails the call.
struct UsageModel {
    fail: bool,
}

#[async_trait]
impl Model for UsageModel {
    async fn invoke(&self, _request: ModelRequest, _cancel: paigasus_helikon::core::CancellationToken) -> Result<futures::stream::BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        if self.fail {
            return Err(ModelError::Other(anyhow::anyhow!("the gateway failed")));
        }
        let events = vec![
            ModelEvent::Usage {
                input_tokens: 1000,
                output_tokens: 50,
                cached_input_tokens: Some(600),
                cache_creation_input_tokens: Some(300),
                reasoning_tokens: None,
            },
            ModelEvent::TokenDelta { text: "done".to_owned() },
            ModelEvent::Finish { reason: FinishReason::Stop },
        ];
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}

/// The token counters by `name{labels}`, from one snapshot.
fn token_counters(recorder: &DebuggingRecorder) -> std::collections::HashMap<String, u64> {
    let mut out = std::collections::HashMap::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        if let (name @ ("agent_host_input_tokens_total" | "agent_host_output_tokens_total"), DebugValue::Counter(n)) = (key.key().name(), value) {
            let mut labels: Vec<String> = key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect();
            labels.sort();
            out.insert(format!("{name}{{{}}}", labels.join(",")), n);
        }
    }
    out
}

fn usage_runner(db: &DatabaseConnection, fail: bool) -> HelikonAgentRunner {
    let mut models = ModelRegistry::default();
    models.register("scripted", SharedModel::new(UsageModel { fail }));
    HelikonAgentRunner::new(db.clone(), Arc::new(models), support::permissions::test_policy())
}

/// A completed run adds its usage to the token counters, split by kind. The default current-thread
/// runtime keeps the whole run on the thread of the local recorder.
#[tokio::test]
async fn a_completed_run_records_its_token_usage() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = usage_runner(&db, false).run(spec).await;
    let RunEnd::Completed { usage, .. } = &out.end else {
        panic!("{:?}", out.end);
    };
    let expected = RunUsage {
        input_tokens: 1000,
        output_tokens: 50,
        cached_input_tokens: 600,
        cache_creation_input_tokens: 300,
        reasoning_tokens: 0,
    };
    assert_eq!(out.usage, Some(expected));
    assert_eq!(Some(*usage), out.usage);
    let counters = token_counters(&recorder);
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=uncached,phase=run}"), Some(&100));
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=cache_read,phase=run}"), Some(&600));
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=cache_write,phase=run}"), Some(&300));
    assert_eq!(counters.get("agent_host_output_tokens_total{phase=run}"), Some(&50));
}

/// A run that fails before any call reports usage records no usage: the counters stay empty and
/// `out.usage` is `None`.
#[tokio::test]
async fn a_run_whose_calls_report_no_usage_records_none() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = usage_runner(&db, true).run(spec).await;
    assert!(!matches!(out.end, RunEnd::Completed { .. }), "{:?}", out.end);
    let counters = token_counters(&recorder);
    assert!(counters.values().all(|n| *n == 0), "{counters:?}");
    assert_eq!(out.usage, None);
}

/// How the second call of `TwoCallModel` ends.
#[derive(Clone, Copy)]
enum Second {
    TransportError,
    Hang,
}

/// A model with two calls. Call 1 reports usage A, asks for one `memory` call and ends with
/// `ToolCalls`. Call 2 reports usage B, then fails or hangs.
struct TwoCallModel {
    second: Second,
    calls: std::sync::atomic::AtomicUsize,
}

impl TwoCallModel {
    fn new(second: Second) -> Self {
        Self {
            second,
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Model for TwoCallModel {
    async fn invoke(&self, _request: ModelRequest, _cancel: paigasus_helikon::core::CancellationToken) -> Result<futures::stream::BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            let events = vec![
                ModelEvent::Usage {
                    input_tokens: 1000,
                    output_tokens: 40,
                    cached_input_tokens: Some(600),
                    cache_creation_input_tokens: Some(300),
                    reasoning_tokens: None,
                },
                ModelEvent::ToolCallDelta {
                    call_id: "c1".to_owned(),
                    name: Some("memory".to_owned()),
                    args_delta: json!({"command": "view", "path": "/memories"}).to_string(),
                },
                ModelEvent::Finish { reason: FinishReason::ToolCalls },
            ];
            return Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))));
        }
        let usage = ModelEvent::Usage {
            input_tokens: 2000,
            output_tokens: 7,
            cached_input_tokens: Some(1500),
            cache_creation_input_tokens: Some(0),
            reasoning_tokens: None,
        };
        let head = futures::stream::iter(vec![Ok(usage)]);
        match self.second {
            Second::TransportError => Ok(Box::pin(head.chain(futures::stream::iter(vec![Err(ModelError::Transport("cut".to_owned()))])))),
            Second::Hang => Ok(Box::pin(head.chain(futures::stream::pending()))),
        }
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}

fn two_call_runner(db: &DatabaseConnection, second: Second) -> HelikonAgentRunner {
    let mut models = ModelRegistry::default();
    models.register("scripted", SharedModel::new(TwoCallModel::new(second)));
    HelikonAgentRunner::new(db.clone(), Arc::new(models), support::permissions::test_policy())
}

/// A flush spec built from a run spec.
fn flush_spec(run: RunSpec, workspace: Arc<tokio::sync::Mutex<MemoryWorkspace>>) -> FlushSpec {
    FlushSpec {
        agent: run.agent,
        run: run.run,
        principal: run.principal,
        calls: run.calls,
        thread: run.thread,
        turn: run.turn,
        workspace,
        cancel: run.cancel,
        limits: run.limits,
    }
}

/// The counters of the two calls A and B in `phase`: uncached 600, cache read 2100, cache write
/// 300 and output 47.
fn assert_two_call_counters(counters: &std::collections::HashMap<String, u64>, phase: &str) {
    assert_eq!(counters.get(&format!("agent_host_input_tokens_total{{kind=uncached,phase={phase}}}")), Some(&600), "{counters:?}");
    assert_eq!(counters.get(&format!("agent_host_input_tokens_total{{kind=cache_read,phase={phase}}}")), Some(&2100), "{counters:?}");
    assert_eq!(counters.get(&format!("agent_host_input_tokens_total{{kind=cache_write,phase={phase}}}")), Some(&300), "{counters:?}");
    assert_eq!(counters.get(&format!("agent_host_output_tokens_total{{phase={phase}}}")), Some(&47), "{counters:?}");
}

/// A run that fails in its second call counts both calls (SMA-905 D4).
#[tokio::test]
async fn a_failed_run_records_the_usage_of_its_calls() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let out = two_call_runner(&db, Second::TransportError).run(spec).await;
    assert!(matches!(out.end, RunEnd::HostFault { .. }), "{:?}", out.end);
    assert_two_call_counters(&token_counters(&recorder), "run");
    assert_eq!(
        out.usage,
        Some(RunUsage {
            input_tokens: 3000,
            output_tokens: 47,
            cached_input_tokens: 2100,
            cache_creation_input_tokens: 300,
            reasoning_tokens: 0,
        })
    );
}

/// A run that times out while call 2 hangs counts the snapshot that call 2 sent before.
#[tokio::test]
async fn a_timed_out_run_records_the_snapshot_it_saw() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (mut spec, _workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    // The deadline covers the whole run: call 1, the memory tool call and its database work, then
    // call 2. It must be long enough for that work under load, and finite, because call 2 hangs.
    spec.limits.timeout = Duration::from_secs(2);
    let out = two_call_runner(&db, Second::Hang).run(spec).await;
    assert!(matches!(out.end, RunEnd::Deterministic { .. }), "{:?}", out.end);
    assert_two_call_counters(&token_counters(&recorder), "run");
    assert!(out.usage.is_some());
}

/// A flush that fails counts the usage of its calls, in the `flush` phase only.
#[tokio::test]
async fn a_failed_flush_records_the_usage_of_its_calls() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (run, workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let end = two_call_runner(&db, Second::TransportError).flush(flush_spec(run, workspace)).await;
    assert!(matches!(end, FlushEnd::Failed { .. }), "{end:?}");
    let counters = token_counters(&recorder);
    assert_two_call_counters(&counters, "flush");
    assert!(counters.keys().all(|k| !k.contains("phase=run")), "{counters:?}");
}

/// A flush that finishes counts its usage.
#[tokio::test]
async fn a_finished_flush_records_its_usage() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (run, workspace) = run_spec(&db, Uuid::new_v4(), true, None);
    let end = usage_runner(&db, false).flush(flush_spec(run, workspace)).await;
    assert_eq!(end, FlushEnd::Done);
    let counters = token_counters(&recorder);
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=uncached,phase=flush}"), Some(&100));
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=cache_read,phase=flush}"), Some(&600));
    assert_eq!(counters.get("agent_host_input_tokens_total{kind=cache_write,phase=flush}"), Some(&300));
    assert_eq!(counters.get("agent_host_output_tokens_total{phase=flush}"), Some(&50));
}

// ---- Compaction: the read path and the projection of a compacted row (SMA-884 Task 6) ----

/// Write `m0..m{n-1}` as the rows 0..n of the fixture thread.
async fn write_plain(db: &DatabaseConnection, fx: &Fixture, n: usize) {
    let rows: Vec<SessionRow> = (0..n).map(row).collect();
    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &rows).await.expect("write rows");
    txn.commit().await.expect("commit rows");
}

/// Append a `compacted` row with `summary` that covers through `covers`. Return its sequence.
async fn write_compacted(db: &DatabaseConnection, fx: &Fixture, summary: &str, covers: i64) -> i64 {
    let payload = json!({"type": "compacted", "summary": summary, "original_count": covers + 1, "ts": "2026-11-22T00:00:00Z"});
    let next = sequences(db, fx.thread).await.last().map_or(0, |s| s + 1);
    let stmt = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload, covers_through_sequence) VALUES ($1, $2, $3, $4, 'compacted', $5::jsonb, $6)",
        [fx.inbox.into(), fx.thread.into(), next.into(), fx.run.into(), payload.to_string().into(), covers.into()],
    );
    db.execute_raw(stmt).await.expect("insert the compacted row");
    next
}

fn item_texts(snapshot: &ConversationSnapshot) -> Vec<String> {
    snapshot
        .messages
        .iter()
        .map(|i| match i {
            Item::UserMessage { content } => match content.first() {
                Some(ContentPart::Text { text }) => text.clone(),
                other => panic!("expected a text part, got {other:?}"),
            },
            other => panic!("expected a user item, got {other:?}"),
        })
        .collect()
}

fn session_of(db: &DatabaseConnection, fx: &Fixture) -> PgRunSession {
    PgRunSession::new(db.clone(), ThreadId::from_uuid(fx.thread), false)
}

#[tokio::test]
async fn a_thread_without_a_summary_reads_every_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 4).await;
    let snapshot = session_of(&db, &fx).snapshot().await.expect("snapshot");
    assert_eq!(item_texts(&snapshot), ["m0", "m1", "m2", "m3"]);
}

#[tokio::test]
async fn the_summary_is_the_first_item_although_its_sequence_is_last() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    assert_eq!(write_compacted(&db, &fx, "SUMMARY-S1", 3).await, 6);
    let snapshot = session_of(&db, &fx).snapshot().await.expect("snapshot");
    assert_eq!(item_texts(&snapshot), ["SUMMARY-S1", "m4", "m5"]);
    assert!(!snapshot.messages.iter().any(|i| matches!(i, Item::System { .. })), "no system item: {:?}", snapshot.messages);
}

#[tokio::test]
async fn rows_covered_by_the_summary_are_not_read() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    write_compacted(&db, &fx, "S1", 3).await;
    let events = session_of(&db, &fx).events(None).await.expect("events");
    let all = texts(&events[1..]);
    for covered in ["m0", "m1", "m2", "m3"] {
        assert!(!all.iter().any(|t| t == covered), "{covered} was read");
    }
}

#[tokio::test]
async fn only_the_latest_summary_is_used() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    write_compacted(&db, &fx, "FIRST-SUMMARY", 3).await;
    write_compacted(&db, &fx, "SECOND-SUMMARY", 5).await;
    let snapshot = session_of(&db, &fx).snapshot().await.expect("snapshot");
    assert_eq!(item_texts(&snapshot), ["SECOND-SUMMARY"]);
}

#[tokio::test]
async fn two_snapshots_give_byte_identical_summary_items() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    write_compacted(&db, &fx, "S1", 3).await;
    let (a, b) = (session_of(&db, &fx), session_of(&db, &fx));
    // Two runs with two different nonces: each adds its own user turn to the buffer.
    a.append(&[buffered("<event-NONCE-A>x</event-NONCE-A>")]).await.expect("append a");
    b.append(&[buffered("<event-NONCE-B>x</event-NONCE-B>")]).await.expect("append b");
    let (sa, sb) = (a.snapshot().await.expect("snapshot a"), b.snapshot().await.expect("snapshot b"));
    assert_eq!(serde_json::to_vec(&sa.messages[0]).expect("a"), serde_json::to_vec(&sb.messages[0]).expect("b"));
    assert_ne!(item_texts(&sa), item_texts(&sb));
}

#[tokio::test]
async fn history_len_counts_the_summary_item() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    write_compacted(&db, &fx, "S1", 3).await;
    // The summary and the rows 4 and 5 are 3 items.
    assert_eq!(session_of(&db, &fx).history_len().await.expect("history_len"), 3);
}

/// SMA-793 T15-7 and T15-8: the first user turn is the first user message that the model reads
/// (the summary after a compaction), and the count leaves out the summary message. A message with
/// a memory part gives its last text part, the events.
#[tokio::test]
async fn user_turns_read_the_summary_first_and_do_not_count_it() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let fresh = PgRunSession::new(db.clone(), ThreadId::from_uuid(fx.thread), true);
    assert_eq!(fresh.user_turns().await.expect("user_turns"), UserTurns { first: None, latest: None, count: 0 });

    write_plain(&db, &fx, 6).await;
    assert_eq!(
        session_of(&db, &fx).user_turns().await.expect("user_turns"),
        UserTurns {
            first: Some("m0".to_owned()),
            latest: Some("m5".to_owned()),
            count: 6
        }
    );

    write_compacted(&db, &fx, "S1", 3).await;
    // The summary, then the rows 4 and 5.
    assert_eq!(
        session_of(&db, &fx).user_turns().await.expect("user_turns"),
        UserTurns {
            first: Some("S1".to_owned()),
            latest: Some("m5".to_owned()),
            count: 2
        }
    );
}

#[tokio::test]
async fn the_first_user_turn_is_the_events_part_of_a_run_message() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let rows = vec![SessionRow {
        kind: "user_message".into(),
        payload: json!({"type": "user_message", "content": [{"type": "text", "text": "<memory-N>notes</memory-N>"}, {"type": "text", "text": "the events"}], "ts": "2026-11-22T00:00:00Z"}),
    }];
    let txn = db.begin().await.expect("begin");
    write_session(&txn, fx.inbox, fx.thread, fx.run, "N", &rows).await.expect("write rows");
    txn.commit().await.expect("commit rows");
    assert_eq!(
        session_of(&db, &fx).user_turns().await.expect("user_turns"),
        UserTurns {
            first: Some("the events".to_owned()),
            latest: Some("the events".to_owned()),
            count: 1
        }
    );
}

#[tokio::test]
async fn a_bounded_session_reads_up_to_the_cut() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    let bounded = PgRunSession::bounded(db.clone(), ThreadId::from_uuid(fx.thread), 3);
    assert_eq!(item_texts(&bounded.snapshot().await.expect("snapshot")), ["m0", "m1", "m2", "m3"]);
}

#[tokio::test]
async fn a_bounded_session_of_a_second_compaction_uses_the_earlier_summary() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    write_compacted(&db, &fx, "S1", 3).await;
    let thread = || ThreadId::from_uuid(fx.thread);
    let bounded = PgRunSession::bounded(db.clone(), thread(), 5);
    assert_eq!(item_texts(&bounded.snapshot().await.expect("snapshot")), ["S1", "m4", "m5"]);

    write_compacted(&db, &fx, "S2", 5).await;
    let bounded = PgRunSession::bounded(db.clone(), thread(), 4);
    assert_eq!(item_texts(&bounded.snapshot().await.expect("snapshot")), ["S1", "m4"]);
    assert_eq!(item_texts(&session_of(&db, &fx).snapshot().await.expect("snapshot")), ["S2"]);
}

#[tokio::test]
async fn the_reader_returns_the_guard_and_the_tail() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    write_plain(&db, &fx, 6).await;
    let seq = write_compacted(&db, &fx, "S1", 3).await;
    db.execute_unprepared(&format!(
        "UPDATE thread SET compaction_failures = 2, compacted_at_tokens = 7000, open_deferral = true WHERE id = '{}'",
        fx.thread
    ))
    .await
    .expect("set the guard columns");
    let reader = PgSessionReader { db: db.clone() };
    let thread = ThreadId::from_uuid(fx.thread);
    let guard = reader.read_guard(&thread).await.expect("guard");
    assert_eq!((guard.failures, guard.compacted_at_tokens, guard.open_deferral, guard.closed), (2, Some(7000), true, false));
    let tail = reader.read_tail(&thread).await.expect("tail");
    let summary = tail.summary.expect("a summary");
    assert_eq!((summary.sequence, summary.row.kind.as_str()), (seq, "compacted"));
    assert_eq!(tail.covers_through, Some(3));
    assert_eq!(tail.rows.iter().map(|r| r.sequence).collect::<Vec<_>>(), [4, 5]);
}

/// Hold `LOCK TABLE session_event IN ACCESS EXCLUSIVE MODE` in an open transaction on a second
/// connection. A read of the session then waits until the transaction ends.
async fn lock_session_event(db: &DatabaseConnection) -> sea_orm::DatabaseTransaction {
    let txn = db.begin().await.expect("begin the lock");
    txn.execute_unprepared("LOCK TABLE session_event IN ACCESS EXCLUSIVE MODE").await.expect("lock session_event");
    txn
}

/// F6: the session read before the run waits on a lock. A cancel of the run token (a shutdown or
/// a lost lease) ends the run as `Cancelled` at once, with no session rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_a_locked_session_read_ends_the_run() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let lock = lock_session_event(&db).await;
    let (spec, _workspace) = run_spec(&db, fx.thread, false, None);
    let cancel = spec.cancel.clone();
    let agent_runner = runner(&db, ScriptedModel::new(vec![]));
    let run = tokio::spawn(async move { agent_runner.run(spec).await });
    wait_for_a_lock_waiter(&db).await;
    cancel.cancel();
    let out = tokio::time::timeout(Duration::from_secs(2), run)
        .await
        .expect("the run ends within 2 s of the cancel")
        .expect("join the run");
    assert!(matches!(out.end, RunEnd::Cancelled), "{:?}", out.end);
    assert!(out.session.is_empty(), "{:?}", out.session);
    lock.rollback().await.expect("end the lock");
}

/// F6: the same for the session read before a flush turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_a_locked_session_read_ends_the_flush() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping run_session_pg: Docker unavailable");
        return;
    };
    let fx = fixture(&db).await;
    let lock = lock_session_event(&db).await;
    let (run, workspace) = run_spec(&db, fx.thread, false, None);
    let spec = FlushSpec {
        agent: run.agent,
        run: run.run,
        principal: run.principal,
        calls: run.calls,
        thread: run.thread,
        turn: run.turn,
        workspace,
        cancel: run.cancel,
        limits: run.limits,
    };
    let cancel = spec.cancel.clone();
    let agent_runner = runner(&db, ScriptedModel::new(vec![]));
    let flush = tokio::spawn(async move { agent_runner.flush(spec).await });
    wait_for_a_lock_waiter(&db).await;
    cancel.cancel();
    let end = tokio::time::timeout(Duration::from_secs(2), flush)
        .await
        .expect("the flush ends within 2 s of the cancel")
        .expect("join the flush");
    assert_eq!(end, FlushEnd::Cancelled);
    lock.rollback().await.expect("end the lock");
}
