// SPDX-License-Identifier: Apache-2.0

//! SMA-756 Task 17: the real MCP TypeScript SDK (v2.6.0) client and server through the gateway
//! route `/mcp/{label}`, in Docker (P-9).
//!
//! The gateway runs in this process on `0.0.0.0` with an ephemeral port. The SDK server runs in a
//! `node:22-bookworm-slim` container; its mapped port is on `127.0.0.1`, so the test org has the
//! private target `127.0.0.1/32` (C4). The SDK client runs in a second container and reaches the
//! gateway through `host.docker.internal` (`Host::HostGateway`). Both containers run
//! `npm ci --ignore-scripts` on a copy of `tests/mcp_interop`, never on the host.
//!
//! The clients get no dependency address here, as in `tests/mcp_proxy.rs`.

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::mcp::McpClients;
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::mcp::{McpPolicy, McpProxy, McpSettings, StreamCounter};
use paigasus_gateway::application::tool_policy::{CacheSettings, CedarDecider, PolicyCache};
use paigasus_gateway::config::{McpConfig, PrivateTarget};
use paigasus_gateway::domain::tool_policy::{McpRoute, PolicySource, PolicyText, SourceError, TenantPolicies, TenantSettings};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::{OnUnavailable, TenantMode};
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use serde_json::Value;
use testcontainers_modules::testcontainers::core::wait::ExitWaitStrategy;
use testcontainers_modules::testcontainers::core::{AccessMode, Host, IntoContainerPort, Mount, WaitFor};
use testcontainers_modules::testcontainers::{ContainerAsync, GenericImage, ImageExt};
use tonic::Status;
use uuid::Uuid;

const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001";
const KEY: &str = "pgs_sk_interop";
const LABEL: &str = "sdk";
const NODE_TAG: &str = "22-bookworm-slim";
/// Both containers copy the read-only mount, install the pinned SDK and run one script.
const SETUP: &str = "cp -r /src /app && cd /app && npm ci --ignore-scripts --no-audit --no-fund >&2";

// --- the fakes ---------------------------------------------------------------------------------

/// One API-key caller of the test org. Every action is allowed.
struct OneCaller;

#[async_trait::async_trait]
impl Iam for OneCaller {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        if token != KEY {
            return Err(IamError::Rpc(Status::unauthenticated("unknown key")));
        }
        Ok(IntrospectApiKeyResponse {
            principal_prn: PRINCIPAL.to_owned(),
            status: "active".to_owned(),
            key_id: "key-interop".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: ORG_PRN.to_owned(),
            ..Default::default()
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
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

/// The tenant of the org in memory: a catalog, a permit for every catalog tool, enforce mode.
struct Source {
    catalog: Vec<String>,
    server_url: String,
}

#[async_trait::async_trait]
impl PolicySource for Source {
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
            text: r#"@id("catalog") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);"#.to_owned(),
            catalog: self.catalog.clone(),
            version: "v1".to_owned(),
            settings: Some(TenantSettings {
                mode: TenantMode::Enforce,
                on_unavailable: OnUnavailable::Closed,
                webhooks: Arc::from([]),
                judge: false,
            }),
            conditions: Vec::new(),
            max_window_ms: 86_400_000,
            mcp_servers: vec![McpRoute {
                label: LABEL.to_owned(),
                label_key: LABEL.to_owned(),
                url: reqwest::Url::parse(&self.server_url).unwrap(),
            }],
        })
    }
}

// --- the harness -------------------------------------------------------------------------------

/// The directory with `package.json`, the lockfile and the two scripts.
fn interop_dir() -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/mcp_interop").to_str().expect("a UTF-8 path").to_owned()
}

/// The SDK server in a container. `Some((container, url))` with the URL that the gateway uses.
/// `kind` is `dual` (both eras, `createMcpHandler`) or `legacy` (sessions, no modern era).
async fn start_sdk_server(kind: &str) -> Option<(ContainerAsync<GenericImage>, String)> {
    let image = GenericImage::new("node", NODE_TAG)
        .with_entrypoint("sh")
        .with_exposed_port(3000.tcp())
        .with_wait_for(WaitFor::message_on_stdout("listening"))
        .with_mount(Mount::bind_mount(interop_dir(), "/src").with_access_mode(AccessMode::ReadOnly))
        .with_cmd(["-c", &format!("{SETUP} && exec node server.mjs {kind}")])
        .with_startup_timeout(Duration::from_secs(240));
    let server = paigasus_test_docker::start_or_skip(image, "mcp_interop sdk server").await?;
    let port = server.get_host_port_ipv4(3000.tcp()).await.expect("the server port is mapped");
    Some((server, format!("http://127.0.0.1:{port}/mcp")))
}

/// The gateway on `0.0.0.0` with an ephemeral port. Returns its port.
async fn start_gateway(server_url: &str, catalog: &[&str]) -> u16 {
    let source = Arc::new(Source {
        catalog: catalog.iter().map(|s| (*s).to_owned()).collect(),
        server_url: server_url.to_owned(),
    });
    let cfg = McpConfig {
        enabled: true,
        connect_timeout_ms: 2_000,
        private_target: vec![PrivateTarget {
            org: ORG,
            cidrs: vec!["127.0.0.1/32".to_owned()],
        }],
        ..McpConfig::default()
    };
    let clients = McpClients::build(&cfg, Vec::new(), Arc::new(paigasus_net_guard::SystemLookup)).expect("the MCP clients build");
    let digester = Arc::new(HmacHistoryDigester::keyless());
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
    let policy = McpPolicy {
        decider: Arc::new(CedarDecider::new(Arc::new(DecisionRecorder::tracing()))),
        digester,
        on_policy_unavailable: OnUnavailable::Closed,
        load_timeout: Duration::from_secs(2),
        detection: false,
    };
    let settings = McpSettings {
        max_request_bytes: cfg.max_request_bytes,
        max_response_bytes: cfg.max_response_bytes,
        registry_timeout: Duration::from_secs(2),
        sse_idle_timeout: Duration::from_secs(10),
        sse_max_stream: Duration::from_secs(60),
        max_event_bytes: cfg.max_event_bytes,
        export_max_pages: 20,
        export_max_bytes: 4_194_304,
    };
    let proxy = McpProxy::new(clients, cache, StreamCounter::new(cfg.max_streams_per_org, cfg.max_streams_per_principal), settings, policy);
    let app = router(AppState {
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        decision_trace: None,
        agent_export: None,
        credential_test: None,
        agent_screen: None,
        mcp: Some(Arc::new(proxy)),
        agents: None,
        iam: Arc::new(OneCaller),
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
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.expect("bind 0.0.0.0");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    port
}

/// Run the SDK client in a container against the gateway and return its one JSON line.
async fn run_client(gateway_port: u16, mode: &str) -> Value {
    let cmd = format!("{SETUP} && node client.mjs http://host.docker.internal:{gateway_port}/mcp/{LABEL} {KEY} {mode}");
    let image = GenericImage::new("node", NODE_TAG)
        .with_entrypoint("sh")
        .with_wait_for(WaitFor::exit(ExitWaitStrategy::new().with_exit_code(0)))
        .with_mount(Mount::bind_mount(interop_dir(), "/src").with_access_mode(AccessMode::ReadOnly))
        .with_host("host.docker.internal", Host::HostGateway)
        .with_cmd(["-c", &cmd])
        .with_startup_timeout(Duration::from_secs(240));
    let Some(client) = paigasus_test_docker::start_or_skip(image, "mcp_interop sdk client").await else {
        return Value::Null;
    };
    let stdout = client.stdout_to_vec().await.expect("the client stdout reads");
    let stderr = client.stderr_to_vec().await.expect("the client stderr reads");
    let text = String::from_utf8_lossy(&stdout);
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with('{'))
        .unwrap_or_else(|| panic!("no JSON line from the client. stdout: {text}\nstderr: {}", String::from_utf8_lossy(&stderr)));
    let out: Value = serde_json::from_str(line).expect("the client prints JSON");
    assert_eq!(out["ok"], true, "the SDK client failed: {out}");
    out
}

/// The HTTP exchanges that the client recorded.
fn exchanges(out: &Value) -> &[Value] {
    out["exchanges"].as_array().expect("the client records its exchanges")
}

// --- the tests ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_sdk_client_sees_only_allowed_tools_and_accepts_the_notice() {
    let Some((_server, url)) = start_sdk_server("dual").await else { return };
    // The catalog holds `echo` only: `secret` is unregistered, so the tenant set does not permit it.
    let port = start_gateway(&url, &["sdk.echo"]).await;
    let out = run_client(port, "legacy").await;
    if out.is_null() {
        return;
    }
    assert_eq!(out["tools"], serde_json::json!(["echo"]), "{out}");
    assert_eq!(out["calls"]["echo"]["isError"], false, "{out}");
    assert_eq!(out["calls"]["echo"]["text"], "echo: hi", "{out}");
    // The call to `secret` does not throw in the client: the notice is a normal tool error result.
    let secret = &out["calls"]["secret"];
    assert!(secret.get("thrown").is_none(), "the client threw: {out}");
    assert_eq!(secret["isError"], true, "{out}");
    let text = secret["text"].as_str().expect("a notice text");
    assert!(text.starts_with("[paigasus] tool call \"sdk.secret\" was blocked ("), "{text}");
    assert!(!text.contains("the secret value"), "{text}");
}

#[tokio::test]
async fn the_sdk_server_answers_through_the_gateway() {
    let Some((_server, url)) = start_sdk_server("dual").await else { return };
    let port = start_gateway(&url, &["sdk.echo", "sdk.secret"]).await;
    let out = run_client(port, "legacy").await;
    if out.is_null() {
        return;
    }
    assert_eq!(out["protocolVersion"], "2025-11-25", "{out}");
    assert_eq!(out["tools"], serde_json::json!(["echo", "secret"]), "{out}");
    assert_eq!(out["calls"]["echo"], serde_json::json!({"isError": false, "text": "echo: hi"}), "{out}");
    assert_eq!(out["calls"]["secret"], serde_json::json!({"isError": false, "text": "the secret value"}), "{out}");
}

/// The SDK client in `auto` mode (`versionNegotiation: { mode: 'auto' }`) offers 2026-07-28 first.
/// Against the dual-era server the gateway serves that era, so the client stays on it and sends no
/// `initialize`. The same server still serves the SDK default mode (legacy) with `initialize`.
#[tokio::test]
async fn an_sdk_client_asking_2026_07_28_stays_modern() {
    let Some((_server, url)) = start_sdk_server("dual").await else { return };
    let port = start_gateway(&url, &["sdk.echo", "sdk.secret"]).await;
    let out = run_client(port, "auto").await;
    if out.is_null() {
        return;
    }
    let ex = exchanges(&out);
    let first = ex.first().expect("one exchange at least");
    assert_eq!(first["rpc"], "server/discover", "{out}");
    assert_eq!(first["version"], "2026-07-28", "{out}");
    assert_eq!(first["status"], 200, "{out}");
    assert!(ex.iter().all(|e| e["rpc"] != "initialize"), "{out}");
    assert_eq!(out["protocolVersion"], "2026-07-28", "{out}");
    assert_eq!(out["tools"], serde_json::json!(["echo", "secret"]), "{out}");
    assert_eq!(out["calls"]["echo"]["text"], "echo: hi", "{out}");

    let out = run_client(port, "legacy").await;
    if out.is_null() {
        return;
    }
    assert!(exchanges(&out).iter().any(|e| e["rpc"] == "initialize"), "{out}");
    assert_eq!(out["protocolVersion"], "2025-11-25", "{out}");
    assert_eq!(out["calls"]["echo"]["text"], "echo: hi", "{out}");
}

/// A `pin` client has no fallback. It works through the gateway only if the modern era does.
#[tokio::test]
async fn a_pinned_modern_client_lists_and_calls_through_the_gateway() {
    let Some((_server, url)) = start_sdk_server("dual").await else { return };
    // The catalog holds `echo` only: the gateway hides `secret` from the list and blocks its call.
    let port = start_gateway(&url, &["sdk.echo"]).await;
    let out = run_client(port, "pin").await;
    if out.is_null() {
        return;
    }
    assert_eq!(out["protocolVersion"], "2026-07-28", "{out}");
    assert_eq!(out["tools"], serde_json::json!(["echo"]), "{out}");
    assert_eq!(out["calls"]["echo"], serde_json::json!({"isError": false, "text": "echo: hi"}), "{out}");
    let secret = &out["calls"]["secret"];
    assert!(secret.get("thrown").is_none(), "the client threw: {out}");
    assert_eq!(secret["isError"], true, "{out}");
    let text = secret["text"].as_str().expect("a notice text");
    assert!(text.starts_with("[paigasus] tool call \"sdk.secret\" was blocked ("), "{text}");
    assert!(!text.contains("the secret value"), "{text}");
    assert!(exchanges(&out).iter().all(|e| e["rpc"] != "initialize"), "{out}");
}

/// A server that has only the legacy era, with sessions. The gateway answers the modern probe with
/// 400 and its envelope (D16, not JSON-RPC), and the `auto` client then sends `initialize`.
#[tokio::test]
async fn an_auto_client_falls_back_on_a_legacy_only_server() {
    let Some((_server, url)) = start_sdk_server("legacy").await else { return };
    let port = start_gateway(&url, &["sdk.echo"]).await;
    let out = run_client(port, "auto").await;
    if out.is_null() {
        return;
    }
    let ex = exchanges(&out);
    let first = ex.first().expect("one exchange at least");
    assert_eq!(first["rpc"], "server/discover", "{out}");
    assert_eq!(first["version"], "2026-07-28", "{out}");
    assert_eq!(first["http"], "POST", "{out}");
    assert_eq!(first["status"], 400, "{out}");
    assert_eq!(first["error"]["code"], "mcp-protocol-unsupported", "the gateway envelope: {out}");
    assert_eq!(first["jsonrpc"], false, "the envelope has no top-level jsonrpc key: {out}");
    let init = ex.iter().position(|e| e["rpc"] == "initialize").unwrap_or_else(|| panic!("no initialize: {out}"));
    assert!(init > 0, "initialize follows the modern request: {out}");
    assert_ne!(ex[init]["version"], "2026-07-28", "initialize is not at 2026-07-28: {out}");
    assert_eq!(ex[init]["status"], 200, "{out}");
    assert_eq!(out["protocolVersion"], "2025-11-25", "{out}");
    assert_eq!(out["tools"], serde_json::json!(["echo"]), "{out}");
    assert_eq!(out["calls"]["echo"]["text"], "echo: hi", "{out}");
}
