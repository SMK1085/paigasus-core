// SPDX-License-Identifier: Apache-2.0

//! SMA-1047: the health probe of the external agents over real gRPC. The agent host here is a fake.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use paigasus_gateway::adapters::agent_host::{AgentHostAddress, GrpcAgentObservations, LinkCredential, LookupRules};
use paigasus_gateway::domain::agent_probe::{AgentObservations as _, Observation, ObservationReport};
use paigasus_gateway::domain::agent_routes::{AgentSourceError, CredentialResult};
use paigasus_gateway::runtime::ObserverTimes;
use paigasus_net_guard::SystemLookup;
use paigasus_proto::paigasus::agents::v1 as pb;
use support::agent_host::{FakeAgentHost, probe_row};
use support::agent_proxy::{AGENT_NAME, ORG, Setup, TestAgent, TestGateway, agent_prn, echo, gateway_with, input, request, route_to, sealed_for, send};
use tempfile::TempDir;
use tonic::Status;
use tonic::transport::Channel;
use uuid::Uuid;

const KEY: &str = "canary-agent-credential-7c2e";

/// The client of the gateway for `host`, with the credential of the link in a file of `dir`.
async fn observations(host: &FakeAgentHost, dir: &TempDir) -> GrpcAgentObservations {
    let file = dir.path().join("agent-key");
    std::fs::write(&file, KEY).expect("write");
    let address = Arc::new(AgentHostAddress::new("127.0.0.1".to_owned(), host.addr.port(), Arc::new(SystemLookup)));
    address.resolve(LookupRules::default()).await;
    let channel = Channel::from_shared(format!("http://{}", host.addr)).expect("a URL").connect_lazy();
    GrpcAgentObservations::new(channel, LinkCredential { file, iam_file: None }, Duration::from_secs(5), address)
}

#[tokio::test]
async fn a_claim_and_a_report_use_the_credential_of_the_link() {
    let host = FakeAgentHost::start().await;
    let dir = TempDir::new().expect("a directory");
    let source = observations(&host, &dir).await;
    let report = ObservationReport {
        org: ORG,
        agent_id: Uuid::from_u128(1),
        generation: 1,
        observation: Observation::Credential(CredentialResult::Accepted),
    };
    let reports = std::slice::from_ref(&report);

    // An agent host of an old release.
    assert_eq!(source.claim(7).await.err(), Some(AgentSourceError::Unsupported));
    assert_eq!(source.report(reports).await, Err(AgentSourceError::Unsupported));

    host.serve_probes(vec![probe_row(ORG, 1, "https://agent.example.test/run", "/ping")]);
    let claimed = source.claim(7).await.expect("a claim");
    assert_eq!((claimed.returned, claimed.work.len()), (1, 1));
    assert_eq!((claimed.work[0].org, claimed.work[0].agent_id), (ORG, Uuid::from_u128(1)));
    source.report(reports).await.expect("a report");
    let claim = host.claims().pop().expect("a claim");
    assert_eq!((claim.max, claim.kinds), (7, vec![pb::AgentProbeKind::Health as i32]));
    assert_eq!(claim.authorization, Some(format!("Bearer {KEY}")));
    assert_eq!(host.reports().len(), 1);

    host.fail_probes(Status::permission_denied("canary"));
    for error in [source.claim(7).await.expect_err("refused"), source.report(reports).await.expect_err("refused")] {
        assert!(matches!(error, AgentSourceError::Unavailable(_)), "{error:?}");
        assert!(!error.to_string().contains("canary"), "{error}");
    }
}

// ---- The gateway with the probe worker and the report task ---------------------------------------

/// Short times, so that a test does not wait for the production values.
fn times() -> ObserverTimes {
    ObserverTimes {
        tick: Duration::from_millis(50),
        first_delay_max: Duration::ZERO,
        flush_after: Duration::from_millis(20),
        ..ObserverTimes::default()
    }
}

fn observed() -> Setup {
    Setup {
        observe: Some(times()),
        ..Setup::default()
    }
}

/// Wait for `done`, at most 20 s.
async fn wait_until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the condition comes true");
}

/// One call of the agent `label` with the key `key-a`.
async fn call(gateway: &TestGateway, label: &str) -> u16 {
    let path = format!("/agents/{label}/ag-ui");
    let sent = send(gateway, request("POST", &path, "key-a", &[("content-type", "application/json")], input("t").to_string())).await;
    sent.status.as_u16()
}

/// The credential reports that the fake got: the agent, the generation and the value.
fn credential_reports(gateway: &TestGateway) -> Vec<(String, i64, pb::AgentCredentialResult)> {
    gateway
        .host
        .reports()
        .into_iter()
        .filter_map(|report| match report.observation {
            Some(pb::agent_observation_report::Observation::Credential(c)) => Some((report.agent_prn, report.route_generation, c.result())),
            _ => None,
        })
        .collect()
}

fn answer(status: u16) -> axum::response::Response {
    axum::response::Response::builder().status(status).body(axum::body::Body::empty()).expect("an answer")
}

/// Acceptance criteria 10 and 12.
#[tokio::test]
async fn a_call_reports_the_credential_result_one_time() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let agent = TestAgent::start(move |seen| match count.fetch_add(1, Ordering::SeqCst) {
        2 => answer(401),
        _ => echo(seen),
    })
    .await;
    let gateway = TestGateway::with_agent(observed(), &agent).await;

    for status in [200, 200, 401_u16, 200] {
        let want = if status == 401 { 502 } else { status };
        assert_eq!(call(&gateway, "bot").await, want);
    }
    wait_until(|| credential_reports(&gateway).len() >= 3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let reports = credential_reports(&gateway);
    let results: Vec<_> = reports.iter().map(|r| r.2).collect();
    use pb::AgentCredentialResult::{Accepted, Refused};
    assert_eq!(results, [Accepted, Refused, Accepted]);
    assert!(reports.iter().all(|r| r.0 == agent_prn(ORG, 1) && r.1 == 1), "{reports:?}");
}

#[tokio::test]
async fn only_an_answer_about_the_credential_gives_a_report() {
    let agent = TestAgent::start(|seen| match seen.path.as_str() {
        "/json" => axum::response::Response::builder()
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{}"))
            .expect("an answer"),
        "/run" => echo(seen),
        "/302" => axum::response::Response::builder()
            .status(302)
            .header("location", "/run")
            .body(axum::body::Body::empty())
            .expect("an answer"),
        path => answer(path.trim_start_matches('/').parse().expect("a status")),
    })
    .await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("address").port();
    let at = |path: &str| format!("http://{AGENT_NAME}:{}/{path}", agent.addr.port());

    // Each route has its own agent id: the label, its URL and the status of the call for the client.
    let cases: Vec<(&str, String, u16)> = vec![
        ("sse", at("run"), 200),
        ("json", at("json"), 502),
        ("unauthorized", at("401"), 502),
        ("forbidden", at("403"), 502),
        ("moved", at("302"), 502),
        ("missing", at("404"), 502),
        ("broken", at("500"), 502),
        ("closed", format!("http://{AGENT_NAME}:{closed}/run"), 502),
        ("private", "https://10.1.2.3/run".to_owned(), 502),
        ("sealed", at("run"), 502),
        // The last case gives a report, so that each report of a case before it is there too.
        ("last", at("run"), 200),
    ];
    let routes: Vec<_> = (1_u128..)
        .zip(&cases)
        .map(|(id, (label, url, _))| {
            let mut route = route_to(ORG, label, id, url);
            if *label == "sealed" {
                // Sealed to a different URL, so the blob does not open.
                route.sealed_credential = Some(sealed_for(ORG, id, "https://other.example.test/run", 7, "canary-secret"));
            }
            route
        })
        .collect();
    let gateway = gateway_with(observed(), routes).await;

    for (label, _, status) in &cases {
        assert_eq!(call(&gateway, label).await, *status, "{label}");
    }
    let last = agent_prn(ORG, cases.len() as u128);
    wait_until(|| credential_reports(&gateway).iter().any(|r| r.0 == last)).await;

    use pb::AgentCredentialResult::{Accepted, Refused};
    let got: Vec<_> = credential_reports(&gateway).into_iter().map(|r| (r.0, r.2)).collect();
    let want: Vec<_> = [(1, Accepted), (2, Accepted), (3, Refused), (4, Refused), (11, Accepted)]
        .into_iter()
        .map(|(id, result)| (agent_prn(ORG, id), result))
        .collect();
    assert_eq!(got, want);
}

#[tokio::test]
async fn a_call_does_not_wait_for_a_report() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let agent = TestAgent::start(move |seen| match count.fetch_add(1, Ordering::SeqCst) {
        0 => echo(seen),
        _ => answer(401),
    })
    .await;
    let gateway = TestGateway::with_agent(observed(), &agent).await;
    gateway.host.hang_reports();

    let started = std::time::Instant::now();
    assert_eq!(call(&gateway, "bot").await, 200);
    let first = started.elapsed();
    // The report task is now in a call with no answer.
    wait_until(|| gateway.host.report_calls() == 1).await;
    let started = std::time::Instant::now();
    assert_eq!(call(&gateway, "bot").await, 502);
    let both = first + started.elapsed();
    assert!(both < Duration::from_secs(2), "{both:?}");
}
