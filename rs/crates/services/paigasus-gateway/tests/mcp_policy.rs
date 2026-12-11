// SPDX-License-Identifier: Apache-2.0

//! The tool decisions of the MCP proxy (SMA-756 §§ 5.5.2, 5.5.3, 5.5.6, 5.6, 5.7): the
//! `tools/list` filter, the `tools/call` decision before the send, the modes, the fail settings,
//! the floor, the request facts, the history session and the decision records.
//!
//! The real router, auth middleware, proxy, policy cache (with a real floor), Cedar decider (with
//! the built-in detectors), memory history and decision recorder run against a fake IAM, an
//! in-memory policy source and the fake MCP server of `support::mcp_mock` on `[::1]`. The address
//! rule is the one of `tests/mcp_proxy.rs`: the test org has the private target `::1/128` and the
//! clients get no dependency address.

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::detectors::BuiltInDetector;
use paigasus_gateway::adapters::history::memory::MemorySessionStore;
use paigasus_gateway::adapters::history::{HistoryKey, HmacHistoryDigester};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError};
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::detectors::DetectorPipeline;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, StreamCounter};
use paigasus_gateway::application::tool_history::ToolHistory;
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{DETECTOR_MARGIN_MS, DetectorSettings, McpConfig, PrivateTarget};
use paigasus_gateway::domain::decision_log::{DecisionLog, OsEntropy};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::tool_history::{EventKind, EventVerdict, Scope};
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies, TenantSettings};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::decision_log::{AppliedEffect, DecisionRecord, Prevention, RecordedAction, Side};
use paigasus_gateway_core::{OnUnavailable, TenantMode};
use paigasus_observability::names;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use secrecy::SecretString;
use serde_json::{Value, json};
use support::limits::{Sent, openai};
use support::mcp_mock::{McpMock, McpRecorded, Reply};
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const ALICE: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001";
const BOB: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000002";
/// The caller keys: each one is a principal with its key id.
const ALICE_KEY: &str = "pgs_sk_alice";
const BOB_KEY: &str = "pgs_sk_bob";
const VERSION: &str = "2025-11-25";
const HISTORY_KEY: &str = "0123456789abcdef0123456789abcdef-mcp";

/// The floor: `github.rm` is denied for every input, in every mode.
const FLOOR: &str = r#"@id("floor-rm") forbid(principal, action == Pgs::Gateway::Action::"github.rm", resource);"#;
/// The tenant: every catalog tool is allowed, nothing else (parent `Unregistered`).
const PERMIT_CATALOG: &str = r#"@id("catalog") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);"#;
/// `PERMIT_CATALOG` and a forbid on `github.search`.
const FORBID_SEARCH: &str = r#"@id("catalog") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);
@id("no-search") forbid(principal, action == Pgs::Gateway::Action::"github.search", resource);"#;

// --- the fakes ---------------------------------------------------------------------------------

/// Two API-key callers of org A. Every action is allowed.
struct TwoCallers;

#[async_trait::async_trait]
impl Iam for TwoCallers {
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        let (principal, key) = match token {
            ALICE_KEY => (ALICE, "key-alice"),
            BOB_KEY => (BOB, "key-bob"),
            _ => return Err(IamError::Rpc(Status::unauthenticated("unknown key"))),
        };
        Ok(IntrospectApiKeyResponse {
            principal_prn: principal.to_owned(),
            status: "active".to_owned(),
            key_id: key.to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: ORG_A_PRN.to_owned(),
        })
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("the MCP routes never export")
    }

    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(true)
    }

    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not a token")))
    }
}

/// The floor, the tenant set, its settings and the registry of org A, in memory.
struct Source {
    floor: String,
    floor_fails: AtomicBool,
    tenant: String,
    catalog: Vec<String>,
    settings: Option<TenantSettings>,
    routes: Vec<McpRoute>,
}

#[async_trait::async_trait]
impl PolicySource for Source {
    async fn floor(&self) -> Result<PolicyText, SourceError> {
        if self.floor_fails.load(Ordering::SeqCst) {
            return Err(SourceError::Io("the floor is down".to_owned()));
        }
        Ok(PolicyText {
            text: self.floor.clone(),
            version: "f1".to_owned(),
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
        })
    }

    async fn tenant(&self, _org: Uuid) -> Result<TenantPolicies, SourceError> {
        Ok(TenantPolicies {
            text: self.tenant.clone(),
            catalog: self.catalog.clone(),
            version: "v1".to_owned(),
            settings: self.settings.clone(),
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
            mcp_servers: self.routes.clone(),
        })
    }
}

/// A decision log that keeps every record.
#[derive(Default)]
struct Records(Mutex<Vec<DecisionRecord>>);

impl DecisionLog for Records {
    fn wants_digest(&self) -> bool {
        false
    }

    fn record(&self, record: DecisionRecord) {
        self.0.lock().unwrap().push(record);
    }
}

impl Records {
    fn all(&self) -> Vec<DecisionRecord> {
        self.0.lock().unwrap().clone()
    }

    fn side(&self, side: Side) -> Vec<DecisionRecord> {
        self.all().into_iter().filter(|r| r.side == side).collect()
    }
}

// --- the harness -------------------------------------------------------------------------------

struct Opts {
    tenant: &'static str,
    mode: Option<TenantMode>,
    tenant_fail: OnUnavailable,
    global: OnUnavailable,
    floor_fails: bool,
    /// The stream cap per principal.
    streams: u32,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            tenant: PERMIT_CATALOG,
            mode: Some(TenantMode::Enforce),
            tenant_fail: OnUnavailable::Closed,
            global: OnUnavailable::Closed,
            floor_fails: false,
            streams: 10,
        }
    }
}

struct Harness {
    app: Router,
    mock: McpMock,
    records: Arc<Records>,
    store: Arc<MemorySessionStore>,
    history: Arc<ToolHistory>,
}

/// The server answers `tools/list` with `tools` and `tools/call` with a text result.
fn server(tools: Value) -> impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static {
    move |r: &McpRecorded| {
        let id = r.json()["id"].clone();
        match r.rpc_method().as_deref() {
            Some("tools/list") => Reply::json(json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools.clone(), "nextCursor": "c2"}}).to_string()),
            Some("tools/call") => Reply::json(json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "ok"}]}}).to_string()),
            _ => Reply::status(202),
        }
    }
}

async fn harness(opts: Opts, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Harness {
    let mock = McpMock::start(script).await;
    let source = Arc::new(Source {
        floor: FLOOR.to_owned(),
        floor_fails: AtomicBool::new(opts.floor_fails),
        tenant: opts.tenant.to_owned(),
        catalog: ["github.search", "github.read", "github.rm"].map(str::to_owned).to_vec(),
        settings: opts.mode.map(|mode| TenantSettings {
            mode,
            on_unavailable: opts.tenant_fail,
            webhooks: Arc::from([]),
            judge: false,
        }),
        routes: vec![McpRoute {
            label: "github".to_owned(),
            label_key: "github".to_owned(),
            url: reqwest::Url::parse(&mock.url()).unwrap(),
        }],
    });
    let cfg = McpConfig {
        enabled: true,
        connect_timeout_ms: 1_000,
        private_target: vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["::1/128".to_owned()],
        }],
        ..McpConfig::default()
    };
    let clients = McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build");
    let digester = Arc::new(HmacHistoryDigester::new(Some(HistoryKey::new(SecretString::from(HISTORY_KEY.to_owned())).unwrap()), None).unwrap());
    let cache = PolicyCache::new(
        source,
        CacheSettings {
            refresh: Duration::from_secs(60),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(600),
            load_timeout: Duration::from_secs(2),
        },
        digester.clone(),
    );
    let store = Arc::new(MemorySessionStore::new());
    let history = Arc::new(ToolHistory::new(store.clone(), Arc::new(SystemClock), Arc::new(OsEntropy), Duration::from_secs(5), digester.clone()));
    let records = Arc::new(Records::default());
    let recorder = Arc::new(DecisionRecorder::new(records.clone(), Arc::new(SystemClock), Arc::new(OsEntropy), None));
    let detectors = DetectorSettings {
        enabled: true,
        timeout: Duration::from_secs(2),
        max_scan_bytes: 1 << 20,
        margin: Duration::from_millis(DETECTOR_MARGIN_MS),
    };
    let pipeline = Arc::new(DetectorPipeline::new(Arc::new(BuiltInDetector::new(detectors.max_scan_bytes)), Vec::new(), None, detectors.timeout));
    let decider = CedarDecider::new(recorder).with_history(history.clone()).with_detectors(pipeline, Duration::from_secs(10), detectors);
    let policy = McpPolicy {
        decider: Arc::new(decider),
        digester,
        on_policy_unavailable: opts.global,
        load_timeout: Duration::from_secs(2),
        detection: true,
    };
    let settings = McpSettings {
        max_request_bytes: cfg.max_request_bytes,
        max_response_bytes: cfg.max_response_bytes,
        registry_timeout: Duration::from_secs(2),
        sse_idle_timeout: Duration::from_secs(5),
        sse_max_stream: Duration::from_secs(60),
        max_event_bytes: cfg.max_event_bytes,
    };
    let proxy = McpProxy::new(clients, cache, StreamCounter::new(cfg.max_streams_per_org, opts.streams), settings, policy);
    let app = router(AppState {
        decision_trace: None,
        agent_export: None,
        agent_screen: None,
        mcp: Some(Arc::new(proxy)),
        iam: Arc::new(TwoCallers),
        openai: Arc::new(openai("http://127.0.0.1:1", Duration::from_secs(5))),
        max_request_bytes: 1_048_576,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
        },
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        anthropic: None,
        messages: None,
    });
    Harness { app, mock, records, store, history }
}

impl Harness {
    /// One `POST /mcp/github` as `key`, with `session` as `Mcp-Session-Id` when given. The history
    /// settle of the request has landed when this returns.
    async fn post_as(&self, key: &str, session: Option<&str>, body: &str) -> Sent {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp/github")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", VERSION);
        if let Some(s) = session {
            builder = builder.header("mcp-session-id", s);
        }
        let resp = self.app.clone().oneshot(builder.body(Body::from(body.to_owned())).unwrap()).await.expect("the router answers");
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
        self.history.tasks().close();
        self.history.tasks().wait().await;
        // A closed tracker refuses the settle of the next request.
        self.history.tasks().reopen();
        Sent { status, headers, body }
    }

    async fn post(&self, body: &str) -> Sent {
        self.post_as(ALICE_KEY, Some("s-1"), body).await
    }

    /// The `tools/call` requests that reached the server.
    fn calls_sent(&self) -> usize {
        self.mock.recorded().iter().filter(|r| r.rpc_method().as_deref() == Some("tools/call")).count()
    }
}

const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;

fn call(name: &str) -> String {
    json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": {"q": "x"}}}).to_string()
}

fn tools(names: &[&str]) -> Value {
    Value::Array(names.iter().map(|n| json!({"name": n, "inputSchema": {"type": "object"}})).collect())
}

/// The tool names of a `tools/list` answer.
fn listed(sent: &Sent) -> Vec<String> {
    let v = sent.json();
    assert_eq!(v["result"]["nextCursor"], "c2", "the cursor passes through: {v}");
    v["result"]["tools"]
        .as_array()
        .expect("a tools array")
        .iter()
        .map(|t| t["name"].as_str().unwrap_or("<none>").to_owned())
        .collect()
}

/// The answer is the notice result for `tool`, with the reason `code`.
fn assert_notice(sent: &Sent, tool: &str, code: &str) {
    assert_eq!(sent.status, StatusCode::OK);
    let v = sent.json();
    assert_eq!(v["id"], 7, "{v}");
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert!(v["result"].get("structuredContent").is_none(), "{v}");
    let text = v["result"]["content"][0]["text"].as_str().expect("a text item");
    assert!(text.starts_with(&format!("[paigasus] tool call \"{tool}\" was blocked ({code}). ref=")), "{text}");
}

/// The answer is the server's result.
fn assert_forwarded(sent: &Sent) {
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.json()["result"]["content"][0]["text"], "ok", "{}", sent.text());
}

/// The sum of the counter `name` over the series whose labels hold every pair of `labels`.
fn counter(snapshotter: &Snapshotter, name: &str, labels: &[(&str, &str)]) -> u64 {
    let mut total = 0;
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        if key.key().name() != name || !labels.iter().all(|(k, v)| key.key().labels().any(|l| l.key() == *k && l.value() == *v)) {
            continue;
        }
        if let DebugValue::Counter(n) = value {
            total += n;
        }
    }
    total
}

// --- tools/list --------------------------------------------------------------------------------

/// G3: a tool that the tenant catalog does not hold gets the parent `Unregistered`, which the
/// tenant set does not permit, so the client never sees it in enforce mode.
#[tokio::test]
async fn a_tool_outside_the_catalog_is_hidden_in_enforce() {
    let h = harness(Opts::default(), server(tools(&["search", "unknown"]))).await;
    let sent = h.post(LIST).await;
    assert_eq!(listed(&sent), ["search"]);
    let records = h.records.side(Side::Request);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!((records[0].tool.action_id.as_str(), records[0].applied), ("github.unknown", AppliedEffect::Block));
}

#[tokio::test]
async fn log_only_hides_nothing_and_records_what_it_would_hide() {
    let h = harness(
        Opts {
            mode: Some(TenantMode::LogOnly),
            ..Opts::default()
        },
        server(tools(&["search", "unknown"])),
    )
    .await;
    let sent = h.post(LIST).await;
    assert_eq!(listed(&sent), ["search", "unknown"]);
    let records = h.records.side(Side::Request);
    assert_eq!(records.len(), 1, "{records:?}");
    let r = &records[0];
    assert_eq!(
        (r.tool.action_id.as_str(), r.applied, r.request_action),
        ("github.unknown", AppliedEffect::Observe, Some(RecordedAction::RemoveDefinition))
    );
    assert_eq!(r.prevention, Prevention::NotApplicable);
}

#[tokio::test]
async fn off_hides_nothing_and_records_nothing() {
    let h = harness(
        Opts {
            mode: Some(TenantMode::Off),
            tenant: FORBID_SEARCH,
            ..Opts::default()
        },
        server(tools(&["search", "unknown"])),
    )
    .await;
    let sent = h.post(LIST).await;
    assert_eq!(listed(&sent), ["search", "unknown"]);
    assert!(h.records.all().is_empty(), "{:?}", h.records.all());
}

#[tokio::test]
async fn a_floor_forbid_hides_in_off_mode() {
    for mode in [TenantMode::Off, TenantMode::LogOnly, TenantMode::Enforce] {
        let h = harness(Opts { mode: Some(mode), ..Opts::default() }, server(tools(&["search", "rm"]))).await;
        let sent = h.post(LIST).await;
        assert_eq!(listed(&sent), ["search"], "{mode:?}");
        let records = h.records.side(Side::Request);
        assert_eq!(records.len(), 1, "{mode:?}: {records:?}");
        assert_eq!((records[0].tool.action_id.as_str(), records[0].applied), ("github.rm", AppliedEffect::Block), "{mode:?}");
    }
}

#[tokio::test]
async fn an_invalid_name_is_hidden_in_every_mode() {
    for mode in [TenantMode::Off, TenantMode::LogOnly, TenantMode::Enforce] {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let h = harness(
            Opts { mode: Some(mode), ..Opts::default() },
            server(json!([{"name": "search"}, {"name": "bad name"}, {"name": "x".repeat(129)}, {"title": "no name"}])),
        )
        .await;
        let sent = h.post(LIST).await;
        assert_eq!(listed(&sent), ["search"], "{mode:?}");
        assert_eq!(
            counter(&snapshotter, names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, &[("mode", mode.as_str()), ("reason", "invalid_name")]),
            3,
            "{mode:?}"
        );
        assert!(h.records.all().is_empty(), "{mode:?}: an invalid name is not a policy decision");
    }
}

#[tokio::test]
async fn search_and_upper_search_both_get_name_collision() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(Opts::default(), server(tools(&["search", "Search", "read"]))).await;
    let sent = h.post(LIST).await;
    // Both are catalog names under the name key: the optimistic evaluation keeps them.
    assert_eq!(listed(&sent), ["search", "Search", "read"]);
    let found = counter(&snapshotter, names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL, &[("side", "request"), ("kind", "name_collision")]);
    assert_eq!(found, 2, "one finding for each tool of the pair");
}

#[tokio::test]
async fn each_hidden_tool_gives_one_remove_definition_record() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(Opts::default(), server(tools(&["rm", "search", "u1", "u2"]))).await;
    let sent = h.post(LIST).await;
    assert_eq!(listed(&sent), ["search"]);
    let records = h.records.side(Side::Request);
    let got: Vec<(&str, &str, Option<RecordedAction>)> = records.iter().map(|r| (r.tool.namespace.as_str(), r.tool.name.as_str(), r.request_action)).collect();
    let remove = Some(RecordedAction::RemoveDefinition);
    assert_eq!(got, [("github", "rm", remove), ("github", "u1", remove), ("github", "u2", remove)]);
    for r in &records {
        assert_eq!((r.ingress.as_str(), r.prevention, r.session.turn), ("mcp", Prevention::Prevented, 0));
    }
    assert_eq!(counter(&snapshotter, names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, &[("mode", "enforce"), ("reason", "policy")]), 3);
}

/// The list decision applies to an SSE answer too.
#[tokio::test]
async fn a_list_on_sse_is_filtered_too() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        let id = r.json()["id"].clone();
        let msg = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools(&["search", "unknown"])}});
        Reply::sse(format!("data: {msg}\n\n"))
    })
    .await;
    let sent = h.post(LIST).await;
    let text = sent.text();
    let data: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
    assert_eq!(data.len(), 1, "{text}");
    let v: Value = serde_json::from_str(data[0]).unwrap();
    let names: Vec<&str> = v["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search"]);
}

// --- tools/call --------------------------------------------------------------------------------

/// Review Focus 3 (G4): a tool that the list hides, called by its name or by a case variant of a
/// catalog name, gets the notice result, and the server gets no `tools/call`.
#[tokio::test]
async fn a_hidden_tool_called_by_name_never_reaches_the_server() {
    let h = harness(
        Opts {
            tenant: FORBID_SEARCH,
            ..Opts::default()
        },
        server(tools(&["search", "read"])),
    )
    .await;
    assert_eq!(listed(&h.post(LIST).await), ["read"]);
    for name in ["search", "Search", "SEARCH", "unknown", "rm"] {
        let sent = h.post(&call(name)).await;
        assert_notice(&sent, &format!("github.{name}"), "policy");
    }
    assert_eq!(h.calls_sent(), 0, "no tools/call reached the server");
    // A visible tool is forwarded.
    assert_forwarded(&h.post(&call("read")).await);
    assert_eq!(h.calls_sent(), 1);
}

#[tokio::test]
async fn a_malformed_call_gets_its_json_rpc_error_and_is_not_forwarded() {
    let h = harness(Opts::default(), server(tools(&[]))).await;
    for params in [r#"{"name":5}"#, r#"{"name":"search","arguments":[1]}"#, r#"{"name":"search","task":{}}"#] {
        let sent = h.post(&format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{params}}}"#)).await;
        assert_eq!(sent.json()["error"]["code"], -32602, "{params}: {}", sent.text());
    }
    assert_eq!(h.calls_sent(), 0);
    assert!(h.records.all().is_empty(), "no decision was made");
}

#[tokio::test]
async fn a_denied_call_in_log_only_is_forwarded_and_recorded() {
    let h = harness(
        Opts {
            tenant: FORBID_SEARCH,
            mode: Some(TenantMode::LogOnly),
            ..Opts::default()
        },
        server(tools(&[])),
    )
    .await;
    assert_forwarded(&h.post(&call("search")).await);
    assert_eq!(h.calls_sent(), 1);
    let records = h.records.side(Side::Response);
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].applied, records[0].prevention), (AppliedEffect::Observe, Prevention::NotApplicable));
}

/// A floor deny is enforced in every mode, on `tools/call` too (§ 5.5.6).
#[tokio::test]
async fn a_floor_deny_blocks_the_call_in_every_mode() {
    for mode in [TenantMode::Off, TenantMode::LogOnly, TenantMode::Enforce] {
        let h = harness(Opts { mode: Some(mode), ..Opts::default() }, server(tools(&[]))).await;
        assert_notice(&h.post(&call("rm")).await, "github.rm", "policy");
        assert_eq!(h.calls_sent(), 0, "{mode:?}");
    }
}

/// The tenant set does not compile, so the tenant part is unavailable: the tenant's own fail setting
/// decides, not the global one.
#[tokio::test]
async fn policy_unavailable_follows_the_tenant_fail_setting() {
    for (tenant_fail, global, forwarded) in [(OnUnavailable::Open, OnUnavailable::Closed, true), (OnUnavailable::Closed, OnUnavailable::Open, false)] {
        let h = harness(
            Opts {
                tenant: "this is not cedar",
                tenant_fail,
                global,
                ..Opts::default()
            },
            server(tools(&[])),
        )
        .await;
        let sent = h.post(&call("search")).await;
        if forwarded {
            assert_forwarded(&sent);
            assert_eq!(h.calls_sent(), 1);
        } else {
            assert_notice(&sent, "github.search", "policy-unavailable");
            assert_eq!(h.calls_sent(), 0);
        }
    }
}

/// The floor is down: the GLOBAL floor fail setting decides, whatever the tenant says (§ 5.5.6).
#[tokio::test]
async fn a_floor_outage_follows_the_global_floor_setting() {
    for (tenant_fail, global, forwarded) in [(OnUnavailable::Closed, OnUnavailable::Open, true), (OnUnavailable::Open, OnUnavailable::Closed, false)] {
        let h = harness(
            Opts {
                floor_fails: true,
                tenant_fail,
                global,
                ..Opts::default()
            },
            server(tools(&[])),
        )
        .await;
        let sent = h.post(&call("search")).await;
        if forwarded {
            assert_forwarded(&sent);
            assert_eq!(h.calls_sent(), 1);
        } else {
            assert_notice(&sent, "github.search", "policy-unavailable");
            assert_eq!(h.calls_sent(), 0);
        }
    }
}

/// § 5.6: `context.request.key` is the API key id of the caller.
#[tokio::test]
async fn a_key_level_forbid_applies_on_the_mcp_path() {
    let tenant = r#"@id("all") permit(principal, action, resource);
@id("key") forbid(principal, action, resource) when { context.request.key == "key-alice" };"#;
    let h = harness(Opts { tenant, ..Opts::default() }, server(tools(&[]))).await;
    assert_notice(&h.post_as(ALICE_KEY, Some("s-1"), &call("search")).await, "github.search", "policy");
    assert_forwarded(&h.post_as(BOB_KEY, Some("s-1"), &call("search")).await);
    assert_eq!(h.calls_sent(), 1);
}

/// § 5.5.3, § 5.4.4: the model is the empty string, the turn is 0, and the ingress is `mcp`.
#[tokio::test]
async fn the_model_is_empty_and_the_turn_is_zero() {
    let tenant = r#"@id("mcp") permit(principal, action, resource) when { context.request.model == "" && context.session.turn == 0 && context.request.ingress == "mcp" };"#;
    let h = harness(Opts { tenant, ..Opts::default() }, server(tools(&[]))).await;
    assert_forwarded(&h.post(&call("search")).await);
    // The same facts in a forbid: it denies.
    let tenant = r#"@id("all") permit(principal, action, resource);
@id("mcp") forbid(principal, action, resource) when { context.request.model == "" && context.session.turn == 0 };"#;
    let h = harness(Opts { tenant, ..Opts::default() }, server(tools(&[]))).await;
    assert_notice(&h.post(&call("search")).await, "github.search", "policy");
}

/// The built-in call detectors run on the MCP path (§ 5.5.5).
#[tokio::test]
async fn a_built_in_call_finding_reaches_the_decision() {
    let tenant = r#"@id("all") permit(principal, action, resource);
@id("secret") forbid(principal, action, resource) when { context.findings.contains("secret_in_args") };"#;
    let h = harness(Opts { tenant, ..Opts::default() }, server(tools(&[]))).await;
    let secret = ["AKIA", "ABCDEFGHIJKLMNOP"].concat();
    let body = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "search", "arguments": {"k": secret}}}).to_string();
    assert_notice(&h.post(&body).await, "github.search", "policy");
    assert_forwarded(&h.post(&call("search")).await);
}

// --- the history session and the records -------------------------------------------------------

/// The session id of the record of each answer, in order.
fn sessions(h: &Harness) -> Vec<String> {
    h.records.side(Side::Response).into_iter().map(|r| r.session.id).collect()
}

#[tokio::test]
async fn two_principals_with_one_server_session_get_two_history_sessions() {
    let h = harness(Opts::default(), server(tools(&[]))).await;
    assert_forwarded(&h.post_as(ALICE_KEY, Some("shared"), &call("search")).await);
    assert_forwarded(&h.post_as(BOB_KEY, Some("shared"), &call("search")).await);
    assert_forwarded(&h.post_as(ALICE_KEY, Some("shared"), &call("search")).await);
    let s = sessions(&h);
    assert_eq!(s.len(), 3);
    assert_ne!(s[0], s[1], "two principals never share a history session");
    assert_eq!(s[0], s[2], "one principal keeps its session");
    assert_eq!(Uuid::parse_str(&s[0]).unwrap().get_version_num(), 8);
    // The history holds the call events under each session: pending before the decision, then
    // settled `allow`, with the qualified name.
    let alice = h.store.events(ORG_A, Scope::Session, &s[0], "github.search");
    assert_eq!(alice.len(), 2, "{alice:?}");
    assert!(alice.iter().all(|e| e.kind == EventKind::Call && e.verdict == EventVerdict::Allow), "{alice:?}");
    assert_eq!(h.store.events(ORG_A, Scope::Session, &s[1], "github.search").len(), 1);
    // The event id is the decision id of the record, never a client value.
    let ids: Vec<Uuid> = h.records.side(Side::Response).iter().map(|r| r.decision_id).collect();
    assert!(alice.iter().all(|e| ids.contains(&e.id)), "{alice:?} {ids:?}");
}

#[tokio::test]
async fn a_stateless_server_makes_each_request_its_own_session() {
    let h = harness(Opts::default(), server(tools(&[]))).await;
    assert_forwarded(&h.post_as(ALICE_KEY, None, &call("search")).await);
    assert_forwarded(&h.post_as(ALICE_KEY, None, &call("search")).await);
    let s = sessions(&h);
    assert_eq!(s.len(), 2);
    assert_ne!(s[0], s[1]);
    assert_eq!(Uuid::parse_str(&s[0]).unwrap().get_version_num(), 4);
}

/// § 5.7: the record of a call has ingress `mcp`, the label as namespace and the bare name. The
/// gateway itself stops a denied call (the notice result), so the record says it was prevented.
#[tokio::test]
async fn the_call_record_has_ingress_mcp_and_the_label_as_namespace() {
    let h = harness(
        Opts {
            tenant: FORBID_SEARCH,
            ..Opts::default()
        },
        server(tools(&[])),
    )
    .await;
    let sent = h.post(&call("search")).await;
    assert_notice(&sent, "github.search", "policy");
    let records = h.records.side(Side::Response);
    assert_eq!(records.len(), 1);
    let r = &records[0];
    assert_eq!((r.ingress.as_str(), r.model.as_str()), ("mcp", ""));
    assert_eq!((r.tool.namespace.as_str(), r.tool.name.as_str(), r.tool.action_id.as_str()), ("github", "search", "github.search"));
    assert_eq!((r.tool.call_id.as_str(), r.tool.kind.as_str()), ("", "function"));
    assert_eq!((r.applied, r.prevention), (AppliedEffect::Block, Prevention::Prevented));
    assert_eq!((r.api_key_id.as_deref(), r.scope_prn.as_str(), r.principal_prn.as_str()), (Some("key-alice"), ORG_A_PRN, ALICE));
    assert!(r.cedar.is_some(), "the Cedar detail is recorded");
    // The notice names the record.
    let text = sent.json()["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.ends_with(&format!("ref={}", r.decision_id.hyphenated())), "{text}");
    // The denied event is settled `deny` in the history.
    let events = h.store.events(ORG_A, Scope::Session, &r.session.id, "github.search");
    assert_eq!(events.iter().map(|e| (e.id, e.verdict)).collect::<Vec<_>>(), [(r.decision_id, EventVerdict::Deny)]);
}

#[tokio::test]
async fn an_allowed_call_is_counted_as_forwarded_and_a_notice_as_refused() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(
        Opts {
            tenant: FORBID_SEARCH,
            ..Opts::default()
        },
        server(tools(&[])),
    )
    .await;
    h.post(&call("search")).await;
    h.post(&call("read")).await;
    // One snapshot: the debugging recorder resets what it reads.
    let mut got: HashMap<String, u64> = HashMap::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let label = |n: &str| key.key().labels().find(|l| l.key() == n).map(|l| l.value().to_owned()).unwrap_or_default();
        if key.key().name() == names::GATEWAY_MCP_MESSAGES_TOTAL
            && label("class") == "tools_call"
            && label("direction") == "to_server"
            && let DebugValue::Counter(n) = value
        {
            *got.entry(label("outcome")).or_insert(0) += n;
        }
    }
    assert_eq!(got, HashMap::from([("refused".to_owned(), 1), ("forwarded".to_owned(), 1)]));
}

// --- fix round 1 -------------------------------------------------------------------------------

const PERMIT_ALL: &str = r#"@id("all") permit(principal, action, resource);"#;

/// The answer is the notice result of a hidden tool with no reference: no decision was made.
fn assert_unreferenced_notice(sent: &Sent) {
    assert_eq!(sent.status, StatusCode::OK);
    let v = sent.json();
    assert_eq!((v["id"].clone(), v["result"]["isError"].clone()), (json!(7), json!(true)), "{v}");
    let text = v["result"]["content"][0]["text"].as_str().expect("a text item");
    assert!(text.starts_with("[paigasus] tool call \"github."), "{text}");
    assert!(text.ends_with("was blocked (policy)."), "no ref: {text}");
}

/// § 5.1.3: a call whose name is outside the MCP name grammar is refused in every mode, also under
/// a tenant permit for every action. Nothing is recorded, and the server gets no `tools/call`.
#[tokio::test]
async fn an_invalid_call_name_is_refused_in_every_mode() {
    let bad = ["bad name".to_owned(), "x".repeat(129), "search\u{200b}".to_owned(), "search ".to_owned(), String::new()];
    for mode in [TenantMode::Off, TenantMode::LogOnly, TenantMode::Enforce] {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let h = harness(
            Opts {
                tenant: PERMIT_ALL,
                mode: Some(mode),
                ..Opts::default()
            },
            server(tools(&[])),
        )
        .await;
        for name in &bad {
            assert_unreferenced_notice(&h.post(&call(name)).await);
        }
        assert_eq!(h.calls_sent(), 0, "{mode:?}");
        assert!(h.records.all().is_empty(), "{mode:?}: {:?}", h.records.all());
        assert_eq!(
            counter(&snapshotter, names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, &[("mode", mode.as_str()), ("reason", "invalid_name")]),
            bad.len() as u64,
            "{mode:?}"
        );
        // A valid name still forwards.
        assert_forwarded(&h.post(&call("search")).await);
    }
}

/// § 5.10: the stream slot comes before the decision, so a refused slot leaves no record, no
/// history event and no `forwarded` count.
#[tokio::test]
async fn a_full_stream_cap_refuses_a_call_before_the_decision() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(Opts { streams: 0, ..Opts::default() }, server(tools(&[]))).await;
    let sent = h.post(&call("search")).await;
    assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS, "{}", sent.text());
    assert_eq!(h.calls_sent(), 0);
    assert!(h.records.all().is_empty(), "{:?}", h.records.all());
    let forwarded = counter(
        &snapshotter,
        names::GATEWAY_MCP_MESSAGES_TOTAL,
        &[("direction", "to_server"), ("class", "tools_call"), ("outcome", "forwarded")],
    );
    assert_eq!(forwarded, 0);
}

/// Today's behaviour: with the floor down, the set is unavailable and the list hides only invalid
/// names, the floor tool `rm` included.
#[tokio::test]
async fn a_list_in_a_floor_outage_hides_only_invalid_names() {
    let h = harness(
        Opts { floor_fails: true, ..Opts::default() },
        server(json!([{"name": "search"}, {"name": "unknown"}, {"name": "rm"}, {"name": "bad name"}])),
    )
    .await;
    assert_eq!(listed(&h.post(LIST).await), ["search", "unknown", "rm"]);
    assert!(h.records.all().is_empty(), "{:?}", h.records.all());
}

/// Today's behaviour: with the tenant set unavailable (it does not compile), the tenant decides
/// nothing at list time; the floor still applies.
#[tokio::test]
async fn a_list_in_a_tenant_outage_hides_only_invalid_names_and_the_floor() {
    let h = harness(
        Opts {
            tenant: "this is not cedar",
            ..Opts::default()
        },
        server(json!([{"name": "search"}, {"name": "unknown"}, {"name": "rm"}, {"name": "bad name"}])),
    )
    .await;
    assert_eq!(listed(&h.post(LIST).await), ["search", "unknown"]);
}

/// Today's behaviour: a label-prefixed name is a valid MCP name, so it is decided as
/// `github.github.search`, which the catalog does not hold: enforce refuses it. A padded name is
/// outside the grammar and is refused with no decision.
#[tokio::test]
async fn a_prefixed_or_padded_call_name_is_refused() {
    let h = harness(Opts::default(), server(tools(&[]))).await;
    assert_notice(&h.post(&call("github.search")).await, "github.github.search", "policy");
    let records = h.records.side(Side::Response);
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].tool.name.as_str(), records[0].tool.action_id.as_str()), ("github.search", "github.github.search"));
    assert_unreferenced_notice(&h.post(&call("search ")).await);
    assert_eq!(h.records.all().len(), 1, "the padded name made no decision");
    assert_eq!(h.calls_sent(), 0);
}
