// SPDX-License-Identifier: Apache-2.0

//! The MCP 2026-07-28 request path of `/mcp/{label}` (SMA-934 spec § 5.1 to § 5.3, § 5.15): the era
//! selection, the header checks, the 405 of `GET` and `DELETE`, and D11. The real router, auth
//! middleware, proxy and MCP client run against a fake IAM, an in-memory registry source and the
//! fake MCP server of `support::mcp_mock` on `[::1]`. The address rule is the one of
//! `tests/mcp_proxy.rs`.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::history::memory::MemorySessionStore;
use paigasus_gateway::adapters::history::{HistoryKey, HmacHistoryDigester};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, ModernSettings, StreamCounter};
use paigasus_gateway::application::tool_history::ToolHistory;
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::decision_log::{DecisionLog, OsEntropy};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::OnUnavailable;
use paigasus_gateway_core::decision_log::{AppliedEffect, DecisionRecord, RecordedAction, Side};
use paigasus_observability::names;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use secrecy::SecretString;
use serde_json::{Value, json};
use support::limits::Sent;
use support::mcp_mock::{McpMock, McpRecorded, Reply};
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001";
const CALLER_KEY: &str = "pgs_sk_caller-key-9c1d";
const CRED: &str = "Bearer cred-7f3a";
const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";
const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
const LIST_RESULT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
const HISTORY_KEY: &str = "0123456789abcdef0123456789abcdef-mcp";
/// Every call is allowed: the proxy tests do not test the decisions.
const PERMIT_ALL: &str = r#"@id("all") permit(principal, action, resource);"#;
/// Every catalog tool is allowed, nothing else (parent `Unregistered`).
const PERMIT_CATALOG: &str = r#"@id("catalog") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);"#;

// --- the fakes ---------------------------------------------------------------------------------

/// An active API-key caller of `ORG_A` who may invoke MCP tools.
struct McpIam;

#[async_trait::async_trait]
impl Iam for McpIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        Ok(IntrospectApiKeyResponse {
            principal_prn: PRINCIPAL.to_owned(),
            status: "active".to_owned(),
            key_id: "key-mcp".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: ORG_A_PRN.to_owned(),
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("the MCP routes never export")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, _resource_prn: &str) -> Result<bool, IamError> {
        Ok(action == "InvokeMcpTool")
    }

    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not a token")))
    }
}

/// The registry, the tenant set and the catalog of `ORG_A`, in memory.
struct Registry {
    routes: HashMap<Uuid, Vec<McpRoute>>,
    tenant: &'static str,
    catalog: Vec<String>,
}

#[async_trait::async_trait]
impl PolicySource for Registry {
    async fn floor(&self) -> Result<PolicyText, SourceError> {
        Ok(PolicyText {
            text: String::new(),
            version: "f1".to_owned(),
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
        })
    }

    async fn tenant(&self, org: Uuid) -> Result<TenantPolicies, SourceError> {
        Ok(TenantPolicies {
            text: self.tenant.to_owned(),
            catalog: self.catalog.clone(),
            version: "v1".to_owned(),
            settings: None,
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
            mcp_servers: self.routes.get(&org).cloned().unwrap_or_default(),
        })
    }
}

fn route(label: &str, url: &str) -> McpRoute {
    McpRoute {
        label: label.to_owned(),
        label_key: label.to_ascii_lowercase(),
        url: reqwest::Url::parse(url).unwrap(),
    }
}

// --- the harness -------------------------------------------------------------------------------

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
    fn side(&self, side: Side) -> Vec<DecisionRecord> {
        self.0.lock().unwrap().iter().filter(|r| r.side == side).cloned().collect()
    }
}

struct Opts {
    modern: ModernSettings,
    tenant: &'static str,
    catalog: &'static [&'static str],
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            modern: ModernSettings::default(),
            tenant: PERMIT_ALL,
            catalog: &[],
        }
    }
}

struct Harness {
    app: Router,
    mock: McpMock,
    records: Arc<Records>,
}

async fn harness(opts: Opts, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Harness {
    let mock = McpMock::start(script).await;
    let routes = HashMap::from([(ORG_A, vec![route("github", &mock.url())])]);
    let registry = Arc::new(Registry {
        routes,
        tenant: opts.tenant,
        catalog: opts.catalog.iter().map(|c| (*c).to_owned()).collect(),
    });
    // A keyed digester: a legacy request with a client session gets a stable history session.
    let digester = Arc::new(HmacHistoryDigester::new(Some(HistoryKey::new(SecretString::from(HISTORY_KEY.to_owned())).unwrap()), None).unwrap());
    let cfg = McpConfig {
        enabled: true,
        connect_timeout_ms: 1_000,
        json_timeout_ms: 5_000,
        private_target: vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["::1/128".to_owned()],
        }],
        ..McpConfig::default()
    };
    // No dependency addresses: see the module doc of `tests/mcp_proxy.rs`.
    let clients = McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build");
    let cache = PolicyCache::new(
        registry,
        CacheSettings {
            refresh: Duration::from_secs(60),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(600),
            load_timeout: Duration::from_secs(2),
        },
        digester.clone(),
    );
    let settings = McpSettings {
        max_request_bytes: cfg.max_request_bytes,
        max_response_bytes: cfg.max_response_bytes,
        registry_timeout: Duration::from_secs(2),
        sse_idle_timeout: Duration::from_millis(cfg.sse_idle_timeout_ms),
        sse_max_stream: Duration::from_secs(cfg.sse_max_stream_secs),
        max_event_bytes: cfg.max_event_bytes,
        export_max_pages: 20,
        export_max_bytes: 4_194_304,
    };
    let records = Arc::new(Records::default());
    let recorder = Arc::new(DecisionRecorder::new(records.clone(), Arc::new(SystemClock), Arc::new(OsEntropy), None));
    let history = Arc::new(ToolHistory::new(
        Arc::new(MemorySessionStore::new()),
        Arc::new(SystemClock),
        Arc::new(OsEntropy),
        Duration::from_secs(5),
        digester.clone(),
    ));
    let policy = McpPolicy {
        decider: Arc::new(CedarDecider::new(recorder).with_history(history)),
        digester,
        on_policy_unavailable: OnUnavailable::Closed,
        load_timeout: Duration::from_secs(2),
        detection: true,
    };
    let streams = StreamCounter::new(cfg.max_streams_per_org, cfg.max_streams_per_principal);
    let proxy = McpProxy::new(clients, cache, streams, settings, policy).with_modern(opts.modern);
    let app = router(AppState {
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        decision_trace: None,
        agent_export: None,
        credential_test: None,
        agent_screen: None,
        mcp: Some(Arc::new(proxy)),
        iam: Arc::new(McpIam),
        clients: support::limits::clients("http://127.0.0.1:1", Duration::from_secs(5)),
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
        messages: None,
    });
    Harness { app, mock, records }
}

fn upstream_ok(_: &McpRecorded) -> Reply {
    Reply::json(LIST_RESULT)
}

async fn modern_harness() -> Harness {
    harness(Opts::default(), upstream_ok).await
}

async fn disabled_harness() -> Harness {
    let modern = ModernSettings {
        enabled: false,
        ..ModernSettings::default()
    };
    harness(Opts { modern, ..Opts::default() }, upstream_ok).await
}

/// A request with the caller key, the upstream credential and the given MCP headers. A header that
/// is given two times is sent two times.
fn request(method: &str, headers: &[(&str, &str)], body: &str) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri("/mcp/github")
        .header("authorization", format!("Bearer {CALLER_KEY}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("paigasus-upstream-authorization", CRED);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_owned())).unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> Sent {
    let resp = app.clone().oneshot(req).await.expect("the router answers");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

fn meta(version: &str) -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": version, "io.modelcontextprotocol/clientCapabilities": {}})
}

/// A valid modern request. A `_meta` in `params` replaces the default.
fn modern_body(method: &str, params: Value) -> String {
    let mut params = params;
    if params.get("_meta").is_none() {
        params["_meta"] = meta(MODERN);
    }
    json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string()
}

/// A modern `POST` whose headers say what `method` and `name` say.
fn modern(method: &str, name: Option<&str>, body: &str) -> Request<Body> {
    let mut headers = vec![("mcp-protocol-version", MODERN), ("mcp-method", method)];
    headers.extend(name.map(|n| ("mcp-name", n)));
    request("POST", &headers, body)
}

/// The JSON-RPC error answer of the modern path.
fn assert_refused(sent: &Sent, status: StatusCode, code: i64, id: Value, case: &str) {
    assert_eq!(sent.status, status, "{case}: {}", sent.text());
    let got = sent.json();
    assert_eq!(got["jsonrpc"], "2.0", "{case}: {got}");
    assert_eq!(got["error"]["code"], code, "{case}: {got}");
    assert_eq!(got["id"], id, "{case}: {got}");
    assert!(got["error"].get("data").is_none(), "{case}: {got}");
    assert_eq!(sent.header("mcp-session-id"), "", "{case}");
    assert_eq!(sent.header("cache-control"), "no-store", "{case}");
}

/// The phase 1 gateway envelope.
fn assert_envelope(sent: &Sent, case: &str) {
    assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{case}");
    let got = sent.json();
    assert_eq!(got["error"]["code"], "mcp-protocol-unsupported", "{case}: {got}");
    assert!(got.get("jsonrpc").is_none(), "{case}: the gateway envelope, not JSON-RPC: {got}");
}

// --- the kill switch (D13) ---------------------------------------------------------------------

/// Review Focus 5: with modern off, a 2026-07-28 client gets the gateway envelope, not a JSON-RPC
/// body, so it falls back to `initialize`.
#[tokio::test]
async fn modern_disabled_gives_the_phase_1_envelope() {
    let h = disabled_harness().await;
    for version in [MODERN, "2026-12-01"] {
        for body in [
            LIST,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"x"},"_meta":{"io.modelcontextprotocol/state":"abc"}}"#,
            "[]",
        ] {
            let sent = send(&h.app, request("POST", &[("mcp-protocol-version", version)], body)).await;
            assert_envelope(&sent, &format!("{version} {body}"));
        }
    }
    assert_eq!(h.mock.count(), 0);
}

// --- the era -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_later_unknown_version_gets_32022() {
    let h = modern_harness().await;
    for (body, id) in [(LIST, json!(1)), ("[]", Value::Null), ("not json", Value::Null)] {
        let sent = send(&h.app, request("POST", &[("mcp-protocol-version", "2026-12-01")], body)).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{body}: {}", sent.text());
        let got = sent.json();
        assert_eq!(got["id"], id, "{got}");
        assert_eq!(got["error"]["code"], -32022, "{got}");
        assert_eq!(got["error"]["data"]["supported"], json!(["2025-06-18", "2025-11-25", "2026-07-28"]));
        assert_eq!(got["error"]["data"]["requested"], "2026-12-01");
        assert_eq!(got["error"]["data"]["reason"], "mcp-protocol-unsupported");
    }
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn get_and_delete_with_the_modern_header_get_405() {
    let h = modern_harness().await;
    for method in ["GET", "DELETE"] {
        for extra in [None, Some(("last-event-id", "1"))] {
            let mut headers = vec![("mcp-protocol-version", MODERN)];
            headers.extend(extra);
            let sent = send(&h.app, request(method, &headers, "")).await;
            assert_eq!(sent.status, StatusCode::METHOD_NOT_ALLOWED, "{method} {extra:?}: {}", sent.text());
            assert_eq!(sent.header("allow"), "POST", "{method}");
            assert_eq!(sent.header("cache-control"), "no-store", "{method}");
            assert!(sent.body.is_empty(), "{method}: {}", sent.text());
        }
    }
    assert_eq!(h.mock.count(), 0);

    let off = disabled_harness().await;
    for method in ["GET", "DELETE"] {
        let sent = send(&off.app, request(method, &[("mcp-protocol-version", MODERN)], "")).await;
        assert_envelope(&sent, method);
    }
    assert_eq!(off.mock.count(), 0);
}

// --- D11 ---------------------------------------------------------------------------------------

#[tokio::test]
async fn d11_a_legacy_request_with_a_modern_meta_version_gets_32020() {
    let h = modern_harness().await;
    for (method, params) in [("tools/list", json!({})), ("tools/call", json!({"name": "echo"}))] {
        let body = modern_body(method, params);
        let sent = send(&h.app, request("POST", &[("mcp-protocol-version", LEGACY)], &body)).await;
        assert_refused(&sent, StatusCode::BAD_REQUEST, -32020, json!(7), method);
    }
    assert_eq!(h.mock.count(), 0);

    // The kill switch does not remove D11.
    let off = disabled_harness().await;
    let body = modern_body("tools/list", json!({}));
    let sent = send(&off.app, request("POST", &[("mcp-protocol-version", LEGACY)], &body)).await;
    assert_refused(&sent, StatusCode::BAD_REQUEST, -32020, json!(7), "modern off");
    assert_eq!(off.mock.count(), 0);
}

#[tokio::test]
async fn d11_initialize_is_not_checked() {
    let h = modern_harness().await;
    let body = modern_body("initialize", json!({"protocolVersion": LEGACY, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}));
    for headers in [&[][..], &[("mcp-protocol-version", MODERN)][..]] {
        let sent = send(&h.app, request("POST", headers, &body)).await;
        assert_ne!(sent.status, StatusCode::BAD_REQUEST, "{headers:?}: {}", sent.text());
    }
    assert_eq!(h.mock.count(), 2, "each initialize went upstream");
}

// --- the modern refusals -----------------------------------------------------------------------

#[tokio::test]
async fn the_section_5_2_refusals_reach_nothing_upstream() {
    let h = modern_harness().await;
    let list = modern_body("tools/list", json!({}));
    let call = |params: Value| modern_body("tools/call", params);
    let no_caps = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": MODERN}});
    let task_meta = {
        let mut m = meta(MODERN);
        m["io.modelcontextprotocol/related-task"] = json!({"taskId": "t"});
        json!({"name": "echo", "_meta": m})
    };
    let bad = StatusCode::BAD_REQUEST;
    let none = Value::Null;
    let cases: Vec<(&str, Request<Body>, StatusCode, i64, Value)> = vec![
        ("no _meta", modern("tools/list", None, LIST), bad, -32602, json!(1)),
        ("no clientCapabilities", modern("tools/list", None, &modern_body("tools/list", no_caps)), bad, -32602, json!(7)),
        (
            "inputResponses",
            modern("tools/call", Some("echo"), &call(json!({"name": "echo", "inputResponses": {"a": 1}}))),
            bad,
            -32602,
            json!(7),
        ),
        ("params.task", modern("tools/call", Some("echo"), &call(json!({"name": "echo", "task": {}}))), bad, -32602, json!(7)),
        ("related task", modern("tools/call", Some("echo"), &call(task_meta)), bad, -32602, json!(7)),
        ("header differs from body", modern("tools/call", None, &list), bad, -32020, json!(7)),
        ("no Mcp-Method", request("POST", &[("mcp-protocol-version", MODERN)], &list), bad, -32020, json!(7)),
        ("no Mcp-Name", modern("tools/call", None, &call(json!({"name": "echo"}))), bad, -32020, json!(7)),
        ("other Mcp-Name", modern("tools/call", Some("other"), &call(json!({"name": "echo"}))), bad, -32020, json!(7)),
        ("invalid base64", modern("tools/call", Some("=?base64?!?="), &call(json!({"name": "echo"}))), bad, -32020, json!(7)),
        (
            "other _meta version",
            modern("tools/list", None, &modern_body("tools/list", json!({"_meta": meta(LEGACY)}))),
            bad,
            -32020,
            json!(7),
        ),
        (
            "outside the allowlist",
            modern("resources/list", None, &modern_body("resources/list", json!({}))),
            StatusCode::NOT_FOUND,
            -32601,
            json!(7),
        ),
        ("batch", modern("tools/list", None, &format!("[{list}]")), bad, -32600, none.clone()),
        (
            "notification",
            modern("notifications/initialized", None, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            bad,
            -32600,
            none.clone(),
        ),
        ("response", modern("tools/list", None, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#), bad, -32600, none.clone()),
        ("malformed", modern("tools/list", None, "not json"), bad, -32600, none),
    ];
    for (case, req, status, code, id) in cases {
        let sent = send(&h.app, req).await;
        assert_refused(&sent, status, code, id, case);
    }
    assert_eq!(h.mock.count(), 0);
}

/// `tools/call` is the work of a later task: until then a checked call gets `-32603` and nothing
/// goes upstream.
#[tokio::test]
async fn a_checked_modern_call_is_not_forwarded_yet() {
    let h = modern_harness().await;
    let sent = send(&h.app, modern("tools/call", Some("echo"), &modern_body("tools/call", json!({"name": "echo"})))).await;
    let got = sent.json();
    assert_eq!(got["error"]["code"], -32603, "{got}");
    assert_eq!(got["error"]["data"]["reason"], "mcp-upstream-unavailable", "{got}");
    assert_eq!(got["id"], 7);
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn duplicate_headers_get_32020() {
    let h = modern_harness().await;
    let body = modern_body("tools/list", json!({}));
    for (case, headers) in [
        ("two Mcp-Method", vec![("mcp-protocol-version", MODERN), ("mcp-method", "tools/list"), ("mcp-method", "tools/list")]),
        (
            "two MCP-Protocol-Version",
            vec![("mcp-protocol-version", MODERN), ("mcp-protocol-version", MODERN), ("mcp-method", "tools/list")],
        ),
    ] {
        let sent = send(&h.app, request("POST", &headers, &body)).await;
        assert_refused(&sent, StatusCode::BAD_REQUEST, -32020, json!(7), case);
    }
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn subscriptions_listen_gets_404_32601() {
    let h = modern_harness().await;
    let body = modern_body("subscriptions/listen", json!({}));
    let sent = send(&h.app, modern("subscriptions/listen", None, &body)).await;
    assert_refused(&sent, StatusCode::NOT_FOUND, -32601, json!(7), "subscriptions/listen");
    assert_eq!(h.mock.count(), 0);
}

/// Review Focus 5, the refusal side: a client's session and resume headers change nothing, and the
/// answer has no session.
#[tokio::test]
async fn modern_requests_carry_only_the_checked_headers() {
    let h = modern_harness().await;
    let body = modern_body("subscriptions/listen", json!({}));
    let headers = [("mcp-protocol-version", MODERN), ("mcp-method", "subscriptions/listen")];
    let plain = send(&h.app, request("POST", &headers, &body)).await;
    let mut extra = headers.to_vec();
    extra.extend([("mcp-session-id", "s-client"), ("last-event-id", "9")]);
    let with = send(&h.app, request("POST", &extra, &body)).await;
    assert_eq!((with.status, &with.body), (plain.status, &plain.body));
    assert_eq!(with.header("mcp-session-id"), "");
    assert_eq!(h.mock.count(), 0);
}

// --- server/discover and tools/list (§ 5.6.1, § 5.7, § 5.10, § 5.11) ---------------------------

/// A tool entry of a `tools/list` page.
fn tool(name: &str) -> Value {
    json!({"name": name, "inputSchema": {"type": "object", "properties": {"q": {"type": "string", "x-mcp-header": "Q"}}}})
}

/// A modern `tools/list` result with a public cache scope and a long time to live.
fn public_list(id: &Value, tools: &[&str]) -> Value {
    let tools: Vec<Value> = tools.iter().map(|t| tool(t)).collect();
    json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools, "nextCursor": "c2", "cacheScope": "public", "ttlMs": 3_600_000}})
}

/// A modern `server/discover` result with a public cache scope, every capability and instructions.
fn public_discover(id: &Value, versions: &[&str]) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {
        "supportedVersions": versions,
        "capabilities": {"tools": {"listChanged": true}, "resources": {"subscribe": true}, "logging": {}},
        "extensions": {"io.example/x": {}},
        "instructions": "use the tools",
        "cacheScope": "public",
        "ttlMs": 3_600_000,
        "_meta": {"io.modelcontextprotocol/serverInfo": {"name": "s", "version": "1"}}
    }})
}

/// The upstream answers `server/discover` and `tools/list` with their public results, as JSON or
/// as one SSE event.
fn listing(sse: bool, tools: &'static [&'static str]) -> impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static {
    move |r: &McpRecorded| {
        let id = r.json()["id"].clone();
        let answer = match r.rpc_method().as_deref() {
            Some("server/discover") => public_discover(&id, &["2025-11-25", MODERN]),
            _ => public_list(&id, tools),
        };
        if sse { Reply::sse(format!("data: {answer}\n\n")) } else { Reply::json(answer.to_string()) }
    }
}

fn list_request() -> Request<Body> {
    modern("tools/list", None, &modern_body("tools/list", json!({})))
}

fn discover_request() -> Request<Body> {
    modern("server/discover", None, &modern_body("server/discover", json!({})))
}

/// The JSON-RPC messages of an SSE answer, in order.
fn events(sent: &Sent) -> Vec<Value> {
    assert_eq!(sent.header("content-type"), "text/event-stream", "{}", sent.text());
    sent.text()
        .split("\n\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).expect("a JSON event"))
        .collect()
}

/// The one message of an answer: the JSON body, or the last event of an SSE answer.
fn answer_of(sent: &Sent, sse: bool) -> Value {
    if sse { events(sent).pop().expect("an event") } else { sent.json() }
}

fn assert_list_rewritten(got: &Value, ttl: u64) {
    assert_eq!(got["id"], 7, "{got}");
    let result = &got["result"];
    assert_eq!(result["cacheScope"], "private", "{got}");
    assert_eq!(result["ttlMs"], ttl, "{got}");
    assert_eq!(result["resultType"], "complete", "{got}");
    assert_eq!(result["nextCursor"], "c2", "{got}");
}

async fn a_public_list_with_no_hidden_tool_is_rewritten(sse: bool) {
    let h = harness(Opts::default(), listing(sse, &["search", "read"])).await;
    let sent = send(&h.app, list_request()).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let got = answer_of(&sent, sse);
    assert_list_rewritten(&got, 60_000);
    assert_eq!(got["result"]["tools"], json!([tool("search"), tool("read")]), "the tools, the inputSchema included, pass unchanged");
    assert_eq!(h.mock.count(), 1);
}

/// Red-first target: nothing is hidden, so the phase 1 code would pass the server's bytes with
/// `cacheScope: "public"`.
#[tokio::test]
async fn a_public_list_with_no_hidden_tool_is_rewritten_on_json() {
    a_public_list_with_no_hidden_tool_is_rewritten(false).await;
}

#[tokio::test]
async fn a_public_list_with_no_hidden_tool_is_rewritten_on_sse() {
    a_public_list_with_no_hidden_tool_is_rewritten(true).await;
}

async fn a_public_discover_is_rewritten(sse: bool) {
    let h = harness(Opts::default(), listing(sse, &[])).await;
    let sent = send(&h.app, discover_request()).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    // An SSE answer to `server/discover` is read whole and answered as JSON, so that a legacy
    // signal in it can still get the 400 envelope (D16).
    assert_eq!(sent.header("content-type"), "application/json", "sse {sse}");
    let got = sent.json();
    assert_eq!(got["id"], 7, "{got}");
    let result = &got["result"];
    assert_eq!(result["capabilities"], json!({"tools": {}}), "{got}");
    assert!(result.get("instructions").is_none(), "{got}");
    assert!(result.get("extensions").is_none(), "{got}");
    assert_eq!(result["supportedVersions"], json!([MODERN]), "{got}");
    assert_eq!(result["cacheScope"], "private", "{got}");
    assert_eq!(result["ttlMs"], 60_000, "{got}");
    assert_eq!(result["resultType"], "complete", "{got}");
    assert_eq!(result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "s", "{got}");
}

#[tokio::test]
async fn a_public_discover_is_rewritten_on_json() {
    a_public_discover_is_rewritten(false).await;
}

#[tokio::test]
async fn a_public_discover_is_rewritten_on_sse() {
    a_public_discover_is_rewritten(true).await;
}

/// A tool outside the catalog is hidden in enforce mode, with one `REMOVE_DEFINITION` record.
#[tokio::test]
async fn a_hidden_tool_is_removed_from_a_modern_list() {
    for sse in [false, true] {
        let opts = Opts {
            tenant: PERMIT_CATALOG,
            catalog: &["github.search"],
            ..Opts::default()
        };
        let h = harness(opts, listing(sse, &["search", "delete"])).await;
        let sent = send(&h.app, list_request()).await;
        let got = answer_of(&sent, sse);
        assert_list_rewritten(&got, 60_000);
        assert_eq!(got["result"]["tools"], json!([tool("search")]), "sse {sse}: {got}");
        let records = h.records.side(Side::Request);
        assert_eq!(records.len(), 1, "sse {sse}: {records:?}");
        assert_eq!(
            (records[0].tool.action_id.as_str(), records[0].applied, records[0].request_action),
            ("github.delete", AppliedEffect::Block, Some(RecordedAction::RemoveDefinition)),
            "sse {sse}"
        );
    }
}

#[tokio::test]
async fn an_empty_page_keeps_its_cursor() {
    let opts = Opts {
        tenant: PERMIT_CATALOG,
        catalog: &["github.search"],
        ..Opts::default()
    };
    let h = harness(opts, listing(false, &["delete"])).await;
    let got = send(&h.app, list_request()).await.json();
    assert_list_rewritten(&got, 60_000);
    assert_eq!(got["result"]["tools"], json!([]), "{got}");
}

#[tokio::test]
async fn the_ttl_limit_is_configurable() {
    let opts = Opts {
        modern: ModernSettings {
            list_ttl_max_ms: 0,
            ..ModernSettings::default()
        },
        ..Opts::default()
    };
    let h = harness(opts, listing(false, &["search"])).await;
    assert_list_rewritten(&send(&h.app, list_request()).await.json(), 0);
    assert_eq!(send(&h.app, discover_request()).await.json()["result"]["ttlMs"], 0);
}

/// Every `gateway_mcp_messages_total` series as `(era, (direction, class, outcome), value)`. One
/// snapshot: the debugging recorder resets what it reads.
fn all_messages(snapshotter: &Snapshotter) -> Vec<(String, (String, String, String), u64)> {
    let mut out = Vec::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        if key.key().name() != names::GATEWAY_MCP_MESSAGES_TOTAL {
            continue;
        }
        let label = |name: &str| key.key().labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
        let DebugValue::Counter(n) = value else {
            panic!("not a counter: {value:?}");
        };
        out.push((label("era"), (label("direction"), label("class"), label("outcome")), n));
    }
    out
}

/// The series of [`all_messages`] with the label `era`.
fn messages_of(snapshotter: &Snapshotter, era: &str) -> HashMap<(String, String, String), u64> {
    let mut out = HashMap::new();
    for (e, k, n) in all_messages(snapshotter) {
        if e == era {
            *out.entry(k).or_insert(0) += n;
        }
    }
    out
}

fn key(direction: &str, class: &str, outcome: &str) -> (String, String, String) {
    (direction.to_owned(), class.to_owned(), outcome.to_owned())
}

/// § 5.10, D16: each legacy row gets the phase 1 400 envelope, never `-32022`.
#[tokio::test]
async fn legacy_signals_give_the_envelope() {
    const UNSUPPORTED: &str = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32022,"message":"unsupported","data":{"supported":["2025-11-25"],"requested":"2026-07-28"}}}"#;
    const INVALID: &str = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32600,"message":"bad request"}}"#;
    const NOT_FOUND: &str = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"method not found"}}"#;
    let old_discover = public_discover(&json!(7), &["2025-06-18", "2025-11-25"]).to_string();
    let progress = r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"t","progress":1}}"#;
    let cases: Vec<(&str, Reply, bool)> = vec![
        ("400 -32022 without 2026-07-28", Reply::with_body(400, "application/json", UNSUPPORTED), false),
        ("400 empty", Reply::status(400), false),
        ("404 text/plain", Reply::with_body(404, "text/plain", "Not Found"), false),
        ("405", Reply::status(405), false),
        ("400 -32600", Reply::with_body(400, "application/json", INVALID), false),
        ("discover 200 without 2026-07-28", Reply::json(old_discover.clone()), true),
        ("discover 200 -32601", Reply::json(NOT_FOUND), true),
        ("discover 200 SSE without 2026-07-28", Reply::sse(format!("data: {old_discover}\n\n")), true),
        ("discover 200 SSE -32601", Reply::sse(format!("data: {progress}\n\ndata: {NOT_FOUND}\n\n")), true),
    ];
    let h = modern_harness().await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    for (case, reply, discover) in cases {
        h.mock.script(move |_| reply.clone());
        let sent = send(&h.app, if discover { discover_request() } else { list_request() }).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{case}: {}", sent.text());
        let got = sent.json();
        assert_eq!(got["error"]["code"], "mcp-protocol-unsupported", "{case}: {got}");
        assert_eq!(got["error"]["type"], "invalid_request_error", "{case}: {got}");
        assert!(got.get("jsonrpc").is_none(), "{case}: the gateway envelope, not JSON-RPC: {got}");
        assert!(!got.to_string().contains("-32022"), "{case}: {got}");
        assert_eq!(sent.header("mcp-session-id"), "", "{case}");
    }
    let counts = messages_of(&snapshotter, "modern");
    assert_eq!(counts.get(&key("to_client", "tools_list", "legacy_upstream")), Some(&5), "{counts:?}");
    assert_eq!(counts.get(&key("to_client", "discover", "legacy_upstream")), Some(&4), "{counts:?}");
}

/// § 5.10: a recognized modern error keeps its status and its body. An upstream `-32021` gets the
/// reason `mcp-capability-removed` (§ 5.5).
#[tokio::test]
async fn modern_errors_pass_with_their_status() {
    const MISMATCH: &str = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32020,"message":"header mismatch"}}"#;
    const NOT_FOUND: &str = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"method not found"}}"#;
    const NULL_ID: &str = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32020,"message":"header mismatch"}}"#;
    let h = modern_harness().await;
    for (status, body) in [(400, MISMATCH), (404, NOT_FOUND), (405, MISMATCH), (400, NULL_ID)] {
        h.mock.script(move |_| Reply::with_body(status, "application/json", body));
        let sent = send(&h.app, list_request()).await;
        assert_eq!(sent.status.as_u16(), status, "{body}: {}", sent.text());
        assert_eq!(sent.json(), serde_json::from_str::<Value>(body).unwrap(), "{status}");
    }
    // A modern error with another id is not the answer: the status passes, the body does not.
    h.mock
        .script(|_| Reply::with_body(400, "application/json", r#"{"jsonrpc":"2.0","id":"7","error":{"code":-32020,"message":"m"}}"#));
    let sent = send(&h.app, list_request()).await;
    assert_eq!((sent.status.as_u16(), sent.body.is_empty()), (400, true), "{}", sent.text());

    let missing = r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32021,"message":"missing capability","data":{"required":["sampling"]}}}"#;
    for status in [200, 400] {
        h.mock.script(move |_| Reply::with_body(status, "application/json", missing));
        let sent = send(&h.app, discover_request()).await;
        assert_eq!(sent.status.as_u16(), status, "{}", sent.text());
        let got = sent.json();
        assert_eq!(got["error"]["code"], -32021, "{got}");
        assert_eq!(got["error"]["data"]["reason"], "mcp-capability-removed", "{got}");
        assert_eq!(got["error"]["data"]["required"], json!(["sampling"]), "{got}");
    }
}

/// R4: a status that is not era evidence keeps the phase 1 answer.
#[tokio::test]
async fn not_evidence_keeps_the_phase_1_answer() {
    let h = modern_harness().await;
    for (status, reason) in [
        (401, "mcp-upstream-unauthorized"),
        (403, "mcp-upstream-unauthorized"),
        (500, "mcp-upstream-unavailable"),
        (302, "mcp-upstream-unavailable"),
    ] {
        h.mock.script(move |_| Reply::status(status).header("location", "http://[::1]:1/x"));
        let sent = send(&h.app, list_request()).await;
        assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{status}: {}", sent.text());
        assert_eq!(sent.json()["error"]["code"], reason, "{status}");
    }
    h.mock.script(|_| Reply::status(429).header("retry-after", "3"));
    let sent = send(&h.app, list_request()).await;
    assert_eq!((sent.status, sent.header("retry-after")), (StatusCode::TOO_MANY_REQUESTS, "3"));
    h.mock.script(|_| Reply::status(202));
    let sent = send(&h.app, discover_request()).await;
    assert_eq!((sent.status, sent.body.is_empty()), (StatusCode::ACCEPTED, true), "{}", sent.text());
}

/// Review Focus 3: a response whose id is not the request id (`"7"` for `7`) is dropped and counted.
#[tokio::test]
async fn a_modern_response_with_another_id_is_dropped() {
    for sse in [false, true] {
        let h = harness(Opts::default(), move |_| {
            let answer = public_list(&json!("7"), &["search"]);
            if sse { Reply::sse(format!("data: {answer}\n\n")) } else { Reply::json(answer.to_string()) }
        })
        .await;
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let got = answer_of(&send(&h.app, list_request()).await, sse);
        assert_eq!(got["id"], 7, "sse {sse}: {got}");
        assert_eq!(got["error"]["data"]["reason"], "mcp-upstream-unavailable", "sse {sse}: {got}");
        assert!(got.get("result").is_none(), "sse {sse}: {got}");
        let counts = messages_of(&snapshotter, "modern");
        assert_eq!(counts.get(&key("to_client", "response", "dropped")), Some(&1), "sse {sse}: {counts:?}");
    }
}

/// § 5.6: a notification other than progress is dropped on a modern stream.
#[tokio::test]
async fn list_changed_on_a_modern_stream_is_dropped() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        let changed = r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;
        let log = r#"{"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"x"}}"#;
        Reply::sse(format!("data: {changed}\n\ndata: {log}\n\ndata: {}\n\n", public_list(&r.json()["id"], &["search"])))
    })
    .await;
    let got = events(&send(&h.app, list_request()).await);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_list_rewritten(&got[0], 60_000);
}

#[tokio::test]
async fn progress_on_a_modern_stream_is_forwarded() {
    const PROGRESS: &str = r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"t","progress":1}}"#;
    let h = harness(Opts::default(), |r: &McpRecorded| {
        Reply::sse(format!("data: {PROGRESS}\n\ndata: {}\n\n", public_list(&r.json()["id"], &["search"])))
    })
    .await;
    let got = events(&send(&h.app, list_request()).await);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], serde_json::from_str::<Value>(PROGRESS).unwrap());
    assert_list_rewritten(&got[1], 60_000);
}

/// § 5.14: a server request on a modern stream is never answered and never forwarded. It ends the
/// call as a malformed upstream result.
#[tokio::test]
async fn a_server_request_on_a_modern_stream_ends_the_call() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        let request = r#"{"jsonrpc":"2.0","id":99,"method":"sampling/createMessage","params":{}}"#;
        Reply::sse(format!("data: {request}\n\ndata: {}\n\n", public_list(&r.json()["id"], &["search"])))
    })
    .await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let got = events(&send(&h.app, list_request()).await);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["id"], 7);
    assert_eq!(got[0]["error"]["data"]["reason"], "mcp-upstream-unavailable", "{got:?}");
    assert_eq!(h.mock.count(), 1, "the gateway did not answer the server request");
    let counts = messages_of(&snapshotter, "modern");
    assert_eq!(counts.get(&key("to_client", "server_request_on_modern_stream", "dropped")), Some(&1), "{counts:?}");
}

/// § 5.3, Review Focus 5 (the forward side): the upstream gets the checked values, never the raw
/// client headers, and no session. The client gets no server session.
#[tokio::test]
async fn the_upstream_headers_of_a_list() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        Reply::json(public_list(&r.json()["id"], &[]).to_string()).header("mcp-session-id", "s-1")
    })
    .await;
    let headers = [
        ("mcp-protocol-version", MODERN),
        ("mcp-method", "tools/list"),
        ("mcp-name", "search"),
        ("mcp-param-q", "value"),
        ("mcp-session-id", "s-client"),
        ("last-event-id", "3"),
    ];
    let sent = send(&h.app, request("POST", &headers, &modern_body("tools/list", json!({})))).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("mcp-session-id"), "", "the client never gets a server session");
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 1);
    let up = &recorded[0];
    assert_eq!(up.header("mcp-method"), Some("tools/list"));
    assert_eq!(up.header("mcp-name"), None);
    assert_eq!(up.header("mcp-param-q"), Some("value"));
    assert_eq!(up.header("mcp-session-id"), None);
    assert_eq!(up.header("mcp-protocol-version"), Some(MODERN));
    assert_eq!(up.header("last-event-id"), None);
    assert_eq!(up.header("authorization"), Some(CRED));
    assert_eq!(up.header("content-type"), Some("application/json"));
    assert_eq!(up.header("accept"), Some("application/json, text/event-stream"));
}

/// Red-first target (§ 5.4, D14): the upstream body is the checked value with empty client
/// capabilities and no log level. Every other member and the key order stay.
#[tokio::test]
async fn the_upstream_body_has_empty_capabilities_and_no_log_level() {
    let h = harness(Opts::default(), listing(false, &[])).await;
    let client = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list", "params": {"cursor": "c1", "_meta": {
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {"sampling": {}, "elicitation": {}},
        "io.modelcontextprotocol/logLevel": "debug",
        "io.modelcontextprotocol/clientInfo": {"name": "c", "version": "1"},
        "traceparent": "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"
    }}});
    let sent = send(&h.app, modern("tools/list", None, &client.to_string())).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let recorded = h.mock.recorded();
    let want = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list", "params": {"cursor": "c1", "_meta": {
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "c", "version": "1"},
        "traceparent": "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"
    }}});
    assert_eq!(recorded[0].body, want.to_string(), "the bytes keep the key order");
}

/// D6, § 5.9: a modern request ignores the client `Mcp-Session-Id`; each one gets its own history
/// session. The legacy control shows that the same header gives one session on the legacy path.
#[tokio::test]
async fn a_modern_list_uses_a_fresh_history_session() {
    let opts = Opts {
        tenant: PERMIT_CATALOG,
        catalog: &["github.search"],
        ..Opts::default()
    };
    let h = harness(opts, listing(false, &["delete"])).await;
    let session = ("mcp-session-id", "s-client");
    for _ in 0..2 {
        let headers = [("mcp-protocol-version", MODERN), ("mcp-method", "tools/list"), session];
        let sent = send(&h.app, request("POST", &headers, &modern_body("tools/list", json!({})))).await;
        assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    }
    for _ in 0..2 {
        let sent = send(&h.app, request("POST", &[("mcp-protocol-version", LEGACY), session], LIST)).await;
        assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    }
    let sessions: Vec<String> = h.records.side(Side::Request).into_iter().map(|r| r.session.id).collect();
    assert_eq!(sessions.len(), 4, "{sessions:?}");
    assert!(!sessions[0].is_empty(), "{sessions:?}");
    assert_ne!(sessions[0], sessions[1], "two modern lists, two history sessions");
    assert_eq!(sessions[2], sessions[3], "the legacy control: one client session, one history session");
    assert!(!sessions[..2].contains(&sessions[2]), "{sessions:?}");
}

/// The modern path counts under `era="modern"` only (the helpers of the other suites sum both eras).
#[tokio::test]
async fn the_era_label_is_modern() {
    let h = harness(Opts::default(), listing(false, &["search"])).await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    assert_eq!(send(&h.app, list_request()).await.status, StatusCode::OK);
    let mut series: Vec<_> = all_messages(&snapshotter).into_iter().filter(|(_, _, n)| *n > 0).collect();
    series.sort();
    assert_eq!(
        series,
        vec![
            ("modern".to_owned(), key("to_client", "response", "rewritten"), 1),
            ("modern".to_owned(), key("to_server", "tools_list", "forwarded"), 1),
        ]
    );
}

/// Each message of an SSE answer is counted once: a `tools/list` result that the core rewrite
/// refuses (`resultType` other than `complete`) is one dropped response, not also a rewritten one.
#[tokio::test]
async fn a_refused_list_result_on_sse_is_counted_once() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        let answer = json!({"jsonrpc": "2.0", "id": r.json()["id"], "result": {"tools": [], "resultType": "input_required", "requestState": "s"}});
        Reply::sse(format!("data: {answer}\n\n"))
    })
    .await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let got = events(&send(&h.app, list_request()).await);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["error"]["data"]["reason"], "mcp-upstream-unavailable", "{got:?}");
    let mut series: Vec<_> = all_messages(&snapshotter).into_iter().filter(|(_, _, n)| *n > 0).collect();
    series.sort();
    assert_eq!(
        series,
        vec![
            ("modern".to_owned(), key("to_client", "response", "dropped"), 1),
            ("modern".to_owned(), key("to_server", "tools_list", "forwarded"), 1),
        ]
    );
}
