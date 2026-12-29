// SPDX-License-Identifier: Apache-2.0
//! The AG-UI rules over hostile input: no panic, and an output with a bound (SMA-1040).

use paigasus_gateway_core::agui::{BoundThreadId, EntryPath, EventFilter, FilterItem, InputRules, RUN_ERROR_TEXT, SUBAGENT_ERROR_TEXT, ThreadKey, ThreadParts, parse_run_input};
use proptest::collection::vec;
use proptest::prelude::*;
use serde_json::{Value, json};
use uuid::Uuid;

const THREAD: &str = "t\"\u{1}ä";

fn bound() -> BoundThreadId {
    let parts = ThreadParts {
        path: EntryPath::Interactive,
        org: Uuid::nil(),
        principal: Uuid::nil(),
        agent: Uuid::nil(),
        thread_id: THREAD,
    };
    ThreadKey::from_bytes(&[1; 32]).unwrap().bind(&parts)
}

/// JSON text that uses the keys and the values of the rules, with duplicate keys and escapes.
fn json_text() -> impl Strategy<Value = String> {
    let key = prop::sample::select(vec![
        "threadId",
        "thread_id",
        "runId",
        "messages",
        "resume",
        "state",
        "tools",
        "context",
        "role",
        "id",
        "content",
        "toolCalls",
        "toolCallId",
        "function",
        "name",
        "arguments",
        "type",
        "source",
        "value",
        "mimeType",
        "text",
        "metadata",
        "outcome",
        "interrupts",
        "reason",
        "rawEvent",
        "raw_event",
        "input",
        "usage",
        "timestamp",
        "subagentRunId",
        "event",
        "message",
        "code",
        "\\u0074ype",
        "",
        "\\ud800",
    ]);
    let leaf = prop_oneof![
        prop::sample::select(vec![
            "null",
            "true",
            "-0",
            "1.0",
            "1e999",
            "123456789012345678901234567890",
            "\"\"",
            "\"user\"",
            "\"assistant\"",
            "\"tool\"",
            "\"system\"",
            "\"text\"",
            "\"image\"",
            "\"url\"",
            "\"function\"",
            "\"RAW\"",
            "\"CUSTOM\"",
            "\"RUN_FINISHED\"",
            "\"RUN_ERROR\"",
            "\"SUBAGENT_ERROR\"",
            "\"\u{85}\u{2028}\u{2029}\"",
            "\"paigasus.x\"",
            "\"paigasus:x\"",
            "\"\\u0001\"",
            "\"\\ud800\"",
            "{",
            "]",
            "",
        ])
        .prop_map(str::to_owned),
        Just(format!("\"{}\"", bound())),
    ];
    leaf.prop_recursive(5, 60, 8, move |inner| {
        prop_oneof![
            vec(inner.clone(), 0..5).prop_map(|v| format!("[{}]", v.join(" ,\n"))),
            vec((key.clone(), inner), 0..8).prop_map(|v| format!("{{{}}}", v.iter().map(|(k, v)| format!("\"{k}\" : {v}")).collect::<Vec<_>>().join(","))),
        ]
    })
}

/// One message near to a valid one: each part is right most of the time.
fn message() -> impl Strategy<Value = String> {
    let role = prop::sample::select(vec!["user", "assistant", "tool", "activity", "reasoning", "system", "root\\r\\n"]);
    let content = prop_oneof![
        4 => Just("\"text\"".to_owned()),
        2 => Just("[{\"type\":\"text\",\"text\":\"\\u0001ä\",\"x\":1}]".to_owned()),
        1 => json_text(),
    ];
    let id = prop::sample::select(vec!["a", "b", "\\r\\nc"]);
    let metadata = prop_oneof![4 => Just("{\"k\" : 1.0}".to_owned()), 1 => json_text()];
    (role, content, id, metadata).prop_map(|(role, content, id, metadata)| {
        let extra = match role {
            "assistant" => format!(",\"toolCalls\":[{{\"id\":\"{id}\",\"type\":\"function\",\"function\":{{\"name\":\"f\",\"arguments\":\"{{}}\"}}}}]"),
            "tool" => format!(",\"toolCallId\":\"{id}\""),
            _ => String::new(),
        };
        format!("{{\"id\":\"1\",\"role\":\"{role}\",\"content\":{content},\"metadata\":{metadata}{extra}}}")
    })
}

/// A body near to a valid one, so that the generated parts get past the first checks.
fn body() -> impl Strategy<Value = String> {
    let part = || prop_oneof![4 => Just("{\"n\" : 1e2}".to_owned()), 1 => json_text()];
    (vec(message(), 0..5), part(), part()).prop_map(|(messages, state, extra)| format!("{{\"threadId\":\"t\",\"runId\":\"r\",\"messages\":[{}],\"state\":{state},\"x\":{extra}}}", messages.join(",")))
}

fn check_body(body: &[u8]) -> Result<(), TestCaseError> {
    let rules = InputRules {
        max_request_bytes: 4096,
        allow_system_messages: true,
    };
    let input = match parse_run_input(body, &rules) {
        Ok(input) => input,
        Err(e) => {
            prop_assert!(e.to_string().len() < 256);
            return Ok(());
        }
    };
    prop_assert!(body.len() <= 4096);
    let sent = input.to_body(&bound());
    // The bound id is a text of 36 bytes, and the id of the client has at least 1 byte.
    prop_assert!(sent.len() <= body.len() + 35, "{} > {}", sent.len(), body.len());
    let sent: Value = serde_json::from_slice(&sent).map_err(|e| TestCaseError::fail(e.to_string()))?;
    let keys = ["threadId", "runId", "parentRunId", "state", "messages", "tools", "context"];
    prop_assert!(sent.as_object().unwrap().keys().all(|k| keys.contains(&k.as_str())));
    prop_assert_eq!(&sent["threadId"], &Value::String(bound().to_string()));
    let messages = sent["messages"].as_array().unwrap();
    prop_assert!(messages.iter().all(|m| m["role"] != "activity"));
    prop_assert!(open_calls(messages).is_empty(), "{sent}");
    let header = input.dropped().header_value().unwrap_or_default();
    prop_assert!(header.len() < 1100 && header.bytes().all(|b| (0x21..0x7f).contains(&b)));
    Ok(())
}

/// The calls with no result after them.
fn open_calls<'a>(messages: impl IntoIterator<Item = &'a Value>) -> Vec<&'a str> {
    let mut open: Vec<&str> = Vec::new();
    for m in messages {
        open.extend(m["toolCalls"].as_array().into_iter().flatten().filter_map(|c| c["id"].as_str()));
        if m["role"] == "tool" {
            open.retain(|c| *c != m["toolCallId"]);
        }
    }
    open
}

/// The history of `ag_ui_strands` 1.2.0 with `subagent_visibility = "attributed"`
/// (`strip_subagent_messages`).
fn strands_history(messages: &[Value]) -> Vec<Value> {
    let calls = |m: &Value| m["toolCalls"].as_array().cloned().unwrap_or_default();
    let ids: Vec<Value> = messages.iter().flat_map(calls).map(|c| c["id"].clone()).collect();
    let inner = |v: &Value| v.as_str().and_then(|v| v.split_once("::")).is_some_and(|(parent, _)| ids.iter().any(|i| i == parent));
    let mut out = Vec::new();
    for m in messages {
        if m["subagentRunId"].as_str().is_some_and(|s| !s.is_empty()) || inner(&m["id"]) || (m["role"] == "tool" && inner(&m["toolCallId"])) {
            continue;
        }
        let mut m = m.clone();
        if m["role"] == "assistant" {
            m["toolCalls"] = calls(&m).into_iter().filter(|c| !inner(&c["id"])).collect();
        }
        out.push(m);
    }
    out
}

/// The first history of a thread with `ag_ui_langgraph` 0.2.0: no messages of a subagent, and one
/// message for each id (`add_messages`).
fn langgraph_history(messages: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for m in messages.iter().filter(|m| m.get("subagentRunId").is_none()) {
        match out.iter_mut().find(|o| o["id"] == m["id"]) {
            Some(old) => *old = m.clone(),
            None => out.push(m.clone()),
        }
    }
    out
}

/// A history in which most calls have a result, with ids and marks that adapters read.
fn tool_history() -> impl Strategy<Value = Vec<Value>> {
    let id = || prop::sample::select(vec!["X", "Y", "X::1", "X::Y", "m1", "m2", "m3", "m4", "m5"]);
    let call_id = prop::sample::select(vec!["X", "X", "Y", "X::Y", "Z", ""]);
    let tag = || prop::sample::select(vec![None, None, None, Some("s"), Some("")]);
    let step = (id(), id(), call_id, tag(), tag(), any::<[bool; 2]>()).prop_map(|(call_msg, result_msg, call, tag, other_tag, [same_tag, user])| {
        let mark = |mut m: Value, tag: Option<&str>| {
            if let Some(tag) = tag {
                m["subagentRunId"] = tag.into();
            }
            m
        };
        let tool_calls = json!([{"id": call, "type": "function", "function": {"name": "f", "arguments": "{}"}}]);
        let mut out = vec![mark(json!({"id": call_msg, "role": "assistant", "toolCalls": tool_calls}), tag)];
        out.push(mark(
            json!({"id": result_msg, "role": "tool", "toolCallId": call, "content": "ok"}),
            if same_tag { tag } else { other_tag },
        ));
        if user {
            out.push(json!({"id": call_msg, "role": "user", "content": "x"}));
        }
        out
    });
    (vec(step, 1..4), any::<bool>()).prop_map(|(steps, user_first)| {
        let mut out: Vec<Value> = steps.into_iter().flatten().collect();
        if user_first {
            out.rotate_right(1);
        }
        out
    })
}

/// The items of the stream, cut at `cuts`.
fn filter(input: &[u8], cuts: &[usize], max: usize) -> Vec<FilterItem> {
    let mut f = EventFilter::new(max, &bound(), THREAD);
    let mut cuts: Vec<usize> = cuts.iter().map(|c| c % (input.len() + 1)).collect();
    cuts.extend([0, input.len()]);
    cuts.sort_unstable();
    let mut out: Vec<FilterItem> = cuts.windows(2).flat_map(|w| f.push(&input[w[0]..w[1]])).collect();
    out.extend(f.finish());
    out
}

fn check_stream(input: &[u8], cuts: &[usize], max: usize) -> Result<(), TestCaseError> {
    let items = filter(input, cuts, max);
    prop_assert!(items == filter(input, &[], max), "the cuts change the result");
    let mut total = 0;
    for (i, item) in items.iter().enumerate() {
        match item {
            FilterItem::Frame(f) => {
                total += f.len();
                // Each payload line has a new prefix, and the rules can add texts of a fixed size.
                prop_assert!(f.len() <= 7 * max + 128, "{} bytes for a limit of {max}", f.len());
                prop_assert!(f.ends_with(b"\n\n") && !f.contains(&b'\r'));
                let text = std::str::from_utf8(f).map_err(|e| TestCaseError::fail(e.to_string()))?;
                let separators = ['\u{85}', '\u{2028}', '\u{2029}', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}'];
                prop_assert!(!text.contains(separators));
                let mut lines = text.strip_suffix("\n\n").unwrap().split('\n');
                prop_assert!(lines.all(|l| l.starts_with("data: ")), "{text}");
                check_event(&text.replace("\ndata: ", "\n")["data: ".len()..])?;
            }
            FilterItem::Comment(c) => {
                total += c.len();
                prop_assert_eq!(&c[..], b":\n\n");
            }
            FilterItem::Dropped(_) => {}
            FilterItem::Failed(_) => prop_assert_eq!(i, items.len() - 1),
        }
    }
    // The least event is `data:{"type":""}`, so a frame can add only a fixed part to its record.
    prop_assert!(total <= 8 * input.len() + 128, "{total} bytes from {}", input.len());
    Ok(())
}

fn check_event(json: &str) -> Result<(), TestCaseError> {
    // serde_json refuses a lone surrogate and a number over the range of f64. A raw value can hold them.
    let Ok(event) = serde_json::from_str::<Value>(json) else {
        return Ok(());
    };
    prop_assert!(event["type"].is_string() && event["type"] != "RAW", "{json}");
    prop_assert!(event.get("rawEvent").is_none() && event.get("raw_event").is_none(), "{json}");
    prop_assert!(event["threadId"] != bound().to_string() && event["thread_id"] != bound().to_string(), "{json}");
    prop_assert!(event["type"] != "RUN_STARTED" || event.get("input").is_none(), "{json}");
    if event["type"] == "CUSTOM" {
        prop_assert!(!event["name"].as_str().unwrap_or_default().starts_with("paigasus."), "{json}");
    }
    for (kind, text, fields) in [
        ("RUN_ERROR", RUN_ERROR_TEXT, ["type", "message", "code", "timestamp", "usage"]),
        ("SUBAGENT_ERROR", SUBAGENT_ERROR_TEXT, ["type", "message", "code", "timestamp", "subagentRunId"]),
    ] {
        if event["type"] == kind {
            prop_assert_eq!(&event["message"], text);
            prop_assert!(event.as_object().unwrap().keys().all(|k| fields.contains(&k.as_str())), "{json}");
        }
    }
    if event["type"] == "RUN_FINISHED"
        && let Some(list) = event["outcome"]["interrupts"].as_array()
    {
        prop_assert!(list.iter().all(|i| !i["reason"].as_str().unwrap_or_default().starts_with("paigasus:")), "{json}");
    }
    Ok(())
}

/// One event near to a valid one.
fn event() -> impl Strategy<Value = String> {
    let kind = prop::sample::select(vec!["RAW", "CUSTOM", "RUN_FINISHED", "RUN_ERROR", "SUBAGENT_ERROR", "RUN_STARTED", "X"]);
    let outcome = vec(prop::sample::select(vec!["paigasus:x", "tool_call"]), 0..4).prop_map(|r| {
        format!(
            "{{\"type\":\"interrupt\",\"interrupts\":[{}]}}",
            r.iter().map(|r| format!("{{\"id\":\"i\",\"reason\":\"{r}\"}}")).collect::<Vec<_>>().join(",\n")
        )
    });
    let name = prop::sample::select(vec!["paigasus.x", "n"]);
    (kind, name, prop_oneof![outcome, json_text()], json_text()).prop_map(|(kind, name, outcome, x)| {
        format!(
            "{{\"type\":\"{kind}\",\"threadId\":\"{}\",\"name\":\"{name}\",\n\"outcome\":{outcome},\"rawEvent\":{x},\"message\":{x},\"code\":{x},\"usage\":[{x}],\"input\":{x},\"raw_event\":{x},\"thread_id\":\"{}\",\"subagentRunId\":\"s\"}}",
            bound(),
            bound()
        )
    })
}

fn sse() -> impl Strategy<Value = Vec<u8>> {
    let end = prop::sample::select(vec!["\n", "\r", "\r\n"]);
    let line = prop_oneof![
        6 => prop_oneof![event(), json_text()].prop_map(|e| e.split('\n').map(|l| format!("data:{l}")).collect::<Vec<_>>().join("\n") + "\n"),
        2 => Just(String::new()),
        1 => Just(": ping".to_owned()),
        1 => Just(":\u{2028}data: {}\u{b}data: {}".to_owned()),
        1 => Just("event: RAW".to_owned()),
        1 => Just("data".to_owned()),
    ];
    vec((line, end), 0..12).prop_map(|v| v.into_iter().map(|(l, e)| l + e).collect::<String>().into_bytes())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn any_bytes_as_a_body(body in vec(any::<u8>(), 0..512)) {
        check_body(&body)?;
    }

    #[test]
    fn hostile_json_as_a_body(body in prop_oneof![json_text(), body()]) {
        check_body(body.as_bytes())?;
    }

    /// The adapters remove and merge messages. No call may lose its result then.
    #[test]
    fn no_adapter_makes_a_call_without_a_result(messages in tool_history()) {
        let body = json!({"threadId": "t", "runId": "r", "messages": messages}).to_string();
        if let Ok(input) = parse_run_input(body.as_bytes(), &InputRules::default()) {
            let sent: Value = serde_json::from_slice(&input.to_body(&bound())).unwrap();
            let messages = sent["messages"].as_array().unwrap();
            for history in [messages.clone(), strands_history(messages), langgraph_history(messages)] {
                prop_assert!(open_calls(&history).is_empty(), "{history:?} from {messages:?}");
            }
        }
    }

    #[test]
    fn any_bytes_as_a_stream(input in vec(any::<u8>(), 0..512), cuts in vec(any::<usize>(), 0..6), max in 1usize..256) {
        check_stream(&input, &cuts, max)?;
    }

    #[test]
    fn hostile_events_as_a_stream(input in sse(), cuts in vec(any::<usize>(), 0..6), max in prop_oneof![Just(64usize), Just(65536)]) {
        check_stream(&input, &cuts, max)?;
    }
}
