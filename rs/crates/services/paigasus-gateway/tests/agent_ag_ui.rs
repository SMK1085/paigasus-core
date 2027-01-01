// SPDX-License-Identifier: Apache-2.0

//! SMA-1040: `GET /agents/{label}` and `POST /agents/{label}/ag-ui` (spec SMA-1038 part 1, sections 7.5, 8
//! and 16). The harness is in `support::agent_proxy`.

mod support;

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use bytes::Bytes;
use futures::StreamExt;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::iam::CallerCredential;
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::domain::agent_call::{AgentCallRecord, CallProtocol, CallReason, CredentialType, StreamEnd};
use paigasus_gateway::domain::agent_routes::EntryPath;
use paigasus_observability::names;
use paigasus_proto::paigasus::agents::v1 as pb;
use serde_json::{Value, json};
use support::agent_calls::Calls;
use support::agent_proxy::{AGENT_NAME, Names, ORG, OTHER_ORG, PLATFORM, ROOT, Seen, Setup, TestAgent, TestGateway, Who, agent_prn, principal, route_to, sealed_for, sealed_to, sse};
use support::limits::{Sent, limits, rules};
use support::model_iam::{OTHER_PUBLIC_KEY, org_prn};
use tower::ServiceExt;
use uuid::Uuid;

const RUN: &str = "/agents/bot/ag-ui";
const SECRET: &str = "canary-agent-secret-9e1f";

fn input(thread: &str) -> Value {
    json!({"threadId": thread, "runId": "client-run", "messages": [{"id": "m1", "role": "user", "content": "canary-content-77"}], "tools": [], "context": [], "state": {}})
}

fn request(method: &str, path: &str, token: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if !token.is_empty() {
        builder = builder.header("authorization", if token.contains(' ') { token.to_owned() } else { format!("Bearer {token}") });
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(body.into()).unwrap()
}

async fn send(gateway: &TestGateway, request: Request<Body>) -> Sent {
    let answer = gateway.app.clone().oneshot(request).await.unwrap();
    let (status, headers) = (answer.status(), answer.headers().clone());
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    Sent { status, headers, body }
}

async fn run(gateway: &TestGateway, token: &str, body: &Value) -> Sent {
    send(gateway, request("POST", RUN, token, &[("content-type", "application/json")], body.to_string())).await
}

#[track_caller]
fn refused(sent: &Sent, status: u16, code: &str) {
    assert_eq!((sent.status.as_u16(), sent.json()["error"]["code"].as_str()), (status, Some(code)), "{}", sent.text());
}

/// The events of a stream. A client does not read an event with no blank line after it.
fn events(text: &str) -> Vec<Value> {
    let text = text.replace("\r\n", "\n");
    assert!(text.is_empty() || text.ends_with("\n\n"), "{text}");
    text.split("\n\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .map(|e| serde_json::from_str(&e.replace("\ndata: ", "\n")).unwrap())
        .collect()
}

/// An agent that starts and finishes a run with the ids of its input.
fn echo(seen: &Seen) -> Response {
    let body = seen.json();
    let event = |kind: &str| format!("data: {}\n\n", json!({"type": kind, "threadId": body["threadId"], "runId": body["runId"]}));
    sse(event("RUN_STARTED") + &event("RUN_FINISHED"))
}

/// The line of the log for each ended run.
fn run_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.contains("agent run ended")).collect()
}

fn field<'a>(line: &'a str, name: &str) -> &'a str {
    let at = line.find(name).unwrap_or_else(|| panic!("{name} is not in {line}")) + name.len();
    line[at..].trim_start_matches(['"', ':', '=']).split(['"', ',', ' ', '}']).next().unwrap()
}

// ---- The call -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_run_goes_to_the_agent_and_its_events_come_back() {
    let agent = TestAgent::start(|seen| {
        let mut answer = echo(seen);
        for (name, value) in [("set-cookie", SECRET), ("x-agent-secret", SECRET), ("server", SECRET), ("cache-control", "public")] {
            answer.headers_mut().insert(name, value.parse().unwrap());
        }
        answer
    })
    .await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let mut body = input("client-thread");
    body["forwardedProps"] = json!({"x": 1});
    body["protocolVersion"] = json!("1.7");
    let headers = [
        ("content-type", "application/json"),
        ("paigasus-delegation", SECRET),
        ("cookie", SECRET),
        ("x-forwarded-for", "192.0.2.77"),
        ("traceparent", "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
        ("paigasus-org", "0190a100-0000-7000-8000-0000000000a1"),
        ("user-agent", "canary-client"),
        ("accept", "application/json"),
    ];
    let sent = send(&gateway, request("POST", RUN, "key-a", &headers, body.to_string())).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(sent.header("content-type"), "text/event-stream");
    assert_eq!(sent.header("cache-control"), "no-store");
    assert_eq!(sent.header("paigasus-agent-dropped-fields"), "forwardedProps");
    assert!(!format!("{:?}", sent.headers).contains(SECRET));
    let got = events(&sent.text());
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|e| e["threadId"] == "client-thread" && e["runId"] == "client-run"), "{got:?}");

    let seen = agent.seen();
    assert_eq!((seen.len(), seen[0].method.as_str(), seen[0].path.as_str()), (1, "POST", "/run"));
    let mut names: Vec<&str> = seen[0].headers.keys().map(|n| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["accept", "content-length", "content-type", "host", "user-agent"]);
    assert_eq!(seen[0].headers["accept"], "text/event-stream");
    assert_eq!(seen[0].headers["user-agent"], "paigasus-gateway");
    let at_agent = seen[0].json();
    assert_ne!(at_agent["threadId"], "client-thread");
    assert_eq!(at_agent["messages"], body["messages"]);
    assert!(at_agent.get("forwardedProps").is_none());
    assert_eq!(at_agent["protocolVersion"], "1.0");

    let asked = gateway.iam.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].principal, principal(10));
    assert_eq!((asked[0].resource.as_str(), asked[0].entry_path.as_str()), (agent_prn(ORG, 1).as_str(), "interactive"));
    assert_eq!(asked[0].credential, CallerCredential::ApiKey("key-a".to_owned()));
}

#[tokio::test]
async fn the_descriptor_shows_the_paths_of_the_gateway_and_no_address() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.host.serve(vec![route_to(ORG, "Support-Bot", 1, &agent.url())]);
    let sent = send(&gateway, request("GET", "/agents/support-bot", "key-a", &[], "")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(
        sent.json(),
        json!({"label": "Support-Bot", "description": "a test agent", "protocol": "ag-ui", "routes": {"ag-ui": "/agents/Support-Bot/ag-ui"}})
    );
    assert!(agent.seen().is_empty());
    assert_eq!(gateway.iam.asked()[0].entry_path, "interactive");
    let head = send(&gateway, request("HEAD", "/agents/support-bot", "key-a", &[], "")).await;
    assert_eq!(head.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn with_the_agents_off_the_paths_do_not_exist() {
    let app = support::limits::app(support::limits::ScopedIam::arc(&principal(1), &org_prn(ORG)), "http://127.0.0.1:1", None);
    for (method, path) in [("GET", "/agents/bot"), ("POST", RUN), ("GET", "/no-such-path")] {
        let answer = app.clone().oneshot(request(method, path, "key", &[], "")).await.unwrap();
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert!(axum::body::to_bytes(answer.into_body(), 100).await.unwrap().is_empty(), "{path}");
    }
}

// ---- The checks ---------------------------------------------------------------------------------

#[tokio::test]
async fn each_refusal_is_the_same_404_and_asks_iam_one_time() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let mut inbox_only = route_to(ORG, "inbox-only", 2, &agent.url());
    inbox_only.entry_paths = vec![pb::AgentEntryPath::Inbox as i32];
    let mut no_path = route_to(ORG, "no-path", 3, &agent.url());
    no_path.entry_paths.clear();
    let mut protocol = route_to(ORG, "other-protocol", 4, &agent.url());
    protocol.protocol = 99;
    let no_right = route_to(ORG, "no-right", 5, &agent.url());
    gateway.host.serve(vec![route_to(ORG, "bot", 1, &agent.url()), inbox_only, no_path, protocol, no_right]);
    for id in [2, 3, 4] {
        gateway.iam.grant(10, &agent_prn(ORG, id));
    }
    // This caller has the right on the whole org, so IAM permits the question about an unknown label too.
    gateway.iam.caller("key-org", Who::Key(11, "key-id-org", org_prn(ORG)));
    gateway.iam.grant(11, &org_prn(ORG));
    gateway.iam.caller("key-root", Who::Key(12, "key-id-root", ROOT.to_owned()));

    let mut answers = Vec::new();
    let mut count = 0;
    for (token, label) in [
        ("key-a", "unknown"),
        ("key-org", "unknown"),
        ("key-a", "inbox-only"),
        ("key-a", "no-path"),
        ("key-a", "other-protocol"),
        ("key-a", "no-right"),
        ("key-a", "%FF"),
    ] {
        for (method, path) in [("GET", format!("/agents/{label}")), ("POST", format!("/agents/{label}/ag-ui"))] {
            // The body is wrong. The answer must not say it: the body comes after the right.
            let sent = send(&gateway, request(method, &path, token, &[("content-type", "application/json")], "{not json")).await;
            refused(&sent, 404, "agent-not-found");
            count += 1;
            assert_eq!(gateway.iam.asked().len(), count, "{label}");
            answers.push((label, sent));
        }
    }
    // A key with no org has no agent, and there is no agent to ask about.
    let sent = send(&gateway, request("GET", "/agents/bot", "key-root", &[], "")).await;
    refused(&sent, 404, "agent-not-found");
    answers.push(("root", sent));

    let first = &answers[0].1;
    for (label, sent) in &answers {
        assert_eq!(sent.body, first.body, "{label}");
        let names = |s: &Sent| {
            s.headers
                .iter()
                .filter(|(n, _)| !["paigasus-request-id", "paigasus-correlation-id"].contains(&n.as_str()))
                .map(|(n, v)| (n.clone(), v.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(sent), names(first), "{label}");
    }
    assert!(agent.seen().is_empty());
    // The question about an unknown label has the form of a real one, and the same id each time.
    let unknown: Vec<_> = gateway.iam.asked().into_iter().take(4).map(|a| a.resource).collect();
    assert!(
        unknown[0].starts_with(&format!("prn:pgs:agents::{ORG}:agent/")) && unknown.iter().all(|r| *r == unknown[0]),
        "{unknown:?}"
    );
}

#[tokio::test]
async fn an_agent_of_a_different_org_is_unknown() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.iam.caller("key-other", Who::Key(20, "key-id-o", org_prn(OTHER_ORG)));
    gateway.iam.grant(20, &agent_prn(ORG, 1));
    gateway.host.serve(Vec::new());
    refused(&run(&gateway, "key-other", &input("t")).await, 404, "agent-not-found");
    assert_eq!(gateway.host.calls()[0].org_prn, org_prn(OTHER_ORG));
    assert!(gateway.iam.asked().iter().all(|a| a.resource.contains(&OTHER_ORG.to_string())));
    assert!(agent.seen().is_empty());
}

#[tokio::test]
async fn a_right_on_one_agent_does_not_open_a_second_one_and_a_right_on_the_org_opens_both() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.host.serve(vec![route_to(ORG, "a", 1, &agent.url()), route_to(ORG, "b", 2, &agent.url())]);
    gateway.iam.caller("key-org", Who::Key(11, "key-id-org", org_prn(ORG)));
    gateway.iam.grant(11, &org_prn(ORG));
    for (token, label, want) in [("key-a", "a", 200), ("key-a", "b", 404), ("key-org", "a", 200), ("key-org", "b", 200)] {
        let sent = send(&gateway, request("POST", &format!("/agents/{label}/ag-ui"), token, &[], input("t").to_string())).await;
        assert_eq!(sent.status.as_u16(), want, "{token} {label}");
    }
}

#[tokio::test]
async fn a_failure_of_iam_gives_the_same_503_with_and_without_the_agent() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    *gateway.iam.fail.lock().unwrap() = Some(tonic::Status::unavailable(SECRET));
    let known = send(&gateway, request("GET", "/agents/bot", "key-a", &[], "")).await;
    let unknown = send(&gateway, request("GET", "/agents/unknown", "key-a", &[], "")).await;
    assert_eq!(known.status, StatusCode::SERVICE_UNAVAILABLE, "{}", known.text());
    assert_eq!((known.status, &known.body), (unknown.status, &unknown.body));
    assert!(!known.text().contains(SECRET));
}

#[tokio::test]
async fn the_credential_is_necessary() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    for path in [RUN, "/agents/unknown/ag-ui"] {
        for token in ["", "nobody"] {
            let sent = send(&gateway, request("POST", path, token, &[], "")).await;
            assert_eq!(sent.status, StatusCode::UNAUTHORIZED, "{}", sent.text());
        }
    }
    assert!(gateway.iam.asked().is_empty() && gateway.host.calls().is_empty());
}

/// A person whose only grant is on one agent: the gateway finds the org in the PRN of the agent.
#[tokio::test]
async fn a_person_with_a_grant_on_one_agent_needs_no_org_header() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.iam.caller("jwt", Who::User(30, vec![agent_prn(ORG, 1)]));
    gateway.iam.grant(30, &agent_prn(ORG, 1));
    let sent = run(&gateway, "jwt", &input("t")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(gateway.iam.asked().len(), 1);
    assert_eq!(gateway.iam.asked()[0].credential, CallerCredential::Bearer("jwt".to_owned()));

    // Grants in two orgs need the header.
    gateway.iam.caller("jwt-2", Who::User(30, vec![agent_prn(ORG, 1), agent_prn(OTHER_ORG, 1)]));
    refused(&run(&gateway, "jwt-2", &input("t")).await, 400, "org-required");
    let sent = send(&gateway, request("POST", RUN, "jwt-2", &[("paigasus-org", &ORG.to_string())], input("t").to_string())).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
}

/// The route cache keeps an entry for each org that it is asked for. A person can name each org.
#[tokio::test]
async fn an_org_with_no_relation_to_the_caller_does_not_reach_the_route_cache() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.iam.caller("stranger", Who::User(40, Vec::new()));
    let own_404 = send(&gateway, request("GET", "/agents/unknown", "key-a", &[], "")).await;
    let loads = gateway.host.calls().len();
    for org in [ORG, OTHER_ORG, Uuid::from_u128(77)] {
        let sent = send(&gateway, request("GET", "/agents/bot", "stranger", &[("paigasus-org", &org.to_string())], "")).await;
        refused(&sent, 404, "agent-not-found");
        assert_eq!(sent.body, own_404.body);
    }
    assert_eq!(gateway.host.calls().len(), loads);
    // A role at Root that cannot call an agent is no relation to an org.
    gateway.iam.caller("reader", Who::Role(43, ROOT, "tool_policy_reader"));
    let sent = send(&gateway, request("GET", "/agents/bot", "reader", &[("paigasus-org", &Uuid::from_u128(78).to_string())], "")).await;
    refused(&sent, 404, "agent-not-found");
    assert_eq!(gateway.host.calls().len(), loads);
    // The role `platform_admin` at Root, and a right that only a policy of the operator gives.
    gateway.iam.caller("admin", Who::User(41, vec![ROOT.to_owned()]));
    gateway.iam.caller("by-policy", Who::User(42, Vec::new()));
    for (token, id, questions) in [("admin", 41, 1), ("by-policy", 42, 2)] {
        gateway.iam.grant(id, ROOT);
        let asked = gateway.iam.asked().len();
        let sent = send(&gateway, request("POST", RUN, token, &[("paigasus-org", &ORG.to_string())], input("t").to_string())).await;
        assert_eq!(sent.status, StatusCode::OK, "{token}: {}", sent.text());
        assert_eq!(gateway.iam.asked().len(), asked + questions, "{token}");
    }
}

#[tokio::test]
async fn a_dpop_caller_works_and_a_refusal_has_the_challenge() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup { dpop: true, ..Setup::default() }, &agent).await;
    gateway.iam.caller("jwt", Who::User(30, vec![org_prn(ORG)]));
    gateway.iam.grant(30, &org_prn(ORG));
    let call = |token: &'static str| request("POST", RUN, token, &[("dpop", "the-proof")], input("t").to_string());
    let sent = send(&gateway, call("DPoP jwt")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let want = CallerCredential::Dpop {
        token: "jwt".to_owned(),
        proof: "the-proof".to_owned(),
    };
    assert_eq!(gateway.iam.asked()[0].credential, want);
    assert!(agent.seen()[0].headers.get("dpop").is_none());
    let sent = send(&gateway, call("DPoP nobody")).await;
    assert_eq!(sent.status, StatusCode::UNAUTHORIZED);
    assert!(sent.headers.contains_key("www-authenticate"));
    // A grant at Root is visible in the introspection, so one question is sufficient.
    gateway.iam.caller("admin", Who::User(41, vec![ROOT.to_owned()]));
    gateway.iam.grant(41, ROOT);
    let headers = [("dpop", "the-proof"), ("paigasus-org", "0190a100-0000-7000-8000-0000000000a1")];
    let sent = send(&gateway, request("POST", RUN, "DPoP admin", &headers, input("t").to_string())).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    // The later question refuses the credential.
    *gateway.iam.fail.lock().unwrap() = Some(tonic::Status::unauthenticated("old proof"));
    let sent = send(&gateway, call("DPoP jwt")).await;
    assert_eq!(sent.status, StatusCode::UNAUTHORIZED, "{}", sent.text());
    assert_eq!(sent.headers.get_all("www-authenticate").iter().count(), 1);
}

#[tokio::test]
async fn the_request_rate_comes_before_the_lookup_and_a_stranger_does_not_use_the_rate_of_the_org() {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        limits: Some(limits(rules(Some(3), Some(4), None), Arc::new(MemoryLimitStore::new()))),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    // A person with no relation to the org names it in the header. IAM refuses each call.
    gateway.iam.caller("stranger", Who::User(40, Vec::new()));
    for want in [404, 404, 404, 429] {
        let sent = send(&gateway, request("GET", "/agents/bot", "stranger", &[("paigasus-org", &ORG.to_string())], "")).await;
        assert_eq!(sent.status.as_u16(), want, "{}", sent.text());
    }
    // The org still has its 4 requests: 3 of this key and 1 of a second one.
    let asked = gateway.iam.asked().len();
    for want in [200, 200, 200, 429] {
        assert_eq!(run(&gateway, "key-a", &input("t")).await.status.as_u16(), want);
    }
    assert_eq!(gateway.iam.asked().len(), asked + 3, "the refused call asks nothing");
    gateway.iam.caller("key-b", Who::Key(11, "key-id-b", org_prn(ORG)));
    gateway.iam.grant(11, &org_prn(ORG));
    for want in [200, 429] {
        assert_eq!(run(&gateway, "key-b", &input("t")).await.status.as_u16(), want);
    }
}

// ---- The start (section 7.5) ----------------------------------------------------------------------

/// T1, the HTTP part: the agent host is down, and then it answers.
#[tokio::test]
async fn t1_the_route_gives_503_while_the_agent_host_is_down() {
    let agent = TestAgent::start(echo).await;
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let setup = Setup {
        host: Some(format!("http://localhost:{}", closed.port())),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    refused(&run(&gateway, "key-a", &input("t")).await, 503, "agent-registry-unavailable");
    refused(&send(&gateway, request("GET", "/agents/unknown", "key-a", &[], "")).await, 503, "agent-registry-unavailable");
    let host = support::agent_host::FakeAgentHost::start_at(closed).await;
    host.serve(vec![route_to(ORG, "bot", 1, &agent.url())]);
    tokio::time::timeout(Duration::from_secs(30), async {
        while run(&gateway, "key-a", &input("t")).await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the route works with no restart");
}

/// T2, the HTTP part. The name of the agent host is also a refused address, and the gateway does not know
/// it yet. So it makes no call to an agent. The same rule holds for a name in `denied_targets`.
#[tokio::test]
async fn t2_the_route_gives_503_until_each_refused_name_resolves() {
    for name in ["localhost", "vault.example.test"] {
        let agent = TestAgent::start(echo).await;
        let names = Names::new();
        names.set("vault.example.test", PLATFORM);
        names.remove(name);
        let setup = Setup {
            agents: "denied_targets = [\"vault.example.test\"]".to_owned(),
            ready: false,
            ..Setup::default()
        };
        let gateway = TestGateway::start_with(setup, Arc::clone(&names)).await;
        gateway.host.serve(vec![route_to(ORG, "bot", 1, &agent.url())]);
        gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
        gateway.iam.grant(10, &agent_prn(ORG, 1));
        tokio::time::sleep(Duration::from_millis(300)).await;
        refused(&run(&gateway, "key-a", &input("t")).await, 503, "agent-registry-unavailable");
        assert!(agent.seen().is_empty());
        names.set(name, PLATFORM);
        gateway.wait_ready().await;
        assert_eq!(run(&gateway, "key-a", &input("t")).await.status, StatusCode::OK, "{name}");
    }
}

// ---- The thread and the run ------------------------------------------------------------------------

#[tokio::test]
async fn the_thread_of_the_agent_depends_on_the_principal_and_not_on_the_key() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.iam.caller("key-a2", Who::Key(10, "key-id-a2", org_prn(ORG)));
    gateway.iam.caller("key-b", Who::Key(11, "key-id-b", org_prn(ORG)));
    gateway.iam.grant(11, &agent_prn(ORG, 1));
    for token in ["key-a", "key-a2", "key-b"] {
        assert_eq!(run(&gateway, token, &input("the-thread")).await.status, StatusCode::OK);
    }
    let ids: Vec<Value> = agent.seen().iter().map(|s| s.json()["threadId"].clone()).collect();
    assert_eq!(ids[0], ids[1], "two keys of one service account");
    assert_ne!(ids[0], ids[2], "two principals");
    assert!(ids.iter().all(|id| Uuid::parse_str(id.as_str().unwrap()).is_ok()));
}

#[tokio::test]
async fn each_run_has_its_own_id_in_the_log_and_the_log_has_no_content() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        calls: Calls::Tracing,
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let mut body = input("canary-thread-41");
    body["canaryKey"] = json!("canary-value");
    for _ in 0..2 {
        assert_eq!(run(&gateway, "key-a", &body).await.status, StatusCode::OK);
    }
    let text = logs.text();
    let lines = run_lines(&text);
    assert_eq!(lines.len(), 2, "{text}");
    assert_ne!(field(lines[0], "agent_run_id"), field(lines[1], "agent_run_id"));
    for line in &lines {
        Uuid::parse_str(field(line, "agent_run_id")).expect("a UUID");
        assert_eq!(field(line, "outcome"), "completed");
        for want in ["bot", "key-id-a", &principal(10), &ORG.to_string(), "canaryKey"] {
            assert!(line.contains(want), "{want}: {line}");
        }
    }
    // The record line holds the run id of the client (SMA-1044, decision O7). No other line holds it.
    let is_record = |line: &str| line.contains("agent call record");
    let records: Vec<&str> = text.lines().filter(|l| is_record(l)).collect();
    assert_eq!(records.len(), 2, "{text}");
    assert!(records.iter().all(|l| l.contains("client-run")), "{records:?}");
    // The lines of this crate only: at TRACE, the HTTP crates and the fakes log their own data.
    for line in text.lines().filter(|l| l.contains("paigasus_gateway")) {
        for bad in ["canary-content-77", "canary-value", "canary-thread-41", AGENT_NAME, "Bearer key-a", "127.0.0.1"] {
            assert!(!line.contains(bad), "{bad}: {line}");
        }
        assert!(is_record(line) || !line.contains("client-run"), "{line}");
    }
}

// ---- The record of a call (SMA-1044) ----------------------------------------------------------------

/// The one record of the gateway.
#[track_caller]
fn one_record(gateway: &TestGateway) -> AgentCallRecord {
    let mut records = gateway.calls.records();
    assert_eq!(records.len(), 1, "{records:?}");
    records.remove(0)
}

/// The `fields` of each JSON line with the text `message`.
fn json_fields(text: &str, message: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("a JSON line")["fields"].take())
        .filter(|fields| fields["message"] == message)
        .collect()
}

#[tokio::test]
async fn a_completed_run_gives_one_record_with_each_field() {
    let agent = TestAgent::start(|seen| {
        let raw = format!("data: {}\n\n", json!({"type": "RAW", "event": 1}));
        let run = ["RUN_STARTED", "RUN_FINISHED"].map(|kind| format!("data: {}\n\n", json!({"type": kind, "runId": seen.json()["runId"]})));
        sse(raw + &run.concat())
    })
    .await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let route = pb::AgentRoute {
        route_generation: 42,
        ..route_to(ORG, "Bot", 1, &agent.url())
    };
    gateway.host.serve(vec![route]);
    let mut body = input("client-thread");
    body["forwardedProps"] = json!({"x": 1});
    let body = body.to_string();
    let sent = send(&gateway, request("POST", RUN, "key-a", &[("content-type", "application/json")], body.clone())).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());

    let r = one_record(&gateway);
    assert_eq!(r.call_id.get_version_num(), 7);
    assert!(r.started_at <= r.ended_at);
    assert_eq!((r.org_id, r.claimed_org_id), (Some(ORG), None));
    assert_eq!((r.principal_prn.as_str(), r.scope_prn.as_str()), (principal(10).as_str(), org_prn(ORG).as_str()));
    assert_eq!((r.credential_type, r.api_key_id.as_deref()), (CredentialType::ApiKey, Some("key-id-a")));
    assert_eq!((r.agent_id, r.label.as_str(), r.route_generation), (Some(Uuid::from_u128(1)), "Bot", Some(42)));
    assert_eq!((r.protocol, r.entry_path, r.operation), (CallProtocol::AgUi, EntryPath::Interactive, "run"));
    assert!(r.agent_run_id.is_some());
    assert_eq!((r.resume, r.approval_id), (false, None));
    assert_eq!((r.dropped_fields, r.dropped_fields_omitted), (vec!["forwardedProps".to_owned()], 0));
    assert_eq!((r.status, r.reason, r.stream, r.stream_end), (200, None, true, Some(StreamEnd::Completed)));
    assert!(r.first_byte_ms.is_some_and(|ms| ms <= r.duration_ms), "{:?} {}", r.first_byte_ms, r.duration_ms);
    assert_eq!((r.request_bytes, r.response_bytes), (Some(body.len() as u64), sent.body.len() as u64));
    assert_eq!((r.events, r.dropped_events), (2, 1));
    assert_eq!(r.client_run_id, "client-run");
    assert_eq!(json!(r.bound_thread_id), agent.seen()[0].json()["threadId"]);
    assert_eq!(r.request_id.map(|id| id.to_string()).as_deref(), Some(sent.header("paigasus-request-id")));
    assert_eq!(r.correlation_id.map(|id| id.to_string()).as_deref(), Some(sent.header("paigasus-correlation-id")));
    assert_eq!((r.instance_id.get_version_num(), r.sequence), (7, 1));
}

#[tokio::test]
async fn the_line_agent_call_started_has_exactly_these_fields() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (logs, _guard) = paigasus_logging::test_support::capture_json("info", None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{AGENT_NAME}:{}/run", listener.local_addr().unwrap().port());
    let gateway = gateway_with(Setup::default(), vec![route_to(ORG, "bot", 1, &url)]).await;
    let answer = tokio::spawn(gateway.app.clone().oneshot(call("bot", &input("t"))));
    let (mut agent, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("a call").unwrap();
    assert!(agent.read(&mut [0; 1024]).await.unwrap() > 0);

    // The agent has the request and gave no answer.
    let lines = json_fields(&logs.text(), "agent call started");
    assert!(!answer.is_finished() && gateway.calls.records().is_empty());
    agent.write_all(b"HTTP/1.1 500 Error\r\ncontent-length: 0\r\n\r\n").await.unwrap();
    assert_eq!(answer.await.unwrap().unwrap().status(), StatusCode::BAD_GATEWAY);
    let r = one_record(&gateway);
    let want = json!({
        "message": "agent call started",
        "agent_run_id": r.agent_run_id,
        "call_id": r.call_id,
        "request_id": r.request_id,
        "correlation_id": r.correlation_id,
        "org": ORG,
        "principal": principal(10),
        "agent": "bot",
        "agent_id": Uuid::from_u128(1),
    });
    assert_eq!(lines, [want]);
    assert!(r.request_id.is_some() && r.correlation_id.is_some() && r.agent_run_id.is_some());
}

/// The line of a run that ended, and the three places of the line of a refusal. The descriptor route gives no
/// record, so its line has no `call_id`.
#[tokio::test]
async fn the_two_old_lines_have_the_call_id() {
    let (logs, _guard) = paigasus_logging::test_support::capture_json("info", None);
    let (agent, _dropped) = holding(text_event("first")).await;
    let setup = Setup {
        agents: "max_streams_per_principal = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = gateway_with(setup, vec![route_to(ORG, "bot", 1, &agent.url())]).await;
    gateway.iam.caller("stranger", Who::User(40, Vec::new()));
    let named = ("paigasus-org", ORG.to_string());
    for path in ["/agents/bot", "/agents/bot/ag-ui"] {
        let method = if path.ends_with("ag-ui") { "POST" } else { "GET" };
        refused(&send(&gateway, request(method, path, "stranger", &[(named.0, &named.1)], "")).await, 404, "agent-not-found");
    }
    refused(&send(&gateway, call("unknown", &input("t"))).await, 404, "agent-not-found");
    let open = gateway.app.clone().oneshot(call("bot", &input("t"))).await.unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    refused(&send(&gateway, call("bot", &input("t"))).await, 429, "rate-limited");
    drop(open);
    tokio::time::timeout(Duration::from_secs(5), async {
        while gateway.calls.records().len() < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the record of the open stream");

    let records = gateway.calls.records();
    let reasons: Vec<_> = records.iter().map(|r| r.reason).collect();
    assert_eq!(reasons, [Some(CallReason::OrgRefused), Some(CallReason::NoRoute), Some(CallReason::StreamCap), None]);
    let text = logs.text();
    let refusals: Vec<Value> = json_fields(&text, "agent call refused").iter().map(|f| json!([f["reason"], f["call_id"]])).collect();
    let want = [
        json!(["org", null]),
        json!(["org", records[0].call_id]),
        json!(["no_route", records[1].call_id]),
        json!(["stream_cap", records[2].call_id]),
    ];
    assert_eq!(refusals, want);
    let ended = json_fields(&text, "agent run ended");
    assert_eq!(ended.len(), 1, "{text}");
    assert_eq!((&ended[0]["call_id"], &ended[0]["agent_run_id"]), (&json!(records[3].call_id), &json!(records[3].agent_run_id)));
}

/// A failure of the run step with no reason would say that the client closed. The refusal of the stream cap is in
/// [`the_two_old_lines_have_the_call_id`].
#[tokio::test]
async fn each_failure_of_the_run_step_has_its_reason() {
    let status = |status: u16| move |_: &Seen| Response::builder().status(status).body(Body::empty()).unwrap();
    let (denies, fails, moves) = (TestAgent::start(status(401)).await, TestAgent::start(status(500)).await, TestAgent::start(status(302)).await);
    let (json, good) = (TestAgent::start(|_| Response::new(Body::from("{}"))).await, TestAgent::start(echo).await);
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = |port: u16| format!("http://{AGENT_NAME}:{port}/run");
    let mut sealed = sealed_route("sealed", 1, &good.url());
    sealed.sealed_credential.as_mut().unwrap().generation += 1;
    let routes = vec![
        sealed,
        route_to(ORG, "address", 2, "http://localhost:9/run"),
        route_to(ORG, "connect", 3, &at(1)),
        route_to(ORG, "timeout", 4, &at(silent.local_addr().unwrap().port())),
        route_to(ORG, "redirect", 5, &moves.url()),
        route_to(ORG, "status", 6, &fails.url()),
        route_to(ORG, "denied", 7, &denies.url()),
        route_to(ORG, "json", 8, &json.url()),
        route_to(ORG, "good", 9, &good.url()),
    ];
    let setup = Setup {
        agents: "first_byte_timeout_ms = 300".to_owned(),
        ..Setup::default()
    };
    let gateway = gateway_with(setup, routes).await;
    for (label, want) in [
        ("sealed", CallReason::CredentialUnavailable),
        ("address", CallReason::AddressRefused),
        ("connect", CallReason::Connect),
        ("timeout", CallReason::Timeout),
        ("redirect", CallReason::Redirect),
        ("status", CallReason::UpstreamStatus),
        ("denied", CallReason::CredentialRefused),
        ("json", CallReason::NotSse),
    ] {
        let sent = send(&gateway, call(label, &input("t"))).await;
        let r = gateway.calls.records().pop().expect("a record");
        assert_eq!((r.label.as_str(), r.reason, r.status, sent.status.as_u16()), (label, Some(want), 502, 502));
        assert!(r.agent_run_id.is_some(), "{label}");
        // The credential opens before the gateway binds the thread.
        assert_eq!(r.bound_thread_id.is_empty(), label == "sealed", "{label}");
    }
    // IAM gives a principal that is no PRN.
    gateway.iam.caller("odd", Who::Principal("not-a-prn"));
    gateway.iam.grants.lock().unwrap().push(("not-a-prn".to_owned(), org_prn(ORG)));
    let sent = send(&gateway, request("POST", "/agents/good/ag-ui", "odd", &[], input("t").to_string())).await;
    assert_eq!(sent.status, StatusCode::INTERNAL_SERVER_ERROR, "{}", sent.text());
    let records = gateway.calls.records();
    let last = records.last().expect("a record");
    assert_eq!((last.reason, last.status, last.agent_run_id), (Some(CallReason::Internal), 500, None));
    assert_eq!(records.len(), 9);
}

// ---- The input ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_body_that_breaks_a_rule_gives_400_and_no_call() {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        agents: "max_request_bytes = 2000".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let with = |key: &str, value: Value| {
        let mut body = input("t");
        body[key] = value;
        body.to_string()
    };
    let open_call = json!([{"id": "m", "role": "assistant", "toolCalls": [{"id": "call-7", "type": "function", "function": {"name": "f", "arguments": "{}"}}]}]);
    for (body, want) in [
        ("{not json".to_owned(), "not valid JSON"),
        (r#"{"threadId":"a","threadId":"b","runId":"r","messages":[]}"#.to_owned(), "duplicate key"),
        (with("resume", json!([{"interruptId": "i", "status": "resolved"}])), "`resume`"),
        (with("messages", open_call), "`call-7`"),
        (with("messages", json!([{"id": "m", "role": "system", "content": "x"}])), "`system`"),
        (with("protocolVersion", json!("2.0")), "`protocolVersion`"),
        (with("state", json!("x".repeat(3000))), "larger than 2000 bytes"),
    ] {
        let sent = send(&gateway, request("POST", RUN, "key-a", &[("content-type", "application/json")], body)).await;
        refused(&sent, 400, "agent-input-refused");
        assert!(sent.text().contains(want), "{want}: {}", sent.text());
    }
    // `resume` is refused for a person too, also when the list is empty (spec section 8.5).
    gateway.iam.caller("person", Who::User(20, vec![agent_prn(ORG, 1)]));
    gateway.iam.grant(20, &agent_prn(ORG, 1));
    for token in ["key-a", "person"] {
        for resume in [json!([]), json!({}), json!("yes"), json!([{"interruptId": "i", "status": "resolved", "payload": true}])] {
            let sent = run(&gateway, token, &{
                let mut body = input("t");
                body["resume"] = resume.clone();
                body
            })
            .await;
            refused(&sent, 400, "agent-input-refused");
            assert!(sent.text().contains("`resume`"), "{token} {resume}: {}", sent.text());
        }
    }
    // A body with no `content-length`: the limit is on the bytes that arrive.
    let read = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&read);
    let endless = futures::stream::repeat_with(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Ok::<_, Infallible>(Bytes::from_static(&[b' '; 500]))
    });
    let sent = send(&gateway, request("POST", RUN, "key-a", &[], Body::from_stream(endless))).await;
    refused(&sent, 400, "agent-input-refused");
    assert!(read.load(Ordering::SeqCst) < 10);
    assert!(agent.seen().is_empty());
}

// ---- The address (section 8.6) --------------------------------------------------------------------

/// Run one time with the URL and return the outcome of the log line.
async fn outcome(gateway: &TestGateway, url: &str) -> String {
    gateway.host.serve(vec![route_to(ORG, "bot", 1, url)]);
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let sent = run(gateway, "key-a", &input("t")).await;
    if sent.status == StatusCode::OK {
        return "ok".to_owned();
    }
    refused(&sent, 502, "agent-unavailable");
    for address in ["192.0.2", "127.0.0.1", "10.20", "example.test"] {
        assert!(!sent.text().contains(address), "{}", sent.text());
    }
    let text = logs.text();
    field(run_lines(&text)[0], "outcome").to_owned()
}

#[tokio::test]
async fn the_gateway_calls_only_a_permitted_address() {
    let agent = TestAgent::start(echo).await;
    let port = agent.addr.port();
    let loopback = || vec!["127.0.0.1/32"];
    for (denied, private, url, want) in [
        ("", loopback(), agent.url(), "ok"),
        ("", loopback(), format!("http://127.0.0.1:{port}/run"), "ok"),
        // A private address with no private target, and plain HTTP to a global address.
        ("", vec![], agent.url(), "address"),
        ("", vec![], format!("https://127.0.0.1:{port}/run"), "address"),
        ("", loopback(), "http://global.example.test/run".to_owned(), "address"),
        // `denied_targets`: an address, a range and a name.
        ("denied_targets = [\"127.0.0.1\"]", loopback(), agent.url(), "address"),
        ("denied_targets = [\"127.0.0.0/8\"]", loopback(), format!("http://127.0.0.1:{port}/run"), "address"),
        ("denied_targets = [\"agent.example.test\"]", loopback(), format!("http://127.0.0.1:{port}/run"), "address"),
        // A forwarder on loopback hides the real address of the agent host. The operator names it.
        ("denied_targets = [\"10.20.0.5\"]", vec!["10.20.0.0/16"], "http://10.20.0.5:9096/run".to_owned(), "address"),
        ("denied_targets = [\"10.20.0.5\"]", vec!["10.20.0.0/16"], "http://hidden.example.test:9096/run".to_owned(), "address"),
    ] {
        let setup = Setup {
            agents: denied.to_owned(),
            private: private.clone(),
            ..Setup::default()
        };
        let names = Names::new();
        names.set("global.example.test", "198.18.0.1");
        names.set("hidden.example.test", "10.20.0.5");
        let gateway = TestGateway::start_with(setup, names).await;
        gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
        gateway.iam.grant(10, &org_prn(ORG));
        let calls = agent.seen().len();
        assert_eq!(outcome(&gateway, &url).await, want, "{denied} {private:?} {url}");
        assert_eq!(agent.seen().len(), calls + usize::from(want == "ok"));
    }
}

/// The platform services have a private address here, and the private target holds it.
#[tokio::test]
async fn a_private_target_does_not_open_a_platform_service() {
    for url in ["http://localhost:9096/run", "http://10.20.0.9:9096/run", "http://alias.example.test/run"] {
        let names = Names::new();
        for name in ["localhost", "api.example.test", "alias.example.test"] {
            names.set(name, "10.20.0.9");
        }
        let setup = Setup {
            private: vec!["10.20.0.0/16"],
            ..Setup::default()
        };
        let gateway = TestGateway::start_with(setup, names).await;
        gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
        gateway.iam.grant(10, &org_prn(ORG));
        assert_eq!(outcome(&gateway, url).await, "address", "{url}");
        // The list of the MCP and model clients holds the agent host too (the finding of SMA-1063).
        gateway.runtime.host_denied.wait_ready().await;
        assert!(gateway.runtime.host_denied.denies("10.20.0.9".parse().unwrap()));
        assert!(!gateway.runtime.host_denied.denies("10.20.0.8".parse().unwrap()));
    }
}

/// A private target is for one org.
#[tokio::test]
async fn a_private_target_of_one_org_does_not_open_the_address_for_a_different_org() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::start(Setup::default()).await;
    gateway.host.serve(vec![route_to(OTHER_ORG, "bot", 1, &agent.url())]);
    gateway.iam.caller("key-o", Who::Key(20, "key-id-o", org_prn(OTHER_ORG)));
    gateway.iam.grant(20, &org_prn(OTHER_ORG));
    refused(&run(&gateway, "key-o", &input("t")).await, 502, "agent-unavailable");
    assert!(agent.seen().is_empty());
}

/// The name changes its address between two calls. Each call checks the address of its own connection.
#[tokio::test]
async fn the_address_check_runs_for_each_call() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    assert_eq!(run(&gateway, "key-a", &input("t")).await.status, StatusCode::OK);
    gateway.names.set(AGENT_NAME, PLATFORM);
    refused(&run(&gateway, "key-a", &input("t")).await, 502, "agent-unavailable");
    assert_eq!(agent.seen().len(), 1);
}

#[tokio::test]
async fn the_start_warns_when_a_forwarder_can_hide_a_platform_service() {
    const WARNING: &str = "agents.denied_targets is empty";
    for (address, denied, private, want) in [
        ("127.0.0.1", "", vec!["127.0.0.1/32"], true),
        ("127.0.0.1", "denied_targets = [\"10.20.0.5\"]", vec!["127.0.0.1/32"], false),
        ("127.0.0.1", "", vec![], false),
        (PLATFORM, "", vec!["127.0.0.1/32"], false),
    ] {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let names = Names::new();
        names.set("localhost", address);
        let setup = Setup {
            agents: denied.to_owned(),
            private: private.clone(),
            ..Setup::default()
        };
        let _gateway = TestGateway::start_with(setup, names).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(logs.text().contains(WARNING), want, "{address} {denied} {private:?}: {}", logs.text());
    }
}

/// `reqwest` makes a second `Authorization` header of the user info in a URL.
#[tokio::test]
async fn a_url_with_user_info_gets_no_call() {
    let agent = TestAgent::start(echo).await;
    for user_info in ["canary-user:canary-password", "canary-user", ":canary-password"] {
        let url = agent.url().replacen("http://", &format!("http://{user_info}@"), 1);
        for route in [route_to(ORG, "bot", 1, &url), sealed_route("bot", 1, &url)] {
            let gateway = gateway_with(Setup::default(), vec![route]).await;
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            let sent = run(&gateway, "key-a", &input("t")).await;
            refused(&sent, 502, "agent-unavailable");
            assert!(agent.seen().is_empty(), "{user_info}");
            let text = logs.text();
            assert_eq!(field(run_lines(&text)[0], "outcome"), "address");
            for needle in ["canary-user", "canary-password"] {
                assert!(!text.contains(needle) && !sent.text().contains(needle), "{needle}: {text}");
            }
        }
    }
}

/// An `@` after the host is no user info.
#[tokio::test]
async fn a_url_with_an_at_sign_after_the_host_reaches_the_agent() {
    let agent = TestAgent::start(echo).await;
    for (n, end) in ["/a:b@c", "?user=a:b@c"].into_iter().enumerate() {
        let url = agent.url() + end;
        let gateway = gateway_with(Setup::default(), vec![sealed_route("bot", 1, &url)]).await;
        let sent = run(&gateway, "key-a", &input("t")).await;
        assert_eq!(sent.status, StatusCode::OK, "{url}: {}", sent.text());
        let seen = agent.seen();
        assert_eq!(seen.len(), n + 1, "{url}");
        let values: Vec<_> = seen[n].headers.get_all("authorization").iter().collect();
        assert_eq!(values, [AGENT_HEADER], "{url}");
    }
    assert_eq!(agent.seen()[0].path, "/run/a:b@c");
}

// ---- The failures of the agent ----------------------------------------------------------------------

#[tokio::test]
async fn an_answer_that_is_no_event_stream_gives_a_fixed_error() {
    let answer = |status: u16, kind: &str| {
        Response::builder()
            .status(status)
            .header("content-type", kind)
            .header("location", "/other")
            .header("www-authenticate", SECRET)
            .body(if status == 204 { Body::empty() } else { Body::from(SECRET) })
            .unwrap()
    };
    for (status, kind, code, want) in [
        (401, "application/json", "agent-credential-refused", "credential"),
        (403, "text/event-stream", "agent-credential-refused", "credential"),
        (302, "text/html", "agent-unavailable", "redirect"),
        (307, "text/html", "agent-unavailable", "redirect"),
        (404, "text/event-stream", "agent-unavailable", "status"),
        (500, "text/event-stream", "agent-unavailable", "status"),
        (204, "text/event-stream", "agent-unavailable", "status"),
        (200, "application/json", "agent-unavailable", "not_sse"),
        (200, "text/event-stream-x", "agent-unavailable", "not_sse"),
    ] {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let agent = TestAgent::start(move |_| answer(status, kind)).await;
        let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
        let sent = run(&gateway, "key-a", &input("t")).await;
        refused(&sent, 502, code);
        if code == "agent-credential-refused" {
            assert_eq!(sent.json()["error"]["message"], "The agent refused the authentication of the gateway.", "{status}");
        }
        assert!(!sent.text().contains(SECRET) && !format!("{:?}", sent.headers).contains(SECRET));
        assert_eq!(agent.seen().len(), 1, "no redirect and no second try");
        let text = logs.text();
        assert_eq!(field(run_lines(&text)[0], "outcome"), want);
        assert!(text.lines().filter(|l| l.contains("paigasus_gateway")).all(|l| !l.contains(SECRET)));
    }
}

#[tokio::test]
async fn an_agent_that_is_down_or_silent_gives_502() {
    let setup = || Setup {
        agents: "first_byte_timeout_ms = 300".to_owned(),
        ..Setup::default()
    };
    let agent = TestAgent::start(echo).await;
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    for (port, want) in [(1, "connect"), (silent.local_addr().unwrap().port(), "timeout")] {
        let gateway = TestGateway::with_agent(setup(), &agent).await;
        let started = Instant::now();
        assert_eq!(outcome(&gateway, &format!("http://{AGENT_NAME}:{port}/run")).await, want);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

// ---- The relay --------------------------------------------------------------------------------------

fn text_event(text: &str) -> Bytes {
    Bytes::from(format!("data: {}\n\n", json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": text})))
}

/// Tells when the answer body of the agent is dropped.
struct OnDrop(Arc<AtomicBool>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

async fn wait_for(flag: &AtomicBool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !flag.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the request to the agent ends");
}

/// An agent that sends `first` and then nothing, and the flag of its end.
async fn holding(first: Bytes) -> (TestAgent, Arc<AtomicBool>) {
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

#[tokio::test]
async fn an_event_goes_out_when_it_arrives_and_a_client_that_goes_away_stops_the_agent() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (agent, dropped) = holding(text_event("first")).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let answer = gateway.app.clone().oneshot(request("POST", RUN, "key-a", &[], input("t").to_string())).await.unwrap();
    let mut body = answer.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(5), body.next())
        .await
        .expect("the event arrives before the end")
        .unwrap()
        .unwrap();
    assert_eq!(events(std::str::from_utf8(&first).unwrap())[0]["delta"], "first");
    assert!(!dropped.load(Ordering::SeqCst));
    drop(body);
    wait_for(&dropped).await;
    let text = logs.text();
    assert_eq!(field(run_lines(&text)[0], "outcome"), "client_closed");
}

/// The agent ends the run and does not close the stream. The client gets the last event and goes away.
#[tokio::test]
async fn a_client_that_goes_away_after_the_last_event_does_not_change_the_outcome() {
    for (kind, want) in [("RUN_FINISHED", "completed"), ("RUN_ERROR", "agent_error"), ("RUN_STARTED", "client_closed")] {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let (agent, dropped) = holding(Bytes::from(format!("data: {}\n\n", json!({"type": kind, "runId": "r"})))).await;
        let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
        let answer = gateway.app.clone().oneshot(request("POST", RUN, "key-a", &[], input("t").to_string())).await.unwrap();
        let mut body = answer.into_body().into_data_stream();
        let last = body.next().await.unwrap().unwrap();
        assert_eq!(events(std::str::from_utf8(&last).unwrap())[0]["type"], kind);
        drop(body);
        wait_for(&dropped).await;
        assert_eq!(field(run_lines(&logs.text())[0], "outcome"), want, "{kind}");
    }
}

/// The events of one run and the outcome of its log line.
async fn finished(agent: &TestAgent, agents: &str) -> (Vec<Value>, String) {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let setup = Setup {
        agents: agents.to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, agent).await;
    let sent = tokio::time::timeout(Duration::from_secs(20), run(&gateway, "key-a", &input("t"))).await.expect("the stream ends");
    assert_eq!(sent.status, StatusCode::OK);
    assert!(!sent.text().contains(SECRET), "{}", sent.text());
    let text = logs.text();
    (events(&sent.text()), field(run_lines(&text)[0], "outcome").to_owned())
}

#[tokio::test]
async fn a_run_that_the_gateway_stops_ends_with_a_run_error() {
    let (slow, dropped) = holding(text_event("first")).await;
    let (got, outcome) = finished(&slow, "sse_max_stream_secs = 1").await;
    assert_eq!((got.len(), outcome.as_str()), (2, "stream_limit"));
    assert_eq!((&got[1]["type"], &got[1]["code"]), (&json!("RUN_ERROR"), &json!("agent-stream-limit")));
    wait_for(&dropped).await;

    // An agent that always has data does not go past the limit.
    let busy = TestAgent::start(|_| {
        let body = futures::stream::repeat_with(|| Ok::<_, Infallible>(text_event("x"))).then(|e| async move {
            tokio::time::sleep(Duration::from_millis(1)).await;
            e
        });
        sse(Body::from_stream(body))
    })
    .await;
    assert_eq!(finished(&busy, "sse_max_stream_secs = 1").await.1, "stream_limit");

    let large = TestAgent::start(|_| sse([text_event("first"), text_event(&"y".repeat(3000)), text_event("later")].concat())).await;
    let (got, outcome) = finished(&large, "max_event_bytes = 2000").await;
    assert_eq!((got.len(), outcome.as_str()), (2, "event_refused"));
    assert_eq!(got[1]["code"], "agent-event-refused");

    // The agent closes the stream before the end of the run.
    let short = TestAgent::start(|_| sse(text_event("first"))).await;
    let (got, outcome) = finished(&short, "").await;
    assert_eq!((got.len(), outcome.as_str()), (2, "broken"));
    assert_eq!((&got[1]["type"], &got[1]["code"]), (&json!("RUN_ERROR"), &json!("agent-unavailable")));

    let broken = TestAgent::start(|_| {
        let parts = [Ok(text_event("first")), Err(std::io::Error::other(SECRET))];
        sse(Body::from_stream(futures::stream::iter(parts).then(|p| async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            p
        })))
    })
    .await;
    let (got, outcome) = finished(&broken, "").await;
    assert_eq!((got.len(), outcome.as_str()), (2, "broken"));
    assert_eq!(got[1]["code"], "agent-unavailable");
}

/// An event type of a later AG-UI version and an interrupt go to the client with no change.
#[tokio::test]
async fn an_unknown_event_and_an_interrupt_pass_with_no_change() {
    let unknown = r#"{"type":"A_LATER_TYPE","n":1.50,"nested":{"b":[1,{"a":null}]},"text":"\u00e4"}"#;
    let interrupt = r#"{"type":"RUN_FINISHED","runId":"r","outcome":{"type":"interrupt","interrupts":[{"id":"i-1","reason":"tool_call","toolCallId":"c","message":"Delete?","expiresAt":"2027-01-01T00:00:00Z","responseSchema":{"type":"object"},"metadata":{"args":{"n":1.0}}}]}}"#;
    let stream = format!("data: {unknown}\n\ndata: {interrupt}\n\n");
    let answer = stream.clone();
    let agent = TestAgent::start(move |_| sse(answer.clone())).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let sent = run(&gateway, "key-a", &input("t")).await;
    assert_eq!(sent.text(), stream);
}

/// The settings reach the relay: the comments of the gateway, and the end of a silent agent.
#[tokio::test]
async fn a_silent_agent_gives_comments_and_then_one_run_error() {
    let (silent, dropped) = holding([Bytes::from_static(b": agent comment\n\n"), text_event("first")].concat().into()).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let setup = Setup {
        agents: "sse_idle_timeout_ms = 2500\nkeepalive_secs = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &silent).await;
    let sent = tokio::time::timeout(Duration::from_secs(20), run(&gateway, "key-a", &input("t"))).await.expect("the stream ends");
    let text = sent.text();
    let comments = text.split("\n\n").filter(|f| *f == ":").count();
    // Two on a computer that is not busy. The tests of the relay with a paused clock check the exact number.
    assert!((1..=2).contains(&comments), "{text}");
    assert!(!text.contains("agent comment"), "{text}");
    let got = events(&text);
    assert_eq!((got.len(), &got[1]["type"], &got[1]["code"]), (2, &json!("RUN_ERROR"), &json!("agent-stream-limit")));
    wait_for(&dropped).await;
    assert_eq!(field(run_lines(&logs.text())[0], "outcome"), "idle_limit");
}

/// An agent that sends `RUN_FINISHED` and holds the connection does not hold the slot of the caller.
#[tokio::test]
async fn a_finished_run_frees_its_slot_when_the_agent_holds_the_connection() {
    let (agent, dropped) = holding(Bytes::from_static(b"data: {\"type\":\"RUN_FINISHED\",\"runId\":\"r\"}\n\n")).await;
    let setup = Setup {
        agents: "keepalive_secs = 1\nmax_streams_per_principal = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    for _ in 0..2 {
        let sent = tokio::time::timeout(Duration::from_secs(30), run(&gateway, "key-a", &input("t"))).await.expect("the stream ends");
        assert_eq!(sent.text(), "data: {\"type\":\"RUN_FINISHED\",\"runId\":\"r\"}\n\n");
    }
    wait_for(&dropped).await;
}

/// The router on a real port.
async fn serve(gateway: &TestGateway) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = gateway.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// Acceptance criterion 4: a closed client connection closes the connection to the agent in less than 1 s.
/// A server does not read a connection with a second request that waits, so it does not see the close. The
/// comments of the gateway find it.
#[tokio::test]
async fn a_closed_client_connection_closes_the_connection_to_the_agent() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let body = input("t").to_string();
    let request = format!("POST {RUN} HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer key-a\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    for (sent, keepalive, limit) in [(request.clone(), 55, 1), (request.clone() + &request, 1, 5)] {
        // A raw agent: it sees the end of its connection.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let closed = tokio::spawn(async move {
            let (mut agent, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0; 65_536];
            let _ = agent.read(&mut buffer).await.unwrap();
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
            agent.write_all(head.as_bytes()).await.unwrap();
            while agent.read(&mut buffer).await.is_ok_and(|n| n > 0) {}
            Instant::now()
        });
        let setup = Setup {
            agents: format!("keepalive_secs = {keepalive}"),
            ..Setup::default()
        };
        let gateway = TestGateway::with_agent(setup, &TestAgent::start(echo).await).await;
        gateway.host.serve(vec![route_to(ORG, "bot", 1, &format!("http://{AGENT_NAME}:{port}/run"))]);
        let mut client = tokio::net::TcpStream::connect(serve(&gateway).await).await.unwrap();
        client.write_all(sent.as_bytes()).await.unwrap();
        let mut head = [0; 12];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200");
        let start = Instant::now();
        drop(client);
        let end = tokio::time::timeout(Duration::from_secs(20), closed).await.expect("the agent sees the close").unwrap();
        assert!(end - start < Duration::from_secs(limit), "{:?} with a comment each {keepalive} s", end - start);
    }
}

/// The caps count the runs, not the requests. The refusal comes before the call to the agent.
#[tokio::test]
async fn a_caller_or_an_org_with_too_many_open_streams_gets_429() {
    let (agent, dropped) = holding(text_event("first")).await;
    let setup = Setup {
        agents: "max_streams_per_principal = 2\nmax_streams_per_org = 3".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    // A second key of the same service account, and a second service account.
    gateway.iam.caller("key-a2", Who::Key(10, "key-id-a2", org_prn(ORG)));
    for (token, id) in [("key-b", 11), ("key-c", 12)] {
        gateway.iam.caller(token, Who::Key(id, "key-id", org_prn(ORG)));
        gateway.iam.grant(id, &org_prn(ORG));
    }
    let open = async |token: &str| gateway.app.clone().oneshot(request("POST", RUN, token, &[], input("t").to_string())).await.unwrap();
    let limited = async |token: &str| {
        let calls = agent.seen().len();
        let sent = tokio::time::timeout(Duration::from_secs(10), run(&gateway, token, &input("t"))).await.expect("a refusal, not a stream");
        refused(&sent, 429, "rate-limited");
        assert_eq!(sent.header("retry-after"), "1");
        assert_eq!(agent.seen().len(), calls, "the agent gets no call");
    };
    let first = open("key-a").await;
    let second = open("key-a2").await;
    assert_eq!((first.status(), second.status()), (StatusCode::OK, StatusCode::OK));
    limited("key-a").await;
    // The descriptor takes no slot, and a bad body gets its own answer.
    assert_eq!(send(&gateway, request("GET", "/agents/bot", "key-a", &[], "")).await.status, StatusCode::OK);
    refused(&run(&gateway, "key-a", &json!({})).await, 400, "agent-input-refused");
    let third = open("key-b").await;
    assert_eq!(third.status(), StatusCode::OK);
    limited("key-c").await;
    // A client that goes away gives its slot back.
    drop(first);
    wait_for(&dropped).await;
    let fourth = open("key-c").await;
    assert_eq!(fourth.status(), StatusCode::OK);
    // A call that the agent refuses holds no slot.
    drop((second, third, fourth));
    let down = TestAgent::start(|_| Response::builder().status(500).body(Body::empty()).unwrap()).await;
    let setup = Setup {
        agents: "max_streams_per_principal = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &down).await;
    for _ in 0..3 {
        refused(&run(&gateway, "key-a", &input("t")).await, 502, "agent-unavailable");
    }
}

/// Spec section 7.3: a disabled agent, over HTTP. The refresh runs each 30 s.
#[tokio::test]
async fn a_disabled_agent_ends_its_open_stream() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (agent, dropped) = holding(text_event("first")).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let answer = gateway.app.clone().oneshot(request("POST", RUN, "key-a", &[], input("t").to_string())).await.unwrap();
    let mut body = answer.into_body().into_data_stream();
    let first = body.next().await.unwrap().unwrap();
    assert_eq!(events(std::str::from_utf8(&first).unwrap())[0]["delta"], "first");
    gateway.host.serve(vec![]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    let rest = tokio::time::timeout(Duration::from_secs(10), body.map(|f| f.unwrap()).collect::<Vec<_>>())
        .await
        .expect("the stream ends");
    let got = events(std::str::from_utf8(&rest.concat()).unwrap());
    assert_eq!((got.len(), &got[0]["type"], &got[0]["code"]), (1, &json!("RUN_ERROR"), &json!("agent-route-changed")));
    wait_for(&dropped).await;
    assert_eq!(field(run_lines(&logs.text())[0], "outcome"), "route_changed");
}

/// SMA-1045: a reseal writes a new blob and keeps the route generation. The new blob has a different value here,
/// which a real reseal does not do. So the header at the agent shows which blob the gateway opened.
#[tokio::test]
async fn a_reseal_keeps_the_open_stream_and_the_next_call_uses_the_new_blob() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (agent, dropped) = holding(text_event("first")).await;
    let url = agent.url();
    let gateway = gateway_with(Setup::default(), vec![sealed_route("bot", 1, &url)]).await;
    let answer = gateway.app.clone().oneshot(call("bot", &input("t"))).await.unwrap();
    let mut body = answer.into_body().into_data_stream();
    let first = body.next().await.unwrap().unwrap();
    assert_eq!(events(std::str::from_utf8(&first).unwrap())[0]["delta"], "first");

    let resealed = sealed_for(ORG, 1, &url, 8, "canary-resealed-credential");
    gateway.host.serve(vec![pb::AgentRoute {
        sealed_credential: Some(resealed),
        ..route_to(ORG, "bot", 1, &url)
    }]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let route = gateway.runtime.routes.route(ORG, "bot").await.expect("available").expect("a route");
            if route.sealed_credential.as_ref().is_some_and(|s| s.generation == 8) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the cache gets the new blob");

    let second = gateway.app.clone().oneshot(call("bot", &input("t2"))).await.unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let seen = agent.seen();
    let values: Vec<_> = seen.iter().map(|s| s.headers["authorization"].to_str().unwrap()).collect();
    assert_eq!(values, [AGENT_HEADER, "Bearer canary-resealed-credential"]);

    // The first stream has no end and no new event, only the comments of the 31 s. `second` holds the body of
    // the second run. The second call lets the relay task of the first stream see the route change first.
    while let std::task::Poll::Ready(frame) = futures::poll!(body.next()) {
        assert_eq!(frame.expect("the stream is open").unwrap(), ":\n\n");
    }
    assert!(!dropped.load(Ordering::SeqCst));
    assert!(run_lines(&logs.text()).is_empty(), "{}", logs.text());
}

/// A client that opens a real connection, sends a run and reads nothing.
async fn silent_client(gateway: &TestGateway) -> tokio::net::TcpStream {
    use tokio::io::AsyncWriteExt;
    let addr = serve(gateway).await;
    let body = input("t").to_string();
    let head = format!(
        "POST {RUN} HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer key-a\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client.write_all((head + &body).as_bytes()).await.unwrap();
    client
}

/// An agent that always has data, the flag of its end, and the count of the bytes that it gave.
async fn flooding() -> (TestAgent, Arc<AtomicBool>, Arc<AtomicUsize>) {
    let (dropped, sent) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (flag, count) = (Arc::clone(&dropped), Arc::clone(&sent));
    let agent = TestAgent::start(move |_| {
        let (guard, count) = (OnDrop(Arc::clone(&flag)), Arc::clone(&count));
        let event = text_event(&"x".repeat(60_000));
        sse(Body::from_stream(futures::stream::repeat_with(move || {
            let _guard = &guard;
            count.fetch_add(event.len(), Ordering::SeqCst);
            Ok::<_, Infallible>(event.clone())
        })))
    })
    .await;
    (agent, dropped, sent)
}

/// The body of the client is not polled when the client does not read. The limit must hold without it.
#[tokio::test]
async fn the_time_limit_holds_for_a_client_that_does_not_read() {
    use tokio::io::AsyncReadExt;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (agent, dropped, sent) = flooding().await;
    let setup = Setup {
        agents: "sse_max_stream_secs = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let mut client = silent_client(&gateway).await;
    let started = Instant::now();
    wait_for(&dropped).await;
    assert!(started.elapsed() >= Duration::from_millis(800), "{:?}", started.elapsed());
    assert!(sent.load(Ordering::SeqCst) < 40_000_000, "the memory of a stream has a limit: {sent:?}");
    let text = logs.text();
    assert_eq!(field(run_lines(&text)[0], "outcome"), "stream_limit");
    // The client reads later. It gets the events that the gateway held, and then the reason of the end.
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(10), client.read_to_string(&mut answer))
        .await
        .expect("the answer ends")
        .unwrap();
    assert_eq!(answer.matches("RUN_ERROR").count(), 1);
    let last = answer.rfind("data: ").unwrap();
    assert!(answer[last..].contains("agent-stream-limit"), "{}", &answer[last..]);
}

/// The gateway holds the last frames for a client that does not read. So this client keeps its slot after the end of
/// the run, and the number of such clients has a limit.
#[tokio::test]
async fn a_client_that_does_not_read_keeps_its_slot_until_it_goes_away() {
    let (agent, dropped, _) = flooding().await;
    let setup = Setup {
        agents: "sse_max_stream_secs = 1\nmax_streams_per_principal = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let client = silent_client(&gateway).await;
    wait_for(&dropped).await;
    refused(&run(&gateway, "key-a", &input("t")).await, 429, "rate-limited");
    drop(client);
    tokio::time::timeout(Duration::from_secs(5), async {
        while run(&gateway, "key-a", &input("t")).await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the slot is free");
}

#[tokio::test]
async fn a_client_that_does_not_read_and_goes_away_stops_the_agent_before_the_limit() {
    let (agent, dropped, _) = flooding().await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let client = silent_client(&gateway).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!dropped.load(Ordering::SeqCst));
    drop(client);
    wait_for(&dropped).await;
}

/// After the end of the run, the client gets no event: no event of the agent and no error of the gateway.
#[tokio::test]
async fn a_finished_run_has_no_event_after_its_end() {
    const DONE: &str = r#"data: {"type":"RUN_FINISHED","runId":"r"}"#;
    for (name, stream) in [
        ("one line", format!("{DONE}\n\n")),
        ("two data lines", "data: {\"type\":\"RUN_FINISHED\",\ndata: \"runId\":\"r\"}\n\n".to_owned()),
        (
            "a late event",
            format!("{DONE}\n\ndata: {{\"type\":\"TEXT_MESSAGE_CONTENT\",\"messageId\":\"m\",\"delta\":\"late\"}}\n\n"),
        ),
        ("a second end", format!("{DONE}\n\ndata: {{\"type\":\"RUN_ERROR\",\"message\":\"x\"}}\n\n")),
        ("a late event that is not valid", format!("{DONE}\n\ndata: nope\n\n")),
        ("a late event that is too large", format!("{DONE}\n\ndata: {}\n\n", "y".repeat(3000))),
    ] {
        let agent = TestAgent::start(move |_| sse(stream.clone())).await;
        let (got, outcome) = finished(&agent, "max_event_bytes = 2000").await;
        assert_eq!(got.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(), ["RUN_FINISHED"], "{name}");
        assert_eq!(outcome, "completed", "{name}");
    }
    // The agent ends the run and does not close the stream.
    let (open, dropped) = holding(Bytes::from(format!("{DONE}\n\n"))).await;
    let (got, outcome) = finished(&open, "sse_max_stream_secs = 1").await;
    assert_eq!((got.len(), outcome.as_str()), (1, "completed"));
    wait_for(&dropped).await;
}

#[tokio::test]
async fn raw_events_and_the_error_text_of_the_agent_do_not_reach_the_client() {
    let agent = TestAgent::start(|_| {
        let events = [
            json!({"type": "RAW", "event": SECRET}),
            json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": "hi", "rawEvent": SECRET}),
            json!({"type": "RUN_ERROR", "message": SECRET, "code": "x"}),
        ];
        sse(events.iter().map(|e| format!("data: {e}\n\n")).collect::<String>())
    })
    .await;
    let (got, outcome) = finished(&agent, "").await;
    // The run failed in the agent. An operator must see it.
    assert_eq!((got.len(), outcome.as_str()), (2, "agent_error"));
    assert_eq!(got[1]["type"], "RUN_ERROR");
    // The agent does not close the stream after its error.
    let (open, _) = holding(Bytes::from(format!("data: {}\n\n", json!({"type": "RUN_ERROR", "message": SECRET})))).await;
    let (got, outcome) = finished(&open, "sse_max_stream_secs = 1").await;
    assert_eq!((got.len(), outcome.as_str()), (1, "agent_error"));
}

// ---- The credential of the agent (SMA-1045) -----------------------------------------------------------

/// The credential of an agent in the registry.
const AGENT_SECRET: &str = "canary-agent-credential";
const AGENT_HEADER: &str = "Bearer canary-agent-credential";

/// The route of the agent `id` with its sealed credential. The generation of the credential differs from the
/// generation of the route.
fn sealed_route(label: &str, id: u128, url: &str) -> pb::AgentRoute {
    pb::AgentRoute {
        sealed_credential: Some(sealed_for(ORG, id, url, 7, AGENT_SECRET)),
        ..route_to(ORG, label, id, url)
    }
}

/// The gateway with `routes`, and the key `key-a` with a right on each agent of [`ORG`].
async fn gateway_with(setup: Setup, routes: Vec<pb::AgentRoute>) -> TestGateway {
    let gateway = TestGateway::start(setup).await;
    gateway.host.serve(routes);
    gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
    gateway.iam.grant(10, &org_prn(ORG));
    gateway
}

fn call(label: &str, body: &Value) -> Request<Body> {
    request("POST", &format!("/agents/{label}/ag-ui"), "key-a", &[("content-type", "application/json")], body.to_string())
}

/// An agent that answers 401 to each request without exactly one correct `Authorization` header.
async fn strict_agent() -> TestAgent {
    TestAgent::start(|seen| {
        let values: Vec<_> = seen.headers.get_all("authorization").iter().collect();
        if values == [AGENT_HEADER] {
            echo(seen)
        } else {
            Response::builder().status(401).body(Body::empty()).unwrap()
        }
    })
    .await
}

/// The values of the counter `name` by its one label. A snapshot sets the counters back to 0.
fn counts(snapshotter: &Snapshotter, name: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        if key.key().name() == name
            && let DebugValue::Counter(n) = value
        {
            out.insert(key.key().labels().next().expect("a label").value().to_owned(), n);
        }
    }
    out
}

/// The open failures since the last snapshot, with no reason that has no count.
fn open_failures(snapshotter: &Snapshotter) -> Vec<(String, u64)> {
    let all = counts(snapshotter, names::GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL);
    all.into_iter().filter(|(_, n)| *n > 0).collect()
}

#[tokio::test]
async fn an_agent_that_needs_its_credential_gets_it() {
    let agent = strict_agent().await;
    let gateway = gateway_with(Setup::default(), vec![sealed_route("bot", 1, &agent.url())]).await;
    let sent = run(&gateway, "key-a", &input("t")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert_eq!(events(&sent.text()).last().unwrap()["type"], "RUN_FINISHED");
    let seen = agent.seen();
    assert_eq!(seen.len(), 1);
    let mut names: Vec<&str> = seen[0].headers.keys().map(|n| n.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["accept", "authorization", "content-length", "content-type", "host", "user-agent"]);
    assert_eq!(seen[0].headers["authorization"], AGENT_HEADER);
}

#[tokio::test]
async fn the_credential_of_the_caller_never_reaches_an_agent() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (with, without) = (TestAgent::start(echo).await, TestAgent::start(echo).await);
    let gateway = gateway_with(Setup::default(), vec![sealed_route("with", 1, &with.url()), route_to(ORG, "without", 2, &without.url())]).await;
    let addr = serve(&gateway).await;
    let body = input("t").to_string();
    for label in ["with", "without"] {
        let path = format!("/agents/{label}/ag-ui");
        let sent = send(&gateway, request("POST", &path, "key-a", &[("x-api-key", SECRET), ("cookie", SECRET)], body.clone())).await;
        assert_eq!(sent.status, StatusCode::OK, "{label}: {}", sent.text());
        // Two headers, in each order, and with a different letter case on the connection.
        for (first, second) in [("key-a", SECRET), (SECRET, "key-a"), ("key-a", "key-a")] {
            let raw = format!(
                "POST {path} HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer {first}\r\nAUTHORIZATION: Bearer {second}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
            client.write_all(raw.as_bytes()).await.unwrap();
            let mut answer = String::new();
            client.read_to_string(&mut answer).await.unwrap();
            assert!(answer.starts_with("HTTP/1.1 "), "{answer}");
        }
    }
    let (with, without) = (with.seen(), without.seen());
    assert!(!with.is_empty() && !without.is_empty());
    for seen in &with {
        let values: Vec<_> = seen.headers.get_all("authorization").iter().collect();
        assert_eq!(values, [AGENT_HEADER]);
    }
    assert!(without.iter().all(|s| !s.headers.contains_key("authorization")));
    for seen in with.iter().chain(&without) {
        assert!(!seen.headers.contains_key("x-api-key") && !seen.headers.contains_key("cookie"));
        for value in seen.headers.values() {
            let value = value.to_str().unwrap();
            assert!(!value.contains(SECRET) && !value.contains("key-a"), "{value}");
        }
    }
}

#[tokio::test]
async fn a_blob_that_does_not_open_gives_502_and_no_call() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let (agent, good) = (TestAgent::start(echo).await, strict_agent().await);
    let url = agent.url();
    let message = |blob: Bytes, generation: i64| pb::SealedAgentCredential { blob, generation };
    let rows = [
        ("other-key", sealed_to(OTHER_PUBLIC_KEY, ORG, 1, &url, 7, AGENT_SECRET), "unknown_key_id"),
        ("other-agent", sealed_for(ORG, 9, &url, 7, AGENT_SECRET), "aad_mismatch"),
        ("old-generation", message(sealed_for(ORG, 3, &url, 6, AGENT_SECRET).blob, 7), "aad_mismatch"),
        ("other-url", sealed_for(ORG, 4, &format!("{url}/x"), 7, AGENT_SECRET), "aad_mismatch"),
        ("empty", message(Bytes::new(), 7), "format"),
    ];
    let mut routes: Vec<_> = rows
        .iter()
        .zip(1..)
        .map(|((label, sealed, _), id)| pb::AgentRoute {
            sealed_credential: Some(sealed.clone()),
            ..route_to(ORG, label, id, &url)
        })
        .collect();
    routes.push(sealed_route("good", 9, &good.url()));
    let gateway = gateway_with(Setup::default(), routes).await;
    for (label, _, reason) in &rows {
        let _ = snapshotter.snapshot();
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let sent = send(&gateway, call(label, &input("t"))).await;
        refused(&sent, 502, "agent-credential-unavailable");
        assert!(agent.seen().is_empty(), "{label}");
        let text = logs.text();
        let lines = run_lines(&text);
        assert_eq!(lines.len(), 1, "{label}: {text}");
        assert_eq!((field(lines[0], "outcome"), field(lines[0], "status")), ("credential_unavailable", "502"), "{label}");
        assert_eq!(open_failures(&snapshotter), [((*reason).to_owned(), 1)], "{label}");
    }
    let sent = send(&gateway, call("good", &input("t"))).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    assert!(agent.seen().is_empty());
    assert_eq!(good.seen().len(), 1);
}

#[tokio::test]
async fn a_blob_that_does_not_open_takes_no_slot() {
    let (agent, _dropped) = holding(text_event("first")).await;
    let mut bad = sealed_route("bad", 2, &agent.url());
    bad.sealed_credential.as_mut().unwrap().generation += 1;
    let setup = Setup {
        agents: "max_streams_per_principal = 1".to_owned(),
        ..Setup::default()
    };
    let gateway = gateway_with(setup, vec![sealed_route("bot", 1, &agent.url()), bad]).await;
    let open = gateway.app.clone().oneshot(call("bot", &input("t"))).await.unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    refused(&send(&gateway, call("bad", &input("t"))).await, 502, "agent-credential-unavailable");
    // The slot of the caller is in use.
    refused(&run(&gateway, "key-a", &input("t")).await, 429, "rate-limited");
    drop(open);
}

#[tokio::test]
async fn a_bad_body_comes_before_the_open() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _local = metrics::set_default_local_recorder(&recorder);
    let agent = TestAgent::start(echo).await;
    let mut bad = sealed_route("bot", 1, &agent.url());
    bad.sealed_credential.as_mut().unwrap().generation += 1;
    let gateway = gateway_with(Setup::default(), vec![bad]).await;
    refused(&run(&gateway, "key-a", &json!({})).await, 400, "agent-input-refused");
    assert_eq!(open_failures(&snapshotter), []);
    // The same agent with a good body: the counter works.
    refused(&run(&gateway, "key-a", &input("t")).await, 502, "agent-credential-unavailable");
    assert_eq!(open_failures(&snapshotter), [("aad_mismatch".to_owned(), 1)]);
    assert!(agent.seen().is_empty());
}

#[tokio::test]
async fn a_redirect_does_not_get_the_credential() {
    for status in [307, 308] {
        let second = TestAgent::start(echo).await;
        let to = second.url();
        let agent = TestAgent::start(move |_| Response::builder().status(status).header("location", &to).body(Body::empty()).unwrap()).await;
        let gateway = gateway_with(Setup::default(), vec![sealed_route("bot", 1, &agent.url())]).await;
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        refused(&run(&gateway, "key-a", &input("t")).await, 502, "agent-unavailable");
        assert_eq!(agent.seen()[0].headers["authorization"], AGENT_HEADER);
        assert!(second.seen().is_empty(), "{status}");
        assert_eq!(field(run_lines(&logs.text())[0], "outcome"), "redirect");
    }
}

/// The agent repeats the credential in the headers and in the body of each answer that is no event stream.
/// `reqwest` logs through the crate `log`. The bridge brings these lines into the capture, as the logger of
/// the process does.
#[tokio::test]
async fn the_credential_is_in_no_output() {
    tracing_log::LogTracer::init().expect("no other logger");
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let repeat = |status: u16| {
        TestAgent::start(move |_| {
            Response::builder()
                .status(status)
                .header("location", format!("/{AGENT_SECRET}"))
                .header("www-authenticate", AGENT_HEADER)
                .body(Body::from(AGENT_HEADER))
                .unwrap()
        })
    };
    let good = TestAgent::start(|seen| {
        let mut answer = echo(seen);
        answer.headers_mut().insert("x-seen", seen.headers["authorization"].clone());
        answer
    })
    .await;
    let (refusing, redirect) = (repeat(401).await, repeat(307).await);
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let mut bad = sealed_route("bad", 5, &good.url());
    bad.sealed_credential.as_mut().unwrap().generation += 1;
    let routes = vec![
        sealed_route("good", 1, &good.url()),
        sealed_route("refusing", 2, &refusing.url()),
        sealed_route("redirect", 3, &redirect.url()),
        sealed_route("closed", 4, &format!("http://{AGENT_NAME}:{}/run", closed.port())),
        bad,
    ];
    let mut needles = vec![AGENT_SECRET.to_owned(), hex(AGENT_SECRET.as_bytes())];
    let base64 = |bytes: &[u8]| {
        use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
        [STANDARD_NO_PAD.encode(bytes), URL_SAFE_NO_PAD.encode(bytes)]
    };
    needles.extend(base64(AGENT_SECRET.as_bytes()));
    needles.extend(base64(AGENT_HEADER.as_bytes()));
    for route in &routes {
        let blob = &route.sealed_credential.as_ref().unwrap().blob;
        needles.extend(base64(blob));
        needles.extend([hex(blob), format!("{blob:?}"), format!("{:?}", blob.to_vec())]);
    }
    let gateway = gateway_with(Setup::default(), routes).await;
    for (label, status, outcome) in [
        ("good", 200, "completed"),
        ("refusing", 502, "credential"),
        ("redirect", 502, "redirect"),
        ("closed", 502, "connect"),
        ("bad", 502, "credential_unavailable"),
    ] {
        let sent = send(&gateway, call(label, &input("t"))).await;
        assert_eq!(sent.status.as_u16(), status, "{label}: {}", sent.text());
        let text = logs.text();
        assert_eq!(field(run_lines(&text).last().unwrap(), "outcome"), outcome, "{label}");
        let answer = format!("{} {:?}", sent.text(), sent.headers);
        for needle in &needles {
            assert!(!answer.contains(needle), "{label}: the answer holds {needle}");
        }
    }
    let text = logs.text();
    assert!(text.contains("starting new connection"), "the capture has the lines of reqwest");
    for needle in &needles {
        let lines: Vec<&str> = text.lines().filter(|l| l.contains(needle.as_str())).collect();
        assert!(lines.is_empty(), "the log holds {needle}: {lines:?}");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- The records of the spike (SMA-1065) --------------------------------------------------------------

/// Each recorded answer of Helikon, Strands and LangGraph goes through the route.
#[tokio::test]
async fn the_recorded_streams_of_the_real_adapters_pass_the_route() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/spikes/sma-1065/fixtures");
    let current: Arc<std::sync::Mutex<String>> = Arc::default();
    let script = Arc::clone(&current);
    // The agent sends the thread id that it got.
    let agent = TestAgent::start(move |seen| sse(script.lock().unwrap().replace("@THREAD@", seen.json()["threadId"].as_str().unwrap()))).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let (mut count, mut cut) = (0, 0);
    let agents = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir());
    for record in agents.flat_map(|a| std::fs::read_dir(a).unwrap()).map(|e| e.unwrap().path()) {
        let Ok(frames) = std::fs::read_to_string(record.join("frames.ndjson")) else { continue };
        let frames = frames.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
        let stream: String = frames.map(|f| format!("{}\n\n", f["text"].as_str().unwrap())).collect();
        let recorded = events(&stream);
        let Some(thread) = recorded.iter().find_map(|e| e["threadId"].as_str()) else { continue };
        *current.lock().unwrap() = stream.replace(thread, "@THREAD@");
        let sent = run(&gateway, "key-a", &input("client-thread")).await;
        assert_eq!(sent.status, StatusCode::OK, "{record:?}: {}", sent.text());
        let got = events(&sent.text());
        let run_error = json!("RUN_ERROR");
        let mut want: Vec<&Value> = recorded.iter().map(|e| &e["type"]).filter(|t| *t != "RAW").collect();
        // In some records, the client of the spike or its stub closed the stream in the middle of a run.
        if want.last().is_none_or(|t| *t != "RUN_FINISHED" && *t != "RUN_ERROR") {
            want.push(&run_error);
            cut += 1;
        }
        assert_eq!(got.iter().map(|e| &e["type"]).collect::<Vec<_>>(), want, "{record:?}");
        assert!(got.iter().filter_map(|e| e.get("threadId")).all(|t| t == "client-thread"), "{record:?}");
        count += 1;
    }
    assert!(count > 50 && cut < 15, "{count} streams, and {cut} of them are not complete");
}
