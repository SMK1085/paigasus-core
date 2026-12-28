// SPDX-License-Identifier: Apache-2.0
//! The framework classifier against its fixtures (SMA-1051).

use std::collections::BTreeSet;
use std::path::PathBuf;

use paigasus_gateway_core::framework::{AgUi, Answer, Answers, ApprovalFormat, Classification, Confidence, Framework, RULES, Signals, classify};
use serde_json::{Value, json};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/framework")
}

fn read(kind: &str, rule: &str) -> Option<Value> {
    let text = std::fs::read_to_string(root().join(kind).join(format!("{rule}.json"))).ok()?;
    Some(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{kind}/{rule}: {e}")))
}

/// The one matching fixture of a rule, with the directory it is in.
fn matching(rule: &str) -> (&'static str, Value) {
    match (read("captured", rule), read("synthetic", rule)) {
        (Some(v), None) => ("captured", v),
        (None, Some(v)) => ("synthetic", v),
        (c, s) => panic!("{rule}: one matching fixture is necessary, captured={} synthetic={}", c.is_some(), s.is_some()),
    }
}

/// Owns the bytes that [`Signals`] borrows.
struct Fixture {
    answers: Vec<Option<(u16, Vec<u8>)>>,
    events: Vec<Vec<u8>>,
    user_agents: Vec<String>,
    comment_period_ms: Option<u64>,
    stainless_lang: Option<String>,
    stainless_package_version: Option<String>,
}

const ANSWER_KEYS: [&str; 9] = ["ping", "health", "docs", "openapi", "info", "ok", "helikon_marker", "agent_card", "agent_card_legacy"];

impl Fixture {
    fn new(fixture: &Value) -> Self {
        let signals = &fixture["signals"];
        for key in signals.as_object().expect("signals").keys() {
            assert!(
                ["answers", "events", "user_agents", "comment_period_ms", "stainless_lang", "stainless_package_version"].contains(&key.as_str()),
                "unknown key {key}"
            );
        }
        for key in signals["answers"].as_object().into_iter().flatten().map(|(k, _)| k) {
            assert!(ANSWER_KEYS.contains(&key.as_str()), "unknown answer {key}");
        }
        let text = |v: &Value| v.as_str().map(str::to_owned);
        Fixture {
            answers: ANSWER_KEYS
                .iter()
                .map(|k| {
                    let a = signals["answers"].get(k)?;
                    let status = u16::try_from(a["status"].as_u64().expect("status")).expect("u16");
                    Some((status, a.get("body").map(|b| b.to_string().into_bytes()).unwrap_or_default()))
                })
                .collect(),
            events: signals["events"].as_array().into_iter().flatten().map(|e| e.to_string().into_bytes()).collect(),
            user_agents: signals["user_agents"].as_array().into_iter().flatten().filter_map(text).collect(),
            comment_period_ms: signals["comment_period_ms"].as_u64(),
            stainless_lang: text(&signals["stainless_lang"]),
            stainless_package_version: text(&signals["stainless_package_version"]),
        }
    }

    fn classify(&self) -> Classification {
        let answer = |i: usize| self.answers[i].as_ref().map(|(status, body)| Answer { status: *status, body });
        let events: Vec<&[u8]> = self.events.iter().map(Vec::as_slice).collect();
        let user_agents: Vec<&str> = self.user_agents.iter().map(String::as_str).collect();
        classify(&Signals {
            answers: Answers {
                ping: answer(0),
                health: answer(1),
                docs: answer(2),
                openapi: answer(3),
                info: answer(4),
                ok: answer(5),
                helikon_marker: answer(6),
                agent_card: answer(7),
                agent_card_legacy: answer(8),
            },
            ag_ui: AgUi {
                events: &events,
                comment_period_ms: self.comment_period_ms,
                ..AgUi::default()
            },
            user_agents: &user_agents,
            stainless_lang: self.stainless_lang.as_deref(),
            stainless_package_version: self.stainless_package_version.as_deref(),
            ..Signals::default()
        })
    }
}

fn run(fixture: &Value) -> Classification {
    Fixture::new(fixture).classify()
}

fn run_signals(signals: Value) -> Classification {
    run(&json!({ "signals": signals }))
}

fn rule_ids(c: &Classification) -> Vec<&'static str> {
    c.evidence.iter().map(|e| e.rule).collect()
}

fn detected(c: &Classification) -> Option<(Framework, Confidence, Option<&str>)> {
    c.detected.as_ref().map(|d| (d.framework, d.confidence, d.version.as_deref()))
}

#[test]
fn each_rule_has_a_fixture_that_matches() {
    for rule in RULES {
        let (dir, fixture) = matching(rule.id);
        assert_eq!(fixture["rule"], rule.id);
        assert_eq!(fixture["provenance"], dir, "{}: the provenance is not the directory", rule.id);
        assert_eq!(fixture["capture_date"].is_string(), dir == "captured", "{}", rule.id);
        assert_eq!(fixture["framework_version"].is_string(), dir == "captured", "{}", rule.id);
        assert!(fixture["source"].as_array().is_some_and(|s| !s.is_empty()), "{}: no source", rule.id);
        let c = run(&fixture);
        assert!(rule_ids(&c).contains(&rule.id), "{}: {c:?}", rule.id);
        let d = c.detected.as_ref().unwrap_or_else(|| panic!("{}: unknown, {c:?}", rule.id));
        assert_eq!(d.framework, rule.framework, "{}", rule.id);
        assert!(d.confidence >= rule.confidence, "{}", rule.id);
    }
}

#[test]
fn each_rule_has_a_near_fixture_that_does_not_match() {
    for rule in RULES {
        let fixture = read("near", rule.id).unwrap_or_else(|| panic!("{}: no near fixture", rule.id));
        assert_eq!(fixture["rule"], rule.id);
        assert_eq!(fixture["provenance"], "synthetic");
        let c = run(&fixture);
        assert!(!rule_ids(&c).contains(&rule.id), "{}: {c:?}", rule.id);
    }
}

#[test]
fn no_fixture_is_without_a_rule() {
    let ids: BTreeSet<&str> = RULES.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), RULES.len(), "a rule id is used two times");
    for kind in ["captured", "synthetic", "near"] {
        for entry in std::fs::read_dir(root().join(kind)).expect("dir") {
            let path = entry.expect("entry").path();
            let id = path.file_stem().and_then(|s| s.to_str()).expect("name");
            assert!(ids.contains(id), "{kind}/{id} has no rule");
        }
    }
}

#[test]
fn the_helikon_openapi_title_gives_helikon_high() {
    let c = run(&matching("helikon.openapi.title").1);
    assert_eq!(detected(&c), Some((Framework::Helikon, Confidence::High, None)));
}

#[test]
fn the_langgraph_info_gives_langgraph_high_with_its_version() {
    let c = run(&matching("langgraph.info.py-version").1);
    assert_eq!(detected(&c), Some((Framework::LangGraph, Confidence::High, Some("1.3.6"))));
}

#[test]
fn the_captured_strands_user_agent_gives_the_version() {
    let c = run(&matching("strands.user-agent").1);
    assert_eq!(detected(&c), Some((Framework::Strands, Confidence::Medium, Some("1.71.0"))));
}

#[test]
fn a_vendor_sdk_alone_gives_unknown() {
    for ua in [
        "OpenAI/Python 3.76.1",
        "AsyncOpenAI/Python 3.76.1",
        "Anthropic/Python 2.25.0",
        "AsyncAnthropic/Python 2.25.0",
        "OpenAI/JS 6.1.0",
        "Anthropic/JS 0.70.0",
        "python-httpx/0.29.0",
    ] {
        let c = run_signals(json!({ "user_agents": [ua], "stainless_lang": "python", "stainless_package_version": "2.25.0" }));
        assert_eq!(c, Classification::default(), "{ua}");
    }
}

#[test]
fn a_card_with_no_marker_gives_unknown() {
    let card = json!({
        "protocolVersion": "0.3.0",
        "name": "Invoice agent",
        "description": "Built with LangGraph and Strands, not a marker",
        "version": "1.0.0",
        "capabilities": { "streaming": true, "extensions": [{ "uri": "https://example.com/ext/v1" }] },
        "skills": [{ "id": "invoice", "tags": ["finance"] }]
    });
    let c = run_signals(json!({ "answers": { "agent_card": { "status": 200, "body": card } } }));
    assert_eq!(c, Classification::default());
}

#[test]
fn a_card_that_did_not_answer_2xx_is_no_signal() {
    let (_, mut fixture) = matching("langgraph.card.extension");
    fixture["signals"]["answers"]["agent_card"]["status"] = json!(404);
    assert_eq!(run(&fixture), Classification::default());
}

#[test]
fn no_signal_gives_unknown() {
    assert_eq!(classify(&Signals::default()), Classification::default());
}

#[test]
fn a_higher_confidence_has_priority() {
    let c = run_signals(json!({
        "answers": { "info": { "status": 200, "body": { "langgraph_py_version": "1.3.6" } } },
        "user_agents": ["AsyncAnthropic/Python 2.25.0 strands-agents/1.71.0"]
    }));
    assert_eq!(detected(&c), Some((Framework::LangGraph, Confidence::High, Some("1.3.6"))));
    assert_eq!(rule_ids(&c), ["langgraph.info.py-version", "strands.user-agent"]);
}

#[test]
fn two_frameworks_with_one_confidence_give_unknown_with_both_in_the_evidence() {
    let c = run_signals(json!({ "user_agents": ["strands-agents/1.71.0", "langchain-anthropic/1.9.3"] }));
    assert_eq!(c.detected, None);
    let frameworks: Vec<Framework> = c.evidence.iter().map(|e| e.framework).collect();
    assert_eq!(frameworks, [Framework::Strands, Framework::LangChain]);
}

/// The owner's rule: LangChain and LangGraph evidence with no other framework is LangGraph. A
/// LangGraph agent sends the LangChain token on a model call.
#[test]
fn a_langgraph_path_and_a_langchain_user_agent_give_langgraph() {
    let mut fixture = matching("langgraph.paths.health-openapi-docs").1;
    fixture["signals"]["user_agents"] = json!(["langchain-anthropic/1.9.3"]);
    let c = run(&fixture);
    // The version of the LangChain token is not a LangGraph version.
    assert_eq!(detected(&c), Some((Framework::LangGraph, Confidence::Medium, None)));
    assert_eq!(rule_ids(&c), ["langgraph.paths.health-openapi-docs", "langchain.user-agent.anthropic"]);
    assert!(c.evidence.iter().any(|e| e.framework == Framework::LangChain && e.note.contains("LangGraph is possible")));
}

#[test]
fn the_confidence_and_the_version_come_from_the_langgraph_evidence() {
    let c = run_signals(json!({
        "answers": { "info": { "status": 200, "body": { "langgraph_py_version": "1.3.6" } } },
        "user_agents": ["langchain-anthropic/1.9.3"]
    }));
    assert_eq!(detected(&c), Some((Framework::LangGraph, Confidence::High, Some("1.3.6"))));
    assert_eq!(c.evidence.len(), 2);
}

#[test]
fn a_third_framework_keeps_langchain_and_langgraph_unknown() {
    let third = [
        // The same confidence.
        json!({ "user_agents": ["langchain-anthropic/1.9.3", "strands-agents/1.71.0"], "events": [{ "type": "CUSTOM", "name": "on_interrupt" }] }),
        // A lower confidence.
        json!({ "user_agents": ["langchain-anthropic/1.9.3"], "events": [{ "type": "CUSTOM", "name": "on_interrupt" }, { "type": "RUN_ERROR", "code": "AGENT_ERROR" }] }),
    ];
    for signals in third {
        let c = run_signals(signals.clone());
        assert_eq!(c.detected, None, "{signals}");
        assert_eq!(c.evidence.len(), 3, "{signals}");
    }
}

#[test]
fn langchain_alone_stays_langchain_with_the_note() {
    let c = run_signals(json!({ "user_agents": ["langchain-anthropic/1.9.3"] }));
    assert_eq!(detected(&c), Some((Framework::LangChain, Confidence::Medium, Some("1.9.3"))));
    assert!(c.evidence[0].note.contains("LangGraph is possible"));
}

#[test]
fn the_order_of_the_signals_does_not_change_the_result() {
    let interrupt = json!({ "type": "CUSTOM", "name": "on_interrupt" });
    let other = json!({ "type": "RUN_STARTED" });
    let first = run_signals(json!({ "user_agents": ["langchain-anthropic/1.9.3", "x/1"], "events": [interrupt, other] }));
    let second = run_signals(json!({ "user_agents": ["x/1", "langchain-anthropic/1.9.3"], "events": [other, interrupt] }));
    assert_eq!(detected(&first), Some((Framework::LangGraph, Confidence::Medium, None)));
    assert_eq!(first, second);
}

#[test]
fn the_interrupt_forms_suggest_the_approval_format() {
    let strands = run(&matching("strands.agui.interrupt.approved-flag").1);
    assert_eq!(strands.approval_format_hint, Some(ApprovalFormat::ApprovedFlag));
    let langgraph = run(&matching("langgraph.agui.interrupt.decisions-list").1);
    assert_eq!(langgraph.approval_format_hint, Some(ApprovalFormat::DecisionsList));

    let mut two = matching("strands.agui.interrupt.approved-flag").1;
    let other = matching("langgraph.agui.interrupt.decisions-list").1["signals"]["events"][0].clone();
    two["signals"]["events"].as_array_mut().expect("events").push(other);
    assert_eq!(run(&two).approval_format_hint, None);
}

#[test]
fn two_on_interrupt_events_are_not_the_decisions_list_form() {
    let mut fixture = matching("langgraph.agui.interrupt.decisions-list").1;
    let event = fixture["signals"]["events"][0].clone();
    fixture["signals"]["events"].as_array_mut().expect("events").push(event);
    let c = run(&fixture);
    assert_eq!(c.approval_format_hint, None);
    assert_eq!(rule_ids(&c), ["langgraph.agui.on-interrupt"]);
}

#[test]
fn an_answer_header_is_accepted_and_matches_no_rule() {
    let headers = [("x-agent-framework", "strands")];
    let c = classify(&Signals {
        ag_ui: AgUi { headers: &headers, ..AgUi::default() },
        mcp_server_name: Some("strands"),
        otel_scopes: &["strands.telemetry.tracer", "langsmith"],
        ..Signals::default()
    });
    assert_eq!(c, Classification::default());
}

#[test]
fn a_hostile_version_is_dropped() {
    for bad in ["1.0\u{7}", "<script>", &"9".repeat(65), ""] {
        let c = run_signals(json!({ "answers": { "info": { "status": 200, "body": { "langgraph_py_version": bad } } } }));
        assert_eq!(detected(&c), Some((Framework::LangGraph, Confidence::High, None)), "{bad:?}");
    }
}

#[test]
fn an_input_over_its_limit_is_ignored() {
    use paigasus_gateway_core::framework::{MAX_BODY_BYTES, MAX_EVENT_BYTES, MAX_USER_AGENT_BYTES, MAX_USER_AGENTS};

    let mut body = br#"{"langgraph_py_version":"1.3.6","pad":""#.to_vec();
    body.resize(MAX_BODY_BYTES - 1, b'a');
    body.extend_from_slice(b"\"}");
    assert_eq!(body.len(), MAX_BODY_BYTES + 1);
    let answers = Answers {
        info: Some(Answer { status: 200, body: &body }),
        ..Answers::default()
    };
    assert_eq!(classify(&Signals { answers, ..Signals::default() }), Classification::default());

    let ua = format!("strands-agents/1.71.0 {}", "a".repeat(MAX_USER_AGENT_BYTES));
    let user_agents = [ua.as_str()];
    assert_eq!(
        classify(&Signals {
            user_agents: &user_agents,
            ..Signals::default()
        }),
        Classification::default()
    );

    let mut user_agents = vec!["x/1"; MAX_USER_AGENTS];
    user_agents.push("strands-agents/1.71.0");
    assert_eq!(
        classify(&Signals {
            user_agents: &user_agents,
            ..Signals::default()
        }),
        Classification::default()
    );

    let event = format!(r#"{{"type":"CUSTOM","name":"on_interrupt","value":"{}"}}"#, "a".repeat(MAX_EVENT_BYTES));
    let events = [event.as_bytes()];
    assert_eq!(
        classify(&Signals {
            ag_ui: AgUi { events: &events, ..AgUi::default() },
            ..Signals::default()
        }),
        Classification::default()
    );
}

#[test]
fn a_deeply_nested_body_is_ignored() {
    let body = "[".repeat(100_000);
    let answers = Answers {
        agent_card: Some(Answer { status: 200, body: body.as_bytes() }),
        ..Answers::default()
    };
    assert_eq!(classify(&Signals { answers, ..Signals::default() }), Classification::default());
}

#[test]
fn the_readme_holds_each_rule_with_its_confidence() {
    let readme = include_str!("../README.md");
    for rule in RULES {
        let row = readme
            .lines()
            .find(|l| l.starts_with(&format!("| `{}` |", rule.id)))
            .unwrap_or_else(|| panic!("{}: not in README", rule.id));
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        assert_eq!(cells[3], rule.framework.id(), "{}", rule.id);
        assert_eq!(cells[4], rule.confidence.as_str(), "{}", rule.id);
    }
    let rows = readme.lines().filter(|l| l.starts_with("| `") && l.split('|').count() > 6).count();
    assert_eq!(rows, RULES.len());
}

#[test]
fn a_user_agent_comment_holds_no_product_token() {
    for ua in [
        "client/1.0 (compatible with strands-agents/1.71.0 API)",
        "client/1.0 (a (b) strands-agents/1.71.0)",
        r"client/1.0 (a \) strands-agents/1.71.0)",
        "client/1.0 (strands-agents/1.71.0",
    ] {
        assert_eq!(run_signals(json!({ "user_agents": [ua] })), Classification::default(), "{ua}");
    }
    for ua in ["client/1.0 (x) strands-agents/1.71.0", "client/1.0 (a (b)) strands-agents/1.71.0 (y)", "strands-agents/1.71.0(z)"] {
        let c = run_signals(json!({ "user_agents": [ua] }));
        assert_eq!(detected(&c), Some((Framework::Strands, Confidence::Medium, Some("1.71.0"))), "{ua}");
    }
}
