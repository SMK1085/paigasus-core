// SPDX-License-Identifier: Apache-2.0

//! SMA-1044 Task 11: the lane of the agent call records with a real Redis and a real NATS. The tests build the
//! lanes with `build_agent_calls` and `build_decision_log`, as `main` does. Redis is read only through
//! `redis-cli` in the container (`repo:redis-connect-single-site`).
//!
//! The broker of this file has the exact grants of `gateway-decision-publisher` and `gateway-agent-call-publisher`
//! from `ops/nats/subjects.env`, and an operator. The operator makes the call stream: the gateway never does.

mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_nats::jetstream;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::agent_call_log::{self as call_log, AGENT_CALLS};
use paigasus_gateway::adapters::decision_log::jetstream as dl_js;
use paigasus_gateway::adapters::decision_log::supervised::run_lane_supervised;
use paigasus_gateway::application::agent_call::{AgentCallDraft, AgentCallRecorder, CallFacts};
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::agent_call::CredentialType;
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::runtime::{self, AgentCallRuntime, DecisionLogRuntime};
use paigasus_gateway_core::decision_log::{DecisionRecord, RecordHeader, ReportedCall, build_response};
use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
use paigasus_logging::test_support::{LogBuffer, capture_logs_at};
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message as _;
use support::agent_calls::Calls;
use support::agent_proxy::{ORG, Setup, TestAgent, TestGateway, echo, gateway_with, input, request, route_to, send};
use support::tcp_gate::{GateMode, TcpGate};
use testcontainers_modules::nats::Nats;
use testcontainers_modules::redis::Redis;
use testcontainers_modules::testcontainers::core::ExecCommand;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

const PREFIX: &str = "paigasus:test";
const CALL_KEY: &str = "paigasus:test:agent_calls";
const DECISION_KEY: &str = "paigasus:test:decisions";
/// The file limit of the account. The decision relay takes 90 % of it for its stream.
const ACCOUNT_BYTES: i64 = 268_435_456;
/// The `max_bytes` of the call stream that the operator makes. It fits in the rest of the account.
const CALL_STREAM_BYTES: i64 = 5 * 1_048_576;
const CALL_PUBLISH: &str = "gateway.agent_call.>";
const CALL_INFO: &str = "$JS.API.STREAM.INFO.GATEWAY_AGENT_CALLS";
const DECISION_PUBLISH: &str = "gateway.decision.>";
const STREAM_WAIT: &str = "cannot get the agent-call stream";
const PUBLISHES: &str = "the relay publishes an entry";

// ---- The metrics ----------------------------------------------------------------------------

type SeriesKey = (String, Vec<(String, String)>);

/// A running total of the counters and the histogram counts, and the last value of each gauge.
/// `Snapshotter::snapshot` resets each counter it reads, so a poll must add each snapshot to a total.
struct Tally {
    snapshotter: Snapshotter,
    totals: RefCell<HashMap<SeriesKey, u64>>,
    gauges: RefCell<HashMap<SeriesKey, f64>>,
}

fn series(name: &str, labels: &[(&str, &str)]) -> SeriesKey {
    let mut have: Vec<(String, String)> = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    have.sort();
    (name.to_owned(), have)
}

impl Tally {
    fn new(recorder: &DebuggingRecorder) -> Self {
        Tally {
            snapshotter: recorder.snapshotter(),
            totals: RefCell::default(),
            gauges: RefCell::default(),
        }
    }

    fn poll(&self) {
        for (key, _, _, value) in self.snapshotter.snapshot().into_vec() {
            let labels: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
            let id = series(key.key().name(), &labels);
            match value {
                DebugValue::Counter(n) => *self.totals.borrow_mut().entry(id).or_insert(0) += n,
                DebugValue::Histogram(samples) => *self.totals.borrow_mut().entry(id).or_insert(0) += samples.len() as u64,
                DebugValue::Gauge(v) => {
                    self.gauges.borrow_mut().insert(id, v.into_inner());
                }
            }
        }
    }

    /// The total of a counter or a histogram, or `None` when the series does not exist.
    fn series(&self, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
        self.poll();
        self.totals.borrow().get(&series(name, labels)).copied()
    }

    fn get(&self, name: &str) -> u64 {
        self.series(name, &[]).unwrap_or(0)
    }

    fn gauge(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        self.poll();
        self.gauges.borrow().get(&series(name, labels)).copied()
    }

    /// The names of the series that start with `prefix` and have a value that is not zero.
    fn not_zero(&self, prefix: &str) -> Vec<String> {
        self.poll();
        let counters = self.totals.borrow();
        let gauges = self.gauges.borrow();
        let counters = counters.iter().filter(|(_, n)| **n != 0).map(|(k, _)| k);
        let gauges = gauges.iter().filter(|(_, v)| **v != 0.0).map(|(k, _)| k);
        counters.chain(gauges).filter(|(name, _)| name.starts_with(prefix)).map(|k| format!("{k:?}")).collect()
    }

    fn dropped(&self, lane: &str, reason: &str) -> u64 {
        self.series(&format!("gateway_{lane}_log_dropped_total"), &[("reason", reason)]).unwrap_or(0)
    }

    /// The drops of the lane for all reasons.
    fn all_dropped(&self, lane: &str) -> u64 {
        self.poll();
        let name = format!("gateway_{lane}_log_dropped_total");
        self.totals.borrow().iter().filter(|((n, _), _)| *n == name).map(|(_, v)| *v).sum()
    }

    fn calls_written(&self) -> u64 {
        self.get("gateway_agent_call_log_written_total")
    }

    fn calls_published(&self) -> u64 {
        self.get("gateway_agent_call_log_published_total")
    }

    fn resets(&self) -> u64 {
        self.get("gateway_agent_call_log_redis_resets_total")
    }

    fn decisions_published(&self) -> u64 {
        self.get("gateway_decision_log_published_total")
    }
}

// ---- The containers -------------------------------------------------------------------------

async fn redis_cli(node: &ContainerAsync<Redis>, args: &[&str]) -> String {
    let mut argv = vec!["redis-cli"];
    argv.extend_from_slice(args);
    let mut result = node.exec(ExecCommand::new(argv)).await.expect("exec redis-cli in the test container");
    let out = result.stdout_to_vec().await.expect("redis-cli stdout");
    assert_eq!(result.exit_code().await.expect("redis-cli exit status"), Some(0), "redis-cli {args:?}");
    String::from_utf8(out).expect("utf-8").trim().to_string()
}

async fn xlen(node: &ContainerAsync<Redis>, key: &str) -> u64 {
    redis_cli(node, &["XLEN", key]).await.parse().expect("an integer XLEN")
}

/// Add `bytes` to the stream of the call lane through a Lua script, so that binary bytes pass through `redis-cli`.
async fn xadd(node: &ContainerAsync<Redis>, bytes: &[u8]) {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let lua = "local b = ARGV[1]:gsub('..', function(c) return string.char(tonumber(c, 16)) end) return redis.call('XADD', KEYS[1], '*', 'e', b)";
    redis_cli(node, &["EVAL", lua, "1", CALL_KEY, &hex]).await;
}

async fn wait_for<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    // The relay that waits for its stream has a backoff of at most 30 s.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A Docker network for one container that a test stops, so that no other container gets its address.
fn own_network() -> String {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("the clock is after 1970").as_nanos();
    format!("paigasus-acl-{}-{nanos}", std::process::id())
}

async fn redis(what: &str) -> Option<(ContainerAsync<Redis>, String)> {
    paigasus_test_docker::start_redis_image_or_skip("7.4-alpine", what).await
}

/// The values of one array of `ops/nats/subjects.env`, as bash reads them.
fn subjects(array: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../ops/nats/subjects.env");
    let script = format!(r#". "$1" && printf '%s\n' "${{{array}[@]}}""#);
    let out = std::process::Command::new("bash").args(["-c", &script, "subjects"]).arg(&path).output().expect("bash runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let values: Vec<String> = String::from_utf8(out.stdout).expect("utf-8").lines().filter(|l| !l.is_empty()).map(str::to_owned).collect();
    assert!(!values.is_empty(), "{array} is empty");
    values
}

/// The publish grants of the two publishers.
struct Grants {
    decision: Vec<String>,
    call: Vec<String>,
}

impl Grants {
    fn exact() -> Self {
        let grants = Grants {
            decision: subjects("GW_DEC_PUBLISHER_PUB"),
            call: subjects("GW_CALL_PUBLISHER_PUB"),
        };
        assert_eq!(grants.call, [CALL_PUBLISH, CALL_INFO]);
        grants
    }

    fn without(mut self, subject: &str) -> Self {
        let before = self.decision.len() + self.call.len();
        self.decision.retain(|s| s != subject);
        self.call.retain(|s| s != subject);
        assert_eq!(self.decision.len() + self.call.len(), before - 1, "{subject} is one grant");
        self
    }
}

fn broker_conf(grants: &Grants) -> String {
    let list = |items: &[String]| items.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(", ");
    let user = |name: &str, publish: &[String], subscribe: &[String]| {
        format!(
            "{{ user: \"{name}\", password: \"{name}\", permissions: {{ publish: {{ allow: [{}] }}, subscribe: {{ allow: [{}] }} }} }}",
            list(publish),
            list(subscribe)
        )
    };
    format!(
        "port: 4222\njetstream: {{ store_dir: \"/tmp/js\", max_file_store: 1073741824 }}\naccounts {{\n  GW: {{\n    jetstream: {{ max_file: {ACCOUNT_BYTES}, max_streams: 3 }}\n    users: [\n      {},\n      {},\n      {{ user: \"op\", password: \"op\" }}\n    ]\n  }}\n}}\n",
        user("gwdec", &grants.decision, &subjects("GW_DEC_PUBLISHER_SUB")),
        user("gwcall", &grants.call, &subjects("GW_CALL_PUBLISHER_SUB")),
    )
}

/// A forwarder that signs each connection in as `user`, whose password is its name. The NATS client of a lane
/// takes its credentials from a creds file only, and a creds file needs a broker in operator mode.
async fn sign_in(server: SocketAddr, user: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(server) = TcpStream::connect(server).await else { return };
                let (client_read, mut client_write) = client.into_split();
                let (mut server_read, mut server_write) = server.into_split();
                let up = async {
                    let mut client_read = BufReader::new(client_read);
                    // The first line of a NATS client is its CONNECT.
                    let mut connect = String::new();
                    client_read.read_line(&mut connect).await?;
                    let signed = connect.replacen("CONNECT {", &format!("CONNECT {{\"user\":\"{user}\",\"pass\":\"{user}\","), 1);
                    assert_ne!(signed, connect, "the first line is no CONNECT");
                    server_write.write_all(signed.as_bytes()).await?;
                    tokio::io::copy_buf(&mut client_read, &mut server_write).await
                };
                // The first side that ends closes both.
                tokio::select! {
                    _ = up => {}
                    _ = tokio::io::copy(&mut server_read, &mut client_write) => {}
                }
            });
        }
    });
    address
}

struct Broker {
    _node: ContainerAsync<Nats>,
    /// The sign-in forwarder of each publisher.
    decision: SocketAddr,
    call: SocketAddr,
    /// The client of the operator.
    op: jetstream::Context,
}

impl Broker {
    async fn start(grants: Grants, what: &str) -> Option<Self> {
        let image = Nats::default()
            .with_cmd(["-c", "/etc/nats-test.conf"])
            .with_copy_to("/etc/nats-test.conf", broker_conf(&grants).into_bytes());
        let node = paigasus_test_docker::start_or_skip(image, what).await?;
        let port = paigasus_test_docker::mapped_port(&node, 4222, what).await;
        let client = async_nats::ConnectOptions::with_user_and_password("op".into(), "op".into())
            .connect(format!("127.0.0.1:{port}"))
            .await
            .expect("the operator connects");
        let server = SocketAddr::from(([127, 0, 0, 1], port));
        Some(Broker {
            _node: node,
            decision: sign_in(server, "gwdec").await,
            call: sign_in(server, "gwcall").await,
            op: jetstream::new(client),
        })
    }

    fn address(&self, user: &str) -> SocketAddr {
        match user {
            "gwdec" => self.decision,
            "gwcall" => self.call,
            _ => panic!("no forwarder for {user}"),
        }
    }

    /// The URL that a lane gets to connect as `user`.
    fn url(&self, user: &str) -> String {
        format!("nats://{}", self.address(user))
    }

    /// A gate in front of the broker, and the URL of `user` through it.
    async fn gate(&self, user: &str) -> (TcpGate, String) {
        let gate = TcpGate::new(self.address(user), GateMode::Forward).await;
        let url = format!("nats://{}", gate.addr);
        (gate, url)
    }

    /// Make the call stream as the operator tool does.
    async fn make_call_stream(&self, config: jetstream::stream::Config) {
        self.op.create_stream(config).await.expect("the operator makes the call stream");
    }

    async fn messages(&self, stream: &str) -> Vec<Published> {
        let Ok(mut stream) = self.op.get_stream(stream).await else {
            return Vec::new();
        };
        let last = stream.info().await.expect("stream info").state.last_sequence;
        let mut out = Vec::new();
        for seq in 1..=last {
            if let Ok(m) = stream.get_raw_message(seq).await {
                out.push(Published {
                    subject: m.subject.to_string(),
                    msg_id: m.headers.get("Nats-Msg-Id").map(|v| v.as_str().to_owned()).unwrap_or_default(),
                    payload: m.payload.to_vec(),
                });
            }
        }
        out
    }
}

struct Published {
    subject: String,
    msg_id: String,
    payload: Vec<u8>,
}

fn call_stream() -> jetstream::stream::Config {
    jetstream::stream::Config {
        max_bytes: CALL_STREAM_BYTES,
        ..call_log::stream_config()
    }
}

// ---- The lanes ------------------------------------------------------------------------------

#[allow(clippy::result_large_err)]
fn config(extra: &str) -> GatewayConfig {
    let text = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n{extra}"
    );
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &text)?;
        out = Some(GatewayConfig::figment().extract()?);
        Ok(())
    });
    out.expect("a config")
}

async fn call_lane_with(redis_url: &str, nats_url: &str, extra: &str) -> AgentCallRuntime {
    let cfg = config(&format!(
        "[agents.call_log]\nenabled = true\nredis_url = \"{redis_url}\"\nkey_prefix = \"{PREFIX}\"\n{extra}[agents.call_log.nats]\nurl = \"{nats_url}\"\n"
    ));
    runtime::build_agent_calls(&cfg, Arc::new(SystemClock), Arc::new(OsEntropy)).await.expect("the call lane builds")
}

/// The call lane, after its connect loop has a Redis connection. The writer drops a batch before that.
async fn call_lane(logs: &LogBuffer, redis_url: &str, nats_url: &str) -> AgentCallRuntime {
    let lane = call_lane_with(redis_url, nats_url, "").await;
    wait_for("the call lane is connected to Redis", || async { logs.text().contains("the agent-call log connected to Redis") }).await;
    lane
}

async fn decision_lane(logs: &LogBuffer, redis_url: &str, nats_url: &str) -> DecisionLogRuntime {
    let cfg = config(&format!(
        "[decision_log]\nenabled = true\nredis_url = \"{redis_url}\"\nkey_prefix = \"{PREFIX}\"\n[decision_log.nats]\nurl = \"{nats_url}\"\n"
    ));
    let lane = runtime::build_decision_log(&cfg, Arc::new(SystemClock), Arc::new(OsEntropy)).await.expect("the decision lane builds");
    wait_for("the decision lane is connected to Redis", || async { logs.text().contains("the decision log connected to Redis") }).await;
    lane
}

async fn drain(calls: AgentCallRuntime) {
    calls.tasks.expect("the call tasks").drain(Duration::from_secs(2)).await;
}

async fn drain_both(calls: AgentCallRuntime, decisions: DecisionLogRuntime) {
    let decisions = decisions.tasks.expect("the decision tasks");
    tokio::join!(drain(calls), decisions.drain(Duration::from_secs(2)));
}

/// One record of a call, with no router.
fn record_call(recorder: &Arc<AgentCallRecorder>) {
    record_call_of_org(recorder, true);
}

/// One record of a call that names `ORG`. `org_confirmed` says if the gateway proved that the caller belongs to it.
fn record_call_of_org(recorder: &Arc<AgentCallRecorder>, org_confirmed: bool) {
    drop(AgentCallDraft::start(
        recorder,
        CallFacts {
            org: Some(ORG),
            org_confirmed,
            principal_prn: "prn:pgs:iam:::principal/p".to_owned(),
            scope_prn: "prn:pgs:iam:::organization/o".to_owned(),
            credential: CredentialType::ApiKey,
            api_key_id: None,
        },
    ));
}

fn record_decision(lane: &DecisionLogRuntime, seq: u64) {
    let entry = ReportEntry {
        choice: 0,
        position: 0,
        name: "read_file".into(),
        decision: ReportDecision::Block,
        basis: Some(Basis::Decider),
        code: Some(BlockCode::Policy),
        enforced: Some(true),
        reason: None,
    };
    let ctx = DecisionContext::new("prn:pgs:iam:::user/u", format!("prn:pgs:iam:::organization/{ORG}"), None);
    let header = RecordHeader::new(Uuid::from_u128(u128::from(seq)), SystemTime::UNIX_EPOCH, Uuid::from_u128(7), seq, None);
    let record: DecisionRecord = build_response(header, &ctx, &ReportedCall::new(entry, None, None));
    lane.recorder.log().record(record);
}

/// A gateway whose calls go to `recorder`, with an agent that finishes each run.
async fn gateway(recorder: &Arc<AgentCallRecorder>) -> (TestGateway, TestAgent) {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        calls: Calls::Recorder(Arc::clone(recorder)),
        ..Setup::default()
    };
    let gateway = gateway_with(setup, vec![route_to(ORG, "bot", 1, &agent.url())]).await;
    (gateway, agent)
}

fn run_request() -> Request<Body> {
    request("POST", "/agents/bot/ag-ui", "key-a", &[("content-type", "application/json")], input("t").to_string())
}

fn lines(logs: &LogBuffer, needle: &str, also: &str) -> usize {
    logs.text().lines().filter(|l| l.contains(needle) && l.contains(also)).count()
}

// ---- The tests ------------------------------------------------------------------------------

#[tokio::test]
async fn a_call_goes_from_the_router_to_the_stream() {
    let what = "agent_call_lane router to stream";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    let (gateway, _agent) = gateway(&calls.recorder).await;
    assert_eq!(send(&gateway, run_request()).await.status, StatusCode::OK);

    wait_for("one published record", || async { snap.calls_published() == 1 && xlen(&node, CALL_KEY).await == 0 }).await;
    let got = broker.messages(call_log::STREAM).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].subject, format!("gateway.agent_call.{ORG}"));
    let event = pb::AgentCallEvent::decode(got[0].payload.as_slice()).expect("an AgentCallEvent");
    assert_eq!(got[0].msg_id, event.call_id);
    assert!(Uuid::parse_str(&event.call_id).is_ok(), "{}", event.call_id);
    assert_eq!((event.org_id.as_str(), event.label.as_str(), event.status, event.sequence), (ORG.to_string().as_str(), "bot", 200, 1));
    // The consumer of the group has the instance id of the recorder.
    let consumers = redis_cli(&node, &["XINFO", "CONSUMERS", CALL_KEY, "relay"]).await;
    assert!(consumers.contains(&calls.recorder.instance_id().to_string()), "{consumers}");

    assert_eq!(snap.get("gateway_agent_call_log_recorded_total"), 1);
    assert_eq!(snap.calls_written(), 1);
    assert_eq!(snap.get("gateway_agent_call_log_publish_seconds"), 1);
    assert_eq!(snap.all_dropped("agent_call"), 0);
    assert!(snap.gauge("gateway_redis_breaker_state", &[("role", "agent_call_log")]).is_some());
    assert_eq!(snap.not_zero("gateway_decision_log_"), Vec::<String>::new());
    // A first start is not a loss of Redis data.
    assert_eq!(snap.resets(), 0);
    // A correct stream gives no warning.
    assert_eq!(lines(&logs, "the agent-call stream has no size limit", ""), 0, "{}", logs.text());
    assert_eq!(lines(&logs, "the agent-call stream differs from the expected config", ""), 0, "{}", logs.text());
    drain(calls).await;
}

/// A named org that is not confirmed never selects the subject of that org.
#[tokio::test]
async fn an_unconfirmed_org_goes_to_the_shared_subject() {
    let what = "agent_call_lane unconfirmed org";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    record_call_of_org(&calls.recorder, false);

    wait_for("one published record", || async { snap.calls_published() == 1 && xlen(&node, CALL_KEY).await == 0 }).await;
    let got = broker.messages(call_log::STREAM).await;
    let subjects: Vec<&str> = got.iter().map(|m| m.subject.as_str()).collect();
    assert_eq!(subjects, ["gateway.agent_call._none"]);
    let event = pb::AgentCallEvent::decode(got[0].payload.as_slice()).expect("an AgentCallEvent");
    assert_eq!((event.org_id.as_str(), event.claimed_org_id), ("", ORG.to_string()));
    drain(calls).await;
}

#[tokio::test]
async fn the_counters_exist_at_zero_only_with_the_lane_on() {
    let counters: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("gateway_agent_call_log_recorded_total", vec![]),
        ("gateway_agent_call_log_written_total", vec![]),
        ("gateway_agent_call_log_published_total", vec![]),
        ("gateway_agent_call_log_redis_resets_total", vec![]),
        ("gateway_agent_call_log_dropped_total", vec![("reason", "backlog_full")]),
        ("gateway_agent_call_log_dropped_total", vec![("reason", "publish_rejected")]),
        ("gateway_agent_call_log_task_restarts_total", vec![("task", "writer")]),
        ("gateway_agent_call_log_task_restarts_total", vec![("task", "relay")]),
    ];
    for enabled in [false, true] {
        let recorder = DebuggingRecorder::new();
        let snap = Tally::new(&recorder);
        let _local = metrics::set_default_local_recorder(&recorder);
        // Nothing listens on port 1, so the lane needs no container here.
        let cfg = config(&format!(
            "[agents.call_log]\nenabled = {enabled}\nredis_url = \"redis://127.0.0.1:1\"\n[agents.call_log.nats]\nurl = \"nats://127.0.0.1:1\"\n"
        ));
        let calls = runtime::build_agent_calls(&cfg, Arc::new(SystemClock), Arc::new(OsEntropy)).await.expect("builds");
        for (name, labels) in &counters {
            assert_eq!(snap.series(name, labels), enabled.then_some(0), "{enabled}: {name} {labels:?}");
        }
        if enabled {
            drain(calls).await;
        }
    }
}

#[tokio::test]
async fn a_panic_in_a_task_of_the_call_lane_counts_a_restart() {
    for task in ["writer", "relay"] {
        let recorder = DebuggingRecorder::new();
        let snap = Tally::new(&recorder);
        let _local = metrics::set_default_local_recorder(&recorder);
        let (stop, shutdown) = watch::channel(());
        let mut stop = Some(stop);
        run_lane_supervised(&AGENT_CALLS, task, shutdown, move || {
            // The sender goes away, so the loop ends after this one panic.
            drop(stop.take());
            async { panic!("the iteration panics") }
        })
        .await;
        assert_eq!(snap.series("gateway_agent_call_log_task_restarts_total", &[("task", task)]), Some(1), "{task}");
        assert_eq!(snap.not_zero("gateway_decision_log_"), Vec::<String>::new());
    }
}

#[tokio::test]
async fn an_absent_call_stream_does_not_stop_the_decisions() {
    let what = "agent_call_lane absent stream";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let decisions = decision_lane(&logs, &redis_url, &broker.url("gwdec")).await;
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    for seq in 1..=3 {
        record_call(&calls.recorder);
        record_decision(&decisions, seq);
    }
    wait_for("the decisions arrive and the call relay tries two times", || async {
        snap.decisions_published() == 3 && xlen(&node, DECISION_KEY).await == 0 && lines(&logs, STREAM_WAIT, "") >= 2
    })
    .await;
    assert_eq!(broker.messages(dl_js::STREAM).await.len(), 3);
    assert_eq!(xlen(&node, CALL_KEY).await, 3, "the call records stay in Redis");
    assert_eq!(snap.calls_published(), 0);
    assert_eq!(snap.all_dropped("agent_call"), 0);

    broker.make_call_stream(call_stream()).await;
    wait_for("the call records arrive", || async { snap.calls_published() == 3 && xlen(&node, CALL_KEY).await == 0 }).await;
    assert_eq!(broker.messages(call_log::STREAM).await.len(), 3);
    assert_eq!(snap.all_dropped("agent_call"), 0);
    drain_both(calls, decisions).await;
}

/// The call user of this broker has the right to make the stream, so a relay that tries it succeeds.
#[tokio::test]
async fn the_relay_never_makes_the_stream() {
    let what = "agent_call_lane never makes the stream";
    let Some((node, redis_url)) = redis(what).await else { return };
    let mut grants = Grants::exact();
    grants.call.push("$JS.API.STREAM.CREATE.GATEWAY_AGENT_CALLS".to_owned());
    let Some(broker) = Broker::start(grants, what).await else { return };
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    record_call(&calls.recorder);
    wait_for("the relay tries two times", || async { lines(&logs, STREAM_WAIT, "") >= 2 }).await;
    assert!(broker.op.get_stream(call_log::STREAM).await.is_err(), "the operator sees no call stream");
    assert_eq!(xlen(&node, CALL_KEY).await, 1);
    drain(calls).await;
}

/// The broker refuses each call publish while one decision publish waits for its acknowledgement. The gate holds
/// that wait open. A violation that the two lanes share would make the decision lane reject its record.
#[tokio::test]
async fn a_refused_call_publish_does_not_reject_a_decision() {
    let what = "agent_call_lane refused call publish";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact().without(CALL_PUBLISH), what).await else {
        return;
    };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let (gate, gated_url) = broker.gate("gwdec").await;
    let decisions = decision_lane(&logs, &redis_url, &gated_url).await;
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    // The first decision makes the stream, so that the held step is the publish.
    record_decision(&decisions, 1);
    wait_for("the first decision", || async { snap.decisions_published() == 1 }).await;

    gate.set(GateMode::Silent);
    let before = lines(&logs, PUBLISHES, "decision_log");
    record_decision(&decisions, 2);
    wait_for("the held decision publish starts", || async { lines(&logs, PUBLISHES, "decision_log") == before + 1 }).await;
    record_call(&calls.recorder);
    // The lane deletes the refused call record from Redis, as the decision lane does.
    wait_for("the call publish is rejected and the decision publish ends", || async {
        snap.dropped("agent_call", "publish_rejected") == 1 && xlen(&node, CALL_KEY).await == 0 && (lines(&logs, PUBLISHES, "decision_log") >= before + 2 || snap.all_dropped("decision") > 0)
    })
    .await;
    assert_eq!(snap.all_dropped("decision"), 0, "the refusal of the call lane rejects no decision");
    gate.set(GateMode::Forward);
    record_decision(&decisions, 3);
    wait_for("each decision arrives", || async { snap.decisions_published() == 3 && xlen(&node, DECISION_KEY).await == 0 }).await;
    assert_eq!(broker.messages(dl_js::STREAM).await.len(), 3);
    assert_eq!(snap.all_dropped("decision"), 0);
    assert!(broker.messages(call_log::STREAM).await.is_empty());
    assert_eq!(snap.calls_published(), 0);
    drain_both(calls, decisions).await;
}

/// The other direction of `a_refused_call_publish_does_not_reject_a_decision`.
#[tokio::test]
async fn a_refused_decision_publish_does_not_reject_a_call() {
    let what = "agent_call_lane refused decision publish";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact().without(DECISION_PUBLISH), what).await else {
        return;
    };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let (gate, gated_url) = broker.gate("gwcall").await;
    let calls = call_lane(&logs, &redis_url, &gated_url).await;
    let decisions = decision_lane(&logs, &redis_url, &broker.url("gwdec")).await;
    // The first call finds the stream, so that the held step is the publish.
    record_call(&calls.recorder);
    wait_for("the first call", || async { snap.calls_published() == 1 }).await;

    gate.set(GateMode::Silent);
    let before = lines(&logs, PUBLISHES, "agents.call_log");
    record_call(&calls.recorder);
    wait_for("the held call publish starts", || async { lines(&logs, PUBLISHES, "agents.call_log") == before + 1 }).await;
    record_decision(&decisions, 1);
    wait_for("the decision publish is rejected and the call publish ends", || async {
        snap.dropped("decision", "publish_rejected") == 1 && (lines(&logs, PUBLISHES, "agents.call_log") >= before + 2 || snap.all_dropped("agent_call") > 0)
    })
    .await;
    assert_eq!(snap.all_dropped("agent_call"), 0, "the refusal of the decision lane rejects no call");
    gate.set(GateMode::Forward);
    record_call(&calls.recorder);
    wait_for("each call arrives", || async { snap.calls_published() == 3 && xlen(&node, CALL_KEY).await == 0 }).await;
    assert_eq!(broker.messages(call_log::STREAM).await.len(), 3);
    assert_eq!(snap.all_dropped("agent_call"), 0);
    assert_eq!(snap.decisions_published(), 0);
    drain_both(calls, decisions).await;
}

#[tokio::test]
async fn a_dead_redis_of_the_call_lane_does_not_stop_the_decisions() {
    let what = "agent_call_lane dead redis";
    let Some((node, redis_url)) = redis(what).await else { return };
    let image = Redis::default().with_tag("7.4-alpine").with_network(own_network());
    let Some(dead) = paigasus_test_docker::start_or_skip(image, what).await else { return };
    let dead_url = format!("redis://127.0.0.1:{}", paigasus_test_docker::mapped_port(&dead, 6379, what).await);
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let decisions = decision_lane(&logs, &redis_url, &broker.url("gwdec")).await;
    let calls = call_lane(&logs, &dead_url, &broker.url("gwcall")).await;
    let (gateway, _agent) = gateway(&calls.recorder).await;
    dead.stop().await.expect("stop the Redis of the call lane");

    for seq in 1..=3 {
        let sent = tokio::time::timeout(Duration::from_secs(10), send(&gateway, run_request())).await.expect("the call gets its answer");
        assert_eq!(sent.status, StatusCode::OK);
        record_decision(&decisions, seq);
    }
    wait_for("each call record is dropped and each decision arrives", || async {
        snap.all_dropped("agent_call") == 3 && snap.decisions_published() == 3 && xlen(&node, DECISION_KEY).await == 0
    })
    .await;
    assert_eq!(snap.calls_written(), 0);
    assert_eq!(snap.all_dropped("decision"), 0);
    assert_eq!(broker.messages(dl_js::STREAM).await.len(), 3);
    drain_both(calls, decisions).await;
}

#[tokio::test]
async fn one_redis_for_two_lanes_with_a_broken_call_key() {
    let what = "agent_call_lane broken call key";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    assert_eq!(redis_cli(&node, &["SET", CALL_KEY, "x"]).await, "OK");
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let decisions = decision_lane(&logs, &redis_url, &broker.url("gwdec")).await;
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    for seq in 1..=3 {
        record_call(&calls.recorder);
        record_decision(&decisions, seq);
    }
    wait_for("three call write errors and three decisions", || async {
        snap.dropped("agent_call", "write_error") == 3 && snap.decisions_published() == 3 && xlen(&node, DECISION_KEY).await == 0
    })
    .await;
    assert_eq!(snap.calls_written(), 0);
    assert_eq!(snap.all_dropped("decision"), 0);
    assert_eq!(redis_cli(&node, &["GET", CALL_KEY]).await, "x");
    drain_both(calls, decisions).await;
}

#[tokio::test]
async fn a_full_loss_of_redis_counts_one_reset() {
    let what = "agent_call_lane full loss";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    record_call(&calls.recorder);
    wait_for("the first record", || async { snap.calls_published() == 1 }).await;
    assert_eq!(snap.resets(), 0);

    assert_eq!(redis_cli(&node, &["FLUSHALL"]).await, "OK");
    wait_for("one reset", || async { snap.resets() >= 1 }).await;
    record_call(&calls.recorder);
    wait_for("the record after the loss", || async { snap.calls_published() == 2 && xlen(&node, CALL_KEY).await == 0 }).await;
    assert_eq!(snap.resets(), 1);
    drain(calls).await;
}

#[tokio::test]
async fn a_group_made_after_a_failed_first_create_counts_one_reset() {
    let what = "agent_call_lane group retry";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    record_call(&calls.recorder);
    wait_for("the first record", || async { snap.calls_published() == 1 }).await;

    // XGROUP is refused, so the first create after the flush fails.
    redis_cli(&node, &["ACL", "SETUSER", "default", "-xgroup"]).await;
    redis_cli(&node, &["FLUSHALL"]).await;
    wait_for("two failed creates", || async { lines(&logs, "cannot make the consumer group", "agents.call_log") >= 2 }).await;
    assert_eq!(lines(&logs, "cannot make the consumer group again", "agents.call_log"), 1);
    assert_eq!(snap.resets(), 0, "no reset while the group is missing");
    redis_cli(&node, &["ACL", "SETUSER", "default", "+xgroup"]).await;
    wait_for("one reset", || async { snap.resets() >= 1 }).await;
    record_call(&calls.recorder);
    wait_for("the record after the loss", || async { snap.calls_published() == 2 && xlen(&node, CALL_KEY).await == 0 }).await;
    assert_eq!(snap.resets(), 1, "the retry counts the loss one time");
    drain(calls).await;
}

#[tokio::test]
async fn a_foreign_entry_is_rejected_and_the_next_one_arrives() {
    let what = "agent_call_lane foreign entry";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker.make_call_stream(call_stream()).await;
    let event = |org_id: String| {
        pb::AgentCallEvent {
            call_id: Uuid::from_u128(1).to_string(),
            org_id,
            ..Default::default()
        }
        .encode_to_vec()
    };
    let good = event(ORG.to_string());
    xadd(&node, &[0xff, 0xff, 0xff]).await;
    xadd(&node, &event(ORG.to_string().to_uppercase())).await;
    xadd(&node, &good).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    wait_for("two rejections and one publish", || async {
        snap.dropped("agent_call", "publish_rejected") == 2 && snap.calls_published() == 1 && xlen(&node, CALL_KEY).await == 0
    })
    .await;
    let got = broker.messages(call_log::STREAM).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].payload, good);
    assert_eq!(got[0].subject, format!("gateway.agent_call.{ORG}"));
    drain(calls).await;
}

#[tokio::test]
async fn the_call_lane_warns_on_a_stream_with_no_size_limit_and_on_a_different_subject_limit() {
    let what = "agent_call_lane drift";
    let Some((_node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact(), what).await else { return };
    broker
        .make_call_stream(jetstream::stream::Config {
            max_messages_per_subject: call_log::MAX_MSGS_PER_SUBJECT - 1,
            ..call_log::stream_config()
        })
        .await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    record_call(&calls.recorder);
    wait_for("the record arrives", || async { snap.calls_published() == 1 }).await;
    assert_eq!(lines(&logs, "the agent-call stream has no size limit", "WARN"), 1, "{}", logs.text());
    assert_eq!(lines(&logs, "the agent-call stream differs from the expected config", "max_messages_per_subject"), 1, "{}", logs.text());
    let mut stream = broker.op.get_stream(call_log::STREAM).await.expect("the stream");
    let limit = stream.info().await.expect("stream info").config.max_messages_per_subject;
    assert_eq!(limit, call_log::MAX_MSGS_PER_SUBJECT - 1, "the relay does not change the stream");
    drain(calls).await;
}

#[tokio::test]
async fn an_absent_stream_info_grant_keeps_the_records_in_redis() {
    let what = "agent_call_lane no stream info grant";
    let Some((node, redis_url)) = redis(what).await else { return };
    let Some(broker) = Broker::start(Grants::exact().without(CALL_INFO), what).await else {
        return;
    };
    broker.make_call_stream(call_stream()).await;
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    let calls = call_lane(&logs, &redis_url, &broker.url("gwcall")).await;
    for _ in 0..3 {
        record_call(&calls.recorder);
    }
    wait_for("the relay tries two times", || async { lines(&logs, STREAM_WAIT, "") >= 2 }).await;
    assert_eq!(xlen(&node, CALL_KEY).await, 3);
    assert_eq!(snap.calls_written(), 3);
    assert_eq!(snap.calls_published(), 0);
    assert_eq!(snap.all_dropped("agent_call"), 0);
    assert!(broker.messages(call_log::STREAM).await.is_empty());
    drain(calls).await;
}

#[tokio::test]
async fn a_full_backlog_drops_each_new_record() {
    let what = "agent_call_lane full backlog";
    let Some((node, redis_url)) = redis(what).await else { return };
    let recorder = DebuggingRecorder::new();
    let snap = Tally::new(&recorder);
    let _local = metrics::set_default_local_recorder(&recorder);
    let (logs, _guard) = capture_logs_at(tracing::Level::DEBUG);
    // Nothing listens on port 1: there is no NATS.
    let calls = call_lane_with(&redis_url, "nats://127.0.0.1:1", "stream_max_len = 3\n").await;
    wait_for("the call lane is connected to Redis", || async { logs.text().contains("the agent-call log connected to Redis") }).await;
    for _ in 0..5 {
        record_call(&calls.recorder);
    }
    wait_for("three written and two dropped", || async {
        snap.calls_written() == 3 && snap.dropped("agent_call", "backlog_full") == 2
    })
    .await;
    record_call(&calls.recorder);
    wait_for("a third drop", || async { snap.dropped("agent_call", "backlog_full") == 3 }).await;
    assert_eq!(xlen(&node, CALL_KEY).await, 3);
    // The sampler of the relay sets the gauge. This lane has no generation record and no KV step.
    wait_for("the backlog gauge", || async { snap.gauge("gateway_agent_call_log_backlog", &[]) == Some(3.0) }).await;
    assert_eq!(snap.calls_published(), 0);
    drain(calls).await;
}
