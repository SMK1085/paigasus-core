// SPDX-License-Identifier: Apache-2.0

//! The `/mcp/{label}` routes (SMA-756 §§ 5.2-5.4, 5.10): auth, the registry, headers, the status
//! table, versions, the message allowlist on a JSON answer, and the limits. The real router, auth
//! middleware, proxy and MCP client run against a fake IAM, an in-memory registry source and the
//! fake MCP server of `support::mcp_mock` on `[::1]`.
//!
//! The address rule (§ 5.8): the fake server listens on loopback. The test org has the private
//! target `::1/128` and the MCP clients get an EMPTY dependency list. A loopback dependency would
//! make every client refuse all of loopback (Task 9), and here no real dependency exists: IAM is an
//! in-process fake and the registry source is in memory. The refusal of dependency addresses is
//! covered by `tests/mcp_ssrf.rs`.

mod support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError};
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::mcp::{McpProxy, McpSettings, StreamCounter};
use paigasus_gateway::application::tool_policy::{CacheSettings, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::limits::{BudgetPeriod, FailedCheck, LimitDecision, LimitPolicy, LimitStore, LimitStoreError, LimitTicket};
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies};
use paigasus_gateway::service_info::Capabilities;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use serde_json::{Value, json};
use support::limits::{Sent, limits, openai, rules};
use support::mcp_mock::{McpMock, McpRecorded, Reply};
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001";
const CALLER_KEY: &str = "pgs_sk_caller-key-9c1d";
const CRED: &str = "Bearer cred-7f3a";
const VERSION: &str = "2025-11-25";
const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
const LIST_RESULT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;

// --- the fakes ---------------------------------------------------------------------------------

/// An active API-key caller with one scope. The self-query answers `true` only for the actions in
/// `allowed`, and records every action it was asked.
struct McpIam {
    scope: String,
    allowed: Vec<&'static str>,
    asked: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Iam for McpIam {
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        Ok(IntrospectApiKeyResponse {
            principal_prn: PRINCIPAL.to_owned(),
            status: "active".to_owned(),
            key_id: "key-mcp".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: self.scope.clone(),
        })
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("the MCP routes never export")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, _resource_prn: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push(action.to_owned());
        Ok(self.allowed.contains(&action))
    }

    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not a token")))
    }
}

/// The registry of each org, in memory. `fail` makes every tenant load fail.
struct Registry {
    routes: HashMap<Uuid, Vec<McpRoute>>,
    fail: AtomicBool,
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
        if self.fail.load(Ordering::SeqCst) {
            return Err(SourceError::Io("the registry is down".to_owned()));
        }
        Ok(TenantPolicies {
            text: String::new(),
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

struct Opts {
    mcp_enabled: bool,
    allowed: Vec<&'static str>,
    scope: &'static str,
    registry_fails: bool,
    limits: Option<Arc<Limits>>,
    json_timeout_ms: u64,
    max_response_bytes: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            mcp_enabled: true,
            allowed: vec!["InvokeMcpTool"],
            scope: ORG_A_PRN,
            registry_fails: false,
            limits: None,
            json_timeout_ms: 5_000,
            max_response_bytes: 4_194_304,
        }
    }
}

struct Harness {
    app: Router,
    mock: McpMock,
    iam: Arc<McpIam>,
}

async fn harness(opts: Opts, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Harness {
    let mock = McpMock::start(script).await;
    let routes = HashMap::from([
        (ORG_A, vec![route("github", &mock.url()), route("closed", "http://[::1]:1/mcp")]),
        (ORG_B, vec![route("other", &mock.url())]),
    ]);
    let registry = Arc::new(Registry {
        routes,
        fail: AtomicBool::new(opts.registry_fails),
    });
    let iam = Arc::new(McpIam {
        scope: opts.scope.to_owned(),
        allowed: opts.allowed.clone(),
        asked: Mutex::new(Vec::new()),
    });
    let mcp = opts.mcp_enabled.then(|| {
        let cfg = McpConfig {
            enabled: true,
            connect_timeout_ms: 1_000,
            json_timeout_ms: opts.json_timeout_ms,
            max_response_bytes: opts.max_response_bytes,
            private_target: vec![PrivateTarget {
                org: ORG_A,
                cidrs: vec!["::1/128".to_owned()],
            }],
            ..McpConfig::default()
        };
        // No dependency addresses: see the module doc.
        let clients = McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build");
        let cache = PolicyCache::new(
            registry.clone(),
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
        };
        Arc::new(McpProxy::new(clients, cache, StreamCounter::new(cfg.max_streams_per_org, cfg.max_streams_per_principal), settings))
    });
    let app = router(AppState {
        decision_trace: None,
        agent_export: None,
        agent_screen: None,
        mcp,
        iam: iam.clone(),
        openai: Arc::new(openai("http://127.0.0.1:1", Duration::from_secs(5))),
        max_request_bytes: 1_048_576,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
        },
        limits: opts.limits,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        anthropic: None,
        messages: None,
    });
    Harness { app, mock, iam }
}

/// A request with the caller key, the upstream credential and the usual MCP headers. `extra`
/// replaces a default of the same name; a value of `""` removes it.
fn request(method: &str, label: &str, extra: &[(&str, &str)], body: &str) -> Request<Body> {
    let mut headers: Vec<(String, String)> = vec![
        ("authorization".into(), format!("Bearer {CALLER_KEY}")),
        ("content-type".into(), "application/json".into()),
        ("accept".into(), "application/json, text/event-stream".into()),
        ("mcp-protocol-version".into(), VERSION.into()),
        ("paigasus-upstream-authorization".into(), CRED.into()),
    ];
    for (name, value) in extra {
        headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        if !value.is_empty() {
            headers.push(((*name).to_owned(), (*value).to_owned()));
        }
    }
    let mut builder = Request::builder().method(method).uri(format!("/mcp/{label}"));
    for (name, value) in headers {
        builder = builder.header(name, value);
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

async fn post(h: &Harness, body: &str) -> Sent {
    send(&h.app, request("POST", "github", &[], body)).await
}

fn code(sent: &Sent) -> String {
    sent.json()["error"]["code"].as_str().unwrap_or_default().to_owned()
}

fn list_ok(_: &McpRecorded) -> Reply {
    Reply::json(LIST_RESULT)
}

// --- routes and auth ---------------------------------------------------------------------------

#[tokio::test]
async fn the_routes_do_not_exist_when_mcp_is_off() {
    let h = harness(
        Opts {
            mcp_enabled: false,
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    for method in ["POST", "GET", "DELETE"] {
        let sent = send(&h.app, request(method, "github", &[], LIST)).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{method}");
        assert!(!sent.text().contains("mcp-server-not-found"), "{method}: axum's 404, not the gateway's: {}", sent.text());
    }
    assert!(h.iam.asked.lock().unwrap().is_empty(), "no credential challenge on an unknown path");
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn a_caller_without_invoke_mcp_tool_gets_403() {
    let h = harness(Opts { allowed: vec![], ..Opts::default() }, list_ok).await;
    for method in ["POST", "GET", "DELETE"] {
        let sent = send(&h.app, request(method, "github", &[], LIST)).await;
        assert_eq!(sent.status, StatusCode::FORBIDDEN, "{method}");
        assert_eq!(code(&sent), "insufficient-permissions");
    }
    assert_eq!(*h.iam.asked.lock().unwrap(), vec!["InvokeMcpTool"; 3]);
    assert_eq!(h.mock.count(), 0);
}

/// `gateway_user` holds `InvokeModel` but not `InvokeMcpTool`: the MCP routes ask only the MCP action.
#[tokio::test]
async fn gateway_user_alone_gets_403() {
    let h = harness(
        Opts {
            allowed: vec!["InvokeModel"],
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::FORBIDDEN);
    assert_eq!(*h.iam.asked.lock().unwrap(), vec!["InvokeMcpTool"], "the route never asks InvokeModel");
    assert_eq!(h.mock.count(), 0);
}

/// A disabled server is not in the registry that IAM sends (`tests/tool_policy_iam_source.rs`), so
/// at the gateway it is an unknown label. `other` is a label of another org.
#[tokio::test]
async fn unknown_disabled_and_foreign_labels_give_the_same_404() {
    let h = harness(Opts::default(), list_ok).await;
    let mut bodies = Vec::new();
    for label in ["nope", "disabled", "other"] {
        let sent = send(&h.app, request("POST", label, &[], LIST)).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{label}");
        assert_eq!(code(&sent), "mcp-server-not-found", "{label}");
        bodies.push(sent.body.clone());
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "one body for all three: {bodies:?}");
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn a_root_scope_key_gets_404() {
    let h = harness(Opts { scope: ROOT_PRN, ..Opts::default() }, list_ok).await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::NOT_FOUND);
    assert_eq!(code(&sent), "mcp-server-not-found");
    assert_eq!(*h.iam.asked.lock().unwrap(), vec!["InvokeMcpTool"], "authorization comes before the label");
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn no_registry_gives_503() {
    let h = harness(
        Opts {
            registry_fails: true,
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code(&sent), "mcp-registry-unavailable");
    assert_eq!(h.mock.count(), 0);
}

/// axum answers HEAD with the GET handler, which would open an upstream stream. The route refuses it.
#[tokio::test]
async fn head_opens_no_upstream_stream() {
    let h = harness(Opts::default(), list_ok).await;
    let sent = send(&h.app, request("HEAD", "github", &[], "")).await;
    assert_eq!(sent.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(h.mock.count(), 0);
}

// --- initialize and versions -------------------------------------------------------------------

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28","capabilities":{"sampling":{},"roots":{"listChanged":true},"elicitation":{},"tasks":{},"experimental":{}},"clientInfo":{"name":"c","version":"1"}}}"#;

fn init_result(version: &str) -> String {
    json!({"jsonrpc":"2.0","id":1,"result":{
        "protocolVersion": version,
        "capabilities": {"tools":{"listChanged":true},"resources":{"subscribe":true},"prompts":{},"logging":{},"tasks":{}},
        "serverInfo": {"name":"s","version":"1"},
        "instructions": "use the secret tool"
    }})
    .to_string()
}

#[tokio::test]
async fn initialize_is_rewritten_both_ways() {
    let h = harness(Opts::default(), |_| Reply::json(init_result("2025-11-25")).header("mcp-session-id", "s-1")).await;
    // A client sends no MCP-Protocol-Version on `initialize`.
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let seen = h.mock.recorded()[0].json();
    assert_eq!(seen["params"]["protocolVersion"], "2025-11-25", "the version is lowered");
    assert_eq!(seen["params"]["capabilities"], json!({"experimental":{}}), "the server-side client capabilities are stripped");
    let got = sent.json();
    assert_eq!(got["result"]["capabilities"], json!({"tools":{"listChanged":true}}));
    assert!(got["result"].get("instructions").is_none(), "{got}");
    assert_eq!(got["result"]["serverInfo"], json!({"name":"s","version":"1"}));
    assert_eq!(sent.header("mcp-session-id"), "s-1");
    assert_eq!(sent.header("content-type"), "application/json");
}

#[tokio::test]
async fn an_unsupported_server_version_gives_an_error_and_a_delete() {
    let h = harness(Opts::default(), |r| {
        if r.method == "DELETE" {
            Reply::status(200)
        } else {
            Reply::json(init_result("2025-03-26")).header("mcp-session-id", "s-old")
        }
    })
    .await;
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
    assert_eq!(sent.status, StatusCode::OK);
    let got = sent.json();
    assert_eq!(got["id"], 1);
    assert_eq!(got["error"]["code"], -32603);
    assert_eq!(got["error"]["data"]["reason"], "mcp-protocol-unsupported");
    assert_eq!(sent.header("mcp-session-id"), "", "the client never gets the closed session");
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_eq!(recorded[1].method, "DELETE");
    assert_eq!(recorded[1].header("mcp-session-id"), Some("s-old"));
    assert_eq!(recorded[1].header("authorization"), Some(CRED));
    assert_eq!(recorded[1].header("mcp-protocol-version"), Some(VERSION), "the client sent none, so the newest supported version");
}

/// A client header on `initialize` never contradicts the lowered body version: it is not forwarded.
#[tokio::test]
async fn initialize_forwards_no_version_header() {
    let h = harness(Opts::default(), |_| Reply::json(init_result("2025-11-25"))).await;
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "2026-07-28")], INITIALIZE)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let seen = &h.mock.recorded()[0];
    assert_eq!(seen.header("mcp-protocol-version"), None);
    assert_eq!(seen.json()["params"]["protocolVersion"], "2025-11-25");
}

/// The `DELETE` of a refused session is bounded: a slow server does not hold the client's answer
/// for `json_timeout_ms`.
#[tokio::test]
async fn a_slow_session_delete_does_not_hold_the_answer() {
    let h = harness(
        Opts {
            json_timeout_ms: 60_000,
            ..Opts::default()
        },
        |r| {
            if r.method == "DELETE" {
                Reply::status(200).delayed(Duration::from_secs(30))
            } else {
                Reply::json(init_result("2025-03-26")).header("mcp-session-id", "s-old")
            }
        },
    )
    .await;
    let started = tokio::time::Instant::now();
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "2025-06-18")], INITIALIZE)).await;
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(sent.json()["error"]["data"]["reason"], "mcp-protocol-unsupported");
    let recorded = h.mock.recorded();
    assert_eq!(recorded[1].method, "DELETE");
    assert_eq!(recorded[1].header("mcp-protocol-version"), Some("2025-06-18"), "the client's supported version");
}

/// Carried from the Task 4 review: a server JSON-RPC error to `initialize` is not a result. It
/// passes unchanged, and a `DELETE` goes out only when the server issued a session id.
#[tokio::test]
async fn a_server_error_to_initialize_passes_through() {
    const ERROR: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"Unsupported protocol version","data":{"supported":["2024-11-05"]}}}"#;
    let h = harness(Opts::default(), |_| Reply::json(ERROR)).await;
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.text(), ERROR, "byte-equal to the server's message");
    assert_eq!(h.mock.count(), 1, "no session, so no DELETE");

    h.mock.script(|r| {
        if r.method == "DELETE" {
            Reply::status(200)
        } else {
            Reply::json(ERROR).header("mcp-session-id", "s-err")
        }
    });
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
    assert_eq!(sent.text(), ERROR);
    assert_eq!(sent.header("mcp-session-id"), "");
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 3);
    assert_eq!((recorded[2].method.as_str(), recorded[2].header("mcp-session-id")), ("DELETE", Some("s-err")));
}

#[tokio::test]
async fn a_request_without_the_version_header_gets_400() {
    let h = harness(Opts::default(), list_ok).await;
    for version in ["", "2025-03-26", "garbage"] {
        let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", version)], LIST)).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{version:?}");
        assert_eq!(code(&sent), "mcp-protocol-unsupported", "{version:?}");
    }
    for method in ["GET", "DELETE"] {
        let sent = send(&h.app, request(method, "github", &[("mcp-protocol-version", "")], "")).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{method}");
        assert_eq!(code(&sent), "mcp-protocol-unsupported", "{method}");
    }
    assert_eq!(h.mock.count(), 0);
}

/// Review Focus 5: a 2026-07-28 client sends a modern POST first. The answer is the gateway
/// envelope, not a JSON-RPC body, so the client falls back to `initialize`.
#[tokio::test]
async fn a_modern_era_post_gets_an_envelope_400() {
    let h = harness(Opts::default(), list_ok).await;
    for body in [
        LIST,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"x"},"_meta":{"io.modelcontextprotocol/state":"abc"}}"#,
        "[]",
    ] {
        let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "2026-07-28")], body)).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{body}");
        let got = sent.json();
        assert_eq!(got["error"]["code"], "mcp-protocol-unsupported", "{got}");
        assert!(got.get("jsonrpc").is_none(), "the gateway envelope, not JSON-RPC: {got}");
    }
    assert_eq!(h.mock.count(), 0);
}

// --- the message allowlist ---------------------------------------------------------------------

#[tokio::test]
async fn a_batch_and_a_malformed_message_get_32600_and_are_not_forwarded() {
    let h = harness(Opts::default(), list_ok).await;
    for body in [
        format!("[{LIST}]"),
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","Method":"x"}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","method":"ping"}"#.to_owned(),
        // An escaped key decodes to `method`, so it is a duplicate of the plain key.
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","\u006dethod":"tools/call"}"#.to_owned(),
        "not json".to_owned(),
        r#"{"id":1,"method":"tools/list"}"#.to_owned(),
    ] {
        let sent = post(&h, &body).await;
        assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{body}");
        let got = sent.json();
        assert_eq!(got["error"]["code"], -32600, "{body}: {got}");
        assert_eq!(got["id"], Value::Null);
        assert_eq!(got["jsonrpc"], "2.0");
    }
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn refused_client_methods_get_32601() {
    let h = harness(Opts::default(), list_ok).await;
    for (i, method) in ["resources/list", "prompts/get", "tasks/get", "logging/setLevel", "completion/complete"].iter().enumerate() {
        let body = json!({"jsonrpc":"2.0","id": i + 10,"method": method,"params":{}}).to_string();
        let sent = post(&h, &body).await;
        assert_eq!(sent.status, StatusCode::OK, "{method}");
        let got = sent.json();
        assert_eq!(got["error"]["code"], -32601, "{method}: {got}");
        assert_eq!(got["id"], i + 10);
    }
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn a_client_response_gets_202_and_is_dropped() {
    let h = harness(Opts::default(), list_ok).await;
    for body in [
        r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
        r#"{"jsonrpc":"2.0","id":6,"error":{"code":-1,"message":"no"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/roots/list_changed"}"#,
    ] {
        let sent = post(&h, body).await;
        assert_eq!(sent.status, StatusCode::ACCEPTED, "{body}");
        assert!(sent.body.is_empty());
    }
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn an_allowed_message_is_forwarded_as_its_original_bytes() {
    let h = harness(Opts::default(), |r| {
        if r.rpc_method().as_deref() == Some("notifications/initialized") {
            Reply::status(202)
        } else {
            Reply::json(LIST_RESULT)
        }
    })
    .await;
    // Odd spacing and key order: a re-serialisation would change these bytes.
    let body = "{ \"method\" : \"tools/list\", \"id\":1,  \"jsonrpc\":\"2.0\" }";
    let sent = post(&h, body).await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.text(), LIST_RESULT);
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert_eq!(post(&h, note).await.status, StatusCode::ACCEPTED);
    let recorded = h.mock.recorded();
    assert_eq!(recorded[0].body, body.as_bytes());
    assert_eq!(recorded[1].body, note.as_bytes());
}

#[tokio::test]
async fn a_response_with_another_id_is_dropped() {
    let h = harness(Opts::default(), |_| Reply::json(r#"{"jsonrpc":"2.0","id":"1","result":{"tools":[]}}"#)).await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::OK);
    let got = sent.json();
    assert_eq!(got["id"], 1, "the id of the client request");
    assert_eq!(got["error"]["data"]["reason"], "mcp-upstream-unavailable", "\"1\" is not 1 (P-4): {got}");
    assert!(got.get("result").is_none());
}

// --- the upstream status table ------------------------------------------------------------------

type Case = (&'static str, Reply, u16, Option<&'static str>, Option<&'static str>);

#[tokio::test]
async fn each_upstream_status_maps_per_the_table() {
    const STRICT: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"bad session"}}"#;
    let h = harness(
        Opts {
            json_timeout_ms: 500,
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    // (name, the server reply, the client status, the client reason, the client body)
    let cases: Vec<Case> = vec![
        ("200 json", Reply::json(LIST_RESULT), 200, None, Some(LIST_RESULT)),
        ("202", Reply::status(202), 202, None, Some("")),
        ("400 strict", Reply::with_body(400, "application/json", STRICT), 400, None, Some(STRICT)),
        ("400 not json", Reply::with_body(400, "text/plain", "Bad Request: no session"), 400, None, Some("")),
        ("404", Reply::with_body(404, "text/plain", "session expired"), 404, None, Some("")),
        ("405", Reply::status(405), 405, None, Some("")),
        ("401", Reply::status(401), 502, Some("mcp-upstream-unauthorized"), None),
        ("403", Reply::status(403), 502, Some("mcp-upstream-unauthorized"), None),
        ("302", Reply::status(302).header("location", "http://[::1]:1/elsewhere"), 502, Some("mcp-upstream-unavailable"), None),
        ("500", Reply::with_body(500, "text/plain", "boom"), 502, Some("mcp-upstream-unavailable"), None),
        ("slow", Reply::json(LIST_RESULT).delayed(Duration::from_secs(2)), 502, Some("mcp-upstream-unavailable"), None),
    ];
    for (name, reply, status, reason, body) in cases {
        h.mock.script(move |_| reply.clone());
        let sent = post(&h, LIST).await;
        assert_eq!(sent.status.as_u16(), status, "{name}: {}", sent.text());
        if let Some(reason) = reason {
            assert_eq!(code(&sent), reason, "{name}");
        }
        if let Some(body) = body {
            assert_eq!(sent.text(), body, "{name}");
        }
    }

    h.mock.script(|_| Reply::status(429).header("retry-after", "7"));
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sent.header("retry-after"), "7");

    // A connect failure: the route `closed` points at a port with no listener.
    let sent = send(&h.app, request("POST", "closed", &[], LIST)).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
}

#[tokio::test]
async fn a_large_json_answer_over_the_cap_is_502() {
    let big = json!({"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"t","description":"x".repeat(4096)}]}}).to_string();
    let h = harness(
        Opts {
            max_response_bytes: 1024,
            ..Opts::default()
        },
        move |_| Reply::json(big.clone()),
    )
    .await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
}

/// SSE answers are relayed by a later step; until then such an answer is never passed unfiltered.
#[tokio::test]
async fn an_sse_answer_is_not_relayed_unfiltered() {
    let h = harness(Opts::default(), |_| Reply::with_body(200, "text/event-stream", format!("data: {LIST_RESULT}\n\n"))).await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
}

// --- headers and sessions ----------------------------------------------------------------------

#[tokio::test]
async fn the_session_id_passes_unchanged_and_delete_is_forwarded() {
    let h = harness(Opts::default(), |r| match r.method.as_str() {
        "DELETE" => Reply::status(200),
        _ => Reply::json(LIST_RESULT).header("mcp-session-id", r.header("mcp-session-id").unwrap_or("none")),
    })
    .await;
    let session = "Session-ABC_123.xyz";
    let sent = send(&h.app, request("POST", "github", &[("mcp-session-id", session)], LIST)).await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.header("mcp-session-id"), session);
    let deleted = send(&h.app, request("DELETE", "github", &[("mcp-session-id", session)], "")).await;
    assert_eq!(deleted.status, StatusCode::OK);
    assert!(deleted.body.is_empty());
    let recorded = h.mock.recorded();
    assert_eq!(recorded[0].header("mcp-session-id"), Some(session));
    assert_eq!(recorded[1].method, "DELETE");
    assert_eq!(recorded[1].header("mcp-session-id"), Some(session));
    assert_eq!(recorded[1].header("mcp-protocol-version"), Some(VERSION));
    assert_eq!(recorded[1].header("authorization"), Some(CRED));

    h.mock.script(|_| Reply::status(405));
    assert_eq!(
        send(&h.app, request("DELETE", "github", &[("mcp-session-id", session)], "")).await.status,
        StatusCode::METHOD_NOT_ALLOWED
    );
}

#[tokio::test]
async fn only_allowlisted_headers_are_forwarded() {
    let h = harness(Opts::default(), |_| {
        Reply::json(LIST_RESULT)
            .header("mcp-session-id", "s-9")
            .header("set-cookie", "track=1")
            .header("x-internal", "1")
            .header("www-authenticate", "Bearer realm=x")
    })
    .await;
    let extra = [
        ("cookie", "session=caller"),
        ("x-forwarded-for", "10.0.0.1"),
        ("traceparent", "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
        ("tracestate", "a=b"),
        ("x-request-id", "client-id"),
        ("paigasus-org", "0190a100-0000-7000-8000-0000000000a1"),
        ("mcp-session-id", "s-9"),
    ];
    let sent = send(&h.app, request("POST", "github", &extra, LIST)).await;
    assert_eq!(sent.status, StatusCode::OK);
    let seen = &h.mock.recorded()[0];
    let allowed = [
        "host",
        "content-type",
        "accept",
        "mcp-session-id",
        "mcp-protocol-version",
        "authorization",
        "paigasus-request-id",
        "content-length",
    ];
    for name in seen.headers.keys() {
        assert!(allowed.contains(&name.as_str()), "the server saw {name}: {:?}", seen.headers);
    }
    assert_eq!(seen.header("authorization"), Some(CRED), "the upstream credential, not the caller key");
    assert!(
        seen.headers.values().all(|v| !v.as_bytes().windows(CALLER_KEY.len()).any(|w| w == CALLER_KEY.as_bytes())),
        "the caller key never reaches the server"
    );
    assert_eq!(seen.headers.get_all("paigasus-request-id").iter().count(), 1);
    Uuid::parse_str(seen.header("paigasus-request-id").unwrap()).expect("a UUID request id");
    for name in ["set-cookie", "x-internal", "www-authenticate"] {
        assert!(sent.headers.get(name).is_none(), "the client got {name}");
    }
    assert_eq!(sent.header("mcp-session-id"), "s-9");
}

// --- limits ------------------------------------------------------------------------------------

/// A store whose budget is always spent: a policy with a budget is refused, one without is admitted.
#[derive(Default)]
struct SpentBudget {
    saw_budget: AtomicBool,
}

#[async_trait::async_trait]
impl LimitStore for SpentBudget {
    async fn check_and_admit(&self, _principal: &str, _org: Option<Uuid>, policy: &LimitPolicy, _now: SystemTime) -> Result<LimitDecision, LimitStoreError> {
        if policy.budget.is_some() {
            self.saw_budget.store(true, Ordering::SeqCst);
            return Ok(LimitDecision::Refused(vec![FailedCheck::Budget {
                period: BudgetPeriod::Monthly,
                resets_at_unix: 1_793_491_200,
            }]));
        }
        Ok(LimitDecision::Admit(None))
    }

    fn charge(&self, _ticket: LimitTicket, _tokens: u64, _now: SystemTime) {
        panic!("an MCP request charges nothing");
    }
}

#[tokio::test]
async fn the_token_budget_does_not_block_mcp() {
    let store = Arc::new(SpentBudget::default());
    let h = harness(
        Opts {
            limits: Some(limits(rules(Some(100), None, Some(1)), store.clone())),
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert!(!store.saw_budget.load(Ordering::SeqCst), "the MCP admission never asks the budget");
    assert_eq!(h.mock.count(), 1);
}

#[tokio::test]
async fn the_request_rate_limit_applies_to_get_and_delete() {
    let h = harness(
        Opts {
            limits: Some(limits(rules(Some(2), None, None), Arc::new(MemoryLimitStore::new()))),
            ..Opts::default()
        },
        |_| Reply::status(405),
    )
    .await;
    assert_eq!(send(&h.app, request("GET", "github", &[], "")).await.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(send(&h.app, request("DELETE", "github", &[], "")).await.status, StatusCode::METHOD_NOT_ALLOWED);
    for method in ["GET", "DELETE", "POST"] {
        let sent = send(&h.app, request(method, "github", &[], LIST)).await;
        assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS, "{method}");
        assert_eq!(code(&sent), "rate-limited");
    }
    assert_eq!(h.mock.count(), 2);
}

#[tokio::test]
async fn the_stream_caps_refuse_the_eleventh_stream_of_a_principal() {
    let h = harness(
        Opts {
            json_timeout_ms: 60_000,
            ..Opts::default()
        },
        // The server holds every GET open.
        |_| Reply::status(405).delayed(Duration::from_secs(60)),
    )
    .await;
    let mut held = Vec::new();
    for _ in 0..10 {
        let app = h.app.clone();
        held.push(tokio::spawn(async move { send(&app, request("GET", "github", &[], "")).await }));
    }
    let start = tokio::time::Instant::now();
    while h.mock.count() < 10 {
        assert!(start.elapsed() < Duration::from_secs(10), "the ten streams reach the server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let refused = send(&h.app, request("GET", "github", &[], "")).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code(&refused), "rate-limited");
    assert_eq!(refused.header("retry-after"), "1");
    assert_eq!(h.mock.count(), 10, "the refused stream made no upstream request");

    // Closing a stream frees its slot.
    let first = held.remove(0);
    first.abort();
    let _ = first.await;
    h.mock.script(|_| Reply::status(405));
    assert_eq!(send(&h.app, request("GET", "github", &[], "")).await.status, StatusCode::METHOD_NOT_ALLOWED);
    for task in held {
        task.abort();
    }
}

#[tokio::test]
async fn a_get_with_last_event_id_gets_400() {
    let h = harness(Opts::default(), |_| Reply::status(405)).await;
    let sent = send(&h.app, request("GET", "github", &[("last-event-id", "42")], "")).await;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST);
    assert_eq!(code(&sent), "mcp-protocol-unsupported");
    assert_eq!(h.mock.count(), 0);
}
