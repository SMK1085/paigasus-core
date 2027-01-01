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
use futures::StreamExt;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, StreamCounter};
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::limits::{BudgetPeriod, FailedCheck, LimitDecision, LimitPolicy, LimitStore, LimitStoreError, LimitTicket};
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::OnUnavailable;
use paigasus_observability::names;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use serde_json::{Value, json};
use support::limits::{Sent, limits, rules};
use support::mcp_mock::{McpMock, McpRecorded, Reply};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
const TEAM_PRN: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1c3-0000-7000-8000-0000000000d4";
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
    /// The (action, resource PRN) pair of every self-query.
    resources: Mutex<Vec<(String, String)>>,
}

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
            scope_prn: self.scope.clone(),
            ..Default::default()
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("the MCP routes never export")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push(action.to_owned());
        self.resources.lock().unwrap().push((action.to_owned(), resource_prn.to_owned()));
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

struct Opts {
    mcp_enabled: bool,
    allowed: Vec<&'static str>,
    scope: &'static str,
    registry_fails: bool,
    limits: Option<Arc<Limits>>,
    json_timeout_ms: u64,
    max_response_bytes: usize,
    sse_idle_timeout_ms: u64,
    sse_max_stream_secs: u64,
    max_event_bytes: usize,
    max_streams_per_principal: u32,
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
            sse_idle_timeout_ms: 5_000,
            sse_max_stream_secs: 3600,
            max_event_bytes: 4_194_304,
            max_streams_per_principal: 10,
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
        resources: Mutex::new(Vec::new()),
    });
    let mcp = opts.mcp_enabled.then(|| {
        let cfg = McpConfig {
            enabled: true,
            connect_timeout_ms: 1_000,
            json_timeout_ms: opts.json_timeout_ms,
            max_response_bytes: opts.max_response_bytes,
            sse_idle_timeout_ms: opts.sse_idle_timeout_ms,
            sse_max_stream_secs: opts.sse_max_stream_secs,
            max_event_bytes: opts.max_event_bytes,
            max_streams_per_principal: opts.max_streams_per_principal,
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
        Arc::new(McpProxy::new(
            clients,
            cache,
            StreamCounter::new(cfg.max_streams_per_org, cfg.max_streams_per_principal),
            settings,
            policy,
        ))
    });
    let app = router(AppState {
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        decision_trace: None,
        agent_export: None,
        credential_test: None,
        agent_screen: None,
        mcp,
        agents: None,
        iam: iam.clone(),
        clients: support::limits::clients("http://127.0.0.1:1", Duration::from_secs(5)),
        max_request_bytes: 1_048_576,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits: opts.limits,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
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

/// An `initialize` answer with another id is dropped. The session id that came with it is closed.
#[tokio::test]
async fn an_initialize_answer_with_another_id_closes_the_session() {
    let h = harness(Opts::default(), |r| {
        if r.method == "DELETE" {
            Reply::status(200)
        } else {
            Reply::json(init_result("2025-11-25").replace("\"id\":1", "\"id\":99")).header("mcp-session-id", "s-mis")
        }
    })
    .await;
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.json()["error"]["code"], -32603, "{}", sent.text());
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_eq!((recorded[1].method.as_str(), recorded[1].header("mcp-session-id")), ("DELETE", Some("s-mis")));
}

/// An `initialize` answer that the gateway refuses (over the body cap, or neither JSON nor SSE)
/// still closes the session that came with it: the client never gets its id.
#[tokio::test]
async fn a_refused_initialize_answer_closes_the_session() {
    let big = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"pad\":\"{}\"}}}}", "x".repeat(2048));
    let cases: Vec<(Opts, Reply)> = vec![
        (
            Opts {
                max_response_bytes: 1024,
                ..Opts::default()
            },
            Reply::json(big),
        ),
        (Opts::default(), Reply::with_body(200, "text/plain", init_result("2025-11-25"))),
    ];
    for (opts, reply) in cases {
        let reply = reply.header("mcp-session-id", "s-refused");
        let h = harness(opts, move |r| if r.method == "DELETE" { Reply::status(200) } else { reply.clone() }).await;
        let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
        assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
        let recorded = h.mock.recorded();
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        assert_eq!((recorded[1].method.as_str(), recorded[1].header("mcp-session-id")), ("DELETE", Some("s-refused")));
    }
}

/// An `initialize` answer that holds no response (not JSON, or an SSE stream that ends with no
/// response) still closes the session that came with it. The client gets no session id.
#[tokio::test]
async fn an_initialize_answer_with_no_response_closes_the_session() {
    let cases: Vec<(&str, Reply)> = vec![("malformed JSON", Reply::json("{not json")), ("SSE with no response", Reply::sse(format!("data: {PROGRESS}\n\n")))];
    for (name, reply) in cases {
        let reply = reply.header("mcp-session-id", "s-lost");
        let h = harness(Opts::default(), move |r| if r.method == "DELETE" { Reply::status(200) } else { reply.clone() }).await;
        let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
        assert_eq!(sent.json()["error"]["data"]["reason"], UNAVAILABLE_REASON, "{name}: {}", sent.text());
        assert_eq!(sent.header("mcp-session-id"), "", "{name}: the client never gets the closed session");
        let recorded = h.mock.recorded();
        let deletes: Vec<_> = recorded.iter().filter(|r| r.method == "DELETE").collect();
        assert_eq!(deletes.len(), 1, "{name}: {recorded:?}");
        assert_eq!(deletes[0].header("mcp-session-id"), Some("s-lost"), "{name}");
    }
}

/// The number of upstream samples since the last read. The recorder drains a histogram when it is
/// read. An upstream request that ran to the end records one sample; a cancelled one records none.
fn upstream_samples(snapshotter: &Snapshotter) -> usize {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == names::GATEWAY_MCP_UPSTREAM_DURATION_SECONDS)
        .map(|(_, _, _, value)| match value {
            DebugValue::Histogram(samples) => samples.len(),
            _ => 0,
        })
        .sum()
}

/// Wait until `want` upstream requests ran to the end, at most 3 s. Returns the count at the end.
async fn wait_for_samples(snapshotter: &Snapshotter, want: usize) -> usize {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut got = 0;
    loop {
        got += upstream_samples(snapshotter);
        if got >= want || tokio::time::Instant::now() >= deadline {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The mock `DELETE` of the session `session`, within `within`, or `None`.
async fn wait_for_delete(h: &Harness, session: &str, within: Duration) -> Option<McpRecorded> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if let Some(d) = h.mock.recorded().into_iter().find(|r| r.method == "DELETE" && r.header("mcp-session-id") == Some(session)) {
            return Some(d);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Poll `req` until the gateway has the answer head of the server (one upstream sample), then drop
/// it: the client leaves. The gateway records the sample when the head arrives, and the guard of the
/// session is set in the same poll, so the drop never comes before the guard.
async fn leave_after_the_head(h: &Harness, snapshotter: &Snapshotter, req: Request<Body>, name: &str) {
    let mut req = Box::pin(h.app.clone().oneshot(req));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got = 0;
    while got < 1 {
        tokio::select! {
            _ = req.as_mut() => panic!("{name}: the request ended before the client left"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
        got += upstream_samples(snapshotter);
        assert!(tokio::time::Instant::now() < deadline, "{name}: the answer head never arrived");
    }
    drop(req);
}

/// A client that goes away while the server holds the body of the `initialize` answer back: the
/// session that the answer head gave still ends, with one `DELETE`.
#[tokio::test]
async fn a_client_that_leaves_during_the_initialize_body_ends_the_session() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let held = init_result("2025-11-25");
    let (first, rest) = held.split_at(10);
    let (first, rest) = (first.to_owned(), rest.to_owned());
    let sse_first = format!("data: {PROGRESS}\n\n");
    let sse_rest = format!("data: {held}\n\n");
    let cases: Vec<(&str, Reply)> = vec![
        ("JSON", Reply::json(first).then(Duration::ZERO, rest).gated(gate.clone())),
        ("SSE", Reply::sse(sse_first).then(Duration::ZERO, sse_rest).gated(gate.clone())),
    ];
    for (name, reply) in cases {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let reply = reply.header("mcp-session-id", "s-gone");
        let h = harness(Opts::default(), move |r| if r.method == "DELETE" { Reply::status(200) } else { reply.clone() }).await;
        leave_after_the_head(&h, &snapshotter, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE), name).await;
        let delete = wait_for_delete(&h, "s-gone", Duration::from_secs(5)).await;
        let delete = delete.unwrap_or_else(|| panic!("{name}: no DELETE for the session: {:?}", h.mock.recorded()));
        assert_eq!(delete.header("authorization"), Some(CRED), "{name}");
        assert_eq!(delete.header("mcp-protocol-version"), Some(VERSION), "{name}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(h.mock.recorded().iter().filter(|r| r.method == "DELETE").count(), 1, "{name}: one DELETE");
    }
}

/// A client that sends `initialize` with its live session `s-live`, and a server that repeats `s-live`:
/// the gateway never closes a session that the client already had. The client leaves during the
/// body, or the answer is refused: no `DELETE`. The check waits 400 ms after the last event.
#[tokio::test]
async fn a_repeated_session_id_is_never_closed() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let held = init_result("2025-11-25");
    let (first, rest) = held.split_at(10);
    let (first, rest) = (first.to_owned(), rest.to_owned());
    // (name, the server reply, does the client leave during the body)
    let cases: Vec<(&str, Reply, bool)> = vec![
        ("leaves during the JSON body", Reply::json(first).then(Duration::ZERO, rest).gated(gate.clone()), true),
        ("refused version", Reply::json(init_result("2025-03-26")), false),
        ("malformed answer", Reply::json("{not json"), false),
    ];
    let mut closed: Vec<&str> = Vec::new();
    for (name, reply, leaves) in cases {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let reply = reply.header("mcp-session-id", "s-live");
        let h = harness(Opts::default(), move |r| if r.method == "DELETE" { Reply::status(200) } else { reply.clone() }).await;
        let req = request("POST", "github", &[("mcp-protocol-version", ""), ("mcp-session-id", "s-live")], INITIALIZE);
        if leaves {
            leave_after_the_head(&h, &snapshotter, req, name).await;
        } else {
            let sent = send(&h.app, req).await;
            assert_eq!(sent.status, StatusCode::OK, "{name}: {}", sent.text());
        }
        if wait_for_delete(&h, "s-live", Duration::from_millis(400)).await.is_some() {
            closed.push(name);
        }
    }
    assert!(closed.is_empty(), "the live session was closed in these cases: {closed:?}");
}

/// A client with an old session `s-old` and a server that gives a new one: the new session is not
/// the client's, so a refused answer ends it with one `DELETE`.
#[tokio::test]
async fn a_new_session_id_is_closed_when_the_answer_is_refused() {
    let h = harness(Opts::default(), |r| {
        if r.method == "DELETE" {
            Reply::status(200)
        } else {
            Reply::json(init_result("2025-03-26")).header("mcp-session-id", "s-new")
        }
    })
    .await;
    let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", ""), ("mcp-session-id", "s-old")], INITIALIZE)).await;
    assert_eq!(sent.json()["error"]["data"]["reason"], "mcp-protocol-unsupported", "{}", sent.text());
    let recorded = h.mock.recorded();
    let deletes: Vec<_> = recorded.iter().filter(|r| r.method == "DELETE").collect();
    assert_eq!(deletes.len(), 1, "{recorded:?}");
    assert_eq!(deletes[0].header("mcp-session-id"), Some("s-new"));
}

/// A successful `initialize` hands the session to the client: no `DELETE` arrives, neither at once
/// nor later. The check runs for 400 ms after the answer, longer than the close of a refused one.
#[tokio::test]
async fn a_successful_initialize_sends_no_delete() {
    let init = init_result("2025-11-25");
    let cases: Vec<(&str, Reply)> = vec![("JSON", Reply::json(init.clone())), ("SSE", Reply::sse(format!("data: {init}\n\n")))];
    for (name, reply) in cases {
        let reply = reply.header("mcp-session-id", "s-kept");
        let h = harness(Opts::default(), move |r| if r.method == "DELETE" { Reply::status(200) } else { reply.clone() }).await;
        let sent = send(&h.app, request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)).await;
        assert_eq!(sent.status, StatusCode::OK, "{name}: {}", sent.text());
        assert_eq!(sent.header("mcp-session-id"), "s-kept", "{name}: the client gets its session");
        assert!(wait_for_delete(&h, "s-kept", Duration::from_millis(400)).await.is_none(), "{name}: {:?}", h.mock.recorded());
        assert_eq!(h.mock.recorded().len(), 1, "{name}");
    }
}

/// A client that goes away while the gateway waits for the `DELETE` of a refused session does not
/// cancel it: the `DELETE` runs to its answer.
#[tokio::test]
async fn a_request_dropped_during_the_close_still_ends_the_session() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(Opts::default(), |r| {
        if r.method == "DELETE" {
            Reply::status(200).delayed(Duration::from_millis(500))
        } else {
            Reply::json(init_result("2025-03-26")).header("mcp-session-id", "s-closing")
        }
    })
    .await;
    let mut req = Box::pin(h.app.clone().oneshot(request("POST", "github", &[("mcp-protocol-version", "")], INITIALIZE)));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        tokio::select! {
            _ = req.as_mut() => panic!("the request ended before the DELETE arrived"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
        if h.mock.recorded().iter().any(|r| r.method == "DELETE") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no DELETE arrived");
    }
    // The client leaves while the DELETE waits for its answer.
    drop(req);
    // The DELETE ran to its answer: the client of the gateway records one sample for it.
    assert_eq!(wait_for_samples(&snapshotter, 2).await, 2, "the DELETE was cancelled with the request");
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
        // I1: argument keys that differ only in case. Cedar would see `/safe`, the server can read `Path`.
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"t","arguments":{"path":"/safe","Path":"/etc/passwd"}}}"#.to_owned(),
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
    // A reachable second server: a followed redirect would reach it and get a valid answer.
    let target = McpMock::start(|_| Reply::json(LIST_RESULT)).await;
    let elsewhere = target.url();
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
        ("302", Reply::status(302).header("location", &elsewhere), 502, Some("mcp-upstream-unavailable"), None),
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
    assert_eq!(target.count(), 0, "the gateway follows no redirect");

    h.mock.script(|_| Reply::status(429).header("retry-after", "7"));
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sent.header("retry-after"), "7");

    // A connect failure: the route `closed` points at a port with no listener.
    let sent = send(&h.app, request("POST", "closed", &[], LIST)).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
}

/// I2: a 400, 404 or 405 passes its body only when it is a JSON-RPC error with the id of the request
/// (or `null`). A result, a server request, a notification or an error with another id is dropped
/// and counted: the client gets the status with an empty body, so a 404 still means "session
/// expired".
#[tokio::test]
async fn a_status_body_passes_only_as_the_error_of_the_request() {
    const MATCHING: &str = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"bad session"}}"#;
    const NULL_ID: &str = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"bad session"}}"#;
    let h = harness(Opts::default(), list_ok).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let dropped = [
        (400, LIST_RESULT),
        (400, r#"{"jsonrpc":"2.0","id":5,"method":"sampling/createMessage","params":{}}"#),
        (404, r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#),
        (405, r#"{"jsonrpc":"2.0","id":"1","error":{"code":-32000,"message":"another id"}}"#),
        // The Python SDK answers its HTTP errors with the id "server-error".
        (404, r#"{"jsonrpc":"2.0","id":"server-error","error":{"code":-32600,"message":"Session not found"}}"#),
    ];
    for (status, body) in dropped {
        h.mock.script(move |_| Reply::with_body(status, "application/json", body));
        let sent = post(&h, LIST).await;
        assert_eq!(sent.status.as_u16(), status, "{body}: {}", sent.text());
        assert!(sent.body.is_empty(), "{body}: {}", sent.text());
        assert!(sent.headers.get("content-type").is_none(), "{body}: {:?}", sent.headers);
    }
    let passing = [(404, MATCHING), (400, NULL_ID), (405, MATCHING)];
    for (status, body) in passing {
        h.mock.script(move |_| Reply::with_body(status, "application/json", body));
        let sent = post(&h, LIST).await;
        assert_eq!(sent.status.as_u16(), status, "{body}");
        assert_eq!(sent.text(), body);
    }
    let counts = messages(&snapshotter);
    let dropped_total: u64 = counts.iter().filter(|((d, _, o), _)| d == "to_client" && o == "dropped").map(|(_, v)| v).sum();
    assert_eq!(dropped_total, 5, "{counts:?}");
    // A GET has no request id: only a `null` id error passes.
    h.mock.script(|_| Reply::with_body(405, "application/json", MATCHING));
    let sent = send(&h.app, request("GET", "github", &[], "")).await;
    assert_eq!((sent.status.as_u16(), sent.body.is_empty()), (405, true), "{}", sent.text());
    h.mock.script(|_| Reply::with_body(405, "application/json", NULL_ID));
    let sent = send(&h.app, request("GET", "github", &[], "")).await;
    assert_eq!((sent.status.as_u16(), sent.text()), (405, NULL_ID.to_owned()));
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

// --- SSE answers and server requests (§§ 5.4.3-5.4.6) --------------------------------------------

const CALL: &str = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"search","arguments":{}}}"#;
const CALL_RESULT: &str = r#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"ok"}]}}"#;
const PROGRESS: &str = r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"t","progress":1}}"#;
const LIST_CHANGED: &str = r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#;
const UNAVAILABLE_REASON: &str = "mcp-upstream-unavailable";

/// The SSE events of a client body. Every line must be a `data:` line or the blank line that ends
/// an event: no `id:`, `retry:`, `event:` or comment reaches the client. Only lines that end with
/// LF count, so a last event with one LF (which an SSE client discards at EOF) is refused.
fn events(sent: &Sent) -> Vec<String> {
    let text = sent.text();
    let mut out = Vec::new();
    let mut data: Vec<&str> = Vec::new();
    for line in text.split_terminator('\n') {
        if line.is_empty() {
            if !data.is_empty() {
                out.push(data.join("\n"));
                data.clear();
            }
            continue;
        }
        let payload = line.strip_prefix("data: ").unwrap_or_else(|| panic!("a line that is not data: {line:?} in {text:?}"));
        data.push(payload);
    }
    assert!(data.is_empty(), "every event ends with a blank line: {text:?}");
    out
}

/// A call stream answers the `tools/call` with `body`; every other request (the gateway's own
/// answers) gets 202.
fn call_stream(body: String) -> impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static {
    move |r| {
        if r.rpc_method().as_deref() == Some("tools/call") {
            Reply::sse(body.clone()).header("mcp-session-id", "s-1")
        } else {
            Reply::status(202)
        }
    }
}

async fn post_call(h: &Harness) -> Sent {
    send(&h.app, request("POST", "github", &[("mcp-session-id", "s-1")], CALL)).await
}

/// Every `gateway_mcp_messages_total` series as `(direction, class, outcome) -> value`. One
/// snapshot: the debugging recorder resets what it reads.
fn messages(snapshotter: &metrics_util::debugging::Snapshotter) -> HashMap<(String, String, String), u64> {
    let mut out = HashMap::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        if key.key().name() != paigasus_observability::names::GATEWAY_MCP_MESSAGES_TOTAL {
            continue;
        }
        let label = |name: &str| key.key().labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
        let metrics_util::debugging::DebugValue::Counter(n) = value else {
            panic!("not a counter: {value:?}");
        };
        *out.entry((label("direction"), label("class"), label("outcome"))).or_insert(0) += n;
    }
    out
}

fn n(counts: &HashMap<(String, String, String), u64>, class: &str, outcome: &str) -> u64 {
    counts.get(&("to_client".to_owned(), class.to_owned(), outcome.to_owned())).copied().unwrap_or(0)
}

/// The notice result that replaces the whole result of the call with id 7 (§ 5.5.4).
fn assert_result_notice(event: &str) {
    let got: Value = serde_json::from_str(event).expect("a JSON-RPC message");
    let text = "[paigasus] tool result for \"github.search\" was replaced (tool-result-blocked).";
    assert_eq!(got, json!({"jsonrpc": "2.0", "id": 7, "result": {"content": [{"type": "text", "text": text}], "isError": true}}));
}

fn assert_unavailable(event: &str, id: Value) {
    let got: Value = serde_json::from_str(event).expect("a JSON-RPC message");
    assert_eq!(got["id"], id, "{got}");
    assert_eq!(got["error"]["code"], -32603, "{got}");
    assert_eq!(got["error"]["data"]["reason"], UNAVAILABLE_REASON, "{got}");
}

/// Review Focus 2: a priming event, a progress notification, a server `ping`, then the response.
/// The priming event is skipped, the progress is forwarded, the ping is answered by the gateway on a
/// `POST` with the same session, and the response comes last.
#[tokio::test]
async fn a_call_stream_with_priming_progress_and_ping() {
    let body = format!("id: prime-0\ndata: \n\nevent: message\nid: e-1\ndata: {PROGRESS}\n\ndata: {{\"jsonrpc\":\"2.0\",\"id\":\"srv-1\",\"method\":\"ping\"}}\n\nid: e-3\ndata: {CALL_RESULT}\n\n");
    let h = harness(Opts::default(), call_stream(body)).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = post_call(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "text/event-stream");
    assert_eq!(sent.header("mcp-session-id"), "s-1");
    assert_eq!(events(&sent), vec![PROGRESS.to_owned(), CALL_RESULT.to_owned()], "no priming event, no ping, the response last");

    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "the call and the gateway's answer to the ping: {recorded:?}");
    let answer = &recorded[1];
    assert_eq!(answer.method, "POST");
    assert_eq!(answer.path, "/mcp");
    assert_eq!(answer.json(), json!({"jsonrpc":"2.0","id":"srv-1","result":{}}));
    assert_eq!(answer.header("mcp-session-id"), Some("s-1"));
    assert_eq!(answer.header("authorization"), Some(CRED), "the credential goes with the answer to the route URL");
    assert_eq!(answer.header("mcp-protocol-version"), Some(VERSION));
    assert_eq!(answer.header("content-type"), Some("application/json"));
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "ping", "answered"), 1);
    assert_eq!(n(&counts, "progress", "forwarded"), 1);
    assert_eq!(n(&counts, "response", "forwarded"), 1);
    assert_eq!(n(&counts, "malformed", "dropped"), 0, "the priming event is not a message");
}

#[tokio::test]
async fn a_server_sampling_request_during_a_call_is_answered_32601_and_counted() {
    let body = format!("data: {{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"sampling/createMessage\",\"params\":{{}}}}\n\ndata: {CALL_RESULT}\n\n");
    let h = harness(Opts::default(), call_stream(body)).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = post_call(&h).await;
    assert_eq!(events(&sent), vec![CALL_RESULT.to_owned()], "the client never sees the server request");
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    let answer = recorded[1].json();
    assert_eq!(answer["id"], 5, "{answer}");
    assert_eq!(answer["error"]["code"], -32601, "{answer}");
    assert!(answer.get("result").is_none());
    assert_eq!(recorded[1].header("mcp-session-id"), Some("s-1"));
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "server_request_refused", "answered"), 1);
}

/// P-4: `"7"` is not `7`. The response with another id is dropped and counted; the real one passes.
#[tokio::test]
async fn a_response_with_another_id_is_dropped_and_counted() {
    let body = format!("data: {{\"jsonrpc\":\"2.0\",\"id\":\"7\",\"result\":{{\"content\":[]}}}}\n\ndata: {{\"jsonrpc\":\"2.0\",\"id\":8,\"result\":{{}}}}\n\ndata: {CALL_RESULT}\n\n");
    let h = harness(Opts::default(), call_stream(body)).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = post_call(&h).await;
    assert_eq!(events(&sent), vec![CALL_RESULT.to_owned()]);
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "response", "dropped"), 2);
    assert_eq!(n(&counts, "response", "forwarded"), 1);
}

#[tokio::test]
async fn a_stream_that_ends_before_the_response_gives_mcp_upstream_unavailable() {
    let h = harness(Opts::default(), call_stream(format!("data: {PROGRESS}\n\n"))).await;
    let sent = post_call(&h).await;
    assert_eq!(sent.status, StatusCode::OK);
    let got = events(&sent);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], PROGRESS);
    assert_unavailable(&got[1], json!(7));
}

/// § 5.11: a `tools/call` that the gateway answers with `mcp-upstream-unavailable` counts under
/// `outcome="upstream_unavailable"`, on the HTTP 502, on a JSON error answer and on a call stream that
/// ends first. A `tools/list` that fails the same way does not count.
#[tokio::test]
async fn a_call_answered_with_mcp_upstream_unavailable_is_counted() {
    // An HTTP 502: the server answers 500.
    let h = harness(Opts::default(), |_| Reply::with_body(500, "text/plain", "boom")).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = post_call(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "tools_call", "upstream_unavailable"), 1, "{counts:?}");

    // A JSON answer with another id: a JSON-RPC error.
    h.mock.script(|_| Reply::json(r#"{"jsonrpc":"2.0","id":"7","result":{}}"#));
    let sent = post_call(&h).await;
    assert_unavailable(&sent.text(), json!(7));
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "tools_call", "upstream_unavailable"), 1, "{counts:?}");

    // A call stream that ends before the response.
    h.mock.script(call_stream(format!("data: {PROGRESS}\n\n")));
    let sent = post_call(&h).await;
    assert_unavailable(&events(&sent)[1], json!(7));
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "tools_call", "upstream_unavailable"), 1, "{counts:?}");

    // A `tools/list` that fails with a 500 is not a call.
    h.mock.script(|_| Reply::with_body(500, "text/plain", "boom"));
    let sent = post(&h, LIST).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "tools_list", "upstream_unavailable"), 0, "{counts:?}");
    assert_eq!(n(&counts, "tools_call", "upstream_unavailable"), 0, "{counts:?}");
}

/// § 5.11: each upstream request records `gateway_mcp_upstream_duration_seconds{outcome}`.
#[tokio::test]
async fn each_upstream_request_records_its_duration() {
    let h = harness(Opts::default(), list_ok).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    assert_eq!(post(&h, LIST).await.status, StatusCode::OK);
    h.mock.script(|_| Reply::with_body(500, "text/plain", "boom"));
    assert_eq!(post(&h, LIST).await.status, StatusCode::BAD_GATEWAY);
    let mut samples: HashMap<String, usize> = HashMap::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        if key.key().name() != paigasus_observability::names::GATEWAY_MCP_UPSTREAM_DURATION_SECONDS {
            continue;
        }
        let labels: Vec<_> = key.key().labels().collect();
        assert_eq!(labels.len(), 1, "the outcome is the only label: {labels:?}");
        let metrics_util::debugging::DebugValue::Histogram(values) = value else {
            panic!("not a histogram: {value:?}");
        };
        *samples.entry(labels[0].value().to_owned()).or_insert(0) += values.len();
    }
    assert_eq!(samples.get("ok"), Some(&1), "{samples:?}");
    assert_eq!(samples.get("status"), Some(&1), "{samples:?}");
}

#[tokio::test]
async fn list_changed_is_forwarded() {
    let other = r#"{"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"x"}}"#;
    let h = harness(Opts::default(), call_stream(format!("data: {other}\n\ndata: {LIST_CHANGED}\n\ndata: {CALL_RESULT}\n\n"))).await;
    let sent = post_call(&h).await;
    assert_eq!(events(&sent), vec![LIST_CHANGED.to_owned(), CALL_RESULT.to_owned()], "another notification is dropped");
}

#[tokio::test]
async fn id_and_retry_fields_are_not_sent_to_the_client() {
    let body = format!(": a comment\nretry: 1000\nid: 41\nevent: message\ndata: {PROGRESS}\n\nid: 42\nretry: 5\ndata: {CALL_RESULT}\n\n");
    let h = harness(Opts::default(), call_stream(body)).await;
    let sent = post_call(&h).await;
    // `events` refuses any line that is not a `data:` line.
    assert_eq!(events(&sent), vec![PROGRESS.to_owned(), CALL_RESULT.to_owned()]);
    let text = sent.text();
    for field in ["id:", "retry:", "event:", ": a comment", "41", "1000"] {
        assert!(!text.contains(field), "the client got {field:?}: {text:?}");
    }
}

#[tokio::test]
async fn an_idle_stream_ends_after_the_idle_timeout() {
    let body = format!("data: {PROGRESS}\n\n");
    let h = harness(
        Opts {
            sse_idle_timeout_ms: 300,
            ..Opts::default()
        },
        move |r| {
            if r.rpc_method().as_deref() == Some("tools/call") {
                Reply::sse(body.clone()).held_open(Duration::from_secs(60))
            } else {
                Reply::status(202)
            }
        },
    )
    .await;
    let started = tokio::time::Instant::now();
    let sent = tokio::time::timeout(Duration::from_secs(10), post_call(&h)).await.expect("the idle timeout ends the stream");
    assert!(started.elapsed() >= Duration::from_millis(300), "{:?}", started.elapsed());
    let got = events(&sent);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], PROGRESS);
    assert_unavailable(&got[1], json!(7));
}

/// An oversized event can be the response, which the gateway cannot scan: the call ends with the
/// notice result in every mode (§ 5.5.4; this harness is in enforce mode).
#[tokio::test]
async fn an_oversized_event_ends_the_call_with_the_notice() {
    let big = format!(r#"{{"jsonrpc":"2.0","id":7,"result":{{"content":[{{"type":"text","text":"{}"}}]}}}}"#, "x".repeat(600));
    let h = harness(
        Opts {
            max_event_bytes: 512,
            ..Opts::default()
        },
        call_stream(format!("data: {PROGRESS}\n\ndata: {big}\n\ndata: {CALL_RESULT}\n\n")),
    )
    .await;
    let sent = post_call(&h).await;
    let got = events(&sent);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0], PROGRESS);
    assert_result_notice(&got[1]);
    assert!(!sent.text().contains("xxxx"), "no byte of the oversized event reaches the client");
}

/// A `GET` stream has no call: a response on it is dropped and counted, a server request is
/// answered, and only the allowed notifications reach the client.
#[tokio::test]
async fn get_streams_are_filtered_and_drop_responses() {
    let body = format!(
        "id: g-0\ndata: \n\ndata: {CALL_RESULT}\n\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{{}}}}\n\ndata: {{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"roots/list\"}}\n\ndata: {LIST_CHANGED}\n\n"
    );
    let h = harness(Opts::default(), move |r| if r.method == "GET" { Reply::sse(body.clone()) } else { Reply::status(202) }).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = send(&h.app, request("GET", "github", &[("mcp-session-id", "s-g")], "")).await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.header("content-type"), "text/event-stream");
    assert_eq!(events(&sent), vec![LIST_CHANGED.to_owned()]);
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "response", "dropped"), 1);
    assert_eq!(n(&counts, "other_notification", "dropped"), 1);
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "{recorded:?}");
    assert_eq!(recorded[1].method, "POST");
    assert_eq!(recorded[1].json()["error"]["code"], -32601);
    assert_eq!(recorded[1].header("mcp-session-id"), Some("s-g"));
}

/// The client reads the progress while the server still holds the rest of its answer: the mock
/// sends the tail only after the test has the progress frame. The gateway's ping answer goes out
/// after the progress and before the held response reaches the client.
#[tokio::test]
async fn progress_comes_at_once_and_the_ping_is_answered_before_the_response() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let tail = format!("data: {{\"jsonrpc\":\"2.0\",\"id\":\"srv-1\",\"method\":\"ping\"}}\n\ndata: {CALL_RESULT}\n\n");
    let mock_gate = Arc::clone(&gate);
    let h = harness(Opts::default(), move |r| {
        if r.rpc_method().as_deref() == Some("tools/call") {
            Reply::sse(format!("data: {PROGRESS}\n\n")).then(Duration::ZERO, tail.clone()).gated(Arc::clone(&mock_gate))
        } else {
            Reply::status(202)
        }
    })
    .await;
    let resp = h.app.clone().oneshot(request("POST", "github", &[("mcp-session-id", "s-1")], CALL)).await.expect("the router answers");
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body().into_data_stream();
    // A relay that buffers the progress gets no tail to flush it, so this wait runs out.
    let first = tokio::time::timeout(Duration::from_secs(10), body.next())
        .await
        .expect("the progress comes before the tail")
        .expect("a first event")
        .expect("bytes");
    assert_eq!(first, format!("data: {PROGRESS}\n\n").as_bytes());
    assert_eq!(h.mock.count(), 1, "no ping answer before the ping");
    gate.notify_one();
    let second = body.next().await.expect("the response").expect("bytes");
    assert_eq!(second, format!("data: {CALL_RESULT}\n\n").as_bytes());
    let recorded = h.mock.recorded();
    assert_eq!(recorded.len(), 2, "the ping answer went out before the response was released");
    assert_eq!(recorded[1].json(), json!({"jsonrpc":"2.0","id":"srv-1","result":{}}));
    assert!(body.next().await.is_none(), "the stream ends after the response");
}

/// § 5.10: a `POST` request takes a stream slot before the send. The eleventh concurrent call of a
/// principal gets 429 and never reaches the server.
#[tokio::test]
async fn a_post_sse_stream_takes_a_slot_before_the_send() {
    let h = harness(
        Opts {
            sse_idle_timeout_ms: 60_000,
            ..Opts::default()
        },
        |_| Reply::sse(format!("data: {PROGRESS}\n\n")).held_open(Duration::from_secs(60)),
    )
    .await;
    let mut held = Vec::new();
    for _ in 0..10 {
        let app = h.app.clone();
        held.push(tokio::spawn(async move { send(&app, request("POST", "github", &[], CALL)).await }));
    }
    let start = tokio::time::Instant::now();
    while h.mock.count() < 10 {
        assert!(start.elapsed() < Duration::from_secs(10), "the ten calls reach the server");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let refused = send(&h.app, request("POST", "github", &[], CALL)).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code(&refused), "rate-limited");
    assert_eq!(refused.header("retry-after"), "1");
    assert_eq!(h.mock.count(), 10, "the refused call made no upstream request");
    // A notification has no answer stream: it takes no slot.
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    h.mock.script(|_| Reply::status(202));
    assert_eq!(post(&h, note).await.status, StatusCode::ACCEPTED);
    for task in held {
        task.abort();
    }
}

/// A JSON answer frees its slot when it returns: more sequential calls than the cap all pass.
#[tokio::test]
async fn a_json_answer_frees_its_slot() {
    let h = harness(
        Opts {
            max_streams_per_principal: 1,
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    for _ in 0..3 {
        assert_eq!(post(&h, LIST).await.status, StatusCode::OK);
    }
}

/// A flood of server requests: after 32 answers, the next request ends the call stream.
#[tokio::test]
async fn a_ping_flood_ends_at_the_server_request_cap() {
    let mut body = String::new();
    for i in 0..100 {
        body.push_str(&format!("data: {{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"ping\"}}\n\n"));
    }
    body.push_str(&format!("data: {CALL_RESULT}\n\n"));
    let h = harness(Opts::default(), call_stream(body)).await;
    let sent = post_call(&h).await;
    let got = events(&sent);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_unavailable(&got[0], json!(7));
    assert_eq!(h.mock.count(), 1 + 32, "the call and 32 ping answers");
}

/// A ping flood at a server that never answers the `POST`: `sse_max_stream_secs` still ends the
/// stream on time, and the server gets at most 32 answers.
#[tokio::test]
async fn a_ping_flood_with_a_silent_server_ends_at_the_stream_bound() {
    let mut body = String::new();
    for i in 0..100 {
        body.push_str(&format!("data: {{\"jsonrpc\":\"2.0\",\"id\":{i},\"method\":\"ping\"}}\n\n"));
    }
    let h = harness(
        Opts {
            sse_max_stream_secs: 1,
            ..Opts::default()
        },
        move |r| {
            if r.rpc_method().as_deref() == Some("tools/call") {
                Reply::sse(body.clone())
            } else {
                Reply::status(202).delayed(Duration::from_secs(60))
            }
        },
    )
    .await;
    let started = tokio::time::Instant::now();
    let sent = tokio::time::timeout(Duration::from_secs(10), post_call(&h)).await.expect("the stream ends");
    // The stream bound ended the stream: not an early end before the first ping answer.
    assert!(started.elapsed() >= Duration::from_secs(1), "{:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    let got = events(&sent);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_unavailable(&got[0], json!(7));
    assert!(h.mock.count() >= 2, "the call and one ping answer at least: {}", h.mock.count());
    assert!(h.mock.count() <= 1 + 32, "{}", h.mock.count());
}

/// A stream that trickles a notification more often than the idle time still ends at
/// `sse_max_stream_secs`.
#[tokio::test]
async fn a_trickle_stream_ends_at_sse_max_stream_secs() {
    let h = harness(
        Opts {
            sse_max_stream_secs: 1,
            ..Opts::default()
        },
        |r| {
            if r.rpc_method().as_deref() == Some("tools/call") {
                let mut reply = Reply::sse(format!("data: {PROGRESS}\n\n"));
                for _ in 0..50 {
                    reply = reply.then(Duration::from_millis(200), format!("data: {PROGRESS}\n\n"));
                }
                reply
            } else {
                Reply::status(202)
            }
        },
    )
    .await;
    let started = tokio::time::Instant::now();
    let sent = tokio::time::timeout(Duration::from_secs(10), post_call(&h)).await.expect("the stream ends");
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(1) && elapsed < Duration::from_secs(4), "{elapsed:?}");
    let got = events(&sent);
    assert!(got.len() >= 2, "{got:?}");
    assert!(got[..got.len() - 1].iter().all(|e| e == PROGRESS), "{got:?}");
    assert_unavailable(got.last().unwrap(), json!(7));
}

/// Serve the gateway of `h` on a TCP port and send it one request, as a client that did not read yet.
async fn connect(h: &Harness, method: &str, body: &str) -> TcpStream {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = h.app.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut client = TcpStream::connect(addr).await.expect("connect");
    let head = format!(
        "{method} /mcp/github HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer {CALLER_KEY}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nmcp-protocol-version: {VERSION}\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    client.write_all(format!("{head}{body}").as_bytes()).await.expect("send");
    client
}

/// How long the server's stream stayed open, or `None` when it is still open after `most`.
async fn closed_within(h: &Harness, most: Duration) -> Option<Duration> {
    let started = tokio::time::Instant::now();
    while h.mock.closed() == 0 {
        if started.elapsed() >= most {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Some(started.elapsed())
}

/// A server that sends large events with no end, on a call stream and on a `GET` stream.
fn endless_events(_: &McpRecorded) -> Reply {
    let note = json!({"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":"t","progress":1,"message":"x".repeat(60_000)}});
    Reply::sse(format!("data: {note}\n\n")).endless()
}

/// SMA-1104: hyper does not poll the body while the client does not read. The connection to the
/// server still ends at `sse_max_stream_secs`.
#[tokio::test]
async fn a_client_that_does_not_read_cannot_pass_sse_max_stream_secs() {
    for (method, body) in [("POST", CALL), ("GET", "")] {
        for reads in [true, false] {
            let h = harness(
                Opts {
                    sse_max_stream_secs: 1,
                    ..Opts::default()
                },
                endless_events,
            )
            .await;
            let mut client = connect(&h, method, body).await;
            let closed = if reads {
                let read = async { while client.read(&mut [0; 65_536]).await.is_ok_and(|n| n > 0) {} };
                tokio::select! {
                    closed = closed_within(&h, Duration::from_secs(8)) => closed,
                    () = async { read.await; std::future::pending().await } => unreachable!(),
                }
            } else {
                closed_within(&h, Duration::from_secs(8)).await
            };
            let closed = closed.unwrap_or_else(|| panic!("{method}, reads: {reads}: the stream of the server is still open"));
            assert!(closed >= Duration::from_millis(900) && closed < Duration::from_secs(4), "{method}, reads: {reads}: {closed:?}");
        }
    }
}

/// SMA-1104: a client that does not read and then goes away ends the connection to the server at once.
#[tokio::test]
async fn a_client_that_does_not_read_and_goes_away_ends_the_stream_of_the_server() {
    let h = harness(Opts::default(), endless_events).await;
    let client = connect(&h, "POST", CALL).await;
    assert_eq!(closed_within(&h, Duration::from_millis(500)).await, None, "the client is still there");
    drop(client);
    assert!(closed_within(&h, Duration::from_secs(3)).await.is_some(), "the stream of the server is still open");
}

/// A message that does not parse may be the response: the call ends with the notice result in
/// enforce mode (§ 5.4.1; this harness is in enforce mode), and the bytes never reach the client.
#[tokio::test]
async fn a_malformed_message_on_a_call_stream_is_never_forwarded() {
    let h = harness(
        Opts::default(),
        call_stream(format!("data: {{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{{\"a\":1,\"a\":2}}}}\n\ndata: {CALL_RESULT}\n\n")),
    )
    .await;
    let sent = post_call(&h).await;
    let got = events(&sent);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_result_notice(&got[0]);
}

/// An SSE answer to `initialize` is read for at most `json_timeout_ms`, not `sse_max_stream_secs`.
#[tokio::test]
async fn an_sse_answer_to_initialize_is_bounded_by_the_json_timeout() {
    let h = harness(
        Opts {
            json_timeout_ms: 500,
            ..Opts::default()
        },
        |_| Reply::sse(format!("data: {PROGRESS}\n\n")).held_open(Duration::from_secs(60)),
    )
    .await;
    let started = tokio::time::Instant::now();
    let sent = tokio::time::timeout(Duration::from_secs(10), post(&h, INITIALIZE)).await.expect("the answer comes");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert_eq!(sent.header("content-type"), "application/json");
    assert_eq!(sent.json()["error"]["data"]["reason"], UNAVAILABLE_REASON);
}

/// The slot of a `GET` stream is held by the client body: while the stream is open the cap is full,
/// and when the client drops the body the slot is free.
#[tokio::test]
async fn a_get_stream_holds_its_slot_until_the_client_goes() {
    let h = harness(
        Opts {
            max_streams_per_principal: 1,
            ..Opts::default()
        },
        |_| Reply::sse(format!("data: {LIST_CHANGED}\n\n")).held_open(Duration::from_secs(60)),
    )
    .await;
    let open = h.app.clone().oneshot(request("GET", "github", &[], "")).await.expect("the router answers");
    assert_eq!(open.status(), StatusCode::OK);
    let refused = send(&h.app, request("GET", "github", &[], "")).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "the open stream holds the slot");
    drop(open);
    let again = h.app.clone().oneshot(request("GET", "github", &[], "")).await.expect("the router answers");
    assert_eq!(again.status(), StatusCode::OK, "the dropped stream freed its slot");
}

/// An SSE answer to `initialize` is read up to its response and answered as JSON, rewritten.
#[tokio::test]
async fn an_sse_answer_to_initialize_is_rewritten_as_json() {
    let result = init_result("2025-11-25");
    let h = harness(Opts::default(), move |_| {
        Reply::sse(format!("id: p\ndata: \n\ndata: {PROGRESS}\n\ndata: {result}\n\n")).header("mcp-session-id", "s-i")
    })
    .await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = post(&h, INITIALIZE).await;
    let counts = messages(&snapshotter);
    assert_eq!(n(&counts, "progress", "dropped"), 1, "no client stream: the notification is dropped, counted once");
    assert_eq!(n(&counts, "progress", "forwarded"), 0);
    assert_eq!(n(&counts, "malformed", "dropped"), 0);
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "application/json");
    assert_eq!(sent.header("mcp-session-id"), "s-i");
    let got = sent.json();
    assert_eq!(got["result"]["capabilities"], json!({"tools":{"listChanged":true}}));
    assert!(got["result"].get("instructions").is_none(), "{got}");
}

/// An SSE answer to `initialize` with a version the gateway does not support: the client gets the
/// error as JSON and never the session, and the gateway ends that session.
#[tokio::test]
async fn an_sse_answer_to_initialize_with_an_unsupported_version_closes_the_session() {
    let result = init_result("2024-11-05");
    let h = harness(Opts::default(), move |r| {
        if r.method == "POST" {
            Reply::sse(format!("data: {result}\n\n")).header("mcp-session-id", "s-old")
        } else {
            Reply::status(200)
        }
    })
    .await;
    let sent = post(&h, INITIALIZE).await;
    assert_eq!(sent.json()["error"]["data"]["reason"], "mcp-protocol-unsupported");
    assert_eq!(sent.header("mcp-session-id"), "");
    let recorded = h.mock.recorded();
    assert_eq!((recorded[1].method.as_str(), recorded[1].header("mcp-session-id")), ("DELETE", Some("s-old")));
}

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
async fn an_unknown_label_uses_the_request_rate() {
    let h = harness(
        Opts {
            limits: Some(limits(rules(Some(2), None, None), Arc::new(MemoryLimitStore::new()))),
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    for _ in 0..2 {
        let sent = send(&h.app, request("POST", "nope", &[], LIST)).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{}", sent.text());
    }
    let third = send(&h.app, request("POST", "nope", &[], LIST)).await;
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS, "{}", third.text());
    assert_eq!(code(&third), "rate-limited");
    // The 429 shows nothing about the label: a known label gets the same answer.
    let known = send(&h.app, request("POST", "github", &[], LIST)).await;
    assert_eq!(known.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(known.body, third.body, "the 429 body does not depend on the label");
    // Only the ids of the request differ.
    let stable = |sent: &Sent| {
        let mut pairs: Vec<(String, String)> = sent
            .headers
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "paigasus-request-id" | "paigasus-correlation-id" | "date"))
            .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or_default().to_owned()))
            .collect();
        pairs.sort();
        pairs
    };
    assert_eq!(stable(&known), stable(&third), "the 429 headers do not depend on the label");
    assert_eq!(h.mock.count(), 0);
}

/// The org check comes before the limiter. A scope with no org gets 404 and uses no rate, so the
/// counter of unscoped requests stays at zero.
#[tokio::test]
async fn a_scope_with_no_org_gets_404_and_uses_no_request_rate() {
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(
        Opts {
            scope: ROOT_PRN,
            limits: Some(limits(rules(Some(1), None, None), Arc::new(MemoryLimitStore::new()))),
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    for _ in 0..3 {
        let sent = post(&h, LIST).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{}", sent.text());
        assert_eq!(code(&sent), "mcp-server-not-found");
    }
    let unscoped: Vec<_> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(k, ..)| k.key().name() == "gateway_limit_unscoped_requests_total")
        .collect();
    assert!(unscoped.is_empty(), "no unscoped request is counted: {unscoped:?}");
    assert_eq!(h.mock.count(), 0);
}

/// A 503 from the registry also uses one unit of the request rate.
#[tokio::test]
async fn a_registry_failure_uses_the_request_rate() {
    let h = harness(
        Opts {
            registry_fails: true,
            limits: Some(limits(rules(Some(2), None, None), Arc::new(MemoryLimitStore::new()))),
            ..Opts::default()
        },
        list_ok,
    )
    .await;
    for _ in 0..2 {
        let sent = post(&h, LIST).await;
        assert_eq!(sent.status, StatusCode::SERVICE_UNAVAILABLE, "{}", sent.text());
        assert_eq!(code(&sent), "mcp-registry-unavailable");
    }
    let third = post(&h, LIST).await;
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS, "{}", third.text());
    assert_eq!(code(&third), "rate-limited");
}

#[tokio::test]
async fn a_team_key_asks_invoke_mcp_tool_on_its_own_scope() {
    for method in ["POST", "GET", "DELETE"] {
        let h = harness(Opts { scope: TEAM_PRN, ..Opts::default() }, |_| Reply::status(405)).await;
        let _ = send(&h.app, request(method, "github", &[], LIST)).await;
        assert_eq!(*h.iam.resources.lock().unwrap(), vec![("InvokeMcpTool".to_owned(), TEAM_PRN.to_owned())], "{method}");
    }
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
