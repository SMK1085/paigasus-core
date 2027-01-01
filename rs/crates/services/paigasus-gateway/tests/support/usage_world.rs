// SPDX-License-Identifier: Apache-2.0

//! The test router of the usage tests (SMA-1122, SMA-1155): the real router, the auth middleware,
//! the limits, the tool policy and the pipeline, against the in-process mock upstream.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use futures::StreamExt;
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::http::interception::ToolInterception;
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, ResponsesSettings, router};
use paigasus_gateway::adapters::iam::Iam;
use paigasus_gateway::adapters::policy_source::file::FilePolicySource;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::application::model_routes::ModelRouteCache;
use paigasus_gateway::application::tool_policy::{CacheSettings, PolicyCache, RequestToolPolicy};
use paigasus_gateway::config::{AnthropicConfig, ToolPolicySettings};
use paigasus_gateway::domain::usage::UsageRecord;
use paigasus_gateway::service_info::Capabilities;
use paigasus_gateway_core::{Limits as CoreLimits, OnUnavailable, TenantMode, ToolCallDecider};
use paigasus_iam_core::model_registry::ModelProvider;
use serde_json::json;
use tempfile::TempDir;
use tower::ServiceExt;

use super::MockOpenAi;
use super::limits::{CALLER_KEY, ORG_A, ORG_A_PRN, PRINCIPAL_1, RecordingStore, ScopedIam, limits, rules};
use super::model_iam::{FixedKey, StaticRoutes, route_cache};
use super::usage::{MemorySink, capture};

pub const MIB: usize = 1 << 20;
pub const VENDOR_KEY: &str = "sk-real-openai-key";

#[derive(Debug, Clone, Copy)]
pub enum Ep {
    Chat,
    Responses,
    Messages,
}

pub const ENDPOINTS: [Ep; 3] = [Ep::Chat, Ep::Responses, Ep::Messages];

impl Ep {
    pub fn path(self) -> &'static str {
        match self {
            Ep::Chat => "/v1/chat/completions",
            Ep::Responses => "/v1/responses",
            Ep::Messages => "/v1/messages",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Ep::Chat => "chat_completions",
            Ep::Responses => "responses",
            Ep::Messages => "messages",
        }
    }

    pub fn model(self) -> &'static str {
        match self {
            Ep::Chat => "gpt-4o-mini",
            Ep::Responses => "gpt-6",
            Ep::Messages => "claude-x",
        }
    }

    pub fn body_for(self, model: &str, stream: bool) -> String {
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

    pub fn body(self, stream: bool) -> String {
        self.body_for(self.model(), stream)
    }

    /// The chunks of a stream answer with usage: input 7, cache read 3, output 5.
    pub fn ok_chunks(self) -> Vec<String> {
        match self {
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
        }
    }

    /// A 2xx answer with usage: input 7, cache read 3, output 5.
    pub async fn ok(self, stream: bool) -> MockOpenAi {
        if stream {
            MockOpenAi::spawn_raw_sse(self.ok_chunks()).await
        } else {
            MockOpenAi::spawn_json(StatusCode::OK, self.ok_body()).await
        }
    }

    pub fn ok_body(self) -> &'static str {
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

/// The options of one test router. `sink: None` is usage off.
pub struct World {
    pub base_url: String,
    pub sink: Option<Arc<MemorySink>>,
    pub limits: Option<Arc<Limits>>,
    pub tool_policy: Option<Arc<RequestToolPolicy>>,
    pub iam: Arc<dyn Iam>,
    pub key: Option<String>,
    pub routes: Option<Arc<ModelRouteCache>>,
    pub connect: Duration,
    pub first_byte: Duration,
    pub idle: Duration,
    pub max_response_bytes: usize,
    pub max_held_bytes: usize,
    pub tool_interception: Option<Arc<ToolInterception>>,
}

impl World {
    pub fn new(base_url: &str) -> (World, Arc<MemorySink>) {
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

    pub fn app(self) -> Router {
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
            clients: super::limits::clients_with_connect(&self.base_url, self.connect, self.first_byte, self.idle, Some(anthropic)),
            max_request_bytes: MIB,
            max_response_bytes: self.max_response_bytes,
            capabilities: Capabilities {
                chat_stream: true,
                decision_trace_export: false,
                usage: false,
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

pub fn request(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {CALLER_KEY}"))
        .body(Body::from(body.to_owned()))
        .expect("request")
}

/// One request, and the whole answer. A broken body is not a failure of the test.
pub async fn send(app: &Router, path: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(request(path, body)).await.expect("the router answers");
    let status = resp.status();
    let mut stream = resp.into_body().into_data_stream();
    let mut out = Vec::new();
    while let Some(Ok(chunk)) = stream.next().await {
        out.extend_from_slice(&chunk);
    }
    (status, out)
}

pub fn only(sink: &MemorySink) -> UsageRecord {
    let records = sink.records();
    assert_eq!(records.len(), 1, "exactly one record: {records:?}");
    records.into_iter().next().expect("one")
}

pub fn limits_on() -> Arc<Limits> {
    limits(rules(Some(1000), None, Some(1_000_000)), RecordingStore::new())
}

pub fn enforce_policy() -> (TempDir, Arc<RequestToolPolicy>) {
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

pub fn interception(decider: Arc<dyn ToolCallDecider>) -> Arc<ToolInterception> {
    Arc::new(ToolInterception {
        limits: CoreLimits::defaults(),
        decider,
        recorder: None,
        history: None,
    })
}

/// A chat stream with one tool call and its final usage: input 7, cache read 3, output 5.
pub fn tool_call_stream() -> Vec<String> {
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
