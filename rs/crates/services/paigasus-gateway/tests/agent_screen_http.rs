// SPDX-License-Identifier: Apache-2.0
//! SMA-793 § 5.4: `POST /v1/agent-tool-calls/screen` through the real router, built as `main`
//! builds it (`runtime::build_tool_policy_with_env` and `runtime::build_agent_screen` over a TOML
//! config), with a fake IAM and a mock judge.

mod support;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::application::agent_screen::{AgentScreen, OptIns, SCREEN_ACTION, ScreenSettings};
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::tool_policy::{CacheSettings, PolicyCache};
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::limits::{BudgetPeriod, FailedCheck, LimitDecision, LimitPolicy, LimitStore, LimitStoreError, LimitTicket};
use paigasus_gateway::domain::tool_policy::{PolicySource, PolicyText, SourceError, TenantPolicies, TenantSettings};
use paigasus_gateway::domain::usage::UsageKind;
use paigasus_gateway::runtime::{self, ToolPolicyRuntime};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::{OnUnavailable, TenantMode};
use paigasus_kernel::detect::Severity;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, Membership};
use serde_json::{Value, json};
use support::MockOpenAi;
use support::judge_mock::{JudgeMock, JudgeReply};
use support::limits::{FixedClock, NOON, USAGE_BODY, at, rules};
use support::usage::{MemorySink, capture};
use tempfile::TempDir;
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
const ORG_B_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000b2";
const TEAM_IN_A: &str = "prn:pgs:iam::0190a100-0000-7000-8000-0000000000a1:team/0190a1b2-0000-7000-8000-0000000000c3";
/// The inbox principal of the agent host, in the stored form (no region, no org slot).
const AGENT: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000aa";
const USER_PRN: &str = "prn:pgs:iam:::user/0190a1b2-0000-7000-8000-0000000000c3";
/// The API key of the agent host, scoped to `ORG_A`.
const KEY: &str = "pgs_sk_agent_host";
const OIDC: &str = "oidc-token";
const ROUTE: &str = "/v1/agent-tool-calls/screen";
const MIB: usize = 1 << 20;
const JUDGE_KEY: &str = "sk-judge-key-screen";
const SHIPPED_FLOOR: &str = include_str!("../tool-policies/floor.cedar");
const PERMIT_ALL: &str = r#"@id("p") permit(principal is Pgs::Iam::Principal, action, resource);"#;
const WEBHOOK_SECRET: &str = "paigasus-webhook-example-secret-0001";

// --- a fake IAM --------------------------------------------------------------------------------

/// An IAM with one API key (`KEY`, scoped to `scope`), one OIDC user in `ORG_A`, and a set of
/// `(action, resource)` grants. It records every self-query.
struct FakeIam {
    scope: &'static str,
    grants: HashSet<(String, String)>,
    asked: Mutex<Vec<(String, String, String)>>,
    /// The self-query fails with `Unavailable` (an IAM outage).
    down: bool,
    /// The key id of `KEY`.
    key_id: &'static str,
}

impl FakeIam {
    fn new(scope: &'static str, grants: &[(&str, &str)]) -> Arc<Self> {
        Arc::new(Self {
            scope,
            grants: grants.iter().map(|(a, r)| ((*a).to_owned(), (*r).to_owned())).collect(),
            asked: Mutex::new(Vec::new()),
            down: false,
            key_id: "kid",
        })
    }

    /// The agent host key of `ORG_A`; every self-query fails with `Unavailable`.
    fn down() -> Arc<Self> {
        Arc::new(Self {
            scope: ORG_A_PRN,
            grants: HashSet::new(),
            asked: Mutex::new(Vec::new()),
            down: true,
            key_id: "kid",
        })
    }

    /// The agent host key of `ORG_A` with `ScreenToolCalls` and `InvokeModel` on `ORG_A`.
    fn granted() -> Arc<Self> {
        Self::new(ORG_A_PRN, &[(SCREEN_ACTION, ORG_A_PRN), ("InvokeModel", ORG_A_PRN)])
    }

    fn asked(&self) -> Vec<(String, String, String)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        if token != KEY {
            return Err(IamError::Rpc(Status::unauthenticated("no")));
        }
        Ok(IntrospectApiKeyResponse {
            principal_prn: AGENT.to_owned(),
            status: "active".to_owned(),
            key_id: self.key_id.to_owned(),
            key_prefix: "pgs_host".to_owned(),
            principal_name: "agent-host-account".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: self.scope.to_owned(),
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str, _d: &BTreeMap<String, String>) -> Result<bool, IamError> {
        panic!("the screen route never asks an audited authorization");
    }

    async fn is_authorized_self(&self, _c: &CallerCredential, principal: &str, action: &str, resource: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push((principal.to_owned(), action.to_owned(), resource.to_owned()));
        if self.down {
            return Err(IamError::Rpc(Status::unavailable("iam is down")));
        }
        Ok(self.grants.contains(&(action.to_owned(), resource.to_owned())))
    }

    async fn introspect_token(&self, token: &str, _d: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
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
                node_prn: ORG_A_PRN.to_owned(),
                ..Default::default()
            }],
            authorized_party: String::new(),
            role_grants: Vec::new(),
        })
    }
}

// --- the gateway -------------------------------------------------------------------------------

/// The config of one test.
struct Gw {
    judge_url: Option<String>,
    /// `[tool_policy.detectors.judge] billing`, or the default (`tenant`) when empty.
    judge_billing: &'static str,
    /// One webhook provider `acme_dlp` at this URL, with the secret in `ACME_DLP_SECRET`.
    webhook_url: Option<String>,
    /// The `mode` of the `[[tool_policy.org]]` entry of `ORG_A`.
    org_mode: &'static str,
    opt_in: bool,
    detectors_on: bool,
    agent_screen: &'static str,
    /// `Some`: usage is on, and the records go here.
    usage: Option<Arc<MemorySink>>,
}

impl Gw {
    fn new() -> Self {
        Gw {
            judge_url: None,
            judge_billing: "",
            webhook_url: None,
            org_mode: "enforce",
            opt_in: false,
            detectors_on: true,
            agent_screen: "",
            usage: None,
        }
    }

    fn judge(mut self, mock: &JudgeMock, opt_in: bool) -> Self {
        self.judge_url = Some(mock.base_url());
        self.opt_in = opt_in;
        self
    }

    fn toml(&self, dir: &TempDir) -> String {
        let judge = self
            .judge_url
            .as_ref()
            .map(|url| {
                let billing = if self.judge_billing.is_empty() {
                    String::new()
                } else {
                    format!("billing = \"{}\"\n", self.judge_billing)
                };
                format!("[tool_policy.detectors.judge]\nbase_url = \"{url}\"\nmodel = \"mock-judge\"\napi_key_env = \"JUDGE_API_KEY\"\n{billing}")
            })
            .unwrap_or_default();
        let webhook = self
            .webhook_url
            .as_ref()
            .map(|url| format!("[[tool_policy.detectors.webhook]]\nname = \"acme_dlp\"\nurl = {url:?}\norgs = [\"{ORG_A}\"]\nsecret_env = \"ACME_DLP_SECRET\"\nkinds = [\"pii_email\"]\n"))
            .unwrap_or_default();
        let org_webhooks = if self.webhook_url.is_some() { "webhooks = [\"acme_dlp\"]\n" } else { "" };
        format!(
            "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n[tool_interception]\nenabled = true\ndecide_timeout_secs = 5\n\
             [tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"{}\" }}\n\
             [tool_policy.detectors]\nenabled = {}\ntimeout_ms = 500\n{judge}{webhook}\
             [[tool_policy.org]]\nid = \"{ORG_A}\"\nmode = \"{}\"\njudge = {}\n{org_webhooks}\
             {}\n",
            dir.path().display(),
            self.detectors_on,
            self.org_mode,
            self.opt_in,
            self.agent_screen,
        )
    }

    /// The large `Err` of the jail closure is `figment::Error`, the type that `Jail::expect_with`
    /// fixes (as in `tool_policy.rs`).
    #[allow(clippy::result_large_err)]
    fn config(&self, dir: &TempDir) -> GatewayConfig {
        let mut out = None;
        let toml = self.toml(dir);
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &toml)?;
            out = Some(GatewayConfig::figment().extract::<GatewayConfig>().map_err(|e| e.to_string()));
            Ok(())
        });
        let cfg = out.expect("a result").expect("loads");
        cfg.validate().expect("validates");
        cfg
    }

    /// The tool policy runtime and the screen, as `main` builds them.
    fn boot(&self, dir: &TempDir, limits: Option<Arc<Limits>>) -> (ToolPolicyRuntime, Arc<AgentScreen>) {
        let cfg = self.config(dir);
        let env = HashMap::from([("JUDGE_API_KEY".to_owned(), JUDGE_KEY.to_owned()), ("ACME_DLP_SECRET".to_owned(), WEBHOOK_SECRET.to_owned())]);
        let usage = self.usage.as_ref().map(capture);
        let rt = runtime::build_tool_policy_with_usage(&cfg, Arc::new(DecisionRecorder::tracing()), None, &env, usage).expect("builds");
        let screen = runtime::build_agent_screen(&cfg, &rt, limits);
        (rt, screen)
    }

    /// The router over `iam`, with the screen of this config.
    fn app(&self, dir: &TempDir, iam: Arc<dyn Iam>, limits: Option<Arc<Limits>>) -> Router {
        let (_, screen) = self.boot(dir, limits.clone());
        app_with(iam, Some(screen), limits, "http://127.0.0.1:1", 4 * MIB)
    }
}

/// The router with no tool policy on the chat route, `screen` on the screen route, and `limits` on both.
fn app_with(iam: Arc<dyn Iam>, screen: Option<Arc<AgentScreen>>, limits: Option<Arc<Limits>>, upstream: &str, max_request_bytes: usize) -> Router {
    app_dpop(iam, screen, limits, upstream, max_request_bytes, false)
}

/// [`app_with`] with the DPoP switch.
fn app_dpop(iam: Arc<dyn Iam>, screen: Option<Arc<AgentScreen>>, limits: Option<Arc<Limits>>, upstream: &str, max_request_bytes: usize, dpop_enabled: bool) -> Router {
    router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: screen,
        iam,
        clients: support::limits::clients(upstream, Duration::from_secs(10)),
        max_request_bytes,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits,
        dpop_enabled,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    })
}

fn policy_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("floor.cedar"), SHIPPED_FLOOR).expect("floor");
    let t = dir.path().join("tenants").join(ORG_A);
    std::fs::create_dir_all(&t).expect("tenant dir");
    std::fs::write(t.join("policies.cedar"), PERMIT_ALL).expect("tenant");
    dir
}

// --- requests ----------------------------------------------------------------------------------

struct Answer {
    status: StatusCode,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }

    fn code(&self) -> String {
        self.json()["error"]["code"].as_str().unwrap_or_default().to_owned()
    }

    /// The findings as `(kind, severity, detector)`.
    fn findings(&self) -> Vec<(String, String, String)> {
        self.json()["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .map(|f| {
                (
                    f["kind"].as_str().unwrap().to_owned(),
                    f["severity"].as_str().unwrap().to_owned(),
                    f["detector"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

async fn call(app: &Router, method: &str, token: Option<&str>, body: impl Into<Body>) -> Answer {
    let mut b = Request::builder().method(method).uri(ROUTE).header(header::CONTENT_TYPE, "application/json");
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app.clone().oneshot(b.body(body.into()).unwrap()).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec();
    Answer { status, body }
}

async fn screen(app: &Router, body: &Value) -> Answer {
    call(app, "POST", Some(KEY), body.to_string()).await
}

/// A screen body for `tool` with `args`.
fn body(tool: &str, args: Value) -> Value {
    json!({
        "tool": tool,
        "args": args,
        "tool_schema": {"type": "object"},
        "messages": {"instructions": "You read web pages.", "first_user": "Summarise the page.", "latest_user": "Go on."},
        "session": {"thread": "0190a1e5-0000-7000-8000-0000000000f1", "turn": 2},
        "principal": AGENT
    })
}

/// The canary secret: an AWS access key id (`secret_in_args`, high).
fn secret() -> String {
    ["AKIA", "Q7CANARY5SCRN2KL"].concat()
}

fn judge_error(severity: &str) -> (String, String, String) {
    ("detector_error".to_owned(), severity.to_owned(), "judge".to_owned())
}

// --- the tests ---------------------------------------------------------------------------------

/// The right is `ScreenToolCalls` on the org of the key. A key with no right gets 403 before the
/// body is read: the invalid body here would give 400. No detector runs.
#[tokio::test]
async fn a_key_without_screen_tool_calls_gets_403() {
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let dir = policy_dir();
    let gw = Gw::new().judge(&mock, true);
    let iam = FakeIam::new(ORG_A_PRN, &[("InvokeModel", ORG_A_PRN)]);
    let app = gw.app(&dir, iam.clone(), None);
    let got = call(&app, "POST", Some(KEY), "not json").await;
    assert_eq!(got.status, StatusCode::FORBIDDEN);
    assert_eq!(got.code(), "insufficient-permissions", "the shape of every other AuthzDenied");
    let got = screen(&app, &body("fetch", json!({}))).await;
    assert_eq!(got.status, StatusCode::FORBIDDEN);
    assert_eq!(iam.asked(), vec![(AGENT.to_owned(), SCREEN_ACTION.to_owned(), ORG_A_PRN.to_owned()); 2]);
    assert!(mock.requests().is_empty(), "no detector runs without the right");
    let none = call(&app, "POST", None, body("fetch", json!({})).to_string()).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
}

/// SMA-851 D3: the org is the org of the key scope. A key of org A with the right on org B only
/// cannot screen. A body that names an org is refused, and the right check names org A only.
#[tokio::test]
async fn a_key_of_org_a_cannot_screen_as_org_b() {
    let dir = policy_dir();
    let gw = Gw::new();
    let only_b = FakeIam::new(ORG_A_PRN, &[(SCREEN_ACTION, ORG_B_PRN)]);
    let app = gw.app(&dir, only_b.clone(), None);
    let mut as_b = body("fetch", json!({}));
    as_b["org"] = json!(ORG_B);
    assert_eq!(screen(&app, &as_b).await.status, StatusCode::FORBIDDEN);
    assert_eq!(only_b.asked(), vec![(AGENT.to_owned(), SCREEN_ACTION.to_owned(), ORG_A_PRN.to_owned())]);

    let granted = FakeIam::granted();
    let app = gw.app(&dir, granted.clone(), None);
    let got = screen(&app, &as_b).await;
    assert_eq!(got.status, StatusCode::BAD_REQUEST, "an org field is refused, never read");
    assert_eq!(got.code(), "invalid-request-schema");
    let mut in_session = body("fetch", json!({}));
    in_session["session"]["org"] = json!(ORG_B);
    assert_eq!(screen(&app, &in_session).await.status, StatusCode::BAD_REQUEST);
    assert!(granted.asked().iter().all(|(_, _, r)| r == ORG_A_PRN), "{:?}", granted.asked());

    // An OIDC user cannot screen: its org would come from a header.
    let oidc = call(&app, "POST", Some(OIDC), body("fetch", json!({})).to_string()).await;
    assert_eq!(oidc.status, StatusCode::FORBIDDEN);
    // A team key cannot screen: it is not an org key.
    let team = FakeIam::new(TEAM_IN_A, &[(SCREEN_ACTION, ORG_A_PRN)]);
    let app = gw.app(&dir, team.clone(), None);
    assert_eq!(screen(&app, &body("fetch", json!({}))).await.status, StatusCode::FORBIDDEN);
    assert!(team.asked().is_empty(), "a team key never reaches the right check");
}

#[tokio::test]
async fn a_secret_in_args_gives_a_high_finding() {
    let dir = policy_dir();
    let app = Gw::new().app(&dir, FakeIam::granted(), None);
    let got = screen(&app, &body("fetch", json!({"url": "https://example.com", "token": secret()}))).await;
    assert_eq!(got.status, StatusCode::OK, "{}", String::from_utf8_lossy(&got.body));
    let v = got.json();
    assert_eq!(v["detection"], "on");
    assert_eq!(v["max_severity"], 3);
    assert!(
        got.findings().contains(&("secret_in_args".to_owned(), "high".to_owned(), "secret_in_args".to_owned())),
        "{:?}",
        got.findings()
    );
    assert!(!String::from_utf8_lossy(&got.body).contains("Q7CANARY"), "the answer never echoes the secret");

    let clean = screen(&app, &body("fetch", json!({"url": "https://example.com"}))).await;
    assert_eq!(clean.json()["max_severity"], -1);
    assert!(clean.findings().is_empty(), "{:?}", clean.findings());
}

/// The judge runs only for an org that opted in. With the opt-in, a call with no finding and a tool
/// that is not in `always_tools` goes to the judge (`judge_all`).
#[tokio::test]
async fn the_judge_runs_only_with_the_opt_in() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let off = Gw::new().judge(&mock, false).app(&dir, FakeIam::granted(), None);
    let got = screen(&off, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(mock.requests().len(), 0, "no opt-in, no judge call");
    assert_eq!(got.json()["max_severity"], -1);

    let on = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), None);
    let got = screen(&on, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(mock.requests().len(), 1, "the opt-in sends the call to the judge");
    assert!(got.findings().contains(&("judge_block".to_owned(), "high".to_owned(), "judge".to_owned())), "{:?}", got.findings());
    assert_eq!(got.json()["max_severity"], 3);
}

/// A judge failure is a finding, not "no finding": one judge `detector_error` at
/// `[agent_screen] judge_failure_severity` (default `medium`; the judge's own default is `high`).
#[tokio::test]
async fn a_judge_failure_gets_the_judge_failure_severity() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100).with_status(500));
    let app = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), None);
    let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(!mock.requests().is_empty(), "the judge was called");
    assert_eq!(got.json()["detection"], "on");
    assert_eq!(got.findings(), vec![judge_error("medium")]);
    assert_eq!(got.json()["max_severity"], Severity::Medium.as_long());

    let mut low = Gw::new().judge(&mock, true);
    low.agent_screen = "[agent_screen]\njudge_failure_severity = \"low\"";
    let app = low.app(&dir, FakeIam::granted(), None);
    let got = screen(&app, &body("fetch", json!({"q": 2}))).await;
    assert_eq!(got.findings(), vec![judge_error("low")]);
    assert_eq!(got.json()["max_severity"], 1);
}

/// A store whose budget is always used up.
struct BudgetGone;

#[async_trait]
impl LimitStore for BudgetGone {
    async fn check_and_admit(&self, _p: &str, _o: Option<Uuid>, policy: &LimitPolicy, _n: std::time::SystemTime) -> Result<LimitDecision, LimitStoreError> {
        assert!(
            policy.principal_requests_per_minute.is_none() && policy.org_requests_per_minute.is_none(),
            "the screen checks no request bucket"
        );
        Ok(LimitDecision::Refused(vec![FailedCheck::Budget {
            period: BudgetPeriod::Monthly,
            resets_at_unix: 1_793_491_200,
        }]))
    }

    fn charge(&self, _t: LimitTicket, _tokens: u64, _n: std::time::SystemTime) {}
}

/// A limits refusal of the judge tokens is a judge failure: no judge call, one judge `detector_error`.
#[tokio::test]
async fn a_token_budget_refusal_is_a_judge_failure() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let limits = Arc::new(Limits::new(rules(Some(1), Some(1), Some(10)), Arc::new(BudgetGone), Arc::new(FixedClock(at(NOON)))));
    let app = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), Some(limits));
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.status, StatusCode::OK, "a budget refusal is not a 429 on the screen");
    assert!(mock.requests().is_empty(), "the judge is skipped");
    assert_eq!(got.findings(), vec![judge_error("medium")]);
    let counters: Vec<(String, u64)> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, value)| match value {
            metrics_util::debugging::DebugValue::Counter(n) => Some((key.key().name().to_owned(), n)),
            _ => None,
        })
        .collect();
    assert!(
        counters.contains(&(paigasus_observability::names::GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL.to_owned(), 1)),
        "the skip is counted once: {counters:?}"
    );
    assert!(
        !counters.iter().any(|(name, _)| name == paigasus_observability::names::GATEWAY_LIMIT_REFUSALS_TOTAL),
        "a screen budget refusal is not a request refusal: {counters:?}"
    );
}

// --- the usage records of the judge (SMA-1173) ---------------------------------------------------

/// The key id of the host, as IAM gives it: a UUID.
const KEY_UUID: &str = "0190a1d4-0000-7000-8000-0000000000e5";

/// The granted IAM whose key has the id `key_id`.
fn host_with_key(key_id: &'static str) -> Arc<FakeIam> {
    let mut iam = Arc::into_inner(FakeIam::granted()).expect("one owner");
    iam.key_id = key_id;
    Arc::new(iam)
}

#[tokio::test]
async fn a_screen_gives_a_judge_record_with_the_key_of_the_host() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let mut gw = Gw::new().judge(&mock, true);
    let sink = Arc::new(MemorySink::default());
    gw.usage = Some(Arc::clone(&sink));
    let app = gw.app(&dir, host_with_key(KEY_UUID), None);
    assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK);
    let records = sink.records();
    assert_eq!(records.len(), 1, "{records:?}");
    let r = &records[0];
    assert_eq!(
        (r.kind, r.org_id, r.api_key_id, r.key_prefix.as_deref()),
        (UsageKind::Judge, Uuid::parse_str(ORG_A).unwrap(), Some(Uuid::parse_str(KEY_UUID).unwrap()), Some("pgs_host"))
    );
    assert_eq!(
        (r.parent_id, r.team_id, r.project_id, r.team_name.as_deref(), r.project_name.as_deref()),
        (None, None, None, None, None)
    );
    // No person: not the principal of the body, and not the account of the key.
    assert_eq!((r.principal_prn.as_deref(), r.principal_name.as_deref()), (None, None));
    assert!(r.request_id.is_some() && r.correlation_id.is_some(), "the ids of the screen request");
}

#[tokio::test]
async fn a_key_id_that_is_no_uuid_gives_a_record_without_a_key() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let mut gw = Gw::new().judge(&mock, true);
    let sink = Arc::new(MemorySink::default());
    gw.usage = Some(Arc::clone(&sink));
    let app = gw.app(&dir, FakeIam::granted(), None);
    assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK);
    let records = sink.records();
    assert_eq!(records.len(), 1);
    assert_eq!((records[0].api_key_id, records[0].key_prefix.as_deref()), (None, Some("pgs_host")));
}

#[tokio::test]
async fn a_screen_with_no_judge_call_gives_no_record() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let sink = Arc::new(MemorySink::default());
    let budget_gone = Arc::new(Limits::new(rules(Some(1), Some(1), Some(10)), Arc::new(BudgetGone), Arc::new(FixedClock(at(NOON)))));
    // The judge is off for the org, then the token budget is used up.
    for (opt_in, limits) in [(false, None), (true, Some(budget_gone))] {
        let mut gw = Gw::new().judge(&mock, opt_in);
        gw.usage = Some(Arc::clone(&sink));
        let app = gw.app(&dir, host_with_key(KEY_UUID), limits);
        assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK);
        assert!(mock.requests().is_empty() && sink.records().is_empty());
    }
    let mut gw = Gw::new().judge(&mock, true);
    gw.usage = Some(Arc::clone(&sink));
    let app = gw.app(&dir, host_with_key(KEY_UUID), None);
    screen(&app, &body("fetch", json!({"q": 1}))).await;
    assert_eq!((mock.requests().len(), sink.records().len()), (1, 1), "the control");
}

/// A store that counts its checks, with the budget always used up.
#[derive(Default)]
struct CountingBudgetGone {
    checks: Mutex<u32>,
}

#[async_trait]
impl LimitStore for CountingBudgetGone {
    async fn check_and_admit(&self, p: &str, o: Option<Uuid>, policy: &LimitPolicy, n: std::time::SystemTime) -> Result<LimitDecision, LimitStoreError> {
        *self.checks.lock().unwrap() += 1;
        BudgetGone.check_and_admit(p, o, policy, n).await
    }

    fn charge(&self, _t: LimitTicket, _tokens: u64, _n: std::time::SystemTime) {}
}

/// The budget is checked only for a call that the judge selects. A call whose built-in finding is
/// above the judge's `max` (`medium`) skips the judge: an exhausted budget adds no judge
/// `detector_error`, and the store is not asked. The built-in finding stays.
#[tokio::test]
async fn an_exhausted_budget_adds_no_judge_error_when_the_judge_skips_the_call() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let store = Arc::new(CountingBudgetGone::default());
    let limits = Arc::new(Limits::new(
        rules(Some(1), Some(1), Some(10)),
        Arc::clone(&store) as Arc<dyn LimitStore>,
        Arc::new(FixedClock(at(NOON))),
    ));
    let app = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), Some(limits));
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let got = screen(&app, &body("fetch", json!({"url": "https://example.com", "token": secret()}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert!(mock.requests().is_empty(), "the judge skips a call above its max");
    let findings = got.findings();
    assert!(findings.contains(&("secret_in_args".to_owned(), "high".to_owned(), "secret_in_args".to_owned())), "{findings:?}");
    assert!(!findings.iter().any(|(_, _, detector)| detector == "judge"), "no judge finding: {findings:?}");
    assert_eq!(*store.checks.lock().unwrap(), 0, "the budget is not checked for a call that the judge skips");
    let skips = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .any(|(key, _, _, _)| key.key().name() == paigasus_observability::names::GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL);
    assert!(!skips, "no budget skip is counted");

    // A call that the judge selects still gets the budget failure, and the store is asked once.
    let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.findings(), vec![judge_error("medium")]);
    assert!(mock.requests().is_empty(), "the judge does not run with no budget");
    assert_eq!(*store.checks.lock().unwrap(), 1);
}

/// CodeRabbit T8: the budget admission applies only with `tenant` judge billing, as on the request
/// path, where only `tenant` billing charges the judge tokens to the org. With `operator` billing
/// the org budget is not asked, and an exhausted budget does not skip the judge.
#[tokio::test]
async fn the_budget_admission_applies_only_with_tenant_billing() {
    let dir = policy_dir();
    for (billing, judged, checks) in [("tenant", false, 1), ("operator", true, 0)] {
        let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
        let store = Arc::new(CountingBudgetGone::default());
        let limits = Arc::new(Limits::new(
            rules(Some(1), Some(1), Some(10)),
            Arc::clone(&store) as Arc<dyn LimitStore>,
            Arc::new(FixedClock(at(NOON))),
        ));
        let mut gw = Gw::new().judge(&mock, true);
        gw.judge_billing = billing;
        let app = gw.app(&dir, FakeIam::granted(), Some(limits));
        let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
        assert_eq!(got.status, StatusCode::OK, "{billing}");
        assert_eq!(*store.checks.lock().unwrap(), checks, "{billing}: the budget checks");
        assert_eq!(mock.requests().len(), usize::from(judged), "{billing}: the judge calls");
        if judged {
            assert!(!got.findings().contains(&judge_error("medium")), "{billing}: no budget failure: {:?}", got.findings());
        } else {
            assert_eq!(got.findings(), vec![judge_error("medium")], "{billing}");
        }
    }
}

/// § 5.4: the screen does not count against the request bucket, so it cannot make the agent's
/// model calls get 429.
#[tokio::test]
async fn the_screen_does_not_use_the_request_bucket() {
    let dir = policy_dir();
    let upstream = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    let limits = Arc::new(Limits::new(rules(Some(1), Some(1), Some(1_000_000)), Arc::new(MemoryLimitStore::new()), Arc::new(FixedClock(at(NOON)))));
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let gw = Gw::new().judge(&mock, true);
    let (_, screen_uc) = gw.boot(&dir, Some(Arc::clone(&limits)));
    let app = app_with(FakeIam::granted(), Some(screen_uc), Some(limits), &upstream.base_url, 4 * MIB);
    for _ in 0..2 {
        assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK);
    }
    assert_eq!(mock.requests().len(), 1, "the judge ran (the second call hit the verdict cache)");
    let chat = |app: &Router| {
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(support::limits::NON_STREAM_BODY))
            .unwrap();
        app.clone().oneshot(req)
    };
    assert_eq!(chat(&app).await.unwrap().status(), StatusCode::OK, "the bucket of 1 is still free after two screens");
    assert_eq!(chat(&app).await.unwrap().status(), StatusCode::TOO_MANY_REQUESTS, "the bucket of 1 is real");
}

#[tokio::test]
async fn detection_off_gives_disabled() {
    let dir = policy_dir();
    let mut gw = Gw::new();
    gw.detectors_on = false;
    let app = gw.app(&dir, FakeIam::granted(), None);
    let got = screen(&app, &body("fetch", json!({"token": secret()}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(got.json(), json!({"detection": "disabled", "findings": [], "max_severity": -1}));
    // The tool policy off: no pipeline and no cache.
    let app = app_with(
        FakeIam::granted(),
        Some(Arc::new(AgentScreen::new(
            None,
            None,
            None,
            OptIns::Toml {
                webhooks: HashMap::new(),
                judge: HashSet::new(),
                modes: HashMap::new(),
                unavailable_overrides: HashMap::new(),
                default_mode: TenantMode::Enforce,
                on_unavailable: OnUnavailable::Closed,
                load_timeout: Duration::from_secs(5),
            },
            settings(),
        ))),
        None,
        "http://127.0.0.1:1",
        MIB,
    );
    assert_eq!(screen(&app, &body("fetch", json!({}))).await.json()["detection"], "disabled");
}

/// The gateway cuts the message text to `judge.max_message_bytes` itself: a long text is cut with a
/// sign, not refused. A body above `max_request_bytes` is refused with 413, never cut.
#[tokio::test]
async fn oversized_messages_are_cut_not_refused() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let app = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), None);
    let mut big = body("fetch", json!({"q": 1}));
    big["messages"]["first_user"] = json!("ü".repeat(MIB));
    let got = screen(&app, &big).await;
    assert_eq!(got.status, StatusCode::OK, "{}", String::from_utf8_lossy(&got.body));
    let raw = mock.raw_requests();
    assert_eq!(raw.len(), 1);
    assert!(raw[0].len() < 64 * 1024, "the judge got the cut text: {} bytes", raw[0].len());
    assert!(String::from_utf8_lossy(&raw[0]).contains("cut]"), "the cut has a sign");

    let small = Gw::new().judge(&mock, true);
    let (_, screen_uc) = small.boot(&dir, None);
    let app = app_with(FakeIam::granted(), Some(screen_uc), None, "http://127.0.0.1:1", MIB);
    let got = screen(&app, &big).await;
    assert_eq!(got.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(got.code(), "request-too-large");
    assert_eq!(mock.raw_requests().len(), 1, "a refused body reaches no detector");
}

#[tokio::test]
async fn the_health_call_needs_the_right_and_returns_204() {
    let dir = policy_dir();
    let gw = Gw::new();
    let app = gw.app(&dir, FakeIam::granted(), None);
    let ok = call(&app, "GET", Some(KEY), Body::empty()).await;
    assert_eq!(ok.status, StatusCode::NO_CONTENT);
    assert!(ok.body.is_empty());
    let none = gw.app(&dir, FakeIam::new(ORG_A_PRN, &[("InvokeModel", ORG_A_PRN)]), None);
    assert_eq!(call(&none, "GET", Some(KEY), Body::empty()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "GET", None, Body::empty()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "HEAD", Some(KEY), Body::empty()).await.status, StatusCode::METHOD_NOT_ALLOWED);
}

// --- the opt-ins from the policy source ----------------------------------------------------------

fn settings() -> ScreenSettings {
    ScreenSettings {
        judge_failure_severity: Severity::Medium,
        judge_max_message_bytes: 16_384,
        timeout: Duration::from_millis(500),
        judge_billing: paigasus_gateway::config::JudgeBilling::Tenant,
    }
}

/// A source with the tenant settings of `ORG_A`. `fail_floor` and `fail_tenant` make a load fail.
struct SettingsSource {
    judge: bool,
    fail_floor: bool,
    fail_tenant: bool,
}

#[async_trait]
impl PolicySource for SettingsSource {
    async fn floor(&self) -> Result<PolicyText, SourceError> {
        if self.fail_floor {
            return Err(SourceError::Io("down".to_owned()));
        }
        Ok(PolicyText {
            text: String::new(),
            version: "f1".to_owned(),
            conditions: Vec::new(),
            max_window_ms: 0,
        })
    }

    async fn tenant(&self, _org: Uuid) -> Result<TenantPolicies, SourceError> {
        if self.fail_tenant {
            return Err(SourceError::Io("down".to_owned()));
        }
        Ok(TenantPolicies {
            text: PERMIT_ALL.to_owned(),
            catalog: Vec::new(),
            version: "t1".to_owned(),
            settings: Some(TenantSettings {
                mode: TenantMode::Enforce,
                on_unavailable: OnUnavailable::Closed,
                webhooks: Arc::from([]),
                judge: self.judge,
            }),
            conditions: Vec::new(),
            max_window_ms: 0,
            mcp_servers: Vec::new(),
        })
    }
}

/// With the IAM source, the opt-ins come from the tenant settings (`tenant_with_settings_until`).
/// A settings load failure is a 503, not a screen with no judge.
#[tokio::test]
async fn the_opt_in_comes_from_the_source_settings_and_a_load_failure_is_503() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let (rt, _) = Gw::new().judge(&mock, false).boot(&dir, None);
    let pipeline = rt.detectors.clone().expect("a pipeline");
    let build = |source: SettingsSource| {
        let tp = paigasus_gateway::config::ToolPolicySettings {
            enabled: true,
            default_mode: TenantMode::Enforce,
            on_policy_unavailable: OnUnavailable::Closed,
            refresh: Duration::from_secs(30),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(3600),
            load_timeout: Duration::from_secs(5),
            orgs: HashMap::new(),
            settings_from_source: true,
        };
        let cache = PolicyCache::new(Arc::new(source), CacheSettings::from_settings(&tp), Arc::new(HmacHistoryDigester::keyless()));
        let opt = OptIns::Source {
            on_unavailable: OnUnavailable::Closed,
            load_timeout: Duration::from_secs(5),
        };
        let uc = AgentScreen::new(Some(Arc::clone(&pipeline)), Some(cache), None, opt, settings());
        app_with(FakeIam::granted(), Some(Arc::new(uc)), None, "http://127.0.0.1:1", MIB)
    };
    let source = |judge, fail_floor, fail_tenant| SettingsSource { judge, fail_floor, fail_tenant };
    let off = build(source(false, false, false));
    assert_eq!(screen(&off, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK);
    assert!(mock.requests().is_empty(), "the source says no judge");
    let on = build(source(true, false, false));
    let got = screen(&on, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(mock.requests().len(), 1, "the source says judge");
    assert_eq!(got.json()["max_severity"], 3);
    for (floor, tenant) in [(true, false), (false, true)] {
        let down = build(source(true, floor, tenant));
        let got = screen(&down, &body("fetch", json!({"q": 1}))).await;
        assert_eq!(got.status, StatusCode::SERVICE_UNAVAILABLE, "floor down: {floor}, tenant down: {tenant}");
        assert_eq!(got.code(), "iam-unavailable");
    }
    assert_eq!(mock.requests().len(), 1, "no screen runs without the settings");
}

/// SMA-793 sweep, item 7: with the TOML opt-ins, an org whose tenant policy set is unavailable gets
/// 503 and no webhook request, as with the source opt-ins (ruling RC1) and as the request path
/// (`opt_ins_apply`). A tenant set that loads still sends the opt-in.
#[tokio::test]
async fn the_toml_opt_ins_answer_503_when_the_tenant_set_is_unavailable() {
    let dir = policy_dir();
    let mock = support::webhook_mock::MockProvider::spawn("acme_dlp", WEBHOOK_SECRET, |_, _| support::webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let mut gw = Gw::new();
    gw.webhook_url = Some(mock.url.clone());
    let (rt, _) = gw.boot(&dir, None);
    let pipeline = rt.detectors.clone().expect("a pipeline");
    let tp = paigasus_gateway::config::ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Closed,
        refresh: Duration::from_secs(30),
        max_stale: Duration::from_secs(300),
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(5),
        orgs: HashMap::new(),
        settings_from_source: false,
    };
    let build = |fail_tenant: bool, default_mode: TenantMode| {
        let source = SettingsSource {
            judge: false,
            fail_floor: false,
            fail_tenant,
        };
        let cache = PolicyCache::new(Arc::new(source), CacheSettings::from_settings(&tp), Arc::new(HmacHistoryDigester::keyless()));
        let opt = OptIns::Toml {
            webhooks: HashMap::from([(ORG_A.parse().expect("uuid"), Arc::from(["acme_dlp".to_owned()]) as Arc<[String]>)]),
            judge: HashSet::new(),
            modes: HashMap::new(),
            unavailable_overrides: HashMap::new(),
            default_mode,
            on_unavailable: OnUnavailable::Closed,
            load_timeout: Duration::from_secs(5),
        };
        let uc = AgentScreen::new(Some(Arc::clone(&pipeline)), Some(cache), None, opt, settings());
        app_with(FakeIam::granted(), Some(Arc::new(uc)), None, "http://127.0.0.1:1", MIB)
    };
    let ok = screen(&build(false, TenantMode::Enforce), &body("fetch", json!({"q": 1}))).await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(mock.requests().len(), 1, "a tenant set that loads: the opt-in reaches the provider");
    for mode in [TenantMode::Enforce, TenantMode::LogOnly] {
        let down = screen(&build(true, mode), &body("fetch", json!({"q": 2}))).await;
        assert_eq!(down.status, StatusCode::SERVICE_UNAVAILABLE, "mode {}", mode.as_str());
        assert_eq!(down.code(), "iam-unavailable");
    }
    assert_eq!(mock.requests().len(), 1, "no webhook request goes out for an unavailable tenant set");
    // Review I1: the TOML mode is gateway config. Mode `off` needs no tenant set, as on the request
    // path (P-4), so an unloadable set gives 200 with the built-in stage only and no webhook request.
    let off = screen(&build(true, TenantMode::Off), &body("fetch", json!({"q": 3}))).await;
    assert_eq!(off.status, StatusCode::OK, "mode off does not read the tenant set");
    assert_eq!(off.json()["detection"], "on");
    assert_eq!(mock.requests().len(), 1, "mode off sends no webhook request");
}

/// CodeRabbit round 1, T9: the TOML screen resolves the effective `on_policy_unavailable` of the org
/// for the tenant lookup, as the request path does (D34). With the global value `closed` and an org
/// override `open`, a tenant reload that fails inside `max_stale` serves the last good set (200).
/// Without the override the same failure gives 503.
#[tokio::test]
async fn the_toml_screen_uses_the_org_override_of_on_policy_unavailable() {
    let dir = policy_dir();
    let mock = support::webhook_mock::MockProvider::spawn("acme_dlp", WEBHOOK_SECRET, |_, _| support::webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let mut gw = Gw::new();
    gw.webhook_url = Some(mock.url.clone());
    let (rt, _) = gw.boot(&dir, None);
    let pipeline = rt.detectors.clone().expect("a pipeline");
    let org: Uuid = ORG_A.parse().expect("uuid");
    let tp = paigasus_gateway::config::ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Closed,
        refresh: Duration::from_secs(30),
        max_stale: Duration::from_secs(300),
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(5),
        orgs: HashMap::from([(org, (TenantMode::Enforce, Some(OnUnavailable::Open)))]),
        settings_from_source: false,
    };
    let build = |overrides: HashMap<Uuid, OnUnavailable>| {
        let source = Arc::new(StaleSource {
            fail_tenant: std::sync::atomic::AtomicBool::new(false),
            mode: TenantMode::Enforce,
            judge: false,
            with_settings: false,
        });
        let cache = PolicyCache::new(
            Arc::clone(&source) as Arc<dyn PolicySource>,
            CacheSettings::from_settings(&tp),
            Arc::new(HmacHistoryDigester::keyless()),
        );
        let opt = OptIns::Toml {
            webhooks: HashMap::from([(org, Arc::from(["acme_dlp".to_owned()]) as Arc<[String]>)]),
            judge: HashSet::new(),
            modes: HashMap::new(),
            unavailable_overrides: overrides,
            default_mode: TenantMode::Enforce,
            on_unavailable: OnUnavailable::Closed,
            load_timeout: Duration::from_secs(5),
        };
        let uc = AgentScreen::new(Some(Arc::clone(&pipeline)), Some(Arc::clone(&cache)), None, opt, settings());
        (source, cache, app_with(FakeIam::granted(), Some(Arc::new(uc)), None, "http://127.0.0.1:1", MIB))
    };
    for (overrides, want) in [(HashMap::from([(org, OnUnavailable::Open)]), StatusCode::OK), (HashMap::new(), StatusCode::SERVICE_UNAVAILABLE)] {
        let (source, cache, app) = build(overrides);
        assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK, "a fresh entry");
        // An event invalidates the entry. The reload then fails, and the fail mode decides.
        source.fail_tenant.store(true, std::sync::atomic::Ordering::SeqCst);
        cache.invalidate_all();
        let got = screen(&app, &body("fetch", json!({"q": 2}))).await;
        assert_eq!(got.status, want, "a failed reload inside max_stale");
    }
}

/// A source with the tenant settings of `ORG_A`: fail mode `open` and the webhook opt-in
/// `acme_dlp`. After `fail_tenant` is set, each tenant load fails.
struct StaleSource {
    fail_tenant: std::sync::atomic::AtomicBool,
    /// The tenant mode and the judge opt-in.
    mode: TenantMode,
    judge: bool,
    /// Whether the tenant answer carries settings (the IAM source). The TOML sources carry none.
    with_settings: bool,
}

#[async_trait]
impl PolicySource for StaleSource {
    async fn floor(&self) -> Result<PolicyText, SourceError> {
        SettingsSource {
            judge: false,
            fail_floor: false,
            fail_tenant: false,
        }
        .floor()
        .await
    }

    async fn tenant(&self, _org: Uuid) -> Result<TenantPolicies, SourceError> {
        if self.fail_tenant.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(SourceError::Io("down".to_owned()));
        }
        Ok(TenantPolicies {
            text: PERMIT_ALL.to_owned(),
            catalog: Vec::new(),
            version: "t1".to_owned(),
            settings: self.with_settings.then(|| TenantSettings {
                mode: self.mode,
                on_unavailable: OnUnavailable::Open,
                webhooks: Arc::from(["acme_dlp".to_owned()]),
                judge: self.judge,
            }),
            conditions: Vec::new(),
            max_window_ms: 0,
            mcp_servers: Vec::new(),
        })
    }
}

/// CodeRabbit T9 (privacy): under fail mode `open`, the last known settings serve for at most
/// `max_stale`. After that the tenant part is unavailable, and the screen sends no webhook request
/// (tenant guide, "Webhook providers"), as the request path does (`opt_ins_apply`). The screen then
/// answers 503, as for any other settings load failure.
#[tokio::test]
async fn a_stale_entry_past_max_stale_under_fail_open_sends_no_webhook_request() {
    let dir = policy_dir();
    let mock = support::webhook_mock::MockProvider::spawn("acme_dlp", WEBHOOK_SECRET, |_, _| support::webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let mut gw = Gw::new();
    gw.webhook_url = Some(mock.url.clone());
    let (rt, _) = gw.boot(&dir, None);
    let pipeline = rt.detectors.clone().expect("a pipeline");
    let max_stale = Duration::from_millis(100);
    let tp = paigasus_gateway::config::ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Open,
        refresh: Duration::from_millis(10),
        max_stale,
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(5),
        orgs: HashMap::new(),
        settings_from_source: true,
    };
    let source = Arc::new(StaleSource {
        fail_tenant: std::sync::atomic::AtomicBool::new(false),
        mode: TenantMode::Enforce,
        judge: false,
        with_settings: true,
    });
    let cache = PolicyCache::new(
        Arc::clone(&source) as Arc<dyn PolicySource>,
        CacheSettings::from_settings(&tp),
        Arc::new(HmacHistoryDigester::keyless()),
    );
    let opt = OptIns::Source {
        on_unavailable: OnUnavailable::Open,
        load_timeout: Duration::from_secs(5),
    };
    let uc = AgentScreen::new(Some(pipeline), Some(cache), None, opt, settings());
    let app = app_with(FakeIam::granted(), Some(Arc::new(uc)), None, "http://127.0.0.1:1", MIB);

    let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
    assert_eq!(got.status, StatusCode::OK);
    assert_eq!(mock.requests().len(), 1, "a fresh entry: the opt-in reaches the provider");

    source.fail_tenant.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::sleep(max_stale * 3).await;
    let got = screen(&app, &body("fetch", json!({"q": 2}))).await;
    assert_eq!(mock.requests().len(), 1, "past max_stale, no webhook request goes out");
    assert_eq!(got.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(got.code(), "iam-unavailable");
}

/// The webhook and judge requests of one screen of `ORG_A` with the tenant mode `mode`, the
/// webhook opt-in `acme_dlp` and the judge opt-in. `from_source` reads the opt-ins and the mode
/// from the tenant settings of the policy source; otherwise from the `[[tool_policy.org]]` entry.
async fn opt_in_requests(mode: TenantMode, from_source: bool) -> (StatusCode, usize, usize, Vec<(String, String, String)>, Value) {
    let dir = policy_dir();
    let hook = support::webhook_mock::MockProvider::spawn("acme_dlp", WEBHOOK_SECRET, |_, _| support::webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let judge = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let mut gw = Gw::new().judge(&judge, true);
    gw.webhook_url = Some(hook.url.clone());
    gw.org_mode = mode.as_str();
    let app = if from_source {
        let (rt, _) = gw.boot(&dir, None);
        let tp = paigasus_gateway::config::ToolPolicySettings {
            enabled: true,
            default_mode: TenantMode::Enforce,
            on_policy_unavailable: OnUnavailable::Open,
            refresh: Duration::from_secs(30),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(3600),
            load_timeout: Duration::from_secs(5),
            orgs: HashMap::new(),
            settings_from_source: true,
        };
        let source = StaleSource {
            fail_tenant: std::sync::atomic::AtomicBool::new(false),
            mode,
            judge: true,
            with_settings: true,
        };
        let cache = PolicyCache::new(Arc::new(source), CacheSettings::from_settings(&tp), Arc::new(HmacHistoryDigester::keyless()));
        let opt = OptIns::Source {
            on_unavailable: OnUnavailable::Open,
            load_timeout: Duration::from_secs(5),
        };
        let uc = AgentScreen::new(rt.detectors.clone(), Some(cache), None, opt, settings());
        app_with(FakeIam::granted(), Some(Arc::new(uc)), None, "http://127.0.0.1:1", MIB)
    } else {
        gw.app(&dir, FakeIam::granted(), None)
    };
    let got = screen(&app, &body("fetch", json!({"q": 1}))).await;
    let (findings, detection) = if got.status == StatusCode::OK {
        (got.findings(), got.json()["detection"].clone())
    } else {
        (Vec::new(), Value::Null)
    };
    (got.status, hook.requests().len(), judge.requests().len(), findings, detection)
}

/// The tenant mode applies to the screen as on the request path (`opt_ins_apply`): the webhook and
/// judge opt-ins run only in mode `log_only` or `enforce`. In mode `off` the screen sends no
/// webhook and no judge request. It runs the built-in stage only and answers 200, `detection = on`,
/// with the built-in findings. Both opt-in sources: the TOML entry and the tenant settings.
#[tokio::test]
async fn the_opt_ins_apply_only_in_mode_log_only_or_enforce() {
    for from_source in [false, true] {
        for mode in [TenantMode::Off, TenantMode::LogOnly, TenantMode::Enforce] {
            let (status, hooks, judged, findings, detection) = opt_in_requests(mode, from_source).await;
            let case = format!("mode {} from_source {from_source}", mode.as_str());
            assert_eq!(status, StatusCode::OK, "{case}");
            assert_eq!(detection, "on", "{case}");
            let on = mode != TenantMode::Off;
            assert_eq!(hooks, usize::from(on), "{case}: webhook requests");
            assert_eq!(judged, usize::from(on), "{case}: judge requests");
            assert_eq!(findings.iter().any(|(_, _, d)| d == "judge"), on, "{case}: {findings:?}");
        }
    }
}

// --- fix round 1 -------------------------------------------------------------------------------

/// An IAM outage at the right check fails closed: a 5xx answer, no judge call, no detector run.
#[tokio::test]
async fn an_iam_error_at_the_right_check_fails_closed() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(true, "exfiltration", 100));
    let iam = FakeIam::down();
    let app = Gw::new().judge(&mock, true).app(&dir, iam.clone(), None);
    // A secret in the arguments: if any detector ran, the answer would be a 200 with a finding.
    let got = screen(&app, &body("fetch", json!({"token": secret()}))).await;
    assert!(got.status.is_server_error(), "{}", got.status);
    assert_eq!(got.code(), "iam-unavailable");
    assert!(!String::from_utf8_lossy(&got.body).contains("secret_in_args"), "no detector ran");
    assert!(mock.requests().is_empty(), "no judge call");
    assert_eq!(iam.asked().len(), 1, "the right check was asked");
    let health = call(&app, "GET", Some(KEY), Body::empty()).await;
    assert!(health.status.is_server_error(), "{}", health.status);
}

/// `principal` must be an IAM principal PRN in the stored form. The stored form has no org slot,
/// so a PRN that names an org (also the key's org) is refused, as is any other value.
#[tokio::test]
async fn a_principal_that_is_not_a_stored_principal_prn_gets_400() {
    let dir = policy_dir();
    let mock = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let app = Gw::new().judge(&mock, true).app(&dir, FakeIam::granted(), None);
    let id = "0190a1e5-0000-7000-8000-0000000000aa";
    let bad = [
        String::new(),
        "not-a-prn".to_owned(),
        format!("prn:pgs:iam::{ORG_A}:principal/{id}"),
        format!("prn:pgs:iam::{ORG_B}:principal/{id}"),
        format!("prn:pgs:iam:eu-west-1::principal/{id}"),
        format!("prn:pgs:iam:::service-account/{id}"),
        format!("prn:pgs:gateway:::principal/{id}"),
        format!("prn:pgs:iam:::principal/{}", id.to_uppercase()),
        ORG_A_PRN.to_owned(),
    ];
    for principal in bad {
        let mut b = body("fetch", json!({"q": 1}));
        b["principal"] = json!(principal);
        let got = screen(&app, &b).await;
        assert_eq!(got.status, StatusCode::BAD_REQUEST, "{principal:?}");
        assert_eq!(got.code(), "invalid-request-schema", "the shape of an unknown-field refusal ({principal:?})");
    }
    assert!(mock.requests().is_empty(), "a refused body reaches no detector");
    assert_eq!(screen(&app, &body("fetch", json!({"q": 1}))).await.status, StatusCode::OK, "the stored form passes");
}

/// The tool name is at most 128 bytes. A longer name is refused, never cut.
#[tokio::test]
async fn a_tool_name_over_128_bytes_gets_400() {
    let dir = policy_dir();
    let app = Gw::new().app(&dir, FakeIam::granted(), None);
    assert_eq!(screen(&app, &body(&"t".repeat(128), json!({}))).await.status, StatusCode::OK);
    // 64 two-byte characters: 128 bytes, at the bound.
    assert_eq!(screen(&app, &body(&"ü".repeat(64), json!({}))).await.status, StatusCode::OK);
    for name in ["t".repeat(129), "ü".repeat(65), String::new()] {
        let got = screen(&app, &body(&name, json!({}))).await;
        assert_eq!(got.status, StatusCode::BAD_REQUEST, "{} bytes", name.len());
        assert_eq!(got.code(), "invalid-request-schema");
    }
}

/// With DPoP on, a DPoP-bound token gets the generic 401 `InvalidCredential`, not the export text.
#[tokio::test]
async fn a_dpop_token_gets_invalid_credential() {
    let dir = policy_dir();
    let (_, screen_uc) = Gw::new().boot(&dir, None);
    let iam = FakeIam::granted();
    let app = app_dpop(iam.clone(), Some(screen_uc), None, "http://127.0.0.1:1", MIB, true);
    for method in ["POST", "GET"] {
        let req = Request::builder()
            .method(method)
            .uri(ROUTE)
            .header(header::AUTHORIZATION, format!("DPoP {KEY}"))
            .header("dpop", "eyJhbGciOiJFUzI1NiJ9.e30.sig")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body("fetch", json!({})).to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method}");
        assert!(
            resp.headers().get(header::WWW_AUTHENTICATE).is_none_or(|v| !v.to_str().unwrap_or("").contains("DPoP")),
            "no DPoP challenge"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["error"]["code"], "invalid-api-key", "{method}: {v}");
        assert!(!v.to_string().contains("export"), "{method}: no export text: {v}");
    }
    assert!(iam.asked().is_empty(), "no right check for a DPoP token");
}
