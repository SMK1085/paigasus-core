// SPDX-License-Identifier: Apache-2.0

//! The real binary on a fake gateway (spec G5, §7.6). It fails when the `register()` call in
//! `main.rs` is deleted: the host then does not serve the model `claude`, so the lease store does
//! not take the inbox and the event never gets to `done` (SMA-852 keeps the agents in the
//! database). The second test is the one-organization rule (D3) at boot.

mod support;

use std::time::{Duration, Instant};

use support::fake_gateway::{FakeGateway, Reply, TEXT_STREAM};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use uuid::Uuid;

const READY_BUDGET: Duration = Duration::from_secs(90);
const DONE_BUDGET: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const KEY: &str = "sk-gw-e2e-0123456789abcdef";

/// Writes `agent-host.toml` into `dir`: the gateway on `addr`, the model `claude` and one worker.
fn write_config(dir: &std::path::Path, addr: &str, key_file: &std::path::Path) {
    std::fs::write(
        dir.join("agent-host.toml"),
        format!(
            "[gateway]\nbase_url = \"http://{addr}\"\napi_key_file = \"{key}\"\nread_timeout_ms = 5000\n\n\
             [[models]]\nname = \"claude\"\nprovider = \"anthropic\"\nmodel = \"claude-sonnet-5-5\"\nmax_output_tokens = 16000\ncontext_window_tokens = 200000\n\n\
             [worker]\nconcurrency = 1\npoll_interval_ms = 200\n",
            key = key_file.display(),
        ),
    )
    .expect("write agent-host.toml");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_binary_runs_an_agent_through_the_gateway() {
    let Some((_node, url, db)) = migrated_postgres().await else {
        eprintln!("skipping the gateway e2e test: Docker unavailable");
        return;
    };
    let Some(stack) = support::permissions::PermissionsStack::start("the_real_binary_runs_an_agent_through_the_gateway", &db).await else {
        return;
    };
    let (org, inbox, agent, principal, event) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let fake = FakeGateway::start(vec![Reply::Sse(TEXT_STREAM.to_owned())]).await;

    // The key file and the config file are in one temp dir, which is the working dir of the child.
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway-key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    write_config(dir.path(), &fake.addr.to_string(), &key_file);
    // The worker is on and needs `[permissions]` (SMA-793). The stack adds its sections to the config.
    let config = dir.path().join("agent-host.toml");
    let text = std::fs::read_to_string(&config).expect("read agent-host.toml");
    std::fs::write(&config, format!("{text}\n{}", stack.toml(dir.path(), false))).expect("write agent-host.toml");

    // The run-start check asks IAM about the inbox principal (SMA-793 spec §5.10). The fake answers
    // "an active member".
    let (iam, _iam_server) = support::fake_iam::serve_grpc(support::fake_iam::FakeIam::new("e2e-run-token", Uuid::new_v4())).await;
    let env = [
        ("RUST_LOG", "paigasus_agent_host=info,warn".to_owned()),
        ("AGENT_HOST_WORKER__ENABLED", "true".to_owned()),
        ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
    ];
    let (mut child, port) = support::spawn_service_in(&url, Some(dir.path()), &env);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    insert_agent(&db, org, agent, "claude", "Answer.", &[]).await;
    insert_inbox(&db, org, inbox, agent, principal).await;
    insert_pending_event(&db, inbox, event, 0).await;

    let done = format!("SELECT count(*) AS n FROM inbox_event WHERE id = '{event}' AND status = 'done'");
    let started = Instant::now();
    while support::scalar_i64(&db, &done).await != 1 {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            panic!("the service exited ({exit}) before the event was done; log:\n{}", child.tail());
        }
        assert!(started.elapsed() < DONE_BUDGET, "the event was not done within {DONE_BUDGET:?}; log:\n{}", child.tail());
        tokio::time::sleep(POLL).await;
    }

    let log = child.tail();
    let run = format!("FROM run WHERE inbox_id = '{inbox}'");
    assert_eq!(
        support::scalar_i64(&db, &format!("SELECT count(*) AS n {run} AND status = 'completed'")).await,
        1,
        "one completed run; log:\n{log}"
    );
    assert_eq!(
        support::scalar_i64(&db, &format!("SELECT count(*) AS n {run} AND final_output = 'Hello, it''s nice to meet you!'")).await,
        1,
        "the final output is the text of the fixture; log:\n{log}"
    );
    assert_eq!(support::scalar_i64(&db, &format!("SELECT input_tokens::bigint AS n {run}")).await, 19, "input tokens; log:\n{log}");
    assert_eq!(support::scalar_i64(&db, &format!("SELECT output_tokens::bigint AS n {run}")).await, 15, "output tokens; log:\n{log}");

    let requests = fake.requests();
    assert!(!requests.is_empty(), "the model sent a request; log:\n{log}");
    assert_eq!(requests[0].headers.get("x-api-key").and_then(|v| v.to_str().ok()), Some(KEY), "the key header");
    assert_eq!(requests[0].body["max_tokens"], 16000, "the max_tokens of the model entry");
    // The boot probe runs in a detached task. Wait for it, bounded, before the exact count.
    let probe_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while fake.models_requests().is_empty() && std::time::Instant::now() < probe_deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let probes = fake.models_requests();
    assert_eq!(probes.len(), 1, "the boot probe asked once for the models");
    assert!(probes[0].contains_key("anthropic-version"), "the probe carries anthropic-version");
    assert!(!log.contains(KEY), "the key must not reach the log; log:\n{log}");
}

/// D3 at boot: two active agents on the gateway model `claude` in two organizations stop the boot
/// after the migration. An agent of a third organization on another model does not count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_organizations_on_a_gateway_model_stop_the_boot() {
    let Some((_node, url, db)) = migrated_postgres().await else {
        eprintln!("skipping the gateway org test: Docker unavailable");
        return;
    };
    // The ids are in a fixed order, because the boot reads the agents ordered by id.
    let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (org_a, org_b) = (Uuid::new_v4(), Uuid::new_v4());
    insert_agent(&db, org_a, a, "claude", "Answer.", &[]).await;
    insert_agent(&db, org_b, b, "claude", "Answer.", &[]).await;
    insert_agent(&db, Uuid::new_v4(), Uuid::from_u128(3), "scripted", "Answer.", &[]).await;
    let fake = FakeGateway::start(vec![Reply::Sse(TEXT_STREAM.to_owned())]).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway-key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    write_config(dir.path(), &fake.addr.to_string(), &key_file);

    let (mut child, _port) = support::spawn_service_in(&url, Some(dir.path()), &[]);
    let started = Instant::now();
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        assert!(started.elapsed() < READY_BUDGET, "two organizations must stop the boot; log:\n{}", child.tail());
        tokio::time::sleep(POLL).await;
    };
    assert!(!exit.success(), "the boot must fail, got {exit}; log:\n{}", child.tail());
    let want = format!(
        "agents: the agents \"{}\" and \"{}\" use gateway models and belong to different organizations",
        paigasus_agent_host_core::ids::AgentId::new(org_a, a).as_prn().canonical(),
        paigasus_agent_host_core::ids::AgentId::new(org_b, b).as_prn().canonical(),
    );
    // The reader threads can lag the exit by a moment.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !child.tail().contains(&want) {
        assert!(Instant::now() < deadline, "the log does not hold {want:?}; log:\n{}", child.tail());
        tokio::time::sleep(POLL).await;
    }
    assert!(!child.tail().contains(KEY), "the key must not reach the log");
}
