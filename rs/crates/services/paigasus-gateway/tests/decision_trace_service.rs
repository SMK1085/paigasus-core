// SPDX-License-Identifier: Apache-2.0

//! SMA-802 Task 16: the use case `DecisionTraceExport` with a fake source and a fake IAM. The order of the
//! steps (input, limits, audited authorization, read, export, body) and every error mapping.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use paigasus_gateway::adapters::decision_log::proto::to_event;
use paigasus_gateway::adapters::decision_log::reader::{ReadResult, ReaderError};
use paigasus_gateway::adapters::http::error::{GatewayError, RangeRefusal};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::decision_export::{Exported, TraceQuery, parse_filters};
use paigasus_gateway::application::decision_source::DecisionSource;
use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportBody, ExportCaller, ExportLimits, RECENT_WARNING, TraceRequest};
use paigasus_gateway_core::decision_log::{DecisionRecord, RecordHeader, ReportedCall, build_response};
use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
use paigasus_kernel::CedarUid;
use paigasus_logging::test_support::capture_logs;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use prost::Message;
use tokio::sync::Notify;
use tonic::Status;
use uuid::Uuid;

const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
const NOW_SECS: u64 = 1_800_000_000;
const USER_PRN: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:user/0190a1b2-0000-7000-8000-0000000000c3";
const DAY: u64 = 86_400;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

fn now() -> SystemTime {
    at(NOW_SECS)
}

fn record(org: &str, decided: u64, id: u128) -> DecisionRecord {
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

fn event(org: &str, decided: u64, id: u128) -> Exported {
    Exported {
        stored_at: at(decided + 1),
        bytes: Bytes::from(to_event(&record(org, decided, id)).encode_to_vec()),
    }
}

type ReadFn = Box<dyn Fn() -> Result<ReadResult, ReaderError> + Send + Sync>;

struct FakeSource {
    read: ReadFn,
    calls: AtomicUsize,
    entered: Notify,
    block: AtomicBool,
    forever: Notify,
}

impl FakeSource {
    fn new(read: ReadFn) -> Arc<Self> {
        Arc::new(Self {
            read,
            calls: AtomicUsize::new(0),
            entered: Notify::new(),
            block: AtomicBool::new(false),
            forever: Notify::new(),
        })
    }

    fn events(events: impl Fn() -> Vec<Exported> + Send + Sync + 'static) -> Arc<Self> {
        Self::new(Box::new(move || Ok(ReadResult { events: events(), stopped_at: None })))
    }
}

#[async_trait]
impl DecisionSource for FakeSource {
    async fn read(&self, _query: &TraceQuery) -> Result<ReadResult, ReaderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.block.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.forever.notified().await;
        }
        (self.read)()
    }
}

type Answer = Box<dyn Fn() -> Result<bool, IamError> + Send + Sync>;

type AuditCall = (String, String, String, BTreeMap<String, String>);

struct FakeIam {
    answer: Answer,
    calls: Mutex<Vec<AuditCall>>,
}

impl FakeIam {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn allow() -> Arc<Self> {
        Self::new(Box::new(|| Ok(true)))
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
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

    async fn authorize_audited(&self, _c: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str, detail: &BTreeMap<String, String>) -> Result<bool, IamError> {
        self.calls.lock().unwrap().push((principal_prn.to_owned(), action.to_owned(), resource_prn.to_owned(), detail.clone()));
        (self.answer)()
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

fn service(source: &Arc<FakeSource>, iam: &Arc<FakeIam>, limits: ExportLimits) -> Arc<DecisionTraceExport> {
    let s: Arc<dyn DecisionSource> = source.clone();
    let i: Arc<dyn Iam> = iam.clone();
    Arc::new(DecisionTraceExport::new(s, i, limits, Arc::new(now)))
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

/// A range that ended one hour ago: no recent warning.
fn req() -> TraceRequest {
    TraceRequest {
        since: at(NOW_SECS - 2 * DAY),
        until: at(NOW_SECS - 3600),
        filters: parse_filters(None, None).unwrap(),
    }
}

/// Convert the body the way the route does, read it to the end and drop it.
async fn read_json(body: ExportBody) -> serde_json::Value {
    let bytes = axum::body::to_bytes(axum::body::Body::from(body), usize::MAX).await.expect("the body");
    json(&bytes)
}

fn json(body: &[u8]) -> serde_json::Value {
    serde_json::from_slice(body).expect("a JSON body")
}

fn two_events() -> Vec<Exported> {
    vec![event(ORG, NOW_SECS - DAY, 1), event(ORG, NOW_SECS - DAY + 5, 2)]
}

#[tokio::test]
async fn an_allowed_export_returns_the_trace_json() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    let body = service(&source, &iam, limits()).run(&caller(ORG), req()).await.expect("export");
    let v = read_json(body).await;
    assert_eq!(v["lines"], 2);
    assert_eq!(v["org"], ORG);
    assert!(v["trace"].as_str().unwrap().ends_with('\n'));
    assert_eq!(v["trace"].as_str().unwrap().lines().count(), 2);
    assert!(v["summary"][0].as_str().unwrap().starts_with("exported 2 decisions"), "{}", v["summary"]);
    assert!(v["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("Dogwood 1.2")));
    assert!(v["skipped"].is_object());
    assert!(!v["warnings"].as_array().unwrap().iter().any(|w| w == RECENT_WARNING));
}

#[tokio::test]
async fn an_empty_range_is_a_200_with_no_lines() {
    let (source, iam) = (FakeSource::events(Vec::new), FakeIam::allow());
    let v = read_json(service(&source, &iam, limits()).run(&caller(ORG), req()).await.expect("export")).await;
    assert_eq!(v["lines"], 0);
    assert_eq!(v["trace"], "");
}

#[tokio::test]
async fn until_is_clamped_to_now_and_a_recent_until_warns() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    let mut r = req();
    r.until = at(NOW_SECS + 3600);
    let v = read_json(service(&source, &iam, limits()).run(&caller(ORG), r).await.expect("export")).await;
    assert_eq!(v["until"], "2027-01-15T08:00:00Z");
    assert_eq!(v["warnings"][0], RECENT_WARNING);
}

#[tokio::test]
async fn each_input_rule_refuses_without_calling_iam() {
    let (source, iam) = (FakeSource::events(Vec::new), FakeIam::allow());
    let svc = service(&source, &iam, limits());
    let mut cases = Vec::new();
    let mut r = req();
    r.since = at(NOW_SECS + 10);
    cases.push(("future", r, RangeRefusal::SinceInFuture));
    let mut r = req();
    r.since = r.until;
    cases.push(("equal", r, RangeRefusal::SinceNotBeforeUntil));
    let mut r = req();
    r.since = at(NOW_SECS - 31 * DAY);
    r.until = at(NOW_SECS);
    cases.push(("span", r, RangeRefusal::SpanTooLong { max_days: 30 }));
    let mut r = req();
    r.since = at(NOW_SECS - 31 * DAY);
    r.until = at(NOW_SECS - 30 * DAY - 3600);
    cases.push(("retention", r, RangeRefusal::BeforeRetention { retention_days: 30 }));
    for (name, r, want) in cases {
        match svc.run(&caller(ORG), r).await {
            Err(GatewayError::DecisionRangeInvalid { refusal, .. }) => assert_eq!(refusal, want, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
    assert_eq!(iam.count(), 0);
    assert_eq!(source.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_second_export_of_one_org_is_429_and_calls_no_iam() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    source.block.store(true, Ordering::SeqCst);
    let svc = service(&source, &iam, limits());
    let first = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { svc.run(&caller(ORG), req()).await }
    });
    source.entered.notified().await;
    let second = svc.run(&caller(ORG), req()).await;
    assert!(matches!(second, Err(GatewayError::RateLimited { retry_after_secs: 10 })), "{second:?}");
    assert_eq!(iam.count(), 1);
    first.abort();
}

#[tokio::test]
async fn no_free_permit_is_429_with_retry_after_10() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    source.block.store(true, Ordering::SeqCst);
    let svc = service(&source, &iam, ExportLimits { max_concurrent: 1, ..limits() });
    let first = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { svc.run(&caller(ORG), req()).await }
    });
    source.entered.notified().await;
    let second = svc.run(&caller(ORG_B), req()).await;
    assert!(matches!(second, Err(GatewayError::RateLimited { retry_after_secs: 10 })), "{second:?}");
    assert_eq!(iam.count(), 1);
    first.abort();
}

#[tokio::test]
async fn a_dropped_export_releases_the_org_slot_and_the_permit() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    source.block.store(true, Ordering::SeqCst);
    let svc = service(&source, &iam, ExportLimits { max_concurrent: 1, ..limits() });
    let first = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { svc.run(&caller(ORG), req()).await }
    });
    source.entered.notified().await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    source.block.store(false, Ordering::SeqCst);
    let again = svc.run(&caller(ORG), req()).await.expect("the slot and the permit are free");
    assert_eq!(read_json(again).await["lines"], 2);
    // After a finished export the slot is free too.
    assert!(svc.run(&caller(ORG), req()).await.is_ok());
}

#[tokio::test]
async fn a_deny_is_403_and_reads_nothing() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::new(Box::new(|| Ok(false))));
    let svc = service(&source, &iam, ExportLimits { max_concurrent: 1, ..limits() });
    assert!(matches!(svc.run(&caller(ORG), req()).await, Err(GatewayError::AuthzDenied)));
    assert_eq!(source.calls.load(Ordering::SeqCst), 0);
    // The deny released the slot and the permit.
    assert!(matches!(svc.run(&caller(ORG), req()).await, Err(GatewayError::AuthzDenied)));
    assert_eq!(iam.count(), 2);
}

#[tokio::test]
async fn the_detail_holds_the_normalized_range_and_the_filters() {
    let (source, iam) = (FakeSource::events(Vec::new), FakeIam::allow());
    let mut r = req();
    r.since = crate_time("2026-11-01T02:00:00+02:00");
    r.until = crate_time("2026-11-02T00:00:00Z");
    r.filters = parse_filters(Some(USER_PRN), Some("key-1")).unwrap();
    // The clock is later than the range, so no clamp.
    let (s, i): (Arc<dyn DecisionSource>, Arc<dyn Iam>) = (source.clone(), iam.clone());
    let svc = DecisionTraceExport::new(s, i, limits(), Arc::new(|| crate_time("2026-11-05T00:00:00Z")));
    let _ = svc.run(&caller(ORG), r).await.expect("export");
    let calls = iam.calls.lock().unwrap();
    let (principal, action, resource, detail) = &calls[0];
    assert_eq!(principal, "prn:pgs:iam:::user/u");
    assert_eq!(action, "ExportToolDecisions");
    assert_eq!(resource, &format!("prn:pgs:iam:::organization/{ORG}"));
    assert_eq!(detail["since"], "2026-11-01T00:00:00Z");
    assert_eq!(detail["until"], "2026-11-02T00:00:00Z");
    assert_eq!(detail["principal"], USER_PRN);
    assert_eq!(detail["api_key"], "key-1");
}

fn crate_time(text: &str) -> SystemTime {
    paigasus_gateway::application::decision_export::parse_time("t", text).expect("time")
}

#[tokio::test]
async fn iam_unavailable_or_unimplemented_is_503_and_invalid_argument_is_500() {
    let source = FakeSource::events(Vec::new);
    for (status, want_unavailable) in [
        (Status::unavailable("x"), true),
        (Status::unimplemented("x"), true),
        (Status::deadline_exceeded("x"), true),
        (Status::invalid_argument("x"), false),
    ] {
        let message = status.message().to_owned();
        let code = status.code();
        let iam = FakeIam::new(Box::new(move || Err(IamError::Rpc(Status::new(code, message.clone())))));
        let r = service(&source, &iam, limits()).run(&caller(ORG), req()).await;
        if want_unavailable {
            assert!(matches!(r, Err(GatewayError::IamUnavailable)), "{code:?}: {r:?}");
        } else {
            assert!(matches!(r, Err(GatewayError::Internal)), "{code:?}: {r:?}");
        }
    }
    assert_eq!(source.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn too_many_is_413_and_names_max_events() {
    let iam = FakeIam::allow();
    // From the reader.
    let source = FakeSource::new(Box::new(|| Err(ReaderError::TooMany)));
    let r = service(&source, &iam, limits()).run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::DecisionExportTooLarge { max_events: 1000 })), "{r:?}");
    // From the export.
    let source = FakeSource::events(two_events);
    let r = service(&source, &iam, ExportLimits { max_events: 1, ..limits() }).run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::DecisionExportTooLarge { max_events: 1 })), "{r:?}");
}

#[tokio::test]
async fn wrong_org_is_500_and_logs_both_orgs() {
    let (logs, _guard) = capture_logs();
    let source = FakeSource::events(|| vec![event(ORG_B, NOW_SECS - DAY, 1)]);
    let r = service(&source, &FakeIam::allow(), limits()).run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::Internal)), "{r:?}");
    let text = logs.text();
    let line = text.lines().find(|l| l.contains("ERROR")).expect("an error line");
    assert!(line.contains(ORG) && line.contains(ORG_B), "{line}");
}

#[tokio::test(start_paused = true)]
async fn a_nats_error_or_the_timeout_is_503_with_no_partial_trace() {
    let iam = FakeIam::allow();
    let source = FakeSource::new(Box::new(|| Err(ReaderError::Nats("x".into()))));
    let r = service(&source, &iam, limits()).run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::DecisionExportUnavailable)), "{r:?}");

    let source = FakeSource::events(two_events);
    source.block.store(true, Ordering::SeqCst);
    let svc = service(
        &source,
        &iam,
        ExportLimits {
            timeout: Duration::from_secs(5),
            ..limits()
        },
    );
    let r = svc.run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::DecisionExportUnavailable)), "{r:?}");
    // The timeout dropped the read, so the slot is free.
    source.block.store(false, Ordering::SeqCst);
    assert!(svc.run(&caller(ORG), req()).await.is_ok());
}

#[tokio::test]
async fn consumer_limit_is_429() {
    let source = FakeSource::new(Box::new(|| Err(ReaderError::ConsumerLimit)));
    let r = service(&source, &FakeIam::allow(), limits()).run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::RateLimited { retry_after_secs: 10 })), "{r:?}");
}

#[tokio::test]
async fn the_log_line_holds_no_trace_content() {
    let (logs, _guard) = capture_logs();
    let source = FakeSource::events(two_events);
    let body = service(&source, &FakeIam::allow(), limits()).run(&caller(ORG), req()).await.expect("export");
    let trace = read_json(body).await["trace"].as_str().unwrap().to_owned();
    let text = logs.text();
    let info = text.lines().find(|l| l.contains("decision trace export finished")).expect("the info line");
    assert!(info.contains(ORG) && info.contains("lines=2"), "{info}");
    for line in trace.lines() {
        assert!(!text.contains(line), "a trace line is in the log");
    }
    assert!(!text.contains("Get_Weather"));
}

#[tokio::test]
async fn a_timeout_in_the_cpu_stage_keeps_the_slot_until_the_closure_ends() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let entered_tx = Mutex::new(entered_tx);
    let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = entered_tx.lock().unwrap().send(());
        let _ = release_rx.lock().unwrap().recv();
    });
    let (s, i): (Arc<dyn DecisionSource>, Arc<dyn Iam>) = (source.clone(), iam.clone());
    let svc = Arc::new(
        DecisionTraceExport::new(
            s,
            i,
            ExportLimits {
                timeout: Duration::from_millis(200),
                max_concurrent: 1,
                ..limits()
            },
            Arc::new(now),
        )
        .with_cpu_hook(hook),
    );
    let started = std::time::Instant::now();
    let r = svc.run(&caller(ORG), req()).await;
    assert!(matches!(r, Err(GatewayError::DecisionExportUnavailable)), "{:?}", r.err());
    assert!(started.elapsed() < Duration::from_secs(5), "the 503 does not wait for the closure");
    entered_rx.recv_timeout(Duration::from_secs(5)).expect("the CPU stage started before the export deadline");
    // The closure still runs: the org slot and the permit are held.
    assert_eq!(svc.in_flight(), 1);
    assert!(matches!(svc.run(&caller(ORG), req()).await, Err(GatewayError::RateLimited { retry_after_secs: 10 })));
    assert!(matches!(svc.run(&caller(ORG_B), req()).await, Err(GatewayError::RateLimited { retry_after_secs: 10 })));
    release_tx.send(()).unwrap();
    // Free after the closure ends (it ends on its own thread: poll briefly).
    for _ in 0..200 {
        if svc.in_flight() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(svc.in_flight(), 0, "the slot is free after the closure ended");
}

#[tokio::test]
async fn the_body_owns_the_slot_until_it_is_read_to_the_end_and_dropped() {
    use http_body_util_free::poll_frame;
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    let svc = service(&source, &iam, ExportLimits { max_concurrent: 1, ..limits() });
    let body = svc.run(&caller(ORG), req()).await.expect("export");
    assert!(!body.is_empty());
    assert_eq!(svc.in_flight(), 1);
    // The converted body is alive and not read: the slot is held.
    let mut stream = axum::body::Body::from(body).into_data_stream();
    assert!(matches!(svc.run(&caller(ORG), req()).await, Err(GatewayError::RateLimited { retry_after_secs: 10 })));
    assert!(matches!(svc.run(&caller(ORG_B), req()).await, Err(GatewayError::RateLimited { retry_after_secs: 10 })));
    // One chunk read, the stream not at its end: still held.
    let first = poll_frame(&mut stream).await.expect("a chunk");
    assert!(!first.is_empty());
    assert_eq!(svc.in_flight(), 1);
    // The end of the stream releases the slot; the body itself is still alive.
    assert!(poll_frame(&mut stream).await.is_none());
    drop(stream);
    assert_eq!(svc.in_flight(), 0);
    assert!(svc.run(&caller(ORG), req()).await.is_ok());
}

#[tokio::test]
async fn a_dropped_converted_body_releases_the_slot() {
    let (source, iam) = (FakeSource::events(two_events), FakeIam::allow());
    let svc = service(&source, &iam, limits());
    let body: axum::body::Body = svc.run(&caller(ORG), req()).await.expect("export").into();
    assert_eq!(svc.in_flight(), 1);
    drop(body);
    assert_eq!(svc.in_flight(), 0);
}

mod http_body_util_free {
    use futures::StreamExt;

    pub async fn poll_frame<S: futures::Stream<Item = Result<bytes::Bytes, axum::Error>> + Unpin>(s: &mut S) -> Option<bytes::Bytes> {
        s.next().await.map(|r| r.expect("chunk"))
    }
}

/// An IAM fake whose `authorize_audited` never returns while `hang` is set.
struct HangingIam {
    hang: AtomicBool,
}

#[async_trait]
impl Iam for HangingIam {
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
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(true)
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_iam_call_ends_at_the_export_deadline_and_frees_the_slot() {
    let source = FakeSource::events(two_events);
    let iam = Arc::new(HangingIam { hang: AtomicBool::new(true) });
    let (s, i): (Arc<dyn DecisionSource>, Arc<dyn Iam>) = (source.clone(), iam.clone());
    let svc = Arc::new(DecisionTraceExport::new(
        s,
        i,
        ExportLimits {
            max_concurrent: 1,
            timeout: Duration::from_secs(5),
            ..limits()
        },
        Arc::new(now),
    ));

    let started = tokio::time::Instant::now();
    // The outer limit makes a missing deadline fail the test at 6 s, not hang it.
    let r = tokio::time::timeout(Duration::from_secs(6), svc.run(&caller(ORG), req()))
        .await
        .expect("the export ends at its own deadline");
    assert!(matches!(r, Err(GatewayError::DecisionExportUnavailable)), "{r:?}");
    assert_eq!(started.elapsed(), Duration::from_secs(5), "the IAM call ends at the export deadline");
    assert_eq!(source.calls.load(Ordering::SeqCst), 0, "a timed-out authorization reads nothing");

    // The timeout dropped the slot and the permit, so a second export of the org starts.
    iam.hang.store(false, Ordering::SeqCst);
    let again = svc.run(&caller(ORG), req()).await.expect("the slot and the permit are free");
    assert_eq!(read_json(again).await["lines"], 2);
}
