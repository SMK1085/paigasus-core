// SPDX-License-Identifier: Apache-2.0

//! SMA-995: the use case `CredentialTest` with a fake IAM, route source, opener and probe. The order
//! of the steps (scope, `ManageModels`, list, state, slot, load, find, open, probe), the outcome
//! table, the slots, the metric and the log line. No test calls the internet or sleeps.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_gateway::adapters::http::error::GatewayError;
use paigasus_gateway::adapters::iam::client::CredentialSummary;
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::credential_test::{CredentialOpener, CredentialTest, Outcome, Person, ProbeResult, TestLimits, TestReport, TestRequest, VendorProbe, prime_credential_test_metrics};
use paigasus_gateway::application::model_routes::{ResolveError, UpstreamKey};
use paigasus_gateway::domain::model_routes::{CredentialSource, ScopeKey, SealedSecret, SourceError, StoredCredential, caller_scope_of};
use paigasus_iam_core::model_registry::{ModelProvider, OwnerScope, RecordState, RouteCredential};
use paigasus_logging::test_support::capture_logs;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use tokio::sync::Semaphore;
use tonic::{Code, Status};
use uuid::Uuid;
use zeroize::Zeroizing;

const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
const PROJECT: Uuid = Uuid::from_u128(0x0190a1c3_0000_7000_8000_0000000000d4);
const CRED: Uuid = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e1);
const OTHER_CRED: Uuid = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e2);
const SECRET: &str = "sk-LEAKMARK-123456";
const BASE_URL: &str = "https://llm.internal.test/v1";
const PRINCIPAL: &str = "prn:pgs:iam:::user/0190a1e1-0000-7000-8000-0000000000f1";

fn org_prn(org: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{org}")
}

fn team_prn(org: Uuid) -> String {
    format!("prn:pgs:iam::{org}:team/{TEAM}")
}

fn credential() -> RouteCredential {
    RouteCredential {
        id: CRED,
        owner: OwnerScope::Team(TEAM),
        provider: ModelProvider::OpenAiCompatible,
        base_url: Some(BASE_URL.to_owned()),
        state: RecordState::Active,
        generation: 3,
    }
}

fn summary(state: RecordState, generation: i64) -> CredentialSummary {
    CredentialSummary { id: CRED, state, generation }
}

type IsAuthorized = Result<bool, Code>;
type Listed = Result<Vec<CredentialSummary>, Code>;

struct FakeIam {
    allowed: Mutex<IsAuthorized>,
    listed: Mutex<Listed>,
    /// `(principal, action, resource)` of each self-query.
    asked: Mutex<Vec<(String, String, String)>>,
    /// The scope of each list call.
    lists: Mutex<Vec<String>>,
}

fn rpc(code: Code) -> IamError {
    IamError::Rpc(Status::new(code, "scripted"))
}

#[async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!()
    }
    async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        unreachable!()
    }
    async fn introspect_token(&self, _: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        unreachable!()
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!()
    }
    async fn is_authorized_self(&self, _: &CallerCredential, principal: &str, action: &str, resource: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push((principal.to_owned(), action.to_owned(), resource.to_owned()));
        self.allowed.lock().unwrap().map_err(rpc)
    }
    async fn list_model_credentials(&self, _: &CallerCredential, scope_prn: &str) -> Result<Vec<CredentialSummary>, IamError> {
        self.lists.lock().unwrap().push(scope_prn.to_owned());
        self.listed.lock().unwrap().clone().map_err(rpc)
    }
}

enum Load {
    /// The first of these credentials, with a sealed blob. The fake does not check the id or the
    /// owner, so a test can give the use case a wrong one.
    Serve(Vec<RouteCredential>),
    /// The first credential with no blob.
    NoBlob(Vec<RouteCredential>),
    Fail,
    Decode,
    Unsupported,
    Hang,
}

struct FakeSource {
    load: Mutex<Load>,
    /// The `(scope, credential id)` of each load.
    loads: Mutex<Vec<(ScopeKey, Uuid)>>,
}

#[async_trait]
impl CredentialSource for FakeSource {
    async fn credential(&self, scope: ScopeKey, id: Uuid) -> Result<Option<StoredCredential>, SourceError> {
        self.loads.lock().unwrap().push((scope, id));
        let (credentials, blobs) = match &*self.load.lock().unwrap() {
            Load::Serve(c) => (c.clone(), true),
            Load::NoBlob(c) => (c.clone(), false),
            Load::Fail => return Err(SourceError::Unavailable("scripted".into())),
            Load::Decode => return Err(SourceError::Decode("scripted".into())),
            Load::Unsupported => return Err(SourceError::Unsupported),
            Load::Hang => (Vec::new(), false),
        };
        if matches!(*self.load.lock().unwrap(), Load::Hang) {
            std::future::pending::<()>().await;
        }
        Ok(credentials.into_iter().next().map(|credential| StoredCredential {
            credential,
            sealed: blobs.then(|| SealedSecret::new(b"blob".to_vec())),
        }))
    }
}

#[derive(Default)]
struct FakeOpener {
    fail: Mutex<bool>,
    opens: Mutex<Vec<(Uuid, i64)>>,
}

impl CredentialOpener for FakeOpener {
    fn open_once(&self, org: Uuid, credential: &RouteCredential, _: &SealedSecret) -> Result<UpstreamKey, ResolveError> {
        self.opens.lock().unwrap().push((org, credential.generation));
        if *self.fail.lock().unwrap() {
            return Err(ResolveError::Missing);
        }
        Ok(UpstreamKey::new(Zeroizing::new(SECRET.to_owned())))
    }
}

/// `(org, provider, base URL, key)` of one probe.
type ProbeCall = (Uuid, ModelProvider, Option<String>, String);

struct FakeProbe {
    result: Mutex<ProbeResult>,
    calls: Mutex<Vec<ProbeCall>>,
    /// Gets one permit for each probe that started.
    entered: Semaphore,
    /// With `held`, a probe waits for a permit here.
    gate: Semaphore,
    held: Mutex<bool>,
}

#[async_trait]
impl VendorProbe for FakeProbe {
    async fn probe(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>, key: &UpstreamKey) -> ProbeResult {
        self.calls.lock().unwrap().push((org, provider, base_url.map(str::to_owned), key.expose().to_owned()));
        self.entered.add_permits(1);
        let held = *self.held.lock().unwrap();
        if held {
            self.gate.acquire().await.expect("open").forget();
        }
        self.result.lock().unwrap().clone()
    }
}

struct Fakes {
    iam: Arc<FakeIam>,
    source: Arc<FakeSource>,
    opener: Arc<FakeOpener>,
    probe: Arc<FakeProbe>,
}

impl Fakes {
    /// A person who may manage models, one active team key at generation 3, and a vendor that
    /// answers 200 from another address than its own.
    fn new() -> Self {
        Self {
            iam: Arc::new(FakeIam {
                allowed: Mutex::new(Ok(true)),
                listed: Mutex::new(Ok(vec![summary(RecordState::Active, 3)])),
                asked: Mutex::default(),
                lists: Mutex::default(),
            }),
            source: Arc::new(FakeSource {
                load: Mutex::new(Load::Serve(vec![credential()])),
                loads: Mutex::default(),
            }),
            opener: Arc::default(),
            probe: Arc::new(FakeProbe {
                result: Mutex::new(ProbeResult::Answered { status: 200, vendor_address: false }),
                calls: Mutex::default(),
                entered: Semaphore::new(0),
                gate: Semaphore::new(0),
                held: Mutex::new(false),
            }),
        }
    }

    fn service(&self) -> Arc<CredentialTest> {
        Arc::new(CredentialTest::new(
            self.iam.clone(),
            self.source.clone(),
            self.opener.clone(),
            self.probe.clone(),
            TestLimits::default(),
        ))
    }

    /// `(loads, opens, probes)`.
    fn counts(&self) -> (usize, usize, usize) {
        (self.source.loads.lock().unwrap().len(), self.opener.opens.lock().unwrap().len(), self.probe.calls.lock().unwrap().len())
    }
}

fn person() -> Person {
    Person {
        principal_prn: PRINCIPAL.to_owned(),
        credential: CallerCredential::Bearer("caller-token".to_owned()),
    }
}

fn request(scope_prn: &str) -> TestRequest {
    TestRequest {
        scope_prn: scope_prn.to_owned(),
        credential_id: CRED,
    }
}

async fn run(svc: &CredentialTest) -> Result<TestReport, GatewayError> {
    svc.run(&person(), request(&team_prn(ORG))).await
}

fn assert_err(got: Result<TestReport, GatewayError>, want: GatewayError) {
    assert_eq!(got.expect_err("no test ran"), want);
}

#[tokio::test]
async fn a_test_asks_iam_then_loads_opens_and_probes() {
    let fakes = Fakes::new();
    let report = run(&fakes.service()).await.expect("a report");
    assert_eq!(
        report,
        TestReport {
            outcome: Outcome::Answered,
            vendor_status: Some(200),
            generation: 3
        }
    );
    assert_eq!(*fakes.iam.asked.lock().unwrap(), [(PRINCIPAL.to_owned(), "ManageModels".to_owned(), team_prn(ORG))]);
    assert_eq!(*fakes.iam.lists.lock().unwrap(), [team_prn(ORG)]);
    assert_eq!(*fakes.source.loads.lock().unwrap(), [(caller_scope_of(&team_prn(ORG)).unwrap(), CRED)]);
    assert_eq!(*fakes.opener.opens.lock().unwrap(), [(ORG, 3)]);
    assert_eq!(
        *fakes.probe.calls.lock().unwrap(),
        [(ORG, ModelProvider::OpenAiCompatible, Some(BASE_URL.to_owned()), SECRET.to_owned())]
    );
}

#[tokio::test]
async fn each_probe_result_maps_to_its_outcome() {
    let answered = |status, vendor_address| ProbeResult::Answered { status, vendor_address };
    let table = [
        (answered(200, true), Outcome::Accepted, Some(200), "accepted"),
        (answered(200, false), Outcome::Answered, Some(200), "answered"),
        (answered(204, true), Outcome::Accepted, Some(204), "accepted"),
        (answered(401, true), Outcome::Rejected, Some(401), "rejected"),
        (answered(403, false), Outcome::Restricted, Some(403), "restricted"),
        (answered(429, true), Outcome::RateLimited, Some(429), "rate_limited"),
        (answered(302, true), Outcome::Unverified, Some(302), "unverified"),
        (answered(404, false), Outcome::Unverified, Some(404), "unverified"),
        (answered(400, true), Outcome::Unverified, Some(400), "unverified"),
        (answered(500, true), Outcome::VendorError, Some(500), "vendor_error"),
        (answered(503, false), Outcome::VendorError, Some(503), "vendor_error"),
        (ProbeResult::Unreachable { cause: "dns" }, Outcome::Unreachable, None, "unreachable"),
        (ProbeResult::AddressRefused, Outcome::AddressRefused, None, "address_refused"),
        (ProbeResult::ProviderOff, Outcome::ProviderOff, None, "provider_off"),
        (ProbeResult::KeyInvalid, Outcome::KeyUnreadable, None, "key_unreadable"),
    ];
    let fakes = Fakes::new();
    let svc = fakes.service();
    for (result, outcome, vendor_status, name) in table {
        *fakes.probe.result.lock().unwrap() = result.clone();
        let report = run(&svc).await.expect("a report");
        assert_eq!(
            report,
            TestReport {
                outcome,
                vendor_status,
                generation: 3
            },
            "{result:?}"
        );
        assert_eq!(report.outcome.as_str(), name);
    }
}

#[tokio::test]
async fn a_key_that_does_not_open_is_key_unreadable_and_is_not_probed() {
    let fakes = Fakes::new();
    *fakes.opener.fail.lock().unwrap() = true;
    let report = run(&fakes.service()).await.expect("a report");
    assert_eq!(
        report,
        TestReport {
            outcome: Outcome::KeyUnreadable,
            vendor_status: None,
            generation: 3
        }
    );
    assert_eq!(fakes.counts(), (1, 1, 0));
}

#[tokio::test]
async fn a_denied_person_causes_no_list_no_load_and_no_probe() {
    for (answer, want) in [(Ok(false), GatewayError::AuthzDenied), (Err(Code::Unavailable), GatewayError::IamUnavailable)] {
        let fakes = Fakes::new();
        *fakes.iam.allowed.lock().unwrap() = answer;
        assert_err(run(&fakes.service()).await, want);
        assert_eq!(fakes.iam.lists.lock().unwrap().len(), 0);
        assert_eq!(fakes.counts(), (0, 0, 0));
    }
}

#[tokio::test]
async fn each_failure_of_the_list_call_stops_before_the_load() {
    let cases = [
        (Code::PermissionDenied, GatewayError::AuthzDenied),
        (Code::InvalidArgument, GatewayError::AuthzDenied),
        (Code::NotFound, GatewayError::AuthzDenied),
        (Code::Unimplemented, GatewayError::ModelRegistryUnavailable),
        (Code::Unavailable, GatewayError::IamUnavailable),
        (Code::DeadlineExceeded, GatewayError::IamUnavailable),
    ];
    for (code, want) in cases {
        let fakes = Fakes::new();
        *fakes.iam.listed.lock().unwrap() = Err(code);
        assert_eq!(run(&fakes.service()).await.expect_err("no test ran"), want, "{code:?}");
        assert_eq!(fakes.counts(), (0, 0, 0), "{code:?}");
    }
}

#[tokio::test]
async fn a_failed_list_call_has_a_fixed_cause_in_the_log() {
    let (logs, _guard) = capture_logs();
    let cases = [
        (Code::PermissionDenied, "insufficient-permissions", "list_refused"),
        (Code::InvalidArgument, "insufficient-permissions", "list_refused"),
        (Code::NotFound, "insufficient-permissions", "list_refused"),
        (Code::Unimplemented, "model-registry-unavailable", "iam_no_model_registry"),
        (Code::Unavailable, "iam-unavailable", "-"),
    ];
    for (code, _, _) in cases {
        let fakes = Fakes::new();
        *fakes.iam.listed.lock().unwrap() = Err(code);
        run(&fakes.service()).await.expect_err("no test ran");
    }
    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), cases.len(), "{text}");
    for (line, (_, outcome, cause)) in lines.iter().zip(cases) {
        assert_fields(line, &[&format!("outcome=\"{outcome}\""), &format!("cause=\"{cause}\"")]);
    }
}

/// The `(operation, result)` series of `gateway_iam_calls_total`.
fn iam_calls(recorder: &DebuggingRecorder) -> BTreeMap<(String, String), u64> {
    let mut out = BTreeMap::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let key = key.key();
        if key.name() != "gateway_iam_calls_total" {
            continue;
        }
        let labels: BTreeMap<&str, &str> = key.labels().map(|l| (l.key(), l.value())).collect();
        let DebugValue::Counter(n) = value else { panic!("not a counter: {value:?}") };
        out.insert((labels["operation"].to_owned(), labels["result"].to_owned()), n);
    }
    out
}

#[tokio::test]
async fn the_list_call_is_counted_as_an_iam_call() {
    let cases = [
        (None, "ok"),
        (Some(Code::PermissionDenied), "error"),
        (Some(Code::Unauthenticated), "denied"),
        (Some(Code::Unavailable), "unavailable"),
    ];
    for (code, result) in cases {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let fakes = Fakes::new();
        if let Some(code) = code {
            *fakes.iam.listed.lock().unwrap() = Err(code);
        }
        let _ = run(&fakes.service()).await;
        let want: BTreeMap<(String, String), u64> = [("authorize", "ok"), ("list_model_credentials", result)]
            .iter()
            .map(|(operation, result)| (((*operation).to_owned(), (*result).to_owned()), 1))
            .collect();
        assert_eq!(iam_calls(&recorder), want, "{code:?}");
    }
}

/// IAM allows `ManageModels` on a PRN that names the organization of another tenant. The list call
/// refuses it. No slot is taken: with the two slots of that organization in use, the answer is
/// still the denial, not the limit.
#[tokio::test]
async fn a_scope_with_the_org_of_another_tenant_is_refused() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    let held = hold(&fakes, &svc, &[ORG, ORG]).await;
    *fakes.iam.listed.lock().unwrap() = Err(Code::InvalidArgument);
    assert_err(run(&svc).await, GatewayError::AuthzDenied);
    assert_eq!(fakes.counts(), (2, 2, 2), "only the two held runs");
    finish(&fakes, held).await;
}

#[tokio::test]
async fn a_key_of_another_scope_is_not_found() {
    let fakes = Fakes::new();
    *fakes.iam.listed.lock().unwrap() = Ok(vec![CredentialSummary {
        id: OTHER_CRED,
        state: RecordState::Active,
        generation: 1,
    }]);
    assert_err(run(&fakes.service()).await, GatewayError::CredentialTestNotFound);
    assert_eq!(fakes.counts(), (0, 0, 0));
}

#[tokio::test]
async fn a_disabled_key_is_refused_before_the_load() {
    let fakes = Fakes::new();
    *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Disabled, 3)]);
    assert_err(run(&fakes.service()).await, GatewayError::ModelCredentialDisabled);
    assert_eq!(fakes.counts(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_slow_load_is_503_and_never_404() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    *fakes.source.load.lock().unwrap() = Load::Fail;
    assert_err(run(&svc).await, GatewayError::ModelRegistryUnavailable);
    *fakes.source.load.lock().unwrap() = Load::Hang;
    let started = tokio::time::Instant::now();
    assert_err(run(&svc).await, GatewayError::ModelRegistryUnavailable);
    assert_eq!(started.elapsed(), Duration::from_secs(5));
    assert_eq!(fakes.counts(), (2, 0, 0));
    assert_eq!(svc.orgs_in_flight(), 0);
}

#[tokio::test]
async fn a_load_that_lacks_the_listed_key_is_503() {
    let other_id = RouteCredential { id: OTHER_CRED, ..credential() };
    let other_owner = RouteCredential {
        owner: OwnerScope::Project(PROJECT),
        ..credential()
    };
    let loads = [Load::Serve(Vec::new()), Load::Serve(vec![other_id]), Load::Serve(vec![other_owner]), Load::NoBlob(vec![credential()])];
    for load in loads {
        let fakes = Fakes::new();
        *fakes.source.load.lock().unwrap() = load;
        assert_err(run(&fakes.service()).await, GatewayError::ModelRegistryUnavailable);
        assert_eq!(fakes.counts(), (1, 0, 0));
    }
}

#[tokio::test]
async fn a_lower_generation_than_listed_is_503() {
    let fakes = Fakes::new();
    *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Active, 4)]);
    assert_err(run(&fakes.service()).await, GatewayError::ModelRegistryUnavailable);
    assert_eq!(fakes.counts(), (1, 0, 0));
}

#[tokio::test]
async fn a_higher_generation_than_listed_is_tested_and_reported() {
    let fakes = Fakes::new();
    *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Active, 2)]);
    assert_eq!(run(&fakes.service()).await.expect("a report").generation, 3);
    assert_eq!(*fakes.opener.opens.lock().unwrap(), [(ORG, 3)]);
}

/// IAM sends no blob for a disabled key, so the state check comes before the blob check.
#[tokio::test]
async fn a_key_that_was_disabled_between_the_list_and_the_load_is_refused() {
    let fakes = Fakes::new();
    *fakes.source.load.lock().unwrap() = Load::NoBlob(vec![RouteCredential {
        state: RecordState::Disabled,
        ..credential()
    }]);
    assert_err(run(&fakes.service()).await, GatewayError::ModelCredentialDisabled);
    assert_eq!(fakes.counts(), (1, 0, 0));
}

#[tokio::test]
async fn an_organization_and_a_project_key_are_tested() {
    for (scope, owner) in [(org_prn(ORG), OwnerScope::Org), (format!("prn:pgs:iam::{ORG}:project/{PROJECT}"), OwnerScope::Project(PROJECT))] {
        let fakes = Fakes::new();
        *fakes.source.load.lock().unwrap() = Load::Serve(vec![RouteCredential { owner, ..credential() }]);
        let report = fakes.service().run(&person(), request(&scope)).await.expect("a report");
        assert_eq!(report.outcome, Outcome::Answered, "{scope}");
        assert_eq!(*fakes.source.loads.lock().unwrap(), [(caller_scope_of(&scope).unwrap(), CRED)]);
    }
}

#[tokio::test]
async fn an_upper_case_uuid_in_the_scope_works() {
    let fakes = Fakes::new();
    let upper = format!("prn:pgs:iam::{}:team/{}", ORG.to_string().to_uppercase(), TEAM.to_string().to_uppercase());
    let report = fakes.service().run(&person(), request(&upper)).await.expect("a report");
    assert_eq!(report.outcome, Outcome::Answered);
    assert_eq!(fakes.iam.asked.lock().unwrap()[0].2, team_prn(ORG));
    assert_eq!(*fakes.iam.lists.lock().unwrap(), [team_prn(ORG)]);
}

#[tokio::test]
async fn a_root_or_foreign_prn_is_a_bad_request() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    let scopes = [
        "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned(),
        format!("prn:pgs:gateway:::organization/{ORG}"),
        format!("prn:pgs:iam:::team/{TEAM}"),
        format!("prn:pgs:iam:::user/{TEAM}"),
        "not-a-prn".to_owned(),
        String::new(),
        // A region is free text of the caller, and the scope goes to the log.
        format!("prn:pgs:iam:sk-leakmark-123456::organization/{ORG}"),
        format!("prn:pgs:iam:eu-west-1:{ORG}:team/{TEAM}"),
    ];
    for scope in scopes {
        assert_eq!(svc.run(&person(), request(&scope)).await.expect_err("no test ran"), GatewayError::InvalidRequestSchema, "{scope}");
    }
    assert_eq!(fakes.iam.asked.lock().unwrap().len(), 0);
    assert_eq!(fakes.iam.lists.lock().unwrap().len(), 0);
    assert_eq!(fakes.counts(), (0, 0, 0));
}

/// Start one run for each of `orgs` and wait until each one is in its probe.
async fn hold(fakes: &Fakes, svc: &Arc<CredentialTest>, orgs: &[Uuid]) -> Vec<tokio::task::JoinHandle<Result<TestReport, GatewayError>>> {
    *fakes.probe.held.lock().unwrap() = true;
    let mut handles = Vec::new();
    for org in orgs {
        let (svc, scope) = (Arc::clone(svc), team_prn(*org));
        handles.push(tokio::spawn(async move { svc.run(&person(), request(&scope)).await }));
        fakes.probe.entered.acquire().await.expect("a probe").forget();
    }
    handles
}

/// Let the held runs end.
async fn finish(fakes: &Fakes, held: Vec<tokio::task::JoinHandle<Result<TestReport, GatewayError>>>) {
    fakes.probe.gate.add_permits(held.len());
    for handle in held {
        handle.await.expect("joined").expect("a report");
    }
}

fn limited() -> GatewayError {
    GatewayError::RateLimited { retry_after_secs: 10 }
}

#[tokio::test]
async fn a_third_test_of_one_organization_is_refused_and_another_organization_runs() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    let mut held = hold(&fakes, &svc, &[ORG, ORG]).await;
    assert_err(run(&svc).await, limited());
    assert_eq!(fakes.counts(), (2, 2, 2), "a refused run loads nothing");
    held.extend(hold(&fakes, &svc, &[Uuid::from_u128(2)]).await);
    finish(&fakes, held).await;
    assert_eq!(svc.orgs_in_flight(), 0, "an idle organization has no entry");
}

#[tokio::test]
async fn the_ninth_test_in_total_is_refused() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    let orgs: Vec<Uuid> = (1..=4u128).flat_map(|n| [Uuid::from_u128(n), Uuid::from_u128(n)]).collect();
    let held = hold(&fakes, &svc, &orgs).await;
    assert_eq!(svc.orgs_in_flight(), 4);
    assert_err(run(&svc).await, limited());
    finish(&fakes, held).await;
    assert_eq!(svc.orgs_in_flight(), 0);
}

#[tokio::test]
async fn a_dropped_run_frees_its_slot() {
    let fakes = Fakes::new();
    let svc = fakes.service();
    let held = hold(&fakes, &svc, &[ORG, ORG]).await;
    assert_err(run(&svc).await, limited());
    for handle in held {
        handle.abort();
        assert!(handle.await.expect_err("aborted").is_cancelled());
    }
    assert_eq!(svc.orgs_in_flight(), 0);
    let again = hold(&fakes, &svc, &[ORG, ORG]).await;
    finish(&fakes, again).await;
}

const PROVIDERS: [&str; 3] = ["anthropic", "openai", "openai_compatible"];
const OUTCOMES: [&str; 11] = [
    "accepted",
    "answered",
    "rejected",
    "restricted",
    "rate_limited",
    "unverified",
    "vendor_error",
    "unreachable",
    "address_refused",
    "provider_off",
    "key_unreadable",
];

/// The series of `gateway_model_credential_tests_total`, keyed by (provider, outcome). Every label
/// of the metric must be one of those two.
fn series(recorder: &DebuggingRecorder) -> BTreeMap<(String, String), u64> {
    let mut out = BTreeMap::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let key = key.key();
        if key.name() != "gateway_model_credential_tests_total" {
            continue;
        }
        let labels: BTreeMap<&str, &str> = key.labels().map(|l| (l.key(), l.value())).collect();
        assert_eq!(labels.keys().copied().collect::<Vec<_>>(), ["outcome", "provider"]);
        let DebugValue::Counter(n) = value else { panic!("not a counter: {value:?}") };
        out.insert((labels["provider"].to_owned(), labels["outcome"].to_owned()), n);
    }
    out
}

#[test]
fn every_pair_of_the_metric_starts_at_zero() {
    let recorder = DebuggingRecorder::new();
    metrics::with_local_recorder(&recorder, prime_credential_test_metrics);
    let want: BTreeMap<(String, String), u64> = PROVIDERS.iter().flat_map(|p| OUTCOMES.iter().map(move |o| (((*p).to_owned(), (*o).to_owned()), 0))).collect();
    assert_eq!(series(&recorder), want);
}

#[tokio::test]
async fn a_test_that_ran_is_counted_and_a_refused_request_is_not() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let fakes = Fakes::new();
    let svc = fakes.service();
    run(&svc).await.expect("a report");
    *fakes.opener.fail.lock().unwrap() = true;
    run(&svc).await.expect("a report");
    *fakes.source.load.lock().unwrap() = Load::Fail;
    run(&svc).await.expect_err("no test ran");
    let want: BTreeMap<(String, String), u64> = ["answered", "key_unreadable"].iter().map(|o| (("openai_compatible".to_owned(), (*o).to_owned()), 1)).collect();
    assert_eq!(series(&recorder), want);
}

#[tokio::test]
async fn the_log_and_the_report_hold_no_key() {
    let (logs, _guard) = capture_logs();
    let ids = paigasus_observability::RequestIds {
        request_id: Uuid::from_u128(5),
        correlation_id: Uuid::from_u128(6),
    };
    let fakes = Fakes::new();
    let svc = fakes.service();
    *fakes.probe.result.lock().unwrap() = ProbeResult::Unreachable { cause: "address_refused" };
    let report = paigasus_observability::correlation::scope_for_test(ids, run(&svc)).await.expect("a report");
    assert_eq!(fakes.probe.calls.lock().unwrap()[0].3, SECRET, "the key was in the run");
    // A caller who puts a key into the wrong field.
    svc.run(&person(), request(SECRET)).await.expect_err("not a PRN");

    let text = logs.text();
    for leak in [SECRET, "LEAKMARK", "internal.test", "caller-token", "blob"] {
        assert!(!text.contains(leak), "{leak} in {text}");
        assert!(!format!("{report:?}").contains(leak), "{leak} in {report:?}");
    }
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("model credential test finished")).collect();
    assert_eq!(lines.len(), 2, "one line for each request: {text}");
    let team = team_prn(ORG);
    for field in [
        " INFO ".to_owned(),
        format!("principal_prn={PRINCIPAL}"),
        format!("scope_prn={team}"),
        format!("credential_id={CRED}"),
        "generation=3".to_owned(),
        "outcome=\"unreachable\"".to_owned(),
        "cause=\"address_refused\"".to_owned(),
        format!("correlation_id=\"{}\"", Uuid::from_u128(6)),
    ] {
        assert!(lines[0].contains(&field), "{field} not in {}", lines[0]);
    }
    for field in ["scope_prn=- ", "outcome=\"invalid-request-schema\"", "generation=0"] {
        assert!(lines[1].contains(field), "{field} not in {}", lines[1]);
    }
}

/// The log lines of the finished and dropped runs.
fn run_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.contains("model credential test finished")).collect()
}

fn assert_fields(line: &str, fields: &[&str]) {
    for field in fields {
        assert!(line.contains(field), "{field} not in {line}");
    }
}

#[tokio::test]
async fn a_key_that_does_not_open_has_a_fixed_cause_in_the_log() {
    let (logs, _guard) = capture_logs();
    let fakes = Fakes::new();
    let svc = fakes.service();
    *fakes.opener.fail.lock().unwrap() = true;
    run(&svc).await.expect("a report");
    *fakes.opener.fail.lock().unwrap() = false;
    *fakes.probe.result.lock().unwrap() = ProbeResult::KeyInvalid;
    run(&svc).await.expect("a report");

    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 2, "{text}");
    assert_fields(lines[0], &["outcome=\"key_unreadable\"", "cause=\"open_failed\""]);
    assert_fields(lines[1], &["outcome=\"key_unreadable\"", "cause=\"invalid_header_value\""]);
}

#[tokio::test(start_paused = true)]
async fn the_cause_of_a_failed_load_names_the_kind() {
    let (logs, _guard) = capture_logs();
    let fakes = Fakes::new();
    let svc = fakes.service();
    for load in [Load::Fail, Load::Decode, Load::Hang, Load::Unsupported] {
        *fakes.source.load.lock().unwrap() = load;
        assert_err(run(&svc).await, GatewayError::ModelRegistryUnavailable);
    }
    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 4, "{text}");
    for (line, cause) in lines.iter().zip(["load_unavailable", "load_decode", "load_timeout", "load_unsupported"]) {
        // The key was listed, so its generation is known with no load.
        assert_fields(line, &[&format!("cause=\"{cause}\""), "generation=3"]);
    }
}

/// Each way in which the loaded key stops the run has its own word in the log.
#[tokio::test]
async fn a_loaded_key_that_cannot_be_tested_has_a_fixed_cause_in_the_log() {
    let (logs, _guard) = capture_logs();
    // The load, the listed generation and the word.
    let cases = [
        (Load::Serve(Vec::new()), 3, "key_absent"),
        (Load::Serve(vec![credential()]), 4, "lower_generation"),
        (Load::NoBlob(vec![credential()]), 3, "no_sealed_key"),
        (Load::Unsupported, 3, "load_unsupported"),
    ];
    let mut causes = Vec::new();
    for (load, listed, cause) in cases {
        let fakes = Fakes::new();
        *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Active, listed)]);
        *fakes.source.load.lock().unwrap() = load;
        assert_err(run(&fakes.service()).await, GatewayError::ModelRegistryUnavailable);
        assert_eq!(fakes.counts(), (1, 0, 0), "{cause}");
        causes.push(cause);
    }
    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), causes.len(), "{text}");
    for (line, cause) in lines.iter().zip(causes) {
        assert_fields(line, &["outcome=\"model-registry-unavailable\"", &format!("cause=\"{cause}\"")]);
    }
}

#[tokio::test]
async fn the_log_has_the_listed_generation_then_the_loaded_one() {
    let (logs, _guard) = capture_logs();
    let fakes = Fakes::new();
    let svc = fakes.service();
    *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Disabled, 7)]);
    assert_err(run(&svc).await, GatewayError::ModelCredentialDisabled);
    // Listed at 2, loaded at 3.
    *fakes.iam.listed.lock().unwrap() = Ok(vec![summary(RecordState::Active, 2)]);
    run(&svc).await.expect("a report");
    *fakes.iam.listed.lock().unwrap() = Ok(Vec::new());
    assert_err(run(&svc).await, GatewayError::CredentialTestNotFound);

    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 3, "{text}");
    assert_fields(lines[0], &["generation=7"]);
    assert_fields(lines[1], &["generation=3"]);
    assert_fields(lines[2], &["generation=0"]);
}

#[tokio::test]
async fn a_dropped_run_writes_one_cancelled_line_and_is_not_counted() {
    let recorder = DebuggingRecorder::new();
    let _recorder = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs();
    let ids = paigasus_observability::RequestIds {
        request_id: Uuid::from_u128(5),
        correlation_id: Uuid::from_u128(6),
    };
    let fakes = Fakes::new();
    let svc = fakes.service();
    *fakes.probe.held.lock().unwrap() = true;
    let handle = tokio::spawn({
        let svc = Arc::clone(&svc);
        paigasus_observability::correlation::scope_for_test(ids, async move { run(&svc).await })
    });
    fakes.probe.entered.acquire().await.expect("a probe").forget();
    assert_eq!(run_lines(&logs.text()).len(), 0, "a running test has no line yet");
    handle.abort();
    assert!(handle.await.expect_err("aborted").is_cancelled());
    assert_eq!(svc.orgs_in_flight(), 0, "the slot is free at once");

    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 1, "{text}");
    assert_fields(
        lines[0],
        &[
            " INFO ",
            &format!("principal_prn={PRINCIPAL}"),
            &format!("scope_prn={}", team_prn(ORG)),
            &format!("credential_id={CRED}"),
            "generation=3",
            "outcome=\"cancelled\"",
            &format!("correlation_id=\"{}\"", Uuid::from_u128(6)),
        ],
    );
    assert_eq!(series(&recorder), BTreeMap::new());

    // A finished run has one line too, and no `cancelled` line.
    *fakes.probe.held.lock().unwrap() = false;
    run(&svc).await.expect("a report");
    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 2, "{text}");
    assert_fields(lines[1], &["outcome=\"answered\""]);
}

/// A probe that panics, as a defect in the run would.
struct PanicProbe;

#[async_trait]
impl VendorProbe for PanicProbe {
    async fn probe(&self, _: Uuid, _: ModelProvider, _: Option<&str>, _: &UpstreamKey) -> ProbeResult {
        panic!("a defect in the run")
    }
}

#[tokio::test]
async fn a_run_that_panics_is_logged_as_panicked_and_not_as_cancelled() {
    let (logs, _guard) = capture_logs();
    let fakes = Fakes::new();
    let svc = Arc::new(CredentialTest::new(
        fakes.iam.clone(),
        fakes.source.clone(),
        fakes.opener.clone(),
        Arc::new(PanicProbe),
        TestLimits::default(),
    ));
    let handle = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { run(&svc).await }
    });
    assert!(handle.await.expect_err("a panic").is_panic());
    assert_eq!(svc.orgs_in_flight(), 0, "the slot is free");

    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 1, "{text}");
    assert_fields(lines[0], &["outcome=\"panicked\"", "generation=3"]);
}
