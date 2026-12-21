// SPDX-License-Identifier: Apache-2.0

//! The stack that a test of the worker needs to boot (SMA-793). The worker needs `[permissions]`,
//! and `[permissions]` needs `[iam]`, `[gateway]` and `[nats]`. Boot then checks the NATS source:
//! the stream `IAM_EVENTS`, the durable, and the inbox of each channel. This helper starts NATS with
//! JetStream, makes the two streams as `ops/nats/provision.sh` does, binds one channel inbox in the
//! database, and writes the config sections with key files in a test directory.
//!
//! The boot probe (SMA-793 task 19) checks the dependencies before the pool starts, so the stack
//! also starts the fakes that the probe needs: a gRPC fake IAM (the `[iam]` address; it knows the
//! key of `iam_api_key_file` and scopes it to `fake_iam::HOST_ORG`) and a gateway that answers
//! the `GET` health call of the screen route with 204. It answers a screened call (`POST`) with no
//! finding. A test sets `iam` and `screen_status` to make one probe step fail, and calls
//! `delete_decision_stream` to fail the PubAck step.
//!
//! The in-process tests that build a `HelikonAgentRunner` get their tool-call policy from
//! [`policy_with`] or [`test_policy`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use std::sync::atomic::{AtomicU16, Ordering};

use async_nats::jetstream::{self, consumer};
use paigasus_agent_host::adapters::helikon::permissions::ToolCallPolicy;
use paigasus_agent_host::adapters::nats::{DURABLE_NAME, STREAM_NAME};
use paigasus_agent_host::adapters::permissions::recorder::DECISION_STREAM;
use paigasus_agent_host_core::ids::{PrincipalId, RunId};
use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder};
use paigasus_agent_host_core::permission::{DecisionRecorder, RecordError, ToolCall, ToolCallDecider, ToolCallRecord};
use sea_orm::DatabaseConnection;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::nats::{Nats, NatsServerCmd};
use uuid::Uuid;

const FILTER: &str = "iam.organization.>";
/// The inbox that the one NATS channel feeds.
const CHANNEL_INBOX: Uuid = Uuid::from_u128(0x7e57_c0de);

/// A running NATS with the streams that the boot needs, a fake IAM and a screen health route.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct PermissionsStack {
    _nats: ContainerAsync<Nats>,
    pub nats_url: String,
    js: jetstream::Context,
    /// The fake IAM that `[iam] grpc_addr` names. A test that sets `AGENT_HOST_IAM__GRPC_ADDR`
    /// uses its own fake instead.
    pub iam: Arc<super::fake_iam::FakeIam>,
    iam_addr: std::net::SocketAddr,
    /// The HTTP status that the screen health route answers. The default is 204.
    pub screen_status: Arc<AtomicU16>,
    screen_addr: std::net::SocketAddr,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for PermissionsStack {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl PermissionsStack {
    /// Starts NATS and makes the streams. It binds the channel inbox in `db`, which must be
    /// migrated. It returns `None` when Docker is unavailable and the skip policy allows it.
    pub async fn start(what: &str, db: &DatabaseConnection) -> Option<Self> {
        let cmd = NatsServerCmd::default().with_jetstream();
        let nats = paigasus_test_docker::start_or_skip(Nats::default().with_cmd(&cmd), what).await?;
        let port = paigasus_test_docker::mapped_port(&nats, 4222, what).await;
        let nats_url = format!("nats://127.0.0.1:{port}");
        let js = jetstream::new(async_nats::connect(&nats_url).await.expect("the test client connects"));
        js.create_stream(jetstream::stream::Config {
            name: STREAM_NAME.to_owned(),
            subjects: vec!["iam.>".to_owned()],
            ..Default::default()
        })
        .await
        .expect("the IAM stream is made");
        js.create_consumer_on_stream(
            consumer::pull::Config {
                durable_name: Some(DURABLE_NAME.to_owned()),
                ack_policy: consumer::AckPolicy::Explicit,
                deliver_policy: consumer::DeliverPolicy::New,
                ack_wait: Duration::from_secs(30),
                filter_subjects: vec![FILTER.to_owned()],
                ..Default::default()
            },
            STREAM_NAME,
        )
        .await
        .expect("the durable is made");
        // The values of `ops/nats/subjects.env`.
        js.create_stream(jetstream::stream::Config {
            name: DECISION_STREAM.to_owned(),
            subjects: vec!["gateway.decision.>".to_owned()],
            max_age: Duration::from_secs(2_592_000),
            duplicate_window: Duration::from_secs(120),
            max_message_size: 65_536,
            ..Default::default()
        })
        .await
        .expect("the decision stream is made");
        super::inbox::insert_inbox(db, Uuid::new_v4(), CHANNEL_INBOX, Uuid::new_v4(), Uuid::new_v4()).await;
        let iam = super::fake_iam::FakeIam::new("stack-token", Uuid::new_v4());
        let (iam_addr, iam_task) = super::fake_iam::serve_grpc(iam.clone()).await;
        let screen_status = Arc::new(AtomicU16::new(204));
        let (screen_addr, screen_task) = serve_screen_health(screen_status.clone()).await;
        Some(Self {
            _nats: nats,
            nats_url,
            js,
            iam,
            iam_addr,
            screen_status,
            screen_addr,
            tasks: vec![iam_task, screen_task],
        })
    }

    /// Delete the decision stream, so that the PubAck step of the probe fails.
    pub async fn delete_decision_stream(&self) {
        self.js.delete_stream(DECISION_STREAM).await.expect("the decision stream is deleted");
    }

    /// Writes the key files into `dir` and returns the TOML of `[iam]`, `[nats]` and
    /// `[permissions]`, and of `[gateway]` with one model when `with_gateway` is true. A test that
    /// has its own `[gateway]` passes false. The `[iam]` address is a placeholder: a test that
    /// uses a fake IAM sets `AGENT_HOST_IAM__GRPC_ADDR`, which replaces it.
    pub fn toml(&self, dir: &Path, with_gateway: bool) -> String {
        self.toml_with(dir, with_gateway, true)
    }

    /// As [`Self::toml`] with the gateway, but with no `[[models]]` entry: the live model catalog
    /// reads the models from IAM (SMA-986).
    pub fn write_catalog_config(&self, dir: &Path, extra: &str) {
        let text = format!("{}{extra}", self.toml_with(dir, true, false));
        std::fs::write(dir.join("agent-host.toml"), text).expect("write agent-host.toml");
    }

    fn toml_with(&self, dir: &Path, with_gateway: bool, with_models: bool) -> String {
        let file = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, text).expect("write a key file");
            path.display().to_string()
        };
        let (iam_key, digest_key) = (file("iam.key", super::fake_iam::HOST_KEY), file("digest.key", &"d".repeat(32)));
        let mut out = format!(
            "[iam]\ngrpc_addr = \"http://{iam_addr}\"\ntls = {{ mode = \"loopback_insecure\" }}\n\n\
             [nats]\nurl = \"{url}\"\nstream = \"{STREAM_NAME}\"\ndurable = \"{DURABLE_NAME}\"\n\n\
             [[nats.channels]]\nsubject = \"{FILTER}\"\ninbox = \"{CHANNEL_INBOX}\"\nsource = \"urn:paigasus:agents:nats:iam-org\"\n\n\
             [permissions]\niam_api_key_file = \"{iam_key}\"\ndigest_key_file = \"{digest_key}\"\ndigest_key_id = \"test-1\"\n\n\
             [permissions.decisions]\nurl = \"{url}\"\n\n",
            url = self.nats_url,
            iam_addr = self.iam_addr,
        );
        if with_gateway {
            let gateway_key = file("gateway.key", "sk-gw-test-0123456789abcdef");
            out.push_str(&format!("[gateway]\nbase_url = \"http://{screen}\"\napi_key_file = \"{gateway_key}\"\n\n", screen = self.screen_addr));
            if with_models {
                out.push_str("[[models]]\nname = \"claude\"\nprovider = \"anthropic\"\nmodel = \"claude-sonnet-5-5\"\nmax_output_tokens = 16000\ncontext_window_tokens = 200000\n\n");
            }
        }
        out
    }

    /// Writes `agent-host.toml` into `dir`: this stack's sections, then `extra`.
    pub fn write_config(&self, dir: &Path, with_gateway: bool, extra: &str) {
        let text = format!("{}{extra}", self.toml(dir, with_gateway));
        std::fs::write(dir.join("agent-host.toml"), text).expect("write agent-host.toml");
    }
}

/// A gateway that answers `GET` on the screen route with the status in `status`, and a `POST`
/// (one screened tool call) with detection on and no finding. It serves nothing else.
async fn serve_screen_health(status: Arc<AtomicU16>) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        paigasus_agent_host::adapters::permissions::screen_client::SCREEN_PATH,
        axum::routing::get(move || {
            let code = axum::http::StatusCode::from_u16(status.load(Ordering::SeqCst)).expect("a valid status");
            async move { code }
        })
        .post(|| async { axum::Json(serde_json::json!({"detection": "on", "findings": []})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the screen health route");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("the screen health route");
    });
    (addr, task)
}

/// The fixture `name` of `tests/fixtures/agent_policies/`: one `GetCompiledAgentPolicies` answer.
/// `bash` permits the `Bash` tool (tier `destructive`), attended and unattended (SMA-925).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn agent_policy_fixture(name: &str) -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent_policies").join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

/// The deadline of one decision in the in-process tests: the default of `decision_timeout_ms`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const TEST_DECISION_TIMEOUT: Duration = Duration::from_millis(5000);

/// The tool-call policy of an in-process test (ruling P11): the default agent policy set, a clean
/// screen, and `recorder`. The default set allows `memory`, which the flush turn of the compaction
/// tests needs for its fact write.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn policy_with(recorder: Arc<MemoryRecorder>) -> Arc<ToolCallPolicy> {
    let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::default_set()), Arc::new(FixedScreen::clean()), recorder);
    Arc::new(ToolCallPolicy::new(Arc::new(decider), TEST_DECISION_TIMEOUT))
}

/// A recorder that keeps each whole tool call, so that a test can read the facts of the call
/// (the call index, the turn, the principal and the screen messages). The records go nowhere.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Default)]
pub struct CallRecorder {
    calls: std::sync::Mutex<Vec<ToolCall>>,
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl CallRecorder {
    /// The recorded calls, in record order.
    pub fn calls(&self) -> Vec<ToolCall> {
        self.calls.lock().expect("the call lock").clone()
    }
}

#[async_trait::async_trait]
impl DecisionRecorder for CallRecorder {
    async fn record(&self, call: &ToolCall, _record: &ToolCallRecord) -> Result<(), RecordError> {
        self.calls.lock().expect("the call lock").push(call.clone());
        Ok(())
    }
}

/// The default-set policy of [`policy_with`], with a [`CallRecorder`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn policy_with_calls(recorder: Arc<CallRecorder>) -> Arc<ToolCallPolicy> {
    let decider = ToolCallDecider::new(Arc::new(FixedPolicySource::default_set()), Arc::new(FixedScreen::clean()), recorder);
    Arc::new(ToolCallPolicy::new(Arc::new(decider), TEST_DECISION_TIMEOUT))
}

/// [`policy_with`] with a recorder that the test does not read.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn test_policy() -> Arc<ToolCallPolicy> {
    policy_with(Arc::new(MemoryRecorder::new()))
}

/// A run id for an in-process `RunSpec` or `FlushSpec`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn any_run() -> RunId {
    RunId::new(Uuid::new_v4(), Uuid::new_v4())
}

/// An inbox principal for an in-process `RunSpec` or `FlushSpec`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn any_principal() -> PrincipalId {
    PrincipalId::from_uuid(Uuid::new_v4())
}

/// A principal check that answers "an active member" for every principal. The in-process worker
/// tests use it, because they test no principal check (the unit tests of `run.rs` do).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn active_principals() -> Arc<dyn paigasus_agent_host_core::ports::PrincipalCheck> {
    struct Active;

    #[async_trait::async_trait]
    impl paigasus_agent_host_core::ports::PrincipalCheck for Active {
        async fn check(&self, _: &PrincipalId, _: Uuid) -> Result<paigasus_agent_host_core::permission::PrincipalStanding, paigasus_agent_host_core::ports::PrincipalCheckError> {
            Ok(paigasus_agent_host_core::permission::PrincipalStanding {
                in_org: true,
                active: true,
                kind: paigasus_agent_host_core::permission::PrincipalKind::User,
            })
        }
    }
    Arc::new(Active)
}
