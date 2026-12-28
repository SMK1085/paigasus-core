// SPDX-License-Identifier: Apache-2.0

//! SMA-1040: the official AG-UI TypeScript SDK (v1.0.5) as the agent and as the client, through the gateway
//! route `/agents/{label}/ag-ui`, in Docker. The form is that of `tests/mcp_interop.rs`.
//!
//! The gateway runs in this process on `0.0.0.0` with an ephemeral port. The agent runs in a
//! `node:22-bookworm-slim` container; its mapped port is on `127.0.0.1`, so the test org has the private
//! target `127.0.0.1/32`. The client runs in a second container and reaches the gateway through
//! `host.docker.internal`. Both containers run `npm ci --ignore-scripts` on a copy of
//! `tests/ag_ui_interop`, never on the host.

mod support;

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use support::agent_proxy::{AGENT_NAME, ORG, Setup, TestGateway, Who, agent_prn, route_to};
use support::model_iam::org_prn;
use testcontainers_modules::testcontainers::core::wait::ExitWaitStrategy;
use testcontainers_modules::testcontainers::core::{AccessMode, Host, IntoContainerPort, Mount, WaitFor};
use testcontainers_modules::testcontainers::{GenericImage, ImageExt};

const KEY: &str = "pgs_sk_interop";
const NODE_TAG: &str = "22-bookworm-slim";
/// Both containers copy the read-only mount, install the pinned SDK and run one script.
const SETUP: &str = "cp -r /src /app && cd /app && npm ci --ignore-scripts --no-audit --no-fund >&2";

/// The directory with `package.json`, the lockfile and the two scripts.
fn mount() -> Mount {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/ag_ui_interop");
    Mount::bind_mount(dir.to_str().expect("a UTF-8 path"), "/src").with_access_mode(AccessMode::ReadOnly)
}

#[tokio::test]
async fn an_agent_and_a_client_of_the_official_sdk_work_through_the_gateway() {
    let image = GenericImage::new("node", NODE_TAG)
        .with_entrypoint("sh")
        .with_exposed_port(3000.tcp())
        .with_wait_for(WaitFor::message_on_stdout("listening"))
        .with_mount(mount())
        .with_cmd(["-c", &format!("{SETUP} && exec node server.mjs")])
        .with_startup_timeout(Duration::from_secs(240));
    let Some(agent) = paigasus_test_docker::start_or_skip(image, "ag_ui_interop agent").await else {
        return;
    };
    let agent_port = agent.get_host_port_ipv4(3000.tcp()).await.expect("the agent port is mapped");

    let gateway = TestGateway::start(Setup::default()).await;
    gateway.host.serve(vec![route_to(ORG, "sdk", 1, &format!("http://{AGENT_NAME}:{agent_port}/"))]);
    gateway.iam.caller(KEY, Who::Key(10, "key-interop", org_prn(ORG)));
    gateway.iam.grant(10, &agent_prn(ORG, 1));
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.expect("bind 0.0.0.0");
    let port = listener.local_addr().expect("addr").port();
    let app = gateway.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });

    let command = format!("{SETUP} && node client.mjs http://host.docker.internal:{port}/agents/sdk/ag-ui {KEY}");
    let image = GenericImage::new("node", NODE_TAG)
        .with_entrypoint("sh")
        .with_wait_for(WaitFor::exit(ExitWaitStrategy::new().with_exit_code(0)))
        .with_mount(mount())
        .with_host("host.docker.internal", Host::HostGateway)
        .with_cmd(["-c", &command])
        .with_startup_timeout(Duration::from_secs(240));
    let Some(client) = paigasus_test_docker::start_or_skip(image, "ag_ui_interop client").await else {
        return;
    };
    let stdout = String::from_utf8(client.stdout_to_vec().await.expect("the client stdout reads")).expect("UTF-8");
    let line = stdout.lines().rev().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("no JSON line: {stdout}"));
    let out: Value = serde_json::from_str(line).expect("the client prints JSON");
    assert_eq!(out["ok"], true, "{out}");

    let events = out["events"].as_array().expect("the events");
    let kinds: Vec<&str> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    let one = ["RUN_STARTED", "TEXT_MESSAGE_START", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_CONTENT", "TEXT_MESSAGE_END", "RUN_FINISHED"];
    assert_eq!(kinds, [one, one].concat(), "{out}");
    assert!(events.iter().filter_map(|e| e.get("threadId")).all(|t| t == "client-thread"), "{out}");
    assert!(!line.contains("canary-raw"));

    // The client declares its version, and the agent gets the version of the gateway.
    // The agent got one thread id for the two runs, and it is not the id of the client.
    let answers: Vec<&str> = out["messages"]
        .as_array()
        .expect("the messages")
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(answers.len(), 2, "{out}");
    let (first, second) = (
        answers[0].strip_prefix("echo: one version: 1.0 thread: ").expect("the first answer"),
        answers[1].strip_prefix("echo: two version: 1.0 thread: ").expect("the second answer"),
    );
    assert_eq!(first, second);
    assert_ne!(first, "client-thread");
}
