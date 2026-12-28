// SPDX-License-Identifier: Apache-2.0
//! Any input to the framework classifier gives a bounded result and no panic (SMA-1051).

use paigasus_gateway_core::framework::{AgUi, Answer, Answers, Classification, MAX_VERSION_BYTES, RULES, Signals, classify};
use proptest::prelude::*;

fn assert_bounded(c: &Classification) {
    assert!(c.evidence.len() <= RULES.len());
    let versions = c.evidence.iter().filter_map(|e| e.version.as_deref()).chain(c.detected.iter().filter_map(|d| d.version.as_deref()));
    for v in versions {
        assert!(!v.is_empty() && v.len() <= MAX_VERSION_BYTES && v.bytes().all(|b| b.is_ascii_graphic()), "{v:?}");
    }
}

/// JSON with the keys and values that the rules read, so that the walks run.
fn json() -> impl Strategy<Value = Vec<u8>> {
    let word = prop_oneof![
        Just("type"),
        Just("name"),
        Just("code"),
        Just("value"),
        Just("outcome"),
        Just("interrupts"),
        Just("reason"),
        Just("toolCallId"),
        Just("metadata"),
        Just("tool_name"),
        Just("info"),
        Just("title"),
        Just("version"),
        Just("framework"),
        Just("helikon"),
        Just("langgraph_py_version"),
        Just("x-paigasus-helikon-version"),
        Just("capabilities"),
        Just("extensions"),
        Just("uri"),
        Just("skills"),
        Just("tags"),
        Just("CUSTOM"),
        Just("RUN_ERROR"),
        Just("RUN_FINISHED"),
        Just("on_interrupt"),
        Just("action_requests"),
        Just("review_configs"),
        Just("allowed_decisions"),
        Just("interrupt"),
        Just("tool_call"),
    ];
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(Into::into),
        any::<i64>().prop_map(Into::into),
        word.clone().prop_map(Into::into),
        ".{0,80}".prop_map(Into::into),
    ];
    leaf.prop_recursive(5, 64, 6, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(serde_json::Value::Array),
            prop::collection::vec((word.clone(), inner), 0..6).prop_map(|kv| serde_json::Value::Object(kv.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())),
        ]
    })
    .prop_map(|v| v.to_string().into_bytes())
}

fn body() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![json(), prop::collection::vec(any::<u8>(), 0..256)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn any_input_gives_a_bounded_result(
        answers in prop::collection::vec(prop::option::of((prop_oneof![Just(200_u16), Just(404_u16), any::<u16>()], body())), 9),
        events in prop::collection::vec(body(), 0..8),
        user_agents in prop::collection::vec(prop_oneof![".{0,700}", "(strands-agents|paigasus-helikon|langchain-anthropic)/.{0,100}"], 0..12),
        period in prop::option::of(any::<u64>()),
        text in ".{0,100}",
    ) {
        let answer = |i: usize| answers[i].as_ref().map(|(status, body)| Answer { status: *status, body });
        let events: Vec<&[u8]> = events.iter().map(Vec::as_slice).collect();
        let user_agents: Vec<&str> = user_agents.iter().map(String::as_str).collect();
        let headers = [(text.as_str(), text.as_str())];
        let scopes = [text.as_str()];
        let c = classify(&Signals {
            answers: Answers {
                ping: answer(0), health: answer(1), docs: answer(2), openapi: answer(3), info: answer(4),
                ok: answer(5), helikon_marker: answer(6), agent_card: answer(7), agent_card_legacy: answer(8),
            },
            ag_ui: AgUi { headers: &headers, events: &events, comment_period_ms: period },
            user_agents: &user_agents,
            stainless_lang: Some(&text),
            stainless_package_version: Some(&text),
            mcp_server_name: Some(&text),
            otel_scopes: &scopes,
        });
        assert_bounded(&c);
    }
}
