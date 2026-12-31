// SPDX-License-Identifier: Apache-2.0

//! SMA-1040, acceptance criterion 13: the AG-UI server of Helikon (`paigasus-helikon-runtime-agentcore`)
//! behind the gateway route `/agents/{label}/ag-ui`. The route, the route cache, the address guard and the
//! agent client are the real ones (`support::agent_proxy`). The agent is in this process on loopback, with
//! a model that needs no network.
//!
//! The agent has the parts of the Helikon example `agui_server`: the tool `add`, the tool `reset` that
//! needs an approval, a permission policy and the interrupt store in memory. The example also demands a
//! bearer value. Two tests use that bearer layer:
//! `the_server_with_the_bearer_layer_of_the_example_accepts_the_sealed_credential` (SMA-1045) and
//! `the_server_with_the_bearer_layer_of_the_example_refuses_the_gateway`, whose route has no credential.
//! The other two tests use the server with no authentication layer.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{Next, from_fn_with_state};
use futures::StreamExt;
use futures::stream::{self, BoxStream};
use paigasus_helikon_core::{
    CancellationToken, ContentPart, FinishReason, Item, LlmAgent, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest, PermissionDecision, PermissionPolicy, RunContext, Session, Tool,
    ToolContext, ToolEffect, ToolError, ToolOutput,
};
use paigasus_helikon_runtime_agentcore::{AgUiInterrupts, AgentCoreServer};
use paigasus_helikon_runtime_axum::{BearerAuth, ContextProvider, ServerError};
use paigasus_proto::paigasus::agents::v1 as pb;
use serde_json::{Value, json};
use support::agent_proxy::{AGENT_NAME, ORG, Setup, TestGateway, Who, agent_prn, route_to, sealed_for};
use support::limits::Sent;
use support::model_iam::org_prn;
use tower::ServiceExt;

const KEY: &str = "pgs_sk_helikon";
const THREAD: &str = "client-thread";

/// The model of the example: it calls `reset`, or `add` with the numbers of the last user message, and
/// then it says the result.
struct OfflineModel;

#[async_trait]
impl Model for OfflineModel {
    async fn invoke(&self, request: ModelRequest, _cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        let call = |name: &str, args: Value| {
            vec![
                ModelEvent::ToolCallDelta {
                    call_id: "call_0".to_owned(),
                    name: Some(name.to_owned()),
                    args_delta: args.to_string(),
                },
                ModelEvent::Finish { reason: FinishReason::ToolCalls },
            ]
        };
        let text = |text: String| ModelEvent::TokenDelta { text };
        let events = match request.messages.last() {
            Some(Item::ToolResult { content, .. }) => vec![
                text("The result is ".to_owned()),
                text(format!("{}.", text_of(content))),
                ModelEvent::Finish { reason: FinishReason::Stop },
            ],
            last => {
                let question = match last {
                    Some(Item::UserMessage { content }) => text_of(content),
                    _ => String::new(),
                };
                if question.contains("reset") {
                    call("reset", json!({}))
                } else {
                    let numbers: Vec<i64> = question.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
                    let mut events = vec![text("I add the numbers. ".to_owned())];
                    events.extend(call("add", json!({ "numbers": numbers })));
                    events
                }
            }
        };
        Ok(stream::iter(events.into_iter().map(Ok)).boxed())
    }

    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
}

fn text_of(content: &[ContentPart]) -> String {
    content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

struct Add {
    schema: Value,
}

#[async_trait]
impl Tool<()> for Add {
    fn name(&self) -> &str {
        "add"
    }

    fn description(&self) -> &str {
        "Adds whole numbers."
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn invoke(&self, _ctx: &ToolContext<()>, args: Value) -> Result<ToolOutput, ToolError> {
        let numbers = args["numbers"].as_array().into_iter().flatten();
        Ok(ToolOutput::new(json!(numbers.filter_map(Value::as_i64).sum::<i64>())))
    }
}

/// The tool that needs an approval. It counts its runs.
struct Reset {
    schema: Value,
    runs: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool<()> for Reset {
    fn name(&self) -> &str {
        "reset"
    }

    fn description(&self) -> &str {
        "Resets the calculator."
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    async fn invoke(&self, _ctx: &ToolContext<()>, _args: Value) -> Result<ToolOutput, ToolError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::new(json!(0)))
    }
}

struct AskBeforeReset;

#[async_trait]
impl PermissionPolicy<()> for AskBeforeReset {
    async fn check(&self, _: &RunContext<()>, tool: &str, _: &Value) -> PermissionDecision {
        match tool {
            "reset" => PermissionDecision::AskUser {
                prompt: "Reset the calculator?".to_owned(),
            },
            _ => PermissionDecision::Allow,
        }
    }
}

struct Contexts;

#[async_trait]
impl ContextProvider<()> for Contexts {
    async fn build(&self, _parts: &axum::http::request::Parts, session: Arc<dyn Session>, cancel: CancellationToken) -> Result<RunContext<()>, ServerError> {
        Ok(RunContext::ephemeral(()).with_session(session).with_cancel(cancel).with_permission_policy(Arc::new(AskBeforeReset)))
    }
}

/// The bodies that the agent got.
type Bodies = Arc<Mutex<Vec<Value>>>;

/// Keep the body of each request, and give it to the server with no change.
async fn record(State(bodies): State<Bodies>, request: Request, next: Next) -> axum::response::Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.expect("the body reads");
    bodies.lock().unwrap().push(serde_json::from_slice(&bytes).expect("a JSON body"));
    next.run(Request::from_parts(parts, Body::from(bytes))).await
}

struct Helikon {
    /// The router of the agent, for a call with no gateway.
    app: axum::Router,
    url: String,
    bodies: Bodies,
    resets: Arc<AtomicUsize>,
}

impl Helikon {
    async fn start(bearer: Option<&str>) -> Self {
        let resets = Arc::new(AtomicUsize::new(0));
        let add = Add {
            schema: json!({"type": "object", "properties": {"numbers": {"type": "array", "items": {"type": "integer"}}}, "required": ["numbers"]}),
        };
        let reset = Reset {
            schema: json!({"type": "object"}),
            runs: Arc::clone(&resets),
        };
        let agent = LlmAgent::builder::<()>()
            .name("calculator")
            .description("Adds whole numbers.")
            .shared_tool(Arc::new(reset) as Arc<dyn Tool<()>>)
            .shared_model(Arc::new(OfflineModel))
            .shared_tool(Arc::new(add) as Arc<dyn Tool<()>>)
            .build();
        let server = AgentCoreServer::<()>::builder()
            .agent(Arc::new(agent))
            .context_provider(Arc::new(Contexts))
            .agui_interrupts(AgUiInterrupts::in_memory())
            .build()
            .expect("a server");
        let mut route = server.agui_route("/ag-ui");
        if let Some(value) = bearer {
            route = route.auth(Arc::new(BearerAuth::new(value).expect("a bearer value")));
        }
        let bodies = Bodies::default();
        let app = route.router().layer(from_fn_with_state(Arc::clone(&bodies), record));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{AGENT_NAME}:{}/ag-ui", listener.local_addr().expect("addr").port());
        let serve = app.clone();
        tokio::spawn(async move { axum::serve(listener, serve).await.expect("serve") });
        Self { app, url, bodies, resets }
    }

    /// The gateway with this agent, and the key with a right on it. The route has `credential` as its sealed
    /// value.
    async fn behind_the_gateway(&self, credential: Option<&str>) -> TestGateway {
        let gateway = TestGateway::start(Setup::default()).await;
        gateway.host.serve(vec![pb::AgentRoute {
            sealed_credential: credential.map(|value| sealed_for(ORG, 1, &self.url, 1, value)),
            ..route_to(ORG, "helikon", 1, &self.url)
        }]);
        gateway.iam.caller(KEY, Who::Key(10, "key-helikon", org_prn(ORG)));
        gateway.iam.grant(10, &agent_prn(ORG, 1));
        gateway
    }

    fn bodies(&self) -> Vec<Value> {
        self.bodies.lock().unwrap().clone()
    }
}

async fn post(app: &axum::Router, path: &str, body: &Value) -> Sent {
    let request = Request::post(path)
        .header("authorization", format!("Bearer {KEY}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("a request");
    let answer = app.clone().oneshot(request).await.expect("an answer");
    let (status, headers) = (answer.status(), answer.headers().clone());
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.expect("the body reads");
    Sent { status, headers, body }
}

async fn run(gateway: &TestGateway, body: &Value) -> Sent {
    post(&gateway.app, "/agents/helikon/ag-ui", body).await
}

fn input(run_id: &str, messages: Value) -> Value {
    json!({"threadId": THREAD, "runId": run_id, "messages": messages})
}

fn user(text: &str) -> Value {
    json!([{"id": "m1", "role": "user", "content": text}])
}

/// The `toolCallId` of an event or of an interrupt. It is a text that is not empty.
#[track_caller]
fn call_id(value: &Value) -> &str {
    let id = value["toolCallId"].as_str().expect("a toolCallId");
    assert!(!id.is_empty(), "{value}");
    id
}

/// The events of a stream, with no comment frame.
#[track_caller]
fn events(sent: &Sent) -> Vec<Value> {
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "text/event-stream");
    let text = sent.text().replace("\r\n", "\n");
    assert!(text.ends_with("\n\n"), "{text}");
    text.split("\n\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .map(|e| serde_json::from_str(&e.replace("\ndata: ", "\n")).expect("a JSON event"))
        .collect()
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events.iter().map(|e| e["type"].as_str().expect("a type")).collect()
}

fn of<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["type"] == kind).collect()
}

fn text(events: &[Value]) -> String {
    of(events, "TEXT_MESSAGE_CONTENT").iter().map(|e| e["delta"].as_str().expect("a delta")).collect()
}

#[tokio::test]
async fn a_run_with_a_tool_call_streams_through_the_gateway_with_the_thread_id_of_the_caller() {
    let agent = Helikon::start(None).await;
    let gateway = agent.behind_the_gateway(None).await;

    let sent = run(&gateway, &input("run-1", user("What is 2 + 3?"))).await;
    let got = events(&sent);

    let kinds = kinds(&got);
    let message = ["TEXT_MESSAGE_START", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_END"];
    assert_eq!(kinds.first(), Some(&"RUN_STARTED"), "{got:?}");
    assert_eq!(kinds.last(), Some(&"RUN_FINISHED"), "{got:?}");
    assert!(kinds.windows(message.len()).any(|w| w == message), "{got:?}");
    assert_eq!(text(&got), "I add the numbers. The result is 5.");

    let start = of(&got, "TOOL_CALL_START");
    let result = of(&got, "TOOL_CALL_RESULT");
    assert_eq!((start.len(), result.len()), (1, 1), "{got:?}");
    assert_eq!(start[0]["toolCallName"], "add");
    let args: String = of(&got, "TOOL_CALL_ARGS").iter().map(|e| e["delta"].as_str().expect("a delta")).collect();
    assert_eq!(serde_json::from_str::<Value>(&args).expect("JSON arguments"), json!({"numbers": [2, 3]}));
    assert_eq!(of(&got, "TOOL_CALL_END").len(), 1);
    assert_eq!(call_id(result[0]), call_id(start[0]));
    assert_eq!(result[0]["content"], "5");

    // The caller sees its own ids. The agent got the bound thread id, a UUID of version 8.
    for edge in [&got[0], &got[got.len() - 1]] {
        assert_eq!((edge["threadId"].as_str(), edge["runId"].as_str()), (Some(THREAD), Some("run-1")), "{edge}");
    }
    let bodies = agent.bodies();
    assert_eq!(bodies.len(), 1);
    let bound = bodies[0]["threadId"].as_str().expect("a thread id");
    assert_ne!(bound, THREAD);
    assert_eq!(uuid::Uuid::parse_str(bound).expect("a UUID").get_version_num(), 8);
    assert!(!sent.text().contains(bound), "{}", sent.text());
}

#[tokio::test]
async fn a_tool_approval_reaches_the_client_and_the_gateway_refuses_the_resume() {
    let agent = Helikon::start(None).await;
    let gateway = agent.behind_the_gateway(None).await;

    let got = events(&run(&gateway, &input("run-1", user("Please reset."))).await);
    let finished = got.last().expect("an event");
    assert_eq!(finished["type"], "RUN_FINISHED", "{got:?}");
    assert_eq!(finished["threadId"], THREAD);
    assert_eq!(finished["outcome"]["type"], "interrupt", "{finished}");
    let interrupts = finished["outcome"]["interrupts"].as_array().expect("the interrupts");
    assert_eq!(interrupts.len(), 1, "{finished}");
    let id = interrupts[0]["id"].as_str().expect("an interrupt id");
    let call = of(&got, "TOOL_CALL_START");
    assert_eq!((call.len(), call[0]["toolCallName"].as_str()), (1, Some("reset")), "{got:?}");
    assert_eq!(call_id(&interrupts[0]), call_id(call[0]), "{finished}");
    assert!(of(&got, "TOOL_CALL_RESULT").is_empty(), "{got:?}");
    assert_eq!(agent.resets.load(Ordering::SeqCst), 0);

    // Spec section 8.5: the first slice refuses each `resume`, also the one of the caller of the run.
    let mut resume = input("run-2", json!([]));
    resume["resume"] = json!([{"interruptId": id, "status": "resolved", "payload": {"approved": true}}]);
    let sent = run(&gateway, &resume).await;
    assert_eq!(
        (sent.status, sent.json()["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("agent-input-refused")),
        "{}",
        sent.text()
    );
    assert_eq!(agent.bodies().len(), 1, "the agent got the refused body");
    assert_eq!(agent.resets.load(Ordering::SeqCst), 0);

    // The interrupt is open and good: the same resume with the bound thread id, sent to the agent with no
    // gateway, runs the tool. So the refusal above is the rule of the gateway and not an answer of Helikon.
    resume["threadId"] = agent.bodies()[0]["threadId"].clone();
    let direct = events(&post(&agent.app, "/ag-ui", &resume).await);
    assert_eq!(of(&direct, "TOOL_CALL_RESULT").len(), 1, "{direct:?}");
    assert_eq!(agent.resets.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_server_with_the_bearer_layer_of_the_example_accepts_the_sealed_credential() {
    let agent = Helikon::start(Some("helikon-canary-credential")).await;
    let gateway = agent.behind_the_gateway(Some("helikon-canary-credential")).await;

    let got = events(&run(&gateway, &input("run-1", user("What is 2 + 3?"))).await);

    assert_eq!(kinds(&got).last(), Some(&"RUN_FINISHED"), "{got:?}");
    assert_eq!(text(&got), "I add the numbers. The result is 5.");
    assert_eq!(agent.bodies().len(), 1);

    let gateway = agent.behind_the_gateway(Some("a-different-value")).await;
    let sent = run(&gateway, &input("run-2", user("What is 2 + 3?"))).await;
    assert_eq!(
        (sent.status, sent.json()["error"]["code"].as_str(), sent.json()["error"]["message"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("agent-credential-refused"), Some("The agent refused the authentication of the gateway.")),
        "{}",
        sent.text()
    );
}

#[tokio::test]
async fn the_server_with_the_bearer_layer_of_the_example_refuses_the_gateway() {
    let agent = Helikon::start(Some("canary-helikon-bearer")).await;
    let gateway = agent.behind_the_gateway(None).await;

    let sent = run(&gateway, &input("run-1", user("What is 2 + 3?"))).await;

    assert_eq!(
        (sent.status, sent.json()["error"]["code"].as_str()),
        (StatusCode::BAD_GATEWAY, Some("agent-credential-refused")),
        "{}",
        sent.text()
    );
    assert_eq!(agent.bodies().len(), 1, "the gateway called the agent");
}
