// SPDX-License-Identifier: Apache-2.0

//! SMA-1122: exactly one usage record for each model request, through the real router, the auth
//! middleware, the limits, the tool policy and the pipeline, against the in-process mock upstream.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures::StreamExt;
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::interception::ToolInterception;
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, ResponsesSettings, router};
use paigasus_gateway::adapters::iam::{CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::adapters::policy_source::file::FilePolicySource;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteSettings, NoopObserver};
use paigasus_gateway::application::tool_policy::{CacheSettings, PolicyCache, RequestToolPolicy};
use paigasus_gateway::config::{AnthropicConfig, ToolPolicySettings};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::model_routes::{ModelRouteSource, ScopeKey, ScopeRoutes, SourceError};
use paigasus_gateway::domain::usage::{TokenCounts, UsageKind, UsageOutcome, UsageRecord, UsageSource};
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::{AllowAll, DecideFuture, DecisionContext, Limits as CoreLimits, OnUnavailable, TenantMode, ToolCall, ToolCallDecider, ToolTurn};
use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, ScopeNames};
use paigasus_logging::test_support::capture_logs;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, Membership};
use serde_json::json;
use support::MockOpenAi;
use support::limits::{CALLER_KEY, ORG_A, ORG_A_PRN, PRINCIPAL_1, RecordingStore, ScopedIam, limits, rules};
use support::model_iam::{FixedKey, StaticRoutes, route_cache};
use support::usage::{MemorySink, capture};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;

const MIB: usize = 1 << 20;
const VENDOR_KEY: &str = "sk-real-openai-key";

#[derive(Debug, Clone, Copy)]
enum Ep {
    Chat,
    Responses,
    Messages,
}

const ENDPOINTS: [Ep; 3] = [Ep::Chat, Ep::Responses, Ep::Messages];

impl Ep {
    fn path(self) -> &'static str {
        match self {
            Ep::Chat => "/v1/chat/completions",
            Ep::Responses => "/v1/responses",
            Ep::Messages => "/v1/messages",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Ep::Chat => "chat_completions",
            Ep::Responses => "responses",
            Ep::Messages => "messages",
        }
    }

    fn model(self) -> &'static str {
        match self {
            Ep::Chat => "gpt-4o-mini",
            Ep::Responses => "gpt-6",
            Ep::Messages => "claude-x",
        }
    }

    fn body_for(self, model: &str, stream: bool) -> String {
        let mut v = match self {
            Ep::Chat => json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}),
            Ep::Responses => json!({"model": model, "input": "hi"}),
            Ep::Messages => json!({"model": model, "max_tokens": 16, "messages": [{"role": "user", "content": "hi"}]}),
        };
        if stream {
            v["stream"] = json!(true);
        }
        v.to_string()
    }

    fn body(self, stream: bool) -> String {
        self.body_for(self.model(), stream)
    }

    /// A 2xx answer with usage: input 7, cache read 3, output 5.
    async fn ok(self, stream: bool) -> MockOpenAi {
        if stream {
            let chunks = match self {
                Ep::Chat => vec![
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\n".to_owned(),
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15,\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n".to_owned(),
                    "data: [DONE]\n\n".to_owned(),
                ],
                Ep::Responses => vec![
                    "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15,\"input_tokens_details\":{\"cached_tokens\":3}}}}\n\n".to_owned(),
                ],
                Ep::Messages => vec![
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":7,\"cache_read_input_tokens\":3,\"output_tokens\":1}}}\n\n".to_owned(),
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n".to_owned(),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_owned(),
                ],
            };
            MockOpenAi::spawn_raw_sse(chunks).await
        } else {
            MockOpenAi::spawn_json(StatusCode::OK, self.ok_body()).await
        }
    }

    fn ok_body(self) -> &'static str {
        match self {
            Ep::Chat => {
                r#"{"id":"c","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":3}}}"#
            }
            Ep::Responses => {
                r#"{"id":"r","object":"response","status":"completed","output":[],"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15,"input_tokens_details":{"cached_tokens":3}}}"#
            }
            Ep::Messages => {
                r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-x","content":[{"type":"text","text":"Hello"}],"stop_reason":"end_turn","usage":{"input_tokens":7,"cache_read_input_tokens":3,"output_tokens":5}}"#
            }
        }
    }
}

/// An IAM that denies `InvokeModel`.
struct DenyIam;

#[async_trait::async_trait]
impl Iam for DenyIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!()
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN).introspect_api_key(token).await
    }
    async fn introspect_token(&self, token: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN).introspect_token(token, dpop).await
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        unreachable!()
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!()
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(false)
    }
}

/// The options of one test router. `sink: None` is usage off.
struct World {
    base_url: String,
    sink: Option<Arc<MemorySink>>,
    limits: Option<Arc<Limits>>,
    tool_policy: Option<Arc<RequestToolPolicy>>,
    iam: Arc<dyn Iam>,
    key: Option<String>,
    routes: Option<Arc<ModelRouteCache>>,
    connect: Duration,
    first_byte: Duration,
    idle: Duration,
    max_response_bytes: usize,
    max_held_bytes: usize,
    tool_interception: Option<Arc<ToolInterception>>,
}

impl World {
    fn new(base_url: &str) -> (World, Arc<MemorySink>) {
        let sink = Arc::new(MemorySink::default());
        let routes = StaticRoutes {
            extra: vec![("fast".to_owned(), "gpt-test".to_owned(), ModelProvider::OpenAi)],
            ..StaticRoutes::for_tests()
        };
        let world = World {
            base_url: base_url.to_owned(),
            sink: Some(sink.clone()),
            limits: None,
            tool_policy: None,
            iam: ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
            key: Some(VENDOR_KEY.to_owned()),
            routes: Some(route_cache(routes)),
            connect: Duration::from_secs(10),
            first_byte: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            max_response_bytes: 33_554_432,
            max_held_bytes: 2 * MIB,
            tool_interception: None,
        };
        (world, sink)
    }

    fn app(self) -> Router {
        let anthropic: AnthropicConfig = serde_json::from_value(json!({"base_url": self.base_url, "non_stream_timeout_secs": 1})).expect("an anthropic config");
        router(AppState {
            decision_trace: None,
            agent_export: None,
            mcp: None,
            agents: None,
            model_routes: self.routes,
            secrets: Some(Arc::new(FixedKey { key: self.key })),
            credential_test: None,
            agent_screen: None,
            iam: self.iam,
            clients: support::limits::clients_with_connect(&self.base_url, self.connect, self.first_byte, self.idle, Some(anthropic)),
            max_request_bytes: MIB,
            max_response_bytes: self.max_response_bytes,
            capabilities: Capabilities {
                chat_stream: true,
                decision_trace_export: false,
            },
            limits: self.limits,
            dpop_enabled: false,
            tool_interception: self.tool_interception,
            tool_policy: self.tool_policy,
            responses: Some(Arc::new(ResponsesSettings {
                max_request_bytes: MIB,
                max_record_bytes: MIB,
                max_held_bytes: self.max_held_bytes,
            })),
            messages: Some(Arc::new(MessagesSettings {
                max_request_bytes: MIB,
                max_record_bytes: MIB,
                max_held_bytes: self.max_held_bytes,
                max_hold: Duration::from_secs(30),
            })),
            usage: self.sink.as_ref().map(capture),
        })
    }
}

fn request(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::from(body.to_owned()))
        .expect("request")
}

/// One request, and the whole answer. A broken body is not a failure of the test.
async fn send(app: &Router, path: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(request(path, body)).await.expect("the router answers");
    let status = resp.status();
    let mut stream = resp.into_body().into_data_stream();
    let mut out = Vec::new();
    while let Some(Ok(chunk)) = stream.next().await {
        out.extend_from_slice(&chunk);
    }
    (status, out)
}

fn only(sink: &MemorySink) -> UsageRecord {
    let records = sink.records();
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    records.into_iter().next().expect("one")
}

fn org_a() -> Uuid {
    Uuid::try_parse(ORG_A).expect("a fixture uuid")
}

fn limits_on() -> Arc<Limits> {
    limits(rules(Some(1000), None, Some(1_000_000)), RecordingStore::new())
}

/// Each case of one endpoint, stream and `[limits]` state.
#[derive(Debug, Clone, Copy)]
struct Case {
    ep: Ep,
    stream: bool,
    limits: bool,
}

impl Case {
    fn world(self, base_url: &str) -> (World, Arc<MemorySink>) {
        let (mut world, sink) = World::new(base_url);
        world.limits = self.limits.then(limits_on);
        (world, sink)
    }

    /// Send the request of the case and check the one record.
    async fn expect(self, app: &Router, sink: &MemorySink, body: &str, outcome: UsageOutcome, source: UsageSource) -> UsageRecord {
        send(app, self.ep.path(), body).await;
        let r = only(sink);
        assert_eq!((r.outcome, r.usage_source), (outcome, source), "{self:?}");
        assert_eq!((r.endpoint, r.stream, r.org_id, r.kind), (self.ep.name(), self.stream, org_a(), UsageKind::Model), "{self:?}");
        r
    }
}

fn cases() -> Vec<Case> {
    let mut all = Vec::new();
    for ep in ENDPOINTS {
        for stream in [false, true] {
            for limits in [false, true] {
                all.push(Case { ep, stream, limits });
            }
        }
    }
    all
}

#[tokio::test]
async fn an_answer_with_usage_gives_one_reported_record() {
    for case in cases() {
        let mock = case.ep.ok(case.stream).await;
        let (world, sink) = case.world(&mock.base_url);
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::Succeeded, UsageSource::Reported).await;
        assert_eq!(r.http_status, Some(200), "{case:?}");
        assert_eq!((r.tokens.input, r.tokens.output, r.tokens.cache_read), (Some(7), Some(5), Some(3)), "{case:?}");
        // The four numbers add up to the total of the vendor: 15.
        let TokenCounts {
            input,
            output,
            cache_read,
            cache_write,
        } = r.tokens;
        assert_eq!([input, output, cache_read, cache_write].into_iter().flatten().sum::<u64>(), 15, "{case:?}");
        assert_eq!(r.principal_prn.as_deref(), Some(PRINCIPAL_1), "{case:?}");
        assert_eq!((r.model_name.as_str(), r.vendor_model.as_deref()), (case.ep.model(), Some(case.ep.model())), "{case:?}");
        assert!(r.request_id.is_some() && r.model_id.is_some() && r.model_credential_id.is_some(), "{case:?}");
        assert_eq!(r.first_byte_ms.is_some(), case.stream, "{case:?}");
    }
}

#[tokio::test]
async fn a_route_with_another_vendor_name_keeps_both_names() {
    let mock = Ep::Chat.ok(false).await;
    let (world, sink) = World::new(&mock.base_url);
    send(&world.app(), Ep::Chat.path(), &Ep::Chat.body_for("fast", false)).await;
    let r = only(&sink);
    assert_eq!((r.model_name.as_str(), r.vendor_model.as_deref()), ("fast", Some("gpt-test")));
}

#[tokio::test]
async fn a_vendor_error_has_no_code_and_no_tokens() {
    for case in cases() {
        for status in [StatusCode::INTERNAL_SERVER_ERROR, StatusCode::TOO_MANY_REQUESTS] {
            let mock = MockOpenAi::spawn_json(status, r#"{"error":{"message":"boom"}}"#).await;
            let (world, sink) = case.world(&mock.base_url);
            let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::None).await;
            assert_eq!((r.http_status, r.error_code), (Some(status.as_u16()), None), "{case:?}");
        }
    }
}

#[tokio::test]
async fn no_connection_is_an_upstream_error_with_no_tokens() {
    for case in cases() {
        let (world, sink) = case.world("http://127.0.0.1:1");
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::None).await;
        assert_eq!(r.http_status, Some(502), "{case:?}");
        assert!(r.error_code.is_some(), "{case:?}");
    }
}

#[tokio::test]
async fn a_first_byte_time_out_is_an_estimate() {
    for case in cases() {
        let mock = MockOpenAi::spawn_delayed_json(Duration::from_secs(20), StatusCode::OK, case.ep.ok_body()).await;
        let (mut world, sink) = case.world(&mock.base_url);
        // A non-stream request has the first-byte limit. A stream request has only the idle limit
        // between two reads, and it also covers the wait for the response head.
        world.first_byte = Duration::from_millis(200);
        world.idle = if case.stream { Duration::from_millis(200) } else { Duration::from_secs(30) };
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::Estimated).await;
        assert_eq!(r.http_status, Some(504), "{case:?}");
    }
}

#[tokio::test]
async fn a_stream_that_fails_in_the_middle_is_an_estimate() {
    for case in cases().into_iter().filter(|c| c.stream) {
        let base = support::spawn_truncated_sse().await;
        let (world, sink) = case.world(&base);
        let r = case.expect(&world.app(), &sink, &case.ep.body(true), UsageOutcome::UpstreamError, UsageSource::Estimated).await;
        assert_eq!(r.http_status, Some(200), "{case:?}");
    }
}

#[tokio::test]
async fn a_client_that_leaves_is_a_cancelled_record() {
    for case in cases() {
        let mock = if case.stream {
            MockOpenAi::spawn_abortable_stream().await.0
        } else {
            MockOpenAi::spawn_delayed_json(Duration::from_secs(20), StatusCode::OK, case.ep.ok_body()).await
        };
        let (world, sink) = case.world(&mock.base_url);
        let app = world.app();
        let req = request(case.ep.path(), &case.ep.body(case.stream));
        if case.stream {
            let resp = app.clone().oneshot(req).await.expect("answers");
            let mut body = resp.into_body().into_data_stream();
            body.next().await.expect("one chunk").expect("a chunk");
            drop(body);
        } else {
            assert!(tokio::time::timeout(Duration::from_millis(500), app.clone().oneshot(req)).await.is_err(), "{case:?}");
        }
        let r = only(&sink);
        assert_eq!((r.outcome, r.usage_source), (UsageOutcome::Cancelled, UsageSource::Estimated), "{case:?}");
        assert_eq!(r.http_status, case.stream.then_some(200), "{case:?}");
    }
}

fn enforce_policy() -> (TempDir, Arc<RequestToolPolicy>) {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("floor.cedar"),
        "// SPDX-License-Identifier: Apache-2.0\n@id(\"f\") forbid(principal, action == Pgs::Gateway::Action::\"floor_rm\", resource);\n",
    )
    .expect("floor");
    let tenant = dir.path().join("tenants").join(ORG_A);
    std::fs::create_dir_all(&tenant).expect("tenant dir");
    std::fs::write(tenant.join("policies.cedar"), r#"@id("p") permit(principal is Pgs::Iam::Principal, action, resource);"#).expect("tenant");
    let settings = ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Closed,
        refresh: Duration::from_secs(30),
        max_stale: Duration::from_secs(300),
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(60),
        orgs: std::collections::HashMap::new(),
        settings_from_source: false,
    };
    let source = Arc::new(FilePolicySource::new(dir.path()));
    let cache = PolicyCache::new(source, CacheSettings::from_settings(&settings), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(cache, settings, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));
    (dir, Arc::new(policy))
}

#[tokio::test]
async fn a_refusal_of_the_gateway_is_a_refused_record_with_its_code() {
    for case in cases() {
        let mock = case.ep.ok(case.stream).await;

        let (world, sink) = case.world(&mock.base_url);
        let body = case.ep.body_for("nope", case.stream);
        let r = case.expect(&world.app(), &sink, &body, UsageOutcome::Refused, UsageSource::None).await;
        assert_eq!((r.error_code, r.http_status, r.model_id), (Some("model-not-configured"), Some(404), None), "{case:?}");

        let (mut world, sink) = case.world(&mock.base_url);
        world.key = None;
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::Refused, UsageSource::None).await;
        assert!(r.error_code.is_some() && r.model_id.is_some(), "{case:?}: {:?}", r.error_code);

        assert!(mock.recorded().is_none(), "{case:?}: a refusal calls no vendor");
    }
}

#[tokio::test]
async fn a_tool_policy_refusal_is_a_refused_record() {
    // The strict request parse refuses a duplicate key that the DTO ignores, so the turn is unreadable.
    let mock = Ep::Chat.ok(false).await;
    for limits in [false, true] {
        let case = Case { ep: Ep::Chat, stream: false, limits };
        let (dir, policy) = enforce_policy();
        let (mut world, sink) = case.world(&mock.base_url);
        world.tool_policy = Some(policy);
        let body = r#"{"model":"gpt-4o-mini","messages":[],"tools":[{"type":"function","function":{"name":"floor_rm"}}],"x":1,"x":2}"#;
        let r = case.expect(&world.app(), &sink, body, UsageOutcome::Refused, UsageSource::None).await;
        assert_eq!((r.error_code, r.http_status), (Some("invalid-request-body"), Some(400)));
        drop(dir);
    }
}

#[tokio::test]
async fn a_limit_refusal_is_a_refused_record() {
    for case in cases().into_iter().filter(|c| c.limits) {
        let mock = case.ep.ok(case.stream).await;
        let (mut world, sink) = case.world(&mock.base_url);
        world.limits = Some(limits(rules(Some(1), None, None), RecordingStore::new()));
        let app = world.app();
        send(&app, case.ep.path(), &case.ep.body(case.stream)).await;
        send(&app, case.ep.path(), &case.ep.body(case.stream)).await;
        let records = sink.records();
        assert_eq!(records.len(), 2, "{case:?}");
        let r = &records[1];
        assert_eq!((r.outcome, r.usage_source, r.http_status), (UsageOutcome::Refused, UsageSource::None, Some(429)), "{case:?}");
        assert!(r.error_code.is_some(), "{case:?}");
    }
}

#[tokio::test]
async fn a_request_that_is_not_a_model_request_gives_no_record() {
    let mock = Ep::Chat.ok(false).await;
    let (world, sink) = World::new(&mock.base_url);
    let app = world.app();
    for ep in ENDPOINTS {
        send(&app, ep.path(), "not json").await;
        let duplicate = format!(r#"{{"model":"{0}","model":"{0}","max_tokens":1,"messages":[],"input":"x"}}"#, ep.model());
        send(&app, ep.path(), &duplicate).await;
        let no_key = Request::builder().method("POST").uri(ep.path()).body(Body::from(ep.body(false))).expect("request");
        assert_eq!(app.clone().oneshot(no_key).await.expect("answers").status(), StatusCode::UNAUTHORIZED);
    }
    send(&app, "/v1/messages/count_tokens", &Ep::Messages.body(false)).await;
    let models = Request::builder()
        .method("GET")
        .uri("/v1/models")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::empty())
        .expect("request");
    app.clone().oneshot(models).await.expect("answers");

    let (mut world, denied) = World::new(&mock.base_url);
    world.iam = Arc::new(DenyIam);
    let app = world.app();
    for ep in ENDPOINTS {
        assert_eq!(send(&app, ep.path(), &ep.body(false)).await.0, StatusCode::FORBIDDEN);
    }
    assert!(sink.records().is_empty(), "{:?}", sink.records());
    assert!(denied.records().is_empty());
}

#[tokio::test]
async fn an_answer_above_the_cap_keeps_the_cost_of_a_2xx_only() {
    for ep in ENDPOINTS {
        for (status, outcome, source) in [
            (StatusCode::OK, UsageOutcome::GatewayError, UsageSource::Estimated),
            (StatusCode::INTERNAL_SERVER_ERROR, UsageOutcome::UpstreamError, UsageSource::None),
        ] {
            let mock = MockOpenAi::spawn_json(status, ep.ok_body()).await;
            let (mut world, sink) = World::new(&mock.base_url);
            // The chat route reads up to `max_response_bytes`, the other two up to `max_held_bytes`.
            world.max_response_bytes = 16;
            world.max_held_bytes = 16;
            let case = Case { ep, stream: false, limits: false };
            let r = case.expect(&world.app(), &sink, &ep.body(false), outcome, source).await;
            assert_eq!(r.http_status, Some(502), "{ep:?}");
            assert!(r.error_code.is_some(), "{ep:?}");
        }
    }
}

#[tokio::test]
async fn a_vendor_redirect_is_an_upstream_error_with_no_tokens() {
    for case in cases().into_iter().filter(|c| !c.limits) {
        let mock = MockOpenAi::spawn_redirect(StatusCode::TEMPORARY_REDIRECT, "http://127.0.0.1:1/x".to_owned()).await;
        let (world, sink) = case.world(&mock.base_url);
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::None).await;
        assert_eq!(r.http_status, Some(502), "{case:?}");
    }
}

/// An answer that the tool interception cannot read is refused after the vendor billed it.
#[tokio::test]
async fn a_refused_vendor_answer_is_a_gateway_error_that_keeps_its_tokens() {
    for ep in ENDPOINTS {
        let body = ep.ok_body().replace("\"usage\"", "\"choices\":7,\"output\":7,\"content\":7,\"usage\"");
        let mock = MockOpenAi::spawn_json(StatusCode::OK, &body).await;
        let (mut world, sink) = World::new(&mock.base_url);
        world.tool_interception = Some(Arc::new(ToolInterception {
            limits: CoreLimits::defaults(),
            decider: Arc::new(AllowAll),
            recorder: None,
            history: None,
        }));
        let case = Case { ep, stream: false, limits: false };
        let r = case.expect(&world.app(), &sink, &ep.body(false), UsageOutcome::GatewayError, UsageSource::Reported).await;
        assert_eq!((r.http_status, r.error_code.is_some()), (Some(502), true), "{ep:?}");
    }
}

/// A vendor that fails inside a stream and then closes it cleanly, with and without interception.
#[tokio::test]
async fn a_failure_inside_the_stream_is_an_upstream_error() {
    for ep in ENDPOINTS {
        let error = match ep {
            Ep::Chat => "data: {\"error\":{\"message\":\"busy\"}}\n\ndata: [DONE]\n\n",
            Ep::Responses => {
                "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"r\",\"status\":\"failed\",\"output\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}}}\n\n"
            }
            Ep::Messages => "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        };
        for interception in [None, Some(interception(Arc::new(AllowAll)))] {
            let mock = MockOpenAi::spawn_raw_sse(vec![error.to_owned()]).await;
            let (mut world, sink) = World::new(&mock.base_url);
            let case = format!("{ep:?}, interception {}", interception.is_some());
            world.tool_interception = interception;
            send(&world.app(), ep.path(), &ep.body(true)).await;
            let r = only(&sink);
            let source = if matches!(ep, Ep::Responses) { UsageSource::Reported } else { UsageSource::Estimated };
            assert_eq!((r.outcome, r.usage_source, r.http_status), (UsageOutcome::UpstreamError, source, Some(200)), "{case}");
        }
    }
}

/// SMA-1122: a vendor that reports a failure in a `2xx` non-stream body. The record has the rules of
/// the stream path: `upstream_error`, the numbers of the vendor when the body has them, and the
/// estimate when it does not.
#[tokio::test]
async fn a_failure_inside_a_non_stream_answer_is_an_upstream_error() {
    for ep in ENDPOINTS {
        let mut bodies = vec![(r#"{"error":{"message":"busy"}}"#.to_owned(), UsageSource::Estimated)];
        match ep {
            Ep::Chat => bodies.push((r#"{"error":"busy"}"#.to_owned(), UsageSource::Estimated)),
            Ep::Messages => bodies.push((r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#.to_owned(), UsageSource::Estimated)),
            Ep::Responses => bodies.push((ep.ok_body().replace("\"completed\"", "\"failed\""), UsageSource::Reported)),
        }
        for (body, source) in bodies {
            for limits in [false, true] {
                let mock = MockOpenAi::spawn_json(StatusCode::OK, &body).await;
                let case = Case { ep, stream: false, limits };
                let (world, sink) = case.world(&mock.base_url);
                let r = case.expect(&world.app(), &sink, &ep.body(false), UsageOutcome::UpstreamError, source).await;
                assert_eq!((r.http_status, r.error_code), (Some(200), None), "{case:?}: {body}");
                assert!(r.tokens.input.is_some(), "{case:?}: {body}");
            }
            // With interception the answer can be refused. The failure of the vendor still wins, as
            // in a stream.
            let mock = MockOpenAi::spawn_json(StatusCode::OK, &body).await;
            let (mut world, sink) = World::new(&mock.base_url);
            world.tool_interception = Some(interception(Arc::new(AllowAll)));
            let case = Case { ep, stream: false, limits: false };
            case.expect(&world.app(), &sink, &ep.body(false), UsageOutcome::UpstreamError, source).await;
        }
    }
}

/// An answer that stopped at a limit is an answer, and an `error` of `null` is no error.
#[tokio::test]
async fn an_incomplete_responses_answer_stays_succeeded() {
    let body = Ep::Responses.ok_body().replace("\"completed\"", "\"incomplete\",\"error\":null");
    let mock = MockOpenAi::spawn_json(StatusCode::OK, &body).await;
    let (world, sink) = World::new(&mock.base_url);
    let case = Case {
        ep: Ep::Responses,
        stream: false,
        limits: false,
    };
    case.expect(&world.app(), &sink, &case.ep.body(false), UsageOutcome::Succeeded, UsageSource::Reported).await;
}

const TEAM: Uuid = Uuid::from_u128(0x0190a1c3_0000_7000_8000_0000000000c3);
const PROJECT: Uuid = Uuid::from_u128(0x0190a1c3_0000_7000_8000_0000000000d4);
const USER_PRN: &str = "prn:pgs:iam:::user/0190a100-0000-7000-8000-0000000000f6";

fn project_prn() -> String {
    format!("prn:pgs:iam::{ORG_A}:project/{PROJECT}")
}

/// The org models, with the team and the names of one caller scope.
struct Named(ScopeNames);

#[async_trait::async_trait]
impl ModelRouteSource for Named {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let mut routes = StaticRoutes::for_tests()
            .routes(ScopeKey {
                org: key.org,
                caller: CallerScope::Org,
            })
            .await?;
        routes.names = self.0.clone();
        Ok(routes)
    }
}

/// An API key of a project, with the names of a new IAM (SMA-1122).
struct NamedIam {
    principal_name: &'static str,
    key_prefix: &'static str,
}

#[async_trait::async_trait]
impl Iam for NamedIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!()
    }
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        let mut answer = ScopedIam::arc(PRINCIPAL_1, &project_prn()).introspect_api_key(token).await?;
        answer.principal_name = self.principal_name.to_owned();
        answer.key_prefix = self.key_prefix.to_owned();
        Ok(answer)
    }
    async fn introspect_token(&self, _: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        unreachable!()
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        unreachable!()
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!()
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(true)
    }
}

/// A signed-in person with a membership in the organization.
struct PersonIam;

#[async_trait::async_trait]
impl Iam for PersonIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!()
    }
    async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        Err(IamError::Rpc(tonic::Status::unauthenticated("not an API key")))
    }
    async fn introspect_token(&self, _: &str, _: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        Ok(IntrospectResponse {
            principal_prn: USER_PRN.to_owned(),
            status: "active".to_owned(),
            memberships: vec![Membership {
                principal_prn: USER_PRN.to_owned(),
                node_prn: ORG_A_PRN.to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        })
    }
    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        unreachable!()
    }
    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!()
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(true)
    }
}

/// One chat request of `iam` with the names `names`, and its record.
async fn named_record(iam: Arc<dyn Iam>, names: ScopeNames) -> UsageRecord {
    let mock = Ep::Chat.ok(false).await;
    let (mut world, sink) = World::new(&mock.base_url);
    world.iam = iam;
    world.routes = Some(ModelRouteCache::new(
        Arc::new(Named(names)),
        ModelRouteSettings::default(),
        Arc::new(SystemClock),
        Arc::new(NoopObserver),
    ));
    let (status, _) = send(&world.app(), Ep::Chat.path(), &Ep::Chat.body(false)).await;
    assert_eq!(status, StatusCode::OK);
    only(&sink)
}

fn search_indexer() -> ScopeNames {
    ScopeNames {
        team_id: Some(TEAM),
        team_name: Some("Search".to_owned()),
        project_name: Some("Indexer".to_owned()),
    }
}

#[tokio::test]
async fn a_project_key_gives_its_team_and_the_names() {
    let iam = Arc::new(NamedIam {
        principal_name: "ci-runner",
        key_prefix: "pgs_sk_0190a1b2",
    });
    let r = named_record(iam, search_indexer()).await;
    assert_eq!((r.team_id, r.project_id), (Some(TEAM), Some(PROJECT)));
    assert_eq!((r.team_name.as_deref(), r.project_name.as_deref()), (Some("Search"), Some("Indexer")));
    assert_eq!((r.principal_name.as_deref(), r.key_prefix.as_deref()), (Some("ci-runner"), Some("pgs_sk_0190a1b2")));
}

#[tokio::test]
async fn an_older_iam_gives_the_own_id_only() {
    let iam = Arc::new(NamedIam { principal_name: "", key_prefix: "" });
    let r = named_record(iam, ScopeNames::default()).await;
    assert_eq!((r.team_id, r.project_id), (None, Some(PROJECT)));
    assert_eq!((r.team_name, r.project_name, r.principal_name, r.key_prefix), (None, None, None, None));
}

#[tokio::test]
async fn a_signed_in_person_has_no_name_in_the_record() {
    let r = named_record(Arc::new(PersonIam), ScopeNames::default()).await;
    assert_eq!((r.principal_prn.as_deref(), r.api_key_id), (Some(USER_PRN), None));
    assert_eq!((r.principal_name, r.key_prefix, r.team_id), (None, None, None));
}

fn interception(decider: Arc<dyn ToolCallDecider>) -> Arc<ToolInterception> {
    Arc::new(ToolInterception {
        limits: CoreLimits::defaults(),
        decider,
        recorder: None,
        history: None,
    })
}

/// Tells the test that a decision started, and never answers.
struct NeverDecides(Arc<tokio::sync::Notify>);

impl ToolCallDecider for NeverDecides {
    fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, _calls: Vec<ToolCall>) -> DecideFuture {
        self.0.notify_one();
        Box::pin(std::future::pending())
    }
}

/// A chat stream with one tool call and its final usage: input 7, cache read 3, output 5.
fn tool_call_stream() -> Vec<String> {
    [
        r#"{"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":"a"},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"t","type":"function","function":{"name":"f","arguments":"{}"}}]},"finish_reason":null}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
        r#"{"id":"c","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":3}}}"#,
        "[DONE]",
    ]
    .map(|data| format!("data: {data}\n\n"))
    .to_vec()
}

#[tokio::test]
async fn a_clean_intercepted_stream_gives_one_succeeded_record() {
    let mock = MockOpenAi::spawn_raw_sse(tool_call_stream()).await;
    for limits in [false, true] {
        let case = Case { ep: Ep::Chat, stream: true, limits };
        let (mut world, sink) = case.world(&mock.base_url);
        world.tool_interception = Some(interception(Arc::new(AllowAll)));
        let (status, out) = send(&world.app(), Ep::Chat.path(), &Ep::Chat.body(true)).await;
        let out = String::from_utf8(out).expect("utf-8");
        assert!(status.is_success() && out.contains(": paigasus-decision") && out.contains("[DONE]"), "the interceptor ran: {out}");
        let r = only(&sink);
        assert_eq!((r.outcome, r.usage_source, r.http_status), (UsageOutcome::Succeeded, UsageSource::Reported, Some(200)), "{case:?}");
        assert_eq!((r.tokens.input, r.tokens.output, r.tokens.cache_read), (Some(7), Some(5), Some(3)), "{case:?}");
        assert!(r.first_byte_ms.is_some(), "{case:?}");
    }
}

/// The gateway has the whole vendor answer, with its final usage, but it still holds the tool call.
/// The client that leaves then did not get the answer.
#[tokio::test]
async fn a_client_that_leaves_during_a_tool_hold_is_a_cancelled_record() {
    // One chunk, so that the relay has read the usage when the decision starts.
    let mock = MockOpenAi::spawn_raw_sse(vec![tool_call_stream().concat()]).await;
    let deciding = Arc::new(tokio::sync::Notify::new());
    let (mut world, sink) = World::new(&mock.base_url);
    world.tool_interception = Some(interception(Arc::new(NeverDecides(deciding.clone()))));
    let resp = world.app().oneshot(request(Ep::Chat.path(), &Ep::Chat.body(true))).await.expect("answers");
    let mut body = resp.into_body().into_data_stream();
    let read = async { while body.next().await.is_some() {} };
    tokio::select! {
        () = read => panic!("the stream ended during the hold"),
        started = tokio::time::timeout(Duration::from_secs(20), deciding.notified()) => started.expect("a decision starts"),
    }
    assert!(sink.records().is_empty(), "no record while the stream is open");
    drop(body);
    let r = only(&sink);
    assert_eq!((r.outcome, r.usage_source, r.http_status), (UsageOutcome::Cancelled, UsageSource::Reported, Some(200)));
    assert_eq!((r.tokens.input, r.tokens.output), (Some(7), Some(5)), "the vendor bills the answer");
}

/// The request never left the gateway: the TLS handshake got no answer, or the key is no header value.
#[tokio::test]
async fn a_failure_before_the_request_was_sent_has_no_tokens() {
    // The socket accepts the connection and never answers the handshake.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let silent = format!("https://{}", listener.local_addr().expect("addr"));
    let mock = Ep::Chat.ok(false).await;
    for case in cases().into_iter().filter(|c| !c.limits) {
        let (mut world, sink) = case.world(&silent);
        world.connect = Duration::from_millis(200);
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::None).await;
        assert_eq!((r.http_status, r.tokens, r.cost_usd.is_none()), (Some(504), TokenCounts::default(), true), "{case:?}");

        let (mut world, sink) = case.world(&mock.base_url);
        world.key = Some("sk-\nbad".to_owned());
        let r = case.expect(&world.app(), &sink, &case.ep.body(case.stream), UsageOutcome::UpstreamError, UsageSource::None).await;
        assert_eq!((r.http_status, r.tokens), (Some(502), TokenCounts::default()), "{case:?}");
    }
    assert!(mock.recorded().is_none(), "no request reached the vendor");
}

/// A model name that no model can have does not reach the record.
#[tokio::test]
async fn an_invalid_model_name_is_a_placeholder() {
    let mock = Ep::Chat.ok(false).await;
    for ep in ENDPOINTS {
        let long = "x".repeat(10 * 1024);
        for (name, want) in [
            ("gpt\u{202E}o4", "(invalid name)"),
            ("gpt\u{200B}-4o", "(invalid name)"),
            ("=cmd|' /C calc'!A0", "(invalid name)"),
            (long.as_str(), "(invalid name)"),
            ("gpt-4o-minni", "gpt-4o-minni"),
        ] {
            let (world, sink) = World::new(&mock.base_url);
            send(&world.app(), ep.path(), &ep.body_for(name, false)).await;
            let r = only(&sink);
            assert_eq!((r.outcome, r.model_name.as_str()), (UsageOutcome::Refused, want), "{ep:?}");
        }
    }
}

/// With usage off, the vendor gets the same bytes, the client gets the same bytes, and the limits
/// get the same charges.
#[tokio::test]
async fn usage_changes_no_byte_and_no_charge() {
    for case in cases().into_iter().filter(|c| c.limits) {
        let mut seen = Vec::new();
        for on in [false, true] {
            let mock = case.ep.ok(case.stream).await;
            let store = RecordingStore::new();
            let (mut world, sink) = case.world(&mock.base_url);
            world.limits = Some(limits(rules(Some(1000), None, Some(1_000_000)), store.clone()));
            if !on {
                world.sink = None;
            }
            let answer = send(&world.app(), case.ep.path(), &case.ep.body(case.stream)).await;
            assert_eq!(sink.records().len(), usize::from(on), "{case:?}");
            let vendor = mock.recorded().expect("the vendor got the request").body;
            assert_eq!(store.charges().len(), 1, "{case:?}");
            seen.push((vendor, answer, store.charges()));
        }
        assert_eq!(seen[0], seen[1], "{case:?}");
    }
}

/// No prompt text, tool argument, answer text, vendor error text or vendor key reaches a record or
/// a log line. The record is destructured with no `..`: a new field without a check does not compile.
#[tokio::test]
async fn no_content_reaches_a_record_or_a_log_line() {
    const PROMPT: &str = "canary-prompt-1f3a";
    const ARGUMENT: &str = "canary-argument-2b9c";
    const ERROR: &str = "canary-vendor-error-3d1e";
    const ANSWER: &str = "canary-answer-4a7f";
    const KEY: &str = "canary-vendor-key-5c2d";
    let (logs, _guard) = capture_logs();
    let ok = format!(
        r#"{{"id":"c","object":"chat.completion","choices":[{{"index":0,"message":{{"role":"assistant","content":"{ANSWER}","tool_calls":[{{"id":"t","type":"function","function":{{"name":"f","arguments":"{ARGUMENT}"}}}}]}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}}}"#
    );
    let error = format!(r#"{{"error":{{"message":"{ERROR}","type":"{ERROR}","code":"{ERROR}"}}}}"#);
    let mut records = Vec::new();
    for ep in ENDPOINTS {
        for (status, body, stream) in [
            (StatusCode::OK, &ok, false),
            (StatusCode::INTERNAL_SERVER_ERROR, &error, false),
            (StatusCode::INTERNAL_SERVER_ERROR, &error, true),
        ] {
            let mock = MockOpenAi::spawn_json(status, body).await;
            let (mut world, sink) = World::new(&mock.base_url);
            world.key = Some(KEY.to_owned());
            let request = ep.body(stream).replace("hi", PROMPT);
            assert!(request.contains(PROMPT));
            send(&world.app(), ep.path(), &request).await;
            records.extend(sink.records());
        }
        // A stream with the answer and the arguments in it.
        let delta = format!("data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{ANSWER}\",\"tool_calls\":[{{\"index\":0,\"function\":{{\"arguments\":\"{ARGUMENT}\"}}}}]}}}}]}}\n\n");
        let mock = MockOpenAi::spawn_raw_sse(vec![delta]).await;
        let (world, sink) = World::new(&mock.base_url);
        send(&world.app(), ep.path(), &ep.body(true).replace("hi", PROMPT)).await;
        records.extend(sink.records());
    }
    assert_eq!(records.len(), 12);
    let logs = logs.text();
    let mut fields = String::new();
    for record in &records {
        let UsageRecord {
            id,
            occurred_at,
            kind,
            parent_id,
            org_id,
            team_id,
            project_id,
            principal_prn,
            api_key_id,
            endpoint,
            stream,
            model_name,
            model_id,
            model_credential_id,
            credential_generation,
            provider,
            vendor_model,
            outcome,
            http_status,
            error_code,
            usage_source,
            usage_asked,
            tokens,
            prices,
            cost_usd,
            cost_status,
            duration_ms,
            first_byte_ms,
            request_id,
            correlation_id,
            team_name,
            project_name,
            principal_name,
            key_prefix,
        } = record;
        fields.push_str(&format!(
            "{id:?}{occurred_at:?}{kind:?}{parent_id:?}{org_id:?}{team_id:?}{project_id:?}{principal_prn:?}{api_key_id:?}{endpoint:?}{stream:?}{model_name:?}"
        ));
        fields.push_str(&format!(
            "{model_id:?}{model_credential_id:?}{credential_generation:?}{provider:?}{vendor_model:?}{outcome:?}{http_status:?}{error_code:?}{usage_source:?}"
        ));
        fields.push_str(&format!(
            "{usage_asked:?}{tokens:?}{prices:?}{cost_usd:?}{cost_status:?}{duration_ms:?}{first_byte_ms:?}{request_id:?}{correlation_id:?}"
        ));
        fields.push_str(&format!("{team_name:?}{project_name:?}{principal_name:?}{key_prefix:?}"));
    }
    assert!(logs.contains("chat completion proxied"), "the capture saw the log lines");
    for canary in [PROMPT, ARGUMENT, ERROR, ANSWER, KEY, CALLER_KEY] {
        assert!(!fields.contains(canary), "a record holds {canary}");
        assert!(!logs.contains(canary), "a log line holds {canary}");
    }
}
