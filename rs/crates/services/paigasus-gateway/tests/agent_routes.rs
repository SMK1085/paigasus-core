// SPDX-License-Identifier: Apache-2.0

//! SMA-1063: the gateway reads the routes of the external agents from the agent host. The agent host here
//! is a fake over real gRPC. T1 and T2 are the start tests of spec section 7.5. The lookup part reads the
//! cache that the composition root makes, and the process part proves the start, `/readyz`, a model call and
//! the 503 of the agent route. `tests/agent_ag_ui.rs` has the route itself.

mod support;

use std::io::Read as _;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use futures::future::BoxFuture;
use paigasus_gateway::adapters::agent_host::AGENT_ROUTES_DECODE_LIMIT;
use paigasus_gateway::application::agent_routes::AgentRegistryUnavailable;
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::agent_routes::EntryPath;
use paigasus_gateway::runtime::{AgentRuntime, build_agents};
use paigasus_iam_core::model_registry::OwnerScope;
use paigasus_net_guard::{Lookup, SystemLookup};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::iam::v1 as iam_pb;
use prost::Message as _;
use support::MockOpenAi;
use support::agent_host::{FakeAgentHost, route};
use support::agent_proxy::{route_to, sealed_for};
use support::model_iam::{FakeModelIam, RoutesBuilder, TEST_PRIVATE_KEY, org_prn};
use tempfile::TempDir;
use tokio::sync::watch;
use uuid::Uuid;

const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const IAM_KEY: &str = "canary-iam-credential-51f0";
const AGENT_KEY: &str = "canary-agent-credential-7c2e";

/// Write the files of a gateway with `[agents]` into `dir` and return the text of its `gateway.toml`.
fn toml(dir: &Path, enabled: bool, agent_host: &str, iam: &str, extra: &str) -> String {
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_str().expect("utf-8").to_owned()
    };
    let iam_key = file("iam-key", IAM_KEY.as_bytes());
    let agent_key = file("agent-key", format!("{AGENT_KEY}\n").as_bytes());
    let thread_key = file("thread-key", &[7u8; 32]);
    let model_key = file("model-key", &TEST_PRIVATE_KEY);
    let mode = if agent_host.starts_with("https://") { "tls" } else { "loopback_insecure" };
    format!(
        r#"
        {extra}
        [model_credentials]
        private_key_files = ["{model_key}"]
        [iam]
        grpc_addr = "{iam}"
        service_credential_file = "{iam_key}"
        tls = {{ mode = "loopback_insecure" }}
        [agents]
        enabled = {enabled}
        thread_key_file = "{thread_key}"
        [agents.host]
        grpc_addr = "{agent_host}"
        service_credential_file = "{agent_key}"
        tls = {{ mode = "{mode}" }}
        "#
    )
}

fn config(dir: &Path, agent_host: &str) -> GatewayConfig {
    use figment::providers::{Format, Toml};
    let text = toml(dir, true, agent_host, "http://127.0.0.1:9", "[upstream.openai]\nbase_url = \"https://api.example.test\"");
    let config: GatewayConfig = GatewayConfig::figment().merge(Toml::string(&text)).extract().expect("a config");
    config.validate().expect("a valid config");
    config
}

/// The agent runtime as the composition root makes it, with its tasks.
struct Running {
    agents: Arc<AgentRuntime>,
    _dir: TempDir,
    _shutdown: watch::Sender<()>,
}

async fn start(agent_host: &str, lookup: Arc<dyn Lookup>) -> Running {
    let dir = TempDir::new().expect("a directory");
    let agents = build_agents(&config(dir.path(), agent_host), lookup)
        .await
        .expect("no failure at the start")
        .expect("the agents are on");
    let agents = Arc::new(agents);
    let (tx, rx) = watch::channel(());
    let task = Arc::clone(&agents);
    tokio::spawn(async move { task.run(rx).await });
    Running { agents, _dir: dir, _shutdown: tx }
}

impl Running {
    async fn resolved(&self) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while self.agents.host_address.addresses().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the name resolves");
    }
}

async fn on(host: &FakeAgentHost) -> Running {
    let running = start(&format!("http://{}", host.addr), Arc::new(SystemLookup)).await;
    running.resolved().await;
    running
}

/// A loopback address that refuses connections.
async fn closed_addr() -> SocketAddr {
    tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind").local_addr().expect("addr")
}

/// A name that resolves only when the test says so.
#[derive(Default)]
struct Switch(AtomicBool);

impl Lookup for Switch {
    fn lookup(&self, _host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let on = self.0.load(Ordering::SeqCst);
        Box::pin(async move {
            if on {
                Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
            } else {
                Err(std::io::Error::other("no such name"))
            }
        })
    }
}

#[tokio::test]
async fn the_first_lookup_loads_the_routes_with_the_credential_of_the_link_and_the_second_reads_the_cache() {
    let host = FakeAgentHost::start().await;
    host.serve(vec![route(ORG, "Support-Bot")]);
    let running = on(&host).await;
    assert!(host.calls().is_empty(), "the start makes no call");
    for _ in 0..2 {
        let found = running.agents.routes.route(ORG, "support-bot").await.expect("available").expect("the agent");
        assert!(found.permits(EntryPath::Interactive));
    }
    let calls = host.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].org_prn, org_prn(ORG));
    assert!(calls[0].accepts_sealed_credentials);
    assert_eq!(calls[0].authorization.as_deref(), Some(format!("Bearer {AGENT_KEY}").as_str()));
}

/// The agent host has no pages. So 500 routes with the longest values and blobs are one answer, and it
/// is larger than the tonic default of 4 MiB (SMA-1045). The source decodes up to
/// `AGENT_ROUTES_DECODE_LIMIT`.
#[tokio::test]
async fn an_answer_with_500_routes_of_the_maximum_size_decodes() {
    let url_prefix = "https://agent.example.test/";
    let routes: Vec<_> = (0..500u128)
        .map(|i| {
            let mut r = route(ORG, &format!("agent-{i:058}"));
            r.agent_prn = format!("prn:pgs:agents::{ORG}:agent/{}", Uuid::from_u128(i + 1));
            r.description = "\u{1F600}".repeat(512);
            r.url = format!("{url_prefix}{}", "a".repeat(2048 - url_prefix.len()));
            r.route_generation = i64::MAX;
            r.entry_paths = vec![1, 2, 3];
            r.allow_system_messages = true;
            r.sealed_credential = Some(pb::SealedAgentCredential {
                blob: vec![0x5a; 4096 + 57].into(),
                generation: i64::MAX,
            });
            r
        })
        .collect();
    let last = routes[499].label.clone();
    assert_eq!((routes[499].agent_prn.len(), last.len(), routes[499].url.len()), (95, 64, 2048));
    let answer = pb::ListAgentRoutesResponse { routes };
    // The number in the comment of `AGENT_ROUTES_DECODE_LIMIT`.
    assert_eq!(answer.encoded_len(), 4_228_000);
    assert!(answer.encoded_len() > 4 * 1024 * 1024, "{}", answer.encoded_len());
    assert!(answer.encoded_len() < AGENT_ROUTES_DECODE_LIMIT, "{}", answer.encoded_len());

    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let host = FakeAgentHost::start().await;
    host.serve(answer.routes);
    let running = on(&host).await;
    let found = running.agents.routes.route(ORG, &last).await;
    let found = found.unwrap_or_else(|e| panic!("{e:?}: {}", logs.text()));
    let sealed = found.expect("the last agent").sealed_credential.clone().expect("a credential");
    assert_eq!((sealed.blob.as_bytes().len(), sealed.generation), (4096 + 57, i64::MAX));
}

#[tokio::test]
async fn a_new_credential_in_the_file_needs_no_restart() {
    let host = FakeAgentHost::start().await;
    let running = on(&host).await;
    running.agents.routes.org(ORG).await.expect("available");
    std::fs::write(running._dir.path().join("agent-key"), "a-new-credential").expect("write");
    running.agents.routes.org(Uuid::from_u128(2)).await.expect("available");
    assert_eq!(host.calls()[1].authorization.as_deref(), Some("Bearer a-new-credential"));
}

/// The agent host sees the credential of its link. So it must not be the IAM key of the gateway, also at a
/// different path and also after a rotation of the files.
#[tokio::test]
async fn the_iam_key_never_goes_to_the_agent_host() {
    let dir = TempDir::new().unwrap();
    let same = config(dir.path(), "http://127.0.0.1:9");
    std::fs::write(dir.path().join("agent-key"), format!("{IAM_KEY}\n")).unwrap();
    let err = build_agents(&same, Arc::new(SystemLookup)).await.err().expect("one key for two links").to_string();
    assert!(err.contains("agents.host.service_credential_file") && err.contains("iam.service_credential_file"), "{err}");
    assert!(!err.contains(IAM_KEY), "{err}");

    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let host = FakeAgentHost::start().await;
    let running = on(&host).await;
    std::fs::write(running._dir.path().join("agent-key"), IAM_KEY).unwrap();
    assert_eq!(running.agents.routes.org(ORG).await, Err(AgentRegistryUnavailable));
    std::fs::write(running._dir.path().join("agent-key"), AGENT_KEY).unwrap();
    std::fs::remove_file(running._dir.path().join("iam-key")).unwrap();
    assert_eq!(running.agents.routes.org(Uuid::from_u128(2)).await, Err(AgentRegistryUnavailable), "no comparison is possible");
    assert!(host.calls().is_empty(), "{:?}", host.calls());
    assert!(!logs.text().contains(IAM_KEY));
}

#[tokio::test]
async fn no_log_line_holds_the_credential_or_the_text_of_the_agent_host() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let host = FakeAgentHost::start().await;
    let running = on(&host).await;
    let codes = [tonic::Code::Unauthenticated, tonic::Code::PermissionDenied, tonic::Code::Unimplemented, tonic::Code::Internal];
    for (n, code) in codes.into_iter().enumerate() {
        let org = Uuid::from_u128(n as u128 + 1);
        host.fail_with(tonic::Status::new(code, format!("refused {AGENT_KEY} from the peer")));
        assert_eq!(running.agents.routes.org(org).await, Err(AgentRegistryUnavailable), "{code:?}");
    }
    host.serve(vec![route(ORG, "bot")]);
    running.agents.routes.org(ORG).await.expect("available");
    let text = logs.text();
    assert!(text.contains("PermissionDenied"), "the log names the cause: {text}");
    // The lines of this crate only: at TRACE, the fake server in this process logs its own headers.
    let ours: Vec<&str> = text.lines().filter(|l| l.contains("paigasus_gateway")).collect();
    assert!(!ours.is_empty() && ours.iter().all(|l| !l.contains(AGENT_KEY)), "{ours:?}");
    assert!(!format!("{:?}", running.agents.routes.org(ORG).await).contains(AGENT_KEY));
}

#[tokio::test]
async fn an_agent_host_that_hangs_gives_unavailable_in_time() {
    let host = FakeAgentHost::start().await;
    host.hang();
    let running = on(&host).await;
    let started = std::time::Instant::now();
    assert_eq!(running.agents.routes.org(ORG).await, Err(AgentRegistryUnavailable));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

/// An agent host of an older release has no `AgentRouteService`.
#[tokio::test]
async fn an_agent_host_without_the_call_gives_unavailable() {
    let old = FakeModelIam::start().await;
    let running = start(&format!("http://{}", old.addr), Arc::new(SystemLookup)).await;
    running.resolved().await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    assert_eq!(running.agents.routes.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
    assert!(logs.text().contains("does not serve AgentRouteService"), "{}", logs.text());
}

/// T1, the lookup part: the agent host is down at the start, and then it starts.
#[tokio::test]
async fn t1_the_same_lookup_works_after_the_agent_host_starts() {
    let addr = closed_addr().await;
    let running = start(&format!("http://{addr}"), Arc::new(SystemLookup)).await;
    running.resolved().await;
    assert_eq!(running.agents.routes.route(ORG, "bot").await, Err(AgentRegistryUnavailable));

    let host = FakeAgentHost::start_at(addr).await;
    host.serve(vec![route(ORG, "bot")]);
    let found = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(found) = running.agents.routes.route(ORG, "bot").await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("available with no restart");
    assert!(found.is_some());

    // The agent host stops: the entry is still fresh, and an org with no entry is unavailable.
    host.stop().await;
    assert!(running.agents.routes.route(ORG, "bot").await.expect("served").is_some());
    assert_eq!(running.agents.routes.route(Uuid::from_u128(2), "bot").await, Err(AgentRegistryUnavailable));
}

/// T2, the lookup part: no call leaves the gateway before the name resolves.
#[tokio::test]
async fn t2_a_name_that_does_not_resolve_gives_unavailable_and_no_call() {
    let host = FakeAgentHost::start().await;
    host.serve(vec![route(ORG, "bot")]);
    let name = Arc::new(Switch::default());
    // The channel could connect to this address. Only the lookup of the test says that it does not resolve.
    let running = start(&format!("http://{}", host.addr), Arc::clone(&name) as Arc<dyn Lookup>).await;
    assert_eq!(running.agents.routes.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
    assert!(host.calls().is_empty());
    name.0.store(true, Ordering::SeqCst);
    running.resolved().await;
    assert!(running.agents.routes.route(ORG, "bot").await.expect("available").is_some());
}

/// The end of a server task stops the gateway, so the agent task waits for the shutdown.
#[tokio::test]
async fn the_agent_task_ends_only_at_the_shutdown() {
    let dir = TempDir::new().unwrap();
    let agents = build_agents(&config(dir.path(), "http://127.0.0.1:9"), Arc::new(Switch(AtomicBool::new(true)))).await.unwrap().unwrap();
    let (tx, rx) = watch::channel(());
    let mut task = tokio::spawn(async move { agents.run(rx).await });
    assert!(tokio::time::timeout(Duration::from_millis(300), &mut task).await.is_err(), "the name resolved, and the task goes on");
    tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("the task ends").expect("no panic");
}

#[tokio::test]
async fn a_bad_file_stops_the_start_and_the_error_names_the_key() {
    for (name, bytes, key) in [
        ("agent-key", None, "agents.host.service_credential_file"),
        ("agent-key", Some(&b" \n"[..]), "agents.host.service_credential_file"),
        ("thread-key", None, "agents.thread_key_file"),
        ("thread-key", Some(&b"too short"[..]), "agents.thread_key_file"),
    ] {
        let dir = TempDir::new().unwrap();
        let config = config(dir.path(), "http://127.0.0.1:9");
        match bytes {
            Some(bytes) => std::fs::write(dir.path().join(name), bytes).unwrap(),
            None => std::fs::remove_file(dir.path().join(name)).unwrap(),
        }
        let err = build_agents(&config, Arc::new(SystemLookup)).await.err().expect("a failure").to_string();
        assert!(err.contains(key) && !err.contains("too short"), "{err}");
    }

    let dir = TempDir::new().unwrap();
    let config = config(dir.path(), "https://agent-host.example.test:9096");
    let bad = dir.path().join("ca.pem");
    std::fs::write(&bad, "not a certificate").unwrap();
    for path in [bad, dir.path().join("missing.pem")] {
        let path = path.to_str().unwrap().to_owned();
        let mut host_ca = config.clone();
        host_ca.agents.host.as_mut().unwrap().tls = paigasus_gateway::config::IamTlsConfig::Tls {
            ca_cert_path: Some(path.clone()),
            client_cert_path: None,
            client_key_path: None,
        };
        let mut agent_ca = config.clone();
        agent_ca.agents.extra_ca_bundle_path = Some(path.clone());
        for (config, key) in [(host_ca, "agents.host.tls ca_cert_path"), (agent_ca, "agents.extra_ca_bundle_path")] {
            let err = build_agents(&config, Arc::new(SystemLookup)).await.err().expect(&path).to_string();
            assert!(err.contains(key), "{err}");
        }
    }
}

// ---- The real process --------------------------------------------------------------------------

/// One unary gRPC answer, for the calls of the services that [`FakeModelIam`] does not have.
fn grpc(message: Vec<u8>) -> axum::response::Response {
    let mut frame = vec![0u8];
    frame.extend(u32::try_from(message.len()).expect("a short message").to_be_bytes());
    frame.extend(message);
    axum::response::Response::builder()
        .header("content-type", "application/grpc")
        .header("grpc-status", "0")
        .body(axum::body::Body::from(frame))
        .expect("a response")
}

/// IAM as the gateway needs it for `/readyz` and for a chat call of an org key of [`ORG`].
async fn fake_iam() -> FakeModelIam {
    let (_reporter, health) = tonic_health::server::health_reporter();
    let mut routes = tonic::service::Routes::new(health).into_axum_router();
    let key = iam_pb::IntrospectApiKeyResponse {
        principal_prn: format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(5)),
        status: "active".to_owned(),
        key_id: "key-1".to_owned(),
        scope_prn: org_prn(ORG),
        ..Default::default()
    };
    let allowed = iam_pb::IsAuthorizedResponse { allowed: true, ..Default::default() };
    for (path, answer) in [
        ("/paigasus.iam.v1.AuthnService/IntrospectApiKey", key.encode_to_vec()),
        ("/paigasus.iam.v1.AuthorizationService/IsAuthorized", allowed.encode_to_vec()),
    ] {
        routes = routes.route(path, axum::routing::post(move || async move { grpc(answer) }));
    }
    let iam = FakeModelIam::start_with(tonic::service::Routes::from(routes)).await;
    let mut models = RoutesBuilder::new(ORG);
    let credential = models.credential(OwnerScope::Org, None, "sk-vendor-key-of-the-test");
    models.model(OwnerScope::Org, "chat", "vendor-chat", credential);
    iam.set_routes(ORG, models);
    iam
}

/// The gateway process. The drop kills it.
struct Gateway {
    child: Child,
    url: String,
    dir: TempDir,
    http: reqwest::Client,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Gateway {
    async fn spawn(enabled: bool, agent_host: &str, iam: &FakeModelIam, upstream: &str) -> Self {
        Self::spawn_at("debug", enabled, agent_host, iam, upstream).await
    }

    /// [`Gateway::spawn`] with a log level.
    async fn spawn_at(log_level: &str, enabled: bool, agent_host: &str, iam: &FakeModelIam, upstream: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let addr = closed_addr().await;
        let extra = format!("http_addr = \"{addr}\"\nlog_level = \"{log_level}\"\n[upstream.openai]\nbase_url = \"{upstream}\"");
        std::fs::write(dir.path().join("gateway.toml"), toml(dir.path(), enabled, agent_host, &format!("http://{}", iam.addr), &extra)).unwrap();
        let log = std::fs::File::create(dir.path().join("log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"))
            .current_dir(dir.path())
            .stdout(log.try_clone().unwrap())
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start the gateway");
        Self {
            child,
            url: format!("http://{addr}"),
            dir,
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }

    fn log(&self) -> String {
        let mut text = String::new();
        std::fs::File::open(self.dir.path().join("log")).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    async fn wait_ready(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(answer) = self.http.get(format!("{}/readyz", self.url)).send().await
                && answer.status() == StatusCode::OK
            {
                return;
            }
            assert!(self.child.try_wait().unwrap().is_none(), "the gateway stopped: {}", self.log());
            assert!(std::time::Instant::now() < deadline, "/readyz is not 200: {}", self.log());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn chat(&self) -> StatusCode {
        self.http
            .post(format!("{}/v1/chat/completions", self.url))
            .header("authorization", "Bearer caller-key")
            .header("content-type", "application/json")
            .body(r#"{"model":"chat","messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .expect("an answer")
            .status()
    }
}

async fn upstream() -> MockOpenAi {
    MockOpenAi::spawn_json(
        StatusCode::OK,
        r#"{"id":"c","object":"chat.completion","created":1,"model":"vendor-chat","choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
    )
    .await
}

/// T1 and T2, the process part. The agent host refuses connections, or its name does not resolve
/// (`.invalid` never does, RFC 6761). The gateway starts, it is ready, and a model call works.
#[tokio::test]
async fn t1_t2_the_gateway_starts_and_serves_models_without_the_agent_host() {
    for agent_host in [format!("http://{}", closed_addr().await), "https://agent-host.invalid:9096".to_owned()] {
        let (iam, upstream) = (fake_iam().await, upstream().await);
        let mut gateway = Gateway::spawn(true, &agent_host, &iam, &upstream.base_url).await;
        gateway.wait_ready().await;
        assert_eq!(gateway.chat().await, StatusCode::OK, "{agent_host}: {}", gateway.log());
        for request in [gateway.http.get(format!("{}/agents/bot", gateway.url)), gateway.http.post(format!("{}/agents/bot/ag-ui", gateway.url))] {
            let answer = request.header("authorization", "Bearer caller-key").send().await.expect("an answer");
            assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE, "{agent_host}: {}", gateway.log());
            assert!(answer.text().await.unwrap().contains("agent-registry-unavailable"));
        }
        let metrics = gateway.http.get(format!("{}/metrics", gateway.url)).send().await.unwrap().text().await.unwrap();
        assert!(metrics.contains("gateway_agent_route_loads_total"), "the agents are on: {metrics}");
        if agent_host.contains(".invalid") {
            // The lookup runs in the background, and one attempt takes 5 s at most.
            tokio::time::timeout(Duration::from_secs(20), async {
                while !gateway.log().contains("does not resolve") {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the log names the failed lookup");
        }
        let log = gateway.log();
        assert!(log.contains("the external agents are on"), "{log}");
        assert!(!log.contains(AGENT_KEY) && !log.contains(IAM_KEY), "{log}");
        // IAM and the upstream never see the credential of the agent host.
        assert!(iam.calls().iter().all(|c| c.authorization.as_deref() == Some(format!("Bearer {IAM_KEY}").as_str())));
        assert!(upstream.all_recorded().iter().all(|r| r.header("authorization") == Some("Bearer sk-vendor-key-of-the-test")));
        assert!(gateway.child.try_wait().unwrap().is_none(), "the gateway still runs");
    }
}

#[tokio::test]
async fn with_the_agents_off_the_gateway_opens_no_connection_to_the_agent_host() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut gateway = Gateway::spawn(false, &format!("http://{addr}"), &iam, &upstream.base_url).await;
    gateway.wait_ready().await;
    assert_eq!(gateway.chat().await, StatusCode::OK, "{}", gateway.log());
    assert!(tokio::time::timeout(Duration::from_secs(1), listener.accept()).await.is_err(), "a connection to the agent host");
    assert!(!gateway.log().contains("the external agents are on"));
}

/// SMA-1045: no output of the process shows the credential of an agent or its blob. Loopback is a refused address
/// here, so the run of `bot` ends after the open and before the connection.
///
/// Limit: the real log filter never sees a credential that the gateway sent. IAM and the agent host are on
/// loopback, so the gateway refuses the whole loopback range, and no private target permits it again.
/// `the_credential_is_in_no_output` in `tests/agent_ag_ui.rs` covers the send, in the test process.
#[tokio::test]
async fn the_process_shows_no_credential() {
    const SECRET: &str = "canary-sealed-secret-3d8b";
    const URL: &str = "https://127.0.0.1:9/run";
    let host = FakeAgentHost::start().await;
    let mut bot = route_to(ORG, "bot", 1, URL);
    bot.sealed_credential = Some(sealed_for(ORG, 1, URL, 7, SECRET));
    let mut bad = route_to(ORG, "bad", 2, URL);
    bad.sealed_credential = bot.sealed_credential.clone();
    let blob = bot.sealed_credential.as_ref().expect("a credential").blob.clone();
    let needles = [
        SECRET.to_owned(),
        STANDARD_NO_PAD.encode(&blob),
        URL_SAFE_NO_PAD.encode(&blob),
        blob.iter().map(|b| format!("{b:02x}")).collect(),
        format!("{blob:?}"),
        format!("{:?}", blob.to_vec()),
    ];
    host.serve(vec![bot, bad]);
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut gateway = Gateway::spawn_at("trace", true, &format!("http://{}", host.addr), &iam, &upstream.base_url).await;
    gateway.wait_ready().await;
    let metrics = async || gateway.http.get(format!("{}/metrics", gateway.url)).send().await.unwrap().text().await.unwrap();
    let run = async |label: &str| {
        gateway
            .http
            .post(format!("{}/agents/{label}/ag-ui", gateway.url))
            .header("authorization", "Bearer caller-key")
            .body(r#"{"threadId":"t","runId":"r","messages":[{"id":"m","role":"user","content":"hi"}],"tools":[],"context":[],"state":{}}"#)
            .send()
            .await
            .expect("an answer")
    };
    let mut outputs = Vec::new();
    // The name of the agent host resolves in the background.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let answer = loop {
        let answer = run("bot").await;
        if answer.status() != StatusCode::SERVICE_UNAVAILABLE {
            break answer;
        }
        assert!(std::time::Instant::now() < deadline, "the agents are not ready: {}", gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
    outputs.push(format!("{:?}", answer.headers()));
    let text = answer.text().await.unwrap();
    assert!(text.contains("agent-unavailable"), "{text}");
    outputs.push(text);
    let text = metrics().await;
    assert!(text.contains("gateway_agent_credential_open_failures_total{reason=\"internal\"} 0"), "{text}");
    assert!(text.contains("gateway_agent_credential_open_failures_total{reason=\"aad_mismatch\"} 0"), "{text}");
    outputs.push(text);

    // The same process with a blob of a different agent: the counter works, and the answer is a different one.
    let answer = run("bad").await;
    assert_eq!(answer.status(), StatusCode::BAD_GATEWAY);
    outputs.push(format!("{:?}", answer.headers()));
    let text = answer.text().await.unwrap();
    assert!(text.contains("agent-credential-unavailable"), "{text}");
    outputs.push(text);
    let text = metrics().await;
    assert!(text.contains("gateway_agent_credential_open_failures_total{reason=\"aad_mismatch\"} 1"), "{text}");
    outputs.push(text);

    let log = gateway.log();
    let ended: Vec<&str> = log.lines().filter(|l| l.contains("agent run ended")).collect();
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert!(ended[0].contains("\"address\""), "{ended:?}");
    assert!(ended[1].contains("\"credential_unavailable\""), "{ended:?}");
    assert!(log.contains("TRACE"), "the log level is trace");
    outputs.push(log);
    for output in outputs {
        for needle in &needles {
            assert!(!output.contains(needle), "{needle}: {output}");
        }
    }
}
