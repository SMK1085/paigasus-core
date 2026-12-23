// SPDX-License-Identifier: Apache-2.0
//! SMA-986 Task 21 (spec § 7, the gateway part): per-org model routing and keys, end to end.
//!
//! Each test starts the real router with `axum::serve` on `127.0.0.1:0`, and calls it over HTTP. The
//! routes come from the fake IAM `ModelService` over gRPC (`IamModelRouteSource`). Each credential
//! has a blob that the fake sealed with the seal function of IAM, and the gateway opens it with the
//! real `SealedResolver` and a test key ring. The vendor upstream is a `MockOpenAi` on loopback, which
//! records every request.
//!
//! The mocks listen on loopback over `http`. Ruling F4: the address rules apply to a base URL from
//! IAM, so each org that uses a mock has a `[[models.private_target]]` for `127.0.0.1/32`, and the
//! client pool has no dependency address (no loopback deny).
//!
//! Each test body is a plain `async fn` (`*_run`), so that the A1 log test runs every one of them
//! once under a log capture.

mod support;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::model_source::iam::IamModelRouteSource;
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteObserver, ModelRouteSettings, SealedResolver, SecretResolver};
use paigasus_gateway::application::tool_policy::Invalidate;
use paigasus_gateway::config::{GatewayConfig, OpenAiConfig, PrivateTarget};
use paigasus_gateway::domain::limits::Clock;
use paigasus_iam_core::model_registry::{ModelProvider, OwnerScope};
use paigasus_logging::test_support::capture_logs_at;
use paigasus_net_guard::Lookup;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use reqwest::StatusCode;
use serde_json::Value;
use support::MockOpenAi;
use support::model_iam::{FakeModelIam, OTHER_PUBLIC_KEY, RoutesBuilder, project_prn, seal_to, team_prn, test_key_ring};
use tonic::Status;
use uuid::Uuid;

// ---- The tenancy of the tests ------------------------------------------------------------------

/// Org A and org B have a private target for the loopback mocks. Org C has none.
const ORG_A: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const ORG_B: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
const ORG_C: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000c3);
/// A team of org A, and a project in that team.
const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
const PROJECT: Uuid = Uuid::from_u128(0x0190a1c3_0000_7000_8000_0000000000d4);

/// The vendor keys. Each one is unique, so a recorded header names the credential that was used.
const SK_A: &str = "sk-a-org-a-key-0001-QWERTY";
const SK_B: &str = "sk-b-org-b-key-0002-ASDFGH";
const SK_TEAM: &str = "sk-team-a-key-0003-ZXCVBN";
const SK_PROJECT: &str = "sk-project-a-key-0004-POIUYT";
const SK_ROTATED: &str = "sk-a-rotated-key-0005-LKJHGF";
const SK_C: &str = "sk-c-org-c-key-0006-MNBVCX";
const SK_ENV: &str = "sk-env-operator-key-0007-WXYZ";
const SK_IAM_SEALED: &str = "sk-sealed-by-iam-0008-TREWQ";
const SK_WRONG: &str = "sk-wrong-recipient-0009-YTREW";
/// Every vendor key of this file, for the log check.
const ALL_KEYS: &[&str] = &[SK_A, SK_B, SK_TEAM, SK_PROJECT, SK_ROTATED, SK_C, SK_ENV, SK_IAM_SEALED, SK_WRONG];

/// The bearer tokens of the callers. [`KeyedIam`] maps each one to its key scope.
const TOK_ORG_A: &str = "tok-org-a";
const TOK_ORG_B: &str = "tok-org-b";
const TOK_ORG_C: &str = "tok-org-c";
const TOK_TEAM: &str = "tok-team-a";
const TOK_PROJECT: &str = "tok-project-a";
const TOK_ROOT: &str = "tok-root";

const BODY: &str = r#"{"model":"MODEL","messages":[{"role":"user","content":"hi"}]}"#;

fn body(model: &str) -> String {
    BODY.replace("MODEL", model)
}

fn bearer(key: &str) -> String {
    format!("Bearer {key}")
}

// ---- The caller IAM: a bearer token gives a key scope ------------------------------------------

struct KeyedIam(HashMap<&'static str, String>);

impl KeyedIam {
    fn standard() -> Arc<dyn Iam> {
        Arc::new(KeyedIam(HashMap::from([
            (TOK_ORG_A, support::model_iam::org_prn(ORG_A)),
            (TOK_ORG_B, support::model_iam::org_prn(ORG_B)),
            (TOK_ORG_C, support::model_iam::org_prn(ORG_C)),
            (TOK_TEAM, team_prn(ORG_A, TEAM)),
            (TOK_PROJECT, project_prn(ORG_A, PROJECT)),
            (TOK_ROOT, "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned()),
        ])))
    }
}

#[async_trait::async_trait]
impl Iam for KeyedIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("no readiness probe here")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        let scope = self.0.get(token).ok_or_else(|| IamError::Rpc(Status::unauthenticated("unknown key")))?;
        Ok(IntrospectApiKeyResponse {
            principal_prn: "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000001".to_owned(),
            status: "active".to_owned(),
            key_id: format!("key-{token}"),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: scope.clone(),
        })
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("no export here")
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(true)
    }
    async fn introspect_token(&self, _: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not a JWT")))
    }
}

// ---- A manual clock, a name map, a counting listener --------------------------------------------

#[derive(Clone)]
struct ManualClock(Arc<Mutex<SystemTime>>);

impl ManualClock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000))))
    }
    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.0.lock().unwrap()
    }
}

/// `llm.test` is loopback. `public.test` is a global address.
struct MapLookup;

impl Lookup for MapLookup {
    fn lookup(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let found = match host {
            "llm.test" => Some(IpAddr::from([127, 0, 0, 1])),
            "public.test" => Some(IpAddr::from([93, 184, 215, 14])),
            _ => None,
        };
        Box::pin(async move { found.map(|ip| vec![SocketAddr::new(ip, port)]).ok_or_else(|| std::io::Error::other("unknown name in this test")) })
    }
}

/// A TCP listener on 127.0.0.1 that counts the connections it accepts, and answers each with a
/// minimal `200 {}`. A request that the guard refuses opens no connection, so the count stays 0
/// also where a connection would fail later (a TLS handshake against this plain listener).
async fn counting_listener() -> (u16, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let seen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&seen);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let _ = socket.read(&mut buf).await;
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}").await;
            });
        }
    });
    (port, count)
}

// ---- The gateway under test --------------------------------------------------------------------

fn timeouts() -> UpstreamTimeouts {
    UpstreamTimeouts {
        connect: Duration::from_secs(5),
        first_byte: Duration::from_secs(10),
        stream_idle: Duration::from_secs(10),
    }
}

/// The client pool of the tests: private targets for org A and org B, no dependency address.
fn standard_clients() -> ModelClients {
    let targets: Vec<PrivateTarget> = [ORG_A, ORG_B]
        .map(|org| PrivateTarget {
            org,
            cidrs: vec!["127.0.0.1/32".to_owned()],
        })
        .to_vec();
    let operator = OpenAiConfig {
        base_url: "https://operator.invalid".to_owned(),
        extra_ca_bundle_path: None,
    };
    ModelClients::from_parts(&operator, None, timeouts(), &targets, Vec::new(), Arc::new(MapLookup)).expect("clients build")
}

struct Gateway {
    iam: FakeModelIam,
    cache: Arc<ModelRouteCache>,
    clock: ManualClock,
    url: String,
    http: reqwest::Client,
    _credential_dir: tempfile::TempDir,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Gateway {
    async fn start() -> Self {
        Self::start_with(standard_clients()).await
    }

    async fn start_with(clients: ModelClients) -> Self {
        let iam = FakeModelIam::start().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let credential = dir.path().join("gateway-iam-key");
        std::fs::write(&credential, "GATEWAY-SERVICE-KEY\n").expect("write");
        let clock = ManualClock::new();
        let resolver = Arc::new(SealedResolver::new(test_key_ring()));
        let observer: Arc<dyn ModelRouteObserver> = resolver.clone();
        let secrets: Arc<dyn SecretResolver> = resolver;
        let cache = ModelRouteCache::new(
            Arc::new(IamModelRouteSource::new(iam.channel(), credential)),
            ModelRouteSettings::default(),
            Arc::new(clock.clone()),
            observer,
        );
        let app = router(AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            model_routes: Some(Arc::clone(&cache)),
            secrets: Some(secrets),
            credential_test: None,
            agent_screen: None,
            iam: KeyedIam::standard(),
            clients: Arc::new(clients),
            max_request_bytes: 1 << 20,
            max_response_bytes: 1 << 25,
            capabilities: paigasus_gateway::service_info::Capabilities {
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            iam,
            cache,
            clock,
            url,
            http: reqwest::Client::new(),
            _credential_dir: dir,
            server,
        }
    }

    /// `POST /v1/chat/completions` with `raw` as the body, as the caller `token`.
    async fn chat(&self, token: &str, raw: &str) -> (StatusCode, Value) {
        let resp = self
            .http
            .post(format!("{}/v1/chat/completions", self.url))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(raw.to_owned())
            .send()
            .await
            .expect("the gateway answers");
        let status = resp.status();
        let bytes = resp.bytes().await.expect("a body");
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Flush the route cache, as the NATS subscription does (Task 16 tests that path).
    fn flush(&self) {
        self.cache.invalidate_all();
    }
}

fn code(v: &Value) -> Option<&str> {
    v["error"]["code"].as_str()
}

/// The `authorization` header of each request the mock received, oldest first.
fn auths(mock: &MockOpenAi) -> Vec<String> {
    mock.all_recorded().iter().map(|r| r.header("authorization").unwrap_or("<none>").to_owned()).collect()
}

/// The routes of org A: a credential of the org, the team and the project, all on `mock`.
/// - `org-model` (org), `team-model` (team), `project-model` (project);
/// - `shared`: an org model granted to the team, and a team model of the same name;
/// - `for-team`: an org model granted to the team only;
/// - `for-project`: an org model granted to the project.
struct OrgA {
    routes: RoutesBuilder,
    cred_org: Uuid,
}

fn org_a(base_url: &str) -> OrgA {
    let mut r = RoutesBuilder::new(ORG_A);
    let cred_org = r.credential(OwnerScope::Org, Some(base_url), SK_A);
    let cred_team = r.credential(OwnerScope::Team(TEAM), Some(base_url), SK_TEAM);
    let cred_project = r.credential(OwnerScope::Project(PROJECT), Some(base_url), SK_PROJECT);
    r.parent(PROJECT, TEAM);
    r.model(OwnerScope::Org, "org-model", "org-model", cred_org);
    r.model(OwnerScope::Team(TEAM), "team-model", "team-model", cred_team);
    r.model(OwnerScope::Project(PROJECT), "project-model", "project-model", cred_project);
    let shared = r.model(OwnerScope::Org, "shared", "shared", cred_org);
    r.grant(shared, team_prn(ORG_A, TEAM));
    r.model(OwnerScope::Team(TEAM), "shared", "shared", cred_team);
    let for_team = r.model(OwnerScope::Org, "for-team", "for-team", cred_org);
    r.grant(for_team, team_prn(ORG_A, TEAM));
    let for_project = r.model(OwnerScope::Org, "for-project", "for-project", cred_org);
    r.grant(for_project, project_prn(ORG_A, PROJECT));
    OrgA { routes: r, cred_org }
}

/// A gateway with org A on one mock. Returns the gateway, the mock and the routes.
async fn with_org_a() -> (Gateway, MockOpenAi, OrgA) {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start().await;
    let a = org_a(&mock.base_url);
    gw.iam.set_routes(ORG_A, a.routes.response.clone());
    (gw, mock, a)
}

/// What a run used, for the log check: the blobs that IAM sent.
type Blobs = Vec<Vec<u8>>;

// ---- A2: two orgs ------------------------------------------------------------------------------

async fn two_orgs_each_send_their_own_key_run() -> Blobs {
    let mock_a = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let mock_b = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start().await;
    for (org, mock, key) in [(ORG_A, &mock_a, SK_A), (ORG_B, &mock_b, SK_B)] {
        let mut r = RoutesBuilder::new(org);
        let cred = r.credential(OwnerScope::Org, Some(&mock.base_url), key);
        // The same model name in both orgs.
        r.model(OwnerScope::Org, "gpt-4o-mini", "gpt-4o-mini", cred);
        gw.iam.set_routes(org, r.response);
    }
    for token in [TOK_ORG_A, TOK_ORG_B, TOK_ORG_A] {
        let (status, v) = gw.chat(token, &body("gpt-4o-mini")).await;
        assert_eq!(status, StatusCode::OK, "{token}: {v}");
    }
    assert_eq!(auths(&mock_a), vec![bearer(SK_A), bearer(SK_A)], "org A's upstream sees only org A's key");
    assert_eq!(auths(&mock_b), vec![bearer(SK_B)], "org B's upstream sees only org B's key");
    gw.iam.blobs()
}

#[tokio::test]
async fn two_orgs_each_send_their_own_key() {
    two_orgs_each_send_their_own_key_run().await;
}

// ---- § 5.1a: the key scope picks the models ---------------------------------------------------

async fn an_org_key_calls_org_models_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    // The org does not see the models of its team or project.
    for name in ["team-model", "project-model"] {
        let (status, v) = gw.chat(TOK_ORG_A, &body(name)).await;
        assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")), "{name}");
    }
    assert_eq!(auths(&mock), vec![bearer(SK_A)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn an_org_key_calls_org_models() {
    an_org_key_calls_org_models_run().await;
}

async fn a_team_key_calls_team_models_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_TEAM, &body("team-model")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, v) = gw.chat(TOK_TEAM, &body("project-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")));
    assert_eq!(auths(&mock), vec![bearer(SK_TEAM)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_team_key_calls_team_models() {
    a_team_key_calls_team_models_run().await;
}

async fn a_project_key_calls_project_models_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_PROJECT, &body("project-model")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    // A team model is not granted to the project.
    let (status, v) = gw.chat(TOK_PROJECT, &body("team-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")));
    assert_eq!(auths(&mock), vec![bearer(SK_PROJECT)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_project_key_calls_project_models() {
    a_project_key_calls_project_models_run().await;
}

async fn a_root_key_gets_403_model_scope_invalid_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_ROOT, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::FORBIDDEN, Some("model-scope-invalid")), "{v}");
    assert_eq!(mock.request_count(), 0);
    assert_eq!(gw.iam.call_count(), 0, "a root key reads no routes");
    gw.iam.blobs()
}

#[tokio::test]
async fn a_root_key_gets_403_model_scope_invalid() {
    a_root_key_gets_403_model_scope_invalid_run().await;
}

async fn a_team_key_cannot_call_an_org_model_until_it_is_granted_run() -> Blobs {
    let (gw, mock, mut a) = with_org_a().await;
    let (status, v) = gw.chat(TOK_TEAM, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")), "{v}");
    assert_eq!(mock.request_count(), 0, "an ungranted model makes no upstream call");
    let model = a.routes.response.models.iter().find(|m| m.name == "org-model").expect("org-model").id.clone();
    a.routes.grant(Uuid::parse_str(&model).unwrap(), team_prn(ORG_A, TEAM));
    gw.iam.set_routes(ORG_A, a.routes.response.clone());
    gw.flush();
    let (status, v) = gw.chat(TOK_TEAM, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(auths(&mock), vec![bearer(SK_A)], "a granted org model sends the org key");
    gw.iam.blobs()
}

#[tokio::test]
async fn a_team_key_cannot_call_an_org_model_until_it_is_granted() {
    a_team_key_cannot_call_an_org_model_until_it_is_granted_run().await;
}

/// C22: a grant to a team does not reach the projects of the team.
async fn a_project_key_cannot_call_a_model_granted_only_to_its_team_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_TEAM, &body("for-team")).await;
    assert_eq!(status, StatusCode::OK, "the control: the team can call it: {v}");
    let (status, v) = gw.chat(TOK_PROJECT, &body("for-team")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")), "{v}");
    assert_eq!(mock.request_count(), 1);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_project_key_cannot_call_a_model_granted_only_to_its_team() {
    a_project_key_cannot_call_a_model_granted_only_to_its_team_run().await;
}

async fn the_own_level_wins_a_name_clash_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_TEAM, &body("shared")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, v) = gw.chat(TOK_ORG_A, &body("shared")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(auths(&mock), vec![bearer(SK_TEAM), bearer(SK_A)], "the team gets its own credential, the org its own");
    gw.iam.blobs()
}

#[tokio::test]
async fn the_own_level_wins_a_name_clash() {
    the_own_level_wins_a_name_clash_run().await;
}

async fn a_project_calling_a_granted_org_model_sends_the_org_key_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_PROJECT, &body("for-project")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(auths(&mock), vec![bearer(SK_A)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_project_calling_a_granted_org_model_sends_the_org_key() {
    a_project_calling_a_granted_org_model_sends_the_org_key_run().await;
}

// ---- A3: no fallback key -----------------------------------------------------------------------

async fn an_unconfigured_model_is_404_and_no_upstream_call_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, v) = gw.chat(TOK_ORG_A, &body("gpt-4o-mini")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")), "{v}");
    assert!(v["error"]["message"].as_str().unwrap_or_default().contains("gpt-4o-mini"), "{v}");
    // An org with no routes at all: the same.
    let (status, v) = gw.chat(TOK_ORG_C, &body("gpt-4o-mini")).await;
    assert_eq!((status, code(&v)), (StatusCode::NOT_FOUND, Some("model-not-configured")), "{v}");
    assert_eq!(mock.request_count(), 0);
    gw.iam.blobs()
}

#[tokio::test]
async fn an_unconfigured_model_is_404_and_no_upstream_call() {
    an_unconfigured_model_is_404_and_no_upstream_call_run().await;
}

/// A3: the removed key variable is set while the gateway loads its config and serves. The operator
/// client (a route with no base URL) points at the mock through the config. The mock sees the
/// org key only. A plain `#[test]`: figment's `Jail` sets the variable (ruling F6), and the async
/// part runs in a runtime of this thread.
// `Jail::expect_with` takes a closure that returns `figment::Error`, a large type that this test does not choose.
#[allow(clippy::result_large_err)]
fn the_env_var_key_is_set_and_never_sent_run() -> Blobs {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    let mock = rt.block_on(MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}"));
    let mut blobs = Vec::new();
    figment::Jail::expect_with(|jail| {
        jail.clear_env();
        jail.set_env("GATEWAY_UPSTREAM__OPENAI__API_KEY", SK_ENV);
        jail.set_env("GATEWAY_UPSTREAM__OPENAI__BASE_URL", &mock.base_url);
        let cfg = GatewayConfig::load()?;
        assert_eq!(cfg.upstream.openai.base_url, mock.base_url);
        assert!(!serde_json::to_string(&cfg).expect("serializes").contains(SK_ENV));
        blobs = rt.block_on(async {
            let clients = ModelClients::build(&cfg, Vec::new(), Arc::new(MapLookup)).expect("clients build");
            let gw = Gateway::start_with(clients).await;
            let mut r = RoutesBuilder::new(ORG_A);
            // No base URL: the operator client of `upstream.openai`.
            let cred = r.credential(OwnerScope::Org, None, SK_A);
            r.model(OwnerScope::Org, "org-model", "org-model", cred);
            gw.iam.set_routes(ORG_A, r.response);
            let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
            assert_eq!(status, StatusCode::OK, "{v}");
            // An unconfigured model does not fall back to the env key either.
            let (status, _) = gw.chat(TOK_ORG_A, &body("gpt-4o-mini")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            gw.iam.blobs()
        });
        Ok(())
    });
    let recorded = mock.all_recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].header("authorization"), Some(bearer(SK_A).as_str()));
    for r in &recorded {
        for (name, value) in &r.headers {
            assert!(!String::from_utf8_lossy(value.as_bytes()).contains(SK_ENV), "the env key is in the {name} header");
        }
        assert!(!String::from_utf8_lossy(&r.body).contains(SK_ENV));
    }
    blobs
}

#[test]
fn the_env_var_key_is_set_and_never_sent() {
    the_env_var_key_is_set_and_never_sent_run();
}

// ---- G2: a key change ---------------------------------------------------------------------------

async fn a_key_change_and_a_flush_send_the_new_key_run() -> Blobs {
    let (gw, mock, mut a) = with_org_a().await;
    let (status, _) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK);
    // IAM replaces the secret (a new generation). Before the flush the cached route still holds the
    // old generation, so the old key is sent: the flush is what makes the change visible.
    a.routes.replace_secret(a.cred_org, SK_ROTATED);
    gw.iam.set_routes(ORG_A, a.routes.response.clone());
    let (status, _) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK);
    gw.flush();
    let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(auths(&mock), vec![bearer(SK_A), bearer(SK_A), bearer(SK_ROTATED)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_key_change_and_a_flush_send_the_new_key() {
    a_key_change_and_a_flush_send_the_new_key_run().await;
}

// ---- The stale bound ---------------------------------------------------------------------------

async fn iam_down_for_more_than_300s_gives_503_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let (status, _) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK);
    gw.iam.fail_with(Status::unavailable("iam is down"));
    // Stale (older than the 30 s refresh), the reload fails, and the old entry is served.
    gw.clock.advance(Duration::from_secs(299));
    let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK, "a stale entry is served up to 300 s: {v}");
    let calls = gw.iam.call_count();
    assert!(calls >= 2, "the stale read tried a reload: {calls}");
    gw.clock.advance(Duration::from_secs(2));
    let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, Some("model-registry-unavailable")), "{v}");
    assert_eq!(mock.request_count(), 2, "the refused call made no upstream call");
    gw.iam.blobs()
}

#[tokio::test]
async fn iam_down_for_more_than_300s_gives_503() {
    iam_down_for_more_than_300s_gives_503_run().await;
}

// ---- A4 and C20: the address rules for a base URL from IAM ---------------------------------------

/// Point the org model of `org` at `base_url`.
fn one_route(org: Uuid, base_url: &str, key: &str) -> RoutesBuilder {
    let mut r = RoutesBuilder::new(org);
    let cred = r.credential(OwnerScope::Org, Some(base_url), key);
    r.model(OwnerScope::Org, "org-model", "org-model", cred);
    r
}

async fn a_private_base_url_is_refused_without_a_private_target_run() -> Blobs {
    let (port, seen) = counting_listener().await;
    let gw = Gateway::start().await;
    // The control: org A has the private target, so the same name reaches the listener.
    gw.iam.set_routes(ORG_A, one_route(ORG_A, &format!("http://llm.test:{port}"), SK_A).response);
    let (status, v) = gw.chat(TOK_ORG_A, &body("org-model")).await;
    assert_eq!(status, StatusCode::OK, "the control reaches the listener: {v}");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    // Org C has no private target. `https` to a name that resolves to loopback: the resolver of the
    // guard refuses the address, so no connection opens (without the guard, one would open and the
    // TLS handshake would fail).
    gw.iam.set_routes(ORG_C, one_route(ORG_C, &format!("https://llm.test:{port}"), SK_C).response);
    let (status, v) = gw.chat(TOK_ORG_C, &body("org-model")).await;
    // The gateway answers a refused address as it answers any connect failure (502
    // `upstream-unavailable`). The connection count is what shows that the guard refused.
    assert_eq!((status, code(&v)), (StatusCode::BAD_GATEWAY, Some("upstream-unavailable")), "{v}");
    assert_eq!(seen.load(Ordering::SeqCst), 1, "the guard opened no connection to the private address");
    // A loopback IP literal: refused before any client is chosen.
    gw.iam.set_routes(ORG_C, one_route(ORG_C, &format!("https://127.0.0.1:{port}"), SK_C).response);
    gw.flush();
    let (status, v) = gw.chat(TOK_ORG_C, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")), "{v}");
    assert_eq!(seen.load(Ordering::SeqCst), 1, "no connection opened");
    gw.iam.blobs()
}

#[tokio::test]
async fn a_private_base_url_is_refused_without_a_private_target() {
    a_private_base_url_is_refused_without_a_private_target_run().await;
}

/// C20: plain `http` only to a declared private target.
async fn an_http_base_url_to_a_public_host_is_refused_run() -> Blobs {
    let (port, seen) = counting_listener().await;
    let gw = Gateway::start().await;
    gw.iam.set_routes(ORG_C, one_route(ORG_C, &format!("http://public.test:{port}"), SK_C).response);
    let (status, v) = gw.chat(TOK_ORG_C, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")), "{v}");
    // The same scheme refusal for a name that resolves to the listener: no connection.
    gw.iam.set_routes(ORG_C, one_route(ORG_C, &format!("http://llm.test:{port}"), SK_C).response);
    gw.flush();
    let (status, v) = gw.chat(TOK_ORG_C, &body("org-model")).await;
    assert_eq!((status, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")), "{v}");
    assert_eq!(seen.load(Ordering::SeqCst), 0);
    gw.iam.blobs()
}

#[tokio::test]
async fn an_http_base_url_to_a_public_host_is_refused() {
    an_http_base_url_to_a_public_host_is_refused_run().await;
}

// ---- The body -----------------------------------------------------------------------------------

async fn the_vendor_model_is_rewritten_run() -> Blobs {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start().await;
    let mut r = RoutesBuilder::new(ORG_A);
    let cred = r.credential(OwnerScope::Org, Some(&mock.base_url), SK_A);
    r.model(OwnerScope::Org, "fast", "gpt-4o-2024-08-06", cred);
    gw.iam.set_routes(ORG_A, r.response);
    let sent = r#"{"messages":[{"role":"user","content":"say \"model\": fast"}],  "model" : "fast","stream":false}"#;
    let (status, v) = gw.chat(TOK_ORG_A, sent).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let got = mock.recorded().expect("a request");
    assert_eq!(
        std::str::from_utf8(&got.body).unwrap(),
        r#"{"messages":[{"role":"user","content":"say \"model\": fast"}],  "model" : "gpt-4o-2024-08-06","stream":false}"#,
        "only the value of the top-level model changes"
    );
    gw.iam.blobs()
}

#[tokio::test]
async fn the_vendor_model_is_rewritten() {
    the_vendor_model_is_rewritten_run().await;
}

async fn an_equal_name_leaves_the_body_byte_for_byte_run() -> Blobs {
    let (gw, mock, _) = with_org_a().await;
    let sent = "{ \"model\":\"org-model\" ,\n \"messages\":[{\"role\":\"user\",\"content\":\"caf\\u00e9 \u{1F600}\"}],\"x\":1.50}";
    let (status, v) = gw.chat(TOK_ORG_A, sent).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(mock.recorded().expect("a request").body.as_ref(), sent.as_bytes());
    gw.iam.blobs()
}

#[tokio::test]
async fn an_equal_name_leaves_the_body_byte_for_byte() {
    an_equal_name_leaves_the_body_byte_for_byte_run().await;
}

// ---- The seal of IAM and the open of the gateway ---------------------------------------------------

/// A blob sealed as IAM's `FileSealer` seals it (it reads the public key file, then calls
/// `paigasus_model_seal::seal` with the AAD of the row) opens in the gateway's `SealedResolver`.
/// The gateway test does not depend on the `paigasus-iam` service crate; the sealer there is these
/// two calls. The AAD covers org, owner scope, credential id, generation, provider and base URL.
async fn a_secret_sealed_by_iam_opens_in_the_gateway_run() -> Blobs {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let key_file = dir.path().join("model-credential-recipient.pub");
    std::fs::write(&key_file, support::model_iam::TEST_PUBLIC_KEY).expect("write");
    let pk = paigasus_model_seal::RecipientPublicKey::read_file(&key_file).expect("the key file");
    let mut r = RoutesBuilder::new(ORG_A);
    let cred = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e7);
    let fields = r.fields(cred, OwnerScope::Team(TEAM), ModelProvider::OpenAiCompatible, Some(&mock.base_url), 4);
    let blob = paigasus_model_seal::seal(&pk, &fields.aad(), SK_IAM_SEALED).expect("seal");
    r.credential_raw(cred, OwnerScope::Team(TEAM), ModelProvider::OpenAiCompatible, Some(&mock.base_url), 4, Some(blob));
    r.model(OwnerScope::Team(TEAM), "compat", "compat", cred);
    gw.iam.set_routes(ORG_A, r.response);
    let (status, v) = gw.chat(TOK_TEAM, &body("compat")).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(auths(&mock), vec![bearer(SK_IAM_SEALED)]);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_secret_sealed_by_iam_opens_in_the_gateway() {
    a_secret_sealed_by_iam_opens_in_the_gateway_run().await;
}

/// A blob for another recipient key (`unknown_key_id`) and a blob whose AAD differs from the route
/// (`aad_mismatch`: sealed for another base URL) do not open: 503, and no upstream call.
async fn a_blob_that_does_not_open_is_503_run() -> Blobs {
    let mock = MockOpenAi::spawn_json(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start().await;
    let mut r = RoutesBuilder::new(ORG_A);
    let wrong_key = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000f1);
    let wrong_aad = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000f2);
    let blob = seal_to(OTHER_PUBLIC_KEY, &r.fields(wrong_key, OwnerScope::Org, ModelProvider::OpenAi, Some(&mock.base_url), 1), SK_WRONG);
    r.credential_raw(wrong_key, OwnerScope::Org, ModelProvider::OpenAi, Some(&mock.base_url), 1, Some(blob));
    let blob = support::model_iam::seal_for(&r.fields(wrong_aad, OwnerScope::Org, ModelProvider::OpenAi, Some("https://elsewhere.example.com"), 1), SK_WRONG);
    r.credential_raw(wrong_aad, OwnerScope::Org, ModelProvider::OpenAi, Some(&mock.base_url), 1, Some(blob));
    r.model(OwnerScope::Org, "wrong-key", "wrong-key", wrong_key);
    r.model(OwnerScope::Org, "wrong-aad", "wrong-aad", wrong_aad);
    gw.iam.set_routes(ORG_A, r.response);
    for name in ["wrong-key", "wrong-aad"] {
        let (status, v) = gw.chat(TOK_ORG_A, &body(name)).await;
        assert_eq!((status, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")), "{name}: {v}");
    }
    assert_eq!(mock.request_count(), 0);
    gw.iam.blobs()
}

#[tokio::test]
async fn a_blob_that_does_not_open_is_503() {
    a_blob_that_does_not_open_is_503_run().await;
}

// ---- A1: no key and no blob in any log line ----------------------------------------------------------

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The forms of `blob` that a log line could hold: base64 (three alphabets), hex, the `Debug` of
/// a byte slice (`[1, 2, …`), and the `Debug` of `bytes::Bytes` (`b"\x01…`). `Bytes` is the type of
/// `SealedSource.blob` in the prost message, so a `?routes` field on the IAM answer has that form.
/// Each form is also taken of the ciphertext alone (after the 41-byte header), and the `Debug`
/// forms of the first 16 bytes only, so a truncated line matches too.
fn blob_forms(blob: &[u8]) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let mut out = Vec::new();
    for part in [blob, &blob[41..]] {
        out.push(STANDARD.encode(part));
        out.push(STANDARD_NO_PAD.encode(part));
        out.push(URL_SAFE_NO_PAD.encode(part));
        out.push(hex(part));
        let debug = format!("{:?}", &part[..16]);
        out.push(debug.trim_end_matches(']').to_owned());
        out.push(format!("{:?}", bytes::Bytes::copy_from_slice(part)));
        let debug = format!("{:?}", bytes::Bytes::copy_from_slice(&part[..16]));
        out.push(debug.trim_end_matches('"').to_owned());
    }
    out
}

/// The base64 forms of `key` at each of the three byte offsets in a longer encoded text (for
/// example `Bearer <key>` or a JSON body that holds the key). An encoded group that holds a byte of
/// the text before or after the key is left out, so each form is the part that is the same
/// whatever surrounds the key.
fn key_base64_forms(key: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let mut out = Vec::new();
    for offset in 0..3 {
        // `offset` bytes before the key, so the key starts at that byte of a 3-byte group.
        let mut text = vec![b'x'; offset];
        text.extend_from_slice(key.as_bytes());
        for engine in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
            let encoded = engine.encode(&text);
            let start = if offset == 0 { 0 } else { 4 };
            // The last group can hold bytes that follow the key.
            let end = encoded.len() - 4;
            out.push(encoded[start..end].to_owned());
        }
    }
    out
}

/// Runs every test above once, with a failing open, under a TRACE log capture. The capture is a
/// thread-local subscriber, so every run uses a runtime of this thread.
#[test]
fn no_key_and_no_blob_in_any_log_line() {
    let (logs, _guard) = capture_logs_at(tracing::Level::TRACE);
    let mut blobs = the_env_var_key_is_set_and_never_sent_run();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    rt.block_on(async {
        blobs.extend(two_orgs_each_send_their_own_key_run().await);
        blobs.extend(an_org_key_calls_org_models_run().await);
        blobs.extend(a_team_key_calls_team_models_run().await);
        blobs.extend(a_project_key_calls_project_models_run().await);
        blobs.extend(a_root_key_gets_403_model_scope_invalid_run().await);
        blobs.extend(a_team_key_cannot_call_an_org_model_until_it_is_granted_run().await);
        blobs.extend(a_project_key_cannot_call_a_model_granted_only_to_its_team_run().await);
        blobs.extend(the_own_level_wins_a_name_clash_run().await);
        blobs.extend(a_project_calling_a_granted_org_model_sends_the_org_key_run().await);
        blobs.extend(an_unconfigured_model_is_404_and_no_upstream_call_run().await);
        blobs.extend(a_key_change_and_a_flush_send_the_new_key_run().await);
        blobs.extend(iam_down_for_more_than_300s_gives_503_run().await);
        blobs.extend(a_private_base_url_is_refused_without_a_private_target_run().await);
        blobs.extend(an_http_base_url_to_a_public_host_is_refused_run().await);
        blobs.extend(the_vendor_model_is_rewritten_run().await);
        blobs.extend(an_equal_name_leaves_the_body_byte_for_byte_run().await);
        blobs.extend(a_secret_sealed_by_iam_opens_in_the_gateway_run().await);
        blobs.extend(a_blob_that_does_not_open_is_503_run().await);
    });
    drop(rt);

    let text = logs.text();
    // The capture saw the runs: the request lines, and both failing opens with their reason.
    assert!(text.contains("model_credential_id="), "no request line was captured:\n{text}");
    assert!(
        text.contains("reason=\"unknown_key_id\"") || text.contains("reason=unknown_key_id"),
        "no unknown_key_id open failure:\n{text}"
    );
    assert!(
        text.contains("reason=\"aad_mismatch\"") || text.contains("reason=aad_mismatch"),
        "no aad_mismatch open failure:\n{text}"
    );
    assert!(blobs.len() > 20, "the runs served blobs: {}", blobs.len());
    for key in ALL_KEYS {
        assert!(!text.contains(key), "a vendor key is in the logs: {key}");
        for form in key_base64_forms(key) {
            assert!(!text.contains(&form), "a base64 vendor key is in the logs as {form}: {key}");
        }
        assert!(!text.contains(&hex(key.as_bytes())), "a hex vendor key is in the logs: {key}");
    }
    for blob in &blobs {
        for form in blob_forms(blob) {
            assert!(!text.contains(&form), "a blob is in the logs as {form}");
        }
    }
    assert!(!text.contains("<sealed"), "a SealedSecret Debug is in the logs");
}

/// The control of [`key_base64_forms`]: a key inside a longer text, at each of the three offsets,
/// is found in the base64 of that text, in both alphabets. A key that is not there is not found.
#[test]
fn the_base64_key_forms_match_a_key_at_any_offset() {
    use base64::engine::general_purpose::{STANDARD, URL_SAFE};
    for prefix in ["Bearer ", "{\"k\":\"", "ab"] {
        for suffix in ["", "\"}", "z"] {
            let text = format!("{prefix}{SK_A}{suffix}");
            for encoded in [STANDARD.encode(&text), URL_SAFE.encode(&text)] {
                assert!(key_base64_forms(SK_A).iter().any(|f| encoded.contains(f.as_str())), "{prefix}…{suffix}");
                assert!(!key_base64_forms(SK_B).iter().any(|f| encoded.contains(f.as_str())), "{prefix}…{suffix}");
            }
        }
    }
}
