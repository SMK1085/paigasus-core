// SPDX-License-Identifier: Apache-2.0

//! SMA-995: `POST /v1/model-credentials/test` through the real router. The routes come from the
//! fake IAM `ModelService` over gRPC (`IamModelRouteSource`). The blob is sealed with the seal
//! function of IAM and opened by the real `SealedResolver`. The vendor is a `MockOpenAi` on
//! loopback. No test calls the internet.

mod support;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::client::CredentialSummary;
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::model_source::iam::IamModelRouteSource;
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::application::credential_test::CredentialTest;
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteObserver, ModelRouteSettings, SealedResolver, SecretResolver};
use paigasus_gateway::config::{OpenAiConfig, PrivateTarget};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::model_routes::{CredentialSource, ModelRouteSource};
use paigasus_gateway::runtime;
use paigasus_iam_core::model_registry::{OwnerScope, RecordState};
use paigasus_logging::test_support::capture_logs;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use reqwest::{Method, StatusCode};
use serde_json::Value;
use support::MockOpenAi;
use support::model_iam::{FakeModelIam, RoutesBuilder, org_prn, team_prn, test_key_ring};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tonic::Status;
use uuid::Uuid;

const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e1-0000-7000-8000-0000000000f1";
const PERSON_TOKEN: &str = "person-oidc-token";
const API_KEY: &str = "pgs_sk_service_account_key";
const SK: &str = "sk-LEAKMARK-first-key-0001";
const SK_ROTATED: &str = "sk-LEAKMARK-rotated-key-0002";
const PATH: &str = "/v1/model-credentials/test";

/// The caller IAM. [`PERSON_TOKEN`] is a signed-in person who may manage models, and [`API_KEY`]
/// is an active API key of the organization.
#[derive(Default)]
struct CallerIam {
    listed: Mutex<Vec<CredentialSummary>>,
    /// The name of each IAM call.
    calls: Mutex<Vec<&'static str>>,
}

impl CallerIam {
    fn record(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

/// Both IAM calls of a test carry the token of the person. A failed assert fails the request of
/// the test, so the test sees it.
fn assert_person(caller: &CallerCredential) {
    assert!(matches!(caller, CallerCredential::Bearer(token) if token == PERSON_TOKEN), "not the token of the person");
}

#[async_trait]
impl Iam for CallerIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("no readiness probe here")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        self.record("introspect_api_key");
        if token != API_KEY {
            return Err(IamError::Rpc(Status::unauthenticated("unknown key")));
        }
        Ok(IntrospectApiKeyResponse {
            principal_prn: PRINCIPAL.to_owned(),
            status: "active".to_owned(),
            key_id: "key-1".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: org_prn(ORG),
            ..Default::default()
        })
    }
    async fn introspect_token(&self, token: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        self.record("introspect_token");
        if token != PERSON_TOKEN {
            return Err(IamError::Rpc(Status::unauthenticated("not a JWT")));
        }
        Ok(IntrospectResponse {
            principal_prn: PRINCIPAL.to_owned(),
            status: "active".to_owned(),
            ..IntrospectResponse::default()
        })
    }
    async fn is_authorized_self(&self, caller: &CallerCredential, principal: &str, action: &str, resource: &str) -> Result<bool, IamError> {
        self.record("is_authorized_self");
        // The one other call of this file: the model call of the cache test, with the API key. The
        // exception depends on the caller and not on the action: a test run that asks for another
        // action must reach the assert.
        if matches!(caller, CallerCredential::ApiKey(token) if token == API_KEY) {
            return Ok(true);
        }
        assert_person(caller);
        assert_eq!((principal, action, resource), (PRINCIPAL, "ManageModels", team_prn(ORG, TEAM).as_str()));
        Ok(true)
    }
    async fn list_model_credentials(&self, caller: &CallerCredential, scope_prn: &str) -> Result<Vec<CredentialSummary>, IamError> {
        self.record("list_model_credentials");
        assert_person(caller);
        assert_eq!(scope_prn, team_prn(ORG, TEAM));
        Ok(self.listed.lock().unwrap().clone())
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("no export here")
    }
}

struct Gateway {
    model_iam: FakeModelIam,
    iam: Arc<CallerIam>,
    addr: SocketAddr,
    url: String,
    use_case: Arc<CredentialTest>,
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
    /// `operator` is the operator's default of the OpenAI provider.
    async fn start(operator: &str, dpop_enabled: bool) -> Self {
        let model_iam = FakeModelIam::start().await;
        let iam = Arc::new(CallerIam::default());
        let dir = tempfile::tempdir().expect("tempdir");
        let credential_file = dir.path().join("gateway-iam-key");
        std::fs::write(&credential_file, "GATEWAY-SERVICE-KEY\n").expect("write");

        // As `main` wires it: one source, one resolver and one client pool.
        let iam_source = Arc::new(IamModelRouteSource::new(model_iam.channel(), credential_file));
        let source: Arc<dyn ModelRouteSource> = iam_source.clone();
        let credentials: Arc<dyn CredentialSource> = iam_source;
        let resolver = Arc::new(SealedResolver::new(test_key_ring()));
        let targets = vec![PrivateTarget {
            org: ORG,
            cidrs: vec!["127.0.0.1/32".to_owned()],
        }];
        let operator = OpenAiConfig {
            base_url: operator.to_owned(),
            extra_ca_bundle_path: None,
        };
        let timeouts = UpstreamTimeouts {
            connect: Duration::from_secs(5),
            first_byte: Duration::from_secs(10),
            stream_idle: Duration::from_secs(10),
        };
        let lookup = Arc::new(paigasus_net_guard::SystemLookup);
        let clients = Arc::new(ModelClients::from_parts(&operator, None, timeouts, &targets, Vec::new(), lookup).expect("clients build"));
        let observer: Arc<dyn ModelRouteObserver> = resolver.clone();
        let cache = ModelRouteCache::new(source, ModelRouteSettings::default(), Arc::new(SystemClock), observer);
        let test = runtime::build_credential_test(iam.clone(), credentials, resolver.clone(), Arc::clone(&clients));
        let secrets: Arc<dyn SecretResolver> = resolver;

        let app = router(AppState {
            credential_test: Some(Arc::clone(&test)),
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agents: None,
            model_routes: Some(cache),
            secrets: Some(secrets),
            agent_screen: None,
            iam: iam.clone(),
            clients,
            max_request_bytes: 1 << 20,
            max_response_bytes: 1 << 25,
            capabilities: paigasus_gateway::service_info::Capabilities {
                chat_stream: true,
                decision_trace_export: false,
                usage: false,
            },
            limits: None,
            dpop_enabled,
            tool_interception: None,
            tool_policy: None,
            responses: None,
            messages: None,
            usage: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            model_iam,
            iam,
            addr,
            url: format!("http://{addr}"),
            use_case: test,
            http: reqwest::Client::new(),
            _credential_dir: dir,
            server,
        }
    }

    /// One key of the team at `base_url`, sealed and listed at generation 1.
    fn add_team_key(&self, base_url: Option<&str>) -> (RoutesBuilder, Uuid) {
        let mut routes = RoutesBuilder::new(ORG);
        let id = routes.credential(OwnerScope::Team(TEAM), base_url, SK);
        self.model_iam.set_routes(ORG, routes.clone());
        self.list(id, 1);
        (routes, id)
    }

    fn list(&self, id: Uuid, generation: i64) {
        *self.iam.listed.lock().unwrap() = vec![CredentialSummary {
            id,
            state: RecordState::Active,
            generation,
        }];
    }

    fn request(&self, method: Method) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}{PATH}", self.url))
    }

    /// The test of the key `id` by the signed-in person.
    async fn test(&self, id: Uuid) -> Answer {
        answer(self.request(Method::POST).bearer_auth(PERSON_TOKEN).body(body(id))).await
    }
}

struct Answer {
    status: StatusCode,
    headers: reqwest::header::HeaderMap,
    text: String,
}

impl Answer {
    fn code(&self) -> String {
        let value: Value = serde_json::from_str(&self.text).expect("an envelope");
        value["error"]["code"].as_str().unwrap_or_default().to_owned()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn answer(request: reqwest::RequestBuilder) -> Answer {
    let response = request.send().await.expect("the gateway answers");
    Answer {
        status: response.status(),
        headers: response.headers().clone(),
        text: response.text().await.expect("a body"),
    }
}

fn body(id: Uuid) -> String {
    serde_json::json!({ "scope_prn": team_prn(ORG, TEAM), "credential_id": id.to_string() }).to_string()
}

async fn vendor(status: axum::http::StatusCode, body: &str) -> MockOpenAi {
    MockOpenAi::spawn_json(status, body).await
}

/// A gateway with one team key on a vendor that answers 200.
async fn ready() -> (Gateway, MockOpenAi, Uuid) {
    let mock = vendor(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start(&mock.base_url, false).await;
    let (_, id) = gw.add_team_key(Some(&mock.base_url));
    (gw, mock, id)
}

#[tokio::test]
async fn a_person_tests_a_key() {
    let (gw, mock, id) = ready().await;
    let got = gw.test(id).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(got.header("cache-control"), Some("no-store"));
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(got.text, r#"{"outcome":"answered","vendor_status":200,"generation":1}"#);
    let seen = mock.all_recorded();
    assert_eq!(seen.len(), 1);
    assert_eq!((seen[0].method.as_str(), seen[0].path.as_str()), ("GET", "/v1/models"));
    assert_eq!(seen[0].header("authorization"), Some(format!("Bearer {SK}").as_str()));
}

#[tokio::test]
async fn vendor_status_is_absent_with_no_answer() {
    let gw = Gateway::start("http://127.0.0.1:1", false).await;
    let (_, id) = gw.add_team_key(Some("http://127.0.0.1:1"));
    let got = gw.test(id).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(got.text, r#"{"outcome":"unreachable","generation":1}"#);
}

#[tokio::test]
async fn an_api_key_is_403_and_dpop_is_401() {
    let mock = vendor(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start(&mock.base_url, true).await;
    let (_, id) = gw.add_team_key(Some(&mock.base_url));
    let code = "model-credential-test-caller-unsupported";

    let got = answer(gw.request(Method::POST).bearer_auth(API_KEY).body(body(id))).await;
    assert_eq!((got.status, got.code().as_str()), (StatusCode::FORBIDDEN, code), "{}", got.text);
    assert_eq!(gw.iam.calls(), ["introspect_api_key"], "the key is recognised, and nothing more");

    // The `x-api-key` header names an API key by itself, also next to the token of a person.
    gw.iam.calls.lock().unwrap().clear();
    for request in [
        gw.request(Method::POST).header("x-api-key", API_KEY),
        gw.request(Method::POST).header("x-api-key", API_KEY).bearer_auth(PERSON_TOKEN),
    ] {
        let got = answer(request.body(body(id))).await;
        assert_eq!((got.status, got.code().as_str()), (StatusCode::FORBIDDEN, code), "{}", got.text);
    }

    assert_eq!(gw.iam.calls(), Vec::<&str>::new(), "no IAM call for `x-api-key`");
    // The DPoP scheme gets the code of this route with gateway DPoP on and off.
    for dpop_enabled in [true, false] {
        let gw = Gateway::start(&mock.base_url, dpop_enabled).await;
        let (_, id) = gw.add_team_key(Some(&mock.base_url));
        let dpop = gw.request(Method::POST).header("authorization", format!("DPoP {PERSON_TOKEN}")).header("dpop", "a-proof");
        let got = answer(dpop.body(body(id))).await;
        assert_eq!((got.status, got.code().as_str()), (StatusCode::UNAUTHORIZED, code), "DPoP on: {dpop_enabled}: {}", got.text);
        assert_eq!(got.header("www-authenticate"), None, "DPoP on: {dpop_enabled}");
        assert_eq!(gw.iam.calls(), Vec::<&str>::new(), "DPoP on: {dpop_enabled}");
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn no_bearer_is_401() {
    let mock = vendor(axum::http::StatusCode::OK, "{}").await;
    // With DPoP on: the route still sends no DPoP challenge, because it refuses DPoP.
    let gw = Gateway::start(&mock.base_url, true).await;
    let (_, id) = gw.add_team_key(Some(&mock.base_url));
    let got = answer(gw.request(Method::POST).body(body(id))).await;
    assert_eq!((got.status, got.code().as_str()), (StatusCode::UNAUTHORIZED, "missing-authorization"), "{}", got.text);
    assert_eq!(got.header("www-authenticate"), None);
    assert_eq!(gw.iam.calls(), Vec::<&str>::new());
    assert_eq!(mock.request_count(), 0);
}

/// The body is read only after the authentication: a caller with no valid credential gets 401,
/// not an answer about the body.
#[tokio::test]
async fn a_caller_with_no_valid_credential_gets_401_for_any_body() {
    let (gw, _mock, _) = ready().await;
    for body in ["x".repeat(10_000), "not json".to_owned()] {
        for request in [gw.request(Method::POST), gw.request(Method::POST).bearer_auth("unknown-token")] {
            let got = answer(request.body(body.clone())).await;
            assert_eq!(got.status, StatusCode::UNAUTHORIZED, "{}", got.text);
        }
    }
}

#[tokio::test]
async fn an_unknown_field_is_400() {
    let (gw, mock, id) = ready().await;
    let team = team_prn(ORG, TEAM);
    let bodies = [
        (
            serde_json::json!({ "scope_prn": team, "credential_id": id.to_string(), "base_url": "x" }).to_string(),
            "invalid-request-schema",
        ),
        (serde_json::json!({ "scope_prn": team }).to_string(), "invalid-request-schema"),
        (serde_json::json!({ "scope_prn": team, "credential_id": "not-a-uuid" }).to_string(), "invalid-request-schema"),
        ("not json".to_owned(), "invalid-request-body"),
    ];
    for (body, code) in bodies {
        let got = answer(gw.request(Method::POST).bearer_auth(PERSON_TOKEN).body(body.clone())).await;
        assert_eq!((got.status, got.code().as_str()), (StatusCode::BAD_REQUEST, code), "{body}: {}", got.text);
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn a_body_over_4096_bytes_is_413() {
    let (gw, mock, id) = ready().await;
    // Spaces after the object are still valid JSON, so only the length decides.
    let at_limit = format!("{:<4096}", body(id));
    let got = answer(gw.request(Method::POST).bearer_auth(PERSON_TOKEN).body(at_limit)).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    let got = answer(gw.request(Method::POST).bearer_auth(PERSON_TOKEN).body(format!("{:<4097}", body(id)))).await;
    assert_eq!((got.status, got.code().as_str()), (StatusCode::PAYLOAD_TOO_LARGE, "request-too-large"), "{}", got.text);
    assert_eq!(mock.request_count(), 1);
}

#[tokio::test]
async fn get_is_405() {
    let (gw, _mock, _) = ready().await;
    for method in [Method::GET, Method::HEAD] {
        let got = answer(gw.request(method.clone()).bearer_auth(PERSON_TOKEN)).await;
        assert_eq!(got.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }
    assert_eq!(gw.iam.calls(), Vec::<&str>::new());
}

#[tokio::test]
async fn the_paigasus_org_header_has_no_effect() {
    let (gw, _mock, id) = ready().await;
    for org in [Uuid::from_u128(7).to_string(), "not-a-uuid".to_owned()] {
        let got = answer(gw.request(Method::POST).bearer_auth(PERSON_TOKEN).header("paigasus-org", org).body(body(id))).await;
        assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    }
    assert_eq!(
        gw.model_iam.credential_reads().iter().map(|c| c.scope_prn.clone()).collect::<Vec<_>>(),
        [team_prn(ORG, TEAM), team_prn(ORG, TEAM)]
    );
    assert_eq!(gw.model_iam.call_count(), 0, "the test does not load scope routes");
}

#[tokio::test]
async fn a_vendor_error_body_with_the_key_does_not_come_back() {
    let (logs, _guard) = capture_logs();
    let echo = format!(r#"{{"error":{{"message":"BODYMARK wrong key {SK}"}}}}"#);
    let mock = vendor(axum::http::StatusCode::UNAUTHORIZED, &echo).await;
    let gw = Gateway::start(&mock.base_url, false).await;
    let (_, id) = gw.add_team_key(Some(&mock.base_url));
    let got = gw.test(id).await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(got.text, r#"{"outcome":"rejected","vendor_status":401,"generation":1}"#);
    assert_eq!(mock.request_count(), 1);
    let text = logs.text();
    for leak in [SK, "LEAKMARK", "BODYMARK", PERSON_TOKEN] {
        assert!(!got.text.contains(leak), "{leak} in {}", got.text);
        assert!(!text.contains(leak), "{leak} in {text}");
        assert!(!format!("{:?}", got.headers).contains(leak), "{leak} in {:?}", got.headers);
    }
    assert!(text.contains("model credential test finished"), "{text}");
}

#[tokio::test]
async fn an_operator_default_that_is_not_the_vendor_is_answered() {
    let mock = vendor(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start(&mock.base_url, false).await;
    // No base URL: the client of the operator, which is not `api.openai.com`.
    let (_, id) = gw.add_team_key(None);
    let got = gw.test(id).await;
    assert_eq!(got.text, r#"{"outcome":"answered","vendor_status":200,"generation":1}"#);
    assert_eq!(mock.request_count(), 1);
}

#[tokio::test]
async fn a_rotated_key_is_tested_with_an_old_route_cache() {
    let mock = vendor(axum::http::StatusCode::OK, "{}").await;
    let gw = Gateway::start(&mock.base_url, false).await;
    let (mut routes, id) = gw.add_team_key(Some(&mock.base_url));
    let org_key = routes.credential(OwnerScope::Org, Some(&mock.base_url), SK);
    routes.model(OwnerScope::Org, "org-model", "org-model", org_key);
    gw.model_iam.set_routes(ORG, routes.clone());
    let chat = || {
        answer(
            gw.http
                .post(format!("{}/v1/chat/completions", gw.url))
                .bearer_auth(API_KEY)
                .header("content-type", "application/json")
                .body(r#"{"model":"org-model","messages":[{"role":"user","content":"hi"}]}"#),
        )
    };
    let got = chat().await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(gw.model_iam.call_count(), 1, "the cache is filled");

    routes.replace_secret(id, SK_ROTATED);
    routes.replace_secret(org_key, SK_ROTATED);
    gw.model_iam.set_routes(ORG, routes.clone());
    gw.list(id, 2);
    let got = gw.test(id).await;
    assert_eq!(got.text, r#"{"outcome":"answered","vendor_status":200,"generation":2}"#);
    assert_eq!(gw.model_iam.credential_reads().len(), 1, "the test loads from IAM");
    assert_eq!(gw.model_iam.call_count(), 1, "the test does not load scope routes");

    // The cache entry did not change: the model call still sends the old key, with no load.
    let got = chat().await;
    assert_eq!(got.status, StatusCode::OK, "{}", got.text);
    assert_eq!(gw.model_iam.call_count(), 1);
    assert_eq!(gw.model_iam.credential_reads().len(), 1);
    let sent: Vec<String> = mock.all_recorded().iter().map(|r| r.header("authorization").unwrap_or_default().to_owned()).collect();
    assert_eq!(sent, [format!("Bearer {SK}"), format!("Bearer {SK_ROTATED}"), format!("Bearer {SK}")]);
}

/// A vendor that reads one request and sends no answer. The first signal fires when the request
/// is there. The second signal fires when the gateway closes the connection.
async fn silent_vendor() -> (String, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    let (asked_tx, asked_rx) = oneshot::channel();
    let (closed_tx, closed_rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut chunk).await.expect("a request");
            assert_ne!(n, 0, "closed before the request");
            request.extend_from_slice(&chunk[..n]);
        }
        asked_tx.send(()).expect("the test waits");
        while matches!(stream.read(&mut chunk).await, Ok(n) if n > 0) {}
        closed_tx.send(()).expect("the test waits");
    });
    (url, asked_rx, closed_rx)
}

/// Shorter than the 10 s limit of the probe, so that limit cannot end the run first.
const SIGNAL_WAIT: Duration = Duration::from_secs(5);

/// The caller closes the HTTP connection while the vendor does not answer. The server drops the
/// run: the slot is free and the log has one `cancelled` line.
#[tokio::test]
async fn a_closed_connection_frees_the_slot_and_logs_cancelled() {
    let (logs, _guard) = capture_logs();
    let (url, asked, closed) = silent_vendor().await;
    let gw = Gateway::start(&url, false).await;
    let (_, id) = gw.add_team_key(Some(&url));

    let body = body(id);
    let request = format!(
        "POST {PATH} HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer {PERSON_TOKEN}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut caller = TcpStream::connect(gw.addr).await.expect("connect");
    caller.write_all(request.as_bytes()).await.expect("send");
    tokio::time::timeout(SIGNAL_WAIT, asked).await.expect("the probe starts").expect("the vendor lives");
    assert_eq!(gw.use_case.orgs_in_flight(), 1, "the probe holds a slot");
    assert!(!logs.text().contains("model credential test finished"));

    drop(caller);
    // The vendor connection closes only after the server dropped the run.
    tokio::time::timeout(SIGNAL_WAIT, closed).await.expect("the probe stops").expect("the vendor lives");
    assert_eq!(gw.use_case.orgs_in_flight(), 0, "the slot is free");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("model credential test finished")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("outcome=\"cancelled\""), "{}", lines[0]);
}
