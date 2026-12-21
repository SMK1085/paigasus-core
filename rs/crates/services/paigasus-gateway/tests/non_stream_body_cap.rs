// SPDX-License-Identifier: Apache-2.0
//! SMA-759 § 4.3–4.5, § 5: what the gateway answers, charges and records when a non-stream
//! upstream answer passes the cap of its route. Each route has its own cap here: chat `1_000`,
//! responses `2_000`, messages `3_000`.

mod support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode, header};
use paigasus_gateway::adapters::anthropic::AnthropicClient;
use paigasus_gateway::adapters::http::interception::ToolInterception;
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, ResponsesSettings, router};
use paigasus_gateway::adapters::policy_source::file::FilePolicySource;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::tool_policy::{CacheSettings, PolicyCache, RequestToolPolicy};
use paigasus_gateway::config::{AnthropicConfig, ToolPolicySettings};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::{AllowAll, Limits as CoreLimits, OnFailure, OnUnavailable, TenantMode};
use paigasus_logging::test_support::capture_logs_at;
use secrecy::SecretString;
use support::MockOpenAi;
use support::limits::{CALLER_KEY, NON_STREAM_BODY, ORG_A, ORG_A_PRN, PRINCIPAL_1, RecordingStore, ScopedIam, Sent, app_with, limits, openai, rules, sample, send};
use tempfile::TempDir;
use tower::ServiceExt;

const MIB: usize = 1 << 20;
const CHAT_CAP: usize = 1_000;
const RESPONSES_CAP: usize = 2_000;
const MESSAGES_CAP: usize = 3_000;
/// `bytes_to_tokens(CHAT_CAP)`: `div_ceil(1_000, 4)`.
const CHAT_CAP_TOKENS: u64 = 250;
const RESPONSES_BODY: &str = r#"{"model":"gpt-6","input":"hi"}"#;
const MESSAGES_BODY: &str = r#"{"model":"claude-x","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#;
const COUNT_BODY: &str = r#"{"model":"claude-x","messages":[{"role":"user","content":"hi"}]}"#;
/// A marker in every chunk of the over-cap answers. It must never reach a log line.
const CANARY: &str = "CANARY";

/// One 100-byte chunk of JSON-looking bytes that holds [`CANARY`].
fn chunk() -> Bytes {
    let head = format!(r#"{{"pad":"{CANARY}"#);
    let tail = r#""},"#;
    Bytes::from(format!("{head}{}{tail}", "x".repeat(100 - head.len() - tail.len())))
}

/// A complete JSON object of exactly `n` bytes.
fn padded(n: usize) -> String {
    let body = format!(r#"{{"pad":"{}"}}"#, "x".repeat(n - 10));
    assert_eq!(body.len(), n);
    body
}

/// A mock that sends `bytes` (a multiple of 100) in 100-byte chunks with no `content-length`.
async fn chunked(status: StatusCode, bytes: usize) -> MockOpenAi {
    MockOpenAi::spawn_chunked(status, chunk(), Some(bytes / 100)).await
}

fn ti_with(on_failure: OnFailure) -> Option<Arc<ToolInterception>> {
    Some(Arc::new(ToolInterception {
        limits: CoreLimits { on_failure, ..CoreLimits::defaults() },
        decider: Arc::new(AllowAll),
        recorder: None,
        history: None,
    }))
}

fn anthropic(base_url: &str) -> AnthropicClient {
    let cfg = AnthropicConfig {
        base_url: base_url.to_owned(),
        api_key: SecretString::from("operator-anthropic-test-key".to_owned()),
        extra_ca_bundle_path: None,
        default_version: "2023-06-01".to_owned(),
        non_stream_timeout_secs: 600,
    };
    AnthropicClient::new(&cfg, Duration::from_secs(10), Duration::from_secs(300)).expect("client builds")
}

/// The router over one mock, with the three caps of this file and every route on.
fn app(base_url: &str, limits: Option<Arc<Limits>>, ti: Option<Arc<ToolInterception>>) -> Router {
    app_with_policy(base_url, limits, ti, None)
}

/// [`app`] with an optional request-side tool policy.
fn app_with_policy(base_url: &str, limits: Option<Arc<Limits>>, ti: Option<Arc<ToolInterception>>, tool_policy: Option<Arc<RequestToolPolicy>>) -> Router {
    router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        model_routes: None,
        secrets: None,
        agent_screen: None,
        iam: ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        openai: Arc::new(openai(base_url, Duration::from_secs(30))),
        max_request_bytes: MIB,
        max_response_bytes: CHAT_CAP,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
        },
        limits,
        dpop_enabled: false,
        tool_interception: ti,
        tool_policy,
        responses: Some(Arc::new(ResponsesSettings {
            max_request_bytes: MIB,
            max_record_bytes: MIB,
            max_held_bytes: RESPONSES_CAP,
        })),
        anthropic: Some(Arc::new(anthropic(base_url))),
        messages: Some(Arc::new(MessagesSettings {
            max_request_bytes: MIB,
            max_record_bytes: MIB,
            max_held_bytes: MESSAGES_CAP,
            max_hold: Duration::from_secs(600),
        })),
    })
}

async fn read(app: &Router, req: Request<Body>) -> Sent {
    let resp = app.clone().oneshot(req).await.expect("the router answers");
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

fn openai_post(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::from(body.to_owned()))
        .expect("build request")
}

fn anthropic_post(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-api-key", CALLER_KEY)
        .header("anthropic-version", "2023-06-01")
        .body(Body::from(body.to_owned()))
        .expect("build request")
}

async fn chat(app: &Router) -> Sent {
    read(app, openai_post("/v1/chat/completions", NON_STREAM_BODY)).await
}

async fn responses(app: &Router) -> Sent {
    read(app, openai_post("/v1/responses", RESPONSES_BODY)).await
}

async fn messages(app: &Router) -> Sent {
    read(app, anthropic_post("/v1/messages", MESSAGES_BODY)).await
}

/// The error `code` of an answer in either envelope.
fn code(sent: &Sent) -> String {
    sent.json()["error"]["code"].as_str().unwrap_or_else(|| panic!("a code: {}", sent.text())).to_owned()
}

fn assert_too_large(sent: &Sent) {
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(sent), "upstream-response-too-large");
    assert_eq!(sent.header("x-should-retry"), "false");
}

fn metric(name: &str, labels: &[(&str, &str)]) -> f64 {
    sample(&paigasus_observability::init("test-gateway-non-stream-body-cap").render(), name, labels).unwrap_or(0.0)
}

/// T3: each route reads with its own cap, so a body between two caps passes one route and not the next.
#[tokio::test]
async fn each_route_uses_its_own_cap() {
    let over_chat = chunked(StatusCode::OK, 1_500).await;
    assert_too_large(&chat(&app(&over_chat.base_url, None, None)).await);

    let under_responses = MockOpenAi::spawn_json(StatusCode::OK, padded(1_500)).await;
    let sent = responses(&app(&under_responses.base_url, None, None)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let over_responses = chunked(StatusCode::OK, 2_500).await;
    assert_too_large(&responses(&app(&over_responses.base_url, None, None)).await);

    let under_messages = MockOpenAi::spawn_json(StatusCode::OK, padded(2_500)).await;
    let sent = messages(&app(&under_messages.base_url, None, None)).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let over_messages = chunked(StatusCode::OK, 3_500).await;
    assert_too_large(&messages(&app(&over_messages.base_url, None, None)).await);
}

/// T3, § 4.3: the answer per interception mode. `Metric::OnFailure("malformed")` counts a 2xx cap
/// hit with interception on, in both modes, and never a non-2xx one.
#[tokio::test]
async fn the_answer_follows_the_interception_mode() {
    let malformed = || metric("gateway_tool_interception_on_failure_total", &[("code", "malformed")]);
    let ok = chunked(StatusCode::OK, 1_500).await;

    let before = malformed();
    assert_too_large(&chat(&app(&ok.base_url, None, None)).await);
    assert_eq!(malformed(), before, "interception off counts no on_failure");

    let sent = chat(&app(&ok.base_url, None, ti_with(OnFailure::Block))).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    assert_eq!(code(&sent), "tool-interception-malformed-response");
    assert_eq!(sent.header("x-should-retry"), "false", "a cap hit is not retryable, also with the interception error");
    assert_eq!(sent.header("paigasus-retryable"), "false", "both retry headers agree on a cap hit");
    assert_eq!(malformed(), before + 1.0, "block counts on_failure");

    assert_too_large(&chat(&app(&ok.base_url, None, ti_with(OnFailure::Allow))).await);
    assert_eq!(malformed(), before + 2.0, "allow counts on_failure");

    let error = chunked(StatusCode::INTERNAL_SERVER_ERROR, 1_500).await;
    assert_too_large(&chat(&app(&error.base_url, None, ti_with(OnFailure::Block))).await);
    assert_eq!(malformed(), before + 2.0, "a non-2xx counts no on_failure");
    assert_too_large(&chat(&app(&error.base_url, None, ti_with(OnFailure::Allow))).await);
    assert_eq!(malformed(), before + 2.0, "a non-2xx counts no on_failure with allow");
}

/// A policy directory: a tenant set that permits every principal for `ORG_A` and forbids `blocked_rm`.
fn policy_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("floor.cedar"),
        "// SPDX-License-Identifier: Apache-2.0\n@id(\"floor-rm\") forbid(principal, action == Pgs::Gateway::Action::\"floor_rm\", resource);\n",
    )
    .expect("floor");
    let t = dir.path().join("tenants").join(ORG_A);
    std::fs::create_dir_all(&t).expect("tenant dir");
    std::fs::write(
        t.join("policies.cedar"),
        r#"@id("p") permit(principal is Pgs::Iam::Principal, action, resource); @id("t") forbid(principal, action == Pgs::Gateway::Action::"blocked_rm", resource);"#,
    )
    .expect("tenant");
    dir
}

/// The enforced request side over the file source in `dir`.
fn tool_policy(dir: &TempDir) -> Option<Arc<RequestToolPolicy>> {
    let settings = ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Closed,
        refresh: Duration::from_secs(30),
        max_stale: Duration::from_secs(300),
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(60),
        orgs: HashMap::new(),
        settings_from_source: false,
    };
    let cache = PolicyCache::new(
        Arc::new(FilePolicySource::new(dir.path())),
        CacheSettings::from_settings(&settings),
        Arc::new(paigasus_gateway::adapters::history::HmacHistoryDigester::keyless()),
    );
    Some(Arc::new(RequestToolPolicy::new(
        cache,
        settings,
        Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()),
    )))
}

/// A cap-hit 502 keeps the `paigasus-tool-decisions` report of the request side.
#[tokio::test]
async fn a_cap_hit_keeps_the_request_report() {
    let dir = policy_dir();
    let mock = chunked(StatusCode::OK, 3_500).await;
    let app = app_with_policy(&mock.base_url, None, ti_with(OnFailure::Allow), tool_policy(&dir));
    let body = r#"{"model":"claude-x","max_tokens":16,"messages":[{"role":"user","content":"hi"}],"tools":[{"name":"read_file","description":"d","input_schema":{"type":"object"}},{"name":"blocked_rm","description":"d","input_schema":{"type":"object"}}]}"#;
    let sent = read(&app, anthropic_post("/v1/messages", body)).await;
    assert_too_large(&sent);
    let entries: Vec<serde_json::Value> = serde_json::from_str(sent.header("paigasus-tool-decisions")).expect("an ASCII JSON header");
    assert!(entries.iter().any(|e| e["side"] == "request" && e["tool"] == "blocked_rm"), "{entries:?}");
}

/// The 502 copies only the upstream `request-id`. The upstream `retry-after` and `x-should-retry`
/// do not describe the gateway answer.
#[tokio::test]
async fn a_cap_hit_copies_only_the_request_id() {
    let headers = vec![
        ("request-id".to_owned(), "req_up_hdr".to_owned()),
        ("x-should-retry".to_owned(), "true".to_owned()),
        ("retry-after".to_owned(), "30".to_owned()),
    ];
    let mock = MockOpenAi::spawn_json_with_headers(StatusCode::OK, "application/json", headers, padded(3_500)).await;
    let app = app(&mock.base_url, None, None);
    let count = read(&app, anthropic_post("/v1/messages/count_tokens", COUNT_BODY)).await;
    for sent in [messages(&app).await, count] {
        assert_too_large(&sent);
        assert_eq!(sent.header("request-id"), "req_up_hdr");
        assert!(sent.headers.get("retry-after").is_none(), "{:?}", sent.headers);
    }
}

/// Review Focus 4: a messages cap hit (the `Content-Length` pre-check) is in the Anthropic shape,
/// says do not retry, and keeps the upstream `request-id`.
#[tokio::test]
async fn messages_over_the_cap_uses_the_anthropic_shape() {
    let mock = MockOpenAi::spawn_json_with_headers(StatusCode::OK, "application/json", vec![("request-id".to_owned(), "req_up_cap".to_owned())], padded(3_500)).await;
    let sent = messages(&app(&mock.base_url, None, None)).await;
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "{}", sent.text());
    let v = sent.json();
    assert_eq!(v["type"], "error", "{v}");
    assert_eq!(v["error"]["type"], "api_error", "{v}");
    assert_eq!(v["error"]["code"], "upstream-response-too-large", "{v}");
    assert_eq!(sent.header("x-should-retry"), "false");
    assert_eq!(sent.header("request-id"), "req_up_cap");
}

/// Review Focus 5: `count_tokens` reads with the `[messages]` cap.
#[tokio::test]
async fn the_passthrough_is_capped() {
    let mock = chunked(StatusCode::OK, 3_500).await;
    let store = RecordingStore::new();
    let app = app(&mock.base_url, Some(limits(rules(None, None, Some(1_000_000)), store.clone())), None);
    let sent = read(&app, anthropic_post("/v1/messages/count_tokens", COUNT_BODY)).await;
    assert_too_large(&sent);
    assert_eq!(sent.json()["type"], "error", "the Anthropic envelope");
    assert_eq!(store.charges(), Vec::<u64>::new(), "the passthrough charges nothing");
}

/// T2: an endless chunked 2xx body stops at the cap, far inside the first-byte timeout (HTTP/1).
#[tokio::test]
async fn an_endless_body_stops_at_the_cap() {
    let mock = MockOpenAi::spawn_chunked(StatusCode::OK, chunk(), None).await;
    let app = app(&mock.base_url, None, None);
    let sent = tokio::time::timeout(Duration::from_secs(5), chat(&app)).await.expect("the read stops at the cap");
    assert_eq!(sent.status, StatusCode::BAD_GATEWAY, "not a 504: {}", sent.text());
    assert_eq!(code(&sent), "upstream-response-too-large");
}

/// The charge of one chat request against `mock`, with `ti`.
async fn chat_charge(base_url: &str, ti: Option<Arc<ToolInterception>>) -> Vec<u64> {
    let store = RecordingStore::new();
    let app = app(base_url, Some(limits(rules(None, None, Some(1_000_000)), store.clone())), ti);
    let _ = chat(&app).await;
    store.charges()
}

/// T4 (G4, D4), modelled on `a_blocked_body_charges_like_the_upstream`: a 2xx over the cap charges
/// the request estimate (the charge of an upstream timeout) plus the byte estimate of the cap, in
/// both modes, on the chunked read and on the `Content-Length` pre-check. A non-2xx charges nothing.
#[tokio::test]
async fn an_over_cap_body_charges_the_same_in_both_modes() {
    let slow = MockOpenAi::spawn_delayed_json(Duration::from_secs(3), StatusCode::OK, "{}").await;
    let store = RecordingStore::new();
    let timeout_app = app_with(
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        &slow.base_url,
        Some(limits(rules(None, None, Some(1_000_000)), store.clone())),
        Duration::from_millis(500),
        true,
    );
    assert_eq!(send(&timeout_app, NON_STREAM_BODY).await.status, StatusCode::GATEWAY_TIMEOUT);
    let timeout_charge = store.charges();
    assert_eq!(timeout_charge.len(), 1, "{timeout_charge:?}");
    let expected = vec![timeout_charge[0] + CHAT_CAP_TOKENS];

    let chunked_ok = chunked(StatusCode::OK, 1_500).await;
    let pre_check = MockOpenAi::spawn_json(StatusCode::OK, padded(1_500)).await;
    for base_url in [&chunked_ok.base_url, &pre_check.base_url] {
        let off = chat_charge(base_url, None).await;
        let on = chat_charge(base_url, ti_with(OnFailure::Block)).await;
        assert_eq!(off, expected, "{base_url}");
        assert_eq!(on, off, "{base_url}");
    }

    let error = chunked(StatusCode::INTERNAL_SERVER_ERROR, 1_500).await;
    assert_eq!(chat_charge(&error.base_url, None).await, Vec::<u64>::new());
    assert_eq!(chat_charge(&error.base_url, ti_with(OnFailure::Block)).await, Vec::<u64>::new());
}

/// T6 (D5): a 2xx cap hit records the upstream status, not the 502 of the answer.
#[tokio::test]
async fn a_cap_hit_records_the_upstream_status() {
    let upstream = |class: &str| metric("gateway_upstream_requests_total", &[("status_class", class), ("endpoint", "chat_completions")]);
    let (ok_before, bad_before) = (upstream("2xx"), upstream("5xx"));
    let mock = chunked(StatusCode::OK, 1_500).await;
    assert_too_large(&chat(&app(&mock.base_url, None, None)).await);
    assert_eq!(upstream("2xx"), ok_before + 1.0);
    assert_eq!(upstream("5xx"), bad_before);
}

/// § 4.5: one warn line names the config key and the cap, and holds no body bytes.
#[tokio::test]
async fn a_cap_hit_logs_the_config_key() {
    let (logs, _guard) = capture_logs_at(tracing::Level::WARN);
    let mock = chunked(StatusCode::OK, 1_500).await;
    assert_too_large(&chat(&app(&mock.base_url, None, None)).await);
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("the upstream answer passed the body cap")).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains(r#"config_key="max_response_bytes""#), "{}", lines[0]);
    assert!(lines[0].contains("limit=1000"), "{}", lines[0]);
    assert!(lines[0].contains("status=200"), "{}", lines[0]);
    assert!(!text.contains(CANARY), "no body bytes in the log: {text}");
}
