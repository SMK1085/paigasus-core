// SPDX-License-Identifier: Apache-2.0

//! The span tree of one run (SMA-798 spec §7.3, R9): the real `RunWorker`, the real
//! `HelikonAgentRunner` and the real `PgRunCommitter` on Postgres, against the model simulator of
//! `support::cache_sim`. The spans go through the production pipeline with a capturing exporter
//! (`paigasus_telemetry::testing`).
//!
//! The capture is the default subscriber of the test thread. Each test runs on a current-thread
//! runtime, so every task of the run is on that thread.
#![cfg(feature = "test-model")]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::scheduler::{PgScheduler, SchedulerSettings};
use paigasus_agent_host::application::worker::run::LeaseEnd;
use paigasus_agent_host_core::context::{Compaction, PromptCache};
use paigasus_agent_host_core::ids::{AgentId, PrincipalId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::ports::{RunCommitter, Scheduler};
use paigasus_agent_host_core::run::{BackOff, CloseThread, CommitError, Committed, CompactionRecord, FlushRecord, GuardUpdate, RunRecord, ScreenOut, ScreenResult};
use paigasus_agent_host_core::timer::{BundledTzResolver, WALK_BOUND};
use paigasus_telemetry::testing::{Capture, FinishedSpan, capture, traces_config};
use paigasus_telemetry::{DEFAULT_ROOT_SPANS, INPUT_KEY, OUTPUT_KEY, SESSION_ID_KEY, USER_ID_KEY};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::json;
use support::cache_sim::{CallKind, CallRecord, Script, SimReply};
use support::soak::{BETWEEN_RUNS, Rig, RigOptions, SUMMARY_TEXT, event_text};
use uuid::Uuid;

const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
const ROOT_PARENT: &str = "0000000000000000";
/// The text of the first event. The content capture puts it into the input of the run.
const EVENT_TEXT: &str = "MARK-EVENT-TEXT the status of the warehouse";

/// What the model does in a run call.
#[derive(Clone, Copy)]
enum Model {
    /// The first turn calls `send_message`; the turn after the tool result answers `ok`.
    SendThenAnswer,
    /// Every call is a 422. The gateway adapter gives `Rejected`, and the run ends `transient`.
    Fails,
    /// Every run call answers `ok`.
    AnswersOk,
}

fn answers_a_tool_call(record: &CallRecord) -> bool {
    record.body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
}

fn script(model: Model) -> Script {
    std::sync::Arc::new(move |record: &CallRecord| {
        let reply = match (model, record.kind) {
            (Model::Fails, _) => SimReply::Error {
                status: 422,
                body: r#"{"type":"error","error":{"type":"invalid_request_error","message":"unprocessable"}}"#.to_owned(),
            },
            (Model::SendThenAnswer, CallKind::Run) if answers_a_tool_call(record) => SimReply::Text("ok".to_owned()),
            (Model::SendThenAnswer, CallKind::Run) => SimReply::ToolUse {
                id: "toolu_send_1".to_owned(),
                name: "send_message".to_owned(),
                input: json!({"body": "message 1"}),
            },
            (Model::AnswersOk, CallKind::Run) => SimReply::Text("ok".to_owned()),
            (Model::SendThenAnswer | Model::AnswersOk, _) => SimReply::Text("nothing".to_owned()),
        };
        async move { reply }.boxed()
    })
}

/// The exporters: `a` with content, `b` without. Both have the default root spans.
fn exporters() -> (Capture, tracing::subscriber::DefaultGuard) {
    capture(&traces_config(&[("a", &DEFAULT_ROOT_SPANS, true), ("b", &DEFAULT_ROOT_SPANS, false)]))
}

/// A rig whose agent has `memory` and `send_message`, and whose inbox principal has a webhook
/// channel. `None` when Docker is unavailable and the skip policy allows it.
async fn rig(model: Model) -> Option<Rig> {
    let rig = Rig::start(
        RigOptions {
            prompt_cache: PromptCache::FiveMinutes,
            compaction: Compaction::Off,
            verbatim_runs: 2,
        },
        |_| script(model),
    )
    .await?;
    rig.db
        .execute_unprepared(&format!("UPDATE agent SET tools = ARRAY['memory', 'send_message'] WHERE id = '{}'", rig.agent))
        .await
        .expect("give the agent send_message");
    support::outbox::insert_channel(&rig.db, rig.org, principal(&rig).await, "webhook", true).await;
    Some(rig)
}

async fn principal(rig: &Rig) -> Uuid {
    let row = rig
        .db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT principal_id FROM inbox WHERE id = '{}'", rig.inbox)))
        .await
        .expect("read the inbox")
        .expect("the inbox row");
    row.try_get("", "principal_id").expect("principal_id")
}

async fn run_id(rig: &Rig) -> Uuid {
    let row = rig
        .db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT id FROM run WHERE inbox_id = '{}'", rig.inbox)))
        .await
        .expect("read the run")
        .expect("one run row");
    row.try_get("", "id").expect("id")
}

/// One pending event on the thread of the rig, due now, with `envelope`.
async fn insert_event(rig: &Rig, envelope: serde_json::Value, attempts: i32) {
    rig.db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, thread_id, envelope, attempts, received_at, not_before) \
             VALUES ($1, $2, 'urn:test', $1::text, 'agents.x', $3, $4::text::jsonb, $5, now() - interval '1 second', now() - interval '1 second')",
            [Uuid::new_v4().into(), rig.inbox.into(), rig.thread.into(), envelope.to_string().into(), attempts.into()],
        ))
        .await
        .expect("insert the event");
}

/// The two events of the tree test: one with a valid `traceparent`, one with an invalid one.
async fn two_events(rig: &Rig) {
    insert_event(rig, json!({"data": EVENT_TEXT, "traceparent": TRACEPARENT}), 0).await;
    insert_event(rig, json!({"data": "the second event", "traceparent": "00-nonsense"}), 0).await;
}

fn one<'a>(spans: &'a [FinishedSpan], pred: impl Fn(&FinishedSpan) -> bool, what: &str) -> &'a FinishedSpan {
    let found: Vec<_> = spans.iter().filter(|s| pred(s)).collect();
    assert_eq!(found.len(), 1, "{what}: {:#?}", spans.iter().map(|s| &s.name).collect::<Vec<_>>());
    found[0]
}

fn named<'a>(spans: &'a [FinishedSpan], name: &str) -> &'a FinishedSpan {
    one(spans, |s| s.name == name, name)
}

fn child_of(child: &FinishedSpan, parent: &FinishedSpan) -> bool {
    child.parent_span_id == parent.span_id && child.trace_id == parent.trace_id
}

/// Every span in `spans` holds both Langfuse ids.
fn assert_ids<'a>(spans: impl IntoIterator<Item = &'a FinishedSpan>, user: &str, session: &str) {
    for span in spans {
        assert_eq!(span.attributes.get(USER_ID_KEY).map(String::as_str), Some(user), "the user id on {}: {span:?}", span.name);
        assert_eq!(span.attributes.get(SESSION_ID_KEY).map(String::as_str), Some(session), "the session id on {}: {span:?}", span.name);
    }
}

/// Every span of both exporters holds each Langfuse id exactly one time. A second write, for
/// example by the runner, adds a duplicate entry that `FinishedSpan` does not show.
fn assert_ids_written_once(cap: &Capture) {
    for exporter in ["a", "b"] {
        for key in [USER_ID_KEY, SESSION_ID_KEY] {
            let counts = cap.attribute_counts(exporter, key);
            assert!(!counts.is_empty(), "{exporter}: no span");
            for (name, count) in counts {
                assert_eq!(count, 1, "the entries of {key} on {name}, exporter {exporter}");
            }
        }
    }
}

/// `span` holds no Langfuse id.
fn assert_no_ids(span: &FinishedSpan) {
    assert!(!span.attributes.contains_key(USER_ID_KEY) && !span.attributes.contains_key(SESSION_ID_KEY), "{span:?}");
}

/// True when `span` is below `ancestor` in `spans`.
fn descends(spans: &[FinishedSpan], span: &FinishedSpan, ancestor: &FinishedSpan) -> bool {
    let by_id: BTreeMap<&str, &FinishedSpan> = spans.iter().map(|s| (s.span_id.as_str(), s)).collect();
    let mut current = span;
    while let Some(parent) = by_id.get(current.parent_span_id.as_str()) {
        if parent.span_id == ancestor.span_id {
            return true;
        }
        current = parent;
    }
    false
}

#[tokio::test]
async fn a_run_with_a_tool_call_and_a_message_exports_the_span_tree() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    two_events(&rig).await;
    let (end, _) = rig.serve_with_content(true).await;
    assert_eq!(end, LeaseEnd::Released);

    let spans = cap.spans("a");
    let root = named(&spans, "agent_host.run");
    assert_eq!(root.parent_span_id, ROOT_PARENT, "{root:?}");
    assert!(spans.iter().all(|s| s.trace_id == root.trace_id), "one trace: {spans:#?}");
    let invoke = one(&spans, |s| s.name.starts_with("invoke_agent ") && child_of(s, root), "invoke_agent under the root");
    let turns: Vec<_> = spans.iter().filter(|s| s.name == "agent.turn" && child_of(s, invoke)).collect();
    assert!(!turns.is_empty(), "agent.turn under invoke_agent: {spans:#?}");
    assert!(spans.iter().any(|s| s.name.starts_with("chat ") && descends(&spans, s, invoke)), "a chat span: {spans:#?}");
    assert!(spans.iter().any(|s| s.name == "execute_tool send_message" && descends(&spans, s, invoke)), "the tool span: {spans:#?}");
    let commit = one(&spans, |s| s.name == "agent_host.run.commit" && child_of(s, root), "the commit under the root");
    let attempt = one(&spans, |s| s.name == "agent_host.run.commit.attempt" && child_of(s, commit), "the attempt under the commit");
    assert_eq!(attempt.attributes["paigasus.commit.attempt"], "1");
    assert!(!attempt.status_error, "{attempt:?}");
    let write = one(&spans, |s| s.name == "agent_host.outbox.write" && child_of(s, attempt), "the outbox write under the attempt");
    assert_eq!(write.attributes["paigasus.outbox.message_count"], "1");

    let a = &root.attributes;
    a["paigasus.claim.duration_ms"].parse::<u64>().expect("the claim duration is a u64");
    assert_eq!(a["paigasus.run.id"], run_id(&rig).await.to_string());
    assert_eq!(a["paigasus.inbox.id"], rig.inbox.to_string());
    assert_eq!(a["paigasus.thread.id"], rig.thread.to_string());
    assert_eq!(a["paigasus.agent.id"], AgentId::new(rig.org, rig.agent).as_prn().canonical());
    assert_eq!(a["paigasus.run.event_count"], "2");
    assert_eq!(a["paigasus.run.class"], "completed");
    assert!(a.contains_key("paigasus.run.input_tokens") && a.contains_key("paigasus.run.output_tokens"), "{a:?}");
    assert!(!root.status_error, "{root:?}");
    assert_eq!(root.events.iter().filter(|e| e.name == "cloudevents.event").count(), 2, "{root:?}");
    assert_eq!(root.links.len(), 1, "{root:?}");
    assert_eq!(root.links[0].trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");

    let user = PrincipalId::from_uuid(principal(&rig).await).as_prn().canonical();
    let session = rig.thread.to_string();
    // `spans` is the whole run trace: the chat, the tool, the commit, the attempt and the write too.
    assert_ids(&spans, &user, &session);
    assert!(a[INPUT_KEY].contains(EVENT_TEXT), "{a:?}");
    assert!(a.contains_key(OUTPUT_KEY), "{a:?}");

    let b = cap.spans("b");
    let b_root = named(&b, "agent_host.run");
    assert!(!b_root.attributes.contains_key(INPUT_KEY) && !b_root.attributes.contains_key(OUTPUT_KEY), "{b_root:?}");
    // The ids are metadata, so they go to every exporter.
    assert_ids(&b, &user, &session);
    assert_ids_written_once(&cap);
    let mut names_a: Vec<_> = spans.iter().map(|s| s.name.clone()).collect();
    let mut names_b: Vec<_> = b.iter().map(|s| s.name.clone()).collect();
    names_a.sort();
    names_b.sort();
    assert_eq!(names_a, names_b);
}

#[tokio::test]
async fn an_empty_claim_opens_no_span() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    // An event at the attempt limit: the claim moves it to `dead` and returns no event.
    insert_event(&rig, json!({"data": "spent"}), 5).await;
    let (end, calls) = rig.serve().await;
    assert_eq!(end, LeaseEnd::NothingToClaim);
    assert!(calls.is_empty());
    let dead = support::scalar_i64(&rig.db, &format!("SELECT count(*) AS n FROM inbox_event WHERE inbox_id = '{}' AND status = 'dead'", rig.inbox)).await;
    assert_eq!(dead, 1, "the claim moved the event to dead");
    // Positive control: the same pipeline exports an allowed root of the host target.
    drop(tracing::info_span!(target: "paigasus_agent_host::test", "agent_host.run"));
    let spans = cap.spans("a");
    assert_eq!(spans.len(), 1, "only the control span: {spans:#?}");
}

#[tokio::test]
async fn the_run_status_follows_a_transient_class() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::Fails).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    insert_event(&rig, json!({"data": EVENT_TEXT}), 0).await;
    let (end, _) = rig.serve().await;
    assert_eq!(end, LeaseEnd::Released);
    let class = support::scalar_bool(
        &rig.db,
        &format!("SELECT count(*) = 1 AS v FROM run WHERE inbox_id = '{}' AND status = 'failed' AND error_class = 'transient'", rig.inbox),
    )
    .await;
    let rows = rig
        .db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT status, error_class FROM run WHERE inbox_id = '{}'", rig.inbox),
        ))
        .await
        .expect("read the runs");
    let rows: Vec<(String, Option<String>)> = rows.iter().map(|r| (r.try_get("", "status").expect("status"), r.try_get("", "error_class").expect("class"))).collect();
    assert!(class, "the run failed as transient: {rows:?}");
    let spans = cap.spans("a");
    let root = named(&spans, "agent_host.run");
    assert_eq!(root.attributes["paigasus.run.class"], "transient");
    assert!(root.status_error, "{root:?}");
    assert_eq!(root.status_description, "transient");
}

#[tokio::test]
async fn the_runner_sets_no_content_when_capture_is_off() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    insert_event(&rig, json!({"data": EVENT_TEXT}), 0).await;
    let (end, _) = rig.serve_with_content(false).await;
    assert_eq!(end, LeaseEnd::Released);
    let spans = cap.spans("a");
    let root = named(&spans, "agent_host.run");
    assert_eq!(root.attributes["paigasus.run.class"], "completed", "{root:?}");
    assert!(!root.attributes.contains_key(INPUT_KEY) && !root.attributes.contains_key(OUTPUT_KEY), "{root:?}");
}

#[tokio::test]
async fn a_lost_lease_at_the_commit_marks_the_attempt_and_the_run_as_errors() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::AnswersOk).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    insert_event(&rig, json!({"data": EVENT_TEXT}), 0).await;
    let expiring = Arc::new(ExpiresTheLease {
        inner: support::commit::committer(&rig.db),
        db: rig.db.clone(),
    });
    let (end, _) = rig.serve_with_committer(expiring).await;
    assert_eq!(end, LeaseEnd::Dropped);
    let spans = cap.spans("a");
    let root = named(&spans, "agent_host.run");
    let commit = one(&spans, |s| s.name == "agent_host.run.commit" && child_of(s, root), "the commit under the root");
    let attempt = one(&spans, |s| s.name == "agent_host.run.commit.attempt" && child_of(s, commit), "one attempt: a lost lease is not retried");
    assert!(attempt.status_error, "{attempt:?}");
    assert_eq!(attempt.status_description, "lease_lost");
    assert_eq!(root.attributes["paigasus.run.class"], "discarded");
    assert!(root.status_error, "{root:?}");
    assert_eq!(root.status_description, "discarded");
}

/// The real committer, but `commit` first expires the lease row. The keeper holds the mutex of the
/// handle during a committer call, so no heartbeat can see the expired row first: the commit fence
/// is the first reader.
struct ExpiresTheLease {
    inner: Arc<PgRunCommitter>,
    db: DatabaseConnection,
}

#[async_trait]
impl RunCommitter for ExpiresTheLease {
    async fn commit(&self, h: &mut LeaseHandle, r: RunRecord) -> Result<Committed, CommitError> {
        // One inbox per container, so every lease row is the lease of the rig.
        self.db
            .execute_unprepared("UPDATE inbox_lease SET expires_at = now() - interval '1 second'")
            .await
            .expect("expire the lease");
        self.inner.commit(h, r).await
    }

    async fn screen_out(&self, h: &mut LeaseHandle, s: ScreenOut) -> Result<ScreenResult, CommitError> {
        self.inner.screen_out(h, s).await
    }

    async fn back_off(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.inner.back_off(h, b).await
    }

    async fn host_fault(&self, h: &mut LeaseHandle, b: BackOff) -> Result<(), CommitError> {
        self.inner.host_fault(h, b).await
    }

    async fn release_after_shutdown(&self, h: LeaseHandle) -> Result<(), CommitError> {
        self.inner.release_after_shutdown(h).await
    }

    async fn commit_flush(&self, h: &mut LeaseHandle, r: FlushRecord) -> Result<(), CommitError> {
        self.inner.commit_flush(h, r).await
    }

    async fn commit_compaction(&self, h: &mut LeaseHandle, r: CompactionRecord) -> Result<(), CommitError> {
        self.inner.commit_compaction(h, r).await
    }

    async fn close_thread(&self, h: &mut LeaseHandle, r: CloseThread) -> Result<(), CommitError> {
        self.inner.close_thread(h, r).await
    }

    async fn update_compaction_guard(&self, h: &mut LeaseHandle, r: GuardUpdate) -> Result<u32, CommitError> {
        self.inner.update_compaction_guard(h, r).await
    }
}

/// A rig whose agent compacts by `rotate`. A run says `ok`, a flush says `nothing to save`. With
/// the soak values, run 9 is the first run over the threshold, so it compacts.
async fn compaction_rig() -> Option<Rig> {
    Rig::start(
        RigOptions {
            prompt_cache: PromptCache::FiveMinutes,
            compaction: Compaction::Rotate,
            verbatim_runs: 2,
        },
        |_| {
            Arc::new(|record: &CallRecord| {
                let reply = match record.kind {
                    CallKind::Run => SimReply::Text("ok".to_owned()),
                    CallKind::Flush => SimReply::Text("nothing to save".to_owned()),
                    CallKind::Summary => SimReply::Text(SUMMARY_TEXT.to_owned()),
                };
                async move { reply }.boxed()
            })
        },
    )
    .await
}

#[tokio::test]
async fn the_compaction_root_links_to_the_run() {
    let (cap, _guard) = exporters();
    let Some(rig) = compaction_rig().await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    let mut last = Vec::new();
    for n in 1..=9 {
        rig.event(rig.thread, &event_text(n)).await;
        let (end, calls) = rig.serve().await;
        assert_eq!(end, LeaseEnd::Released);
        rig.sim.advance(BETWEEN_RUNS);
        last = calls;
    }
    assert!(last.iter().any(|c| c.kind == CallKind::Flush), "run 9 compacts: {:?}", last.iter().map(|c| c.kind).collect::<Vec<_>>());

    let spans = cap.spans("a");
    let compaction = named(&spans, "agent_host.compaction");
    assert_eq!(compaction.parent_span_id, ROOT_PARENT, "{compaction:?}");
    let run = compaction.attributes["paigasus.run.id"].clone();
    assert_eq!(compaction.attributes["paigasus.thread.id"], rig.thread.to_string());
    let run_root = one(
        &spans,
        |s| s.name == "agent_host.run" && s.attributes.get("paigasus.run.id") == Some(&run),
        "the run root of the compacted run",
    );
    assert_ne!(run_root.trace_id, compaction.trace_id, "the compaction is its own trace");
    assert!(
        compaction.links.iter().any(|l| l.trace_id == run_root.trace_id && l.span_id == run_root.span_id),
        "a link to the run root: {compaction:?}"
    );
    assert!(
        spans.iter().any(|s| s.name.starts_with("invoke_agent ") && descends(&spans, s, compaction)),
        "the flush turn under the compaction: {spans:#?}"
    );
    assert!(
        spans.iter().any(|s| s.name.starts_with("chat ") && descends(&spans, s, compaction)),
        "a flush model call under the compaction: {spans:#?}"
    );
    let user = PrincipalId::from_uuid(principal(&rig).await).as_prn().canonical();
    assert_ids(spans.iter().filter(|s| s.trace_id == compaction.trace_id), &user, &rig.thread.to_string());
    // The compaction trace and the nine run traces.
    assert_ids_written_once(&cap);
    assert_eq!(spans.iter().filter(|s| s.name == "agent_host.compaction").count(), 1, "runs 1 to 8 open no compaction root");
}

fn scheduler(rig: &Rig) -> PgScheduler {
    PgScheduler::new(
        rig.db.clone(),
        Arc::new(BundledTzResolver::new()),
        SchedulerSettings {
            statement_timeout: Duration::from_secs(5),
            max_fire_attempts: 3,
            backoff_base: Duration::from_secs(60),
            walk_bound: WALK_BOUND,
        },
    )
}

/// One due `follow_up` timer on the inbox of the rig.
async fn due_timer(rig: &Rig) -> Uuid {
    let id = Uuid::new_v4();
    support::timer::insert_follow_up_row(&rig.db, rig.inbox, id, "agent", "date_trunc('second', now()) - interval '1 second'", "check").await;
    id
}

/// The envelope of the one timer event of the rig.
async fn timer_envelope(rig: &Rig) -> serde_json::Value {
    let events = support::timer::timer_events(&rig.db, rig.inbox).await;
    assert_eq!(events.len(), 1, "{events:?}");
    events.into_iter().next().expect("one event").envelope
}

#[tokio::test]
async fn the_fire_event_carries_the_traceparent_of_the_fire_span() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    let timer = due_timer(&rig).await;
    assert_eq!(scheduler(&rig).fire_due(1).await.expect("pass"), 1);
    let spans = cap.spans("a");
    let fire = named(&spans, "agent_host.timer.fire");
    assert_eq!(fire.parent_span_id, ROOT_PARENT, "{fire:?}");
    assert_eq!(fire.attributes["paigasus.timer.id"], timer.to_string());
    assert_eq!(fire.attributes["paigasus.inbox.id"], rig.inbox.to_string());
    assert_no_ids(fire);
    assert!(!fire.status_error, "{fire:?}");
    let envelope = timer_envelope(&rig).await;
    assert_eq!(envelope["traceparent"], format!("00-{}-{}-01", fire.trace_id, fire.span_id), "{envelope}");
}

#[tokio::test]
async fn an_unsampled_fire_writes_no_traceparent() {
    let cfg = paigasus_telemetry::TracesConfig {
        sample_ratio: 0.0,
        ..traces_config(&[("a", &DEFAULT_ROOT_SPANS, true)])
    };
    let (cap, _guard) = capture(&cfg);
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    due_timer(&rig).await;
    assert_eq!(scheduler(&rig).fire_due(1).await.expect("pass"), 1);
    let envelope = timer_envelope(&rig).await;
    assert!(envelope.get("traceparent").is_none(), "{envelope}");
    assert!(cap.spans("a").is_empty(), "nothing is sampled");
}

#[tokio::test]
async fn a_failed_fire_sets_the_error_status() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    let timer = due_timer(&rig).await;
    // The fire count update overflows: a permanent failure of the row (SQLSTATE 22003).
    rig.db
        .execute_unprepared(&format!("UPDATE timer SET fire_count = 9223372036854775807 WHERE id = '{timer}'"))
        .await
        .expect("set the fire count");
    assert_eq!(scheduler(&rig).fire_due(1).await.expect("pass"), 1);
    assert!(support::timer::timer_events(&rig.db, rig.inbox).await.is_empty(), "the insert rolled back");
    let spans = cap.spans("a");
    let fire = named(&spans, "agent_host.timer.fire");
    assert!(fire.status_error, "{fire:?}");
    assert_eq!(fire.status_description, "permanent");
}

#[tokio::test]
async fn a_pass_with_no_due_timer_opens_no_span() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    // A timer that is not due yet.
    support::timer::insert_follow_up_row(&rig.db, rig.inbox, Uuid::new_v4(), "agent", "date_trunc('second', now()) + interval '1 hour'", "later").await;
    assert_eq!(scheduler(&rig).fire_due(1).await.expect("pass"), 0);
    // Positive control: the same pipeline exports an allowed root of the host target.
    drop(tracing::info_span!(target: "paigasus_agent_host::test", "agent_host.timer.fire"));
    let spans = cap.spans("a");
    assert_eq!(spans.len(), 1, "only the control span: {spans:#?}");
}

#[tokio::test]
async fn the_fire_runs_inside_the_fire_span() {
    let (cap, _guard) = exporters();
    let Some(rig) = rig(Model::SendThenAnswer).await else {
        eprintln!("skipping trace_tree_pg: Docker unavailable");
        return;
    };
    due_timer(&rig).await;
    // An archived agent: the fire cancels the timer and logs a warning inside `fire_row`.
    rig.db
        .execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{}'", rig.agent))
        .await
        .expect("archive the agent");
    assert_eq!(scheduler(&rig).fire_due(1).await.expect("pass"), 1);
    let spans = cap.spans("a");
    let fire = named(&spans, "agent_host.timer.fire");
    assert!(
        fire.events.iter().any(|e| e.name.contains("the timer is cancelled")),
        "the warning of the fire is an event of the fire span: {fire:?}"
    );
}
