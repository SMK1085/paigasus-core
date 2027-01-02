// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::DateTime;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use tonic::Code;
use tonic_types::StatusExt;
use uuid::Uuid;

use super::*;
use crate::adapters::grpc::connections::ConnectionInfo;
use crate::adapters::iam::client::CredentialSummary;
use crate::adapters::iam::{CallerCredential, DpopContext, IamError, IamHealth, NodeKind, StoredNode};
use crate::application::usage_read::limits::{CALL_LIMIT, IAM_LIMIT, MAX_AUTHENTICATIONS_PER_PEER, MAX_CALLS, MAX_CALLS_PER_PRINCIPAL, READ_LIMIT, STORE_READS_PER_PRINCIPAL};
use crate::domain::usage::{UsageKind, UsageOutcome, UsageSource};
use crate::domain::usage_cost::CostStatus;
use crate::domain::usage_read::*;

const ORG: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00a1);
const SINCE: i64 = 1_795_996_800;

fn org_prn() -> String {
    UsageScope::Organization { org: ORG }.prn()
}

fn person() -> String {
    "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000e5".to_owned()
}

fn second_person() -> String {
    "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000f6".to_owned()
}

/// What IAM allows. Each token is a person.
#[derive(Default)]
struct FakeIam {
    read_usage: bool,
    read_own: bool,
    /// The authentication does not answer.
    hang: bool,
    /// Each call of IAM takes this time.
    delay: Duration,
    /// The node read takes this time more.
    node_delay: Duration,
    calls: AtomicUsize,
    /// The calls of each method of IAM.
    any_calls: AtomicUsize,
    /// The authentications of a token that starts with `bad` which wait now.
    pending: Arc<AtomicUsize>,
}

/// Counts one waiting authentication until the drop.
struct Waiting(Arc<AtomicUsize>);

impl Waiting {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("no readiness here")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.any_calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        if token.starts_with("bad") {
            let _waiting = Waiting::new(&self.pending);
            std::future::pending::<()>().await;
        }
        if self.hang {
            std::future::pending::<()>().await;
        }
        Ok(IntrospectApiKeyResponse::default())
    }
    async fn introspect_token(&self, token: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        self.any_calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok(IntrospectResponse {
            principal_prn: if token == "second" { second_person() } else { person() },
            status: "active".to_owned(),
            ..Default::default()
        })
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, action: &str, _: &str) -> Result<bool, IamError> {
        self.any_calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok(match action {
            "ReadUsage" => self.read_usage,
            _ => self.read_own,
        })
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("a usage read writes no audit row")
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<CredentialSummary>, IamError> {
        unreachable!("no vendor key here")
    }
}

#[async_trait]
impl TenancyNodes for FakeIam {
    async fn stored_node(&self, _: &CallerCredential, _: NodeKind, prn: &str) -> Result<StoredNode, IamError> {
        self.any_calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay + self.node_delay).await;
        Ok(StoredNode {
            prn: prn.to_owned(),
            org_prn: org_prn(),
        })
    }
}

/// A reader that records each view and gives fixed answers.
#[derive(Default)]
struct FakeReader {
    views: Mutex<Vec<UsageView>>,
    records: Mutex<Vec<RecordsQuery>>,
    error: Option<UsageReadError>,
    hang: bool,
    /// An own view of this principal waits in the reader.
    hang_for: Option<String>,
    /// Each read takes this time.
    delay: Duration,
}

impl FakeReader {
    async fn seen(&self, view: &UsageView) -> Result<(), UsageReadError> {
        self.views.lock().unwrap().push(view.clone());
        tokio::time::sleep(self.delay).await;
        if self.hang || self.hang_for.as_deref().is_some_and(|p| view.own_principal() == Some(p)) {
            std::future::pending::<()>().await;
        }
        self.error.map_or(Ok(()), Err)
    }
}

fn totals(base: i64) -> Totals {
    Totals {
        requests: base,
        succeeded: base + 1,
        upstream_errors: base + 2,
        gateway_errors: base + 3,
        cancelled: base + 4,
        refused: base + 5,
        input_tokens: base + 6,
        output_tokens: base + 7,
        cache_read_tokens: base + 8,
        cache_write_tokens: base + 9,
        cost_usd: Some(format!("{base}.5")),
        estimated_cost_usd: Some(format!("{base}.25")),
        priced_requests: base + 10,
        no_price_requests: base + 11,
        estimated_requests: base + 12,
    }
}

fn pb_totals(base: i64) -> pb::UsageTotals {
    pb::UsageTotals {
        requests: base,
        succeeded: base + 1,
        upstream_errors: base + 2,
        gateway_errors: base + 3,
        cancelled: base + 4,
        refused: base + 5,
        input_tokens: base + 6,
        output_tokens: base + 7,
        cache_read_tokens: base + 8,
        cache_write_tokens: base + 9,
        cost_usd: Some(format!("{base}.5")),
        estimated_cost_usd: Some(format!("{base}.25")),
        priced_requests: base + 10,
        no_price_requests: base + 11,
        estimated_requests: base + 12,
    }
}

fn at(seconds: i64) -> Option<prost_types::Timestamp> {
    Some(prost_types::Timestamp { seconds, nanos: 0 })
}

fn time(seconds: i64) -> DateTime<chrono::Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap()
}

fn record() -> StoredRecord {
    let id = |n: u128| Uuid::from_u128(n);
    StoredRecord {
        id: id(1),
        occurred_at: time(SINCE),
        kind: UsageKind::Judge,
        parent_id: Some(id(2)),
        org_id: ORG,
        team_id: Some(id(3)),
        project_id: Some(id(4)),
        principal_prn: Some("principal".to_owned()),
        api_key_id: Some(id(5)),
        endpoint: "endpoint".to_owned(),
        stream: true,
        model_name: "model-name".to_owned(),
        model_id: Some(id(6)),
        model_credential_id: Some(id(7)),
        credential_generation: Some(8),
        provider: Some("provider".to_owned()),
        vendor_model: Some("vendor-model".to_owned()),
        outcome: UsageOutcome::UpstreamError,
        http_status: Some(503),
        error_code: Some("error-code".to_owned()),
        usage_source: UsageSource::Estimated,
        usage_asked: true,
        input_tokens: Some(11),
        output_tokens: Some(12),
        cache_read_tokens: Some(13),
        cache_write_tokens: Some(14),
        price_input: Some("1.1".to_owned()),
        price_output: Some("1.2".to_owned()),
        price_cache_read: Some("1.3".to_owned()),
        price_cache_write: Some("1.4".to_owned()),
        cost_usd: Some("1.5".to_owned()),
        cost_status: CostStatus::NoPrice,
        duration_ms: 15,
        first_byte_ms: Some(16),
        request_id: Some(id(9)),
        correlation_id: Some(id(10)),
        team_name: Some("team-name".to_owned()),
        project_name: Some("project-name".to_owned()),
        principal_name: Some("principal-name".to_owned()),
        key_prefix: Some("key-prefix".to_owned()),
    }
}

#[async_trait]
impl UsageReader for FakeReader {
    async fn report(&self, view: &UsageView, query: &ReportQuery) -> Result<UsageReport, UsageReadError> {
        self.seen(view).await?;
        Ok(UsageReport {
            included_kinds: &UsageKind::ALL,
            bucket: Bucket::Day,
            totals: totals(100),
            series: vec![Point {
                start: time(SINCE),
                totals: totals(200),
            }],
            breakdowns: query
                .breakdowns
                .iter()
                .map(|dimension| Breakdown {
                    dimension: *dimension,
                    rows: vec![BreakdownRow {
                        id: "row-id".to_owned(),
                        name: "row-name".to_owned(),
                        key_prefix: "row-prefix".to_owned(),
                        totals: totals(300),
                    }],
                    other: Some(totals(400)),
                })
                .collect(),
            // The fake gives both numbers also for an own view: the service must drop them.
            losses: Losses {
                some_missing: true,
                records: Some(21),
            },
            excluded_system_requests: Some(22),
        })
    }

    async fn facets(&self, view: &UsageView, _: &FacetsQuery) -> Result<Facets, UsageReadError> {
        self.seen(view).await?;
        let facet = |name: &str| {
            vec![Facet {
                id: format!("{name}-id"),
                name: format!("{name}-name"),
                key_prefix: format!("{name}-prefix"),
            }]
        };
        Ok(Facets {
            included_kinds: &[UsageKind::Model],
            models: facet("model"),
            api_keys: facet("key"),
            teams: facet("team"),
            projects: facet("project"),
        })
    }

    async fn records(&self, view: &UsageView, query: &RecordsQuery) -> Result<RecordPage, UsageReadError> {
        self.records.lock().unwrap().push(query.clone());
        self.seen(view).await?;
        Ok(RecordPage {
            included_kinds: &[UsageKind::Judge],
            records: vec![record()],
            next: Some(RecordKey {
                occurred_at: time(SINCE),
                id: Uuid::from_u128(1),
            }),
            losses: Losses {
                some_missing: true,
                records: Some(21),
            },
        })
    }

    async fn record(&self, view: &UsageView, id: Uuid) -> Result<Option<StoredRecord>, UsageReadError> {
        self.seen(view).await?;
        Ok((id == Uuid::from_u128(1)).then(record))
    }
}

struct Service {
    grpc: UsageGrpc,
    iam: Arc<FakeIam>,
    reader: Arc<FakeReader>,
}

fn service_with(iam: FakeIam, reader: FakeReader) -> Service {
    let (iam, reader) = (Arc::new(iam), Arc::new(reader));
    let grpc = UsageGrpc::new(iam.clone(), iam.clone(), reader.clone(), ReadLimits::default());
    Service { grpc, iam, reader }
}

fn service() -> Service {
    service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        FakeReader::default(),
    )
}

fn own_service() -> Service {
    service_with(FakeIam { read_own: true, ..FakeIam::default() }, FakeReader::default())
}

/// A service that allows each read, and answers it after `read_time`.
pub(crate) fn service_for_listener(read_time: Duration) -> UsageGrpc {
    service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        FakeReader {
            delay: read_time,
            ..FakeReader::default()
        },
    )
    .grpc
}

pub(crate) fn request<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", "Bearer the-token".parse().unwrap());
    request
}

pub(crate) fn report_request() -> pb::GetUsageReportRequest {
    pb::GetUsageReportRequest {
        scope_prn: org_prn(),
        since: at(SINCE),
        until: at(SINCE + 86_400),
        breakdowns: vec![1, 2, 3, 4, 5],
        ..Default::default()
    }
}

fn facets_request() -> pb::ListUsageFacetsRequest {
    pb::ListUsageFacetsRequest {
        scope_prn: org_prn(),
        since: at(SINCE),
        until: at(SINCE + 86_400),
        calls: 0,
    }
}

fn records_request() -> pb::ListUsageRecordsRequest {
    pb::ListUsageRecordsRequest {
        scope_prn: org_prn(),
        since: at(SINCE),
        until: at(SINCE + 86_400),
        ..Default::default()
    }
}

fn record_request(id: &str) -> pb::GetUsageRecordRequest {
    pb::GetUsageRecordRequest {
        scope_prn: org_prn(),
        id: id.to_owned(),
    }
}

/// The status of each of the four calls, or `Ok`.
async fn all_calls(grpc: &UsageGrpc) -> [Result<(), Status>; 4] {
    [
        grpc.get_usage_report(request(report_request())).await.map(drop),
        grpc.list_usage_facets(request(facets_request())).await.map(drop),
        grpc.list_usage_records(request(records_request())).await.map(drop),
        grpc.get_usage_record(request(record_request(&Uuid::from_u128(1).to_string()))).await.map(drop),
    ]
}

fn reason(status: &Status) -> String {
    status.get_details_error_info().expect("an ErrorInfo").reason
}

#[tokio::test]
async fn the_view_of_iam_reaches_the_reader() {
    for (service, visibility) in [(service(), Visibility::Scope), (own_service(), Visibility::Own)] {
        for answer in all_calls(&service.grpc).await {
            answer.expect("an answer");
        }
        let views = service.reader.views.lock().unwrap();
        assert_eq!(views.len(), 4);
        for view in views.iter() {
            assert_eq!((view.visibility(), view.scope().prn()), (visibility, org_prn()));
            assert_eq!(view.own_principal().map(str::to_owned), (visibility == Visibility::Own).then(person));
        }
    }
}

#[tokio::test]
async fn a_denied_call_does_not_reach_the_reader() {
    let service = service_with(FakeIam::default(), FakeReader::default());
    for answer in all_calls(&service.grpc).await {
        let status = answer.expect_err("a denial");
        assert_eq!((status.code(), reason(&status).as_str()), (Code::PermissionDenied, "insufficient-permissions"));
    }
    assert!(service.reader.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_call_with_no_credential_asks_nothing() {
    let service = service();
    let status = service.grpc.get_usage_report(Request::new(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unauthenticated, "missing-authorization"));
    assert_eq!(service.iam.calls.load(Ordering::SeqCst), 0);
    assert!(service.reader.views.lock().unwrap().is_empty());
}

/// The status of both export calls, with or with no credential.
async fn export_calls(grpc: &UsageGrpc, credential: bool) -> [Status; 2] {
    fn wrap<T>(credential: bool, message: T) -> Request<T> {
        if credential { request(message) } else { Request::new(message) }
    }
    [
        grpc.get_usage_export_status(wrap(credential, pb::GetUsageExportStatusRequest { org_prn: org_prn() }))
            .await
            .expect_err("the call is off"),
        grpc.test_usage_export(wrap(credential, pb::TestUsageExportRequest { org_prn: org_prn() }))
            .await
            .expect_err("the call is off"),
    ]
}

#[tokio::test]
async fn the_export_calls_are_off() {
    for credential in [false, true] {
        let service = service();
        for status in export_calls(&service.grpc, credential).await {
            assert_eq!(status.code(), Code::Unimplemented, "{status:?}");
            let info = status.get_details_error_info().expect("an ErrorInfo");
            assert_eq!((info.reason.as_str(), info.domain.as_str()), ("capability-disabled", "gateway.paigasus.io"));
            assert_eq!(info.metadata["capability"], "gateway.usage.export");
            assert_eq!(info.metadata["retryable"], "false");
        }
        assert_eq!(service.iam.any_calls.load(Ordering::SeqCst), 0, "no call of IAM");
        assert!(service.reader.views.lock().unwrap().is_empty(), "no read");
    }
    // The control: a read is counted.
    let control = service();
    control.grpc.get_usage_report(request(report_request())).await.expect("a read");
    assert!(control.iam.any_calls.load(Ordering::SeqCst) > 0);
}

/// `result_label` maps UNIMPLEMENTED to `error`, and an alert counts `error`.
#[test]
fn the_export_calls_write_no_read_sample() {
    let (series, _logs) = recorded(true, async {
        let service = service();
        export_calls(&service.grpc, false).await;
        export_calls(&service.grpc, true).await;
    });
    assert_eq!(counted(&series, "gateway_usage_reads_total"), Vec::<(String, u64)>::new(), "{series:?}");
    assert_eq!(durations(&series), 0);
}

fn with_token<T>(token: &str, message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
}

/// `request`, as from the connection of the peer `10.0.0.<n>`.
fn from_peer<T>(n: u8, mut request: Request<T>) -> Request<T> {
    let address = std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, n));
    request.extensions_mut().insert(ConnectionInfo::new(Some(address)));
    request
}

/// A client with no valid credential must not use the places of another client.
#[tokio::test]
async fn a_flood_of_bad_tokens_does_not_stop_a_valid_read() {
    let service = service();
    let grpc = Arc::new(service.grpc);
    let flood: Vec<_> = (0..64)
        .map(|n| {
            let grpc = grpc.clone();
            tokio::spawn(async move { grpc.get_usage_report(from_peer(1, with_token(&format!("bad-{n}"), report_request()))).await.map(drop) })
        })
        .collect();
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
    }
    // IAM has at most the calls of one peer. Each other call of that peer is refused.
    assert_eq!(service.iam.pending.load(Ordering::SeqCst), MAX_AUTHENTICATIONS_PER_PEER);
    let refused = flood.iter().filter(|task| task.is_finished()).count();
    assert_eq!(refused, 64 - MAX_AUTHENTICATIONS_PER_PEER);
    // The flood holds no place of a read.
    let places: Vec<_> = (0..MAX_CALLS).map(|_| grpc.limits.enter().expect("each place of a read is free")).collect();
    drop(places);
    // A call with no credential asks nothing.
    let status = grpc.get_usage_report(from_peer(1, Request::new(report_request()))).await.unwrap_err();
    assert_eq!(status.code(), Code::Unauthenticated);
    let read = tokio::time::timeout(Duration::from_secs(1), grpc.get_usage_report(from_peer(2, request(report_request())))).await;
    assert!(matches!(&read, Ok(Ok(_))), "{:?}", read.map(|r| r.map(drop)));
    assert_eq!(service.reader.views.lock().unwrap().len(), 1);
    // The other peer ended no authentication of the flood.
    assert_eq!(service.iam.pending.load(Ordering::SeqCst), MAX_AUTHENTICATIONS_PER_PEER);
    for task in flood {
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn one_caller_with_many_calls_does_not_stop_a_second_caller() {
    let service = service_with(
        FakeIam { read_own: true, ..FakeIam::default() },
        FakeReader {
            hang_for: Some(person()),
            ..FakeReader::default()
        },
    );
    let grpc = Arc::new(service.grpc);
    let held = waiting_calls(&grpc, &service.reader, STORE_READS_PER_PRINCIPAL).await;
    let more: Vec<_> = (0..60)
        .map(|_| {
            let grpc = grpc.clone();
            tokio::spawn(async move { grpc.get_usage_report(request(report_request())).await.map(drop) })
        })
        .collect();
    for task in more {
        let answer = tokio::time::timeout(Duration::from_secs(5), task).await.expect("refused at once");
        assert_eq!(answer.unwrap().unwrap_err().code(), Code::ResourceExhausted);
    }
    grpc.get_usage_report(with_token("second", report_request())).await.expect("the second caller reads");
    for task in held {
        task.abort();
        let _ = task.await;
    }
}

/// A continuous flood must not end the authentication of another call.
#[tokio::test]
async fn a_new_call_ends_no_running_authentication() {
    let service = service();
    let grpc = Arc::new(service.grpc);
    let mut held = Vec::new();
    let bad = |n: usize| {
        let grpc = grpc.clone();
        tokio::spawn(async move { grpc.get_usage_report(with_token(&format!("bad-{n}"), report_request())).await.map(drop) })
    };
    // Fill the authentication bound.
    for n in 0..256 {
        let task = bad(n);
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        if task.is_finished() {
            let status = task.await.unwrap().unwrap_err();
            assert_eq!((status.code(), reason(&status).as_str()), (Code::ResourceExhausted, "rate-limited"));
            assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "true");
            break;
        }
        held.push(task);
    }
    assert!(!held.is_empty() && held.len() < 256);
    assert!(held.iter().all(|task| !task.is_finished()), "a running authentication was ended");
    for task in held {
        task.abort();
        let _ = task.await;
    }
}

/// The store has few connections. One caller with slow reads must leave one for another caller.
#[tokio::test(start_paused = true)]
async fn one_caller_with_slow_reads_leaves_a_store_read_for_a_second_caller() {
    let service = service_with(
        FakeIam { read_own: true, ..FakeIam::default() },
        FakeReader {
            hang_for: Some(person()),
            ..FakeReader::default()
        },
    );
    let grpc = Arc::new(service.grpc);
    let tasks: Vec<_> = (0..4)
        .map(|_| {
            let grpc = grpc.clone();
            tokio::spawn(async move { grpc.get_usage_report(request(report_request())).await.map(drop) })
        })
        .collect();
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
    }
    assert_eq!(service.reader.views.lock().unwrap().len(), 2, "one principal holds at most half of the pool");
    let started = tokio::time::Instant::now();
    grpc.get_usage_report(with_token("second", report_request())).await.expect("the second caller reads");
    assert_eq!(started.elapsed(), Duration::ZERO, "the second caller does not wait");
    for task in tasks {
        task.abort();
        let _ = task.await;
    }
}

/// A caller that cancels and sends again must not get more reads at the store: a cancelled read
/// keeps its connection until the store ends it.
#[tokio::test(start_paused = true)]
async fn cancel_and_resend_does_not_pass_the_store_bound() {
    let service = service_with(
        FakeIam { read_own: true, ..FakeIam::default() },
        FakeReader {
            hang_for: Some(person()),
            ..FakeReader::default()
        },
    );
    let grpc = Arc::new(service.grpc);
    for _ in 0..3 {
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let grpc = grpc.clone();
                tokio::spawn(async move { grpc.get_usage_report(request(report_request())).await.map(drop) })
            })
            .collect();
        for _ in 0..1_000 {
            tokio::task::yield_now().await;
        }
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }
    assert_eq!(service.reader.views.lock().unwrap().len(), 2);
    // The second caller still reads.
    grpc.get_usage_report(with_token("second", report_request())).await.expect("the second caller reads");
    // The store ends the abandoned reads at its own limit, and then the caller reads again.
    tokio::time::sleep(Duration::from_secs(9)).await;
    let status = grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "store-unavailable"));
    assert_eq!(service.reader.views.lock().unwrap().len(), 4);
}

/// A team read makes four IAM calls. The IAM steps and the read of the store have their own times,
/// so a slow IAM never gives an answer of the store.
#[tokio::test(start_paused = true)]
async fn slow_iam_does_not_take_the_time_of_the_store() {
    let iam = |each: u64, node_more: u64| FakeIam {
        read_usage: true,
        delay: Duration::from_millis(each),
        node_delay: Duration::from_millis(node_more),
        ..FakeIam::default()
    };
    let team = || pb::GetUsageReportRequest {
        scope_prn: UsageScope::Team { org: ORG, team: ORG }.prn(),
        ..report_request()
    };
    // One call just below the limit of one call of the IAM client, and three at a normal time: the
    // IAM steps end well, and the store has its full time.
    for (each, node_more, iam_millis) in [(200, 0, 800), (200, 1_700, 2_500)] {
        let fast_store = service_with(iam(each, node_more), FakeReader::default());
        let started = tokio::time::Instant::now();
        fast_store.grpc.get_usage_report(request(team())).await.expect("a slow IAM is not a slow store");
        assert_eq!(started.elapsed().as_millis(), iam_millis);

        let slow_store = service_with(iam(each, node_more), FakeReader { hang: true, ..FakeReader::default() });
        let started = tokio::time::Instant::now();
        let status = slow_store.grpc.get_usage_report(request(team())).await.unwrap_err();
        assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "store-unavailable"));
        assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "false");
        assert_eq!(started.elapsed().as_millis(), iam_millis + 8_000);
    }

    // Each call just below its limit: the IAM steps together are over their own limit. The answer
    // names IAM, and no read of the store starts.
    let slow = service_with(iam(1_900, 0), FakeReader { hang: true, ..FakeReader::default() });
    let started = tokio::time::Instant::now();
    let status = slow.grpc.get_usage_report(request(team())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "iam-unavailable"));
    assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "true");
    assert_eq!(started.elapsed().as_millis(), 4_000);
    assert!(slow.reader.views.lock().unwrap().is_empty());
    // One call that the IAM client stops at its own limit ends below the limit of the steps.
    let one_call = Duration::from_millis(crate::config::IamClientConfig::default().call_timeout_ms);
    assert!(IAM_LIMIT >= one_call * 2);
}

#[tokio::test]
async fn a_token_over_the_size_limit_asks_nothing() {
    let service = service();
    let token = "a".repeat(32 * 1024 + 1);
    let status = service.grpc.get_usage_report(with_token(&token, report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unauthenticated, "invalid-api-key"), "{status:?}");
    assert_eq!(service.iam.calls.load(Ordering::SeqCst), 0);
    // The control: a token at the limit asks IAM.
    service.grpc.get_usage_report(with_token(&token[1..], report_request())).await.expect("a token at the limit");
}

#[tokio::test]
async fn an_invalid_request_does_not_reach_the_reader() {
    let service = service();
    let invalid = pb::GetUsageReportRequest { since: None, ..report_request() };
    let status = service.grpc.get_usage_report(request(invalid)).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::InvalidArgument, "usage-request-invalid"));
    assert_eq!(status.get_details_error_info().unwrap().metadata["field"], "since");
    assert!(service.reader.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_error_of_the_reader_is_the_answer() {
    let service = service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        FakeReader {
            error: Some(UsageReadError::Unavailable),
            ..FakeReader::default()
        },
    );
    for answer in all_calls(&service.grpc).await {
        let status = answer.expect_err("an error");
        assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "store-unavailable"));
    }
}

#[tokio::test]
async fn a_page_token_goes_to_the_next_page_of_its_query_only() {
    let service = service();
    let first = service.grpc.list_usage_records(request(records_request())).await.unwrap().into_inner();
    let next = pb::ListUsageRecordsRequest {
        page_token: first.next_page_token.clone(),
        ..records_request()
    };
    service.grpc.list_usage_records(request(next.clone())).await.unwrap();
    assert_eq!(
        service.reader.records.lock().unwrap()[1].before,
        Some(RecordKey {
            occurred_at: time(SINCE),
            id: Uuid::from_u128(1)
        })
    );

    let other = pb::ListUsageRecordsRequest { only_no_price: true, ..next };
    let status = service.grpc.list_usage_records(request(other)).await.unwrap_err();
    assert_eq!(status.get_details_error_info().unwrap().metadata["field"], "page_token");
    assert_eq!(service.reader.records.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_missing_record_is_not_found() {
    let service = service();
    for id in [Uuid::from_u128(2).to_string(), "not-an-id".to_owned()] {
        let status = service.grpc.get_usage_record(request(record_request(&id))).await.unwrap_err();
        assert_eq!((status.code(), reason(&status).as_str()), (Code::NotFound, "usage-record-not-found"), "{id}");
    }
    // A caller with no right learns nothing about an id.
    let denied = service_with(FakeIam::default(), FakeReader::default());
    let status = denied.grpc.get_usage_record(request(record_request("not-an-id"))).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
}

#[tokio::test]
async fn each_field_of_the_answer_is_converted() {
    let service = service();
    let report = service.grpc.get_usage_report(request(report_request())).await.unwrap().into_inner();
    let breakdown = |dimension: i32| pb::UsageBreakdown {
        dimension,
        rows: vec![pb::UsageBreakdownRow {
            id: "row-id".to_owned(),
            name: "row-name".to_owned(),
            key_prefix: "row-prefix".to_owned(),
            totals: Some(pb_totals(300)),
        }],
        other: Some(pb_totals(400)),
    };
    assert_eq!(
        report,
        pb::GetUsageReportResponse {
            visibility: pb::UsageVisibility::Scope as i32,
            included_kinds: vec![1, 2],
            bucket: pb::UsageBucket::Day as i32,
            totals: Some(pb_totals(100)),
            series: vec![pb::UsagePoint {
                start: at(SINCE),
                totals: Some(pb_totals(200))
            }],
            breakdowns: [1, 2, 3, 4, 5].map(breakdown).to_vec(),
            losses: Some(pb::UsageLosses {
                some_missing: true,
                records: Some(21)
            }),
            excluded_system_requests: Some(22),
        }
    );

    let facets = service.grpc.list_usage_facets(request(facets_request())).await.unwrap().into_inner();
    let facet = |name: &str| {
        vec![pb::UsageFacet {
            id: format!("{name}-id"),
            name: format!("{name}-name"),
            key_prefix: format!("{name}-prefix"),
        }]
    };
    assert_eq!(
        facets,
        pb::ListUsageFacetsResponse {
            visibility: pb::UsageVisibility::Scope as i32,
            included_kinds: vec![1],
            models: facet("model"),
            api_keys: facet("key"),
            teams: facet("team"),
            projects: facet("project"),
        }
    );

    let id = |n: u128| Uuid::from_u128(n).to_string();
    let want = pb::UsageRecord {
        id: id(1),
        occurred_at: at(SINCE),
        kind: pb::UsageKind::Judge as i32,
        parent_id: id(2),
        org_id: ORG.to_string(),
        team_id: id(3),
        project_id: id(4),
        principal_prn: "principal".to_owned(),
        api_key_id: id(5),
        endpoint: "endpoint".to_owned(),
        stream: true,
        model_name: "model-name".to_owned(),
        model_id: id(6),
        model_credential_id: id(7),
        credential_generation: Some(8),
        provider: "provider".to_owned(),
        vendor_model: "vendor-model".to_owned(),
        outcome: pb::UsageOutcome::UpstreamError as i32,
        http_status: Some(503),
        error_code: "error-code".to_owned(),
        usage_source: pb::UsageSource::Estimated as i32,
        usage_asked: true,
        input_tokens: Some(11),
        output_tokens: Some(12),
        cache_read_tokens: Some(13),
        cache_write_tokens: Some(14),
        price_input: Some("1.1".to_owned()),
        price_output: Some("1.2".to_owned()),
        price_cache_read: Some("1.3".to_owned()),
        price_cache_write: Some("1.4".to_owned()),
        cost_usd: Some("1.5".to_owned()),
        cost_status: pb::CostStatus::NoPrice as i32,
        duration_ms: 15,
        first_byte_ms: Some(16),
        request_id: id(9),
        correlation_id: id(10),
        team_name: "team-name".to_owned(),
        project_name: "project-name".to_owned(),
        principal_name: "principal-name".to_owned(),
        key_prefix: "key-prefix".to_owned(),
    };
    let page = service.grpc.list_usage_records(request(records_request())).await.unwrap().into_inner();
    assert!(!page.next_page_token.is_empty());
    assert_eq!(page.records, std::slice::from_ref(&want));
    assert_eq!((page.visibility, page.included_kinds), (pb::UsageVisibility::Scope as i32, vec![2]));
    assert_eq!(
        page.losses,
        Some(pb::UsageLosses {
            some_missing: true,
            records: Some(21)
        })
    );
    let one = service.grpc.get_usage_record(request(record_request(&id(1)))).await.unwrap().into_inner();
    assert_eq!(one.record, Some(want));
    assert_eq!((one.visibility, one.included_kinds), (pb::UsageVisibility::Scope as i32, vec![1, 2]));
}

#[tokio::test]
async fn the_own_view_has_no_loss_number_and_no_system_count() {
    let service = own_service();
    let report = service.grpc.get_usage_report(request(report_request())).await.unwrap().into_inner();
    assert_eq!(report.visibility, pb::UsageVisibility::Own as i32);
    assert_eq!(report.excluded_system_requests, None);
    assert_eq!(report.losses, Some(pb::UsageLosses { some_missing: true, records: None }));
    let page = service.grpc.list_usage_records(request(records_request())).await.unwrap().into_inner();
    assert_eq!(page.losses, Some(pb::UsageLosses { some_missing: true, records: None }));
    let one = service.grpc.get_usage_record(request(record_request(&Uuid::from_u128(1).to_string()))).await.unwrap().into_inner();
    // The own view reads no call of the judge.
    assert_eq!((one.visibility, one.included_kinds), (pb::UsageVisibility::Own as i32, vec![1]));
}

/// Lets the other tasks run until `done` is true. It fails instead of a wait with no end.
async fn until(done: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the calls did not arrive");
}

/// Starts `n` calls that wait in the reader, and gives their tasks.
async fn waiting_calls(grpc: &Arc<UsageGrpc>, reader: &FakeReader, n: usize) -> Vec<tokio::task::JoinHandle<()>> {
    let before = reader.views.lock().unwrap().len();
    let tasks: Vec<_> = (0..n)
        .map(|_| {
            let grpc = grpc.clone();
            tokio::spawn(async move {
                let _ = grpc.get_usage_report(request(report_request())).await;
            })
        })
        .collect();
    until(|| reader.views.lock().unwrap().len() >= before + n).await;
    tasks
}

#[tokio::test(start_paused = true)]
async fn the_fifth_call_of_a_principal_is_refused_and_a_cancelled_call_gives_its_place_back() {
    let service = service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        FakeReader { hang: true, ..FakeReader::default() },
    );
    let grpc = Arc::new(service.grpc);
    let tasks: Vec<_> = (0..MAX_CALLS_PER_PRINCIPAL)
        .map(|_| {
            let grpc = grpc.clone();
            tokio::spawn(async move { grpc.get_usage_report(request(report_request())).await.map(drop) })
        })
        .collect();
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
    }
    let status = grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::ResourceExhausted, "rate-limited"));
    assert_eq!(service.reader.views.lock().unwrap().len(), STORE_READS_PER_PRINCIPAL);

    for task in tasks {
        task.abort();
        let _ = task.await;
    }
    let free: Vec<_> = (0..MAX_CALLS_PER_PRINCIPAL).map(|_| grpc.limits.principal(&person()).expect("the place is free")).collect();
    drop(free);
}

/// The places of the authentication and of the replica, and a wait for the store, also end with a
/// cancelled call.
#[tokio::test(start_paused = true)]
async fn a_cancelled_call_gives_back_its_authentication_and_replica_places() {
    // In the authentication.
    let iam = service_with(FakeIam { hang: true, ..FakeIam::default() }, FakeReader::default());
    let call = iam.grpc.get_usage_report(request(report_request()));
    assert!(tokio::time::timeout(Duration::from_secs(1), call).await.is_err());
    let free: Vec<_> = (0..MAX_AUTHENTICATIONS_PER_PEER).map(|_| iam.grpc.limits.authentication(None)).collect();
    assert!(free.iter().all(Option::is_some));
    // In the wait for a place at the store.
    let waiting = service();
    let held = [waiting.grpc.limits.store("a").await, waiting.grpc.limits.store("a").await, waiting.grpc.limits.store("b").await];
    let call = waiting.grpc.get_usage_report(request(report_request()));
    assert!(tokio::time::timeout(Duration::from_secs(1), call).await.is_err());
    let free: Vec<_> = (0..MAX_CALLS).map(|_| waiting.grpc.limits.enter()).collect();
    assert!(free.iter().all(Option::is_some));
    assert!(waiting.reader.views.lock().unwrap().is_empty());
    drop(held);
    // The cancelled wait holds no place at the store.
    let all = [
        waiting.grpc.limits.store(&person()).await,
        waiting.grpc.limits.store(&person()).await,
        waiting.grpc.limits.store("b").await,
    ];
    assert!(all.iter().all(Option::is_some));
}

/// A read that gets no place at the store in time is refused, and it can be tried again.
#[tokio::test(start_paused = true)]
async fn a_read_with_no_place_at_the_store_in_time_is_refused() {
    let service = service();
    let held = [service.grpc.limits.store("a").await, service.grpc.limits.store("a").await, service.grpc.limits.store("b").await];
    assert!(held.iter().all(Option::is_some));
    let started = tokio::time::Instant::now();
    let status = service.grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::ResourceExhausted, "rate-limited"));
    assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "true");
    assert_eq!(started.elapsed(), Duration::from_secs(2));
    assert!(service.reader.views.lock().unwrap().is_empty());
    drop(held);
    service.grpc.get_usage_report(request(report_request())).await.expect("a read");
}

#[tokio::test]
async fn a_full_replica_refuses_an_authenticated_caller_before_the_read() {
    let service = service();
    let held: Vec<_> = (0..MAX_CALLS).map(|_| service.grpc.limits.enter().expect("a place")).collect();
    let status = service.grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::ResourceExhausted, "rate-limited"));
    assert!(service.reader.views.lock().unwrap().is_empty());
    drop(held);
    service.grpc.get_usage_report(request(report_request())).await.expect("a read");
}

#[tokio::test(start_paused = true)]
async fn a_call_over_the_limit_has_a_typed_answer() {
    // In the authentication: IAM is not available.
    let iam = service_with(FakeIam { hang: true, ..FakeIam::default() }, FakeReader::default());
    let started = tokio::time::Instant::now();
    let status = iam.grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "iam-unavailable"));
    assert_eq!(started.elapsed(), IAM_LIMIT);
    assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "true");

    // In the read: the query took too long, and a retry does not help.
    let read = service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        FakeReader { hang: true, ..FakeReader::default() },
    );
    let started = tokio::time::Instant::now();
    let status = read.grpc.get_usage_report(request(report_request())).await.unwrap_err();
    assert_eq!((status.code(), reason(&status).as_str()), (Code::Unavailable, "store-unavailable"));
    assert_eq!(status.get_details_error_info().unwrap().metadata["retryable"], "false");
    assert_eq!(started.elapsed(), READ_LIMIT);
    // The IAM steps, the wait for the store and the read.
    assert_eq!(CALL_LIMIT, Duration::from_secs(14));
}

const METHODS: [&str; 4] = ["GetUsageReport", "ListUsageFacets", "ListUsageRecords", "GetUsageRecord"];
const RESULTS: [&str; 9] = ["ok", "denied", "invalid", "limited", "iam_unavailable", "store_unavailable", "too_slow", "error", "cancelled"];

/// The name, the labels and the value of one series.
type Series = (String, Vec<(String, String)>, DebugValue);

fn series(snapshot: metrics_util::debugging::Snapshot) -> Vec<Series> {
    snapshot
        .into_vec()
        .into_iter()
        .map(|(key, _, _, value)| {
            let labels = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
            (key.key().name().to_owned(), labels, value)
        })
        .collect()
}

#[test]
fn the_series_of_the_metrics_start_at_zero() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, prime_usage_read_metrics);
    let series = series(snapshotter.snapshot());
    assert_eq!(series.len(), METHODS.len() * (RESULTS.len() + ABANDONED.len()));
    for method in METHODS {
        for result in ABANDONED {
            let want = vec![("method".to_owned(), method.to_owned()), ("result".to_owned(), result.to_owned())];
            let found = series
                .iter()
                .any(|(name, labels, value)| name == "gateway_usage_abandoned_reads_total" && *labels == want && *value == DebugValue::Counter(0));
            assert!(found, "abandoned {method} {result}");
        }
    }
    for method in METHODS {
        for result in RESULTS {
            let want = vec![("method".to_owned(), method.to_owned()), ("result".to_owned(), result.to_owned())];
            assert!(
                series
                    .iter()
                    .any(|(name, labels, value)| name == "gateway_usage_reads_total" && *labels == want && *value == DebugValue::Counter(0)),
                "{method} {result}"
            );
        }
    }
}

/// Each result has its label, and no label and no log line holds a value of a tenant.
#[test]
fn no_tenant_value_is_in_a_metric_or_a_log() {
    let (logs, _capture) = paigasus_logging::test_support::capture_logs();
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    metrics::with_local_recorder(&recorder, || {
        runtime.block_on(async {
            let allowed = || FakeIam {
                read_usage: true,
                ..FakeIam::default()
            };
            let failing = |error| {
                service_with(
                    allowed(),
                    FakeReader {
                        error: Some(error),
                        ..FakeReader::default()
                    },
                )
            };
            let filtered = pb::GetUsageReportRequest {
                filter: Some(pb::UsageFilter {
                    model_name: "secret-model".to_owned(),
                    principal_prn: person(),
                    ..Default::default()
                }),
                ..report_request()
            };
            let ok = service();
            ok.grpc.get_usage_report(request(filtered.clone())).await.unwrap();
            let _ = ok.grpc.get_usage_record(request(record_request(&Uuid::from_u128(2).to_string()))).await;
            let _ = ok.grpc.get_usage_report(request(pb::GetUsageReportRequest { since: None, ..filtered.clone() })).await;
            let _ = service_with(FakeIam::default(), FakeReader::default()).grpc.get_usage_report(request(filtered.clone())).await;
            let _ = failing(UsageReadError::Unavailable).grpc.get_usage_report(request(filtered.clone())).await;
            let _ = failing(UsageReadError::TooSlow).grpc.get_usage_report(request(filtered.clone())).await;
            let _ = failing(UsageReadError::InvalidData).grpc.get_usage_report(request(filtered.clone())).await;
            let _ = service_with(FakeIam { hang: true, ..FakeIam::default() }, FakeReader::default())
                .grpc
                .get_usage_report(request(filtered.clone()))
                .await;
            let limits = UsageGrpc {
                limits: Arc::new(ReadLimits::default()),
                ..service().grpc
            };
            let held: Vec<_> = (0..MAX_CALLS).map(|_| limits.limits.enter()).collect();
            let _ = limits.get_usage_report(request(filtered)).await;
            drop(held);
            let slow = service_with(allowed(), FakeReader { hang: true, ..FakeReader::default() });
            let call = slow.grpc.get_usage_report(request(report_request()));
            assert!(tokio::time::timeout(Duration::from_secs(1), call).await.is_err());
        });
    });
    let series = series(snapshotter.snapshot());
    let mut results: Vec<&str> = series
        .iter()
        .filter(|(name, _, value)| name == "gateway_usage_reads_total" && *value != DebugValue::Counter(0))
        .filter_map(|(_, labels, _)| labels.iter().find(|(k, _)| k == "result").map(|(_, v)| v.as_str()))
        .collect();
    results.sort_unstable();
    results.dedup();
    let mut want = RESULTS.to_vec();
    want.sort_unstable();
    assert_eq!(results, want);
    assert!(series.iter().any(|(name, ..)| name == "gateway_usage_read_duration_seconds"));
    let text = logs.text();
    assert!(text.contains("usage read"), "{text}");
    for value in ["secret-model", "0190a100", "prn:", "the-token", "row-name"] {
        assert!(!text.contains(value), "{value}: {text}");
        for (_, labels, _) in &series {
            assert!(!labels.iter().any(|(_, v)| v.contains(value)), "{value}: {labels:?}");
        }
    }
}

/// The values of the counter `name`, as `(result, value)`, with no zero.
fn counted(series: &[Series], name: &str) -> Vec<(String, u64)> {
    let mut all: Vec<(String, u64)> = series
        .iter()
        .filter(|(found, ..)| found == name)
        .filter_map(|(_, labels, value)| match value {
            DebugValue::Counter(value) if *value > 0 => Some((labels.iter().find(|(k, _)| k == "result")?.1.clone(), *value)),
            _ => None,
        })
        .collect();
    all.sort();
    all
}

/// The limit of the IAM steps drops the IAM call that runs. So no `gateway_iam_calls_total` sample
/// shows it: only the usage read has the result `iam_unavailable`.
#[test]
fn an_iam_call_that_the_limit_of_the_steps_ends_gives_no_iam_call_metric() {
    let (series, _logs) = recorded(true, async {
        let service = service_with(FakeIam { hang: true, ..FakeIam::default() }, FakeReader::default());
        service.grpc.get_usage_report(request(report_request())).await.unwrap_err();
    });
    assert!(series.iter().all(|(name, ..)| name != "gateway_iam_calls_total"), "{series:?}");
    let reads: Vec<_> = series.iter().filter(|(name, ..)| name == "gateway_usage_reads_total").collect();
    assert_eq!(reads.len(), 1, "{series:?}");
    assert!(format!("{reads:?}").contains("iam_unavailable"), "{reads:?}");
    // The control: a call that ends gives the sample.
    let (series, _logs) = recorded(true, async {
        allowed_service(FakeReader::default()).grpc.get_usage_report(request(report_request())).await.expect("a read");
    });
    assert!(series.iter().any(|(name, ..)| name == "gateway_iam_calls_total"), "{series:?}");
}

fn durations(series: &[Series]) -> usize {
    series
        .iter()
        .filter(|(name, ..)| name == "gateway_usage_read_duration_seconds")
        .map(|(_, _, value)| match value {
            DebugValue::Histogram(values) => values.len(),
            _ => 0,
        })
        .sum()
}

/// Runs `calls` with a local recorder. The clock of the runtime is paused when `paused`.
fn recorded(paused: bool, calls: impl Future<Output = ()>) -> (Vec<Series>, String) {
    let (logs, _capture) = paigasus_logging::test_support::capture_logs();
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(paused).build().unwrap();
    metrics::with_local_recorder(&recorder, || runtime.block_on(calls));
    (series(snapshotter.snapshot()), logs.text())
}

fn allowed_service(reader: FakeReader) -> Service {
    service_with(
        FakeIam {
            read_usage: true,
            ..FakeIam::default()
        },
        reader,
    )
}

fn one(result: &str) -> Vec<(String, u64)> {
    vec![(result.to_owned(), 1)]
}

#[test]
fn a_normal_read_gives_exactly_one_sample() {
    let (series, logs) = recorded(true, async {
        allowed_service(FakeReader::default()).grpc.get_usage_report(request(report_request())).await.unwrap();
        // The tasks of the read end before the snapshot.
        tokio::time::sleep(Duration::from_secs(20)).await;
    });
    assert_eq!(counted(&series, "gateway_usage_reads_total"), one("ok"));
    assert_eq!(durations(&series), 1);
    assert!(counted(&series, "gateway_usage_abandoned_reads_total").is_empty());
    assert_eq!(logs.matches("usage read").count(), 1, "{logs}");
}

/// A caller that gives up drops the future of the call. The call still counts, and the read that
/// goes on in its own task counts when it ends.
#[test]
fn a_cancelled_call_counts_and_its_read_counts_when_it_ends() {
    let (series, logs) = recorded(true, async {
        let slow = allowed_service(FakeReader { hang: true, ..FakeReader::default() });
        let call = slow.grpc.get_usage_report(request(report_request()));
        assert!(tokio::time::timeout(Duration::from_secs(3), call).await.is_err());
        tokio::time::sleep(Duration::from_secs(20)).await;
    });
    assert_eq!(counted(&series, "gateway_usage_reads_total"), one("cancelled"));
    assert_eq!(durations(&series), 1);
    assert_eq!(counted(&series, "gateway_usage_abandoned_reads_total"), one("too_slow"));
    assert!(logs.contains("cancelled"), "{logs}");
    assert!(!logs.contains("prn:") && !logs.contains("0190a100"), "{logs}");
}

/// The same over a real server: the client cancels, and then the time limit of tonic ends a call.
/// In both cases tonic drops the future of the call.
#[test]
fn a_client_cancel_and_the_time_limit_of_the_server_count() {
    use paigasus_proto::paigasus::gateway::v1::usage_service_client::UsageServiceClient;
    use paigasus_proto::paigasus::gateway::v1::usage_service_server::UsageServiceServer;
    use tonic::transport::server::TcpIncoming;

    for server_limit in [None, Some(Duration::from_millis(300))] {
        let (series, _) = recorded(false, async {
            let service = allowed_service(FakeReader {
                delay: Duration::from_secs(2),
                error: Some(UsageReadError::TooSlow),
                ..FakeReader::default()
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let address = listener.local_addr().expect("an address");
            let mut server = tonic::transport::Server::builder();
            if let Some(limit) = server_limit {
                server = server.timeout(limit);
            }
            let serving = server.add_service(UsageServiceServer::new(service.grpc)).serve_with_incoming(TcpIncoming::from(listener));
            let serving = tokio::spawn(serving);
            let mut client = UsageServiceClient::connect(format!("http://{address}")).await.expect("connect");
            let call = client.get_usage_report(request(report_request()));
            match server_limit {
                None => assert!(tokio::time::timeout(Duration::from_millis(500), call).await.is_err()),
                Some(_) => assert_eq!(call.await.unwrap_err().code(), Code::Cancelled),
            }
            tokio::time::sleep(Duration::from_millis(2_500)).await;
            serving.abort();
        });
        assert_eq!(counted(&series, "gateway_usage_reads_total"), one("cancelled"), "{server_limit:?}");
        assert_eq!(durations(&series), 1, "{server_limit:?}");
        assert_eq!(counted(&series, "gateway_usage_abandoned_reads_total"), one("too_slow"), "{server_limit:?}");
    }
}
