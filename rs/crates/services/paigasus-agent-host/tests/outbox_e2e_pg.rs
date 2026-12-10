// SPDX-License-Identifier: Apache-2.0

//! The outbox end to end, on the built binary (SMA-792 spec §9, the "done when"). A scripted agent
//! calls `send_message`. The run commit queues the messages, and the dispatcher of the same
//! process sends them to a local HTTPS receiver (`support::tls_receiver`).
//!
//! The rig is the rig of `permissions_boot_pg.rs` and `gateway_e2e_pg.rs` (pre-flight F12):
//! Postgres, NATS for the decision recorder, a fake IAM (API key, `WhoAmI` email, the default
//! agent policy set, which permits `send_message` unattended) and a fake gateway screen route.
//! The webhook target is an IP literal with an IP SAN. It is loopback, so the test sets
//! `outbox.webhook.allow_private_targets`, and `outbox.webhook.extra_ca_bundle_path` names the CA
//! of the receiver. The channel is written through the REST settings route of the binary, so the
//! secret that signs each request is the one that the API showed.
//!
//! 1. `a_scripted_run_sends_one_signed_webhook`: one message, one signed POST, `run.report =
//!    'message'`, and one line in `/messages/recent.md`.
//! 2. `an_outage_delays_delivery_loses_nothing_and_keeps_order`: the receiver answers 503 for a
//!    while. Only the head of the lane is tried during the outage. After the recovery every
//!    message arrives, in `seq` order, and none is lost.
#![cfg(feature = "test-model")]

mod support;

use std::time::{Duration, Instant};

use base64::Engine as _;
use paigasus_agent_host::adapters::test_model::SCRIPT_ENV;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use support::fake_iam::{FakeIam, HOST_ORG};
use support::tls_receiver::{Request, TlsReceiver};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

const READY_BUDGET: Duration = Duration::from_secs(90);
/// The time from the event insert to the first webhook request: a run, a commit and a pass.
const DELIVERY_BUDGET: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);
/// The API key of the inbox principal at the fake IAM.
const TOKEN: &str = "outbox-e2e-token";

/// Everything that one test holds. The fields keep the containers, the fakes and the child alive.
#[allow(dead_code, reason = "the fields keep the rig alive")]
struct Rig {
    node: ContainerAsync<Postgres>,
    db: DatabaseConnection,
    stack: support::permissions::PermissionsStack,
    iam_task: tokio::task::JoinHandle<()>,
    receiver: TlsReceiver,
    dir: tempfile::TempDir,
    child: support::Child,
    port: u16,
    inbox: Uuid,
    agent: Uuid,
    principal: Uuid,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.iam_task.abort();
    }
}

/// One `send_message` call per turn, with the bodies `message 1` to `message <count>`.
fn script(count: usize) -> Value {
    Value::Array((1..=count).map(|n| json!([[format!("call-{n}"), "send_message", {"body": format!("message {n}")}]])).collect())
}

/// Starts Postgres, the stack, the receiver (answering `status`) and the binary with the worker
/// and the dispatcher on. It returns `None` when Docker is unavailable and the skip policy allows it.
async fn start(name: &str, turns: &Value, status: u16) -> Option<Rig> {
    let (node, url, db) = support::inbox::migrated_postgres().await?;
    let stack = support::permissions::PermissionsStack::start(name, &db).await?;
    let receiver = TlsReceiver::start(status).await;
    let (inbox, agent, principal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    // The agent is in the org of the host key: the permission check of a run is at that org.
    support::inbox::insert_agent(&db, HOST_ORG, agent, "scripted", "Report with send_message.", &["send_message"]).await;
    support::inbox::insert_inbox(&db, HOST_ORG, inbox, agent, principal).await;

    let dir = tempfile::tempdir().expect("temp dir");
    stack.write_config(dir.path(), true, "");
    let write = |file: &str, bytes: &[u8]| {
        let path = dir.path().join(file);
        std::fs::write(&path, bytes).expect("write a test file");
        path.display().to_string()
    };
    let key_file = write("outbox.key", &[0x5a; 32]);
    let ca_file = write("webhook-ca.pem", receiver.ca_pem().as_bytes());
    let script_file = write("script.json", turns.to_string().as_bytes());

    let iam = FakeIam::new(TOKEN, principal);
    iam.set_who_am_i_email("owner@example.test");
    let (iam_addr, iam_task) = support::fake_iam::serve_grpc(iam).await;
    let env = [
        ("RUST_LOG", "paigasus_agent_host=info,warn".to_owned()),
        ("AGENT_HOST_WORKER__ENABLED", "true".to_owned()),
        ("AGENT_HOST_WORKER__CONCURRENCY", "1".to_owned()),
        ("AGENT_HOST_WORKER__POLL_INTERVAL_MS", "200".to_owned()),
        ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam_addr}")),
        (SCRIPT_ENV, script_file),
        ("AGENT_HOST_OUTBOX__ENABLED", "true".to_owned()),
        ("AGENT_HOST_OUTBOX__POLL_INTERVAL_SECS", "1".to_owned()),
        ("AGENT_HOST_OUTBOX__BACKOFF_BASE_SECS", "1".to_owned()),
        ("AGENT_HOST_OUTBOX__SECRET_KEY_FILE", key_file),
        ("AGENT_HOST_OUTBOX__WEBHOOK__ALLOW_PRIVATE_TARGETS", "true".to_owned()),
        ("AGENT_HOST_OUTBOX__WEBHOOK__EXTRA_CA_BUNDLE_PATH", ca_file),
    ];
    let (mut child, port) = support::spawn_service_in(&url, Some(dir.path()), &env);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    Some(Rig {
        node,
        db,
        stack,
        iam_task,
        receiver,
        dir,
        child,
        port,
        inbox,
        agent,
        principal,
    })
}

impl Rig {
    /// Writes the webhook channel of the inbox principal through the REST route, as the principal
    /// (self access). The target is the IP literal of the receiver. It returns the secret.
    async fn put_webhook(&self) -> String {
        #[allow(deprecated, reason = "rustls 0.23.48 deprecates the ring provider; deny.toml bans aws-lc, so ring stays")]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let path = format!("/v1/orgs/{HOST_ORG}/principals/{}/delivery/channels/webhook", self.principal);
        let target = format!("https://127.0.0.1:{}/hook", self.receiver.port());
        let response = reqwest::Client::new()
            .put(format!("http://127.0.0.1:{}{path}", self.port))
            .bearer_auth(TOKEN)
            .json(&json!({"target": target, "enabled": true}))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .expect("the PutChannel request");
        let status = response.status();
        let body: Value = response.json().await.expect("a JSON answer");
        assert_eq!(status.as_u16(), 200, "PutChannel: {body}; log:\n{}", self.child.tail());
        body["secret"].as_str().expect("the secret is shown once").to_owned()
    }

    /// Inserts one pending event on the inbox: the worker runs the agent for it.
    async fn ingest(&self) {
        support::lease::insert_pending_event(&self.db, self.inbox, Uuid::new_v4(), 0).await;
    }

    /// The ids of the outbox messages of the inbox, in `seq` order.
    async fn message_ids(&self) -> Vec<String> {
        self.db
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT id::text AS id FROM outbox_message WHERE inbox_id = '{}' ORDER BY seq", self.inbox),
            ))
            .await
            .expect("the message ids")
            .into_iter()
            .map(|r| r.try_get("", "id").expect("id"))
            .collect()
    }

    /// The number of deliveries of the inbox in `state`.
    async fn deliveries(&self, state: &str) -> i64 {
        support::scalar_i64(&self.db, &format!("SELECT count(*) AS n FROM outbox_delivery WHERE inbox_id = '{}' AND state = '{state}'", self.inbox)).await
    }
}

/// Polls the condition `$done` (an expression that can `.await`) until it is true. It panics with
/// the log of the child when the child exits or the budget ends.
macro_rules! wait_until {
    ($rig:expr, $budget:expr, $what:expr, $done:expr) => {{
        let started = Instant::now();
        while !$done {
            if let Some(exit) = $rig.child.child.try_wait().expect("try_wait") {
                panic!("the service exited ({exit}) before {}; log:\n{}", $what, $rig.child.tail());
            }
            assert!(started.elapsed() < $budget, "{} did not happen within {:?}; log:\n{}", $what, $budget, $rig.child.tail());
            tokio::time::sleep(POLL).await;
        }
    }};
}

/// The CloudEvent id (the outbox message id) of a request.
fn event_id(request: &Request) -> String {
    request.header("webhook-id").expect("a webhook-id header").to_owned()
}

/// Asserts the headers of one request, and that its signature verifies with `secret` (the
/// `whsec_` form that the API showed).
fn assert_signed(request: &Request, secret: &str) {
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/hook");
    assert_eq!(request.header("content-type"), Some("application/cloudevents+json"));
    let key = base64::engine::general_purpose::STANDARD
        .decode(secret.strip_prefix("whsec_").expect("the whsec_ prefix"))
        .expect("base64 secret");
    let id = event_id(request);
    let timestamp = request.header("webhook-timestamp").expect("a webhook-timestamp header");
    let signature = request.header("webhook-signature").expect("a webhook-signature header");
    let mut signed = format!("{id}.{timestamp}.").into_bytes();
    signed.extend_from_slice(&request.body);
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(&key).expect("an HMAC key of any length");
    hmac::Mac::update(&mut mac, &signed);
    let tag = hmac::Mac::finalize(mac).into_bytes();
    let want = format!("v1,{}", base64::engine::general_purpose::STANDARD.encode(tag));
    assert_eq!(signature, want, "the signature verifies with the secret of the API");
}

/// The `data.body` of a request.
fn body_text(request: &Request) -> String {
    let event: Value = serde_json::from_slice(&request.body).expect("a JSON CloudEvent");
    event["data"]["body"].as_str().expect("data.body").to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_scripted_run_sends_one_signed_webhook() {
    let Some(mut rig) = start("a_scripted_run_sends_one_signed_webhook", &script(1), 200).await else {
        eprintln!("skipping the outbox e2e test: Docker unavailable");
        return;
    };
    let secret = rig.put_webhook().await;
    rig.ingest().await;
    wait_until!(rig, DELIVERY_BUDGET, "the first webhook request", rig.receiver.requests() >= 1);
    wait_until!(rig, DELIVERY_BUDGET, "the delivery is sent", rig.deliveries("sent").await == 1);

    let log = rig.child.tail();
    let received = rig.receiver.received();
    assert_eq!(received.len(), 1, "one POST; log:\n{log}");
    assert_signed(&received[0], &secret);
    assert_eq!(body_text(&received[0]), "message 1");
    assert_eq!(rig.message_ids().await, [event_id(&received[0])], "the event id is the message id");
    let run = format!("FROM run WHERE inbox_id = '{}'", rig.inbox);
    assert_eq!(
        support::scalar_i64(&rig.db, &format!("SELECT count(*) AS n {run} AND report = 'message'")).await,
        1,
        "run.report; log:\n{log}"
    );
    let recent = format!(
        "FROM memory_file WHERE org_id = '{HOST_ORG}' AND agent_id = '{}' AND principal_id = '{}' AND path = '/messages/recent.md'",
        rig.agent, rig.principal
    );
    let lines = format!("SELECT count(*) AS n FROM (SELECT regexp_split_to_table(rtrim(content, E'\\n'), E'\\n') AS line {recent}) l WHERE line LIKE '- %'");
    assert_eq!(support::scalar_i64(&rig.db, &lines).await, 1, "recent.md has one line; log:\n{log}");
    assert!(!log.contains(&secret), "the secret must not reach the log");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outage_delays_delivery_loses_nothing_and_keeps_order() {
    const COUNT: usize = 5;
    let Some(mut rig) = start("an_outage_delays_delivery_loses_nothing_and_keeps_order", &script(COUNT), 503).await else {
        eprintln!("skipping the outbox e2e test: Docker unavailable");
        return;
    };
    let secret = rig.put_webhook().await;
    rig.ingest().await;

    // The outage: the head is tried again with back-off, and nothing is sent.
    wait_until!(rig, DELIVERY_BUDGET * 2, "three tries during the outage", rig.receiver.requests() >= 3);
    let ids = rig.message_ids().await;
    assert_eq!(ids.len(), COUNT, "the run queued every message");
    assert_eq!(rig.deliveries("sent").await, 0, "nothing is sent during the outage");
    assert_eq!(rig.deliveries("dead").await, 0, "a transient error kills nothing");
    let during = rig.receiver.received();
    assert!(during.iter().all(|r| event_id(r) == ids[0]), "only the head of the lane is tried during the outage");

    // The recovery.
    rig.receiver.set_status(200);
    wait_until!(rig, DELIVERY_BUDGET * 2, "every delivery is sent", rig.deliveries("sent").await == COUNT as i64);

    let log = rig.child.tail();
    let received = rig.receiver.received();
    for request in &received {
        assert_signed(request, &secret);
    }
    // The messages in the order of their first request: exactly the `seq` order.
    let mut first_seen: Vec<String> = Vec::new();
    for request in &received {
        let id = event_id(request);
        if !first_seen.contains(&id) {
            first_seen.push(id);
        }
    }
    assert_eq!(first_seen, ids, "every message arrives, in seq order; log:\n{log}");
    // Only the head saw the outage: every later message went out once.
    for id in &ids[1..] {
        assert_eq!(received.iter().filter(|r| &event_id(r) == id).count(), 1, "message {id} went out once");
    }
    let bodies: Vec<String> = ids
        .iter()
        .map(|id| body_text(received.iter().find(|r| &event_id(r) == id).expect("a request of each message")))
        .collect();
    let want: Vec<String> = (1..=COUNT).map(|n| format!("message {n}")).collect();
    assert_eq!(bodies, want, "the bodies in seq order are the call order");
    assert_eq!(rig.deliveries("dead").await, 0, "none is lost");
    assert!(!log.contains(&secret), "the secret must not reach the log");
}
