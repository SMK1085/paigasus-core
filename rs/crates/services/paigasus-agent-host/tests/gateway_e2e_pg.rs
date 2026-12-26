// SPDX-License-Identifier: Apache-2.0

//! The real binary on a fake gateway (spec G5, §7.6). The model `claude` comes from the live
//! catalog of a fake IAM (SMA-986). The first test fails when the catalog wiring in `main.rs` is
//! deleted: the host then does not serve the model `claude`, so the lease store does not take the
//! inbox and the event never gets to `done` (SMA-852 keeps the agents in the database). The second
//! test is the org check at boot: an agent of another org is logged, and the boot goes on. The
//! third test runs an `openai` agent with a tool call, on a gateway behind a path prefix
//! (SMA-996). One more test runs an agent on a model that supports only the Responses API,
//! with two tool turns (SMA-1033).

mod support;

use std::time::{Duration, Instant};

use paigasus_agent_host::adapters::helikon::BASH_TOOL_NAME;
use paigasus_agent_host::adapters::helikon::capabilities::KNOWN_TOOLS;
use paigasus_proto::paigasus::iam::v1::{self as pb, ModelApiSupport, ModelProvider};
use support::fake_gateway::{FakeGateway, RESPONSES_TEXT, RESPONSES_TOOL_CALL_1, RESPONSES_TOOL_CALL_2, Reply, TEXT_STREAM, encrypted_contents, input_labels, input_of};
use support::fake_iam::{FakeIam, HOST_ORG, serve_grpc};
use support::inbox::{insert_agent, insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use uuid::Uuid;

const READY_BUDGET: Duration = Duration::from_secs(90);
const DONE_BUDGET: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const KEY: &str = "sk-gw-e2e-0123456789abcdef";

/// Writes `agent-host.toml` into `dir`: the gateway on `addr` and one worker.
fn write_config(dir: &std::path::Path, addr: &str, key_file: &std::path::Path) {
    std::fs::write(
        dir.join("agent-host.toml"),
        format!(
            "[gateway]\nbase_url = \"http://{addr}\"\napi_key_file = \"{key}\"\nread_timeout_ms = 5000\n\n\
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
    let (org, inbox, agent, principal, event) = (HOST_ORG, Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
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
    let fake_iam = FakeIam::new("e2e-run-token", Uuid::new_v4());
    fake_iam.set_available_models(&[("claude", ModelProvider::Anthropic)]);
    let (iam, _iam_server) = serve_grpc(fake_iam).await;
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
    assert_eq!(requests[0].body["max_tokens"], 16000, "the max_tokens of the IAM model");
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

/// The Chat Completions fixtures of the agent host (SMA-996).
const CHAT_TEXT: &str = include_str!("fixtures/openai/chat_text.sse");
const CHAT_TOOL_CALL: &str = include_str!("fixtures/openai/chat_tool_call.sse");
/// The host tools that `GetAgentOptions` offers to a host with no sandbox: every known tool but
/// `Bash`, in the order of `KNOWN_TOOLS`. A new tool joins the list with no edit here.
fn offered_tools() -> Vec<&'static str> {
    KNOWN_TOOLS.iter().copied().filter(|tool| *tool != BASH_TOOL_NAME).collect()
}

/// An `openai` agent with one tool round, end to end (SMA-996). The gateway is behind a path
/// prefix, and the configured base URL ends in a slash.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_binary_runs_an_openai_agent_with_a_tool_call() {
    let Some((_node, url, db)) = migrated_postgres().await else {
        eprintln!("skipping the gateway e2e test: Docker unavailable");
        return;
    };
    let Some(stack) = support::permissions::PermissionsStack::start("the_real_binary_runs_an_openai_agent_with_a_tool_call", &db).await else {
        return;
    };
    let (org, inbox, agent, principal, event) = (HOST_ORG, Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let fake = FakeGateway::start_with_prefix("/ai", vec![Reply::Sse(CHAT_TOOL_CALL.to_owned()), Reply::Sse(CHAT_TEXT.to_owned())]).await;

    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway-key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    write_config(dir.path(), &format!("{}/ai/", fake.addr), &key_file);
    let config = dir.path().join("agent-host.toml");
    let text = std::fs::read_to_string(&config).expect("read agent-host.toml");
    std::fs::write(&config, format!("{text}\n{}", stack.toml(dir.path(), false))).expect("write agent-host.toml");

    let fake_iam = FakeIam::new("e2e-openai-token", Uuid::new_v4());
    fake_iam.set_available_models(&[("gpt-test", ModelProvider::Openai)]);
    let (iam, _iam_server) = serve_grpc(fake_iam).await;
    let env = [
        ("RUST_LOG", "paigasus_agent_host=info,warn".to_owned()),
        ("AGENT_HOST_WORKER__ENABLED", "true".to_owned()),
        ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
    ];
    let (mut child, port) = support::spawn_service_in(&url, Some(dir.path()), &env);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    insert_agent(&db, org, agent, "gpt-test", "Answer.", &offered_tools()).await;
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
    assert_eq!(
        support::scalar_i64(
            &db,
            &format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{inbox}' AND status = 'completed' AND final_output = 'Hello, nice to meet you!'")
        )
        .await,
        1,
        "one completed run with the text of the fixture; log:\n{log}"
    );

    let requests = fake.requests();
    assert_eq!(requests.len(), 2, "the tool call and the answer; log:\n{log}");
    for request in &requests {
        assert_eq!(request.path, "/ai/v1/chat/completions", "the route behind the prefix");
        assert_eq!(
            request.headers.get("authorization").and_then(|v| v.to_str().ok()),
            Some(format!("Bearer {KEY}").as_str()),
            "the key header"
        );
        let body = &request.body;
        assert_eq!(body["model"], "gpt-test", "the org model name: {body}");
        assert_ne!(body["store"], true, "{body}");
        assert_eq!(body["max_completion_tokens"], 16000, "{body}");
        assert!(body.get("max_tokens").is_none(), "{body}");
        let tools = body["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools.iter().map(|t| t["function"]["name"].as_str().expect("a tool name")).collect();
        assert_eq!(names, offered_tools(), "every offered tool is in the request");
        for tool in tools {
            assert_eq!(tool["function"]["strict"], true, "{tool}");
            assert_eq!(tool["function"]["parameters"]["additionalProperties"], false, "{tool}");
        }
    }
    let messages = requests[1].body["messages"].as_array().expect("messages");
    let result = messages.iter().find(|m| m["role"] == "tool" && m["tool_call_id"] == "call_01").expect("the tool message of call_01");
    assert!(result["content"].to_string().contains("File created successfully"), "the memory tool ran: {result}");
    assert!(!log.contains(KEY), "the key must not reach the log; log:\n{log}");
}

/// SMA-1033: an agent on a model that supports only the Responses API, with two tool turns, end
/// to end. Each request sends the earlier reasoning items back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_binary_runs_a_responses_agent_with_two_tool_turns() {
    let Some((_node, url, db)) = migrated_postgres().await else {
        eprintln!("skipping the gateway e2e test: Docker unavailable");
        return;
    };
    let Some(stack) = support::permissions::PermissionsStack::start("the_real_binary_runs_a_responses_agent_with_two_tool_turns", &db).await else {
        return;
    };
    let (org, inbox, agent, principal, event) = (HOST_ORG, Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let replies = [RESPONSES_TOOL_CALL_1, RESPONSES_TOOL_CALL_2, RESPONSES_TEXT].map(|text| Reply::Sse(text.to_owned())).to_vec();
    let fake = FakeGateway::start_with_prefix("/ai", replies).await;

    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway-key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    write_config(dir.path(), &format!("{}/ai/", fake.addr), &key_file);
    let config = dir.path().join("agent-host.toml");
    let text = std::fs::read_to_string(&config).expect("read agent-host.toml");
    std::fs::write(&config, format!("{text}\n{}", stack.toml(dir.path(), false))).expect("write agent-host.toml");

    let fake_iam = FakeIam::new("e2e-responses-token", Uuid::new_v4());
    fake_iam.set_available_model_rows(vec![pb::AvailableModel {
        name: "gpt-test".to_owned(),
        provider: ModelProvider::Openai as i32,
        max_output_tokens: 16_000,
        context_window_tokens: 200_000,
        api_support: ModelApiSupport::Responses as i32,
        ..Default::default()
    }]);
    let (iam, _iam_server) = serve_grpc(fake_iam).await;
    let env = [
        ("RUST_LOG", "paigasus_agent_host=info,warn".to_owned()),
        ("AGENT_HOST_WORKER__ENABLED", "true".to_owned()),
        ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
    ];
    let (mut child, port) = support::spawn_service_in(&url, Some(dir.path()), &env);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    insert_agent(&db, org, agent, "gpt-test", "Answer.", &offered_tools()).await;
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
    assert_eq!(
        support::scalar_i64(
            &db,
            &format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{inbox}' AND status = 'completed' AND final_output = 'Hello, nice to meet you!'")
        )
        .await,
        1,
        "one completed run with the text of the fixture; log:\n{log}"
    );

    let requests = fake.requests();
    assert_eq!(requests.len(), 3, "two tool calls and the answer; log:\n{log}");
    for request in &requests {
        assert_eq!(request.path, "/ai/v1/responses", "the route behind the prefix");
        assert_eq!(
            request.headers.get("authorization").and_then(|v| v.to_str().ok()),
            Some(format!("Bearer {KEY}").as_str()),
            "the key header"
        );
        let body = &request.body;
        assert_eq!(body["model"], "gpt-test", "the org model name: {body}");
        assert_eq!(body["store"], false, "{body}");
        assert_eq!(body["max_output_tokens"], 16000, "{body}");
        let tools = body["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().expect("a tool name")).collect();
        assert_eq!(names, offered_tools(), "every offered tool is in the request");
        for tool in tools {
            assert_eq!(tool["strict"], true, "{tool}");
            assert_eq!(tool["parameters"]["additionalProperties"], false, "{tool}");
        }
    }
    let (second, third) = (input_of(&requests[1]), input_of(&requests[2]));
    assert_eq!(encrypted_contents(second), ["enc-1"], "{}", requests[1].body);
    assert_eq!(encrypted_contents(third), ["enc-1", "enc-2"], "{}", requests[2].body);
    let labels = input_labels(third);
    let turns = ["reasoning:rs_1", "call:call_01", "output:call_01", "reasoning:rs_2", "call:call_02", "output:call_02"];
    assert_eq!(labels[labels.len() - turns.len()..], turns, "{}", requests[2].body);
    assert!(log.len() < 16 * 1024, "the log buffer is full, so the next checks do not see all lines");
    // A positive control: an empty log passes the two checks below. The host writes this line
    // before it can run the agent. A completed run writes no `info` line of its own.
    assert!(log.contains("the model catalog changed"), "a host line is not in the log; log:\n{log}");
    assert!(!log.contains("enc-"), "encrypted reasoning must not reach the log; log:\n{log}");
    assert!(!log.contains(KEY), "the key must not reach the log; log:\n{log}");
}

/// SMA-986 C13 at boot: an active agent of another org than the gateway key is logged as an
/// error, also on a served model name. The boot goes on, and the agent of the host org is not
/// logged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_of_another_org_is_logged_at_boot() {
    let Some((_node, url, db)) = migrated_postgres().await else {
        eprintln!("skipping the gateway org test: Docker unavailable");
        return;
    };
    let (own, foreign) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let foreign_org = Uuid::new_v4();
    insert_agent(&db, HOST_ORG, own, "claude", "Answer.", &[]).await;
    insert_agent(&db, foreign_org, foreign, "claude", "Answer.", &[]).await;
    let fake = FakeGateway::start(vec![Reply::Sse(TEXT_STREAM.to_owned())]).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let key_file = dir.path().join("gateway-key");
    std::fs::write(&key_file, KEY).expect("write the key file");
    write_config(dir.path(), &fake.addr.to_string(), &key_file);
    let config = dir.path().join("agent-host.toml");
    let text = std::fs::read_to_string(&config).expect("read agent-host.toml");
    std::fs::write(&config, format!("{text}\n[iam]\ngrpc_addr = \"http://127.0.0.1:1\"\ntls = {{ mode = \"loopback_insecure\" }}\n")).expect("write agent-host.toml");
    let fake_iam = FakeIam::new("e2e-org-token", Uuid::new_v4());
    fake_iam.set_available_models(&[("claude", ModelProvider::Anthropic)]);
    let (iam, _iam_server) = serve_grpc(fake_iam).await;
    let env = [("RUST_LOG", "paigasus_agent_host=info,warn".to_owned()), ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}"))];

    let (mut child, port) = support::spawn_service_in(&url, Some(dir.path()), &env);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    let foreign_prn = paigasus_agent_host_core::ids::AgentId::new(foreign_org, foreign).as_prn().canonical();
    let own_prn = paigasus_agent_host_core::ids::AgentId::new(HOST_ORG, own).as_prn().canonical();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !child.tail().contains("an active agent is in another org than the host key") {
        assert!(Instant::now() < deadline, "the log has no error line for the other org; log:\n{}", child.tail());
        tokio::time::sleep(POLL).await;
    }
    let log = child.tail();
    assert!(log.contains(&foreign_prn), "the error line names the agent of the other org; log:\n{log}");
    assert!(!log.contains(&own_prn), "the agent of the host org is not logged; log:\n{log}");
    assert!(!log.contains(KEY), "the key must not reach the log");
}
