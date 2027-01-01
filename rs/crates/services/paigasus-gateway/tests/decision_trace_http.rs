// SPDX-License-Identifier: Apache-2.0

//! SMA-802 Task 17: `GET /v1/decisions/trace` through the real router, with a fake IAM and a fake source.
//! `is_authorized_self` panics in the fake, which proves that the route never asks `InvokeModel`.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use paigasus_gateway::adapters::decision_log::reader::{ReadResult, ReaderError};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::application::decision_export::TraceQuery;
use paigasus_gateway::application::decision_source::DecisionSource;
use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportLimits};
use paigasus_gateway::config::OpenAiConfig;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, Membership};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tonic::Status;
use tower::ServiceExt;

const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const TEAM_PRN: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1b2-0000-7000-8000-0000000000c3";
const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
const USER_PRN: &str = "prn:pgs:iam:::user/0190a1b2-0000-7000-8000-0000000000c3";
const OIDC: &str = "oidc-token";
const KEY: &str = "pgs_sk_key";
const QUERY: &str = "since=2026-11-05T00:00:00Z&until=2026-11-06T00:00:00Z";

fn now() -> SystemTime {
    OffsetDateTime::parse("2026-11-10T12:00:00Z", &Rfc3339).unwrap().into()
}

type Audit = Box<dyn Fn() -> Result<bool, IamError> + Send + Sync>;

struct FakeIam {
    /// The scope of the API key. `None`: the key introspection answers "not active".
    key_scope: Option<&'static str>,
    audit: Audit,
    audited: Mutex<Vec<(String, String, String)>>,
    introspects: AtomicUsize,
}

impl FakeIam {
    fn new(key_scope: Option<&'static str>, audit: Audit) -> Arc<Self> {
        Arc::new(Self {
            key_scope,
            audit,
            audited: Mutex::new(Vec::new()),
            introspects: AtomicUsize::new(0),
        })
    }
    fn oidc() -> Arc<Self> {
        Self::new(None, Box::new(|| Ok(true)))
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        self.introspects.fetch_add(1, Ordering::SeqCst);
        match (self.key_scope, token == KEY) {
            (Some(scope), true) => Ok(IntrospectApiKeyResponse {
                principal_prn: "prn:pgs:iam:::service-account/sa1".to_owned(),
                status: "active".to_owned(),
                key_id: "kid".to_owned(),
                expires_at: None,
                memberships: Vec::new(),
                role_grants: Vec::new(),
                scope_prn: scope.to_owned(),
                ..Default::default()
            }),
            _ => Err(IamError::Rpc(Status::unauthenticated("no"))),
        }
    }
    async fn is_authorized_self(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str) -> Result<bool, IamError> {
        panic!("the export route must never ask InvokeModel");
    }
    async fn introspect_token(&self, token: &str, _d: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        self.introspects.fetch_add(1, Ordering::SeqCst);
        if token != OIDC {
            return Err(IamError::Rpc(Status::unauthenticated("no")));
        }
        Ok(IntrospectResponse {
            principal_prn: USER_PRN.to_owned(),
            status: "active".to_owned(),
            issuer: "https://issuer.example.com".to_owned(),
            subject: "u".to_owned(),
            expires_at: None,
            memberships: vec![Membership {
                node_prn: ORG_PRN.to_owned(),
                ..Default::default()
            }],
            authorized_party: String::new(),
            role_grants: Vec::new(),
        })
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _c: &CallerCredential, principal: &str, action: &str, resource: &str, _d: &BTreeMap<String, String>) -> Result<bool, IamError> {
        self.audited.lock().unwrap().push((principal.to_owned(), action.to_owned(), resource.to_owned()));
        (self.audit)()
    }
}

type Read = Box<dyn Fn() -> Result<ReadResult, ReaderError> + Send + Sync>;

struct FakeSource(Read);

#[async_trait]
impl DecisionSource for FakeSource {
    async fn read(&self, _q: &TraceQuery) -> Result<ReadResult, ReaderError> {
        (self.0)()
    }
}

fn empty_read() -> Read {
    Box::new(|| Ok(ReadResult { events: Vec::new(), stopped_at: None }))
}

fn openai() -> ModelClients {
    let cfg = OpenAiConfig {
        base_url: "http://127.0.0.1:1".to_string(),
        extra_ca_bundle_path: None,
    };
    ModelClients::operator(
        &cfg,
        None,
        UpstreamTimeouts {
            connect: Duration::from_secs(1),
            first_byte: Duration::from_secs(1),
            stream_idle: Duration::from_secs(1),
        },
    )
    .expect("clients build")
}

fn app_with(iam: &Arc<FakeIam>, read: Option<Read>, dpop: bool) -> Router {
    let decision_trace = read.map(|read| {
        let limits = ExportLimits {
            max_events: 1000,
            max_range_days: 30,
            max_concurrent: 4,
            timeout: Duration::from_secs(30),
        };
        let i: Arc<dyn Iam> = iam.clone();
        Arc::new(DecisionTraceExport::new(Arc::new(FakeSource(read)), i, limits, Arc::new(now)))
    });
    router(AppState {
        decision_trace: decision_trace.clone(),
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: None,
        secrets: None,
        credential_test: None,
        agent_screen: None,
        iam: iam.clone(),
        clients: Arc::new(openai()),
        max_request_bytes: 1_048_576,
        max_response_bytes: 33_554_432,
        capabilities: paigasus_gateway::service_info::Capabilities {
            chat_stream: true,
            decision_trace_export: decision_trace.is_some(),
            usage: false,
        },
        limits: None,
        dpop_enabled: dpop,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    })
}

fn app(iam: &Arc<FakeIam>) -> Router {
    app_with(iam, Some(empty_read()), false)
}

fn get(query: &str, auth: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method("GET").uri(format!("/v1/decisions/trace?{query}"));
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::empty()).unwrap()
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

async fn json(resp: Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&bytes)))
}

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

fn allow() -> Audit {
    Box::new(|| Ok(true))
}

#[tokio::test]
async fn an_oidc_org_admin_gets_200_json_no_store() {
    let iam = FakeIam::oidc();
    let resp = send(&app(&iam), get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    let declared: usize = resp.headers()[header::CONTENT_LENGTH].to_str().unwrap().parse().unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(declared, bytes.len(), "Content-Length is the body length");
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["org"], ORG);
    let audited = iam.audited.lock().unwrap().clone();
    assert_eq!(audited, vec![(USER_PRN.to_owned(), "ExportToolDecisions".to_owned(), ORG_PRN.to_owned())]);
}

#[tokio::test]
async fn a_head_request_is_405_with_no_iam_call_and_no_audit_row() {
    let iam = FakeIam::oidc();
    let req = Request::builder()
        .method("HEAD")
        .uri(format!("/v1/decisions/trace?{QUERY}"))
        .header(header::AUTHORIZATION, bearer(OIDC))
        .body(Body::empty())
        .unwrap();
    let resp = send(&app(&iam), req).await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(iam.audited.lock().unwrap().is_empty(), "a HEAD writes no audit row");
    assert_eq!(iam.introspects.load(Ordering::SeqCst), 0, "a HEAD makes no IAM call");
    let get_resp = send(&app(&iam), get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(get_resp.status(), StatusCode::OK, "GET is unchanged");
}

#[tokio::test]
async fn the_route_never_asks_invoke_model() {
    // `is_authorized_self` panics: a panic inside the handler would fail the request with a non-200.
    let iam = FakeIam::new(Some(ORG_PRN), allow());
    let ok = send(&app(&iam), get(QUERY, Some(&bearer(KEY)))).await;
    assert_eq!(ok.status(), StatusCode::OK);
    let oidc = send(&app(&FakeIam::oidc()), get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(oidc.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_plus_offset_parses_encoded_and_not_encoded() {
    for since in ["2026-11-05T02:00:00+02:00", "2026-11-05T02:00:00%2B02:00"] {
        let iam = FakeIam::oidc();
        let resp = send(&app(&iam), get(&format!("since={since}&until=2026-11-06T00:00:00Z"), Some(&bearer(OIDC)))).await;
        assert_eq!(resp.status(), StatusCode::OK, "{since}");
        assert_eq!(json(resp).await["since"], "2026-11-05T00:00:00Z", "{since}");
    }
}

#[tokio::test]
async fn an_org_query_parameter_is_400() {
    let iam = FakeIam::oidc();
    let resp = send(&app(&iam), get(&format!("{QUERY}&org={ORG}"), Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = json(resp).await;
    assert_eq!(body["error"]["code"], "decision-range-invalid");
    assert_eq!(body["error"]["param"], "query");
    assert!(iam.audited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_repeated_parameter_is_400() {
    let iam = FakeIam::oidc();
    let resp = send(&app(&iam), get(&format!("{QUERY}&since=2026-11-05T00:00:00Z"), Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json(resp).await["error"]["param"], "query");
}

#[tokio::test]
async fn a_missing_since_is_400_in_the_openai_envelope() {
    let iam = FakeIam::oidc();
    let resp = send(&app(&iam), get("until=2026-11-06T00:00:00Z", Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = json(resp).await;
    assert_eq!(body["error"]["code"], "decision-range-invalid");
    assert_eq!(body["error"]["param"], "since");
}

#[tokio::test]
async fn authentication_comes_before_the_query_check() {
    let iam = FakeIam::oidc();
    let resp = send(&app(&iam), get("org=x", None)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn dpop_is_401_with_no_iam_call_and_no_challenge() {
    let iam = FakeIam::oidc();
    let mut req = get(QUERY, Some("DPoP some-token"));
    req.headers_mut().insert("dpop", "proof".parse().unwrap());
    let resp = send(&app_with(&iam, Some(empty_read()), true), req).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp.headers().get(header::WWW_AUTHENTICATE).is_none());
    assert_eq!(json(resp).await["error"]["code"], "decision-export-dpop-unsupported");
    assert_eq!(iam.introspects.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_team_key_is_403_and_a_root_key_is_400() {
    let team = FakeIam::new(Some(TEAM_PRN), allow());
    let resp = send(&app(&team), get(QUERY, Some(&bearer(KEY)))).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(json(resp).await["error"]["code"], "decision-export-key-scope");
    let root = FakeIam::new(Some(ROOT_PRN), allow());
    let resp = send(&app(&root), get(QUERY, Some(&bearer(KEY)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json(resp).await["error"]["code"], "decision-export-key-scope");
    assert!(team.audited.lock().unwrap().is_empty() && root.audited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_org_key_exports_its_own_org() {
    let iam = FakeIam::new(Some(ORG_PRN), allow());
    let resp = send(&app(&iam), get(QUERY, Some(&bearer(KEY)))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let audited = iam.audited.lock().unwrap().clone();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].2, ORG_PRN);
}

#[tokio::test]
async fn a_deny_is_403_insufficient_permissions() {
    let iam = FakeIam::new(None, Box::new(|| Ok(false)));
    let resp = send(&app(&iam), get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(json(resp).await["error"]["code"], "insufficient-permissions");
}

#[tokio::test]
async fn a_400_and_a_429_call_no_authorize_audited() {
    let iam = FakeIam::oidc();
    let router = app(&iam);
    // A bad range (since in the future) is refused before IAM.
    let resp = send(&router, get("since=2026-12-05T00:00:00Z&until=2026-12-06T00:00:00Z", Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(iam.audited.lock().unwrap().is_empty());
    // A busy org is refused before IAM: hold one body open, then ask again.
    let held = send(&router, get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(held.status(), StatusCode::OK);
    assert_eq!(iam.audited.lock().unwrap().len(), 1);
    let busy = send(&router, get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(iam.audited.lock().unwrap().len(), 1, "the 429 made no audit call");
    drop(held);
}

#[tokio::test]
async fn an_open_body_holds_the_org_slot_until_it_is_read() {
    let iam = FakeIam::oidc();
    let router = app(&iam);
    let held = send(&router, get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(held.status(), StatusCode::OK);
    // The body is not read: the slot is still held.
    let second = send(&router, get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(second.headers()[header::RETRY_AFTER], "10");
    // Read the first body to the end and drop it: the slot is free.
    let bytes = axum::body::to_bytes(held.into_body(), usize::MAX).await.unwrap();
    assert!(!bytes.is_empty());
    let third = send(&router, get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(third.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_route_is_absent_without_the_config() {
    let iam = FakeIam::oidc();
    let resp = send(&app_with(&iam, None, false), get(QUERY, Some(&bearer(OIDC)))).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(iam.introspects.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn service_info_advertises_the_capability_with_the_config() {
    let iam = FakeIam::new(Some(ORG_PRN), allow());
    let req = |_: ()| {
        Request::builder()
            .uri(paigasus_service_info::ROUTE)
            .header(header::AUTHORIZATION, bearer(KEY))
            .body(Body::empty())
            .unwrap()
    };
    let on = json(send(&app_with(&iam, Some(empty_read()), false), req(())).await).await;
    let caps: HashSet<&str> = on["capabilities"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(caps.contains("gateway.decision.trace"), "{caps:?}");
    let off = json(send(&app_with(&iam, None, false), req(())).await).await;
    assert!(!off["capabilities"].as_array().unwrap().iter().any(|c| c == "gateway.decision.trace"));
}

#[tokio::test]
async fn the_service_errors_reach_the_wire_with_their_status() {
    let cases: Vec<(Read, Audit, StatusCode)> = vec![
        (Box::new(|| Err(ReaderError::TooMany)), allow(), StatusCode::PAYLOAD_TOO_LARGE),
        (Box::new(|| Err(ReaderError::ConsumerLimit)), allow(), StatusCode::TOO_MANY_REQUESTS),
        (Box::new(|| Err(ReaderError::Nats("down".to_owned()))), allow(), StatusCode::SERVICE_UNAVAILABLE),
        (empty_read(), Box::new(|| Err(IamError::Rpc(Status::invalid_argument("x")))), StatusCode::INTERNAL_SERVER_ERROR),
    ];
    for (read, audit, expected) in cases {
        let iam = FakeIam::new(None, audit);
        let resp = send(&app_with(&iam, Some(read), false), get(QUERY, Some(&bearer(OIDC)))).await;
        assert_eq!(resp.status(), expected);
        if expected == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(resp.headers()[header::RETRY_AFTER], "10");
        }
        assert!(json(resp).await["error"]["code"].is_string());
    }
}

#[tokio::test]
async fn a_refused_export_sends_no_dpop_challenge_even_with_dpop_on() {
    let iam = FakeIam::oidc();
    for credential in [None, Some(bearer("not-a-known-token"))] {
        let resp = send(&app_with(&iam, Some(empty_read()), true), get(QUERY, credential.as_deref())).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{credential:?}");
        assert!(resp.headers().get(header::WWW_AUTHENTICATE).is_none(), "{credential:?}: the export route takes Bearer only");
    }
}
