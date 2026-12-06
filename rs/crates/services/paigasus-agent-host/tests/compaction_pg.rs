// SPDX-License-Identifier: Apache-2.0

//! The rotate, guard and tool-pair tests of compaction through the real worker (SMA-884, Task 13).
//! They use the rig of the soak (`support/soak.rs`): the real `RunWorker` with the Postgres
//! adapters, the real Anthropic provider and the prompt cache simulator as the model.
//!
//! The default test values of the soak apply (see `compaction_soak_pg.rs`): a run adds about 560
//! tokens, `compact_at_tokens = 8990`, `verbatim_runs = 2`. Run 9 is then the first run over the
//! threshold (its context is 9195 tokens), and the first run after a compaction has a context of
//! 5984 tokens when its event has 2000 characters. A test that needs another size says so.
//!
//! `the_flush_refuses_a_tool_that_is_not_memory` is not written here (R25, P15). `build_agent` maps
//! only the `memory` tool, so no agent of this rig can give the flush a second tool. Task 8 tests
//! the refusal at the runner level (`RefusedTool` with a fake inner tool).

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_agent_host::adapters::persistence::session_store::write_session;
use paigasus_agent_host::application::worker::run::LeaseEnd;
use paigasus_agent_host_core::context::{Compaction, PromptCache};
use paigasus_agent_host_core::run::SessionRow;
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::{Value, json};
use support::cache_sim::{CallKind, CallRecord, Script, SimReply};
use support::fake_gateway::PROMPT_TOO_LONG;
use support::lease::expire;
use support::soak::{BETWEEN_RUNS, COMPACT_AT_TOKENS, FACT, FACT_RUN, NOTES_STORE_PATH, NOTES_TOOL_PATH, Rig, RigOptions, SUMMARY_TEXT, event_marker, event_text};
use support::{scalar_bool, scalar_i64};
use uuid::Uuid;

/// What the script answers to a summary call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Summary {
    Ok,
    /// HTTP 500.
    ServerError,
    /// HTTP 400 with "prompt is too long" (the context window of the model is full).
    TooLong,
    /// Expire the lease of the inbox by SQL during the call, then answer.
    ExpireLease,
}

type Knob = Arc<Mutex<Summary>>;

fn set(knob: &Knob, value: Summary) {
    *knob.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = value;
}

/// True when the last message of a request holds a `tool_result` block.
fn answers_a_tool_call(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
}

/// The script of the soak, with a knob for the summary call. A run says `ok`. A flush writes the
/// fact to memory when its request holds the event of [`FACT_RUN`], then says `saved`.
fn script(db: &DatabaseConnection, inbox: Arc<Mutex<Option<Uuid>>>, knob: Knob) -> Script {
    let db = db.clone();
    Arc::new(move |record: &CallRecord| {
        let kind = record.kind;
        let raw = String::from_utf8_lossy(&record.raw).into_owned();
        let tool_answer = answers_a_tool_call(&record.body);
        let db = db.clone();
        let inbox = inbox.clone();
        let summary = *knob.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        async move {
            match kind {
                CallKind::Run => SimReply::Text("ok".to_owned()),
                CallKind::Flush if tool_answer => SimReply::Text("saved".to_owned()),
                CallKind::Flush if raw.contains(&event_marker(FACT_RUN)) => SimReply::ToolUse {
                    id: "toolu_flush_fact".to_owned(),
                    name: "memory".to_owned(),
                    input: json!({"command": "create", "path": NOTES_TOOL_PATH, "file_text": FACT}),
                },
                CallKind::Flush => SimReply::Text("nothing to save".to_owned()),
                CallKind::Summary => match summary {
                    Summary::Ok => SimReply::Text(SUMMARY_TEXT.to_owned()),
                    Summary::ServerError => SimReply::Error {
                        status: 500,
                        body: r#"{"type":"error","error":{"type":"api_error","message":"internal error"}}"#.to_owned(),
                    },
                    Summary::TooLong => SimReply::Error {
                        status: 400,
                        body: PROMPT_TOO_LONG.to_owned(),
                    },
                    Summary::ExpireLease => {
                        let inbox = inbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner).expect("the inbox is set");
                        expire(&db, inbox).await;
                        SimReply::Text(SUMMARY_TEXT.to_owned())
                    }
                },
            }
        }
        .boxed()
    })
}

/// A rig with the script above, and its knob.
async fn rig(compaction: Compaction) -> Option<(Rig, Knob)> {
    let knob: Knob = Arc::new(Mutex::new(Summary::Ok));
    let inbox_cell = Arc::new(Mutex::new(None));
    let rig = Rig::start(
        RigOptions {
            prompt_cache: PromptCache::FiveMinutes,
            compaction,
            verbatim_runs: 2,
        },
        |db| script(db, inbox_cell.clone(), knob.clone()),
    )
    .await?;
    *inbox_cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rig.inbox);
    Some((rig, knob))
}

/// The `agent_host_compactions_total` counters, by `(policy, outcome)`. A snapshot of the recorder
/// drains its counters, so this adds each snapshot to a running total.
struct Counts {
    snapshotter: Snapshotter,
    total: BTreeMap<(String, String), u64>,
}

impl Counts {
    fn new(recorder: &DebuggingRecorder) -> Self {
        Self {
            snapshotter: recorder.snapshotter(),
            total: BTreeMap::new(),
        }
    }

    fn refresh(&mut self) {
        for (key, _, _, value) in self.snapshotter.snapshot().into_vec() {
            let DebugValue::Counter(n) = value else { continue };
            if key.key().name() != names::AGENT_HOST_COMPACTIONS_TOTAL {
                continue;
            }
            let label = |name: &str| key.key().labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
            *self.total.entry((label("policy"), label("outcome"))).or_default() += n;
        }
    }

    fn get(&mut self, policy: &str, outcome: &str) -> u64 {
        self.refresh();
        self.total.get(&(policy.to_owned(), outcome.to_owned())).copied().unwrap_or(0)
    }

    /// The sum of every series.
    fn all(&mut self) -> u64 {
        self.refresh();
        self.total.values().sum()
    }
}

/// An event text of `chars` characters: the marker of run `n`, then filler.
fn sized_event(n: u32, chars: usize) -> String {
    let mut text = event_marker(n);
    text.push_str(" status:");
    let mut i = 0usize;
    while text.len() < chars {
        text.push_str(&format!(" item-{i:03} is fine"));
        i += 1;
    }
    text.truncate(chars);
    text
}

/// Serve one run on `thread` with an event of `text`, and wait the simulated time between runs.
async fn run_with(rig: &Rig, thread: Uuid, text: &str) -> Vec<CallRecord> {
    rig.event(thread, text).await;
    let (end, calls) = rig.serve().await;
    assert_eq!(end, LeaseEnd::Released, "the worker serves the run and releases the lease");
    rig.sim.advance(BETWEEN_RUNS);
    calls
}

/// Serve the runs `from..=to` with the soak events.
async fn runs(rig: &Rig, thread: Uuid, from: u32, to: u32) -> Vec<Vec<CallRecord>> {
    let mut out = Vec::new();
    for n in from..=to {
        out.push(run_with(rig, thread, &event_text(n)).await);
    }
    out
}

fn kinds(calls: &[CallRecord]) -> Vec<CallKind> {
    calls.iter().map(|c| c.kind).collect()
}

/// The raw number of summary calls, before `shape()` collapses them.
fn summary_calls(calls: &[CallRecord]) -> usize {
    calls.iter().filter(|c| c.kind == CallKind::Summary).count()
}

/// The summary calls of one failed attempt: the first call and two retries. MEASURED: the model
/// layer retries an HTTP 500 (`ModelError::Unavailable`) twice. A second compaction attempt in
/// one run, or another retry count, changes this number.
const SUMMARY_CALLS_PER_FAILED_ATTEMPT: usize = 3;

/// The kinds of the calls, with each run of summary calls as one. The model layer retries a
/// summary call that fails with HTTP 500 (MEASURED: 3 calls), so a failing summary shows 3 calls.
fn shape(calls: &[CallRecord]) -> Vec<CallKind> {
    let mut out = kinds(calls);
    out.dedup_by(|a, b| *a == CallKind::Summary && *b == CallKind::Summary);
    out
}

/// The context of a run: the `input` of its last run call.
fn context(calls: &[CallRecord]) -> u64 {
    calls.iter().rev().find(|c| c.kind == CallKind::Run).expect("a run call").input
}

async fn n(rig: &Rig, sql: &str) -> i64 {
    scalar_i64(&rig.db, sql).await
}

async fn exec(rig: &Rig, sql: &str) {
    rig.db.execute_unprepared(sql).await.expect("execute");
}

async fn compacted_rows(rig: &Rig, thread: Uuid) -> i64 {
    n(rig, &format!("SELECT count(*) AS n FROM session_event WHERE thread_id = '{thread}' AND kind = 'compacted'")).await
}

async fn failures(rig: &Rig, thread: Uuid) -> i64 {
    n(rig, &format!("SELECT compaction_failures::bigint AS n FROM thread WHERE id = '{thread}'")).await
}

async fn closed(rig: &Rig, thread: Uuid) -> bool {
    scalar_bool(&rig.db, &format!("SELECT closed AS v FROM thread WHERE id = '{thread}'")).await
}

/// The messages of a request body.
fn messages(call: &CallRecord) -> &Vec<Value> {
    call.body["messages"].as_array().expect("messages")
}

#[tokio::test]
async fn rotate_saves_the_fact_and_the_next_run_starts_a_new_thread() {
    let Some((rig, _knob)) = rig(Compaction::Rotate).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let old = rig.thread;

    let all = runs(&rig, old, 1, 9).await;
    assert!(
        all[..8].iter().all(|calls| kinds(calls) == vec![CallKind::Run]),
        "runs 1 to 8 do not compact: {:?}",
        all.iter().map(|c| kinds(c)).collect::<Vec<_>>()
    );
    // The run that crosses the threshold: its flush saves the fact, and no summary call follows.
    assert!(context(&all[8]) >= u64::from(COMPACT_AT_TOKENS), "run 9 must be over the threshold: {}", context(&all[8]));
    assert_eq!(kinds(&all[8]), vec![CallKind::Run, CallKind::Flush, CallKind::Flush], "the calls of run 9: a flush turn and no summary");
    assert!(closed(&rig, old).await, "the thread is closed after the rotate");
    assert_eq!(compacted_rows(&rig, old).await, 0, "a rotate writes no summary");
    assert_eq!(
        n(&rig, &format!("SELECT count(*) AS n FROM memory_file WHERE path = '{NOTES_STORE_PATH}' AND content LIKE '%FACT-7Q2%'")).await,
        1,
        "the flush saved the fact"
    );
    assert_eq!((counts.get("rotate", "done"), counts.all()), (1, 1), "one rotate, no other compaction count");
    assert_eq!(n(&rig, "SELECT count(*) AS n FROM thread").await, 1, "no new thread before the next claim");

    // The next event is addressed to the old thread. The claim makes a new thread behind it.
    let next = run_with(&rig, old, &event_text(10)).await;
    assert_eq!(n(&rig, "SELECT count(*) AS n FROM thread").await, 2, "the claim made a new thread");
    let row = rig
        .db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT id FROM thread WHERE predecessor_id = '{old}'")))
        .await
        .expect("query")
        .expect("a thread with the old thread as predecessor");
    let new: Uuid = row.try_get("", "id").expect("id");
    assert_eq!(n(&rig, &format!("SELECT count(*) AS n FROM run WHERE thread_id = '{new}'")).await, 1, "run 10 is on the new thread");
    assert!(
        scalar_bool(&rig.db, &format!("SELECT successor_id = '{new}' AS v FROM thread WHERE id = '{old}'")).await,
        "the old thread has the new one as its successor after the first commit"
    );
    assert!(!closed(&rig, new).await, "the new thread is open");

    // The first request of the new thread: the memory part holds the fact, and no old history.
    let first = &next[0];
    let msgs = messages(first);
    assert_eq!(msgs.len(), 1, "the new thread starts with the user turn only: {msgs:?}");
    let turn = msgs[0].to_string();
    assert!(turn.contains(FACT), "the memory part holds the fact: {turn}");
    assert!(turn.contains(&event_marker(10)), "the turn holds the new event");
    let raw = String::from_utf8_lossy(&first.raw).into_owned();
    for old_run in 1..=9 {
        assert!(!raw.contains(&event_marker(old_run)), "the request holds the event of run {old_run} of the old thread");
    }
}

#[tokio::test]
async fn a_summary_that_always_fails_rotates_after_three_failures() {
    let Some((rig, knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let thread = rig.thread;
    set(&knob, Summary::ServerError);

    runs(&rig, thread, 1, 8).await;
    assert_eq!(failures(&rig, thread).await, 0, "no compaction before run 9");
    for (run, want) in [(9, 1), (10, 2)] {
        let calls = run_with(&rig, thread, &event_text(run)).await;
        assert_eq!(shape(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "the calls of run {run}");
        assert_eq!(summary_calls(&calls), SUMMARY_CALLS_PER_FAILED_ATTEMPT, "the raw summary calls of run {run}");
        assert_eq!(failures(&rig, thread).await, want, "compaction_failures after run {run}");
        assert!(!closed(&rig, thread).await, "the thread stays open after failure {want}");
        assert_eq!(compacted_rows(&rig, thread).await, 0, "a failed summary writes no row");
        assert_eq!(counts.get("summarize", "failed"), u64::try_from(want).expect("a count"), "the failure counter after run {run}");
    }
    // The third failure closes the thread in the same compaction. The flush runs once more.
    let calls = run_with(&rig, thread, &event_text(11)).await;
    assert_eq!(
        shape(&calls),
        vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary, CallKind::Flush, CallKind::Flush],
        "the calls of run 11: the failed summary, then the flush of the forced rotate"
    );
    assert_eq!(summary_calls(&calls), SUMMARY_CALLS_PER_FAILED_ATTEMPT, "the raw summary calls of run 11");
    assert_eq!(failures(&rig, thread).await, 3, "compaction_failures after the third failure");
    assert!(closed(&rig, thread).await, "the third failure closes the thread");
    assert_eq!(compacted_rows(&rig, thread).await, 0, "no summary row at all");
    assert_eq!(
        (counts.get("summarize", "failed"), counts.get("rotate", "done")),
        (3, 1),
        "{{summarize,failed}} 3 and {{rotate,done}} 1"
    );
    assert_eq!(counts.all(), 4, "no other compaction count");
}

#[tokio::test]
async fn an_ineffective_compaction_waits_for_the_margin() {
    let Some((rig, _knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let thread = rig.thread;
    let margin = u64::from(COMPACT_AT_TOKENS) / 5;

    let first = runs(&rig, thread, 1, 9).await;
    let c = context(&first[8]);
    assert_eq!(compacted_rows(&rig, thread).await, 1, "run 9 compacts");
    assert_eq!(counts.get("summarize", "done"), 1);

    // R26: the event of run 10 is large, so that its context is in [t, c + t / 5): over the
    // threshold, inside the margin. A normal event of 2000 characters gives a context of 5984.
    let calls = run_with(&rig, thread, &sized_event(10, 18_500)).await;
    let c10 = context(&calls);
    assert!(
        (u64::from(COMPACT_AT_TOKENS)..c + margin).contains(&c10),
        "run 10 must be in [{COMPACT_AT_TOKENS}, {}): {c10} (c = {c})",
        c + margin
    );
    assert_eq!(kinds(&calls), vec![CallKind::Run], "no flush and no summary inside the margin");
    assert_eq!(compacted_rows(&rig, thread).await, 1, "no new summary");
    assert_eq!((counts.get("summarize", "ineffective"), counts.get("summarize", "done")), (1, 1), "one ineffective count");
    assert!(
        scalar_bool(&rig.db, &format!("SELECT compacted_at_tokens = {c} AS v FROM thread WHERE id = '{thread}'")).await,
        "the mark stays at the context of the compaction"
    );

    // A run at or above c + t / 5 compacts.
    let calls = run_with(&rig, thread, &sized_event(11, 6000)).await;
    let c11 = context(&calls);
    assert!(c11 >= c + margin, "run 11 must be at or above {}: {c11}", c + margin);
    // The fact run is no longer in the history, so the flush has no tool call: one flush call.
    assert_eq!(kinds(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Summary], "run 11 compacts");
    assert_eq!(compacted_rows(&rig, thread).await, 2, "the second summary");
    assert_eq!((counts.get("summarize", "ineffective"), counts.get("summarize", "done")), (1, 2));
}

/// One stored row of a run.
fn row(kind: &str, extra: &Value) -> SessionRow {
    let mut payload = json!({"type": kind, "ts": "2026-12-01T10:00:00.000000000Z"});
    for (k, v) in extra.as_object().expect("an object") {
        payload[k] = v.clone();
    }
    SessionRow { kind: kind.to_owned(), payload }
}

fn user(text: &str) -> SessionRow {
    row("user_message", &json!({"content": [{"type": "text", "text": text}]}))
}

fn assistant(text: &str) -> SessionRow {
    row("assistant_message", &json!({"content": [{"type": "text", "text": text}], "agent": "test"}))
}

fn tool_called(id: &str) -> SessionRow {
    row("tool_called", &json!({"call_id": id, "name": "memory", "args": {"command": "view", "path": "/memories"}}))
}

fn tool_returned(id: &str) -> SessionRow {
    row("tool_returned", &json!({"call_id": id, "content": [{"type": "text", "text": "empty"}]}))
}

/// Store the rows of one completed run on `thread`, as the run commit does.
async fn store_run(rig: &Rig, thread: Uuid, rows: &[SessionRow]) {
    let run = Uuid::new_v4();
    exec(
        rig,
        &format!(
            "INSERT INTO run (id, inbox_id, thread_id, lease_token, status, finished_at) VALUES ('{run}', '{}', '{thread}', 0, 'completed', now())",
            rig.inbox
        ),
    )
    .await;
    // A thread that never ran is fresh: its first claim reads no history. Mark it as run.
    exec(rig, &format!("UPDATE thread SET last_run_at = now() WHERE id = '{thread}'")).await;
    let txn = rig.db.begin().await.expect("begin");
    write_session(&txn, rig.inbox, thread, run, "nonce", rows).await.expect("write the session rows");
    txn.commit().await.expect("commit");
}

/// The `(tool_use ids, tool_result ids)` of the messages of a request, in order.
fn tool_blocks(msgs: &[Value]) -> (Vec<String>, Vec<String>) {
    let (mut uses, mut results) = (Vec::new(), Vec::new());
    for block in msgs.iter().filter_map(|m| m["content"].as_array()).flatten() {
        match block["type"].as_str() {
            Some("tool_use") => uses.push(block["id"].as_str().expect("an id").to_owned()),
            Some("tool_result") => results.push(block["tool_use_id"].as_str().expect("an id").to_owned()),
            _ => {}
        }
    }
    (uses, results)
}

/// Every `tool_result` follows the `tool_use` with its id (Review Focus 5).
fn assert_pairs(msgs: &[Value]) {
    let mut open: Vec<String> = Vec::new();
    for block in msgs.iter().filter_map(|m| m["content"].as_array()).flatten() {
        match block["type"].as_str() {
            Some("tool_use") => open.push(block["id"].as_str().expect("an id").to_owned()),
            Some("tool_result") => {
                let id = block["tool_use_id"].as_str().expect("an id");
                assert!(open.iter().any(|o| o == id), "a tool_result for {id} has no tool_use before it: {msgs:?}");
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_deferred_call_across_runs_is_never_split() {
    let Some((rig, _knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let thread = rig.thread;
    // Run A is large, so that run D is over the threshold. Run B holds the call c1. Run C holds
    // its result as its first row (the resume order). Run D is the real run, and the compaction
    // after it keeps C and D (`verbatim_runs = 2`).
    store_run(&rig, thread, &[user(&sized_event(1, 24_000)), assistant("noted")]).await;
    store_run(&rig, thread, &[user("B: look in memory"), tool_called("c1")]).await;
    store_run(&rig, thread, &[tool_returned("c1"), assistant("C: memory is empty")]).await;
    let d = run_with(&rig, thread, &sized_event(4, 400)).await;
    assert!(context(&d) >= u64::from(COMPACT_AT_TOKENS), "run D must be over the threshold: {}", context(&d));
    let (uses, results) = tool_blocks(messages(&d[0]));
    assert_eq!((uses, results), (vec!["c1".to_owned()], vec!["c1".to_owned()]), "the request of run D holds both halves of c1");
    assert_pairs(messages(&d[0]));
    assert_eq!(
        kinds(&d),
        vec![CallKind::Run, CallKind::Flush, CallKind::Summary],
        "run D compacts (no fact in its history: one flush call)"
    );

    // The plain cut would keep C and D, and end the summary at the last row of B (sequence 3). The
    // call c1 of B has its result in C, so the cut moves before B: it ends at the last row of A.
    let covers = n(
        &rig,
        &format!("SELECT covers_through_sequence AS n FROM session_event WHERE thread_id = '{thread}' AND kind = 'compacted'"),
    )
    .await;
    assert_eq!(covers, 1, "the summary covers run A only, not B");
    // The summary call sees A only: no half of the pair.
    let (summary_uses, summary_results) = tool_blocks(messages(d.last().expect("the summary call")));
    assert_eq!((summary_uses.len(), summary_results.len()), (0, 0), "the summary call holds neither half of c1");

    // The next request holds both halves, and every tool_result has its tool_use.
    let e = run_with(&rig, thread, &sized_event(5, 400)).await;
    let msgs = messages(&e[0]);
    let (uses, results) = tool_blocks(msgs);
    assert_eq!(
        (uses, results),
        (vec!["c1".to_owned()], vec!["c1".to_owned()]),
        "the request after the compaction holds both halves of c1"
    );
    assert_pairs(msgs);
    assert_eq!(kinds(&e), vec![CallKind::Run], "run E does not compact");
}

#[tokio::test]
async fn an_open_deferral_stops_the_compaction() {
    let Some((rig, _knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let thread = rig.thread;
    runs(&rig, thread, 1, 8).await;

    // AG3: run 9 is over the threshold, but the thread has an open deferral.
    exec(&rig, &format!("UPDATE thread SET open_deferral = true WHERE id = '{thread}'")).await;
    let calls = run_with(&rig, thread, &event_text(9)).await;
    assert!(context(&calls) >= u64::from(COMPACT_AT_TOKENS), "run 9 must be over the threshold: {}", context(&calls));
    assert_eq!(kinds(&calls), vec![CallKind::Run], "no flush call and no summary call");
    assert_eq!(compacted_rows(&rig, thread).await, 0, "no summary row");
    assert_eq!(counts.all(), 0, "no compaction count");

    // Positive control: the same thread compacts at the next run once the deferral is closed.
    exec(&rig, &format!("UPDATE thread SET open_deferral = false WHERE id = '{thread}'")).await;
    let calls = run_with(&rig, thread, &event_text(10)).await;
    assert_eq!(kinds(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "run 10 compacts");
    assert_eq!((compacted_rows(&rig, thread).await, counts.get("summarize", "done")), (1, 1));
}

#[tokio::test]
async fn context_length_in_the_summary_closes_the_thread() {
    let Some((rig, knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let thread = rig.thread;
    set(&knob, Summary::TooLong);
    runs(&rig, thread, 1, 8).await;
    let calls = run_with(&rig, thread, &event_text(9)).await;
    assert_eq!(kinds(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "the calls of run 9");
    assert!(closed(&rig, thread).await, "a summary that does not fit closes the thread");
    assert_eq!(compacted_rows(&rig, thread).await, 0, "no summary row");
    assert_eq!(failures(&rig, thread).await, 0, "a context error is not a counted failure");
    assert_eq!(
        (counts.get("summarize", "context_exceeded"), counts.all()),
        (1, 1),
        "{{summarize,context_exceeded}} 1 and no other count"
    );
}

#[tokio::test]
async fn a_lost_lease_before_the_compaction_write_writes_nothing() {
    let Some((rig, knob)) = rig(Compaction::Summarize).await else {
        eprintln!("skipping compaction_pg: Docker unavailable");
        return;
    };
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut counts = Counts::new(&recorder);
    let thread = rig.thread;
    runs(&rig, thread, 1, 8).await;

    // The script expires the lease during the summary call: the write of the row is fenced.
    set(&knob, Summary::ExpireLease);
    rig.event(thread, &event_text(9)).await;
    let (end, calls) = rig.serve().await;
    assert_eq!(kinds(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "the calls of run 9");
    assert_eq!(end, LeaseEnd::Dropped, "a lost lease drops the keeper");
    assert_eq!(compacted_rows(&rig, thread).await, 0, "no compacted row");
    assert_eq!(failures(&rig, thread).await, 0, "a lost lease is not a counted failure");
    assert!(!closed(&rig, thread).await);
    assert_eq!(counts.all(), 0, "no compaction count");

    // A new event, a new claim: the thread is still over the threshold, and it compacts again.
    set(&knob, Summary::Ok);
    rig.sim.advance(BETWEEN_RUNS);
    let calls = run_with(&rig, thread, &event_text(10)).await;
    assert_eq!(kinds(&calls), vec![CallKind::Run, CallKind::Flush, CallKind::Flush, CallKind::Summary], "the next claim compacts");
    assert_eq!((compacted_rows(&rig, thread).await, counts.get("summarize", "done")), (1, 1));
}
