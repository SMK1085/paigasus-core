// SPDX-License-Identifier: Apache-2.0
//! SMA-750 D11, D20: `POST /v1/messages/count_tokens` and `GET /v1/models` through the real
//! router, the Anthropic auth, the re-render layer and the limits, against the in-process mock
//! upstream.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, router};
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::config::AnthropicConfig;
use paigasus_gateway::service_info::Capabilities;
use paigasus_logging::test_support::capture_logs;
use serde_json::Value;
use support::MockOpenAi;
use support::limits::{CALLER_KEY, ORG_A_PRN, PRINCIPAL_1, RecordingStore, ScopedIam, Sent, limits, rules, sample};
use tower::ServiceExt;

const MIB: usize = 1 << 20;
const OPERATOR_KEY: &str = "operator-anthropic-test-key";
/// A `count_tokens` request body. The gateway reads only its top-level `model` (SMA-986), and sends
/// the other bytes as they are.
const COUNT_BODY: &str = r#"{"model":"claude-x","messages":[{"role":"user","content":"hi"}],"stream_hint":"claude-y"}"#;
/// The Task 1 answers of the two routes (shapes only; the gateway forwards them as they are).
const COUNT_ANSWER: &str = r#"{"input_tokens":14}"#;
const MODELS_ANSWER: &str = r#"{"data":[{"type":"model","id":"claude-x","display_name":"X","created_at":"2025-01-01T00:00:00Z"}],"has_more":false,"first_id":"claude-x","last_id":"claude-x"}"#;
const ERROR_404: &str = r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-nope"},"request_id":"req_up_1"}"#;
const ERROR_401: &str = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"},"request_id":"req_up_2"}"#;

fn settings() -> MessagesSettings {
    MessagesSettings {
        max_request_bytes: 32 * MIB,
        max_record_bytes: 8 * MIB,
        max_held_bytes: 32 * MIB,
        max_hold: Duration::from_secs(600),
    }
}

fn anthropic(base_url: &str) -> AnthropicConfig {
    AnthropicConfig {
        base_url: base_url.to_owned(),
        extra_ca_bundle_path: None,
        default_version: "2023-06-01".to_owned(),
        non_stream_timeout_secs: 600,
    }
}

fn app(base_url: &str, on: bool, limits: Option<Arc<Limits>>) -> Router {
    app_full(base_url, on, limits, support::model_iam::test_routes(), support::model_iam::test_key(OPERATOR_KEY))
}

fn app_with_routes(
    base_url: &str,
    routes: Option<Arc<paigasus_gateway::application::model_routes::ModelRouteCache>>,
    secrets: Option<Arc<dyn paigasus_gateway::application::model_routes::SecretResolver>>,
) -> Router {
    app_full(base_url, true, None, routes, secrets)
}

fn app_full(
    base_url: &str,
    on: bool,
    limits: Option<Arc<Limits>>,
    model_routes: Option<Arc<paigasus_gateway::application::model_routes::ModelRouteCache>>,
    secrets: Option<Arc<dyn paigasus_gateway::application::model_routes::SecretResolver>>,
) -> Router {
    router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes,
        secrets,
        credential_test: None,
        agent_screen: None,
        iam: ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        clients: support::limits::clients_with(base_url, Duration::from_secs(30), Duration::from_secs(300), on.then(|| anthropic(base_url))),
        max_request_bytes: MIB,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: on.then(|| Arc::new(settings())),
        usage: None,
    })
}

fn req(method: &str, uri: &str, body: &str, key: Option<&str>, extra: &[(&str, &str)]) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri).header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        b = b.header("x-api-key", key);
    }
    for (k, v) in extra {
        b = b.header(*k, *v);
    }
    b.body(Body::from(body.to_owned())).expect("build request")
}

async fn read(app: &Router, req: Request<Body>) -> Sent {
    let resp = app.clone().oneshot(req).await.expect("the router answers");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

const VERSION: [(&str, &str); 1] = [("anthropic-version", "2023-06-01")];

async fn count(app: &Router) -> Sent {
    read(app, req("POST", "/v1/messages/count_tokens?beta=true", COUNT_BODY, Some(CALLER_KEY), &VERSION)).await
}

async fn models(app: &Router) -> Sent {
    read(app, req("GET", "/v1/models?limit=1000", "", Some(CALLER_KEY), &VERSION)).await
}

fn envelope_type(sent: &Sent) -> String {
    let v: Value = sent.json();
    assert_eq!(v["type"], "error", "{v}");
    v["error"]["type"].as_str().expect("a type").to_owned()
}

fn metric(name: &str, labels: &[(&str, &str)]) -> f64 {
    sample(&paigasus_observability::init("test-gateway-anthropic-passthrough").render(), name, labels).unwrap_or(0.0)
}

#[tokio::test]
async fn count_tokens_passes_through_with_zero_charge() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let store = RecordingStore::new();
    let app = app(&mock.base_url, true, Some(limits(rules(None, None, Some(1_000_000)), store.clone())));
    let sent = count(&app).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.body.as_ref(), COUNT_ANSWER.as_bytes(), "the answer is byte-identical");
    let rec = mock.recorded().expect("recorded");
    assert_eq!((rec.method.as_str(), rec.path.as_str(), rec.query.as_deref()), ("POST", "/v1/messages/count_tokens", Some("beta=true")));
    assert_eq!(rec.body.as_ref(), COUNT_BODY.as_bytes(), "the body goes up unparsed and unchanged");
    assert_eq!(rec.header("x-api-key"), Some(OPERATOR_KEY));
    assert_eq!(store.checks(), 1, "one admission, one unit of the request rate");
    assert_eq!(store.charges(), Vec::<u64>::new(), "no token is charged");
}

/// SMA-986: `count_tokens` routes its model like `/v1/messages`. A model whose vendor id differs
/// gets the vendor id in the body, and every other byte stays.
#[tokio::test]
async fn count_tokens_uses_the_route_key_and_rewrites_only_the_model() {
    use paigasus_iam_core::model_registry::ModelProvider;
    use support::model_iam::{StaticRoutes, route_cache, test_key};

    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let mut routes = StaticRoutes::for_tests();
    routes.extra.push(("fast".to_owned(), "claude-sonnet-4-5".to_owned(), ModelProvider::Anthropic));
    let state_app = app_with_routes(&mock.base_url, Some(route_cache(routes)), test_key("byok-anthropic-key"));
    let body = r#"{"messages":[{"role":"user","content":"say \"model\": x"}],"model" : "fast"}"#;
    let sent = read(&state_app, req("POST", "/v1/messages/count_tokens", body, Some(CALLER_KEY), &VERSION)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let rec = mock.recorded().expect("recorded");
    assert_eq!(rec.body.as_ref(), br#"{"messages":[{"role":"user","content":"say \"model\": x"}],"model" : "claude-sonnet-4-5"}"#);
    assert_eq!(rec.header("x-api-key"), Some("byok-anthropic-key"));
    // An unknown model: 404 in the Anthropic envelope, and no upstream request.
    let unknown = read(&state_app, req("POST", "/v1/messages/count_tokens", r#"{"model":"nope"}"#, Some(CALLER_KEY), &VERSION)).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{}", unknown.text());
    assert_eq!(envelope_type(&unknown), "not_found_error");
    // An OpenAI model on the Anthropic route: 400.
    let mismatch = read(&state_app, req("POST", "/v1/messages/count_tokens", r#"{"model":"gpt-6"}"#, Some(CALLER_KEY), &VERSION)).await;
    assert_eq!(mismatch.status, StatusCode::BAD_REQUEST, "{}", mismatch.text());
    // A JSON array that names the alias: a client error, not a failed rewrite (500).
    let array = read(&state_app, req("POST", "/v1/messages/count_tokens", r#"["fast"]"#, Some(CALLER_KEY), &VERSION)).await;
    assert_eq!(array.status, StatusCode::BAD_REQUEST, "{}", array.text());
    assert_eq!(envelope_type(&array), "invalid_request_error");
    assert_eq!(mock.request_count(), 1);
}

/// An unconfigured model on `count_tokens` is a 404 in the Anthropic envelope. No upstream request
/// is made, and no key is resolved.
#[tokio::test]
async fn count_tokens_for_an_unconfigured_model_is_404_and_makes_no_upstream_call() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let app = app(&mock.base_url, true, None);
    let sent = read(&app, req("POST", "/v1/messages/count_tokens", r#"{"model":"nope","messages":[]}"#, Some(CALLER_KEY), &VERSION)).await;
    assert_eq!(sent.status, StatusCode::NOT_FOUND, "{}", sent.text());
    assert_eq!(envelope_type(&sent), "not_found_error");
    assert!(sent.text().contains("nope"), "{}", sent.text());
    assert_eq!(mock.request_count(), 0);
}

/// D20: no `anthropic-version` and a method other than GET: the OpenAI-envelope 404, with a good, a
/// bad or no credential, and no upstream request. (A GET without the header is the OpenAI list,
/// see `tests/models_list.rs`.)
#[tokio::test]
async fn a_non_get_models_request_without_anthropic_version_is_a_404_in_the_openai_envelope() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, MODELS_ANSWER).await;
    let app = app(&mock.base_url, true, None);
    for key in [Some(CALLER_KEY), Some("not-a-key"), None] {
        let sent = read(&app, req("POST", "/v1/models", "", key, &[])).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{key:?}: {}", sent.text());
        let v = sent.json();
        assert_eq!(v["error"]["type"], "invalid_request_error", "{v}");
        assert!(v.get("type").is_none(), "an OpenAI envelope, not the Anthropic one: {v}");
        assert!(sent.headers.get("www-authenticate").is_none(), "no credential challenge");
    }
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn the_pass_through_routes_need_a_credential() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let app = app(&mock.base_url, true, None);
    let none = read(&app, req("POST", "/v1/messages/count_tokens", COUNT_BODY, None, &VERSION)).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
    assert_eq!(envelope_type(&none), "authentication_error");
    let none = read(&app, req("GET", "/v1/models", "", None, &VERSION)).await;
    assert_eq!(none.status, StatusCode::UNAUTHORIZED);
    assert_eq!(envelope_type(&none), "authentication_error");
    assert_eq!(mock.request_count(), 0);
    assert_eq!(count(&app).await.status, StatusCode::OK, "x-api-key is accepted");
    assert_eq!(models(&app).await.status, StatusCode::OK, "x-api-key is accepted");
}

/// Review Focus 5: a non-2xx pass-through answer arrives unchanged, with its own `content-type`,
/// and charges nothing.
#[tokio::test]
async fn a_pass_through_error_is_forwarded_unchanged() {
    for (status, body, ct) in [
        (StatusCode::NOT_FOUND, ERROR_404, "application/json"),
        (StatusCode::UNAUTHORIZED, ERROR_401, "application/vnd.anthropic.error+json; charset=utf-8"),
    ] {
        let mock = MockOpenAi::spawn_json_with_headers(status, ct, vec![("request-id".to_owned(), "req_up".to_owned())], body).await;
        let store = RecordingStore::new();
        let app = app(&mock.base_url, true, Some(limits(rules(None, None, Some(1_000_000)), store.clone())));
        {
            let sent = count(&app).await;
            assert_eq!(sent.status, status);
            assert_eq!(sent.body.as_ref(), body.as_bytes(), "never re-rendered");
            assert_eq!(sent.header("content-type"), ct);
            assert_eq!(sent.header("request-id"), "req_up");
        }
        assert_eq!(store.charges(), Vec::<u64>::new(), "a non-2xx answer charges nothing");
    }
}

/// An upstream answer without a `content-type` stays without one: the gateway makes none up.
#[tokio::test]
async fn an_absent_upstream_content_type_stays_absent() {
    let mock = MockOpenAi::spawn_json_with_headers(StatusCode::SERVICE_UNAVAILABLE, "", vec![], "upstream is down").await;
    let app = app(&mock.base_url, true, None);
    {
        let sent = count(&app).await;
        assert_eq!(sent.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(sent.body.as_ref(), b"upstream is down");
        assert!(sent.headers.get("content-type").is_none(), "{:?}", sent.headers);
    }
}

#[tokio::test]
async fn a_rate_refusal_on_count_tokens_is_429_in_the_anthropic_envelope() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let app = app(&mock.base_url, true, Some(limits(rules(Some(1), None, None), Arc::new(MemoryLimitStore::new()))));
    assert_eq!(count(&app).await.status, StatusCode::OK);
    let refused = count(&app).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{}", refused.text());
    assert_eq!(envelope_type(&refused), "rate_limit_error");
    assert_eq!(mock.request_count(), 1, "the refused request never reached the upstream");
}

#[tokio::test]
async fn count_tokens_is_404_and_models_still_answer_when_messages_is_disabled() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let app = app(&mock.base_url, false, None);
    for key in [Some(CALLER_KEY), None] {
        let sent = read(&app, req("POST", "/v1/messages/count_tokens", COUNT_BODY, key, &VERSION)).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND);
        let v = sent.json();
        assert_eq!((v["type"].as_str(), v["error"]["type"].as_str()), (Some("error"), Some("not_found_error")), "{v}");
        assert!(v["error"].get("code").is_none());
    }
    // SMA-986: `/v1/models` is mounted always. It answers from the org list, with `[messages]` off.
    let sent = models(&app).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(mock.request_count(), 0);
}

#[tokio::test]
async fn the_pass_through_routes_forward_the_d8_headers() {
    let upstream_headers: Vec<(String, String)> = [
        ("request-id", "req_up_9"),
        ("retry-after", "7"),
        ("x-should-retry", "true"),
        ("anthropic-ratelimit-requests-limit", "50"),
        ("x-upstream-other", "x"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    let mock = MockOpenAi::spawn_json_with_headers(StatusCode::OK, "application/json", upstream_headers, COUNT_ANSWER).await;
    let app = app(&mock.base_url, true, None);
    {
        let sent = count(&app).await;
        assert_eq!(sent.status, StatusCode::OK);
        assert_eq!((sent.header("request-id"), sent.header("retry-after"), sent.header("x-should-retry")), ("req_up_9", "7", "true"));
        assert!(sent.headers.get("anthropic-ratelimit-requests-limit").is_none());
        assert!(sent.headers.get("x-upstream-other").is_none());
    }
    // D5: the `anthropic-*` headers go up, the caller's key and the others do not.
    let extra = [
        ("anthropic-version", "2099-01-01"),
        ("anthropic-beta", "a"),
        ("anthropic-beta", "b"),
        ("paigasus-org", "x"),
        ("authorization", "Bearer pgs-other"),
    ];
    assert_eq!(read(&app, req("POST", "/v1/messages/count_tokens", COUNT_BODY, Some(CALLER_KEY), &extra)).await.status, StatusCode::OK);
    let rec = mock.recorded().expect("recorded");
    let all = |name: &str| rec.headers.get_all(name).iter().map(|v| v.to_str().expect("ascii").to_owned()).collect::<Vec<_>>();
    assert_eq!(all("x-api-key"), [OPERATOR_KEY]);
    assert_eq!(all("anthropic-version"), ["2099-01-01"]);
    assert_eq!(all("anthropic-beta"), ["a", "b"]);
    for gone in ["authorization", "paigasus-org"] {
        assert!(rec.headers.get(gone).is_none(), "{gone} must not go upstream");
    }
}

#[tokio::test]
async fn the_pass_through_routes_label_their_endpoint() {
    let (logs, _guard) = capture_logs();
    let mock = MockOpenAi::spawn_json(StatusCode::OK, COUNT_ANSWER).await;
    let app = app(&mock.base_url, true, None);
    let series = |endpoint: &str| metric("gateway_upstream_requests_total", &[("status_class", "2xx"), ("endpoint", endpoint)]);
    let c0 = series("messages_count_tokens");
    assert_eq!(count(&app).await.status, StatusCode::OK);
    assert_eq!(series("messages_count_tokens") - c0, 1.0);
    let text = logs.text();
    for endpoint in ["messages_count_tokens"] {
        let line = text
            .lines()
            .find(|l| l.contains("anthropic request proxied") && l.contains(&format!("endpoint=\"{endpoint}\"")))
            .unwrap_or_else(|| panic!("no {endpoint} line:\n{text}"));
        for field in [
            "status=200",
            "latency_ms=",
            "principal=",
            "scope=",
            "auth=\"api_key\"",
            "model_credential_id=",
            "credential_generation=1",
        ] {
            assert!(line.contains(field), "{field} missing: {line}");
        }
    }
}

/// A1: a vendor error body of `count_tokens` that repeats the key reaches the caller with
/// `[redacted]` in place of the key, with the key split across two chunks. The pass-through reads
/// the whole answer (`Read::Full`), so it has no streamed arm to test.
#[tokio::test]
async fn a_vendor_error_body_never_shows_the_key_to_the_caller() {
    use support::model_iam::{KEY_ECHO_SCRUBBED, key_echo_chunks};

    let mock = MockOpenAi::spawn_split_json(StatusCode::UNAUTHORIZED, key_echo_chunks(OPERATOR_KEY)).await;
    let sent = count(&app(&mock.base_url, true, None)).await;
    assert_eq!(sent.status, StatusCode::UNAUTHORIZED);
    assert_eq!(std::str::from_utf8(&sent.body).unwrap(), KEY_ECHO_SCRUBBED);
}
