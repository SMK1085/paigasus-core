// SPDX-License-Identifier: Apache-2.0

//! SMA-1044: the record of each call to an external agent, against the acceptance criteria. The harness is
//! in `support::agent_proxy`. The ends of a stream and the bytes of an answer have unit tests in
//! `application/agent_run.rs`, with a paused clock.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use paigasus_gateway::adapters::agent_call_log::proto::to_event;
use paigasus_gateway::adapters::limits::MemoryLimitStore;
use paigasus_gateway::domain::agent_call::{AgentCallLog, AgentCallRecord, CallReason, StreamEnd};
use paigasus_proto::paigasus::agents::v1 as pb;
use prost::Message as _;
use serde_json::{Value, json};
use support::agent_calls::Calls;
use support::agent_proxy::{
    AGENT_NAME, AGENT_SECRET, ORG, ROOT, Setup, TestAgent, TestGateway, Who, agent_prn, echo, gateway_with, holding, input, principal, request, route_to, sealed_route, send, serve, sse,
};
use support::limits::{Sent, limits, rules};
use support::model_iam::org_prn;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonic::Status;
use tonic_types::{ErrorDetails, StatusExt};
use uuid::Uuid;

const RUN: &str = "/agents/bot/ag-ui";

fn post(path_label: &str, token: &str, org: Option<Uuid>, body: impl Into<Body>) -> Request<Body> {
    let org = org.map(|o| o.to_string());
    let mut headers = vec![("content-type", "application/json")];
    if let Some(org) = &org {
        headers.push(("paigasus-org", org));
    }
    request("POST", &format!("/agents/{path_label}/ag-ui"), token, &headers, body)
}

fn call(token: &str) -> Request<Body> {
    post("bot", token, None, input("t").to_string())
}

/// Wait for `count` records. A record of a stream comes from the relay task.
async fn records(gateway: &TestGateway, count: usize) -> Vec<AgentCallRecord> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while gateway.calls.records().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the record");
    gateway.calls.records()
}

#[track_caller]
fn one(gateway: &TestGateway) -> AgentCallRecord {
    let mut records = gateway.calls.records();
    assert_eq!(records.len(), 1, "{records:?}");
    records.remove(0)
}

// ---- Each refusal ---------------------------------------------------------------------------------

/// One refused call and what its record must say.
struct Case {
    reason: CallReason,
    status: u16,
    org: Uuid,
    principal: u128,
    /// The label in the path.
    path: &'static str,
    /// The label in the record.
    label: &'static str,
    /// The id of the route that the gateway found.
    agent: Option<u128>,
}

fn case(reason: CallReason, status: u16, org: u128, principal: u128, path: &'static str, label: &'static str, agent: Option<u128>) -> Case {
    let org = match org {
        0 => ORG,
        n => Uuid::from_u128(0x0190a100_0000_7000_8000_000000000c00 + n),
    };
    Case {
        reason,
        status,
        org,
        principal,
        path,
        label,
        agent,
    }
}

fn iam_quota() -> Status {
    let code = paigasus_proto::paigasus::common::v1::ErrorReason::DpopQuotaExceeded.as_wire_reason().unwrap();
    let info = ErrorDetails::with_error_info(code, paigasus_proto::error::IAM_DOMAIN.to_string(), std::collections::HashMap::new());
    Status::with_error_details(tonic::Code::ResourceExhausted, "", info)
}

/// Makes the refusal of `case` on a gateway of its own, and gives the gateway and the status of the answer.
async fn refusal(case: &Case) -> (TestGateway, Sent) {
    let reason = case.reason;
    let mut setup = Setup::default();
    match reason {
        CallReason::RateLimit => setup.limits = Some(limits(rules(Some(1), None, None), Arc::new(MemoryLimitStore::new()))),
        CallReason::BodyTooLarge => setup.agents = "max_request_bytes = 2000".to_owned(),
        CallReason::StreamCap => setup.agents = "max_streams_per_principal = 1".to_owned(),
        _ => {}
    }
    let gateway = TestGateway::start(setup).await;
    let url = format!("http://{AGENT_NAME}:9/run");
    let mut route = route_to(case.org, case.label, case.agent.unwrap_or(999), &url);
    let agent;
    match reason {
        CallReason::AddressRefused => route.url = "http://localhost:9/run".to_owned(),
        CallReason::Protocol => route.protocol = 99,
        CallReason::EntryPath => route.entry_paths = vec![pb::AgentEntryPath::Inbox as i32],
        CallReason::CredentialUnavailable => {
            route = sealed_route(case.label, case.agent.unwrap(), &url);
            route.agent_prn = agent_prn(case.org, case.agent.unwrap());
            route.sealed_credential.as_mut().unwrap().generation += 1;
        }
        CallReason::StreamCap => {
            agent = holding(axum::body::Bytes::from_static(b"data: {\"type\":\"X\"}\n\n")).await.0;
            route.url = agent.url();
        }
        _ => {}
    }
    // A route with no id is for a label that the registry does not have.
    gateway.host.serve(if case.agent.is_some() { vec![route] } else { Vec::new() });
    let scope = if reason == CallReason::NoOrg { ROOT.to_owned() } else { org_prn(case.org) };
    let mut token = "token";
    if reason == CallReason::OrgRefused {
        // A person with no relation to the org names it.
        token = "stranger";
        gateway.iam.caller(token, Who::User(case.principal, Vec::new()));
    } else {
        gateway.iam.caller(token, Who::Key(case.principal, "key-id", scope));
    }
    if !matches!(reason, CallReason::NoRight | CallReason::OrgRefused) {
        gateway.iam.grant(case.principal, &org_prn(case.org));
    }
    match reason {
        CallReason::RegistryUnavailable => gateway.host.fail_with(Status::unavailable("down")),
        CallReason::IamUnavailable => *gateway.iam.fail.lock().unwrap() = Some(Status::unavailable("down")),
        CallReason::IamRateLimit => *gateway.iam.fail.lock().unwrap() = Some(iam_quota()),
        CallReason::CallerRefused => *gateway.iam.fail.lock().unwrap() = Some(Status::unauthenticated("revoked")),
        _ => {}
    }
    let body = match reason {
        CallReason::BodyTooLarge => "x".repeat(3000),
        CallReason::InputRefused => "{not json".to_owned(),
        _ => input("t").to_string(),
    };
    let org_header = (reason == CallReason::OrgRefused).then_some(case.org);
    let open = match reason {
        // The GET uses up the rate and gives no record.
        CallReason::RateLimit => {
            send(&gateway, request("GET", &format!("/agents/{}", case.path), token, &[], "")).await;
            None
        }
        CallReason::StreamCap => {
            let answer = tower::ServiceExt::oneshot(gateway.app.clone(), post(case.path, token, None, body.clone())).await.unwrap();
            assert_eq!(answer.status(), StatusCode::OK);
            Some(answer)
        }
        _ => None,
    };
    assert!(gateway.calls.records().is_empty(), "{reason:?}");
    let sent = send(&gateway, post(case.path, token, org_header, body)).await;
    // The record of the refusal is there before the open stream ends.
    let record = gateway.calls.records();
    assert_eq!(record.len(), 1, "{reason:?}: {record:?}");
    drop(open);
    (gateway, sent)
}

/// Acceptance criterion 2. No row for these reasons:
/// - `CONNECT`, `TIMEOUT`, `REDIRECT`, `UPSTREAM_STATUS`, `NOT_SSE`, `CREDENTIAL_REFUSED`: they are in
///   `each_failure_of_the_run_step_has_its_reason` (`agent_ag_ui.rs`), with the same fields.
/// - `INTERNAL`: that test has the route case. The other 500 of the limiter is not reachable: a store that fails
///   lets the request pass.
/// - `UNCLASSIFIED`: no route gives it. The draft has its unit test.
/// - `CLIENT_CLOSED`: `a_closed_client_gives_exactly_one_record`.
#[tokio::test]
async fn each_refusal_gives_one_record_with_its_reason() {
    use CallReason::*;
    let cases = [
        case(NoRight, 404, 0, 101, "Billing-Bot", "Billing-Bot", Some(1)),
        case(NoRoute, 404, 1, 102, "no-such-agent", "no-such-agent", None),
        case(AddressRefused, 502, 2, 103, "intra-bot", "Intra-Bot", Some(2)),
        case(RateLimit, 429, 3, 104, "busy-bot", "busy-bot", None),
        case(NoOrg, 404, 4, 105, "root-bot", "root-bot", None),
        case(StreamCap, 429, 0, 106, "slot-bot", "Slot-Bot", Some(3)),
        case(RegistryUnavailable, 503, 5, 107, "late-bot", "late-bot", None),
        case(IamUnavailable, 503, 6, 108, "iam-bot", "Iam-Bot", Some(4)),
        case(IamRateLimit, 429, 7, 109, "quota-bot", "Quota-Bot", Some(5)),
        case(CallerRefused, 401, 8, 110, "revoked-bot", "Revoked-Bot", Some(6)),
        case(OrgRefused, 404, 9, 111, "stranger-bot", "stranger-bot", None),
        case(Protocol, 404, 10, 112, "a2a-bot", "A2a-Bot", Some(7)),
        case(EntryPath, 404, 11, 113, "inbox-bot", "Inbox-Bot", Some(8)),
        case(BodyTooLarge, 400, 12, 114, "big-bot", "Big-Bot", Some(9)),
        case(InputRefused, 400, 13, 115, "form-bot", "Form-Bot", Some(10)),
        case(CredentialUnavailable, 502, 14, 116, "sealed-bot", "Sealed-Bot", Some(11)),
    ];
    for case in &cases {
        let (gateway, sent) = refusal(case).await;
        let reason = case.reason;
        let r = gateway.calls.records().remove(0);
        assert_eq!((r.reason, r.status, sent.status.as_u16()), (Some(reason), case.status, case.status), "{reason:?}: {}", sent.text());
        assert_eq!((r.stream, r.stream_end, r.first_byte_ms), (false, None, None), "{reason:?}");
        assert_eq!((r.agent_id, r.label.as_str()), (case.agent.map(Uuid::from_u128), case.label), "{reason:?}");
        // The org is a claim when the caller has no relation to it and IAM said no "yes".
        let org = match reason {
            NoOrg => (None, None),
            OrgRefused => (None, Some(case.org)),
            _ => (Some(case.org), None),
        };
        assert_eq!((r.org_id, r.claimed_org_id), org, "{reason:?}");
        assert_eq!(r.principal_prn, principal(case.principal), "{reason:?}");
        assert_eq!((r.response_bytes, r.events, r.sequence), (0, 0, 1), "{reason:?}");
    }
}

/// A `PermissionDenied` of IAM with no reason that the gateway knows is a fault of the gateway.
#[tokio::test]
async fn a_refusal_of_iam_with_no_known_reason_is_internal() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    *gateway.iam.fail.lock().unwrap() = Some(Status::permission_denied("no reason"));
    let sent = send(&gateway, call("key-a")).await;
    assert_eq!(sent.status.as_u16(), 500, "{}", sent.text());
    let r = one(&gateway);
    assert_eq!((r.reason, r.status, r.stream), (Some(CallReason::Internal), 500, false));
    assert!(agent.seen().is_empty());
}

/// A body over the limit has no size in its record. A refused body in the limit has its size.
#[tokio::test]
async fn only_a_body_in_the_limit_has_its_size_in_the_record() {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        agents: "max_request_bytes = 2000".to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    for (body, reason, size) in [("x".repeat(3000), CallReason::BodyTooLarge, None), ("{not json".to_owned(), CallReason::InputRefused, Some(9))] {
        let r = refused_body(&gateway, body).await;
        assert_eq!((r.reason, r.request_bytes), (Some(reason), size));
    }
}

// ---- No content of the call ------------------------------------------------------------------------

const CANARY_MESSAGE: &str = "canary-message-31a";
const CANARY_ARGUMENT: &str = "canary-argument-42b";
const CANARY_DROPPED: &str = "canary-dropped-53c";
const CANARY_THREAD: &str = "canary-thread-64d";
const CANARY_EVENT: &str = "canary-event-75e";
const CANARY_ERROR: &str = "canary-error-body-86f";
const CANARY_CALLER: &str = "canary-caller-key-97a";
const CANARY_STATE: &str = "canary-state-a8b";
const CANARY_RESUME: &str = "canary-resume-b9c";
const CANARY_RUN_ERROR: &str = "canary-run-error-cad";

/// `haystack` holds the bytes of `needle`.
fn search(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[tokio::test]
async fn no_canary_is_in_a_record_or_in_the_log() {
    let canaries = [
        CANARY_MESSAGE,
        CANARY_ARGUMENT,
        CANARY_DROPPED,
        CANARY_THREAD,
        CANARY_EVENT,
        CANARY_ERROR,
        AGENT_SECRET,
        CANARY_CALLER,
        CANARY_STATE,
        CANARY_RESUME,
        CANARY_RUN_ERROR,
        // The address of the agent.
        AGENT_NAME,
    ];
    for memory in [true, false] {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let good = TestAgent::start(|seen| {
            let body = seen.json();
            let events = [
                json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": CANARY_EVENT}),
                json!({"type": "RUN_FINISHED", "threadId": body["threadId"], "runId": body["runId"]}),
            ];
            sse(events.iter().map(|e| format!("data: {e}\n\n")).collect::<String>())
        })
        .await;
        let bad = TestAgent::start(|_| Response::builder().status(500).body(Body::from(CANARY_ERROR)).unwrap()).await;
        let setup = Setup {
            calls: if memory { Calls::Memory } else { Calls::Tracing },
            ..Setup::default()
        };
        let failing = TestAgent::start(|_| sse(format!("data: {}\n\n", json!({"type": "RUN_ERROR", "message": CANARY_RUN_ERROR})))).await;
        let routes = vec![
            sealed_route("label-good", 1, &good.url()),
            sealed_route("label-bad", 2, &bad.url()),
            sealed_route("label-error", 3, &failing.url()),
        ];
        let gateway = gateway_with(setup, routes).await;
        gateway.iam.caller(CANARY_CALLER, Who::Key(10, "key-id-c", org_prn(ORG)));
        let mut body = input(CANARY_THREAD);
        body["messages"] = json!([
            {"id": "m1", "role": "user", "content": CANARY_MESSAGE},
            {"id": "m2", "role": "assistant", "toolCalls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": CANARY_ARGUMENT}}]},
            {"id": "m3", "role": "tool", "toolCallId": "c1", "content": "done"},
        ]);
        body["canaryKey"] = json!(CANARY_DROPPED);
        body["state"] = json!({"canaryState": CANARY_STATE});
        // A completed call, a refused call, a failed call, a run that the agent ends with an error, and a body that
        // breaks an input rule.
        let mut resumed = body.clone();
        resumed["resume"] = json!([{"payload": CANARY_RESUME}]);
        let calls = [
            ("label-good", 200, &body),
            ("label-none", 404, &body),
            ("label-bad", 502, &body),
            ("label-error", 200, &body),
            ("label-good", 400, &resumed),
        ];
        for (label, want, body) in calls {
            let sent = send(&gateway, post(label, CANARY_CALLER, None, body.to_string())).await;
            assert_eq!(sent.status.as_u16(), want, "{label}: {}", sent.text());
            // The gateway read the `RUN_ERROR` of the agent. It gives its own text in place of the message.
            if label == "label-error" {
                assert!(sent.text().contains("The agent reported an error."), "{}", sent.text());
            }
        }
        // The canaries did go through the gateway.
        assert_eq!(good.seen()[0].json()["state"]["canaryState"], CANARY_STATE);
        assert!(good.seen()[0].body.windows(CANARY_MESSAGE.len()).any(|w| w == CANARY_MESSAGE.as_bytes()));
        assert!(good.seen()[0].headers["authorization"].to_str().unwrap().contains(AGENT_SECRET));

        let text = logs.text();
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("paigasus_gateway")).collect();
        let lines = lines.join("\n").into_bytes();
        let encoded: Vec<Vec<u8>> = if memory {
            records(&gateway, 5).await.iter().map(|r| to_event(r).encode_to_vec()).collect()
        } else {
            let found: Vec<Vec<u8>> = text.lines().filter(|l| l.contains("agent call record")).map(|l| l.as_bytes().to_vec()).collect();
            assert_eq!(found.len(), 5, "{text}");
            found
        };
        assert_eq!(encoded.len(), 5);
        // The positive control: the search finds a permitted value in the same bytes.
        for (bytes, label) in encoded.iter().zip(calls.map(|(label, ..)| label)) {
            assert!(search(bytes, label), "{memory}: {label}");
        }
        assert!(search(&lines, "label-good") && search(&lines, "label-bad"), "{memory}: {text}");
        for canary in canaries {
            assert!(!search(&lines, canary), "{memory}: the log holds {canary}");
            for bytes in &encoded {
                assert!(!search(bytes, canary), "{memory}: a record holds {canary}");
            }
        }
    }
}

// ---- A client that closes --------------------------------------------------------------------------

/// A client on a real connection that sent `head` and `body`.
async fn client(gateway: &TestGateway, body: &str, declared: usize) -> tokio::net::TcpStream {
    let mut client = tokio::net::TcpStream::connect(serve(gateway).await).await.unwrap();
    let head = format!("POST {RUN} HTTP/1.1\r\nhost: gateway\r\nauthorization: Bearer key-a\r\ncontent-length: {declared}\r\n\r\n");
    client.write_all((head + body).as_bytes()).await.unwrap();
    client
}

/// Wait until `done` is true.
async fn until(done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the call reaches the point");
}

/// The record of the closed call, and no second one.
async fn exactly_one(gateway: &TestGateway) -> AgentCallRecord {
    records(gateway, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    one(gateway)
}

#[tokio::test]
async fn a_closed_client_gives_exactly_one_record() {
    let body = input("t").to_string();

    // Before the admission ends: IAM gives no answer.
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway.iam.hang.store(true, std::sync::atomic::Ordering::SeqCst);
    let connection = client(&gateway, &body, body.len()).await;
    until(|| !gateway.iam.asked().is_empty()).await;
    assert!(gateway.calls.records().is_empty());
    drop(connection);
    let r = exactly_one(&gateway).await;
    assert_eq!((r.reason, r.status, r.stream, r.stream_end), (Some(CallReason::ClientClosed), 0, false, None));
    assert_eq!((r.agent_id, r.label.as_str(), r.org_id), (Some(Uuid::from_u128(1)), "bot", Some(ORG)));

    // During the body read. The read fails before the server drops the request. Measured on macOS only.
    // If Linux CI gives `CLIENT_CLOSED` with status 0, accept the two exact pairs and write the reason here.
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let connection = client(&gateway, &body[..10], body.len()).await;
    until(|| !gateway.iam.asked().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(gateway.calls.records().is_empty());
    drop(connection);
    let r = exactly_one(&gateway).await;
    assert_eq!((r.reason, r.status, r.stream, r.stream_end), (Some(CallReason::InputRefused), 400, false, None));
    assert_eq!((r.request_bytes, r.agent_id), (None, Some(Uuid::from_u128(1))));

    // While the gateway waits for the agent.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    gateway
        .host
        .serve(vec![route_to(ORG, "bot", 1, &format!("http://{AGENT_NAME}:{}/run", silent.local_addr().unwrap().port()))]);
    let connection = client(&gateway, &body, body.len()).await;
    let (mut waiting, _) = tokio::time::timeout(Duration::from_secs(10), silent.accept()).await.expect("a call").unwrap();
    assert!(waiting.read(&mut [0; 1024]).await.unwrap() > 0);
    assert!(gateway.calls.records().is_empty());
    drop(connection);
    let r = exactly_one(&gateway).await;
    assert_eq!((r.reason, r.status, r.stream, r.stream_end), (Some(CallReason::ClientClosed), 0, false, None));
    assert!(r.agent_run_id.is_some() && r.request_bytes == Some(body.len() as u64), "{r:?}");

    // During the stream.
    let (streaming, _dropped) = holding(axum::body::Bytes::from_static(b"data: {\"type\":\"X\"}\n\n")).await;
    let gateway = TestGateway::with_agent(Setup::default(), &streaming).await;
    let mut connection = client(&gateway, &body, body.len()).await;
    let mut got = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !search(&got, "\"X\"") {
            let mut chunk = [0; 1024];
            let n = connection.read(&mut chunk).await.unwrap();
            assert!(n > 0, "the answer ended");
            got.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .expect("the first event");
    assert!(got.starts_with(b"HTTP/1.1 200"));
    assert!(gateway.calls.records().is_empty());
    drop(connection);
    let r = exactly_one(&gateway).await;
    assert_eq!((r.reason, r.status, r.stream, r.stream_end), (None, 200, true, Some(StreamEnd::ClientClosed)));
    assert_eq!(r.events, 1);
}

// ---- The org ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_stranger_leaves_a_claim_and_no_record_of_the_org() {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        limits: Some(limits(rules(Some(1), None, None), Arc::new(MemoryLimitStore::new()))),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    gateway.iam.caller("stranger", Who::User(40, Vec::new()));
    for status in [404, 429] {
        let sent = send(&gateway, post("bot", "stranger", Some(ORG), input("t").to_string())).await;
        assert_eq!(sent.status.as_u16(), status, "{}", sent.text());
    }
    let got = gateway.calls.records();
    let seen: Vec<_> = got.iter().map(|r| (r.reason, r.status, r.org_id, r.claimed_org_id)).collect();
    let claim = |reason, status| (Some(reason), status, None, Some(ORG));
    assert_eq!(seen, [claim(CallReason::OrgRefused, 404), claim(CallReason::RateLimit, 429)]);
    assert_eq!(got.iter().map(|r| r.sequence).collect::<Vec<_>>(), [1, 2]);
    // The two records count for no org, so the first record of the org is number 1.
    let sent = send(&gateway, call("key-a")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
    let r = records(&gateway, 3).await.remove(2);
    assert_eq!((r.org_id, r.sequence), (Some(ORG), 1));
}

/// Spec section 6.5: the known relation of a person to the org confirms the org. IAM gets no question.
#[tokio::test]
async fn a_known_person_is_confirmed_with_no_question_to_iam() {
    let agent = TestAgent::start(echo).await;
    let setup = Setup {
        limits: Some(limits(rules(Some(1), None, None), Arc::new(MemoryLimitStore::new()))),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    gateway.iam.caller("member", Who::User(41, vec![org_prn(ORG)]));
    gateway.iam.grant(41, &org_prn(ORG));
    // The GET uses up the rate and gives no record.
    let org = ORG.to_string();
    let get = request("GET", "/agents/bot", "member", &[("paigasus-org", &org)], "");
    assert_eq!(send(&gateway, get).await.status, StatusCode::OK);
    let asked = gateway.iam.asked().len();
    let sent = send(&gateway, post("bot", "member", Some(ORG), input("t").to_string())).await;
    assert_eq!(sent.status.as_u16(), 429, "{}", sent.text());
    assert_eq!(gateway.iam.asked().len(), asked);
    let r = one(&gateway);
    assert_eq!((r.reason, r.org_id, r.claimed_org_id), (Some(CallReason::RateLimit), Some(ORG), None));
}

#[tokio::test]
async fn a_yes_of_iam_confirms_the_org() {
    let agent = TestAgent::start(echo).await;
    // The second question fails in the second case.
    for (fails, status, reason) in [(false, 200, None), (true, 503, Some(CallReason::IamUnavailable))] {
        let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
        // A right that only a policy of the operator gives: the introspection shows no relation to the org.
        gateway.iam.caller("by-policy", Who::User(42, Vec::new()));
        gateway.iam.grant(42, ROOT);
        if fails {
            *gateway.iam.fail_after.lock().unwrap() = Some((1, Status::unavailable("down")));
        }
        let sent = send(&gateway, post("bot", "by-policy", Some(ORG), input("t").to_string())).await;
        assert_eq!(sent.status.as_u16(), status, "{}", sent.text());
        assert_eq!(gateway.iam.asked().len(), 2);
        let r = records(&gateway, 1).await.remove(0);
        assert_eq!((r.org_id, r.claimed_org_id, r.reason, r.status), (Some(ORG), None, reason, status));
    }
}

// ---- The input ----------------------------------------------------------------------------------

/// The record of one refused body.
async fn refused_body(gateway: &TestGateway, body: String) -> AgentCallRecord {
    let sent = send(gateway, post("bot", "key-a", None, body)).await;
    assert_eq!(sent.status, StatusCode::BAD_REQUEST, "{}", sent.text());
    gateway.calls.records().pop().expect("a record")
}

#[tokio::test]
async fn a_resume_key_is_in_the_record() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    for (count, resume) in [(1, Value::Null), (2, json!([{}]))] {
        let mut body = input("t");
        body["resume"] = resume;
        let body = body.to_string();
        let r = refused_body(&gateway, body.clone()).await;
        assert_eq!((r.resume, r.reason, r.status, r.stream), (true, Some(CallReason::InputRefused), 400, false));
        assert_eq!((r.request_bytes, r.agent_run_id, r.client_run_id.as_str()), (Some(body.len() as u64), None, ""));
        assert_eq!(gateway.calls.records().len(), count);
    }
    assert!(agent.seen().is_empty());
}

/// The parser checks the JSON and the duplicate keys before it looks for `resume`.
#[tokio::test]
async fn a_body_with_a_second_fault_can_hide_the_resume() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    for (count, body) in [(1, r#"{"resume":[{}],"threadId":"t","threadId":"t"}"#), (2, r#"{"resume":[{}],"#)] {
        let r = refused_body(&gateway, body.to_owned()).await;
        assert_eq!(gateway.calls.records().len(), count, "{body}");
        assert_eq!((r.resume, r.reason, r.status), (false, Some(CallReason::InputRefused), 400), "{body}");
    }
}

#[tokio::test]
async fn a_label_outside_the_pattern_is_not_in_the_record() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    let (longest, too_long) = ("a".repeat(64), "a".repeat(65));
    for (count, (path, want)) in (1..).zip([("%FF", ""), (too_long.as_str(), ""), ("a%20b", ""), (longest.as_str(), longest.as_str())]) {
        let sent = send(&gateway, post(path, "key-a", None, input("t").to_string())).await;
        assert_eq!(sent.status, StatusCode::NOT_FOUND, "{path}: {}", sent.text());
        assert_eq!(gateway.calls.records().len(), count, "{path}");
        let r = gateway.calls.records().pop().expect("a record");
        assert_eq!((r.label.as_str(), r.reason, r.agent_id), (want, Some(CallReason::NoRoute), None), "{path}");
    }
}

// ---- The store ----------------------------------------------------------------------------------

struct Drops;

impl AgentCallLog for Drops {
    fn record(&self, _: AgentCallRecord) {}
}

struct Panics;

impl AgentCallLog for Panics {
    fn record(&self, _: AgentCallRecord) {
        panic!("a log that breaks its rule");
    }
}

/// The status, the headers and the body.
type Answer = (StatusCode, Vec<(String, Vec<u8>)>, Vec<u8>);

/// The answer without the two ids of the request.
fn answer(sent: &Sent) -> Answer {
    let headers = sent
        .headers
        .iter()
        .filter(|(n, _)| !["paigasus-request-id", "paigasus-correlation-id"].contains(&n.as_str()))
        .map(|(n, v)| (n.to_string(), v.as_bytes().to_vec()))
        .collect();
    (sent.status, headers, sent.body.to_vec())
}

/// Acceptance criterion 5.
#[tokio::test]
async fn a_port_that_drops_or_panics_does_not_change_the_answer() {
    let agent = TestAgent::start(echo).await;
    let mut all = Vec::new();
    for calls in [Calls::Memory, Calls::Port(Arc::new(Drops)), Calls::Port(Arc::new(Panics))] {
        let gateway = TestGateway::with_agent(Setup { calls, ..Setup::default() }, &agent).await;
        let mut answers = Vec::new();
        for label in ["bot", "unknown"] {
            let sent = tokio::time::timeout(Duration::from_secs(10), send(&gateway, post(label, "key-a", None, input("t").to_string())))
                .await
                .expect("an answer");
            answers.push(answer(&sent));
        }
        all.push(answers);
    }
    assert_eq!((all[0][0].0, all[0][1].0), (StatusCode::OK, StatusCode::NOT_FOUND));
    assert!(!all[0][0].2.is_empty());
    assert_eq!(all[1], all[0], "a port that drops each record");
    assert_eq!(all[2], all[0], "a port that panics");
}

#[tokio::test]
async fn a_get_gives_no_record() {
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    for (path, want) in [("/agents/bot", 200), ("/agents/unknown", 404)] {
        assert_eq!(send(&gateway, request("GET", path, "key-a", &[], "")).await.status.as_u16(), want);
    }
    assert!(gateway.calls.records().is_empty());
    // The same gateway gives a record for a run.
    assert_eq!(send(&gateway, call("key-a")).await.status, StatusCode::OK);
    assert_eq!(records(&gateway, 1).await.len(), 1);
}

/// Spec section 8.2: the names of the call record stores go into the background deny lists.
#[tokio::test]
async fn a_call_log_name_that_does_not_resolve_does_not_stop_a_call() {
    let agent = TestAgent::start(echo).await;
    let block = "[agents.call_log]\nenabled = true\nredis_url = \"redis://calls-redis.invalid:6379\"\n[agents.call_log.nats]\nurl = \"nats://calls-nats.invalid:4222\"";
    let setup = Setup {
        agents: block.to_owned(),
        ..Setup::default()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let hosts: Vec<String> = gateway.config.agents.call_log.dependencies().unwrap().into_iter().map(|d| d.host).collect();
    assert_eq!(hosts, ["calls-redis.invalid", "calls-nats.invalid"]);
    let sent = send(&gateway, call("key-a")).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.text());
}

// ---- The log with the record path on ---------------------------------------------------------------

#[tokio::test]
async fn with_the_record_path_on_no_line_has_the_run_id_of_the_client() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let agent = TestAgent::start(echo).await;
    let gateway = TestGateway::with_agent(Setup::default(), &agent).await;
    for label in ["bot", "unknown"] {
        send(&gateway, post(label, "key-a", None, input("t").to_string())).await;
    }
    assert_eq!(records(&gateway, 2).await[0].client_run_id, "client-run");
    let text = logs.text();
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("paigasus_gateway")).collect();
    assert!(lines.iter().any(|l| l.contains("agent call started")) && lines.iter().any(|l| l.contains("agent run ended")), "{text}");
    for line in lines {
        assert!(!line.contains("client-run") && !line.contains("agent call record"), "{line}");
    }
}
