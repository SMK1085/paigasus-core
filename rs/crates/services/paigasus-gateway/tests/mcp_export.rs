// SPDX-License-Identifier: Apache-2.0

//! `GET /mcp/{label}/tools` (SMA-756 § 5.1.4): the export of a server's tools for `ImportTools`. The
//! real router, auth middleware, proxy and MCP client run against a fake IAM, an in-memory registry
//! and the fake MCP server of `support::mcp_mock` on `[::1]` (the address rule is in `mcp_proxy.rs`).

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, ModernSettings, StreamCounter};
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::decision_log::{DecisionLog, OsEntropy};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::OnUnavailable;
use paigasus_gateway_core::decision_log::DecisionRecord;
use paigasus_iam_core::tool_policy::{CatalogLimits, ImportFormat, parse_import};
use paigasus_observability::names;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use serde_json::{Value, json};
use support::limits::Sent;
use support::mcp_mock::{McpMock, McpRecorded, Reply};
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const TEAM_PRN: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1c3-0000-7000-8000-0000000000d4";
const PROJECT_PRN: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:project/0190a1c3-0000-7000-8000-0000000000d5";
const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001";
const CALLER_KEY: &str = "pgs_sk_caller-key-9c1d";
const CRED: &str = "Bearer cred-7f3a";
const NEWEST: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";

// --- the fakes ---------------------------------------------------------------------------------

/// An active API-key caller. The self-query answers `true` only for the actions in `allowed`.
struct McpIam {
    scope: String,
    allowed: Vec<&'static str>,
    asked: Mutex<Vec<String>>,
    /// The resource PRN of every self-query, in order.
    resources: Mutex<Vec<String>>,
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
        unreachable!("the export route never exports")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push(action.to_owned());
        self.resources.lock().unwrap().push(resource_prn.to_owned());
        Ok(self.allowed.contains(&action))
    }

    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not a token")))
    }
}

/// The registry: org A has `github` (the fake server) and `closed`; the catalog holds one tool.
struct Registry {
    url: String,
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

    async fn tenant(&self, _org: Uuid) -> Result<TenantPolicies, SourceError> {
        Ok(TenantPolicies {
            text: String::new(),
            catalog: vec!["github.search".to_owned()],
            version: "v1".to_owned(),
            settings: None,
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
            mcp_servers: vec![McpRoute {
                label: "github".to_owned(),
                label_key: "github".to_owned(),
                url: reqwest::Url::parse(&self.url).unwrap(),
            }],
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

// --- the harness -------------------------------------------------------------------------------

struct Opts {
    allowed: Vec<&'static str>,
    scope: &'static str,
    max_pages: u32,
    max_bytes: usize,
    /// `modern_enabled`. Off by default, so the phase 1 tests see only the phase 1 sequence.
    modern: bool,
    json_timeout_ms: u64,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            allowed: vec!["ManageToolCatalog"],
            scope: ORG_A_PRN,
            max_pages: 20,
            max_bytes: 4_194_304,
            modern: false,
            json_timeout_ms: 5_000,
        }
    }
}

struct Harness {
    app: Router,
    mock: McpMock,
    iam: Arc<McpIam>,
    records: Arc<Records>,
}

async fn harness(opts: Opts, script: impl Fn(&McpRecorded) -> Reply + Send + Sync + 'static) -> Harness {
    let mock = McpMock::start(script).await;
    let iam = Arc::new(McpIam {
        scope: opts.scope.to_owned(),
        allowed: opts.allowed.clone(),
        asked: Mutex::new(Vec::new()),
        resources: Mutex::new(Vec::new()),
    });
    let cfg = McpConfig {
        enabled: true,
        connect_timeout_ms: 1_000,
        json_timeout_ms: opts.json_timeout_ms,
        export_max_pages: opts.max_pages,
        export_max_bytes: opts.max_bytes,
        private_target: vec![PrivateTarget {
            org: ORG_A,
            cidrs: vec!["::1/128".to_owned()],
        }],
        ..McpConfig::default()
    };
    let clients = McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build");
    let cache = PolicyCache::new(
        Arc::new(Registry { url: mock.url() }),
        CacheSettings {
            refresh: Duration::from_secs(60),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(600),
            load_timeout: Duration::from_secs(2),
        },
        Arc::new(HmacHistoryDigester::keyless()),
    );
    let records = Arc::new(Records::default());
    let settings = McpSettings {
        max_request_bytes: cfg.max_request_bytes,
        max_response_bytes: cfg.max_response_bytes,
        registry_timeout: Duration::from_secs(2),
        sse_idle_timeout: Duration::from_secs(5),
        sse_max_stream: Duration::from_secs(60),
        max_event_bytes: cfg.max_event_bytes,
        export_max_pages: cfg.export_max_pages,
        export_max_bytes: cfg.export_max_bytes,
    };
    let policy = McpPolicy {
        decider: Arc::new(CedarDecider::new(Arc::new(DecisionRecorder::new(records.clone(), Arc::new(SystemClock), Arc::new(OsEntropy), None)))),
        digester: Arc::new(HmacHistoryDigester::keyless()),
        on_policy_unavailable: OnUnavailable::Closed,
        load_timeout: Duration::from_secs(2),
        detection: true,
    };
    let proxy = McpProxy::new(clients, cache, StreamCounter::new(cfg.max_streams_per_org, cfg.max_streams_per_principal), settings, policy).with_modern(ModernSettings {
        enabled: opts.modern,
        ..ModernSettings::default()
    });
    let app = router(AppState {
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        decision_trace: None,
        agent_export: None,
        credential_test: None,
        agent_screen: None,
        mcp: Some(Arc::new(proxy)),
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
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    });
    Harness { app, mock, iam, records }
}

fn export_request(label: &str, method: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("/mcp/{label}/tools"))
        .header("authorization", format!("Bearer {CALLER_KEY}"))
        .header("paigasus-upstream-authorization", CRED)
        .body(Body::empty())
        .unwrap()
}

async fn export(h: &Harness) -> Sent {
    send(&h.app, export_request("github", "GET")).await
}

async fn send(app: &Router, req: Request<Body>) -> Sent {
    let resp = app.clone().oneshot(req).await.expect("the router answers");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

fn code(sent: &Sent) -> String {
    sent.json()["error"]["code"].as_str().unwrap_or_default().to_owned()
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": "d", "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}}})
}

/// A server that has three pages of tools. `initialize` issues the session `s-1`.
fn three_pages(r: &McpRecorded) -> Reply {
    let id = r.json()["id"].clone();
    let rpc = |result: Value| Reply::json(json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string());
    match (r.method.as_str(), r.rpc_method().as_deref()) {
        ("POST", Some("initialize")) => rpc(json!({"protocolVersion": NEWEST, "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}})).header("mcp-session-id", "s-1"),
        ("POST", Some("notifications/initialized")) => Reply::status(202),
        ("POST", Some("tools/list")) => match r.json()["params"]["cursor"].as_str() {
            None => rpc(json!({"tools": [tool("search"), tool("bad name")], "nextCursor": "c2"})),
            Some("c2") => rpc(json!({"tools": [tool("outside_catalog")], "nextCursor": "c3"})),
            Some(_) => rpc(json!({"tools": [tool("read")]})),
        },
        ("DELETE", _) => Reply::status(200),
        _ => Reply::status(400),
    }
}

/// A server whose `tools/list` never ends: every page has a cursor.
fn endless(r: &McpRecorded) -> Reply {
    let id = r.json()["id"].clone();
    if r.rpc_method().as_deref() == Some("tools/list") {
        let n = r.json()["params"]["cursor"].as_str().map_or(0, |c| c.parse::<u32>().unwrap());
        return Reply::json(json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [tool(&format!("t{n}"))], "nextCursor": (n + 1).to_string()}}).to_string());
    }
    three_pages(r)
}

fn sequence(h: &Harness) -> Vec<String> {
    h.mock.recorded().iter().map(|r| r.rpc_method().unwrap_or_else(|| r.method.clone())).collect()
}

// --- the export --------------------------------------------------------------------------------

#[tokio::test]
async fn three_pages_are_joined_unfiltered() {
    let h = harness(Opts::default(), three_pages).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "application/json");
    assert_eq!(sent.json(), json!({"tools": [tool("search"), tool("bad name"), tool("outside_catalog"), tool("read")]}));

    assert_eq!(sequence(&h), ["initialize", "notifications/initialized", "tools/list", "tools/list", "tools/list", "DELETE"]);
    let recorded = h.mock.recorded();
    let init = recorded[0].json();
    assert_eq!(init["params"]["protocolVersion"], NEWEST);
    assert_eq!(init["params"]["capabilities"], json!({}), "no client capabilities");
    assert_eq!(recorded[2].json()["params"].get("cursor"), None);
    assert_eq!(recorded[3].json()["params"]["cursor"], "c2");
    assert_eq!(recorded[4].json()["params"]["cursor"], "c3");
    for r in &recorded {
        assert_eq!(r.header("authorization"), Some(CRED), "the credential goes to the route URL: {r:?}");
        assert_eq!(r.path, "/mcp");
    }
    for r in &recorded[1..] {
        assert_eq!(r.header("mcp-session-id"), Some("s-1"), "{r:?}");
        assert_eq!(r.header("mcp-protocol-version"), Some(NEWEST), "{r:?}");
    }
    assert_eq!(recorded[0].header("mcp-session-id"), None);
}

#[tokio::test]
async fn the_page_limit_and_the_byte_limit_give_502() {
    // The page limit: the server never ends the list.
    let h = harness(Opts { max_pages: 3, ..Opts::default() }, endless).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
    let lists = sequence(&h).iter().filter(|m| *m == "tools/list").count();
    assert_eq!(lists, 3, "the export stops at the page limit: {:?}", sequence(&h));
    assert_eq!(sequence(&h).last().map(String::as_str), Some("DELETE"), "the session ends after a refusal too");

    // The byte limit: the pages together are larger than the cap.
    let h = harness(Opts { max_bytes: 400, ..Opts::default() }, three_pages).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
    assert_eq!(sequence(&h).last().map(String::as_str), Some("DELETE"));
}

#[tokio::test]
async fn a_caller_without_manage_tool_catalog_gets_403() {
    let h = harness(Opts { allowed: vec![], ..Opts::default() }, three_pages).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::FORBIDDEN);
    assert_eq!(code(&sent), "insufficient-permissions");
    assert_eq!(*h.iam.asked.lock().unwrap(), vec!["ManageToolCatalog"]);
    assert_eq!(h.mock.count(), 0);
}

/// `mcp_user` holds `InvokeMcpTool`, not `ManageToolCatalog`: it cannot export.
#[tokio::test]
async fn a_caller_with_only_mcp_user_gets_403() {
    let h = harness(
        Opts {
            allowed: vec!["InvokeMcpTool", "InvokeModel"],
            ..Opts::default()
        },
        three_pages,
    )
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::FORBIDDEN);
    assert_eq!(*h.iam.asked.lock().unwrap(), vec!["ManageToolCatalog"], "the route asks no other action");
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn unknown_labels_and_root_keys_give_the_same_404() {
    let h = harness(Opts::default(), three_pages).await;
    let unknown = send(&h.app, export_request("nope", "GET")).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(code(&unknown), "mcp-server-not-found");
    let root = harness(Opts { scope: ROOT_PRN, ..Opts::default() }, three_pages).await;
    let sent = export(&root).await;
    assert_eq!(sent.status, StatusCode::NOT_FOUND);
    assert_eq!(sent.body, unknown.body, "one body for both");
    assert_eq!(h.mock.count() + root.mock.count(), 0);
}

#[tokio::test]
async fn head_opens_no_upstream_session() {
    let h = harness(Opts::default(), three_pages).await;
    let sent = send(&h.app, export_request("github", "HEAD")).await;
    assert_eq!(sent.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(h.mock.count(), 0);
}

#[tokio::test]
async fn the_session_is_deleted_at_the_end() {
    let h = harness(Opts::default(), three_pages).await;
    assert_eq!(export(&h).await.status, StatusCode::OK);
    let recorded = h.mock.recorded();
    let last = recorded.last().unwrap();
    assert_eq!(last.method, "DELETE");
    assert_eq!(last.header("mcp-session-id"), Some("s-1"));
    assert_eq!(last.header("mcp-protocol-version"), Some(NEWEST));
    assert_eq!(last.header("authorization"), Some(CRED));
    assert_eq!(recorded.iter().filter(|r| r.method == "DELETE").count(), 1);
}

#[tokio::test]
async fn an_upstream_401_gives_the_unauthorized_reason() {
    let h = harness(Opts::default(), |_| Reply::status(401)).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unauthorized");
}

/// The headers and the end of the body each come inside `json_timeout_ms`, but the whole answer
/// does not. A single-answer SSE read ends at the deadline of the request.
#[tokio::test]
async fn an_sse_answer_ends_at_the_request_deadline() {
    let opts = Opts {
        json_timeout_ms: 2_000,
        ..Opts::default()
    };
    let h = harness(opts, |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("tools/list") {
            let id = r.json()["id"].clone();
            let msg = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [tool("late")]}});
            return Reply::sse("").delayed(Duration::from_millis(1_400)).then(Duration::from_millis(1_400), format!("data: {msg}\n\n"));
        }
        three_pages(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
}

#[tokio::test]
async fn an_sse_answer_to_tools_list_is_read() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("tools/list") {
            let id = r.json()["id"].clone();
            let msg = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [tool("sse_tool")]}});
            return Reply::sse(format!("id: p-0\ndata: \n\ndata: {msg}\n\n"));
        }
        three_pages(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.json(), json!({"tools": [tool("sse_tool")]}));
}

#[tokio::test]
async fn the_export_writes_no_decision_and_no_history() {
    let h = harness(Opts::default(), three_pages).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    assert_eq!(export(&h).await.status, StatusCode::OK);
    assert!(h.records.0.lock().unwrap().is_empty(), "no decision record");
    let mut exports = Vec::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let name = key.key().name();
        assert_ne!(name, names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, "the export hides nothing");
        if name == names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL {
            let labels: Vec<(String, String)> = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
            let metrics_util::debugging::DebugValue::Counter(n) = value else { panic!("not a counter") };
            exports.push((labels, n));
        }
    }
    assert_eq!(exports, vec![(vec![("outcome".to_owned(), "ok".to_owned())], 1)]);
}

/// The export is the document that `ImportTools` accepts, with the label as the namespace.
#[tokio::test]
async fn import_tools_accepts_the_export_unchanged() {
    let h = harness(Opts::default(), three_pages).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK);
    let imported = parse_import(ImportFormat::McpToolsList, &sent.json(), Some("github"), &CatalogLimits::default()).expect("the export imports");
    let names: Vec<String> = imported.tools.iter().map(|t| t.name.display.clone()).collect();
    assert_eq!(names, ["github.search", "github.outside_catalog", "github.read"]);
    assert_eq!(imported.skipped, vec![(1, "invalid_name".to_owned())], "the name outside the grammar is skipped");
}

/// § 5.1.4: the check is against the org PRN. IAM does not apply the scope of an API key, so an org-scoped
/// key is the only key that reaches this check (a narrower key is refused locally, see the next test).
#[tokio::test]
async fn an_org_key_asks_the_org_prn() {
    let h = harness(Opts::default(), three_pages).await;
    assert_eq!(export(&h).await.status, StatusCode::OK);
    assert_eq!(*h.iam.resources.lock().unwrap(), vec![ORG_A_PRN]);
}

/// IAM never reads the scope of a key, so the gateway refuses a narrower key itself, before IAM and the server.
#[tokio::test]
async fn a_narrower_key_is_refused_locally_even_when_iam_allows_everything() {
    for scope in [TEAM_PRN, PROJECT_PRN] {
        let h = harness(Opts { scope, ..Opts::default() }, three_pages).await;
        let sent = export(&h).await;
        assert_eq!(sent.status, StatusCode::FORBIDDEN, "{scope}");
        assert_eq!(code(&sent), "insufficient-permissions");
        assert!(h.iam.asked.lock().unwrap().is_empty(), "IAM is not asked: {:?}", h.iam.asked.lock().unwrap());
        assert_eq!(h.mock.count(), 0);
    }
}

#[tokio::test]
async fn an_upstream_429_passes_with_its_retry_after() {
    let h = harness(Opts::default(), |_| Reply::status(429).header("retry-after", "7")).await;
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS, "{}", sent.text());
    assert_eq!(sent.header("retry-after"), "7");
    let outcomes: Vec<String> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(k, ..)| k.key().name() == names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL)
        .flat_map(|(k, ..)| k.key().labels().map(|l| l.value().to_owned()).collect::<Vec<_>>())
        .collect();
    assert_eq!(outcomes, ["too_many"]);
    // A 400, 404 or 405 stays a 502.
    let h = harness(Opts::default(), |_| Reply::status(404)).await;
    assert_eq!(export(&h).await.status, StatusCode::BAD_GATEWAY);
}

/// A 429 to `notifications/initialized` passes with its `Retry-After` too, and the session ends.
#[tokio::test]
async fn a_429_to_the_initialized_notification_passes_with_its_retry_after() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("notifications/initialized") {
            return Reply::status(429).header("retry-after", "30");
        }
        three_pages(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::TOO_MANY_REQUESTS, "{}", sent.text());
    assert_eq!(sent.header("retry-after"), "30");
    assert_eq!(sequence(&h), ["initialize", "notifications/initialized", "DELETE"]);
}

#[tokio::test]
async fn an_unsupported_negotiated_version_gives_502_and_a_delete() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("initialize") {
            let id = r.json()["id"].clone();
            return Reply::json(json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "1999-01-01", "capabilities": {}}}).to_string()).header("mcp-session-id", "s-9");
        }
        three_pages(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
    assert_eq!(sequence(&h), ["initialize", "DELETE"]);
    let delete = h.mock.recorded().pop().unwrap();
    assert_eq!(delete.header("mcp-session-id"), Some("s-9"));
    assert_eq!(delete.header("authorization"), Some(CRED));
}

/// An invalid `initialize` reply that came with a session id still ends that session.
#[tokio::test]
async fn an_invalid_initialize_reply_still_deletes_the_session() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("initialize") {
            let id = r.json()["id"].clone();
            return Reply::json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "no"}}).to_string()).header("mcp-session-id", "s-bad");
        }
        three_pages(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY);
    assert_eq!(sequence(&h), ["initialize", "DELETE"]);
    let delete = h.mock.recorded().pop().unwrap();
    assert_eq!(delete.header("mcp-session-id"), Some("s-bad"));
}

/// A client that gives up drops the handler; the session still ends.
#[tokio::test]
async fn an_aborting_client_still_ends_the_session() {
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("tools/list") {
            return three_pages(r).delayed(Duration::from_secs(10));
        }
        three_pages(r)
    })
    .await;
    let aborted = tokio::time::timeout(Duration::from_millis(500), h.app.clone().oneshot(export_request("github", "GET"))).await;
    assert!(aborted.is_err(), "the export was still running when the client gave up");
    let mut deleted = None;
    for _ in 0..50 {
        deleted = h.mock.recorded().into_iter().find(|r| r.method == "DELETE");
        if deleted.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let delete = deleted.expect("the session was deleted after the abort");
    assert_eq!(delete.header("mcp-session-id"), Some("s-1"));
    assert_eq!(delete.header("mcp-protocol-version"), Some(NEWEST));
    assert_eq!(delete.header("authorization"), Some(CRED));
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

/// A client that leaves while the export waits for the answer of the `DELETE` does not cancel it.
#[tokio::test]
async fn a_client_that_leaves_during_the_close_does_not_cancel_the_delete() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let h = harness(Opts::default(), |r: &McpRecorded| {
        if r.method == "DELETE" {
            return Reply::status(200).delayed(Duration::from_millis(500));
        }
        three_pages(r)
    })
    .await;
    let mut req = Box::pin(h.app.clone().oneshot(export_request("github", "GET")));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        tokio::select! {
            _ = req.as_mut() => panic!("the export ended before the DELETE arrived"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
        if h.mock.recorded().iter().any(|r| r.method == "DELETE") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no DELETE arrived");
    }
    drop(req);
    // The DELETE ran to its answer: the client of the gateway records one sample for it.
    assert_eq!(wait_for_samples(&snapshotter, 6).await, 6, "the DELETE was cancelled with the request");
}

/// The byte limit counts the bytes of the answers, not a second serialisation.
#[tokio::test]
async fn the_byte_limit_counts_the_wire_bytes() {
    // One page, padded with whitespace that a re-serialisation would remove.
    let body = |r: &McpRecorded| {
        if r.rpc_method().as_deref() == Some("tools/list") {
            let id = r.json()["id"].clone();
            let pad = " ".repeat(2000);
            return Reply::json(format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[]}}{pad}}}"));
        }
        three_pages(r)
    };
    let h = harness(Opts { max_bytes: 1000, ..Opts::default() }, body).await;
    assert_eq!(export(&h).await.status, StatusCode::BAD_GATEWAY);
    let h = harness(Opts { max_bytes: 4000, ..Opts::default() }, body).await;
    assert_eq!(export(&h).await.status, StatusCode::OK);
}

// --- the 2026-07-28 probe (SMA-934 § 5.12) -----------------------------------------------------

fn modern_opts() -> Opts {
    Opts { modern: true, ..Opts::default() }
}

fn is_modern(r: &McpRecorded) -> bool {
    r.header("mcp-protocol-version") == Some(MODERN)
}

fn rpc_result(r: &McpRecorded, result: Value) -> Reply {
    Reply::json(json!({"jsonrpc": "2.0", "id": r.json()["id"].clone(), "result": result}).to_string())
}

/// A server with three modern pages. It knows no other method.
fn modern_only(r: &McpRecorded) -> Reply {
    if !is_modern(r) || r.rpc_method().as_deref() != Some("tools/list") {
        return Reply::status(400);
    }
    match r.json()["params"]["cursor"].as_str() {
        None => rpc_result(r, json!({"resultType": "complete", "tools": [tool("search")], "nextCursor": "c2", "ttlMs": 5, "cacheScope": "public"})),
        // No `resultType` means `complete` (D10).
        Some("c2") => rpc_result(r, json!({"tools": [tool("read")], "nextCursor": "c3"})),
        Some(_) => rpc_result(r, json!({"resultType": "complete", "tools": [tool("write")]})),
    }
}

fn export_outcomes(snapshotter: &Snapshotter) -> Vec<String> {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(k, ..)| k.key().name() == names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL)
        .flat_map(|(k, ..)| k.key().labels().map(|l| l.value().to_owned()).collect::<Vec<_>>())
        .collect()
}

/// The requests of a fallback: the probe, then the phase 1 sequence of `three_pages`.
const PROBE_THEN_PHASE_1: [&str; 7] = ["tools/list", "initialize", "notifications/initialized", "tools/list", "tools/list", "tools/list", "DELETE"];

#[tokio::test]
async fn a_modern_only_server_is_exported() {
    let h = harness(modern_opts(), modern_only).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.json(), json!({"tools": [tool("search"), tool("read"), tool("write")]}));
    assert_eq!(sequence(&h), ["tools/list", "tools/list", "tools/list"], "no initialize and no DELETE");
    let recorded = h.mock.recorded();
    for r in &recorded {
        assert_eq!(r.header("mcp-protocol-version"), Some(MODERN), "{r:?}");
        assert_eq!(r.header("mcp-method"), Some("tools/list"), "{r:?}");
        assert_eq!(r.header("mcp-session-id"), None, "{r:?}");
        assert_eq!(r.header("mcp-name"), None, "{r:?}");
        assert_eq!(r.header("authorization"), Some(CRED), "{r:?}");
        assert_eq!(r.path, "/mcp");
        let meta = r.json()["params"]["_meta"].clone();
        assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], MODERN);
        assert_eq!(meta["io.modelcontextprotocol/clientCapabilities"], json!({}), "no client capabilities");
        assert_eq!(meta.get("io.modelcontextprotocol/logLevel"), None);
    }
    assert_eq!(recorded[0].json()["params"].get("cursor"), None);
    assert_eq!(recorded[1].json()["params"]["cursor"], "c2");
    assert_eq!(recorded[2].json()["params"]["cursor"], "c3");
}

#[tokio::test]
async fn a_legacy_only_server_gets_the_phase_1_sequence() {
    let h = harness(modern_opts(), |r: &McpRecorded| if is_modern(r) { Reply::status(400) } else { three_pages(r) }).await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.json(), json!({"tools": [tool("search"), tool("bad name"), tool("outside_catalog"), tool("read")]}));
    assert_eq!(sequence(&h), PROBE_THEN_PHASE_1);
    for r in &h.mock.recorded()[1..] {
        assert!(!is_modern(r), "{r:?}");
        assert_eq!(r.header("mcp-method"), None, "{r:?}");
    }
}

#[tokio::test]
async fn a_401_or_500_probe_falls_back() {
    for status in [401, 500] {
        let h = harness(modern_opts(), move |r: &McpRecorded| if is_modern(r) { Reply::status(status) } else { three_pages(r) }).await;
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let sent = export(&h).await;
        assert_eq!(sent.status, StatusCode::OK, "{status}: {}", sent.text());
        assert_eq!(sequence(&h), PROBE_THEN_PHASE_1, "{status}");
        assert_eq!(export_outcomes(&snapshotter), ["ok"], "{status}");
    }
}

/// A 200 answer that is not a list with a finished `resultType` is not the modern era.
#[tokio::test]
async fn a_200_probe_without_a_valid_list_falls_back() {
    for body in [
        json!({"error": {"code": -32601, "message": "no"}}),
        json!({"result": {"resultType": "input_required", "tools": []}}),
        json!({"result": {"resultType": "complete"}}),
        json!({"result": {"tools": "none"}}),
    ] {
        let probe = body.clone();
        let h = harness(modern_opts(), move |r: &McpRecorded| {
            if is_modern(r) {
                let mut reply = probe.clone();
                reply["jsonrpc"] = json!("2.0");
                reply["id"] = r.json()["id"].clone();
                return Reply::json(reply.to_string());
            }
            three_pages(r)
        })
        .await;
        let sent = export(&h).await;
        assert_eq!(sent.status, StatusCode::OK, "{body}: {}", sent.text());
        assert_eq!(sequence(&h), PROBE_THEN_PHASE_1, "{body}");
    }
}

/// After a valid first page, a later failure is a failure (P-7).
#[tokio::test]
async fn a_failure_after_the_first_modern_page_does_not_fall_back() {
    let h = harness(modern_opts(), |r: &McpRecorded| {
        if r.json()["params"]["cursor"].is_string() {
            return rpc_result(r, json!({"resultType": "input_required", "tools": []}));
        }
        modern_only(r)
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
    assert_eq!(sequence(&h), ["tools/list", "tools/list"]);
}

/// A first page whose `nextCursor` is not a non-empty string is not a valid modern list (P-7).
#[tokio::test]
async fn a_first_modern_page_with_a_bad_cursor_falls_back() {
    for cursor in [json!(7), json!("")] {
        let bad = cursor.clone();
        let h = harness(modern_opts(), move |r: &McpRecorded| {
            if is_modern(r) {
                return rpc_result(r, json!({"resultType": "complete", "tools": [tool("modern_only")], "nextCursor": bad.clone()}));
            }
            three_pages(r)
        })
        .await;
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let sent = export(&h).await;
        assert_eq!(sent.status, StatusCode::OK, "{cursor}: {}", sent.text());
        assert_eq!(sent.json(), json!({"tools": [tool("search"), tool("bad name"), tool("outside_catalog"), tool("read")]}), "{cursor}");
        assert_eq!(sequence(&h), PROBE_THEN_PHASE_1, "{cursor}");
        assert_eq!(export_outcomes(&snapshotter), ["ok"], "{cursor}");
    }
}

/// A bad `nextCursor` on a later modern page is a failure (P-7).
#[tokio::test]
async fn a_later_modern_page_with_a_bad_cursor_does_not_fall_back() {
    for cursor in [json!(7), json!("")] {
        let bad = cursor.clone();
        let h = harness(modern_opts(), move |r: &McpRecorded| {
            if r.json()["params"]["cursor"].is_string() {
                return rpc_result(r, json!({"tools": [tool("read")], "nextCursor": bad.clone()}));
            }
            modern_only(r)
        })
        .await;
        let sent = export(&h).await;
        assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{cursor}: {}", sent.text());
        assert_eq!(code(&sent), "mcp-upstream-unavailable", "{cursor}");
        assert_eq!(sequence(&h), ["tools/list", "tools/list"], "{cursor}");
    }
}

#[tokio::test]
async fn an_sse_answer_to_the_probe_is_read() {
    let h = harness(modern_opts(), |r: &McpRecorded| {
        let msg = json!({"jsonrpc": "2.0", "id": r.json()["id"].clone(), "result": {"tools": [tool("sse_tool")]}});
        Reply::sse(format!("data: {msg}\n\n"))
    })
    .await;
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.json(), json!({"tools": [tool("sse_tool")]}));
    assert_eq!(sequence(&h), ["tools/list"]);
}

#[tokio::test]
async fn modern_disabled_sends_no_probe() {
    let h = harness(Opts::default(), three_pages).await;
    assert_eq!(export(&h).await.status, StatusCode::OK);
    assert_eq!(sequence(&h).first().map(String::as_str), Some("initialize"));
    assert!(h.mock.recorded().iter().all(|r| !is_modern(r)));
}

#[tokio::test]
async fn the_modern_page_limit_still_applies() {
    // 21 pages: one more than the limit of 20.
    let h = harness(modern_opts(), |r: &McpRecorded| {
        let n = r.json()["params"]["cursor"].as_str().map_or(1, |c| c.parse::<u32>().unwrap());
        let mut result = json!({"tools": [tool(&format!("t{n}"))]});
        if n < 21 {
            result["nextCursor"] = json!((n + 1).to_string());
        }
        rpc_result(r, result)
    })
    .await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let sent = export(&h).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "mcp-upstream-unavailable");
    assert_eq!(sequence(&h), vec!["tools/list"; 20]);
    assert_eq!(export_outcomes(&snapshotter), ["limit"]);
}

#[tokio::test]
async fn the_byte_limit_applies_to_modern_pages() {
    let h = harness(Opts { max_bytes: 400, ..modern_opts() }, modern_only).await;
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    assert_eq!(export(&h).await.status, StatusCode::BAD_GATEWAY);
    assert!(sequence(&h).iter().all(|m| m == "tools/list"), "no fallback: {:?}", sequence(&h));
    assert_eq!(export_outcomes(&snapshotter), ["limit"]);
}
