// SPDX-License-Identifier: Apache-2.0

//! The detection probe of the external agents (SMA-1052, spec SMA-1038 section 10.3): it asks a fixed list
//! of paths and gives the answers to the classifier of `paigasus-gateway-core`.
//!
//! The result is for display only. No value of it reaches a route, a grant, a limit or a request to IAM.
//!
//! **One run makes at most one request for each path of [`PATHS`]**, one after the other. A request with no
//! answer ends the run. So an agent with no connection gets one request.
//!
//! **An unclear run gives no report.** The agent host replaces its stored result with each report. So a short
//! fault of the agent must not replace a good result with `unknown`, and it must not remove a stored version.
//! After a fault, a run gives a report only for a signal with a high confidence, and only when it has a version
//! or when each document had a final answer. No rule reads [`OK`] and [`VERSION`] yet, so a fault there does
//! not count.

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_gateway_core::framework::{Answer, Answers, Classification, Confidence, Signals, classify};

use crate::domain::agent_probe::{AgentFetcher, AgentProber, Fetched, Observation, ProbeEnd, ProbeKind, ProbeWork};

const HELIKON_MARKER: &str = "/.well-known/paigasus-helikon.json";
const OPENAPI: &str = "/openapi.json";
const INFO: &str = "/info";
const CARD: &str = "/.well-known/agent-card.json";
const CARD_LEGACY: &str = "/.well-known/agent.json";
const PING: &str = "/ping";
const HEALTH: &str = "/health";
const DOCS: &str = "/docs";
const OK: &str = "/ok";
const VERSION: &str = "/version";

/// The fixed list of the spec, in the order of the requests. `true`: the run reads the body too. The
/// documents with the strong signals come first. No rule reads `/ok` and `/version` yet, so they come last
/// and only their status is read.
pub const PATHS: [(&str, bool); 10] = [
    (HELIKON_MARKER, true),
    (OPENAPI, true),
    (INFO, true),
    (CARD, true),
    (CARD_LEGACY, true),
    (PING, false),
    (HEALTH, false),
    (DOCS, false),
    (OK, false),
    (VERSION, false),
];

/// The detection probe of one agent.
pub struct FrameworkProber {
    fetcher: Arc<dyn AgentFetcher>,
}

impl FrameworkProber {
    #[must_use]
    pub fn new(fetcher: Arc<dyn AgentFetcher>) -> Self {
        Self { fetcher }
    }
}

#[async_trait]
impl AgentProber for FrameworkProber {
    fn kind(&self) -> ProbeKind {
        ProbeKind::Detection
    }

    fn ready(&self) -> bool {
        self.fetcher.ready()
    }

    async fn probe(&self, work: &ProbeWork) -> ProbeEnd {
        let mut got: Vec<(&str, u16, Vec<u8>)> = Vec::with_capacity(PATHS.len());
        let mut fault = None;
        for (path, read_body) in PATHS {
            let counts = !matches!(path, OK | VERSION);
            match self.fetcher.fetch(work, path, read_body).await {
                Fetched::Answer { status, .. } if is_temporary(status) => {
                    if counts {
                        fault = fault.or(Some("temporary-status"));
                    }
                }
                Fetched::Answer { status, body } => got.push((path, status, body)),
                Fetched::Failed(failure) => {
                    if counts {
                        fault = fault.or(Some(failure.code()));
                    }
                    break;
                }
                Fetched::GatewayNotReady => return ProbeEnd::SKIPPED,
            }
        }
        let found = classify_answers(&got);
        let each_document = PATHS.iter().filter(|(_, read_body)| *read_body).all(|(path, _)| got.iter().any(|(p, ..)| p == path));
        let strong = found.detected.as_ref().is_some_and(|d| d.confidence == Confidence::High && (d.version.is_some() || each_document));
        if let Some(code) = fault
            && !strong
        {
            return ProbeEnd {
                result: "incomplete",
                code,
                observation: None,
            };
        }
        let (result, code) = match &found.detected {
            Some(detected) => ("identified", detected.framework.id()),
            None => ("unknown", "unknown"),
        };
        ProbeEnd {
            result,
            code,
            observation: Some(Observation::Framework {
                claim_id: work.claim_id.clone(),
                found,
            }),
        }
    }
}

/// A status that can come from a short fault of the agent or of a proxy before it. It shows neither that a
/// path exists nor that it does not exist. 501 is a final answer.
fn is_temporary(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502..=599)
}

/// The one classification of a run, over all its signals.
fn classify_answers(got: &[(&str, u16, Vec<u8>)]) -> Classification {
    let at = |path: &str| got.iter().find(|(p, ..)| *p == path).map(|(_, status, body)| Answer { status: *status, body });
    classify(&Signals {
        answers: Answers {
            ping: at(PING),
            health: at(HEALTH),
            docs: at(DOCS),
            openapi: at(OPENAPI),
            info: at(INFO),
            ok: at(OK),
            helikon_marker: at(HELIKON_MARKER),
            agent_card: at(CARD),
            agent_card_legacy: at(CARD_LEGACY),
        },
        ..Signals::default()
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use paigasus_gateway_core::framework::Framework;
    use uuid::Uuid;

    use super::*;
    use crate::domain::agent_probe::ProbeFailure;
    use crate::test_support::ORG_A;

    enum Step {
        Status(u16, &'static str),
        Fail(ProbeFailure),
        NotReady,
    }

    /// Each path that is not in the map answers 404.
    struct FakeAgent {
        steps: BTreeMap<&'static str, Step>,
        asked: Mutex<Vec<(&'static str, bool)>>,
    }

    #[async_trait]
    impl AgentFetcher for FakeAgent {
        fn ready(&self) -> bool {
            true
        }

        async fn fetch(&self, _: &ProbeWork, path: &'static str, read_body: bool) -> Fetched {
            self.asked.lock().expect("the lock").push((path, read_body));
            match self.steps.get(path) {
                None => Fetched::Answer { status: 404, body: Vec::new() },
                Some(Step::Status(status, body)) => Fetched::Answer {
                    status: *status,
                    body: body.as_bytes().to_vec(),
                },
                Some(Step::Fail(failure)) => Fetched::Failed(*failure),
                Some(Step::NotReady) => Fetched::GatewayNotReady,
            }
        }
    }

    /// The end of a run, and the number of its requests.
    async fn run(steps: impl IntoIterator<Item = (&'static str, Step)>) -> (ProbeEnd, usize) {
        let agent = Arc::new(FakeAgent {
            steps: steps.into_iter().collect(),
            asked: Mutex::default(),
        });
        let work = ProbeWork {
            org: ORG_A,
            agent_id: Uuid::from_u128(1),
            url: "https://agent.example.test/run".to_owned(),
            health_path: None,
            generation: 1,
            claim_id: "claim".to_owned(),
        };
        let end = FrameworkProber::new(Arc::clone(&agent) as _).probe(&work).await;
        let asked = agent.asked.lock().expect("the lock").clone();
        assert!(asked == PATHS[..asked.len()], "{asked:?}");
        (end, asked.len())
    }

    fn found(end: &ProbeEnd) -> Option<(Framework, Confidence)> {
        match end.observation.as_ref()? {
            Observation::Framework { claim_id, found } => {
                assert_eq!(claim_id, "claim");
                found.detected.as_ref().map(|d| (d.framework, d.confidence))
            }
            other => panic!("not a framework observation: {other:?}"),
        }
    }

    const MARKER: Step = Step::Status(200, r#"{"framework":"helikon","version":"0.9.14"}"#);

    #[test]
    fn the_paths_are_the_list_of_the_spec() {
        let mut paths = PATHS.map(|(path, _)| path);
        paths.sort_unstable();
        let mut spec = [
            "/.well-known/agent-card.json",
            "/.well-known/agent.json",
            "/openapi.json",
            "/docs",
            "/ping",
            "/health",
            "/info",
            "/ok",
            "/version",
            "/.well-known/paigasus-helikon.json",
        ];
        spec.sort_unstable();
        assert_eq!(paths, spec);
        for path in ["/docs", "/ping", "/health"] {
            assert!(PATHS.contains(&(path, false)), "only the status of {path}");
        }
    }

    #[tokio::test]
    async fn a_run_gives_one_result_over_all_answers() {
        let (end, requests) = run([(HELIKON_MARKER, MARKER), (PING, Step::Status(200, ""))]).await;
        assert_eq!((end.result, end.code, requests), ("identified", "helikon", 10));
        let Some(Observation::Framework { found, .. }) = end.observation else { panic!("a report") };
        let rules: Vec<_> = found.evidence.iter().map(|e| e.rule).collect();
        assert_eq!(rules, ["helikon.marker", "helikon.paths.ping-only"]);
    }

    #[tokio::test]
    async fn final_answers_with_no_signal_are_unknown() {
        for status in [200, 302, 401, 403, 404, 501] {
            let (end, requests) = run(PATHS.map(|(path, _)| (path, Step::Status(status, "{}")))).await;
            assert_eq!((end.result, requests, found(&end)), ("unknown", 10, None), "{status}");
            assert!(end.observation.is_some(), "{status}");
        }
    }

    /// A short fault gives no report, so the agent host keeps its result. No answer also ends the run.
    #[tokio::test]
    async fn a_fault_gives_no_report() {
        for status in [408, 429, 500, 502, 503, 504, 521, 529] {
            let (end, requests) = run([(HELIKON_MARKER, Step::Status(status, ""))]).await;
            assert_eq!((end.result, end.code, end.observation, requests), ("incomplete", "temporary-status", None, 10), "{status}");
        }
        for failure in [ProbeFailure::Connect, ProbeFailure::Timeout, ProbeFailure::AddressRefused] {
            let (end, requests) = run([(HELIKON_MARKER, Step::Fail(failure))]).await;
            assert_eq!((end.result, end.code, end.observation, requests), ("incomplete", failure.code(), None, 1));
        }
        // The answers so far are also the answers of a different framework.
        let (end, requests) = run([(PING, Step::Status(200, "")), (OPENAPI, Step::Status(200, "{}")), (DOCS, Step::Fail(ProbeFailure::Timeout))]).await;
        assert_eq!((end.result, end.code, end.observation, requests), ("incomplete", "timeout", None, 8));
    }

    /// No rule reads `/ok` and `/version`, so a fault there cannot hide a result.
    #[tokio::test]
    async fn a_fault_on_a_path_that_no_rule_reads_changes_nothing() {
        let (end, requests) = run([
            (PING, Step::Status(200, "")),
            (OPENAPI, Step::Status(200, "{}")),
            (DOCS, Step::Status(200, "")),
            (OK, Step::Status(503, "")),
            (VERSION, Step::Fail(ProbeFailure::Timeout)),
        ])
        .await;
        assert_eq!((end.result, found(&end), requests), ("identified", Some((Framework::Strands, Confidence::Medium)), 10));
    }

    #[tokio::test]
    async fn a_strong_signal_before_a_fault_gives_a_report() {
        let (end, requests) = run([(HELIKON_MARKER, MARKER), (OPENAPI, Step::Fail(ProbeFailure::Timeout))]).await;
        assert_eq!((end.result, found(&end), requests), ("identified", Some((Framework::Helikon, Confidence::High)), 2));
    }

    /// A path that always has a fault does not hide a strong signal of a different path.
    #[tokio::test]
    async fn a_strong_signal_after_a_temporary_status_gives_a_report() {
        let info = Step::Status(200, r#"{"langgraph_py_version":"1.0.5"}"#);
        let (end, requests) = run([(HELIKON_MARKER, Step::Status(500, "")), (INFO, info)]).await;
        assert_eq!((end.result, found(&end), requests), ("identified", Some((Framework::LangGraph, Confidence::High)), 10));
    }

    /// The agent host replaces its result, so a report with no version can remove the stored version. That is
    /// correct only when each document had a final answer.
    #[tokio::test]
    async fn a_strong_signal_with_no_version_needs_each_document() {
        const TITLE: Step = Step::Status(200, r#"{"info":{"title":"LangSmith Agent Server"}}"#);
        for (fault, requests) in [(Step::Fail(ProbeFailure::Timeout), 3), (Step::Status(503, ""), 10)] {
            let (end, got) = run([(OPENAPI, TITLE), (INFO, fault)]).await;
            assert_eq!((end.result, end.observation, got), ("incomplete", None, requests));
        }
        let (end, requests) = run([(OPENAPI, TITLE), (INFO, Step::Status(401, "")), (DOCS, Step::Status(500, ""))]).await;
        assert_eq!((end.result, found(&end), requests), ("identified", Some((Framework::LangGraph, Confidence::High)), 10));
    }

    #[tokio::test]
    async fn a_fault_of_the_gateway_is_no_result() {
        let (end, requests) = run([(HELIKON_MARKER, MARKER), (INFO, Step::NotReady)]).await;
        assert_eq!((end, requests), (ProbeEnd::SKIPPED, 3));
    }
}
