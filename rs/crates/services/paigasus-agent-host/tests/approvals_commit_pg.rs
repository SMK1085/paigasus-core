// SPDX-License-Identifier: Apache-2.0

//! The commit of a deferred run against a real Postgres: one pending call row, one system expiry
//! timer and one exempt approval request for each deferred call, in the transaction of the run.
//!
//! No worker run can defer yet, so these tests drive `PgRunCommitter` directly with a built
//! deferred record and its `tool_deferred` session rows.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::approvals::hash::args_hash;
use paigasus_agent_host::adapters::approvals::issuer::{HmacApprovalIssuer, IssuerSettings, NonceSource};
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::helikon::session::to_session_row;
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::memory::PgMemoryStore;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::session_store::prepare_rows;
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::deferral::approval::DeferredCall;
use paigasus_agent_host_core::fault::NoFaults;
use paigasus_agent_host_core::ids::{CallId, DeferralId, InboxId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::outbox::workspace::OutboxWorkspace;
use paigasus_agent_host_core::ports::{LeaseRepository, TimerRepository};
use paigasus_agent_host_core::run::{CommitError, RunClass, RunRecord, RunUsage, SessionRow};
use paigasus_agent_host_core::timer::{BundledTzResolver, TimerOrigin};
use paigasus_helikon::core::{PendingToolCall, SessionEvent};
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use support::commit::{completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const ORG: u128 = 1;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const PRINCIPAL: u128 = 4;
const NONCE: &str = "0123456789abcdef0123456789abcdef";
const BASE_URL: &str = "https://console.example.test/gateway/approvals";
/// The approval TTL of the tests: 72 hours.
const APPROVAL_TTL_SECS: u32 = 259_200;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// A nonce source that counts: 1, 2, 3, … in every byte.
struct CountingNonces(AtomicU8);

impl NonceSource for CountingNonces {
    fn nonce(&self) -> [u8; 16] {
        [self.0.fetch_add(1, Ordering::SeqCst) + 1; 16]
    }
}

fn issuer(ttl_secs: u32) -> Arc<HmacApprovalIssuer> {
    Arc::new(HmacApprovalIssuer::new(
        Arc::new(TokenKeys::from_bytes(b"0123456789abcdef0123456789abcdef", None)),
        IssuerSettings {
            link_base_url: BASE_URL.to_owned(),
            ttl_secs,
            display_args_max_bytes: 4096,
        },
        Arc::new(MintIds),
        Arc::new(CountingNonces(AtomicU8::new(0))),
    ))
}

fn committer_on(db: &DatabaseConnection, ttl_secs: Option<u32>) -> PgRunCommitter {
    let committer = PgRunCommitter::new(db.clone(), MemoryCommit::InTransaction(PgMemoryStore::new(db.clone())), MemoryCaps::default(), Arc::new(NoFaults));
    match ttl_secs {
        Some(ttl) => committer.with_approvals(issuer(ttl)),
        None => committer,
    }
}

/// One test: a migrated database, one inbox with two channels, one claimed event, and a committer
/// with an approval issuer.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    handle: LeaseHandle,
    claim: Claim,
}

async fn setup() -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    insert_channel(&db, u(ORG), u(PRINCIPAL), "email", true).await;
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(u(ORG), u(INBOX)), "w1", TTL).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    Some(Setup { _node: node, db, handle, claim })
}

/// The `tool_deferred` session row of a call with the raw arguments `raw`, and the deferred call
/// as the worker builds it: the hash over the stored form of the row, the redacted arguments.
fn deferred(id: &str, raw: Value, redacted: Value) -> (SessionRow, DeferredCall) {
    let call = PendingToolCall::new(id, format!("call_{id}"), "send_mail", raw, "The prompt.", vec![]);
    let row = to_session_row(&SessionEvent::tool_deferred(&call)).expect("row");
    let stored = prepare_rows(std::slice::from_ref(&row), NONCE);
    let deferred_call = DeferredCall {
        deferral_id: DeferralId::parse(id).expect("deferral id"),
        call_id: CallId::parse(&format!("call_{id}")).expect("call id"),
        tool: "send_mail".to_owned(),
        handoff_path: vec![],
        prompt: "The prompt.".to_owned(),
        redacted_args: redacted,
        args_hash: args_hash(&stored[0].payload["args"]),
    };
    (row, deferred_call)
}

/// A deferred record of the claim with the calls and their session rows.
async fn deferred_record(s: &Setup, calls: Vec<(SessionRow, DeferredCall)>) -> RunRecord {
    let mut record = completed_record(&s.claim, inbox_scope(&s.db, &InboxId::new(u(ORG), u(INBOX))).await);
    let (rows, calls): (Vec<_>, Vec<_>) = calls.into_iter().unzip();
    record.session = rows;
    record.class = RunClass::Deferred {
        output: Some("waiting".to_owned()),
        usage: RunUsage::default(),
        calls,
    };
    record
}

fn two_calls() -> Vec<(SessionRow, DeferredCall)> {
    vec![
        deferred("d1", json!({"to": "a@example.test"}), json!({"to": "a@example.test"})),
        deferred("d2", json!({"to": "b@example.test"}), json!({"to": "b@example.test"})),
    ]
}

async fn n(db: &DatabaseConnection, sql: &str) -> i64 {
    scalar_i64(db, sql).await
}

async fn text(db: &DatabaseConnection, sql: &str) -> Option<String> {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<Option<String>>("", "s")
        .expect("text column named s")
}

/// Every counter of the recorder as (name, value of the `kind` label or empty, count). A snapshot
/// drains the counters, so a test takes one.
fn snapshot(recorder: &DebuggingRecorder) -> Vec<(String, String, u64)> {
    recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, v)| {
            let DebugValue::Counter(n) = v else { return None };
            let label = key.key().labels().find(|l| l.key() == "kind").map(|l| l.value().to_owned()).unwrap_or_default();
            Some((key.key().name().to_owned(), label, n))
        })
        .collect()
}

/// Nothing of the record is written: the run still runs, and no row, timer, message or session row
/// exists.
async fn assert_nothing_written(db: &DatabaseConnection) {
    assert_eq!(text(db, "SELECT status AS s FROM run").await.as_deref(), Some("running"));
    for table in ["pending_tool_call", "outbox_message", "session_event"] {
        assert_eq!(n(db, &format!("SELECT count(*) AS n FROM {table}")).await, 0, "{table}");
    }
    assert_eq!(n(db, "SELECT count(*) AS n FROM timer WHERE origin = 'system'").await, 0);
    assert!(!scalar_bool(db, "SELECT open_deferral AS v FROM thread").await);
    assert_eq!(n(db, "SELECT count(*) AS n FROM inbox_event WHERE status = 'done'").await, 0);
}

#[tokio::test]
async fn a_deferred_run_commits_one_row_timer_and_request_per_call() {
    let Some(mut s) = setup().await else { return };
    let record = deferred_record(&s, two_calls()).await;
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");

    assert_eq!(text(&s.db, "SELECT status AS s FROM run").await.as_deref(), Some("deferred"));
    assert_eq!(text(&s.db, "SELECT final_output AS s FROM run").await.as_deref(), Some("waiting"));
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM inbox_event WHERE status = 'done'").await, 1);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM session_event WHERE kind = 'tool_deferred'").await, 2);
    assert!(scalar_bool(&s.db, "SELECT open_deferral AS v FROM thread WHERE id = (SELECT thread_id FROM run)").await);

    // Two open rows of the run and its thread, with the expiry a whole second at now + ttl.
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM pending_tool_call p JOIN run r ON r.id = p.run_id \
             WHERE p.state = 'open' AND p.thread_id = r.thread_id AND p.inbox_id = r.inbox_id AND p.decision IS NULL \
             AND p.tool = 'send_mail' AND p.prompt = 'The prompt.' AND NOT p.display_truncated \
             AND abs(extract(epoch FROM p.expires_at - now()) - 259200) < 60"
        )
        .await,
        2
    );
    assert_eq!(n(&s.db, "SELECT count(DISTINCT token_nonce) AS n FROM pending_tool_call").await, 2);
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM pending_tool_call WHERE deferral_id = 'd1' AND call_id = 'call_d1' AND display_args = '{\"to\":\"a@example.test\"}'"
        )
        .await,
        1
    );

    // One active system expiry timer per call, which fires at the expiry of its row.
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM timer t JOIN pending_tool_call p ON p.deferral_id = t.deferral_id AND p.inbox_id = t.inbox_id \
             WHERE t.origin = 'system' AND t.kind = 'follow_up' AND t.status = 'active' AND t.note = 'approval expiry' \
             AND t.thread_id = p.thread_id AND t.next_fire_at = p.expires_at AND t.scheduled_at = p.expires_at"
        )
        .await,
        2
    );
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM timer").await, 2);

    // One exempt approval request per call, with its payload, subject and body, and one exempt
    // delivery per channel.
    let subject = format!("Approval needed: {} wants to run send_mail", u(AGENT));
    assert_eq!(
        n(
            &s.db,
            &format!(
                "SELECT count(*) AS n FROM outbox_message m JOIN pending_tool_call p ON m.payload->>'pending_call' = p.id::text \
                 JOIN run r ON r.id = m.run_id \
                 WHERE m.kind = 'approval_request' AND m.pacing_exempt AND m.subject = '{subject}' AND m.thread_id = r.thread_id \
                 AND m.payload->>'kind' = 'approval_request' AND m.payload->>'deferral_id' = p.deferral_id \
                 AND m.payload->>'args_hash' = encode(p.args_hash, 'hex') \
                 AND m.payload->>'approval_url' = '{BASE_URL}/' || (m.payload->>'token') \
                 AND m.payload->>'expires_at' = to_char(p.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
                 AND m.payload->>'inbox_prn' = '{inbox_prn}' AND m.payload->>'agent_name' = '{agent}' \
                 AND position(m.payload->>'approval_url' IN m.body) > 0",
                inbox_prn = InboxId::new(u(ORG), u(INBOX)).as_prn().canonical(),
                agent = u(AGENT),
            )
        )
        .await,
        2
    );
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE exempt AND state = 'pending'").await, 4);
}

#[tokio::test]
async fn the_request_does_not_count_as_a_report() {
    let Some(mut s) = setup().await else { return };
    let record = deferred_record(&s, two_calls()).await;
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(text(&s.db, "SELECT report AS s FROM run").await.as_deref(), Some("silent"));

    // A second inbox: a deferred run that also sent one message reports `message`.
    let Some(mut s) = setup().await else { return };
    let mut record = deferred_record(&s, two_calls()).await;
    let mut ws = OutboxWorkspace::new(5, true, Arc::new(MintIds));
    ws.queue(None, "a message".to_owned(), jiff::Timestamp::now()).expect("queue");
    record.outbox = ws.take();
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(text(&s.db, "SELECT report AS s FROM run").await.as_deref(), Some("message"));
}

#[tokio::test]
async fn the_request_is_outside_the_message_limit() {
    let Some(mut s) = setup().await else { return };
    // `outbox.max_messages_per_run = 1`: the model sends its one message.
    let mut ws = OutboxWorkspace::new(1, true, Arc::new(MintIds));
    ws.queue(Some("s".to_owned()), "the one message".to_owned(), jiff::Timestamp::now()).expect("queue");
    assert!(ws.queue(None, "a second message".to_owned(), jiff::Timestamp::now()).is_err(), "the limit holds for the model");
    let mut record = deferred_record(&s, two_calls()).await;
    record.outbox = ws.take();
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message WHERE kind = 'message' AND NOT pacing_exempt").await, 1);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message WHERE kind = 'approval_request'").await, 2);
}

#[tokio::test]
async fn the_counter_has_a_kind_label() {
    let Some(mut s) = setup().await else { return };
    let mut record = deferred_record(&s, two_calls()).await;
    let mut ws = OutboxWorkspace::new(5, true, Arc::new(MintIds));
    ws.queue(None, "a message".to_owned(), jiff::Timestamp::now()).expect("queue");
    record.outbox = ws.take();
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    let series = snapshot(&recorder);
    let messages: Vec<_> = series
        .iter()
        .filter(|(k, _, _)| k == names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL)
        .map(|(_, l, v)| (l.as_str(), *v))
        .collect();
    assert!(messages.contains(&("message", 1)), "{messages:?}");
    assert!(messages.contains(&("approval_request", 2)), "{messages:?}");
    assert_eq!(messages.len(), 2, "every series has the kind label: {messages:?}");
}

/// C46: the hash of the worker, over the stored form of the session row, equals the hash of the
/// arguments that `jsonb` gives back.
#[tokio::test]
async fn the_stored_form_hash_matches() {
    let Some(mut s) = setup().await else { return };
    let raw: Value = serde_json::from_str(r#"{"one":1.0,"hundred":1e2,"nul":"a\u0000b","nested":{"z":[1.5,-0.0,true],"a":null}}"#).expect("json");
    let record = deferred_record(&s, vec![deferred("d1", raw.clone(), json!({}))]).await;
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");

    let stored: Value = serde_json::from_str(&text(&s.db, "SELECT (payload->'args')::text AS s FROM session_event WHERE kind = 'tool_deferred'").await.expect("args")).expect("stored json");
    let row_hash = text(&s.db, "SELECT encode(args_hash, 'hex') AS s FROM pending_tool_call").await.expect("hash");
    assert_eq!(row_hash, args_hash(&stored).to_hex());
    // The stored form is not the in-memory form: the U+0000 is gone.
    assert_ne!(stored, raw);

    // A duplicate key cannot be in a `serde_json::Value`, so it enters as raw JSON text. `jsonb`
    // and serde_json both keep the last value, so the two hashes agree.
    let raw_text = r#"{"k":1,"b":1e2,"k":{"y":2.50,"x":1}}"#;
    let back = text(&s.db, &format!("SELECT '{raw_text}'::jsonb::text AS s")).await.expect("jsonb text");
    let from_jsonb: Value = serde_json::from_str(&back).expect("jsonb json");
    let in_memory: Value = serde_json::from_str(raw_text).expect("serde json");
    assert_eq!(args_hash(&from_jsonb), args_hash(&in_memory));
    assert_eq!(from_jsonb["k"], json!({"x": 1, "y": 2.5}));
}

/// C46 with a duplicate key: a `tool_deferred` row whose args are raw `jsonb` text with a
/// duplicate key. The hash of the args as `jsonb` gives them back is the hash that the commit
/// stores, and `jsonb` kept the last value of the key, as serde_json does.
#[tokio::test]
async fn a_duplicate_key_in_the_stored_args_hashes_the_stored_form() {
    let Some(mut s) = setup().await else { return };
    let raw_args = r#"{"k":1,"b":1e2,"k":{"y":2.50,"x":1}}"#;
    let payload =
        format!(r#"{{"type":"tool_deferred","deferral_id":"d1","call_id":"call_d1","name":"send_mail","args":{raw_args},"prompt":"The prompt.","handoff_path":[],"ts":"2026-12-15T10:00:00Z"}}"#);
    s.db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO session_event (inbox_id, thread_id, sequence, run_id, kind, payload) VALUES ($1, $2, 0, $3, 'tool_deferred', $4::jsonb)",
        [u(INBOX).into(), s.claim.thread.uuid().into(), s.claim.run.uuid().into(), payload.into()],
    ))
    .await
    .expect("insert the raw row");
    // Read the row back as the resolution step does: the args of the stored row.
    let stored: Value = serde_json::from_str(&text(&s.db, "SELECT (payload->'args')::text AS s FROM session_event WHERE kind = 'tool_deferred'").await.expect("args")).expect("stored json");
    assert_eq!(stored, json!({"b": 100, "k": {"x": 1, "y": 2.5}}), "jsonb keeps the last value of a duplicate key");

    let (_, mut call) = deferred("d1", json!({}), json!({}));
    call.args_hash = args_hash(&stored);
    let mut record = deferred_record(&s, vec![]).await;
    record.class = RunClass::Deferred {
        output: None,
        usage: RunUsage::default(),
        calls: vec![call],
    };
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");

    let row_hash = text(&s.db, "SELECT encode(args_hash, 'hex') AS s FROM pending_tool_call WHERE deferral_id = 'd1'").await.expect("hash");
    let reread: Value = serde_json::from_str(&text(&s.db, "SELECT (payload->'args')::text AS s FROM session_event WHERE kind = 'tool_deferred'").await.expect("args")).expect("json");
    assert_eq!(row_hash, args_hash(&reread).to_hex(), "the row hash is the hash of the stored form");
    let in_memory: Value = serde_json::from_str(raw_args).expect("serde json");
    assert_eq!(row_hash, args_hash(&in_memory).to_hex(), "serde_json also keeps the last value");
}

/// A3: the raw arguments are only in the session. The row, the timer and the outbox message hold
/// the redacted copy and the hash.
#[tokio::test]
async fn no_raw_args_outside_the_session() {
    let Some(mut s) = setup().await else { return };
    let raw = json!({"api_key": "sk-SECRET-4242", "raw_only": "RAW-MARKER-77"});
    let record = deferred_record(&s, vec![deferred("d1", raw, json!({"api_key": "[REDACTED]"}))]).await;
    committer_on(&s.db, Some(APPROVAL_TTL_SECS)).commit_record(&mut s.handle, record).await.expect("commit");
    for marker in ["sk-SECRET-4242", "RAW-MARKER-77"] {
        for table in ["pending_tool_call", "outbox_message", "timer", "outbox_delivery", "run"] {
            let sql = format!("SELECT count(*) AS n FROM {table} x WHERE position('{marker}' IN to_jsonb(x)::text) > 0");
            assert_eq!(n(&s.db, &sql).await, 0, "{marker} in {table}");
        }
        let in_session = format!("SELECT count(*) AS n FROM session_event x WHERE kind = 'tool_deferred' AND position('{marker}' IN to_jsonb(x)::text) > 0");
        assert_eq!(n(&s.db, &in_session).await, 1, "{marker} in the session");
    }
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM outbox_message WHERE position('[REDACTED]' IN body) > 0 AND payload->>'display_args' = '{\"api_key\":\"[REDACTED]\"}'"
        )
        .await,
        1
    );
}

#[tokio::test]
async fn a_duplicate_deferral_id_rolls_back() {
    let Some(mut s) = setup().await else { return };
    let calls = vec![deferred("d1", json!({"n": 1}), json!({"n": 1})), deferred("d1", json!({"n": 2}), json!({"n": 2}))];
    let record = deferred_record(&s, calls).await;
    let err = committer_on(&s.db, Some(APPROVAL_TTL_SECS))
        .commit_record(&mut s.handle, record)
        .await
        .expect_err("a duplicate is refused");
    assert!(matches!(&err, CommitError::Refused(text) if text.contains("deferral id")), "{err:?}");
    assert_nothing_written(&s.db).await;
}

/// A deferred end on a host with no `[approvals]` is a host defect: the commit refuses it and
/// writes nothing. The worker then commits a deterministic failure with the text.
#[tokio::test]
async fn a_deferred_run_with_no_issuer_is_refused() {
    let Some(mut s) = setup().await else { return };
    let record = deferred_record(&s, two_calls()).await;
    let err = committer_on(&s.db, None).commit_record(&mut s.handle, record).await.expect_err("no issuer");
    assert_eq!(err, CommitError::Refused("a deferred run needs [approvals]".to_owned()));
    assert_nothing_written(&s.db).await;
}

/// The expiry timer is not an agent timer: a TTL far past a one-day horizon commits, and the
/// agent cap and the agent budget count none of the expiry timers.
#[tokio::test]
async fn the_expiry_timer_ignores_the_agent_timer_limits() {
    let Some(mut s) = setup().await else { return };
    let thirty_days = 2_592_000;
    let record = deferred_record(&s, two_calls()).await;
    committer_on(&s.db, Some(thirty_days)).commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM timer WHERE origin = 'system' AND status = 'active' AND next_fire_at > now() + interval '29 days'"
        )
        .await,
        2
    );
    let store = PgTimerStore::new(s.db.clone(), Arc::new(BundledTzResolver::new()));
    let inbox = InboxId::new(u(ORG), u(INBOX));
    assert!(store.active_agent_ids(&inbox).await.expect("ids").is_empty(), "the agent cap counts no expiry timer");
    assert_eq!(
        store.count_agent_created_since(&inbox, jiff::Timestamp::UNIX_EPOCH).await.expect("count"),
        0,
        "the agent budget counts no expiry timer"
    );
    assert_eq!(store.list_active(&inbox, TimerOrigin::System).await.expect("list").len(), 2);
}
