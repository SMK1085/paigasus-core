// SPDX-License-Identifier: Apache-2.0

//! The MCP 2026-07-28 request path of `/mcp/{label}` (SMA-934 spec § 5.1 to § 5.3, § 5.15): the era
//! selection, the header checks, the 405 of `GET` and `DELETE`, and D11. The real router, auth
//! middleware, proxy and MCP client run against a fake IAM, an in-memory registry source and the
//! fake MCP server of `support::mcp_mock` on `[::1]`. The address rule is the one of
//! `tests/mcp_proxy.rs`.

mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, ModernSettings, StreamCounter};
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::OnUnavailable;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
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

/// The registry of `ORG_A`, in memory.
struct Registry {
    routes: HashMap<Uuid, Vec<McpRoute>>,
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
        // Every call is allowed: this suite tests the proxy, `tests/mcp_policy.rs` the decisions.
        Ok(TenantPolicies {
            text: r#"@id("all") permit(principal, action, resource);"#.to_owned(),
            catalog: Vec::new(),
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

#[derive(Default)]
struct Opts {
    modern: ModernSettings,
}

struct Harness {
    app: Router,
    mock: McpMock,
}

async fn harness(opts: Opts, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Harness {
    let mock = McpMock::start(script).await;
    let routes = HashMap::from([(ORG_A, vec![route("github", &mock.url())])]);
    let registry = Arc::new(Registry { routes });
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
        Arc::new(HmacHistoryDigester::keyless()),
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
    let policy = McpPolicy {
        decider: Arc::new(CedarDecider::new(Arc::new(DecisionRecorder::tracing()))),
        digester: Arc::new(HmacHistoryDigester::keyless()),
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
    Harness { app, mock }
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
    harness(Opts { modern }, upstream_ok).await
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

/// Until the modern forward exists, a request that passes every check gets `-32603`.
#[tokio::test]
async fn a_checked_modern_request_is_not_forwarded_yet() {
    let h = modern_harness().await;
    for (method, name, params) in [
        ("server/discover", None, json!({})),
        ("tools/list", None, json!({})),
        ("tools/call", Some("echo"), json!({"name": "echo"})),
    ] {
        let sent = send(&h.app, modern(method, name, &modern_body(method, params))).await;
        let got = sent.json();
        assert_eq!(got["error"]["code"], -32603, "{method}: {got}");
        assert_eq!(got["error"]["data"]["reason"], "mcp-upstream-unavailable", "{method}: {got}");
        assert_eq!(got["id"], 7);
    }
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
