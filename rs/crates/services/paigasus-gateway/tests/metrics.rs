// SPDX-License-Identifier: Apache-2.0

//! Integration coverage for the gateway's `/metrics` wiring (Task A6) and the IAM/upstream call
//! metrics recorded at the auth + chat instrumentation sites (Task A7).
//!
//! Assembles the app the same way `main.rs` does when `[metrics] enabled = true, addr` is unset
//! (the same-port merge): `router(state).merge(paigasus_observability::metrics_router(handle))`.
//! `paigasus_observability::init` installs a process-global recorder (`OnceLock`), so every test
//! in THIS binary shares one Prometheus registry — fine here since assertions only check that a
//! metric/label SUBSTRING appears in the rendered exposition, never an exact count (each
//! integration-test file in `tests/` is its own separate process/binary, so this is isolated from
//! `chat_proxy.rs`/`openai_egress.rs`).

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt; // for `oneshot`

use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::config::OpenAiConfig;
use paigasus_gateway::service_info::Capabilities;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, Membership};
use support::MockOpenAi;
use tonic::Status;

const CALLER_KEY: &str = "sk-caller-secret";
const CALLER_SA: &str = "prn:paigasus:iam:default:sa/gw-caller";
/// SMA-986: an org key, so the caller has the org models of the fake routes.
const CALLER_SCOPE: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000b2";
const CALLER_KEY_ID: &str = "key-abc123";

const NON_STREAM_BODY: &str = r#"{"model":"gpt-4o-mini","messages":[{"role":"user","content":"hi"}]}"#;

/// A never-invoked `Iam` — the `/metrics`/`/healthz` tests never drive the protected route.
struct UnusedIam;

#[async_trait::async_trait]
impl Iam for UnusedIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        unreachable!("these tests never drive the protected route")
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(
        &self,
        _caller: &CallerCredential,
        _principal_prn: &str,
        _action: &str,
        _resource_prn: &str,
        _detail: &std::collections::BTreeMap<String, String>,
    ) -> Result<bool, IamError> {
        unreachable!("this route never exports")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
        unreachable!("these tests never drive the protected route")
    }
    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        unreachable!("these tests never drive the protected route")
    }
}

/// A canned `Iam` that always introspects an active caller and authorizes the self-query — for
/// the A7 proxied-request test, which DOES drive the protected route.
struct AllowedIam;

#[async_trait::async_trait]
impl Iam for AllowedIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        Ok(IntrospectApiKeyResponse {
            principal_prn: CALLER_SA.to_owned(),
            status: "active".to_owned(),
            key_id: CALLER_KEY_ID.to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            role_grants: Vec::new(),
            scope_prn: CALLER_SCOPE.to_owned(),
            ..Default::default()
        })
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(
        &self,
        _caller: &CallerCredential,
        _principal_prn: &str,
        _action: &str,
        _resource_prn: &str,
        _detail: &std::collections::BTreeMap<String, String>,
    ) -> Result<bool, IamError> {
        unreachable!("this route never exports")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
        Ok(true)
    }

    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Ok(IntrospectResponse {
            principal_prn: CALLER_SA.to_owned(),
            status: "active".to_owned(),
            issuer: "https://issuer.example.com".to_owned(),
            subject: "console-user".to_owned(),
            expires_at: None,
            memberships: Vec::new(),
            authorized_party: String::new(),
            role_grants: Vec::new(),
        })
    }
}

/// An `OpenAiClient` pointed nowhere in particular — used only where the upstream is never called.
fn unused_openai() -> ModelClients {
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

fn unused_state() -> AppState {
    AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(UnusedIam),
        clients: Arc::new(unused_openai()),
        max_request_bytes: 1_048_576,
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
    }
}

// ---- Task A6: `/metrics` wiring + HTTP request metrics ----------------------------------------

#[tokio::test]
async fn metrics_route_returns_200_when_mounted() {
    let handle = paigasus_observability::init("test-gateway-metrics-route");
    let app: Router = router(unused_state()).merge(paigasus_observability::metrics_router(handle));
    let resp = app.oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn metrics_route_is_404_when_metrics_disabled() {
    // Mirrors `main.rs`'s `!config.metrics.enabled` branch: `router(state)` alone, with no
    // `metrics_router` merged in — `/metrics` must not exist (and no recorder need be installed).
    let app = router(unused_state());
    let resp = app.oneshot(Request::builder().uri("/metrics").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn healthz_request_is_recorded_in_http_requests_total() {
    let handle = paigasus_observability::init("test-gateway-healthz-metrics");
    let app: Router = router(unused_state()).merge(paigasus_observability::metrics_router(handle.clone()));
    let resp = app.oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let out = handle.render();
    assert!(out.contains("gateway_http_requests_total"), "expected the http layer to record /healthz:\n{out}");
    assert!(out.contains("route=\"/healthz\""), "route label should be the matched path:\n{out}");
}

// ---- Task A7: IAM-call + upstream instrumentation ----------------------------------------------

#[tokio::test]
async fn successful_proxied_request_records_iam_and_upstream_metrics() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let cfg = OpenAiConfig {
        base_url: mock.base_url.clone(),
        extra_ca_bundle_path: None,
    };
    let openai = ModelClients::operator(
        &cfg,
        None,
        UpstreamTimeouts {
            connect: Duration::from_secs(10),
            first_byte: Duration::from_secs(30),
            stream_idle: Duration::from_secs(300),
        },
    )
    .expect("clients build");

    let handle = paigasus_observability::init("test-gateway-proxy-metrics");
    let state = AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(AllowedIam),
        clients: Arc::new(openai),
        max_request_bytes: 1_048_576,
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
    };
    let app: Router = router(state).merge(paigasus_observability::metrics_router(handle.clone()));

    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::from(NON_STREAM_BODY))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let out = handle.render();
    assert!(out.contains("gateway_iam_calls_total"), "expected an IAM-call counter:\n{out}");
    assert!(out.contains("operation=\"introspect\""), "expected an introspect-labeled IAM call:\n{out}");
    assert!(out.contains("operation=\"authorize\""), "expected an authorize-labeled IAM call:\n{out}");
    assert!(out.contains("gateway_iam_call_duration_seconds"), "expected the IAM-call duration histogram:\n{out}");
    assert!(out.contains("gateway_upstream_requests_total"), "expected an upstream-call counter:\n{out}");
    assert!(out.contains("gateway_upstream_request_duration_seconds"), "expected the upstream-call duration histogram:\n{out}");
    assert!(out.contains(r#"status_class="2xx""#), "expected the upstream call's status_class to be 2xx:\n{out}");
}

const USER_PRN: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0";
const USER_ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";

/// An OIDC user (SMA-635): the key leg rejects, the token leg answers an active user with one
/// org, and the self-query allows.
struct UserIam;

#[async_trait::async_trait]
impl Iam for UserIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        Err(IamError::Rpc(Status::unauthenticated("not an API key")))
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        Err(IamError::Rpc(tonic::Status::unimplemented("not scripted")))
    }

    async fn authorize_audited(
        &self,
        _caller: &CallerCredential,
        _principal_prn: &str,
        _action: &str,
        _resource_prn: &str,
        _detail: &std::collections::BTreeMap<String, String>,
    ) -> Result<bool, IamError> {
        unreachable!("this route never exports")
    }

    async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, _action: &str, _resource_prn: &str) -> Result<bool, IamError> {
        Ok(true)
    }
    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Ok(IntrospectResponse {
            principal_prn: USER_PRN.to_owned(),
            status: "active".to_owned(),
            issuer: "https://issuer.example.com".to_owned(),
            subject: "user-1".to_owned(),
            expires_at: None,
            memberships: vec![Membership {
                principal_prn: USER_PRN.to_owned(),
                node_prn: USER_ORG_PRN.to_owned(),
                ..Default::default()
            }],
            authorized_party: String::new(),
            role_grants: Vec::new(),
        })
    }
}

/// SMA-635 spec §4.4: the OIDC path records the key leg as `denied` (a verdict, not an outage)
/// and the token leg as `ok`. The label NAMES do not change, so the Grafana panel keeps working.
#[tokio::test]
async fn an_oidc_request_records_a_denied_key_leg_and_an_ok_token_leg() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let cfg = OpenAiConfig {
        base_url: mock.base_url.clone(),
        extra_ca_bundle_path: None,
    };
    let openai = ModelClients::operator(
        &cfg,
        None,
        UpstreamTimeouts {
            connect: Duration::from_secs(10),
            first_byte: Duration::from_secs(30),
            stream_idle: Duration::from_secs(300),
        },
    )
    .expect("clients build");
    let handle = paigasus_observability::init("test-gateway-oidc-metrics");
    let state = AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(UserIam),
        clients: Arc::new(openai),
        max_request_bytes: 1_048_576,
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
    };
    let app: Router = router(state).merge(paigasus_observability::metrics_router(handle.clone()));
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer user-oidc-access-token")
        .body(Body::from(NON_STREAM_BODY))
        .unwrap();
    assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);

    let out = handle.render();
    let has = |operation: &str, result: &str| {
        out.lines()
            .any(|l| l.starts_with("gateway_iam_calls_total") && l.contains(&format!(r#"operation="{operation}""#)) && l.contains(&format!(r#"result="{result}""#)))
    };
    assert!(has("introspect", "denied"), "the key leg is a verdict (denied):\n{out}");
    assert!(has("introspect_token", "ok"), "the token leg succeeded:\n{out}");
    assert!(has("authorize", "ok"), "the self-query allowed:\n{out}");
}

/// The sum of every `gateway_upstream_requests_total` sample that carries `endpoint="<name>"`.
fn upstream_count(out: &str, endpoint: &str) -> f64 {
    let needle = format!("endpoint=\"{endpoint}\"");
    let values: Vec<f64> = out
        .lines()
        .filter(|l| l.starts_with("gateway_upstream_requests_total{") && l.contains(&needle))
        .map(|l| l.rsplit(' ').next().expect("a value").parse().unwrap_or_else(|_| panic!("a number at the end of {l}")))
        .collect();
    assert!(!values.is_empty(), "no upstream sample for {endpoint}:\n{out}");
    values.iter().sum()
}

#[tokio::test]
async fn the_upstream_counter_carries_the_endpoint() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let cfg = OpenAiConfig {
        base_url: mock.base_url.clone(),
        extra_ca_bundle_path: None,
    };
    let openai = ModelClients::operator(
        &cfg,
        None,
        UpstreamTimeouts {
            connect: Duration::from_secs(10),
            first_byte: Duration::from_secs(30),
            stream_idle: Duration::from_secs(300),
        },
    )
    .expect("clients build");
    let handle = paigasus_observability::init("test-gateway-endpoint-label");
    let state = AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(AllowedIam),
        clients: Arc::new(openai),
        max_request_bytes: 1_048_576,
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
        responses: Some(Arc::new(paigasus_gateway::adapters::http::ResponsesSettings {
            max_request_bytes: 1_048_576,
            max_record_bytes: 1_048_576,
            max_held_bytes: 2_097_152,
        })),
        messages: None,
        usage: None,
    };
    let app: Router = router(state).merge(paigasus_observability::metrics_router(handle.clone()));

    for (uri, body) in [("/v1/chat/completions", NON_STREAM_BODY), ("/v1/responses", r#"{"model":"gpt-6","input":"hi"}"#)] {
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
            .body(Body::from(body))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    }

    let out = handle.render();
    assert_eq!(upstream_count(&out, "chat_completions"), 1.0, "{out}");
    assert_eq!(upstream_count(&out, "responses"), 1.0, "{out}");
}
