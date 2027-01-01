// SPDX-License-Identifier: Apache-2.0
//! SMA-793 § 9, the screen contract, gateway half: the real route answers the agent host's
//! contract request (`request.json`) with the contract response (`response.json`). The agent host
//! half (`paigasus-agent-host/tests/agent_screen_contract.rs`) sends the same request and parses
//! the same response. A change of either side reds one half.
//!
//! The judge is a mock. The org opted in to it, and it answers "no block". The route path comes
//! from `route.txt`, and the disabled answer from `response_disabled.json`: the agent host half
//! pins both.

mod support;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::agent_screen::{SCREEN_ACTION, ScreenResponse};
use paigasus_gateway::application::decision_log::DecisionRecorder;
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::runtime;
use paigasus_gateway::service_info::Capabilities;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use serde_json::Value;
use support::judge_mock::{JudgeMock, JudgeReply};
use tonic::Status;
use tower::ServiceExt;

const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
/// The key principal. The contract request names the same principal.
const AGENT: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000aa";
const KEY: &str = "pgs_sk_agent_host";
const ROUTE_FILE: &str = include_str!("../../paigasus-agent-host/tests/fixtures/agent_screen/route.txt");
const RESPONSE_DISABLED: &str = include_str!("../../paigasus-agent-host/tests/fixtures/agent_screen/response_disabled.json");
const REQUEST: &str = include_str!("../../paigasus-agent-host/tests/fixtures/agent_screen/request.json");
const RESPONSE: &str = include_str!("../../paigasus-agent-host/tests/fixtures/agent_screen/response.json");
const FLOOR: &str = include_str!("../tool-policies/floor.cedar");
const PERMIT_ALL: &str = r#"@id("p") permit(principal is Pgs::Iam::Principal, action, resource);"#;

/// An IAM with one org key of `ORG_A` that holds `ScreenToolCalls` on `ORG_A`.
struct FakeIam;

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
            key_id: "kid".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: ORG_A_PRN.to_owned(),
            ..Default::default()
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(&self, _c: &CallerCredential, _p: &str, _a: &str, _r: &str, _d: &BTreeMap<String, String>) -> Result<bool, IamError> {
        panic!("the screen route never asks an audited authorization");
    }

    async fn is_authorized_self(&self, _c: &CallerCredential, _principal: &str, action: &str, resource: &str) -> Result<bool, IamError> {
        Ok(action == SCREEN_ACTION && resource == ORG_A_PRN)
    }

    async fn introspect_token(&self, _token: &str, _d: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("no")))
    }
}

/// The large `Err` of the jail closure is `figment::Error`, the type that `Jail::expect_with` fixes.
#[allow(clippy::result_large_err)]
fn config(dir: &tempfile::TempDir, judge_url: &str) -> GatewayConfig {
    let toml = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n[tool_interception]\nenabled = true\ndecide_timeout_secs = 5\n\
         [tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"{}\" }}\n\
         [tool_policy.detectors]\nenabled = true\ntimeout_ms = 500\n\
         [tool_policy.detectors.judge]\nbase_url = \"{judge_url}\"\nmodel = \"mock-judge\"\napi_key_env = \"JUDGE_API_KEY\"\n\
         [[tool_policy.org]]\nid = \"{ORG_A}\"\nmode = \"enforce\"\njudge = true\n",
        dir.path().display(),
    );
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        out = Some(GatewayConfig::figment().extract::<GatewayConfig>().map_err(|e| e.to_string()));
        Ok(())
    });
    let cfg = out.expect("a result").expect("loads");
    cfg.validate().expect("validates");
    cfg
}

#[tokio::test]
async fn the_screen_route_answers_the_contract_request() {
    let judge = JudgeMock::spawn(|_, _| JudgeReply::verdict(false, "", 100));
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("floor.cedar"), FLOOR).expect("floor");
    let tenant = dir.path().join("tenants").join(ORG_A);
    std::fs::create_dir_all(&tenant).expect("tenant dir");
    std::fs::write(tenant.join("policies.cedar"), PERMIT_ALL).expect("tenant");
    let cfg = config(&dir, &judge.base_url());
    let env = HashMap::from([("JUDGE_API_KEY".to_owned(), "sk-judge".to_owned())]);
    let rt = runtime::build_tool_policy_with_env(&cfg, Arc::new(DecisionRecorder::tracing()), None, &env).expect("builds");
    let screen = runtime::build_agent_screen(&cfg, &rt, None);
    let app = router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: Some(screen),
        iam: Arc::new(FakeIam),
        clients: support::limits::clients("http://127.0.0.1:1", Duration::from_secs(10)),
        max_request_bytes: 4 << 20,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    });
    let route = ROUTE_FILE.trim_end();
    let health = Request::builder()
        .method("GET")
        .uri(route)
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
        .body(Body::empty())
        .unwrap();
    let health = app.clone().oneshot(health).await.unwrap();
    assert_eq!(health.status(), StatusCode::NO_CONTENT, "the health call of the agent host");
    let request = Request::builder()
        .method("POST")
        .uri(route)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {KEY}"))
        .body(Body::from(REQUEST))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let got: Value = serde_json::from_slice(&body).expect("JSON");
    let want: Value = serde_json::from_str(RESPONSE).expect("the fixture is JSON");
    assert_eq!(got, want, "the route answer is the contract response");
    assert_eq!(judge.requests().len(), 1, "the judge ran on the opted-in org");
}

/// The agent host parses `response_disabled.json`; the gateway sends `ScreenResponse::disabled()`.
#[test]
fn the_disabled_answer_is_the_contract_fixture() {
    let got = serde_json::to_value(ScreenResponse::disabled()).expect("serializes");
    let want: Value = serde_json::from_str(RESPONSE_DISABLED).expect("the fixture is JSON");
    assert_eq!(got, want);
}
