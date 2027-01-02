// SPDX-License-Identifier: Apache-2.0

//! SMA-793 Task 10: the use case `AgentDecisionExport` with a fake source and a fake IAM. It pins the org rule,
//! the window rules, the exact JSON line shape, the gap summary, the filters and the handling of a bad message.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::reader::{ReadResult, ReaderError};
use paigasus_gateway::adapters::http::error::{GatewayError, RangeRefusal};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::agent_decision_export::{AgentDecisionExport, AgentExportRequest};
use paigasus_gateway::application::decision_export::{Exported, RecordStream, TraceQuery};
use paigasus_gateway::application::decision_source::DecisionSource;
use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportBody, ExportCaller, ExportLimits, TraceRequest};
use paigasus_proto::paigasus::gateway::v1 as pb;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use prost::Message;
use uuid::Uuid;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
const NOW_SECS: u64 = 1_800_000_000;
const DAY: u64 = 86_400;
const AGENT_1: &str = "prn:pgs:agents:::agent/a1";
const AGENT_2: &str = "prn:pgs:agents:::agent/a2";
const USER_1: &str = "prn:pgs:iam:::user/u1";
const USER_2: &str = "prn:pgs:iam:::user/u2";

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

fn now() -> SystemTime {
    at(NOW_SECS)
}

/// The sparse event: only what the record needs.
fn event(org: &str, decided: u64, id: u128, instance: u128, seq: u64) -> pb::AgentToolDecisionEvent {
    pb::AgentToolDecisionEvent {
        decision_id: Uuid::from_u128(id).to_string(),
        decided_at: Some(prost_types::Timestamp::from(at(decided))),
        instance_id: Uuid::from_u128(instance).to_string(),
        sequence: seq,
        org_id: org.to_owned(),
        principal_prn: USER_1.to_owned(),
        agent_prn: AGENT_1.to_owned(),
        run_id: "run-1".to_owned(),
        thread_id: "thread-1".to_owned(),
        turn: 1,
        call_index: 0,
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

fn exported(e: &pb::AgentToolDecisionEvent) -> Exported {
    Exported {
        stored_at: now(),
        bytes: Bytes::from(e.encode_to_vec()),
    }
}

struct FakeSource {
    events: Vec<Exported>,
    stopped_at: Option<SystemTime>,
    queries: Mutex<Vec<TraceQuery>>,
}

impl FakeSource {
    fn new(events: Vec<Exported>) -> Arc<Self> {
        Arc::new(Self {
            events,
            stopped_at: None,
            queries: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl DecisionSource for FakeSource {
    async fn read(&self, query: &TraceQuery) -> Result<ReadResult, ReaderError> {
        self.queries.lock().unwrap().push(query.clone());
        Ok(ReadResult {
            events: self.events.clone(),
            stopped_at: self.stopped_at,
        })
    }
}

type AuditCall = (String, String, BTreeMap<String, String>);

struct FakeIam {
    calls: Mutex<Vec<AuditCall>>,
}

#[async_trait]
impl Iam for FakeIam {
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

    async fn authorize_audited(&self, _c: &CallerCredential, _principal: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<bool, IamError> {
        self.calls.lock().unwrap().push((action.to_owned(), resource_prn.to_owned(), detail.clone()));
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

fn shared(source: &Arc<FakeSource>) -> (AgentDecisionExport, Arc<DecisionTraceExport>, Arc<FakeIam>) {
    let iam = Arc::new(FakeIam { calls: Mutex::new(Vec::new()) });
    let s: Arc<dyn DecisionSource> = source.clone();
    let i: Arc<dyn Iam> = iam.clone();
    let trace = Arc::new(DecisionTraceExport::new(s, i, limits(), Arc::new(now)));
    (AgentDecisionExport::new(Arc::clone(&trace)), trace, iam)
}

fn service(source: &Arc<FakeSource>) -> (AgentDecisionExport, Arc<FakeIam>) {
    let (agent, _trace, iam) = shared(source);
    (agent, iam)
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

fn req() -> AgentExportRequest {
    AgentExportRequest {
        since: at(NOW_SECS - 2 * DAY),
        until: at(NOW_SECS - 3600),
        principal: None,
        agent: None,
    }
}

async fn lines(body: ExportBody) -> Vec<String> {
    let bytes = axum::body::to_bytes(axum::body::Body::from(body), usize::MAX).await.expect("the body");
    String::from_utf8(bytes.to_vec()).unwrap().lines().map(str::to_owned).collect()
}

fn refusal(err: GatewayError) -> RangeRefusal {
    match err {
        GatewayError::DecisionRangeInvalid { refusal, .. } => refusal,
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn a_key_of_org_a_reads_only_org_a() {
    let source = FakeSource::new(vec![exported(&event(ORG_A, NOW_SECS - DAY, 1, 9, 1))]);
    let (svc, iam) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.expect("export")).await;
    assert_eq!(out.len(), 2, "one record and the summary");
    // The org of the read and of the audit row is the org of the caller. `AgentExportRequest` has no org field.
    let queries = source.queries.lock().unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].org, Uuid::try_parse(ORG_A).unwrap());
    assert_eq!(queries[0].records, RecordStream::Agent);
    let calls = iam.calls.lock().unwrap();
    assert_eq!(calls[0].0, "ExportToolDecisions");
    assert_eq!(calls[0].1, format!("prn:pgs:iam:::organization/{ORG_A}"));
}

#[tokio::test]
async fn a_message_of_org_b_in_the_stream_of_org_a_is_skipped_counted_and_not_exported() {
    let source = FakeSource::new(vec![
        exported(&event(ORG_A, NOW_SECS - DAY, 1, 9, 1)),
        exported(&event(ORG_B, NOW_SECS - DAY, 2, 9, 2)),
        exported(&event(ORG_A, NOW_SECS - DAY + 1, 3, 9, 3)),
    ]);
    let (svc, _) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.expect("a forged message must not stop the export")).await;
    assert_eq!(out.len(), 3, "two records of org A and the summary");
    let ids: Vec<String> = out[..2]
        .iter()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["decision_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![Uuid::from_u128(1).to_string(), Uuid::from_u128(3).to_string()]);
    assert!(!out.iter().any(|l| l.contains(ORG_B)), "no data of org B");
    let summary: serde_json::Value = serde_json::from_str(&out[2]).unwrap();
    assert_eq!(summary["summary"]["count"], 2);
    assert_eq!(summary["summary"]["skipped"], 1);
    assert_eq!(svc.in_flight(), 0, "the slot is released");
}

#[tokio::test]
async fn the_agent_export_and_the_trace_export_share_one_slot_set() {
    let source = FakeSource::new(vec![exported(&event(ORG_A, NOW_SECS - DAY, 1, 9, 1))]);
    let (agent, trace, _iam) = shared(&source);
    // The body holds the org slot until it is sent or dropped.
    let held = agent.run(&caller(ORG_A), req()).await.expect("the agent export");
    let trace_req = TraceRequest {
        since: at(NOW_SECS - 2 * DAY),
        until: at(NOW_SECS - 3600),
        filters: paigasus_gateway::application::decision_export::parse_filters(None, None).unwrap(),
    };
    let err = trace.run(&caller(ORG_A), trace_req).await.expect_err("the org slot is taken by the agent export");
    assert!(matches!(err, GatewayError::RateLimited { .. }), "got {err:?}");
    drop(held);
    assert_eq!(trace.in_flight(), 0);
}

#[tokio::test]
async fn since_in_the_future_is_refused() {
    let source = FakeSource::new(Vec::new());
    let (svc, iam) = service(&source);
    let mut r = req();
    r.since = at(NOW_SECS + 10);
    assert_eq!(refusal(svc.run(&caller(ORG_A), r).await.unwrap_err()), RangeRefusal::SinceInFuture);
    assert!(iam.calls.lock().unwrap().is_empty(), "no audit row for a refused input");
    assert!(source.queries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_span_over_the_maximum_is_refused() {
    let source = FakeSource::new(Vec::new());
    let (svc, iam) = service(&source);
    let mut r = req();
    r.since = at(NOW_SECS - 31 * DAY);
    r.until = at(NOW_SECS);
    assert_eq!(refusal(svc.run(&caller(ORG_A), r).await.unwrap_err()), RangeRefusal::SpanTooLong { max_days: 30 });
    assert!(iam.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_summary_lists_a_sequence_gap() {
    // Instance 9 has sequences 1, 2 and 5: 3 and 4 are missing. Instance 8 has none missing.
    let evs: Vec<Exported> = [(1, 9, 1), (2, 9, 2), (3, 9, 5), (4, 8, 1)]
        .iter()
        .map(|&(id, inst, seq)| exported(&event(ORG_A, NOW_SECS - DAY + id, id as u128, inst, seq)))
        .collect();
    let source = FakeSource::new(evs);
    let (svc, _) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.unwrap()).await;
    assert_eq!(out.len(), 5);
    let summary: serde_json::Value = serde_json::from_str(out.last().unwrap()).unwrap();
    assert_eq!(
        summary,
        serde_json::json!({"summary": {"count": 4, "gaps": [{"instance_id": Uuid::from_u128(9).to_string(), "missing": 2, "listed": [3, 4]}], "truncated": false, "skipped": 0}})
    );
}

#[tokio::test]
async fn the_principal_and_agent_filters_apply() {
    let mut e1 = event(ORG_A, NOW_SECS - DAY, 1, 9, 1);
    let mut e2 = event(ORG_A, NOW_SECS - DAY + 1, 2, 9, 2);
    let mut e3 = event(ORG_A, NOW_SECS - DAY + 2, 3, 9, 3);
    e1.principal_prn = USER_1.into();
    e1.agent_prn = AGENT_1.into();
    e2.principal_prn = USER_2.into();
    e2.agent_prn = AGENT_1.into();
    e3.principal_prn = USER_1.into();
    e3.agent_prn = AGENT_2.into();
    let source = FakeSource::new(vec![exported(&e1), exported(&e2), exported(&e3)]);
    let (svc, iam) = service(&source);
    let ids = |out: &[String]| -> Vec<String> {
        out[..out.len() - 1]
            .iter()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["decision_id"].as_str().unwrap().to_owned())
            .collect()
    };
    let id = |n: u128| Uuid::from_u128(n).to_string();

    let mut r = req();
    r.principal = Some(USER_1.into());
    let out = lines(svc.run(&caller(ORG_A), r).await.unwrap()).await;
    assert_eq!(ids(&out), vec![id(1), id(3)]);

    let mut r = req();
    r.agent = Some(AGENT_1.into());
    let out = lines(svc.run(&caller(ORG_A), r).await.unwrap()).await;
    assert_eq!(ids(&out), vec![id(1), id(2)]);

    let mut r = req();
    r.principal = Some(USER_1.into());
    r.agent = Some(AGENT_2.into());
    let out = lines(svc.run(&caller(ORG_A), r).await.unwrap()).await;
    assert_eq!(ids(&out), vec![id(3)]);
    let summary: serde_json::Value = serde_json::from_str(out.last().unwrap()).unwrap();
    assert_eq!(summary["summary"]["count"], 1);
    // The audit detail names the filters.
    let calls = iam.calls.lock().unwrap();
    assert_eq!(calls[2].2.get("agent").map(String::as_str), Some(AGENT_2));
    assert_eq!(calls[2].2.get("principal").map(String::as_str), Some(USER_1));
    assert_eq!(calls[2].2.get("records").map(String::as_str), Some("agent"));
}

#[tokio::test]
async fn the_json_line_shape_of_a_sparse_and_a_full_record_is_pinned() {
    let mut sparse = event(ORG_A, NOW_SECS - DAY, 1, 9, 1);
    // SMA-793 sweep: the export names a failed screen.
    sparse.screen.as_mut().expect("the helper sets a screen").state = pb::AgentScreenState::Failed as i32;
    let mut full = event(ORG_A, NOW_SECS - DAY + 1, 2, 9, 2);
    full.tool_truncated = true;
    full.tool_risk = pb::AgentToolRisk::ExternalWrite as i32;
    full.decision = pb::AgentDecision::Deny as i32;
    full.basis = pb::AgentDecisionBasis::Failure as i32;
    full.invoke = Some(pb::AgentActionResult {
        permitted: false,
        determining: vec!["policy0".into()],
        truncated: true,
        errored_forbids: vec!["forbid0".into()],
    });
    full.unattended = Some(pb::AgentActionResult {
        permitted: true,
        determining: vec![],
        truncated: false,
        errored_forbids: vec![],
    });
    full.screen = Some(pb::AgentScreen {
        state: pb::AgentScreenState::On as i32,
        findings: vec![pb::Finding {
            kind: "secret".into(),
            severity: pb::FindingSeverity::High as i32,
            detector: "d1".into(),
            detector_version: "v2".into(),
        }],
        truncated: true,
    });
    full.arguments = Some(pb::ArgumentDigest {
        hmac_sha256: Bytes::from(vec![0xab; 32]),
        key_id: "k1".into(),
    });
    full.reason_code = "decision_path_failed".into();
    let source = FakeSource::new(vec![exported(&sparse), exported(&full)]);
    let (svc, _) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.unwrap()).await;
    let (i1, i2) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let inst = Uuid::from_u128(9);
    let org = ORG_A;
    let t1 = time::OffsetDateTime::from_unix_timestamp(i64::try_from(NOW_SECS - DAY).unwrap()).unwrap();
    let ts = |t: time::OffsetDateTime| t.format(&time::format_description::well_known::Rfc3339).unwrap();
    let t2 = t1 + time::Duration::seconds(1);
    let sparse_line = format!(
        r#"{{"decision_id":"{i1}","decided_at":"{}","instance_id":"{inst}","sequence":1,"org":"{org}","principal_prn":"{USER_1}","agent_prn":"{AGENT_1}","run_id":"run-1","thread_id":"thread-1","turn":1,"call_index":0,"tool":"get_weather","tool_truncated":false,"tool_risk":null,"decision":"allow","basis":"policy","invoke":null,"unattended":null,"screen":{{"state":"failed","findings":[],"truncated":false}},"arguments":null,"reason_code":""}}"#,
        ts(t1)
    );
    let digest = "ab".repeat(32);
    let full_line = format!(
        r#"{{"decision_id":"{i2}","decided_at":"{}","instance_id":"{inst}","sequence":2,"org":"{org}","principal_prn":"{USER_1}","agent_prn":"{AGENT_1}","run_id":"run-1","thread_id":"thread-1","turn":1,"call_index":0,"tool":"get_weather","tool_truncated":true,"tool_risk":"external_write","decision":"deny","basis":"failure","invoke":{{"permitted":false,"determining":["policy0"],"errored_forbids":["forbid0"],"truncated":true}},"unattended":{{"permitted":true,"determining":[],"errored_forbids":[],"truncated":false}},"screen":{{"state":"on","findings":[{{"kind":"secret","severity":"high","detector":"d1","detector_version":"v2"}}],"truncated":true}},"arguments":{{"hmac_sha256":"{digest}","key_id":"k1"}},"reason_code":"decision_path_failed"}}"#,
        ts(t2)
    );
    assert_eq!(out[0], sparse_line);
    assert_eq!(out[1], full_line);
    assert_eq!(out[2], r#"{"summary":{"count":2,"gaps":[],"truncated":false,"skipped":0}}"#);
}

#[tokio::test]
async fn a_bad_message_is_counted_and_does_not_stop_the_export() {
    let mut bad_enum = event(ORG_A, NOW_SECS - DAY + 1, 2, 9, 2);
    bad_enum.decision = 0;
    let source = FakeSource::new(vec![
        exported(&event(ORG_A, NOW_SECS - DAY, 1, 9, 1)),
        Exported {
            stored_at: now(),
            bytes: Bytes::from_static(b"\xff\xff not a protobuf message"),
        },
        exported(&bad_enum),
        exported(&event(ORG_A, NOW_SECS - DAY + 2, 3, 9, 3)),
    ]);
    let (svc, _) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.unwrap()).await;
    assert_eq!(out.len(), 3, "two good records and the summary");
    let summary: serde_json::Value = serde_json::from_str(out.last().unwrap()).unwrap();
    assert_eq!(summary["summary"]["count"], 2);
    assert_eq!(summary["summary"]["skipped"], 2, "a bad message is counted, not silent");
}

#[tokio::test]
async fn the_window_and_duplicates_apply_and_truncated_follows_the_read() {
    let mut source = FakeSource::new(vec![
        exported(&event(ORG_A, NOW_SECS - 5 * DAY, 1, 9, 1)), // before since
        exported(&event(ORG_A, NOW_SECS - DAY, 2, 9, 2)),
        exported(&event(ORG_A, NOW_SECS - DAY, 2, 9, 2)), // duplicate
        exported(&event(ORG_A, NOW_SECS - 60, 3, 9, 3)),  // at or after until
    ]);
    Arc::get_mut(&mut source).unwrap().stopped_at = Some(at(NOW_SECS));
    let (svc, _) = service(&source);
    let out = lines(svc.run(&caller(ORG_A), req()).await.unwrap()).await;
    assert_eq!(out.len(), 2);
    let summary: serde_json::Value = serde_json::from_str(&out[1]).unwrap();
    assert_eq!(summary["summary"]["count"], 1);
    assert_eq!(summary["summary"]["truncated"], true);
}
