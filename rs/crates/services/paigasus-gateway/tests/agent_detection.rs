// SPDX-License-Identifier: Apache-2.0

//! SMA-1052: the detection probe of the external agents, from the claim to the report. The agents and the
//! agent host here are fakes. Acceptance criterion 8 (the declared value) is a test of the agent host.

mod support;

use std::collections::BTreeSet;
use std::time::Duration;

use axum::body::Body;
use axum::response::Response;
use paigasus_gateway::application::agent_reports::ReportTimes;
use paigasus_gateway::runtime::ObserverTimes;
use paigasus_proto::paigasus::agents::v1 as pb;
use pb::AgentFrameworkConfidence::{High, Unspecified};
use pb::agent_observation_report::Observation;
use serde_json::{Value, json};
use support::agent_host::{detection_row, probe_row};
use support::agent_proxy::{AGENT_NAME, HoldingAgent, ORG, OTHER_ORG, Setup, TestAgent, TestGateway, agent_prn, input, request, send};

const HELIKON_MARKER: &str = "/.well-known/paigasus-helikon.json";
const CARD: &str = "/.well-known/agent-card.json";
/// The list of the spec, section 10.3.
const PATHS: [&str; 10] = [
    HELIKON_MARKER,
    "/openapi.json",
    "/info",
    CARD,
    "/.well-known/agent.json",
    "/ping",
    "/health",
    "/docs",
    "/ok",
    "/version",
];

fn observed() -> Setup {
    Setup {
        observe: Some(ObserverTimes {
            tick: Duration::from_millis(50),
            first_delay_max: Duration::ZERO,
            report: ReportTimes {
                flush_after: Duration::from_millis(20),
                ..ReportTimes::default()
            },
            ..ObserverTimes::default()
        }),
        ..Setup::default()
    }
}

async fn wait_until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the condition comes true");
}

fn status(status: u16) -> Response {
    Response::builder().status(status).body(Body::empty()).expect("an answer")
}

fn document(body: impl Into<Body>) -> Response {
    Response::builder().header("content-type", "application/json").body(body.into()).expect("an answer")
}

/// An agent that answers 404 for each path that is not in `documents`.
async fn agent_with(documents: Vec<(&'static str, Value)>) -> TestAgent {
    TestAgent::start(move |seen| match documents.iter().find(|(path, _)| *path == seen.path) {
        Some((_, body)) => document(body.to_string()),
        None => status(404),
    })
    .await
}

fn frameworks(gateway: &TestGateway) -> Vec<(String, pb::AgentFrameworkObservation)> {
    gateway
        .host
        .reports()
        .into_iter()
        .filter_map(|report| match report.observation {
            Some(Observation::Framework(found)) => Some((report.agent_prn, found)),
            _ => None,
        })
        .collect()
}

/// The one report of a detection of `agent`.
async fn detect(agent: &TestAgent) -> pb::AgentFrameworkObservation {
    let gateway = TestGateway::start(observed()).await;
    gateway.host.serve_probes(vec![detection_row(ORG, 1, &agent.url())]);
    wait_until(|| !frameworks(&gateway).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut reports = frameworks(&gateway);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let (prn, found) = reports.remove(0);
    assert_eq!((prn, found.claim_id.as_str()), (agent_prn(ORG, 1), "d-1"));
    found
}

fn summary(found: &pb::AgentFrameworkObservation) -> (&str, &str, pb::AgentFrameworkConfidence) {
    (&found.framework, &found.version, found.confidence())
}

fn rules(found: &pb::AgentFrameworkObservation) -> Vec<&str> {
    found.evidence.iter().map(|e| e.rule_id.as_str()).collect()
}

/// Acceptance criterion 1.
#[tokio::test]
async fn a_helikon_agent_is_identified_by_its_openapi_document_and_by_its_marker() {
    let openapi = json!({"openapi": "3.1.0", "info": {"title": "Paigasus Helikon Agent Server", "version": "0.5.14"}});
    let marker = json!({"framework": "helikon", "version": "0.9.14"});

    let found = detect(&agent_with(vec![("/openapi.json", openapi.clone())]).await).await;
    assert_eq!((found.framework.as_str(), found.confidence()), ("helikon", High));
    assert_eq!(rules(&found), ["helikon.openapi.title"]);

    let found = detect(&agent_with(vec![(HELIKON_MARKER, marker.clone())]).await).await;
    assert_eq!(summary(&found), ("helikon", "0.9.14", High));
    assert_eq!(rules(&found), ["helikon.marker"]);

    // The two signals are in one report.
    let found = detect(&agent_with(vec![("/openapi.json", openapi), (HELIKON_MARKER, marker)]).await).await;
    assert_eq!(rules(&found), ["helikon.marker", "helikon.openapi.title"]);
}

/// Acceptance criterion 2. The documents are synthetic, with the fields that the rule table names.
#[tokio::test]
async fn a_langgraph_agent_server_is_identified() {
    let agent = agent_with(vec![
        ("/openapi.json", json!({"openapi": "3.1.0", "info": {"title": "LangSmith Agent Server", "version": "0.1.0"}})),
        ("/info", json!({"version": "0.7.0", "langgraph_py_version": "1.0.5"})),
        ("/ok", json!({"ok": true})),
        ("/docs", json!({})),
    ])
    .await;
    let found = detect(&agent).await;
    assert_eq!(summary(&found), ("langgraph", "1.0.5", High));
    assert!(rules(&found).contains(&"langgraph.info.py-version"), "{found:?}");
}

/// Acceptance criterion 3.
#[tokio::test]
async fn a_fastapi_agent_with_no_marker_is_unknown() {
    let agent = agent_with(vec![
        ("/openapi.json", json!({"openapi": "3.1.0", "info": {"title": "FastAPI", "version": "0.1.0"}})),
        ("/docs", json!({})),
    ])
    .await;
    let found = detect(&agent).await;
    assert_eq!((summary(&found), found.evidence.len()), (("unknown", "", Unspecified), 0));
}

/// Acceptance criterion 4: no URL of an answer is a target.
#[tokio::test]
async fn a_url_in_a_card_is_never_called() {
    let other = TestAgent::start(|_| status(200)).await;
    let elsewhere = format!("http://{AGENT_NAME}:{}/keys", other.addr.port());
    let card = json!({
        "name": "an agent",
        "url": elsewhere,
        "jku": elsewhere,
        "signatures": [{"protected": "e30", "signature": "", "header": {"jku": elsewhere}}],
        "capabilities": {"extensions": [{"uri": "https://paigasus.io/extensions/helikon/v1"}]},
    });
    let agent = agent_with(vec![(CARD, card)]).await;
    let found = detect(&agent).await;
    assert_eq!((found.framework.as_str(), rules(&found)), ("helikon", vec!["helikon.card.extension"]));
    assert_eq!((agent.seen().len(), other.seen().len()), (10, 0));
}

/// Acceptance criterion 5: no redirect is followed, and a refused address gets no connection.
#[tokio::test]
async fn a_redirect_is_not_followed_and_a_private_address_gets_no_request() {
    let other = TestAgent::start(|_| status(200)).await;
    let location = format!("http://127.0.0.1:{}/", other.addr.port());
    let agent = TestAgent::start(move |_| Response::builder().status(302).header("location", &location).body(Body::empty()).expect("an answer")).await;
    let found = detect(&agent).await;
    assert_eq!(summary(&found), ("unknown", "", Unspecified));
    assert_eq!((agent.seen().len(), other.seen().len()), (10, 0));

    // The private target of `ORG` does not permit the address for the other org.
    let gateway = TestGateway::start(observed()).await;
    let refused = format!("https://127.0.0.1:{}/run", other.addr.port());
    gateway.host.serve_probes(vec![
        detection_row(OTHER_ORG, 2, &refused),
        detection_row(ORG, 3, "https://10.1.2.3/run"),
        detection_row(ORG, 1, &agent.url()),
    ]);
    wait_until(|| !frameworks(&gateway).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reported: Vec<_> = frameworks(&gateway).into_iter().map(|(prn, _)| prn).collect();
    assert_eq!(reported, [agent_prn(ORG, 1)]);
    assert!(other.seen().is_empty());
}

/// Acceptance criteria 6 and 9: one `GET` for each path of the list, and nothing of a caller.
#[tokio::test]
async fn one_detection_sends_ten_plain_get_requests() {
    let agent = TestAgent::start(|_| status(200)).await;
    detect(&agent).await;
    let seen = agent.seen();
    assert_eq!(seen.len(), PATHS.len());
    assert_eq!(seen.iter().map(|r| r.path.as_str()).collect::<BTreeSet<_>>(), PATHS.into());
    for request in &seen {
        assert_eq!((request.method.as_str(), request.body.len()), ("GET", 0));
        let names: BTreeSet<_> = request.headers.keys().map(|name| name.as_str()).collect();
        assert_eq!(names, ["accept", "host", "user-agent"].into(), "{}", request.path);
        assert_eq!(request.headers["user-agent"], "paigasus-gateway-probe");
    }
}

/// Acceptance criterion 7: the body over the limit gives no signal, and the run goes on.
#[tokio::test]
async fn an_answer_over_the_size_limit_gives_no_signal() {
    let agent = TestAgent::start(|seen| match seen.path.as_str() {
        HELIKON_MARKER => {
            let pad = " ".repeat(paigasus_gateway_core::framework::MAX_BODY_BYTES);
            document(format!(r#"{{"framework":"helikon","version":"0.9.14"}}{pad}"#))
        }
        // An endless body: the gateway stops to read at the limit.
        "/openapi.json" => document(Body::from_stream(futures::stream::repeat_with(|| Ok::<_, std::io::Error>(vec![b' '; 65_536])))),
        "/info" => document(r#"{"langgraph_py_version":"1.0.5"}"#),
        _ => status(404),
    })
    .await;
    let found = detect(&agent).await;
    assert_eq!(rules(&found), ["langgraph.info.py-version"]);
    assert_eq!(agent.seen().len(), 10);
}

/// A short fault keeps the result that the agent host has.
#[tokio::test]
async fn an_agent_with_a_short_fault_gets_one_request_and_no_report() {
    let agent = TestAgent::start(|_| status(503)).await;
    let good = agent_with(vec![]).await;
    let gateway = TestGateway::start(observed()).await;
    gateway.host.serve_probes(vec![detection_row(ORG, 1, &agent.url())]);
    wait_until(|| !agent.seen().is_empty()).await;
    gateway.host.serve_probes(vec![detection_row(ORG, 2, &good.url())]);
    wait_until(|| !frameworks(&gateway).is_empty()).await;
    assert_eq!(frameworks(&gateway).iter().map(|r| r.0.clone()).collect::<Vec<_>>(), [agent_prn(ORG, 2)]);
    assert_eq!(agent.seen().len(), 1);
}

/// Open detections take no place of a health probe and of a call.
#[tokio::test]
async fn slow_detections_do_not_stop_a_health_probe_or_a_call() {
    let slow = HoldingAgent::start().await;
    let agent = TestAgent::start(support::agent_proxy::echo).await;
    let setup = Setup {
        agents: "[agents.probe]\nmax_parallel = 1".to_owned(),
        ..observed()
    };
    let gateway = TestGateway::with_agent(setup, &agent).await;
    let mut due: Vec<_> = (10..30).map(|id| detection_row(ORG, id, &slow.url())).collect();
    due.push(probe_row(ORG, 1, &agent.url(), "/ping"));
    gateway.host.serve_probes(due);

    // The constant limit of the detection worker.
    wait_until(|| slow.open() == 4).await;
    wait_until(|| gateway.host.reports().iter().any(|r| matches!(r.observation, Some(Observation::Health(_))))).await;
    let call = request("POST", "/agents/bot/ag-ui", "key-a", &[("content-type", "application/json")], input("t").to_string());
    assert_eq!(send(&gateway, call).await.status.as_u16(), 200);
    assert_eq!((slow.peak(), frameworks(&gateway).len()), (4, 0));
}

#[tokio::test]
async fn the_setting_stops_only_the_detection() {
    let agent = TestAgent::start(|_| status(200)).await;
    let setup = Setup {
        agents: "[agents.probe]\ndetection = false".to_owned(),
        ..observed()
    };
    let gateway = TestGateway::start(setup).await;
    gateway.host.serve_probes(vec![detection_row(ORG, 1, &agent.url()), probe_row(ORG, 1, &agent.url(), "/ping")]);
    wait_until(|| !gateway.host.reports().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(frameworks(&gateway).is_empty());
    assert!(gateway.host.claims().iter().all(|c| c.kinds == [pb::AgentProbeKind::Health as i32]));
    assert_eq!(agent.seen().len(), 1);
}
