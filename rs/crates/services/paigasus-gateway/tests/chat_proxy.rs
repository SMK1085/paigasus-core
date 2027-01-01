// SPDX-License-Identifier: Apache-2.0

//! End-to-end proxy tests for `POST /v1/chat/completions`: the REAL G5 auth middleware + the REAL
//! G7 handler + the REAL G6 [`OpenAiClient`], driven against the in-process
//! [`support::MockOpenAi`] upstream via `tower`'s `oneshot`.
//!
//! ## Fake IAM, not a mock gRPC server (deliberate — noted for review)
//! The IAM side is a **fake** `Iam` implemented in this test, NOT a live tonic IAM server. The real
//! `IamClient`'s wire behaviour and the D9 self-query metadata are already unit-proven in G4
//! (`adapters::iam::client`) and G5 (`adapters::http::auth`), so re-standing a gRPC server here
//! would only re-test the transport. A fake keeps these handler-integration tests fast and
//! hermetic while still exercising the real middleware → handler → egress path.
//!
//! Covered: missing/invalid bearer → 401; authz denied → 403; allowed non-stream verbatim (incl.
//! a non-2xx passthrough); malformed body → 400; streaming (ordered, `text/event-stream`);
//! mid-stream error → terminal SSE event (status stays 200); oversized body → 413 inside the
//! OpenAI envelope (SMA-588); IAM down → 503; an OIDC user bearer through the real router
//! (SMA-635); the request log's credential fields;
//! and the load-bearing egress-hygiene assertion (the caller's credentials never reach upstream).
//! Client-abort/cancel-on-drop is G8's — see the note on [`mid_stream_error_emits_terminal_sse_event`].

mod support;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use bytes::Bytes;
use futures::StreamExt; // for `bytes_stream().next()`
use tonic::Status;
use tower::ServiceExt; // for `oneshot`

use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::upstream_pool::{ModelClients, UpstreamTimeouts};
use paigasus_gateway::application::model_routes::{ModelRouteCache, SealedResolver, SecretResolver};
use paigasus_gateway::config::OpenAiConfig;
use paigasus_logging::test_support::capture_logs_at;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, Membership};
use support::MockOpenAi;

/// The real OpenAI key the gateway is configured with — what the upstream MUST see.
const REAL_KEY: &str = "sk-real-openai-server-key-77aa";
/// The caller's own paigasus bearer — what the upstream must NEVER see.
const CALLER_KEY: &str = "sk-caller-secret";
const CALLER_SA: &str = "prn:paigasus:iam:default:sa/gw-caller";
/// SMA-986: an org key, so the caller has the org models of the fake routes.
const CALLER_SCOPE: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000b2";
const CALLER_KEY_ID: &str = "key-abc123";

const USER_TOKEN: &str = "user-oidc-access-token";
const USER_PRN: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0";
const USER_ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
const USER_ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";

/// The gateway's default 1 MiB body cap for the tests that are not exercising the limit.
const ONE_MIB: usize = 1_048_576;

const NON_STREAM_BODY: &str = r#"{"model":"gpt-4o-mini","messages":[{"role":"user","content":"hi"}]}"#;
const STREAM_BODY: &str = r#"{"model":"gpt-4o-mini","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

// ---- fake IAM ---------------------------------------------------------------------------------

/// The introspect outcome a [`FakeIam`] should produce.
#[derive(Clone, Copy)]
enum Introspect {
    /// An `active` caller (SA + scope + key_id).
    Active,
    /// A rejected credential (gRPC `Unauthenticated` → 401).
    Unauthenticated,
    /// IAM unreachable/backend error (gRPC `Unavailable` → 503).
    Unavailable,
    /// An OIDC user (SMA-635): the key leg rejects the bearer, the token leg answers an active
    /// user with one membership on [`USER_ORG_PRN`].
    User,
}

/// A canned `Iam` for the proxy tests — no live IAM. `introspect` selects the auth outcome and
/// `allow` the self-query authorization result.
struct FakeIam {
    introspect: Introspect,
    allow: bool,
}

impl FakeIam {
    /// The common case: an active, authorized caller.
    fn allowed() -> Self {
        FakeIam {
            introspect: Introspect::Active,
            allow: true,
        }
    }
}

#[async_trait::async_trait]
impl Iam for FakeIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        match self.introspect {
            Introspect::Active => Ok(active_response()),
            Introspect::Unauthenticated | Introspect::User => Err(IamError::Rpc(Status::unauthenticated("invalid key"))),
            Introspect::Unavailable => Err(IamError::Rpc(Status::unavailable("iam is down"))),
        }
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
        Ok(self.allow)
    }

    /// Since SMA-635 the chat path tries this leg after a rejected or inconclusive key leg. Real
    /// IAM answers `Unauthenticated` for a bearer that is not a JWT (`convert.rs:141`), which is
    /// every API key and every garbage credential here.
    async fn introspect_token(&self, _token: &str, _dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        match self.introspect {
            Introspect::User => Ok(IntrospectResponse {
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
            }),
            Introspect::Active | Introspect::Unauthenticated | Introspect::Unavailable => Err(IamError::Rpc(Status::unauthenticated("invalid bearer token"))),
        }
    }
}

/// An `active` introspect response for the canonical caller.
fn active_response() -> IntrospectApiKeyResponse {
    IntrospectApiKeyResponse {
        principal_prn: CALLER_SA.to_owned(),
        status: "active".to_owned(),
        key_id: CALLER_KEY_ID.to_owned(),
        expires_at: None,
        memberships: Vec::new(),
        role_grants: Vec::new(),
        scope_prn: CALLER_SCOPE.to_owned(),
        ..Default::default()
    }
}

// ---- app + request builders -------------------------------------------------------------------

/// Assemble the real router over a fake IAM and a real `OpenAiClient` pointed at `base_url`, holding
/// [`REAL_KEY`].
fn app_for(fake: FakeIam, base_url: String, max_request_bytes: usize) -> Router {
    app_for_with_streaming(fake, base_url, max_request_bytes, true)
}

/// As [`app_for`], but with `stream_enabled` set explicitly — used by the streaming-rejection
/// test (SMA-505 AC 3) to build a router with streaming disabled.
fn app_for_with_streaming(fake: FakeIam, base_url: String, max_request_bytes: usize, stream_enabled: bool) -> Router {
    app_full(
        fake,
        base_url,
        max_request_bytes,
        stream_enabled,
        support::model_iam::test_routes(),
        support::model_iam::test_key(REAL_KEY),
    )
}

/// As [`app_for`], with the model routes and the key resolver of the test (SMA-986).
fn app_byok(fake: FakeIam, base_url: String, routes: Option<Arc<ModelRouteCache>>, secrets: Option<Arc<dyn SecretResolver>>) -> Router {
    app_full(fake, base_url, ONE_MIB, true, routes, secrets)
}

fn app_full(fake: FakeIam, base_url: String, max_request_bytes: usize, stream_enabled: bool, model_routes: Option<Arc<ModelRouteCache>>, secrets: Option<Arc<dyn SecretResolver>>) -> Router {
    let cfg = OpenAiConfig { base_url, extra_ca_bundle_path: None };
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
    let state = AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes,
        secrets,
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(fake),
        clients: Arc::new(openai),
        max_request_bytes,
        max_response_bytes: 33_554_432,
        capabilities: paigasus_gateway::service_info::Capabilities {
            chat_stream: stream_enabled,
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
    router(state)
}

/// A `POST /v1/chat/completions` request with the given body and optional bearer token.
fn chat_request(body: &str, bearer: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method("POST").uri("/v1/chat/completions").header(header::CONTENT_TYPE, "application/json");
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    builder.body(Body::from(body.to_owned())).expect("build request")
}

/// `POST /v1/chat/completions` with raw bytes and an authorized bearer ([`CALLER_KEY`], against
/// [`FakeIam::allowed`]), returning `(status, body)`. Builds its own app + mock upstream per call
/// so each row is independent. `body` falls back to `Value::Null` when the response is not JSON
/// rather than panicking on the decode — since SMA-588 a `413` body-limit rejection IS JSON (the
/// OpenAI envelope), so the fallback now only guards against a genuinely unclassified rejection.
async fn post_chat_bytes(raw: &[u8]) -> (StatusCode, serde_json::Value) {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::from(raw.to_vec()))
        .expect("build request");
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, body)
}

// ---- auth-path rows (real middleware) ---------------------------------------------------------

#[tokio::test]
async fn missing_bearer_is_401() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, None)).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(mock.recorded().is_none(), "an unauthenticated request must never reach the upstream");
}

#[tokio::test]
async fn invalid_bearer_is_401() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(
        FakeIam {
            introspect: Introspect::Unauthenticated,
            allow: true,
        },
        mock.base_url.clone(),
        ONE_MIB,
    );
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some("bad-key"))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(mock.recorded().is_none());
}

#[tokio::test]
async fn authz_denied_is_403() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(
        FakeIam {
            introspect: Introspect::Active,
            allow: false,
        },
        mock.base_url.clone(),
        ONE_MIB,
    );
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(mock.recorded().is_none(), "a denied caller must never reach the upstream");
}

#[tokio::test]
async fn iam_unavailable_is_503() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(
        FakeIam {
            introspect: Introspect::Unavailable,
            allow: true,
        },
        mock.base_url.clone(),
        ONE_MIB,
    );
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(mock.recorded().is_none());
}

// ---- request-body handling --------------------------------------------------------------------

#[tokio::test]
async fn invalid_json_body_is_400() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request("not valid json", Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(mock.recorded().is_none(), "a malformed body must never reach the upstream");
}

/// SMA-588: the two body-failure classes answer with distinct codes on the SAME status.
///
/// The status assertion is the load-bearing half. `invalid-request-schema` is 422 on IAM and
/// 400 here, and a future reader "harmonising" them would silently change every affected body's
/// exception class in a caller's OpenAI SDK. Asserting 400 on every row makes that a red test
/// rather than a quiet wire break.
#[tokio::test]
async fn a_refused_body_distinguishes_malformed_from_schema_mismatch() {
    // (raw body, expected code)
    let cases: [(&[u8], &str); 6] = [
        (b"{not json", "invalid-request-body"),
        (b"{\"model\":\"m\",", "invalid-request-body"),
        (b"", "invalid-request-body"),
        (br#"{"messages":[]}"#, "invalid-request-schema"),
        (br#"{"model":42,"messages":[]}"#, "invalid-request-schema"),
        // A bare scalar is a `Category::Data` error too: `ChatCompletionRequest` is a struct, so
        // any non-object is an `invalid type`. Measured, not assumed.
        (br#""hello""#, "invalid-request-schema"),
    ];

    for (raw, expected) in cases {
        let (status, body) = post_chat_bytes(raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body {:?}: {body}", String::from_utf8_lossy(raw));
        assert_eq!(body["error"]["code"], expected, "body {:?}: {body}", String::from_utf8_lossy(raw));
        assert_eq!(body["error"]["type"], "invalid_request_error", "body {:?}: {body}", String::from_utf8_lossy(raw));
    }
}

#[tokio::test]
async fn oversized_body_is_413() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    // A tiny cap; the body below far exceeds it. Auth still passes first (M0: auth before 413),
    // then the handler's `EnvelopeBytes` extractor rejects the over-limit body inside the OpenAI
    // envelope (SMA-588), rather than axum's plain text.
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), 64);
    let big = format!(r#"{{"model":"gpt-4o","messages":[{{"role":"user","content":"{}"}}]}}"#, "x".repeat(500));
    let resp = app.oneshot(chat_request(&big, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(mock.recorded().is_none(), "an over-limit body must never reach the upstream");
}

/// SMA-588: the oversized-body path answers inside the OpenAI envelope, not as axum plain text.
/// The unit test in `bytes.rs` proves the extractor; this proves it is reachable on the real
/// route, behind the real auth layer and the real configured limit. Sized off [`ONE_MIB`] — the
/// suite's own configured `max_request_bytes` for [`post_chat_bytes`] — rather than an assumed
/// literal, so the payload always exceeds whatever the suite is actually configured with.
#[tokio::test]
async fn an_oversized_body_answers_in_the_openai_envelope() {
    let (status, body) = post_chat_bytes(&vec![b'x'; ONE_MIB + 1]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"]["code"], "request-too-large", "{body}");
    assert_eq!(body["error"]["type"], "invalid_request_error", "{body}");
}

// ---- non-stream passthrough -------------------------------------------------------------------

#[tokio::test]
async fn allowed_non_stream_returns_upstream_body_verbatim() {
    let canned = r#"{"id":"chatcmpl-xyz","object":"chat.completion","choices":[{"index":0}]}"#;
    let mock = MockOpenAi::spawn_json(StatusCode::OK, canned).await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "application/json");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body, Bytes::from(canned), "the upstream body is forwarded verbatim");

    // The caller's raw body reached the upstream byte-for-byte.
    assert_eq!(mock.recorded().unwrap().body, Bytes::from(NON_STREAM_BODY));
}

#[tokio::test]
async fn the_chat_route_forwards_to_the_chat_path() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, r#"{"id":"chatcmpl-xyz"}"#).await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(mock.recorded().unwrap().path, "/v1/chat/completions");
}

#[tokio::test]
async fn non_2xx_upstream_passes_through_verbatim() {
    // OpenAI's own 429 rate-limit envelope must be forwarded unchanged — same status, same body.
    let envelope = r#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#;
    let mock = MockOpenAi::spawn_json(StatusCode::TOO_MANY_REQUESTS, envelope).await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();

    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body, Bytes::from(envelope), "the upstream error envelope passes through verbatim");
}

// ---- streaming --------------------------------------------------------------------------------

#[tokio::test]
async fn stream_request_returns_ordered_event_stream() {
    let events = vec!["a".to_string(), "b".to_string(), "c".to_string(), "[DONE]".to_string()];
    let mock = MockOpenAi::spawn_sse(events.clone()).await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(STREAM_BODY, Some(CALLER_KEY))).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "text/event-stream", "the stream path advertises SSE");

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let expected: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    assert_eq!(String::from_utf8(body.to_vec()).unwrap(), expected, "SSE frames arrive in the order the upstream emitted them");
}

/// Mid-stream upstream failure: the `200 OK` head is already committed, so the status can no longer
/// change — the adapter forwards the frames it received, then ends with the terminal SSE error
/// event. (Client-abort / reqwest cancel-on-drop is G8's; the handler returns the stream directly
/// precisely so that abort survives.)
#[tokio::test]
async fn mid_stream_error_emits_terminal_sse_event() {
    let base_url = support::spawn_truncated_sse().await;
    let app = app_for(FakeIam::allowed(), base_url, ONE_MIB);
    let resp = app.oneshot(chat_request(STREAM_BODY, Some(CALLER_KEY))).await.unwrap();

    // Status stayed 200 (the head committed before the stream broke).
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CONTENT_TYPE).unwrap(), "text/event-stream");

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(text.starts_with("data: first\n\ndata: second\n\n"), "the pre-error frames are forwarded in order: {text}");
    assert!(text.contains(r#""code":"upstream-error""#), "the stream ends with the terminal SSE error event: {text}");
    assert!(text.trim_end().ends_with("}}"), "the terminal error event is the last frame on the wire: {text}");
}

// ---- streaming toggle (SMA-505) ----------------------------------------------------------------

/// SMA-505 AC 3, gateway side: with streaming disabled a `stream: true` request is refused with
/// `400` and `param: "stream"`, and the upstream is never called. Needs no database — this
/// crate's harness drives the router via `oneshot` against a fake IAM and a fake upstream.
#[tokio::test]
async fn a_stream_request_is_refused_when_streaming_is_disabled() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for_with_streaming(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB, false);

    let resp = app.clone().oneshot(chat_request(STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["param"], "stream", "the refused field must be named: {json}");
    assert_eq!(json["error"]["code"], "streaming-disabled");
    assert!(mock.recorded().is_none(), "a refused streaming request must never reach the upstream");

    // Then repeat with `"stream": false` and assert the request still reaches the upstream —
    // otherwise this would pass against an implementation that broke chat completions entirely.
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "a non-streaming request must be unaffected by streaming being disabled");
    assert!(mock.recorded().is_some(), "a non-streaming request must still reach the upstream when streaming is disabled");
}

// ---- egress hygiene (load-bearing) ------------------------------------------------------------

#[tokio::test]
async fn egress_never_forwards_caller_credentials() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);

    // The inbound request carries the caller's OWN bearer AND a cookie — neither may reach upstream.
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .header(header::COOKIE, "session=abc-caller-cookie")
        .body(Body::from(NON_STREAM_BODY.to_owned()))
        .expect("build request");
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let recorded = mock.recorded().expect("the upstream received the proxied request");
    // Upstream saw the REAL OpenAI key — NEVER the caller's paigasus bearer.
    assert_eq!(recorded.header("authorization"), Some(format!("Bearer {REAL_KEY}").as_str()), "upstream must see the real OpenAI key");
    assert_ne!(
        recorded.header("authorization"),
        Some(format!("Bearer {CALLER_KEY}").as_str()),
        "the caller's bearer must never reach the upstream"
    );
    // No caller cookie leaked upstream.
    assert!(recorded.header("cookie").is_none(), "the caller cookie must never reach the upstream");
    // The raw body flowed upstream byte-for-byte.
    assert_eq!(recorded.body, Bytes::from(NON_STREAM_BODY), "the caller's raw body is forwarded verbatim");
}

/// SMA-635 spec §4.3: the request log names the credential kind and the scope. An API key
/// keeps its `key_id`; the prompt is still never logged.
#[tokio::test]
async fn the_request_log_names_the_credential_and_the_scope() {
    // INFO, as before SMA-689: these tests look for the `chat completion proxied` line only.
    let (logs, _guard) = capture_logs_at(tracing::Level::INFO);
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);
    let resp = app.oneshot(chat_request(NON_STREAM_BODY, Some(CALLER_KEY))).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let text = logs.text();
    let line = text.lines().find(|l| l.contains("chat completion proxied")).expect("one request log line");
    assert!(line.contains("auth=\"api_key\""), "auth=\"api_key\": {line}");
    assert!(line.contains(CALLER_SCOPE), "scope: {line}");
    assert!(line.contains(CALLER_KEY_ID), "key_id for an API key: {line}");
    assert!(!line.contains("\"hi\""), "the prompt is never logged: {line}");
}

/// SMA-635: an OIDC user bearer goes through the REAL router, middleware and handler. The log
/// line says `oidc` and the org scope and has no `key_id`; the upstream sees the real OpenAI key,
/// never the user's token and never the `paigasus-org` header.
#[tokio::test]
async fn an_oidc_user_is_proxied_with_the_org_scope() {
    // INFO, as before SMA-689: these tests look for the `chat completion proxied` line only.
    let (logs, _guard) = capture_logs_at(tracing::Level::INFO);
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(
        FakeIam {
            introspect: Introspect::User,
            allow: true,
        },
        mock.base_url.clone(),
        ONE_MIB,
    );
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {USER_TOKEN}"))
        .header("paigasus-org", USER_ORG)
        .body(Body::from(NON_STREAM_BODY.to_owned()))
        .expect("build request");
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let text = logs.text();
    let line = text.lines().find(|l| l.contains("chat completion proxied")).expect("one request log line");
    assert!(line.contains("oidc"), "{line}");
    assert!(line.contains(USER_ORG_PRN), "{line}");
    assert!(line.contains(USER_PRN), "{line}");
    assert!(!line.contains("key_id"), "no key_id for an OIDC caller: {line}");

    let recorded = mock.recorded().expect("the upstream received the proxied request");
    assert_eq!(recorded.header("authorization"), Some(format!("Bearer {REAL_KEY}").as_str()));
    assert!(recorded.header("paigasus-org").is_none(), "the org header never reaches the upstream");
}

/// SMA-635: an OIDC user whose org header is not a UUID gets the 400 through the real router,
/// and the upstream is never called.
#[tokio::test]
async fn an_oidc_user_with_an_invalid_org_header_is_400() {
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let app = app_for(
        FakeIam {
            introspect: Introspect::User,
            allow: true,
        },
        mock.base_url.clone(),
        ONE_MIB,
    );
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {USER_TOKEN}"))
        .header("paigasus-org", "acme")
        .body(Body::from(NON_STREAM_BODY.to_owned()))
        .expect("build request");
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["error"]["code"], "invalid-org-header");
    assert!(mock.recorded().is_none(), "a refused request never reaches the upstream");
}

// ---- raw truncated-stream upstream (mid-stream error) -----------------------------------------

// ---- client-abort cancel-on-drop (G8) ---------------------------------------------------------

/// Client disconnect mid-stream CANCELS the upstream request — proven end-to-end. A REAL
/// `reqwest::Client` starts a `stream:true` request through the gateway (bound on a real TCP
/// port), reads the first SSE frame (so the stream is live and the gateway↔upstream connection is
/// established + holding), then DROPS the response. The drop must propagate: axum drops the
/// gateway's response body → the `unfold` holding the reqwest stream drops → reqwest cancels the
/// upstream request → the mock's body future drops → its Drop guard flips the cancel flag.
///
/// ## Determinism (no fixed sleep)
/// The mock holds the stream open on `Poll::Pending` FOREVER after one frame, so the flag can flip
/// ONLY as a consequence of the drop — never on its own. We first assert the flag is still false
/// (nothing has been dropped), then, AFTER the drop, poll it inside a 2 s `tokio::time::timeout`
/// around a 10 ms retry loop: the test FAILS (rather than hangs) if cancellation never propagates,
/// and passes as soon as it does (typically within a few ms). The bound is a generous ceiling, not
/// a timed guess. A regression that detached the stream onto its own task (breaking cancel-on-drop)
/// would leave the flag false and fail this test at the 2 s bound.
#[tokio::test]
async fn client_abort_cancels_upstream_request() {
    let (mock, cancelled) = MockOpenAi::spawn_abortable_stream().await;
    let app = app_for(FakeIam::allowed(), mock.base_url.clone(), ONE_MIB);

    // Bind the gateway on a real ephemeral port and serve it in the background — a real socket is
    // required so reqwest's client disconnect actually reaches axum (unlike `oneshot`).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind gateway port");
    let gw_addr = listener.local_addr().expect("gateway addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // A REAL reqwest client starts the stream with a valid bearer.
    let client = reqwest::Client::new();
    let resp = client
        .post(format!("http://{gw_addr}/v1/chat/completions"))
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(STREAM_BODY)
        .send()
        .await
        .expect("gateway responds to the streaming request");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);

    let mut stream = resp.bytes_stream();
    // Read the FIRST frame — proves the stream started and the upstream is connected + holding.
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("the first chunk must arrive within 2s")
        .expect("the stream yields a first chunk")
        .expect("the first chunk is not a transport error");
    assert!(first.starts_with(b"data: "), "the first SSE frame is forwarded from the upstream: {first:?}");

    // Sanity: nothing has been dropped yet, so the upstream must still be live.
    assert!(!cancelled.load(Ordering::SeqCst), "the upstream must still be live before the client disconnects");

    // Client disconnect: dropping the stream drops the reqwest response and closes the connection.
    drop(stream);

    // The drop must propagate all the way to the upstream. Poll the flag, bounded — FAIL (not
    // hang) if cancel-on-drop never propagates.
    let propagated = tokio::time::timeout(Duration::from_secs(2), async {
        while !cancelled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(propagated.is_ok(), "client-abort must cancel the upstream request within 2s (cancel-on-drop propagated end-to-end)");
    assert!(cancelled.load(Ordering::SeqCst), "the mock's Drop guard flipped the cancel flag");

    server.abort();
    drop(mock);
}

// ---- SMA-700: one DPoP request end to end ---------------------------------------------------

/// A DPoP user. The API-key leg must not run (D15). `introspect_token` and `is_authorized_self`
/// record what the gateway sent.
#[derive(Default)]
struct DpopIam {
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Iam for DpopIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("this test never probes readiness")
    }
    async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        panic!("D15: the DPoP scheme skips the API-key leg")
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

    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, _action: &str, resource_prn: &str) -> Result<bool, IamError> {
        let caller = match caller {
            CallerCredential::Dpop { token, proof } => format!("dpop {token} {proof}"),
            other => format!("{other:?}"),
        };
        self.calls.lock().unwrap().push(format!("authorize {caller} {principal_prn} {resource_prn}"));
        Ok(true)
    }

    async fn introspect_token(&self, token: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        let dpop = dpop.expect("a DPoP request forwards its context");
        self.calls.lock().unwrap().push(format!("introspect {token} {} {} {}", dpop.method, dpop.path, dpop.proof));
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

#[tokio::test]
async fn one_dpop_request_end_to_end() {
    let canned = r#"{"id":"chatcmpl-dpop","object":"chat.completion","choices":[{"index":0}]}"#;
    let mock = MockOpenAi::spawn_json(StatusCode::OK, canned).await;
    let iam = DpopIam::default();
    let calls = iam.calls.clone();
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
    let app = router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key(REAL_KEY),
        credential_test: None,
        agent_screen: None,
        iam: Arc::new(iam),
        clients: Arc::new(openai),
        max_request_bytes: ONE_MIB,
        max_response_bytes: 33_554_432,
        capabilities: paigasus_gateway::service_info::Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits: None,
        dpop_enabled: true,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage: None,
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("DPoP {USER_TOKEN}"))
        .header("DPoP", "proof.for.chat")
        .body(Body::from(NON_STREAM_BODY))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            format!("introspect {USER_TOKEN} POST /v1/chat/completions proof.for.chat"),
            format!("authorize dpop {USER_TOKEN} proof.for.chat {USER_PRN} {USER_ORG_PRN}"),
        ]
    );
    assert_eq!(mock.recorded().unwrap().body, Bytes::from(NON_STREAM_BODY), "the request reached the upstream");
}

/// SMA-759: the chunked mock sends `count` chunks with no `content-length` and counts the body
/// bytes it yielded.
#[tokio::test]
async fn the_chunked_mock_sends_count_chunks_without_a_length() {
    let mock = MockOpenAi::spawn_chunked(StatusCode::OK, Bytes::from(vec![b'x'; 100]), Some(3)).await;
    let resp = reqwest::Client::new().get(&mock.base_url).send().await.unwrap();
    assert!(resp.headers().get(reqwest::header::CONTENT_LENGTH).is_none(), "no content-length");
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.len(), 300);
    assert_eq!(mock.bytes_written(), 300);
}

// ---- SMA-986: the model route of each call ---------------------------------------------------

/// POST `body` through `app` with the authorized caller key. Returns the status and the JSON body.
async fn post(app: Router, body: &str) -> (StatusCode, serde_json::Value) {
    let resp = app.oneshot(chat_request(body, Some(CALLER_KEY))).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

/// A model whose vendor id differs from its name: the upstream gets the vendor id, and every other
/// byte of the body is the same. The key is the route's key.
#[tokio::test]
async fn the_vendor_model_id_replaces_the_name_and_the_route_key_is_sent() {
    use paigasus_iam_core::model_registry::ModelProvider;
    use support::model_iam::{StaticRoutes, route_cache, test_key};

    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let mut routes = StaticRoutes::for_tests();
    routes.extra.push(("fast".to_owned(), "gpt-4o-2024-08-06".to_owned(), ModelProvider::OpenAi));
    let app = app_byok(FakeIam::allowed(), mock.base_url.clone(), Some(route_cache(routes)), test_key("sk-byok-org-key"));
    let body = r#"{"messages":[{"role":"user","content":"say \"model\": fast"}], "model":"fast","stream":false}"#;
    let (status, _) = post(app, body).await;
    assert_eq!(status, StatusCode::OK);
    let rec = mock.recorded().expect("the upstream got the request");
    assert_eq!(
        std::str::from_utf8(&rec.body).unwrap(),
        r#"{"messages":[{"role":"user","content":"say \"model\": fast"}], "model":"gpt-4o-2024-08-06","stream":false}"#
    );
    assert_eq!(rec.header("authorization"), Some("Bearer sk-byok-org-key"));
}

/// Each refusal of the route comes before the upstream: the status, the code, and no request.
#[tokio::test]
async fn the_route_refusals_make_no_upstream_call() {
    use support::model_iam::{FixedKey, test_key, test_routes};

    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let url = mock.base_url.clone();
    // An unknown model: 404, and the message names it.
    let (status, body) = post(app_byok(FakeIam::allowed(), url.clone(), test_routes(), test_key(REAL_KEY)), r#"{"model":"nope","messages":[]}"#).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("model-not-configured")));
    assert!(body["error"]["message"].as_str().unwrap().contains("nope"), "{body}");
    // An Anthropic model on the chat route: 400.
    let (status, body) = post(app_byok(FakeIam::allowed(), url.clone(), test_routes(), test_key(REAL_KEY)), r#"{"model":"claude-x","messages":[]}"#).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("model-protocol-mismatch")));
    // No route cache: fail closed with 503.
    let (status, body) = post(app_byok(FakeIam::allowed(), url.clone(), None, test_key(REAL_KEY)), NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("model-registry-unavailable")));
    // No resolver, and a resolver that fails: 503.
    let (status, body) = post(app_byok(FakeIam::allowed(), url.clone(), test_routes(), None), NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")));
    let failing: Option<Arc<dyn SecretResolver>> = Some(Arc::new(FixedKey { key: None }));
    let (status, body) = post(app_byok(FakeIam::allowed(), url.clone(), test_routes(), failing), NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")));
    assert_eq!(mock.request_count(), 0, "no refused call reaches the upstream");
}

/// SMA-1029: a model that supports only `/v1/responses` is refused on the chat route, before the
/// upstream. The same model is served when it supports the chat route.
#[tokio::test]
async fn a_responses_only_model_is_refused_on_chat_with_no_upstream_call() {
    use paigasus_iam_core::model_registry::ApiSupport;
    use support::model_iam::{test_key, test_routes_with_api_support};

    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let url = mock.base_url.clone();
    let app = app_byok(FakeIam::allowed(), url.clone(), test_routes_with_api_support(ApiSupport::Responses), test_key(REAL_KEY));
    let (status, body) = post(app, NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("model-api-unsupported")), "{body}");
    assert_eq!(body["error"]["param"], "model");
    assert_eq!(body["error"]["message"], "The model does not support this endpoint. It supports only /v1/responses.");
    assert_eq!(mock.request_count(), 0, "the refused call does not reach the upstream");

    let app = app_byok(FakeIam::allowed(), url, test_routes_with_api_support(ApiSupport::ChatCompletions), test_key(REAL_KEY));
    assert_eq!(post(app, NON_STREAM_BODY).await.0, StatusCode::OK);
    assert_eq!(mock.request_count(), 1);
}

/// A base URL that the address rules refuse (plain `http` to a public host, for an org with no
/// private target) is 503 `model-credential-unavailable`, with no upstream call.
#[tokio::test]
async fn a_refused_base_url_is_model_credential_unavailable() {
    use paigasus_gateway::domain::model_routes::{ModelRouteSource, ScopeKey, ScopeRoutes, SourceError};
    use support::model_iam::{StaticRoutes, set_base_urls, test_key};

    struct HttpBase(StaticRoutes);
    #[async_trait::async_trait]
    impl ModelRouteSource for HttpBase {
        async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            let mut r = self.0.routes(key).await?;
            set_base_urls(&mut r, "http://api.example.com/v1");
            Ok(r)
        }
    }
    let mock = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let cache = paigasus_gateway::application::model_routes::ModelRouteCache::new(
        Arc::new(HttpBase(StaticRoutes::for_tests())),
        paigasus_gateway::application::model_routes::ModelRouteSettings::default(),
        Arc::new(paigasus_gateway::domain::limits::SystemClock),
        Arc::new(paigasus_gateway::application::model_routes::NoopObserver),
    );
    let (status, body) = post(app_byok(FakeIam::allowed(), mock.base_url.clone(), Some(cache), test_key(REAL_KEY)), NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")));
    assert_eq!(mock.request_count(), 0);
}

/// A1: no log line holds the vendor key, the sealed blob, or a vendor error body that echoes the
/// key, on a served call, a vendor error and a blob that does not open. The request line names the
/// credential id and generation.
#[tokio::test]
async fn no_log_line_holds_the_key_or_the_blob() {
    use support::model_iam::{TEST_BLOB, test_key, test_routes};

    let (logs, _guard) = capture_logs_at(tracing::Level::TRACE);
    let echo = format!(r#"{{"error":{{"message":"Incorrect API key provided: {REAL_KEY}","type":"invalid_request_error"}}}}"#);
    let ok = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let (status, _) = post(app_byok(FakeIam::allowed(), ok.base_url.clone(), test_routes(), test_key(REAL_KEY)), NON_STREAM_BODY).await;
    assert_eq!(status, StatusCode::OK);
    let bad = MockOpenAi::spawn_json(StatusCode::UNAUTHORIZED, echo).await;
    let (status, _) = post(app_byok(FakeIam::allowed(), bad.base_url.clone(), test_routes(), test_key(REAL_KEY)), NON_STREAM_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the vendor answer passes through to the caller");
    // A real resolver: the placeholder blob does not open.
    let ring = Arc::new(paigasus_model_seal::KeyRing::new(vec![zeroize::Zeroizing::new([7u8; 32])]).expect("a ring"));
    let sealed: Option<Arc<dyn SecretResolver>> = Some(Arc::new(SealedResolver::new(ring)));
    let (status, body) = post(app_byok(FakeIam::allowed(), ok.base_url.clone(), test_routes(), sealed), NON_STREAM_BODY).await;
    assert_eq!((status, body["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("model-credential-unavailable")));

    let text = logs.text();
    assert!(text.contains("model_credential_id="), "the request line names the credential:\n{text}");
    assert!(text.contains("credential_generation=1"), "{text}");
    assert!(text.contains("the model credential could not be resolved"), "the open failure is logged:\n{text}");
    let blob = std::str::from_utf8(TEST_BLOB).unwrap();
    for (what, needle) in [("the key", REAL_KEY), ("the blob", blob), ("a blob Debug", "<sealed"), ("the blob bytes", "115, 101, 97")] {
        assert!(!text.contains(needle), "{what} is in the logs:\n{text}");
    }
}

/// A1: a vendor error body that repeats the key reaches the caller with `[redacted]` in place of
/// the key: buffered, streamed, and with the key split across two chunks.
#[tokio::test]
async fn a_vendor_error_body_never_shows_the_key_to_the_caller() {
    use support::model_iam::{KEY_ECHO_SCRUBBED, key_echo_chunks, test_key, test_routes};

    for body in [NON_STREAM_BODY, STREAM_BODY] {
        let mock = MockOpenAi::spawn_split_json(StatusCode::UNAUTHORIZED, key_echo_chunks(REAL_KEY)).await;
        let resp = app_byok(FakeIam::allowed(), mock.base_url.clone(), test_routes(), test_key(REAL_KEY))
            .oneshot(chat_request(body, Some(CALLER_KEY)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{body}");
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), KEY_ECHO_SCRUBBED, "{body}");
    }
}

/// A2: two orgs use the same model name with their own key and base URL. The calls share one route
/// cache, one resolver and one client pool. Each call reaches only the upstream of its own org,
/// with the key of its own org.
#[tokio::test]
async fn two_orgs_with_the_same_model_name_reach_only_their_own_upstream_and_key() {
    use paigasus_gateway::config::PrivateTarget;
    use support::limits::{ORG_A, ORG_A_PRN, PRINCIPAL_1, PRINCIPAL_2, ScopedIam};
    use support::model_iam::{OrgBaseUrls, OrgKeys, StaticRoutes};

    const ORG_B: &str = "0190a100-0000-7000-8000-0000000000b2";
    let org_a = uuid::Uuid::parse_str(ORG_A).unwrap();
    let org_b = uuid::Uuid::parse_str(ORG_B).unwrap();
    let mock_a = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let mock_b = MockOpenAi::spawn_json(StatusCode::OK, "{}").await;
    let source = OrgBaseUrls {
        routes: StaticRoutes::default(),
        base_urls: [(org_a, mock_a.base_url.clone()), (org_b, mock_b.base_url.clone())].into_iter().collect(),
    };
    let cache = ModelRouteCache::new(
        Arc::new(source),
        paigasus_gateway::application::model_routes::ModelRouteSettings::default(),
        Arc::new(paigasus_gateway::domain::limits::SystemClock),
        Arc::new(paigasus_gateway::application::model_routes::NoopObserver),
    );
    let secrets: Arc<dyn SecretResolver> = Arc::new(OrgKeys([(org_a, "sk-org-a".to_owned()), (org_b, "sk-org-b".to_owned())].into_iter().collect()));
    // The mocks are on loopback over `http`, so each org has a private target for them.
    let targets: Vec<PrivateTarget> = [org_a, org_b]
        .map(|org| PrivateTarget {
            org,
            cidrs: vec!["127.0.0.1/32".to_owned()],
        })
        .to_vec();
    let clients = Arc::new(
        ModelClients::from_parts(
            &OpenAiConfig {
                base_url: "https://operator.invalid".to_owned(),
                extra_ca_bundle_path: None,
            },
            None,
            UpstreamTimeouts {
                connect: Duration::from_secs(10),
                first_byte: Duration::from_secs(30),
                stream_idle: Duration::from_secs(300),
            },
            &targets,
            Vec::new(),
            Arc::new(paigasus_net_guard::SystemLookup),
        )
        .expect("clients build"),
    );
    let app = |iam: Arc<dyn Iam>| {
        router(AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agents: None,
            model_routes: Some(Arc::clone(&cache)),
            secrets: Some(Arc::clone(&secrets)),
            credential_test: None,
            agent_screen: None,
            iam,
            clients: Arc::clone(&clients),
            max_request_bytes: ONE_MIB,
            max_response_bytes: 33_554_432,
            capabilities: paigasus_gateway::service_info::Capabilities {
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
        })
    };
    let org_b_prn = format!("prn:pgs:iam:::organization/{ORG_B}");
    for (iam, round) in [
        (ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN), 1),
        (ScopedIam::arc(PRINCIPAL_2, &org_b_prn), 1),
        (ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN), 2),
    ] {
        let (status, body) = post(app(iam), NON_STREAM_BODY).await;
        assert_eq!(status, StatusCode::OK, "round {round}: {body}");
    }
    assert_eq!((mock_a.request_count(), mock_b.request_count()), (2, 1), "each call reaches its own org's upstream");
    assert_eq!(mock_a.recorded().expect("org A").header("authorization"), Some("Bearer sk-org-a"));
    assert_eq!(mock_b.recorded().expect("org B").header("authorization"), Some("Bearer sk-org-b"));
}
