// SPDX-License-Identifier: Apache-2.0
//! The AG-UI rules over the records of the spike SMA-1065: real bodies, and the real answers of
//! Helikon, Strands and LangGraph (spec SMA-1038 part 1, section 16).

use std::fs;
use std::path::{Path, PathBuf};

use paigasus_gateway_core::agui::{BoundThreadId, DroppedEvent, EntryPath, EventFilter, FilterItem, InputError, InputRules, RUN_ERROR_TEXT, StreamFailure, ThreadKey, ThreadParts, parse_run_input};
use serde_json::{Value, json};
use uuid::Uuid;

/// Each record directory of the fixtures that has the file `name`.
fn records(name: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/spikes/sma-1065/fixtures");
    let mut found = Vec::new();
    for agent in fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()) {
        for record in fs::read_dir(agent).unwrap().map(|e| e.unwrap().path()) {
            if record.join(name).is_file() {
                found.push(record);
            }
        }
    }
    found.sort();
    assert!(found.len() > 50, "only {} records with {name}", found.len());
    found
}

fn bind(thread_id: &str) -> BoundThreadId {
    let parts = ThreadParts {
        path: EntryPath::Interactive,
        org: Uuid::from_u128(1),
        principal: Uuid::from_u128(2),
        agent: Uuid::from_u128(3),
        thread_id,
    };
    ThreadKey::from_bytes(&[7; 32]).unwrap().bind(&parts)
}

fn contains_key(v: &Value, key: &str) -> bool {
    match v {
        Value::Object(m) => m.iter().any(|(k, v)| k == key || contains_key(v, key)),
        Value::Array(a) => a.iter().any(|v| contains_key(v, key)),
        _ => false,
    }
}

#[test]
fn each_recorded_body_passes_or_gives_the_expected_error() {
    let (mut passed, mut resumed, mut no_thread, mut open_calls) = (0, 0, 0, 0);
    for record in records("request.json") {
        let request: Value = serde_json::from_slice(&fs::read(record.join("request.json")).unwrap()).unwrap();
        let body = &request["body"];
        match parse_run_input(request["body_text"].as_str().unwrap().as_bytes(), &InputRules::default()) {
            Ok(input) => {
                passed += 1;
                let bound = bind(input.thread_id());
                let sent: Value = serde_json::from_slice(&input.to_body(&bound)).unwrap();
                assert_eq!(sent["threadId"], bound.to_string(), "{record:?}");
                for key in ["runId", "messages", "tools", "state", "context"] {
                    assert_eq!(sent.get(key), body.get(key), "{key} of {record:?}");
                }
                for key in ["thread_id", "forwardedProps", "resume"] {
                    assert!(!contains_key(&sent, key), "{key} of {record:?}");
                    assert_eq!(input.dropped().names().iter().any(|n| n == key), body.get(key).is_some());
                }
            }
            Err(InputError::Resume) => {
                resumed += 1;
                assert!(body.get("resume").is_some(), "{record:?}");
            }
            Err(InputError::Missing("threadId")) => {
                no_thread += 1;
                assert!(body.get("thread_id").is_some(), "{record:?}");
            }
            Err(InputError::ToolCallWithoutResult { .. }) => {
                open_calls += 1;
                assert!(contains_key(body, "toolCalls"), "{record:?}");
            }
            Err(e) => panic!("{e}: {record:?}"),
        }
    }
    assert!(passed > 0 && resumed > 0 && no_thread > 0 && open_calls > 0, "{passed} {resumed} {no_thread} {open_calls}");
}

/// The recorded frames as the bytes of one SSE stream, and the thread id that the agent saw.
fn stream(record: &Path) -> (Vec<u8>, Vec<Value>) {
    let mut bytes = Vec::new();
    let mut events = Vec::new();
    for line in fs::read_to_string(record.join("frames.ndjson")).unwrap().lines() {
        let frame: Value = serde_json::from_str(line).unwrap();
        let text = frame["text"].as_str().unwrap();
        bytes.extend_from_slice(text.as_bytes());
        bytes.extend_from_slice(b"\n\n");
        if let Some(data) = text.strip_prefix("data: ") {
            events.push(serde_json::from_str(data).unwrap());
        }
    }
    (bytes, events)
}

/// Puts `to` in the place of the thread id that the agent sent.
fn replace_thread(bytes: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    String::from_utf8(bytes).unwrap().replace(from, to).into_bytes()
}

fn data(frame: &[u8]) -> Value {
    serde_json::from_slice(frame.strip_prefix(b"data: ").unwrap()).unwrap()
}

#[test]
fn each_recorded_stream_follows_the_event_rules() {
    let (mut raw, mut errors, mut comments, mut interrupts) = (0, 0, 0, 0);
    for record in records("frames.ndjson") {
        let (bytes, events) = stream(&record);
        let Some(agent_thread) = events.iter().find_map(|e| e["threadId"].as_str()).map(str::to_owned) else {
            continue;
        };
        let bound = bind("client thread");
        let bytes = replace_thread(bytes, &agent_thread, &bound.to_string());

        let mut filter = EventFilter::new(4 * 1024 * 1024, &bound, "client thread");
        // Cuts at odd places: the result must not depend on them.
        let mut items: Vec<FilterItem> = bytes.chunks(97).flat_map(|c| filter.push(c)).collect();
        items.extend(filter.finish());
        let mut whole = EventFilter::new(4 * 1024 * 1024, &bound, "client thread");
        let mut again = whole.push(&bytes);
        again.extend(whole.finish());
        assert!(items == again, "{record:?}");

        // What the client must get: each event but `RAW`, with the changes of the rules.
        let mut want = events.iter().filter(|e| e["type"] != "RAW").map(|e| {
            let mut e = e.clone();
            let fields = e.as_object_mut().unwrap();
            fields.remove("rawEvent");
            if fields.get("threadId").is_some_and(|t| *t == json!(agent_thread)) {
                fields.insert("threadId".into(), json!("client thread"));
            }
            if fields["type"] == "RUN_ERROR" {
                errors += 1;
                fields.insert("message".into(), json!(RUN_ERROR_TEXT));
                fields.retain(|k, _| ["type", "message", "code", "timestamp", "usage"].contains(&k.as_str()));
            }
            interrupts += usize::from(fields.get("outcome").is_some_and(|o| o["type"] == "interrupt"));
            e
        });
        for item in &items {
            match item {
                FilterItem::Frame(f) => {
                    let got = data(f);
                    // The replaced id can also be in nested values, which do not change.
                    let text = want.next().unwrap().to_string().replace(&agent_thread, &bound.to_string());
                    assert_eq!(got, serde_json::from_str::<Value>(&text).unwrap(), "{record:?}");
                }
                FilterItem::Comment(c) => {
                    comments += 1;
                    assert_eq!(&c[..], b":\n\n");
                }
                FilterItem::Dropped(d) => {
                    raw += 1;
                    assert_eq!(*d, DroppedEvent::Raw);
                }
                FilterItem::Failed(f) => panic!("{f}: {record:?}"),
            }
        }
        assert!(want.next().is_none(), "{record:?}");
    }
    assert!(raw > 300 && errors > 5 && comments == 20 && interrupts > 3, "{raw} {errors} {comments} {interrupts}");
}

/// A real interrupt of an agent, with the reason of the platform.
#[test]
fn a_recorded_interrupt_with_a_reserved_reason_does_not_pass() {
    let mut seen = 0;
    for record in records("frames.ndjson") {
        for mut event in stream(&record).1 {
            if event["outcome"]["type"] != "interrupt" {
                continue;
            }
            seen += 1;
            event["outcome"]["interrupts"][0]["reason"] = json!("paigasus:approval");
            let items = EventFilter::new(1 << 20, &bind("t"), "t").push(format!("data: {event}\n\n").as_bytes());
            assert!(items == [FilterItem::Failed(StreamFailure::ReservedInterrupt)]);
        }
    }
    assert!(seen > 3);
}
