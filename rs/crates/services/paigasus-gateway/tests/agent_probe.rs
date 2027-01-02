// SPDX-License-Identifier: Apache-2.0

//! SMA-1047: the health probe of the external agents over real gRPC. The agent host here is a fake.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use paigasus_gateway::adapters::agent_host::{AgentHostAddress, GrpcAgentObservations, LinkCredential, LookupRules};
use paigasus_gateway::application::agent_reports::{REPORT_QUEUE, ReportTimes};
use paigasus_gateway::domain::agent_probe::{AgentObservations as _, Observation, ObservationReport, ProbeKind};
use paigasus_gateway::domain::agent_routes::{AgentSourceError, CredentialResult};
use paigasus_gateway::runtime::ObserverTimes;
use paigasus_net_guard::SystemLookup;
use paigasus_proto::paigasus::agents::v1 as pb;
use support::agent_host::{FakeAgentHost, probe_row};
use support::agent_proxy::{
    AGENT_NAME, HoldingAgent, Names, ORG, OTHER_ORG, Seen, Setup, TestAgent, TestGateway, Who, agent_prn, echo, gateway_with, input, request, route_to, sealed_for, sealed_route, send,
};
use support::model_iam::org_prn;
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
    assert_eq!(source.claim(ProbeKind::Health, 7).await.err(), Some(AgentSourceError::Unsupported));
    assert_eq!(source.report(reports).await, Err(AgentSourceError::Unsupported));

    host.serve_probes(vec![probe_row(ORG, 1, "https://agent.example.test/run", "/ping")]);
    let claimed = source.claim(ProbeKind::Health, 7).await.expect("a claim");
    assert_eq!((claimed.returned, claimed.work.len()), (1, 1));
    assert_eq!((claimed.work[0].org, claimed.work[0].agent_id), (ORG, Uuid::from_u128(1)));
    source.report(reports).await.expect("a report");
    let claim = host.claims().pop().expect("a claim");
    assert_eq!((claim.max, claim.kinds), (7, vec![pb::AgentProbeKind::Health as i32]));
    assert_eq!(claim.authorization, Some(format!("Bearer {KEY}")));
    assert_eq!(host.reports().len(), 1);

    host.fail_probes(Status::permission_denied("canary"));
    for error in [source.claim(ProbeKind::Health, 7).await.expect_err("refused"), source.report(reports).await.expect_err("refused")] {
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
        report: ReportTimes {
            flush_after: Duration::from_millis(20),
            ..ReportTimes::default()
        },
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

/// The report task hangs in its call, so the queue fills. A call that waited for a place would not end.
#[tokio::test]
async fn a_call_does_not_wait_for_a_report() {
    // The results alternate, so each call makes one report.
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let agent = TestAgent::start(move |seen| match count.fetch_add(1, Ordering::SeqCst) % 2 {
        0 => echo(seen),
        _ => answer(401),
    })
    .await;
    // The report call must not end in this test: its end makes places in the queue.
    let setup = Setup {
        host_call_timeout_ms: Some(30_000),
        ..observed()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    gateway.host.hang_reports();

    assert_eq!(call(&gateway, "bot").await, 200);
    // The report task is now in a call with no answer, and the queue is empty.
    wait_until(|| gateway.host.report_calls() == 1).await;
    // These calls fill each place of the queue, and then two more calls find no place.
    for n in 1..=REPORT_QUEUE + 2 {
        let status = tokio::time::timeout(Duration::from_secs(10), call(&gateway, "bot"))
            .await
            .unwrap_or_else(|_| panic!("call {n} waited for a report"));
        assert_eq!(status, if n % 2 == 0 { 200 } else { 502 }, "call {n}");
    }
    assert_eq!(gateway.host.report_calls(), 1);
}

// ---- Acceptance criteria over HTTP ----------------------------------------------------------------

/// The health reports that the fake got: the agent and the observation.
fn health_reports(gateway: &TestGateway) -> Vec<(String, pb::AgentHealthObservation)> {
    gateway
        .host
        .reports()
        .into_iter()
        .filter_map(|report| match report.observation {
            Some(pb::agent_observation_report::Observation::Health(h)) => Some((report.agent_prn, h)),
            _ => None,
        })
        .collect()
}

/// `(reachable, failure)` of each health report, in the order of arrival.
fn results(gateway: &TestGateway) -> Vec<(bool, pb::AgentProbeFailure)> {
    health_reports(gateway).iter().map(|(_, h)| (h.reachable, h.failure())).collect()
}

const REACHABLE: (bool, pb::AgentProbeFailure) = (true, pb::AgentProbeFailure::Unspecified);

fn not_reachable(failure: pb::AgentProbeFailure) -> (bool, pb::AgentProbeFailure) {
    (false, failure)
}

fn probes_seen(agent: &TestAgent) -> Vec<Seen> {
    let seen = agent.seen().into_iter();
    seen.filter(|r| r.headers.get("user-agent").is_some_and(|v| v == "paigasus-gateway-probe")).collect()
}

/// Acceptance criterion 7.
#[tokio::test]
async fn the_number_of_open_probes_is_exactly_max_parallel() {
    let agent = HoldingAgent::start().await;
    let setup = Setup {
        agents: "[agents.probe]\nmax_parallel = 8\ntimeout_ms = 30000".to_owned(),
        ..observed()
    };
    let gateway = TestGateway::start(setup).await;
    gateway.host.serve_probes((1..=50).map(|id| probe_row(ORG, id, &agent.url(), "/ping")).collect());

    wait_until(|| agent.open() == 8).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(agent.open(), 8);
    // One free place: the worker claims one row, not `max_parallel` rows.
    agent.release(1);
    wait_until(|| agent.served() == 1 && agent.open() >= 8).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(agent.open(), 8);

    agent.release(49);
    wait_until(|| gateway.host.reports().len() == 50).await;
    assert_eq!((agent.peak(), agent.served()), (8, 50));
    assert!(gateway.host.claims().iter().all(|c| (1..=8).contains(&c.max)), "{:?}", gateway.host.claims());
}

/// A server on a port that the test can close and open again.
async fn serve_on(port: u16) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let app = axum::Router::new().fallback(|| async { "" });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    (port, task)
}

/// Acceptance criteria 1 and 2.
#[tokio::test]
async fn an_agent_that_stops_and_starts_again_changes_its_result() {
    let (port, server) = serve_on(0).await;
    let gateway = TestGateway::start(observed()).await;
    let url = format!("http://{AGENT_NAME}:{port}/run");
    let row = probe_row(ORG, 1, &url, "/ping");

    gateway.host.serve_probes(vec![row.clone()]);
    wait_until(|| results(&gateway).len() == 1).await;
    server.abort();
    let _ = server.await;
    gateway.host.serve_probes(vec![row.clone()]);
    wait_until(|| results(&gateway).len() == 2).await;
    let (_, server) = serve_on(port).await;
    gateway.host.serve_probes(vec![row]);
    wait_until(|| results(&gateway).len() == 3).await;
    server.abort();

    assert_eq!(results(&gateway), [REACHABLE, not_reachable(pb::AgentProbeFailure::Connect), REACHABLE]);
    assert!(health_reports(&gateway).iter().all(|(prn, h)| prn == &agent_prn(ORG, 1) && h.claim_id == "c-1"));
}

/// Acceptance criterion 3.
#[tokio::test]
async fn a_refused_call_and_a_good_probe_do_not_mix() {
    let agent = TestAgent::start(|seen| match seen.path.as_str() {
        "/ping" => answer(200),
        _ => answer(401),
    })
    .await;
    let gateway = TestGateway::with_agent(observed(), &agent).await;

    assert_eq!(call(&gateway, "bot").await, 502);
    wait_until(|| !credential_reports(&gateway).is_empty()).await;
    gateway.host.serve_probes(vec![probe_row(ORG, 1, &agent.url(), "/ping")]);
    wait_until(|| !results(&gateway).is_empty()).await;
    let refused = (agent_prn(ORG, 1), 1, pb::AgentCredentialResult::Refused);
    assert_eq!(credential_reports(&gateway), std::slice::from_ref(&refused));
    assert_eq!(results(&gateway), [REACHABLE]);
    assert_eq!(gateway.host.reports().len(), 2);

    // With no health path, `/` answers 401: an answer came, and the probe says nothing about the credential.
    gateway.host.serve_probes(vec![probe_row(ORG, 1, &agent.url(), "")]);
    wait_until(|| results(&gateway).len() == 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(credential_reports(&gateway), [refused]);
    assert_eq!(results(&gateway), [REACHABLE, REACHABLE]);
}

/// Acceptance criterion 6.
#[tokio::test]
async fn a_probe_of_a_refused_address_makes_no_connection() {
    let agent = TestAgent::start(|_| answer(200)).await;
    let setup = Setup {
        agents: "[agents.probe]\ntimeout_ms = 1000".to_owned(),
        ..observed()
    };
    let gateway = TestGateway::start(setup).await;
    // A private literal, and an address that only the private target of the other org permits.
    let outside = format!("https://127.0.0.1:{}/run", agent.addr.port());
    gateway
        .host
        .serve_probes(vec![probe_row(ORG, 1, "https://10.1.2.3/run", "/ping"), probe_row(OTHER_ORG, 2, &outside, "/ping")]);

    wait_until(|| results(&gateway).len() == 2).await;
    let refused = not_reachable(pb::AgentProbeFailure::AddressRefused);
    assert_eq!(results(&gateway), [refused, refused]);
    assert!(agent.seen().is_empty());
}

/// Acceptance criterion 6.
#[tokio::test]
async fn a_redirect_of_a_probe_is_not_followed() {
    let second = TestAgent::start(|_| answer(200)).await;
    let location = second.url();
    let first = TestAgent::start(move |_| {
        axum::response::Response::builder()
            .status(302)
            .header("location", &location)
            .body(axum::body::Body::empty())
            .expect("an answer")
    })
    .await;
    let gateway = TestGateway::start(observed()).await;
    gateway.host.serve_probes(vec![probe_row(ORG, 1, &first.url(), "/ping")]);

    wait_until(|| !results(&gateway).is_empty()).await;
    assert_eq!(results(&gateway), [not_reachable(pb::AgentProbeFailure::Redirect)]);
    assert_eq!((first.seen().len(), second.seen().len()), (1, 0));
}

/// Acceptance criterion 9: the worker does not read the route cache and does not load an entry.
#[tokio::test]
async fn the_claim_is_the_source_of_the_probes() {
    let agent = TestAgent::start(|_| answer(200)).await;
    let gateway = TestGateway::start(observed()).await;
    assert!(gateway.host.calls().is_empty());
    gateway.host.serve_probes(vec![probe_row(ORG, 1, &agent.url(), "/ping")]);

    wait_until(|| !results(&gateway).is_empty()).await;
    assert_eq!(results(&gateway), [REACHABLE]);
    assert!(gateway.host.calls().is_empty(), "{:?}", gateway.host.calls());
}

#[tokio::test]
async fn a_probe_has_no_credential_and_is_a_get() {
    let agent = TestAgent::start(|seen| if seen.method == "GET" { answer(200) } else { echo(seen) }).await;
    let gateway = TestGateway::start(observed()).await;
    gateway.host.serve(vec![sealed_route("bot", 1, &agent.url())]);
    gateway.iam.caller("key-a", Who::Key(10, "key-id-a", org_prn(ORG)));
    gateway.iam.grant(10, &agent_prn(ORG, 1));
    assert_eq!(call(&gateway, "bot").await, 200);
    assert!(agent.seen()[0].headers.contains_key("authorization"), "the call has the credential");

    gateway.host.serve_probes(vec![probe_row(ORG, 1, &agent.url(), "/ping"), probe_row(ORG, 1, &agent.url(), "")]);
    wait_until(|| results(&gateway).len() == 2).await;
    assert_eq!(results(&gateway), [REACHABLE, REACHABLE]);

    let probes = probes_seen(&agent);
    assert_eq!(probes.len(), 2);
    assert_eq!(agent.seen().len(), 3, "each request of the worker has the user-agent of a probe");
    for probe in probes {
        assert_eq!((probe.method.as_str(), probe.body.len()), ("GET", 0));
        assert!(!probe.headers.contains_key("authorization") && !probe.headers.contains_key("cookie"), "{:?}", probe.headers);
    }
}

#[tokio::test]
async fn a_gateway_that_is_not_ready_makes_no_claim() {
    let setup = Setup {
        agents: "denied_targets = [\"never.example.test\"]".to_owned(),
        ready: false,
        ..observed()
    };
    let names = Names::new();
    let gateway = TestGateway::start_with(setup, Arc::clone(&names)).await;
    // 10 ticks and more.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(gateway.host.claims().is_empty(), "{:?}", gateway.host.claims());

    names.set("never.example.test", "192.0.2.7");
    wait_until(|| !gateway.host.claims().is_empty()).await;
}

#[tokio::test]
async fn a_host_that_the_deny_list_holds_back_gives_no_report() {
    let held = TestAgent::start(|_| answer(200)).await;
    let control = TestAgent::start(|_| answer(200)).await;
    // The name of the usage store does not resolve, so each target on its port can be the store.
    let setup = Setup {
        agents: format!(
            "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"postgres://u:p@usage-db.invalid:{}/usage\"",
            held.addr.port()
        ),
        ..observed()
    };
    let gateway = TestGateway::start(setup).await;
    gateway.host.serve_probes(vec![probe_row(ORG, 1, &held.url(), "/ping"), probe_row(ORG, 2, &control.url(), "/ping")]);

    wait_until(|| !results(&gateway).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(health_reports(&gateway).iter().map(|r| r.0.clone()).collect::<Vec<_>>(), [agent_prn(ORG, 2)]);
    assert!(held.seen().is_empty());
}

#[tokio::test]
async fn a_row_of_another_org_gets_no_probe() {
    let foreign = TestAgent::start(|_| answer(200)).await;
    let control = TestAgent::start(|_| answer(200)).await;
    let gateway = TestGateway::start(observed()).await;
    let mut bad = probe_row(ORG, 1, &foreign.url(), "/ping");
    bad.agent_prn = agent_prn(OTHER_ORG, 1);
    gateway.host.serve_probes(vec![bad, probe_row(ORG, 2, &control.url(), "/ping")]);

    wait_until(|| !results(&gateway).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(health_reports(&gateway).iter().map(|r| r.0.clone()).collect::<Vec<_>>(), [agent_prn(ORG, 2)]);
    assert!(foreign.seen().is_empty());
}
