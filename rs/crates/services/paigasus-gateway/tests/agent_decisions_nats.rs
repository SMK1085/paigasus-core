// SPDX-License-Identifier: Apache-2.0

//! SMA-793 Task 10 5.9: the agent export against a real JetStream. One gateway record and one agent record of
//! org A, and one agent record of org B, go into the stream. The agent export of org A returns its own agent
//! record only. The trace export of org A returns its gateway record only.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_nats::jetstream;
use async_trait::async_trait;
use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::export_source::{ExportConnection, NatsDecisionSource};
use paigasus_gateway::adapters::decision_log::jetstream as dl_js;
use paigasus_gateway::adapters::decision_log::proto::to_event;
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::agent_decision_export::{AgentDecisionExport, AgentExportRequest};
use paigasus_gateway::application::decision_export::parse_filters;
use paigasus_gateway::application::decision_source::DecisionSource;
use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportCaller, ExportLimits, TraceRequest};
use paigasus_gateway_core::decision_log::{DecisionRecord, RecordHeader, ReportedCall, agent_subject, build_response};
use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
use paigasus_kernel::CedarUid;
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use prost::Message;
use secrecy::SecretString;
use testcontainers_modules::nats::Nats;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use uuid::Uuid;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
const STREAM_BYTES: i64 = 67_108_864;
const STORE_CONF: &str = r#"
port: 4222
jetstream: { store_dir: "/tmp/js", max_file_store: 1073741824 }
"#;

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs()
}

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

struct Stack {
    _node: ContainerAsync<Nats>,
    url: String,
    js: jetstream::Context,
}

async fn stack(what: &str) -> Option<Stack> {
    let image = Nats::default()
        .with_cmd(["-c", "/etc/nats-test.conf"])
        .with_copy_to("/etc/nats-test.conf", STORE_CONF.as_bytes().to_vec());
    let node = paigasus_test_docker::start_or_skip(image, what).await?;
    let port = paigasus_test_docker::mapped_port(&node, 4222, what).await;
    let url = format!("nats://127.0.0.1:{port}");
    let js = jetstream::new(async_nats::connect(&url).await.expect("the test client connects"));
    js.create_stream(dl_js::stream_config(STREAM_BYTES)).await.expect("the stream is made");
    Some(Stack { _node: node, url, js })
}

fn gateway_record(org: &str, decided: u64, id: u128) -> DecisionRecord {
    let entry = ReportEntry {
        choice: 0,
        position: 0,
        name: "Get_Weather".into(),
        decision: ReportDecision::Block,
        basis: Some(Basis::Decider),
        code: Some(BlockCode::Policy),
        enforced: Some(true),
        reason: None,
    };
    let ctx = DecisionContext::new("prn:pgs:iam:::user/u", format!("prn:pgs:iam:::organization/{org}"), Some("req-1".into()));
    let header = RecordHeader::new(Uuid::from_u128(id), at(decided), Uuid::from_u128(1), id as u64, Some(Uuid::try_parse(org).unwrap()));
    let mut r = build_response(header, &ctx, &ReportedCall::new(entry, None, None));
    r.principal = Some(CedarUid {
        entity_type: "Pgs::Iam::User".into(),
        entity_id: "u".into(),
    });
    r
}

fn agent_event(org: &str, decided: u64, id: u128) -> pb::AgentToolDecisionEvent {
    pb::AgentToolDecisionEvent {
        decision_id: Uuid::from_u128(id).to_string(),
        decided_at: Some(prost_types::Timestamp::from(at(decided))),
        instance_id: Uuid::from_u128(7).to_string(),
        sequence: id as u64,
        org_id: org.to_owned(),
        principal_prn: "prn:pgs:iam:::user/u".to_owned(),
        agent_prn: "prn:pgs:agents:::agent/a".to_owned(),
        run_id: "run".to_owned(),
        thread_id: "thread".to_owned(),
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

async fn publish(js: &jetstream::Context, subject: String, payload: Vec<u8>) {
    js.publish(subject, Bytes::from(payload)).await.expect("publish").await.expect("the PubAck");
}

struct AllowIam;

#[async_trait]
impl Iam for AllowIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        unreachable!()
    }
    async fn is_authorized_self(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str) -> Result<bool, IamError> {
        unreachable!()
    }
    async fn introspect_token(&self, _t: &str, _d: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        unreachable!()
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str, _d: &BTreeMap<String, String>) -> Result<bool, IamError> {
        Ok(true)
    }
}

fn limits() -> ExportLimits {
    ExportLimits {
        max_events: 1000,
        max_range_days: 30,
        max_concurrent: 4,
        timeout: Duration::from_secs(30),
    }
}

async fn source(url: &str) -> Arc<dyn DecisionSource> {
    let conn = ExportConnection {
        url: SecretString::from(url.to_owned()),
        creds_file: None,
        ca_file: None,
    };
    Arc::new(NatsDecisionSource::connect(conn, 1 << 20).await.expect("the source connects"))
}

fn caller(org: &str) -> ExportCaller {
    ExportCaller {
        principal_prn: "prn:pgs:iam:::user/u".into(),
        org: Uuid::try_parse(org).unwrap(),
        credential: CallerCredential::Bearer("t".into()),
        key_id: None,
        key_prefix: None,
    }
}

/// Publish the three messages and return the start of the range.
async fn seed(js: &jetstream::Context) -> u64 {
    let t0 = now_secs();
    let decided = t0 - 2;
    let gateway = gateway_record(ORG_A, decided, 1);
    publish(js, dl_js::subject_for(ORG_A).unwrap(), to_event(&gateway).encode_to_vec()).await;
    publish(js, agent_subject(Uuid::try_parse(ORG_A).unwrap()), agent_event(ORG_A, decided, 2).encode_to_vec()).await;
    publish(js, agent_subject(Uuid::try_parse(ORG_B).unwrap()), agent_event(ORG_B, decided, 3).encode_to_vec()).await;
    t0
}

async fn body_text(body: paigasus_gateway::application::decision_trace::ExportBody) -> String {
    let bytes = axum::body::to_bytes(axum::body::Body::from(body), usize::MAX).await.expect("the body");
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn the_agent_export_reads_only_agent_records() {
    let Some(stack) = stack("agent_decisions_nats").await else {
        return;
    };
    let t0 = seed(&stack.js).await;
    let svc = AgentDecisionExport::new(Arc::new(DecisionTraceExport::new(source(&stack.url).await, Arc::new(AllowIam), limits(), Arc::new(SystemTime::now))));
    let req = AgentExportRequest {
        since: at(t0 - 10),
        until: at(t0 + 60),
        principal: None,
        agent: None,
    };
    let text = body_text(svc.run(&caller(ORG_A), req).await.expect("export")).await;
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "one agent record of org A and the summary: {text}");
    let rec: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(rec["decision_id"], Uuid::from_u128(2).to_string());
    assert_eq!(rec["org"], ORG_A);
    let summary: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(summary["summary"]["count"], 1);
    assert_eq!(summary["summary"]["truncated"], false);
}

#[tokio::test]
async fn the_trace_export_does_not_see_agent_records() {
    let Some(stack) = stack("agent_decisions_nats").await else {
        return;
    };
    let t0 = seed(&stack.js).await;
    let svc = DecisionTraceExport::new(source(&stack.url).await, Arc::new(AllowIam), limits(), Arc::new(SystemTime::now));
    let req = TraceRequest {
        since: at(t0 - 10),
        until: at(t0 + 60),
        filters: parse_filters(None, None).unwrap(),
    };
    let text = body_text(svc.run(&caller(ORG_A), req).await.expect("export")).await;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["lines"], 1, "only the gateway record: {text}");
    assert_eq!(v["skipped"].as_object().map_or(0, |m| m.values().filter_map(serde_json::Value::as_u64).sum::<u64>()), 0);
    assert!(!text.contains(&Uuid::from_u128(2).to_string()), "the agent record id must not appear");
}
