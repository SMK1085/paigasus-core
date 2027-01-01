// SPDX-License-Identifier: Apache-2.0

//! SMA-793 Task 10 5.9: `GET /v1/decisions/agent` through the real router, with a fake IAM and a fake source
//! that returns the records of the org that the read asks for. The rig follows `decision_trace_http.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::reader::{ReadResult, ReaderError};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::application::agent_decision_export::AgentDecisionExport;
use paigasus_gateway::application::decision_export::{Exported, RecordStream, TraceQuery};
use paigasus_gateway::application::decision_source::DecisionSource;
use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportLimits};
use paigasus_gateway::config::OpenAiConfig;
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use prost::Message;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const ORG_B_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000b2";
const KEY: &str = "pgs_sk_key";
const QUERY: &str = "since=2026-11-05T00:00:00Z&until=2026-11-06T00:00:00Z";
/// 2026-11-05T12:00:00Z
const DECIDED: u64 = 1_793_880_000;

fn now() -> SystemTime {
    OffsetDateTime::parse("2026-11-10T12:00:00Z", &Rfc3339).unwrap().into()
}

type Audit = Box<dyn Fn() -> Result<bool, IamError> + Send + Sync>;

struct FakeIam {
    key_scope: &'static str,
    audit: Audit,
    audited: Mutex<Vec<(String, String, String)>>,
    introspects: AtomicUsize,
}

impl FakeIam {
    fn new(key_scope: &'static str, audit: Audit) -> Arc<Self> {
        Arc::new(Self {
            key_scope,
            audit,
            audited: Mutex::new(Vec::new()),
            introspects: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        self.introspects.fetch_add(1, Ordering::SeqCst);
        if token != KEY {
            return Err(IamError::Rpc(Status::unauthenticated("no")));
        }
        Ok(IntrospectApiKeyResponse {
            principal_prn: "prn:pgs:iam:::service-account/sa1".to_owned(),
            status: "active".to_owned(),
            key_id: "kid".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: self.key_scope.to_owned(),
            ..Default::default()
        })
    }
    async fn is_authorized_self(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str) -> Result<bool, IamError> {
        panic!("the export route must never ask InvokeModel");
    }
    async fn introspect_token(&self, _t: &str, _d: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        self.introspects.fetch_add(1, Ordering::SeqCst);
        Err(IamError::Rpc(Status::unauthenticated("no")))
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _c: &CallerCredential, principal: &str, action: &str, resource: &str, _d: &BTreeMap<String, String>) -> Result<bool, IamError> {
        self.audited.lock().unwrap().push((principal.to_owned(), action.to_owned(), resource.to_owned()));
        (self.audit)()
    }
}

fn event(org: &str, id: u128) -> pb::AgentToolDecisionEvent {
    pb::AgentToolDecisionEvent {
        decision_id: Uuid::from_u128(id).to_string(),
        decided_at: Some(prost_types::Timestamp::from(SystemTime::UNIX_EPOCH + Duration::from_secs(DECIDED + id as u64))),
        instance_id: Uuid::from_u128(9).to_string(),
        sequence: id as u64,
        org_id: org.to_owned(),
        principal_prn: "prn:pgs:iam:::user/u".to_owned(),
        agent_prn: "prn:pgs:agents:::agent/a".to_owned(),
        tool: "get_weather".to_owned(),
        decision: pb::AgentDecision::Allow as i32,
        basis: pb::AgentDecisionBasis::Policy as i32,
        screen: Some(pb::AgentScreen {
            state: pb::AgentScreenState::NotNeeded as i32,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// A source that returns the records of the org of the read, from a fixed store of two orgs.
struct OrgSource;

#[async_trait]
impl DecisionSource for OrgSource {
    async fn read(&self, q: &TraceQuery) -> Result<ReadResult, ReaderError> {
        assert_eq!(q.records, RecordStream::Agent);
        let org = q.org.hyphenated().to_string();
        let events = [(ORG_A, 1u128), (ORG_B, 2), (ORG_A, 3), (ORG_B, 4)]
            .into_iter()
            .filter(|(o, _)| *o == org)
            .map(|(o, id)| Exported {
                stored_at: now(),
                bytes: Bytes::from(event(o, id).encode_to_vec()),
            })
            .collect();
        Ok(ReadResult { events, stopped_at: None })
    }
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

fn app(iam: &Arc<FakeIam>) -> Router {
    let limits = ExportLimits {
        max_events: 1000,
        max_range_days: 30,
        max_concurrent: 4,
        timeout: Duration::from_secs(30),
    };
    let i: Arc<dyn Iam> = iam.clone();
    let trace = Arc::new(DecisionTraceExport::new(Arc::new(OrgSource), i, limits, Arc::new(now)));
    router(AppState {
        decision_trace: Some(Arc::clone(&trace)),
        agent_export: Some(Arc::new(AgentDecisionExport::new(trace))),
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
            decision_trace_export: true,
            usage: false,
        },
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    })
}

fn get(query: &str, auth: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method("GET").uri(format!("/v1/decisions/agent?{query}"));
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::empty()).unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn text(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn allow() -> Audit {
    Box::new(|| Ok(true))
}

#[tokio::test]
async fn no_key_is_401() {
    let iam = FakeIam::new(ORG_A_PRN, allow());
    let resp = send(&app(&iam), get(QUERY, None)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(iam.audited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_iam_deny_is_403_and_iam_was_asked_for_the_export_right_on_the_org_of_the_key() {
    let iam = FakeIam::new(ORG_A_PRN, Box::new(|| Ok(false)));
    let resp = send(&app(&iam), get(QUERY, Some(&format!("Bearer {KEY}")))).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let audited = iam.audited.lock().unwrap().clone();
    assert_eq!(audited.len(), 1);
    assert_eq!(audited[0].1, "ExportToolDecisions");
    assert_eq!(audited[0].2, ORG_A_PRN);
}

#[tokio::test]
async fn a_head_request_is_405_with_no_iam_call() {
    let iam = FakeIam::new(ORG_A_PRN, allow());
    let req = Request::builder()
        .method("HEAD")
        .uri(format!("/v1/decisions/agent?{QUERY}"))
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    let resp = send(&app(&iam), req).await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(iam.audited.lock().unwrap().is_empty());
    assert_eq!(iam.introspects.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_200_is_ndjson_and_no_store() {
    let iam = FakeIam::new(ORG_A_PRN, allow());
    let resp = send(&app(&iam), get(QUERY, Some(&format!("Bearer {KEY}")))).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/x-ndjson");
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    let declared: usize = resp.headers()[header::CONTENT_LENGTH].to_str().unwrap().parse().unwrap();
    let body = text(resp).await;
    assert_eq!(declared, body.len(), "Content-Length is the body length");
}

#[tokio::test]
async fn an_org_query_parameter_is_400() {
    let iam = FakeIam::new(ORG_A_PRN, allow());
    let resp = send(&app(&iam), get(&format!("{QUERY}&org={ORG_B}"), Some(&format!("Bearer {KEY}")))).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&text(resp).await).unwrap();
    assert_eq!(body["error"]["code"], "decision-range-invalid");
    assert_eq!(body["error"]["param"], "query");
    assert!(iam.audited.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_key_of_org_a_reads_only_org_a_through_the_route() {
    for (scope, org, other, ids) in [(ORG_A_PRN, ORG_A, ORG_B, [1u128, 3]), (ORG_B_PRN, ORG_B, ORG_A, [2, 4])] {
        let iam = FakeIam::new(scope, allow());
        let resp = send(&app(&iam), get(QUERY, Some(&format!("Bearer {KEY}")))).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = text(resp).await;
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 3, "two records and the summary: {body}");
        for (line, id) in lines.iter().zip(ids) {
            let v: Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["org"], org);
            assert_eq!(v["decision_id"], Uuid::from_u128(id).to_string());
        }
        assert!(!body.contains(other), "no data of the other org");
        let summary: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(summary["summary"]["count"], 2);
    }
}
