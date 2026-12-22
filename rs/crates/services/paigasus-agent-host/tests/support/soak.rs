// SPDX-License-Identifier: Apache-2.0

//! The rig of the compaction soak (SMA-884, spec §14.2) and its checks. One agent and one thread
//! run through the real worker (`RunWorker` with the Postgres adapters, `HelikonAgentRunner`,
//! `HelikonSummarizer` and the real Anthropic provider), against the prompt cache simulator of
//! `cache_sim.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::application::lease_keeper::KeeperTiming;
use paigasus_agent_host::application::worker::breaker::HostFaultSettings;
use paigasus_agent_host::application::worker::ports::RunLimits;
use paigasus_agent_host::application::worker::run::{LeaseEnd, RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::context::{Compaction, PromptCache};
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::ports::{LeaseRepository, RunCommitter};
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::screen::AllowAll;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::cache_sim::{BlockKind, CacheSim, CacheSimConfig, CallKind, CallRecord, Script, SimReply};
use super::commit::committer;
use super::inbox::{insert_agent, insert_inbox, migrated_postgres};
use super::lease::insert_thread;
use super::session::register_on;

/// The fact in the event of [`FACT_RUN`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const FACT: &str = "FACT-7Q2 the warehouse code is 7Q2";

/// The run that holds the fact. Spec §14.2 puts the first compaction after the fact run +
/// `verbatim_runs`, so the fact run is the newest run that the first summary covers. With the
/// threshold of [`COMPACT_AT_TOKENS`] the first compaction is after run 9, so the fact is in run 7
/// (spec §14.2 names run 5 for its first compaction after run 7).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const FACT_RUN: u32 = 7;

/// The run after which the first compaction occurs: [`FACT_RUN`] + `verbatim_runs` (2).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const FIRST_COMPACTION: u32 = FACT_RUN + 2;

/// The measured length of every whole cycle, in runs (spec §14.2: 5 to 10).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const CYCLE_RUNS: u32 = 7;

/// The measured lookback positions that one normal run adds to the stored history: its user
/// message (the events) and its assistant text. A flush turn or a memory block that leaks into the
/// stored history adds more.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const RUN_POSITIONS: i64 = 2;

/// The memory path of the flush write, as the tool sees it (R24).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const NOTES_TOOL_PATH: &str = "/memories/notes/index.md";

/// The same file as the memory store sees it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const NOTES_STORE_PATH: &str = "/notes/index.md";

/// The text of every scripted summary. It does not hold the fact.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const SUMMARY_TEXT: &str = "The user sent a series of status events. The agent answered each one with ok. No task is open.";

/// The characters of one event text.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const EVENT_CHARS: usize = 2000;

/// The characters of the instructions: about 3500 tokens (R23). With the `memory` tool definition,
/// the static prefix that the simulator measures is 4167 tokens.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const INSTRUCTION_CHARS: usize = 14_000;

/// The threshold of the soak. MEASURED (SMA-884, Task 12, fix round 1). Each run adds about 560
/// tokens. Before the first compaction, run 8 has `input` 8635 tokens and run 9 has 9195. In each
/// later cycle, the runs after a compaction have 5984, 6544, ..., 8783, then 9343 tokens. The two
/// grids overlap only in (8783, 9195], and 8990 is its middle: the margins are 355 and 205 tokens
/// at the first compaction, and 207 and 353 tokens in each cycle. So the first compaction is after
/// run 9 and every cycle is 7 runs.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const COMPACT_AT_TOKENS: u32 = 8_990;

/// The simulated time between two runs: below the 5-minute TTL.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const BETWEEN_RUNS: Duration = Duration::from_secs(60);

/// The settings of one soak.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone, Copy)]
pub struct SoakSettings {
    pub prompt_cache: PromptCache,
    pub compaction: Compaction,
    /// The number of runs (100 in the main test).
    pub runs: u32,
    /// D12: before each run, the stored summary gets a new nonce, as a per-run render would give.
    pub rewrite_summary_nonce: bool,
}

/// The calls of one run: its run call(s), then the flush and summary calls after it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone)]
pub struct RunCalls {
    /// The run number, from 1.
    pub run: u32,
    pub calls: Vec<CallRecord>,
    /// The `compacted` rows of the thread after this run.
    pub compacted_rows: i64,
}

/// What a soak gives.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone)]
pub struct SoakResult {
    pub runs: Vec<RunCalls>,
    /// The run numbers that compacted (a new `compacted` row after the run).
    pub compactions: Vec<u32>,
    /// For each summary call, in order: did the memory store already hold the fact?
    pub fact_at_summary: Vec<bool>,
    /// The stored `summary` text of each `compacted` row, in sequence order, after the soak.
    pub summaries: Vec<String>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl SoakResult {
    /// The calls of run `n` (from 1).
    pub fn run(&self, n: u32) -> &RunCalls {
        &self.runs[usize::try_from(n - 1).expect("a run number")]
    }

    /// True when run `n` compacted.
    pub fn compacted(&self, n: u32) -> bool {
        self.compactions.contains(&n)
    }

    /// The normal runs after run 10: no compaction after them.
    pub fn normal_runs_after_10(&self) -> impl Iterator<Item = &RunCalls> {
        self.runs.iter().filter(|r| r.run > 10 && !self.compacted(r.run))
    }
}

/// The text of the event of run `n`: a unique marker, the fact in run [`FACT_RUN`], and filler.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn event_text(n: u32) -> String {
    let mut text = event_marker(n);
    if n == FACT_RUN {
        text.push(' ');
        text.push_str(FACT);
    }
    text.push_str(" status:");
    let mut i = 0usize;
    while text.len() < EVENT_CHARS {
        text.push_str(&format!(" item-{i:03} is fine"));
        i += 1;
    }
    text.truncate(EVENT_CHARS);
    text
}

/// The marker of the event of run `n`. Only that event holds it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn event_marker(n: u32) -> String {
    format!("EVENT-{n:04}")
}

fn instructions() -> String {
    let mut text = String::from("You are the status agent of a warehouse. Use the memory tool to keep what you must remember.");
    let mut i = 0usize;
    while text.len() < INSTRUCTION_CHARS {
        text.push_str(&format!(" Rule {i:03}: answer a status event with ok."));
        i += 1;
    }
    text.truncate(INSTRUCTION_CHARS);
    text
}

/// True when the last message of a request holds a `tool_result` block.
fn answers_a_tool_call(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_array())
        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
}

/// The script of the model (Task 12 brief): a run says `ok`; a flush writes the fact to memory when
/// its request holds the event of run [`FACT_RUN`], then says `saved`; a summary is [`SUMMARY_TEXT`]. At each
/// summary call, the script reads Postgres and records whether the fact is already stored.
fn script(db: DatabaseConnection, fact_at_summary: Arc<Mutex<Vec<bool>>>) -> Script {
    Arc::new(move |record: &CallRecord| {
        let kind = record.kind;
        let raw = String::from_utf8_lossy(&record.raw).into_owned();
        let tool_answer = answers_a_tool_call(&record.body);
        let db = db.clone();
        let seen = fact_at_summary.clone();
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
                CallKind::Summary => {
                    let sql = format!("SELECT count(*) > 0 AS v FROM memory_file WHERE path = '{NOTES_STORE_PATH}' AND content LIKE '%FACT-7Q2%'");
                    let stored = super::scalar_bool(&db, &sql).await;
                    seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(stored);
                    SimReply::Text(SUMMARY_TEXT.to_owned())
                }
            }
        }
        .boxed()
    })
}

/// A worker on the real adapters, with the gateway model registry of `register_on`. With
/// `content_capture`, the runner sets the input and the output of each run on the run span.
fn worker(
    db: &DatabaseConnection,
    store: Arc<PgLeaseStore>,
    models: Arc<paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry>,
    content_capture: bool,
    committer: Arc<dyn RunCommitter>,
) -> RunWorker {
    let ports = WorkerPorts {
        timers: None,
        approvals: None,
        ids: std::sync::Arc::new(paigasus_agent_host_core::timer::fake::SeqIds::default()),
        leases: store.clone(),
        claims: store,
        committer,
        resolutions: super::commit::committer(db),
        sandbox: None,
        resolver: Arc::new(PgAgentResolver::new(db.clone())),
        screen: Arc::new(AllowAll),
        runner: Arc::new(HelikonAgentRunner::new(db.clone(), Arc::clone(&models), super::permissions::test_policy()).with_content_capture(content_capture)),
        memory: Arc::new(PgMemoryStore::new(db.clone())),
        faults: Arc::new(NoFaults),
        nonce: run_nonce,
        sessions: Arc::new(PgSessionReader { db: db.clone() }),
        summarizer: Arc::new(HelikonSummarizer::new(db.clone(), Arc::clone(&models))),
        capabilities: Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
        compacted_row,
        principals: super::permissions::active_principals(),
    };
    let settings = WorkerSettings {
        timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
        outbox_max_messages_per_run: 5,
        claim: ClaimConfig {
            batch_limit: 20,
            max_attempts: 5,
            thread_ttl: Duration::from_secs(86400),
        },
        timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
        limits: RunLimits {
            max_turns: 16,
            timeout: Duration::from_secs(60),
        },
        retry: RetryPolicy {
            base: Duration::from_secs(30),
            max: Duration::from_secs(1800),
        },
        max_runs_per_lease: 8,
        caps: MemoryCaps::default(),
        host_fault: HostFaultSettings {
            pause_after: 3,
            pause: Duration::from_secs(30),
        },
    };
    RunWorker::new(ports, settings)
}

/// One pending event on `thread`, due now. The envelope has a fixed `time`, so every event text
/// has the same size.
async fn insert_event(db: &DatabaseConnection, inbox: Uuid, thread: Uuid, text: &str) {
    let envelope = json!({"data": text, "time": "2026-11-30T12:00:00Z"});
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, thread_id, envelope, received_at, not_before) \
         VALUES ($1, $2, 'urn:test', $1::text, 'agents.x', $3, $4::text::jsonb, now() - interval '1 second', now() - interval '1 second')",
        [Uuid::new_v4().into(), inbox.into(), thread.into(), envelope.to_string().into()],
    ))
    .await
    .expect("insert the event");
}

/// D12: give every stored summary of the thread a new nonce.
async fn rewrite_summary_nonce(db: &DatabaseConnection, thread: Uuid) {
    let nonce = run_nonce();
    db.execute_unprepared(&format!(
        "UPDATE session_event SET payload = jsonb_set(payload, '{{summary}}', \
         to_jsonb(regexp_replace(payload->>'summary', 'summary-[0-9a-f]{{32}}', 'summary-{nonce}', 'g'))) \
         WHERE thread_id = '{thread}' AND kind = 'compacted'"
    ))
    .await
    .expect("rewrite the summary nonce");
}

async fn compacted_rows(db: &DatabaseConnection, thread: Uuid) -> i64 {
    super::scalar_i64(db, &format!("SELECT count(*) AS n FROM session_event WHERE thread_id = '{thread}' AND kind = 'compacted'")).await
}

async fn summaries(db: &DatabaseConnection, thread: Uuid) -> Vec<String> {
    let sql = format!("SELECT payload->>'summary' AS s FROM session_event WHERE thread_id = '{thread}' AND kind = 'compacted' ORDER BY sequence");
    db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .expect("read the summaries")
        .iter()
        .map(|r| r.try_get::<String>("", "s").expect("summary text"))
        .collect()
}

/// The settings of a [`Rig`]. The rest is as in the soak: the `memory` tool, instructions of
/// [`INSTRUCTION_CHARS`], `compact_at_tokens = COMPACT_AT_TOKENS`, `summary_max_tokens = 512` and
/// `overhead_budget_tokens = 6000`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone, Copy)]
pub struct RigOptions {
    pub prompt_cache: PromptCache,
    pub compaction: Compaction,
    pub verbatim_runs: u32,
}

/// One agent, one inbox and one thread on a real Postgres, served by the real worker against the
/// cache simulator. The soak runs it 100 times; the tests of `compaction_pg.rs` drive it by hand.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Rig {
    pub db: DatabaseConnection,
    pub sim: CacheSim,
    pub org: Uuid,
    pub inbox: Uuid,
    pub agent: Uuid,
    /// The thread that [`Rig::start`] inserted.
    pub thread: Uuid,
    store: Arc<PgLeaseStore>,
    models: Arc<paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry>,
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    _probe: paigasus_agent_host::adapters::helikon::gateway_model::GatewayProbe,
    _dir: tempfile::TempDir,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl Rig {
    /// `None` when Docker is not available and the skip policy allows it. `make_script` gets the
    /// database, so that the script can read it.
    pub async fn start(options: RigOptions, make_script: impl FnOnce(&DatabaseConnection) -> Script) -> Option<Self> {
        let (node, _url, db) = migrated_postgres().await?;
        let sim = CacheSim::start(
            // The catalog model sends its org name `claude` as the model id, so the table of model ids does not
            // apply. 512 tokens is the minimum of the model that the table lists for `claude-sonnet-5-5`.
            CacheSimConfig {
                min_cacheable_tokens: Some(512),
                ..CacheSimConfig::default()
            },
            make_script(&db),
        )
        .await;
        let (models, probe, dir) = register_on(sim.addr, 30_000).await;
        let models = Arc::new(models);

        let (org, inbox, agent, principal, thread) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        insert_agent(&db, org, agent, "claude", &instructions(), &["memory"]).await;
        db.execute_unprepared(&format!(
            "UPDATE agent SET prompt_cache = '{}', compaction = '{}', compact_at_tokens = {COMPACT_AT_TOKENS}, verbatim_runs = {}, \
             overhead_budget_tokens = 6000, summary_max_tokens = 512 WHERE id = '{agent}'",
            options.prompt_cache.as_str(),
            options.compaction.as_str(),
            options.verbatim_runs
        ))
        .await
        .expect("set the context policy");
        insert_inbox(&db, org, inbox, agent, principal).await;
        insert_thread(&db, inbox, thread).await;
        let store = Arc::new(PgLeaseStore::new(db.clone(), Duration::from_millis(500)));
        Some(Self {
            db,
            sim,
            org,
            inbox,
            agent,
            thread,
            store,
            models,
            _node: node,
            _probe: probe,
            _dir: dir,
        })
    }

    /// One pending event with `text`, addressed to `thread`, due now.
    pub async fn event(&self, thread: Uuid, text: &str) {
        insert_event(&self.db, self.inbox, thread, text).await;
    }

    /// Acquire the lease and serve it until the worker ends. It gives the end and the calls that
    /// the worker made to the model (run, flush and summary calls, in order).
    pub async fn serve(&self) -> (LeaseEnd, Vec<CallRecord>) {
        self.serve_with_content(false).await
    }

    /// [`Rig::serve`], with the content capture of the runner on or off.
    pub async fn serve_with_content(&self, content_capture: bool) -> (LeaseEnd, Vec<CallRecord>) {
        self.serve_with(content_capture, committer(&self.db)).await
    }

    /// [`Rig::serve`] with `committer` as the run committer of the worker.
    pub async fn serve_with_committer(&self, committer: Arc<dyn RunCommitter>) -> (LeaseEnd, Vec<CallRecord>) {
        self.serve_with(false, committer).await
    }

    async fn serve_with(&self, content_capture: bool, committer: Arc<dyn RunCommitter>) -> (LeaseEnd, Vec<CallRecord>) {
        let before = self.sim.calls().len();
        let handle = self
            .store
            .acquire(&InboxId::new(self.org, self.inbox), "soak", Duration::from_secs(30))
            .await
            .expect("acquire")
            .expect("the lease is free");
        let end = worker(&self.db, self.store.clone(), self.models.clone(), content_capture, committer)
            .serve(handle, &CancellationToken::new())
            .await;
        (end, self.sim.calls()[before..].to_vec())
    }
}

/// Run the soak. `None` when Docker is not available and the skip policy allows it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn soak(settings: SoakSettings) -> Option<SoakResult> {
    let fact_at_summary = Arc::new(Mutex::new(Vec::new()));
    let rig = Rig::start(
        RigOptions {
            prompt_cache: settings.prompt_cache,
            compaction: settings.compaction,
            verbatim_runs: 2,
        },
        |db| script(db.clone(), fact_at_summary.clone()),
    )
    .await?;
    let (db, inbox, thread) = (rig.db.clone(), rig.inbox, rig.thread);

    let mut runs = Vec::new();
    let mut compactions = Vec::new();
    let mut rows_before = 0;
    for n in 1..=settings.runs {
        if settings.rewrite_summary_nonce {
            rewrite_summary_nonce(&db, thread).await;
        }
        rig.event(thread, &event_text(n)).await;
        let (end, calls) = rig.serve().await;
        assert_eq!(end, LeaseEnd::Released, "run {n}");
        assert!(
            calls.first().is_some_and(|c| c.kind == CallKind::Run),
            "run {n} made no run call first: {:?}",
            calls.iter().map(|c| c.kind).collect::<Vec<_>>()
        );
        let rows = compacted_rows(&db, thread).await;
        if rows > rows_before {
            compactions.push(n);
        }
        rows_before = rows;
        runs.push(RunCalls { run: n, calls, compacted_rows: rows });
        rig.sim.advance(BETWEEN_RUNS);
    }
    let completed = super::scalar_i64(&db, &format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{inbox}' AND status = 'completed'")).await;
    assert_eq!(completed, i64::from(settings.runs), "every run completes");
    let other_threads = super::scalar_i64(&db, &format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{inbox}' AND thread_id <> '{thread}'")).await;
    assert_eq!(other_threads, 0, "every run is on the one thread");
    let fact_at_summary = fact_at_summary.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    Some(SoakResult {
        runs,
        compactions,
        fact_at_summary,
        summaries: summaries(&db, thread).await,
    })
}

/// The cost of a run: the sum of `metric` over its calls.
fn run_cost(r: &RunCalls, metric: fn(&CallRecord) -> f64) -> f64 {
    r.calls.iter().map(metric).sum()
}

#[allow(clippy::cast_precision_loss, reason = "a run count is small")]
fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn peak(values: impl Iterator<Item = f64>) -> f64 {
    values.fold(0.0, f64::max)
}

/// The whole cycles of a soak: `(first run, last run)`, from the run after a compaction to the
/// next compaction run.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn cycles(r: &SoakResult) -> Vec<(u32, u32)> {
    r.compactions.windows(2).map(|w| (w[0] + 1, w[1])).collect()
}

/// Whole cycles from compaction to compaction. Spec §14.2 "Flat": the amortized cost per run of the
/// last complete cycle ≤ 1.2 × that of the first complete cycle after run 10; the peak cost of a
/// normal run does not grow by more than 10% from cycle to cycle. `metric` is weighted cost or raw
/// tokens. With fewer than two complete cycles after run 10 (for example `compaction = off`), the
/// check compares runs 11 to 20 with the last 10 runs in the same two ways, so that it measures
/// something and does not pass by default.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn check_flat(r: &SoakResult, metric: fn(&CallRecord) -> f64) -> Result<(), String> {
    let cost = |range: (u32, u32)| -> Vec<f64> { (range.0..=range.1).map(|n| run_cost(r.run(n), metric)).collect() };
    let normal_peak = |range: (u32, u32)| peak((range.0..=range.1).filter(|n| !r.compacted(*n)).map(|n| run_cost(r.run(n), metric)));
    let after_10: Vec<(u32, u32)> = cycles(r).into_iter().filter(|c| c.0 > 10).collect();
    let groups = if after_10.len() >= 2 {
        after_10
    } else {
        let last = u32::try_from(r.runs.len()).expect("a run count");
        if last < 30 {
            return Err(format!("the window form needs at least 30 runs, the soak has {last}"));
        }
        vec![(11, 20), (last - 9, last)]
    };
    let (first, last) = (groups[0], groups[groups.len() - 1]);
    let (first_mean, last_mean) = (mean(&cost(first)), mean(&cost(last)));
    if last_mean > 1.2 * first_mean {
        return Err(format!("the amortized cost of runs {last:?} is {last_mean:.0}, above 1.2 x {first_mean:.0} of runs {first:?}"));
    }
    for pair in groups.windows(2) {
        let (a, b) = (normal_peak(pair[0]), normal_peak(pair[1]));
        if b > 1.1 * a {
            return Err(format!("the peak cost of a normal run grew from {a:.0} (runs {:?}) to {b:.0} (runs {:?}), above 10%", pair[0], pair[1]));
        }
    }
    Ok(())
}

/// `Σ cache_read / Σ input` over the calls of the normal runs after run 10 (R23: an aggregate,
/// because the first run after a compaction reads only the tools and the instructions).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[allow(clippy::cast_precision_loss, reason = "token counts of a test are far below 2^52")]
#[must_use]
pub fn cache_ratio(r: &SoakResult) -> f64 {
    let (read, input) = r
        .normal_runs_after_10()
        .flat_map(|run| run.calls.iter())
        .fold((0u64, 0u64), |(read, input), c| (read + c.cache_read, input + c.input));
    read as f64 / input.max(1) as f64
}

/// Spec §14.2 "Cache works": in normal runs after run 10, cache_read / input ≥ 0.7.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn check_cache_ratio(r: &SoakResult) -> Result<(), String> {
    let ratio = cache_ratio(r);
    if ratio < 0.7 {
        return Err(format!("cache_read / input of the normal runs after run 10 is {ratio:.3}, below 0.7"));
    }
    Ok(())
}

/// The kinds of the message blocks of a request, without the last message (the new user turn).
fn history_kinds(body: &Value) -> Vec<BlockKind> {
    let messages = body["messages"].as_array().expect("messages");
    let history = &messages[..messages.len().saturating_sub(1)];
    history
        .iter()
        .flat_map(|m| match &m["content"] {
            Value::Array(blocks) => blocks.clone(),
            other => vec![other.clone()],
        })
        .map(|b| match b["type"].as_str() {
            Some("tool_use") => BlockKind::ToolUse,
            Some("tool_result") => BlockKind::ToolResult,
            _ => BlockKind::Plain,
        })
        .collect()
}

/// Lookback positions of a block list (N5): a run of `tool_use` blocks, and a run of
/// `tool_result` blocks, is one position.
fn positions(kinds: &[BlockKind]) -> usize {
    kinds.iter().enumerate().filter(|&(i, k)| i == 0 || *k == BlockKind::Plain || kinds[i - 1] != *k).count()
}

/// M7 (R24): the lookback positions that each normal run adds to the stored history, as
/// `(run, positions)`. A pair counts when no compaction is between the two runs: `run` is the
/// later run, and the first run call of each run counts. The count can be negative when the
/// history shrinks, so it is an `i64`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[must_use]
pub fn added_positions(r: &SoakResult) -> Vec<(u32, i64)> {
    let count = |run: &RunCalls| i64::try_from(positions(&history_kinds(&run.calls[0].body))).expect("a position count");
    r.runs.windows(2).filter(|w| !r.compacted(w[0].run)).map(|w| (w[1].run, count(&w[1]) - count(&w[0]))).collect()
}
