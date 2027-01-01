// SPDX-License-Identifier: Apache-2.0
//! SMA-1040: the gateway with the agent routes, for the route tests. The router, the auth layer, the route
//! cache, the refused addresses and the agent client are real. IAM is in this process, the agent host is
//! [`FakeAgentHost`], and the agent is an HTTP server on loopback.
//!
//! The platform services have the name `localhost`. The lookup of the test gives a documentation address for
//! it, so loopback is not a refused address, and the private target `127.0.0.1/32` reaches the agent.
#![allow(dead_code)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::response::Response;
use bytes::Bytes;
use futures::StreamExt;
use futures::future::BoxFuture;
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::iam::{AgentAuthz, CallerCredential, DpopContext, Iam, IamError, IamHealth};
use paigasus_gateway::application::agent_credential::SealedAgentOpener;
use paigasus_gateway::application::limits::Limits;
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::agent_call::CallReason;
use paigasus_gateway::runtime::{AgentRuntime, ObserverTimes, build_agents};
use paigasus_gateway::service_info::Capabilities;
use paigasus_model_seal::{AgentCredentialAad, RecipientPublicKey, seal_agent_credential};
use paigasus_net_guard::Lookup;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse, RoleGrantRef};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::{Semaphore, watch};
use tonic::Status;
use tower::ServiceExt;
use uuid::Uuid;

use super::agent_calls::{Calls, MemoryAgentCallLog};
use super::agent_host::FakeAgentHost;
use super::limits::Sent;
use super::model_iam::{TEST_PRIVATE_KEY, TEST_PUBLIC_KEY, org_prn, test_key_ring};

pub const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
pub const OTHER_ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);
pub const ROOT: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
/// The name of the agent in the route URLs. It has the address 127.0.0.1.
pub const AGENT_NAME: &str = "agent.example.test";
/// The address of each platform service in the lookup of the test.
pub const PLATFORM: &str = "192.0.2.1";

/// The lookup of the test. A name that is not in the map does not resolve.
pub struct Names(Mutex<HashMap<String, Vec<IpAddr>>>);

impl Names {
    pub fn new() -> Arc<Self> {
        let names = Arc::new(Self(Mutex::default()));
        names.set("localhost", PLATFORM);
        names.set("api.example.test", PLATFORM);
        names.set(AGENT_NAME, "127.0.0.1");
        names
    }

    pub fn set(&self, name: &str, ip: &str) {
        self.0.lock().unwrap().insert(name.to_owned(), vec![ip.parse().unwrap()]);
    }

    pub fn remove(&self, name: &str) {
        self.0.lock().unwrap().remove(name);
    }
}

impl Lookup for Names {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let found = self.0.lock().unwrap().get(host).cloned();
        Box::pin(async move {
            found
                .map(|ips| ips.into_iter().map(|ip| SocketAddr::new(ip, port)).collect())
                .ok_or_else(|| std::io::Error::other("no such test name"))
        })
    }
}

/// Who a token is.
#[derive(Clone)]
pub enum Who {
    /// A service account with the id, the id of the key, and the scope.
    Key(u128, &'static str, String),
    /// A service account of [`ORG`] whose principal is this text.
    Principal(&'static str),
    /// A user with the id and the scopes of the grants. The role is `platform_admin` at Root and
    /// `agent_user` at each other scope.
    User(u128, Vec<String>),
    /// A user with one grant: the id, the scope and the role.
    Role(u128, &'static str, &'static str),
}

pub fn principal(id: u128) -> String {
    format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(id))
}

/// One question to IAM.
#[derive(Clone, Debug)]
pub struct Asked {
    pub credential: CallerCredential,
    pub principal: String,
    pub resource: String,
    pub entry_path: String,
}

/// IAM in this process.
#[derive(Default)]
pub struct TestIam {
    pub callers: Mutex<HashMap<String, Who>>,
    /// The principal, and an agent, an org or the root.
    pub grants: Mutex<Vec<(String, String)>>,
    pub asked: Mutex<Vec<Asked>>,
    pub fail: Mutex<Option<Status>>,
    /// Answer the first questions, and then give this error.
    pub fail_after: Mutex<Option<(usize, Status)>>,
    /// Give no answer to a question.
    pub hang: AtomicBool,
    /// The proof of the last introspection. As the real IAM, it is good for one question.
    proof: Mutex<Option<String>>,
}

impl TestIam {
    pub fn caller(&self, token: &str, who: Who) {
        self.callers.lock().unwrap().insert(token.to_owned(), who);
    }

    pub fn grant(&self, id: u128, scope: &str) {
        self.grants.lock().unwrap().push((principal(id), scope.to_owned()));
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Iam for TestIam {
    async fn health(&self) -> Result<IamHealth, IamError> {
        unreachable!("no readiness probe here")
    }

    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        match self.callers.lock().unwrap().get(token) {
            Some(Who::Key(id, key, scope)) => Ok(IntrospectApiKeyResponse {
                principal_prn: principal(*id),
                status: "active".to_owned(),
                key_id: (*key).to_owned(),
                scope_prn: scope.clone(),
                ..Default::default()
            }),
            Some(Who::Principal(text)) => Ok(IntrospectApiKeyResponse {
                principal_prn: (*text).to_owned(),
                status: "active".to_owned(),
                key_id: "key-id".to_owned(),
                scope_prn: org_prn(ORG),
                ..Default::default()
            }),
            _ => Err(IamError::Rpc(Status::unauthenticated("not a key"))),
        }
    }

    async fn introspect_token(&self, token: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
        *self.proof.lock().unwrap() = dpop.map(|d| d.proof);
        let grant = |scope: &str, role: &str| RoleGrantRef {
            scope_prn: scope.to_owned(),
            role_key: role.to_owned(),
        };
        let (id, role_grants) = match self.callers.lock().unwrap().get(token) {
            Some(Who::User(id, scopes)) => {
                let role = |scope: &str| if scope == ROOT { "platform_admin" } else { "agent_user" };
                (*id, scopes.iter().map(|s| grant(s, role(s))).collect())
            }
            Some(Who::Role(id, scope, role)) => (*id, vec![grant(scope, role)]),
            _ => return Err(IamError::Rpc(Status::unauthenticated("not a token"))),
        };
        Ok(IntrospectResponse {
            principal_prn: principal(id),
            status: "active".to_owned(),
            role_grants,
            ..Default::default()
        })
    }

    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, action: &str, _: &str) -> Result<bool, IamError> {
        panic!("the agent routes ask on the agent only, not {action}")
    }

    async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &std::collections::BTreeMap<String, String>) -> Result<bool, IamError> {
        unreachable!("no export here")
    }

    async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<paigasus_gateway::adapters::iam::client::CredentialSummary>, IamError> {
        unreachable!("no credential test here")
    }
}

#[async_trait::async_trait]
impl AgentAuthz for TestIam {
    async fn can_invoke_agent(&self, caller: &CallerCredential, principal_prn: &str, agent_prn: &str, entry_path: &str) -> Result<bool, IamError> {
        self.asked.lock().unwrap().push(Asked {
            credential: caller.clone(),
            principal: principal_prn.to_owned(),
            resource: agent_prn.to_owned(),
            entry_path: entry_path.to_owned(),
        });
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if let Some(status) = self.fail.lock().unwrap().clone() {
            return Err(IamError::Rpc(status));
        }
        let late = self.fail_after.lock().unwrap().clone();
        if let Some((answered, status)) = late
            && self.asked.lock().unwrap().len() > answered
        {
            return Err(IamError::Rpc(status));
        }
        if let CallerCredential::Dpop { proof, .. } = caller
            && self.proof.lock().unwrap().take().as_ref() != Some(proof)
        {
            return Err(IamError::Rpc(Status::unauthenticated("a used proof")));
        }
        let org = agent_prn.strip_prefix("prn:pgs:agents::").and_then(|r| r.split(':').next()).unwrap().to_owned();
        let scopes = [agent_prn.to_owned(), org_prn(org.parse().unwrap()), ROOT.to_owned()];
        let grants = self.grants.lock().unwrap();
        Ok(grants.iter().any(|(p, scope)| p == principal_prn && scopes.contains(scope)))
    }
}

/// One request that the agent got.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }
}

/// The agent: an HTTP server on loopback with a scripted answer.
pub struct TestAgent {
    pub addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl TestAgent {
    pub async fn start(script: impl Fn(&Seen) -> Response + Send + Sync + 'static) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (record, script) = (Arc::clone(&seen), Arc::new(script));
        let app = Router::new().fallback(move |request: Request| {
            let (record, script) = (Arc::clone(&record), Arc::clone(&script));
            async move {
                let (parts, body) = request.into_parts();
                let got = Seen {
                    method: parts.method.to_string(),
                    path: parts.uri.path().to_owned(),
                    headers: parts.headers,
                    body: axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec(),
                };
                record.lock().unwrap().push(got.clone());
                script(&got)
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { addr, seen }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn url(&self) -> String {
        format!("http://{AGENT_NAME}:{}/run", self.addr.port())
    }
}

/// An agent that holds each request before the answer, until the test releases it. [`TestAgent`] cannot
/// wait in its script.
pub struct HoldingAgent {
    pub addr: SocketAddr,
    held: Arc<Held>,
}

struct Held {
    open: AtomicUsize,
    peak: AtomicUsize,
    served: AtomicUsize,
    released: Semaphore,
}

/// One open request. It counts as closed also when the caller goes away.
struct Open(Arc<Held>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl HoldingAgent {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let held = Arc::new(Held {
            open: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            served: AtomicUsize::new(0),
            released: Semaphore::new(0),
        });
        let state = Arc::clone(&held);
        let app = Router::new().fallback(move || {
            let held = Arc::clone(&state);
            async move {
                let open = held.open.fetch_add(1, Ordering::SeqCst) + 1;
                held.peak.fetch_max(open, Ordering::SeqCst);
                let guard = Open(held);
                guard.0.released.acquire().await.unwrap().forget();
                guard.0.served.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::OK
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { addr, held }
    }

    /// The requests that have no answer yet.
    pub fn open(&self) -> usize {
        self.held.open.load(Ordering::SeqCst)
    }

    /// The largest number of open requests.
    pub fn peak(&self) -> usize {
        self.held.peak.load(Ordering::SeqCst)
    }

    /// The requests that got an answer.
    pub fn served(&self) -> usize {
        self.held.served.load(Ordering::SeqCst)
    }

    /// Answer `n` more requests.
    pub fn release(&self, n: usize) {
        self.held.released.add_permits(n);
    }

    pub fn url(&self) -> String {
        format!("http://{AGENT_NAME}:{}/run", self.addr.port())
    }
}

pub fn sse(body: impl Into<Body>) -> Response {
    Response::builder().header("content-type", "text/event-stream").body(body.into()).unwrap()
}

/// A route to `url` with its own agent id.
pub fn route_to(org: Uuid, label: &str, id: u128, url: &str) -> pb::AgentRoute {
    pb::AgentRoute {
        agent_prn: agent_prn(org, id),
        url: url.to_owned(),
        ..super::agent_host::route(org, label)
    }
}

pub fn agent_prn(org: Uuid, id: u128) -> String {
    format!("prn:pgs:agents::{org}:agent/{}", Uuid::from_u128(id))
}

/// The credential `secret` of the agent `id`, sealed to the public key of [`TEST_PRIVATE_KEY`].
pub fn sealed_for(org: Uuid, id: u128, url: &str, generation: i64, secret: &str) -> pb::SealedAgentCredential {
    sealed_to(TEST_PUBLIC_KEY, org, id, url, generation, secret)
}

/// [`sealed_for`] with a different public key.
pub fn sealed_to(public_key: [u8; 32], org: Uuid, id: u128, url: &str, generation: i64, secret: &str) -> pb::SealedAgentCredential {
    let aad = AgentCredentialAad {
        org,
        agent_id: Uuid::from_u128(id),
        generation,
        url,
    };
    let blob = seal_agent_credential(&RecipientPublicKey::from_bytes(public_key), &aad, secret).expect("seal");
    pb::SealedAgentCredential { blob: blob.into(), generation }
}

pub struct Setup {
    /// Lines of the table `[agents]`.
    pub agents: String,
    /// The private target of [`ORG`].
    pub private: Vec<&'static str>,
    pub limits: Option<Arc<Limits>>,
    pub dpop: bool,
    /// Wait until the names resolved.
    pub ready: bool,
    /// The address of the agent host, when it is not the fake.
    pub host: Option<String>,
    /// Where the call records go.
    pub calls: Calls,
    /// `agents.host.call_timeout_ms`, when not the default.
    pub host_call_timeout_ms: Option<u64>,
    /// The times of the probe and of the report task (SMA-1047). `None` starts no task.
    pub observe: Option<ObserverTimes>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            agents: String::new(),
            private: vec!["127.0.0.1/32"],
            limits: None,
            dpop: false,
            ready: true,
            host: None,
            calls: Calls::default(),
            host_call_timeout_ms: None,
            observe: None,
        }
    }
}

pub struct TestGateway {
    pub app: Router,
    pub iam: Arc<TestIam>,
    pub names: Arc<Names>,
    pub host: FakeAgentHost,
    pub runtime: Arc<AgentRuntime>,
    pub config: GatewayConfig,
    /// The records of [`Calls::Memory`].
    pub calls: Arc<MemoryAgentCallLog>,
    _dir: TempDir,
    _shutdown: watch::Sender<()>,
}

/// Each route test checks that no error answer has no reason.
impl Drop for TestGateway {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let records = self.calls.records();
            let bad: Vec<_> = records.iter().filter(|r| r.reason == Some(CallReason::Unclassified)).collect();
            assert!(bad.is_empty(), "a call with no reason: {bad:?}");
        }
    }
}

pub fn agents_config(dir: &TempDir, host: &str, agents: &str, private: &[&str]) -> GatewayConfig {
    use figment::providers::{Format, Toml};
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let (iam_key, agent_key) = (file("iam-key", b"canary-iam"), file("agent-key", b"canary-agent-host"));
    let (thread_key, model_key) = (file("thread-key", &[7; 32]), file("model-key", &TEST_PRIVATE_KEY));
    let target = if private.is_empty() {
        String::new()
    } else {
        format!("[[agents.private_target]]\norg = \"{ORG}\"\ncidrs = {private:?}\n")
    };
    let text = format!(
        r#"
        [upstream.openai]
        base_url = "https://api.example.test"
        [model_credentials]
        private_key_files = ["{model_key}"]
        [iam]
        grpc_addr = "http://localhost:9"
        service_credential_file = "{iam_key}"
        tls = {{ mode = "loopback_insecure" }}
        [agents]
        enabled = true
        thread_key_file = "{thread_key}"
        {agents}
        [agents.host]
        grpc_addr = "{host}"
        service_credential_file = "{agent_key}"
        tls = {{ mode = "loopback_insecure" }}
        {target}
        "#
    );
    let config: GatewayConfig = GatewayConfig::figment().merge(Toml::string(&text)).extract().expect("a config");
    config.validate().expect("a valid config");
    config
}

impl TestGateway {
    pub async fn start(setup: Setup) -> Self {
        Self::start_with(setup, Names::new()).await
    }

    pub async fn start_with(setup: Setup, names: Arc<Names>) -> Self {
        let host = FakeAgentHost::start().await;
        // A worker that gets "not supported" at its first claim pauses for a long time.
        if setup.observe.is_some() {
            host.serve_probes(Vec::new());
        }
        let dir = TempDir::new().unwrap();
        let address = setup.host.clone().unwrap_or_else(|| format!("http://localhost:{}", host.addr.port()));
        let mut config = agents_config(&dir, &address, &setup.agents, &setup.private);
        if let Some(ms) = setup.host_call_timeout_ms {
            config.agents.host.as_mut().expect("a host").call_timeout_ms = ms;
        }
        let lookup: Arc<dyn Lookup> = names.clone();
        let runtime = Arc::new(build_agents(&config, Arc::clone(&lookup)).await.unwrap().expect("the agents are on"));
        let iam = Arc::new(TestIam::default());
        let calls = Arc::new(MemoryAgentCallLog::default());
        let credentials = Arc::new(SealedAgentOpener::new(test_key_ring()));
        let (shutdown, rx) = watch::channel(());
        let (reports, observer) = runtime.observer(&config.agents, setup.observe.unwrap_or_default());
        if setup.observe.is_some() {
            observer.spawn(&rx);
        }
        let proxy = runtime.proxy(&config, iam.clone(), credentials, setup.calls.recorder(&calls), reports).unwrap();
        let task = Arc::clone(&runtime);
        tokio::spawn(async move { task.run(rx).await });
        let app = router(AppState {
            model_routes: super::model_iam::test_routes(),
            secrets: super::model_iam::test_key("sk-real-openai-key"),
            decision_trace: None,
            agent_export: None,
            credential_test: None,
            agent_screen: None,
            mcp: None,
            agents: Some(proxy),
            iam: iam.clone(),
            clients: super::limits::clients("http://127.0.0.1:1", Duration::from_secs(5)),
            max_request_bytes: 1_048_576,
            max_response_bytes: 33_554_432,
            capabilities: Capabilities {
                chat_stream: true,
                decision_trace_export: false,
                usage: false,
            },
            limits: setup.limits,
            dpop_enabled: setup.dpop,
            tool_interception: None,
            tool_policy: None,
            responses: None,
            messages: None,
            usage: None,
        });
        let gateway = Self {
            app,
            iam,
            names,
            host,
            runtime,
            config,
            calls,
            _dir: dir,
            _shutdown: shutdown,
        };
        if setup.ready {
            gateway.wait_ready().await;
        }
        gateway
    }

    /// Wait until each name resolved.
    pub async fn wait_ready(&self) {
        tokio::time::timeout(Duration::from_secs(20), async {
            self.runtime.denied.wait_ready().await;
            while self.runtime.host_address.addresses().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the names resolve");
    }

    /// The gateway with the agent `bot` (id 1) of [`ORG`], and the key `key-a` with a right on it.
    pub async fn with_agent(setup: Setup, agent: &TestAgent) -> Self {
        let gateway = Self::start(setup).await;
        gateway.host.serve(vec![route_to(ORG, "bot", 1, &agent.url())]);
        gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
        gateway.iam.grant(10, &agent_prn(ORG, 1));
        gateway
    }
}

// ---- Helpers of the route tests ------------------------------------------------------------------

pub fn input(thread: &str) -> Value {
    json!({"threadId": thread, "runId": "client-run", "messages": [{"id": "m1", "role": "user", "content": "canary-content-77"}], "tools": [], "context": [], "state": {}})
}

pub fn request(method: &str, path: &str, token: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if !token.is_empty() {
        builder = builder.header("authorization", if token.contains(' ') { token.to_owned() } else { format!("Bearer {token}") });
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(body.into()).unwrap()
}

pub async fn send(gateway: &TestGateway, request: Request<Body>) -> Sent {
    let answer = gateway.app.clone().oneshot(request).await.unwrap();
    let (status, headers) = (answer.status(), answer.headers().clone());
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    Sent { status, headers, body }
}

/// An agent that starts and finishes a run with the ids of its input.
pub fn echo(seen: &Seen) -> Response {
    let body = seen.json();
    let event = |kind: &str| format!("data: {}\n\n", json!({"type": kind, "threadId": body["threadId"], "runId": body["runId"]}));
    sse(event("RUN_STARTED") + &event("RUN_FINISHED"))
}

/// Tells when the answer body of the agent is dropped.
pub struct OnDrop(pub Arc<AtomicBool>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// An agent that sends `first` and then nothing, and the flag of its end.
pub async fn holding(first: Bytes) -> (TestAgent, Arc<AtomicBool>) {
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let agent = TestAgent::start(move |_| {
        let (guard, first) = (OnDrop(Arc::clone(&flag)), first.clone());
        let body = futures::stream::once(async move { Ok::<_, Infallible>(first) }).chain(futures::stream::once(async move {
            let _guard = guard;
            std::future::pending::<Result<Bytes, Infallible>>().await
        }));
        sse(Body::from_stream(body))
    })
    .await;
    (agent, dropped)
}

/// The router on a real port.
pub async fn serve(gateway: &TestGateway) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = gateway.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// The credential of an agent in the registry.
pub const AGENT_SECRET: &str = "canary-agent-credential";
pub const AGENT_HEADER: &str = "Bearer canary-agent-credential";

/// The route of the agent `id` with its sealed credential. The generation of the credential differs from the
/// generation of the route.
pub fn sealed_route(label: &str, id: u128, url: &str) -> pb::AgentRoute {
    pb::AgentRoute {
        sealed_credential: Some(sealed_for(ORG, id, url, 7, AGENT_SECRET)),
        ..route_to(ORG, label, id, url)
    }
}

/// The gateway with `routes`, and the key `key-a` with a right on each agent of [`ORG`].
pub async fn gateway_with(setup: Setup, routes: Vec<pb::AgentRoute>) -> TestGateway {
    let gateway = TestGateway::start(setup).await;
    gateway.host.serve(routes);
    gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
    gateway.iam.grant(10, &org_prn(ORG));
    gateway
}
