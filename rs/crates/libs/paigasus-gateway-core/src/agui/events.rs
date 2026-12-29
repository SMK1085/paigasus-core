// SPDX-License-Identifier: Apache-2.0
//! The events of the answer (spec 8.3 and 8.4). The filter does not check the order of the events,
//! and an event type that it does not know passes. After the end of the run, no event passes.

use bytes::Bytes;
use serde_json::value::RawValue;

use super::input::Members;
use super::thread::BoundThreadId;
use crate::sse::{SseItem, SseSplitter, frame};

/// The text of each `RUN_ERROR` event of an agent. The text of the agent can hold data of its model
/// client.
pub const RUN_ERROR_TEXT: &str = "The agent reported an error.";
/// The text of each `SUBAGENT_ERROR` event of an agent.
pub const SUBAGENT_ERROR_TEXT: &str = "A subagent reported an error.";

/// The frame for each comment of an agent. The text of the agent does not pass.
const COMMENT: &[u8] = b":\n\n";
/// The most bytes of a label in an error event.
const MAX_LABEL_BYTES: usize = 64;
/// The deepest nesting of an event, equal to the limit of the run input.
const MAX_DEPTH: usize = 127;
/// The counts of the schema definition `TokenUsage`.
const USAGE_COUNTS: [&str; 6] = ["inputTokens", "outputTokens", "totalTokens", "reasoningTokens", "cachedInputTokens", "cacheWriteInputTokens"];

/// The names and reasons that only the platform uses (part 2).
const RESERVED_EVENT_PREFIX: &str = "paigasus.";
const RESERVED_REASON_PREFIX: &str = "paigasus:";

/// An event, or a part of an event, that the filter removed. It holds no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DroppedEvent {
    /// A `RAW` event.
    Raw,
    /// A `CUSTOM` event with a name of the platform.
    ReservedCustom,
    /// An event after the `RUN_FINISHED` or `RUN_ERROR` event of the run. The filter does not read it.
    AfterEnd,
}

/// Why the stream must end. The filter gives no frame after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum StreamFailure {
    #[error("an event of the agent is larger than the limit")]
    EventTooLarge,
    /// An event that is not a JSON object with a `type`, that has a duplicate key or a wrong type where
    /// the filter reads it, or that is nested too deep. The filter cannot apply its rules to it.
    #[error("an event of the agent is not a valid AG-UI event")]
    MalformedEvent,
    /// An interrupt of the run has a reason of the platform. Without this interrupt, the event would
    /// tell the client something that is not true.
    #[error("the run of the agent stopped at an interrupt with a reserved reason")]
    ReservedInterrupt,
}

/// One result of the filter, in the order of the stream. A frame holds content of the agent, so the
/// type has no `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum FilterItem {
    /// One SSE event for the client.
    Frame(Bytes),
    /// The fixed frame `:` for one SSE comment of the agent.
    Comment(Bytes),
    Dropped(DroppedEvent),
    /// The last item.
    Failed(StreamFailure),
}

/// How the agent ended the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunEnd {
    /// `RUN_FINISHED`, also with an interrupt.
    Finished,
    /// `RUN_ERROR`.
    Error,
}

/// Reads the answer of the agent and gives the frames for the client.
pub struct EventFilter {
    splitter: SseSplitter,
    bound: String,
    /// The `threadId` of the client as JSON text.
    thread_id: Box<RawValue>,
    failed: bool,
    ended: Option<RunEnd>,
}

impl EventFilter {
    /// `thread_id` is the `threadId` of the client, and `bound` is the value that the agent got.
    #[must_use]
    pub fn new(max_event_bytes: usize, bound: &BoundThreadId, thread_id: &str) -> Self {
        Self {
            splitter: SseSplitter::with_comments(max_event_bytes),
            bound: bound.to_string(),
            thread_id: json_text(thread_id),
            failed: false,
            ended: None,
        }
    }

    /// The end of the run, after a frame with `RUN_FINISHED` or `RUN_ERROR`. One answer holds one run, so no event of the
    /// agent passes after it. A [`FilterItem::Failed`] after it does not change the result of the run.
    #[must_use]
    pub fn run_end(&self) -> Option<RunEnd> {
        self.ended
    }

    /// Reads the next bytes of the answer. The bytes can end at each place.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<FilterItem> {
        if self.failed {
            return Vec::new();
        }
        let items = self.splitter.push(chunk);
        self.filter(items)
    }

    /// The agent closed the stream. An event with no blank line after it is read too.
    pub fn finish(&mut self) -> Vec<FilterItem> {
        if self.failed {
            return Vec::new();
        }
        let items = self.splitter.finish();
        self.filter(items)
    }

    fn filter(&mut self, items: Vec<SseItem>) -> Vec<FilterItem> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let failure = match item {
                SseItem::Comment => {
                    out.push(FilterItem::Comment(Bytes::from_static(COMMENT)));
                    continue;
                }
                SseItem::Record(_) if self.ended.is_some() => {
                    out.push(FilterItem::Dropped(DroppedEvent::AfterEnd));
                    continue;
                }
                SseItem::Oversized => Some(StreamFailure::EventTooLarge),
                SseItem::Record(record) => self.event(&record.data, &mut out).err(),
            };
            if let Some(failure) = failure {
                self.failed = true;
                out.push(FilterItem::Failed(failure));
                break;
            }
        }
        out
    }

    fn event(&mut self, data: &[u8], out: &mut Vec<FilterItem>) -> Result<(), StreamFailure> {
        let data = std::str::from_utf8(data).map_err(|_| StreamFailure::MalformedEvent)?;
        let Members(members) = serde_json::from_str(data).map_err(|_| StreamFailure::MalformedEvent)?;
        if depth(data) > MAX_DEPTH {
            return Err(StreamFailure::MalformedEvent);
        }
        let kind = member(&members, "type").ok_or(StreamFailure::MalformedEvent).and_then(text)?;
        match kind.as_str() {
            "RAW" => {
                out.push(FilterItem::Dropped(DroppedEvent::Raw));
                return Ok(());
            }
            "CUSTOM" if member(&members, "name").map(text).transpose()?.is_some_and(|n| n.starts_with(RESERVED_EVENT_PREFIX)) => {
                out.push(FilterItem::Dropped(DroppedEvent::ReservedCustom));
                return Ok(());
            }
            "RUN_ERROR" | "SUBAGENT_ERROR" => {
                out.push(FilterItem::Frame(data_frame(&error_event(&kind, &members)?)));
                self.ended = (kind == "RUN_ERROR").then_some(RunEnd::Error);
                return Ok(());
            }
            "RUN_FINISHED" => {
                if let Some(outcome) = member(&members, "outcome") {
                    check_outcome(outcome)?;
                }
            }
            _ => {}
        }

        let mut changed = false;
        let mut event: Vec<(String, Box<RawValue>)> = Vec::with_capacity(members.len());
        for (key, value) in members {
            match key.as_str() {
                // The Python models also read the names with `_`.
                "rawEvent" | "raw_event" => changed = true,
                // It repeats the body of the agent, with the bound thread id.
                "input" if kind == "RUN_STARTED" => changed = true,
                "threadId" | "thread_id" if is_text(value, &self.bound) => {
                    changed = true;
                    event.push((key, self.thread_id.clone()));
                }
                _ => event.push((key, value.to_owned())),
            }
        }
        out.push(FilterItem::Frame(if changed { data_frame(&object(&event)) } else { data_frame(data) }));
        self.ended = (kind == "RUN_FINISHED").then_some(RunEnd::Finished);
        Ok(())
    }
}

/// One frame with no character at which a client can end a line too early. Python ends a line at the
/// three characters below. In valid JSON they are only in texts, so the escape does not change a value.
fn data_frame(json: &str) -> Bytes {
    if json.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
        let json = json.replace('\u{85}', r"\u0085").replace('\u{2028}', r"\u2028").replace('\u{2029}', r"\u2029");
        return frame(None, json.as_bytes());
    }
    frame(None, json.as_bytes())
}

/// The deepest nesting of valid JSON text.
fn depth(json: &str) -> usize {
    let (mut depth, mut deepest, mut in_text, mut escaped) = (0usize, 0, false, false);
    for b in json.bytes() {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => in_text = !in_text,
            b'[' | b'{' if !in_text => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b']' | b'}' if !in_text => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// A new `RUN_ERROR` or `SUBAGENT_ERROR` event. It has only known fields, and no free text of the
/// agent: an error text can hold data of the model client.
fn error_event(kind: &str, members: &[(String, &RawValue)]) -> Result<String, StreamFailure> {
    let mut event = vec![("type".to_owned(), json_text(kind))];
    let mut add = |name: &str, value: Option<Box<RawValue>>| event.extend(value.map(|v| (name.to_owned(), v)));
    if kind == "SUBAGENT_ERROR" {
        let id = member(members, "subagentRunId").ok_or(StreamFailure::MalformedEvent).and_then(text)?;
        add("subagentRunId", Some(json_text(&id)));
        add("message", Some(json_text(SUBAGENT_ERROR_TEXT)));
    } else {
        add("message", Some(json_text(RUN_ERROR_TEXT)));
        add("usage", member(members, "usage").and_then(usage));
    }
    add("code", member(members, "code").and_then(label));
    add("timestamp", member(members, "timestamp").and_then(integer));
    Ok(object(&event))
}

/// The token counts of an error event. `None` when the value is not a list of objects, or has a
/// duplicate key.
fn usage(raw: &RawValue) -> Option<Box<RawValue>> {
    let entries: Vec<Members<'_>> = serde_json::from_str(raw.get()).ok()?;
    let entries: Vec<String> = entries
        .into_iter()
        .map(|Members(fields)| {
            let known = fields.into_iter().filter_map(|(key, value)| {
                let value = match key.as_str() {
                    "provider" | "model" => label(value),
                    k if USAGE_COUNTS.contains(&k) => integer(value),
                    _ => None,
                };
                value.map(|v| (key, v))
            });
            object(&known.collect::<Vec<_>>())
        })
        .collect();
    Some(raw_json(format!("[{}]", entries.join(","))))
}

/// A short text with a small character set. It cannot hold a sentence.
fn label(raw: &RawValue) -> Option<Box<RawValue>> {
    let value: String = serde_json::from_str(raw.get()).ok()?;
    let clean = value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b));
    (clean && (1..=MAX_LABEL_BYTES).contains(&value.len())).then(|| json_text(&value))
}

fn integer(raw: &RawValue) -> Option<Box<RawValue>> {
    let value: i64 = serde_json::from_str(raw.get()).ok()?;
    Some(raw_json(value.to_string()))
}

/// Refuses an outcome with a reserved interrupt.
fn check_outcome(raw: &RawValue) -> Result<(), StreamFailure> {
    // Only an object can hold interrupts.
    if !raw.get().starts_with('{') {
        return Ok(());
    }
    let Members(members) = parse(raw)?;
    let Some(list) = member(&members, "interrupts").filter(|l| l.get() != "null") else {
        return Ok(());
    };
    let interrupts: Vec<&RawValue> = parse(list)?;
    for interrupt in interrupts {
        let Members(fields) = parse(interrupt)?;
        let reason = member(&fields, "reason").map(text).transpose()?;
        if reason.is_some_and(|r| r.starts_with(RESERVED_REASON_PREFIX)) {
            return Err(StreamFailure::ReservedInterrupt);
        }
    }
    Ok(())
}

fn parse<'a, T: serde::Deserialize<'a>>(raw: &'a RawValue) -> Result<T, StreamFailure> {
    serde_json::from_str(raw.get()).map_err(|_| StreamFailure::MalformedEvent)
}

fn member<'a>(members: &[(String, &'a RawValue)], name: &str) -> Option<&'a RawValue> {
    members.iter().find(|(key, _)| key == name).map(|(_, value)| *value)
}

fn text(raw: &RawValue) -> Result<String, StreamFailure> {
    parse(raw)
}

fn is_text(raw: &RawValue, want: &str) -> bool {
    serde_json::from_str::<String>(raw.get()).is_ok_and(|v| v == want)
}

fn object(members: &[(String, Box<RawValue>)]) -> String {
    let members: Vec<String> = members.iter().map(|(key, value)| format!("{}:{}", json_text(key).get(), value.get())).collect();
    format!("{{{}}}", members.join(","))
}

fn json_text(text: &str) -> Box<RawValue> {
    serde_json::value::to_raw_value(text).expect("a text is always valid JSON")
}

/// `json` is made of numbers and of values that serde_json accepted.
fn raw_json(json: String) -> Box<RawValue> {
    RawValue::from_string(json).expect("a number, a list or an object of valid JSON values is valid JSON")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::super::thread::{EntryPath, ThreadKey, ThreadParts};
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds content of the agent.
    assert_no_debug!(EventFilter, FilterItem);

    const THREAD: &str = "my \"thread\"";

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

    fn run(input: &[u8]) -> Vec<FilterItem> {
        let mut filter = EventFilter::new(4096, &bound(), THREAD);
        let mut out = filter.push(input);
        out.extend(filter.finish());
        out
    }

    /// The items for one event with this data.
    fn one(data: &str) -> Vec<FilterItem> {
        run(format!("data: {data}\n\n").as_bytes())
    }

    fn json_of(item: &FilterItem) -> Value {
        let FilterItem::Frame(f) = item else { panic!("not a frame") };
        let text = std::str::from_utf8(f).unwrap();
        serde_json::from_str(text.strip_prefix("data: ").unwrap()).unwrap()
    }

    fn passes(event: &Value) -> Value {
        let items = one(&event.to_string());
        assert_eq!(items.len(), 1);
        json_of(&items[0])
    }

    #[test]
    fn an_event_with_no_change_keeps_its_bytes() {
        for data in [r#"{"type":"STATE_SNAPSHOT",  "snapshot":{"n":1.0,"threadId":"x"}}"#, r#"{"type":"NEW_IN_2_0","x":[1E2]}"#] {
            assert!(one(data) == [FilterItem::Frame(Bytes::from(format!("data: {data}\n\n")))]);
        }
    }

    #[test]
    fn a_raw_event_and_a_raw_event_field_are_removed() {
        assert!(one(r#"{"type":"RAW","event":{"api_key":"k"}}"#) == [FilterItem::Dropped(DroppedEvent::Raw)]);
        assert!(one(r#"{"\u0074ype":"R\u0041W","event":1}"#) == [FilterItem::Dropped(DroppedEvent::Raw)]);
        let got = passes(&json!({"type": "TEXT_MESSAGE_END", "rawEvent": {"api_key": "k"}, "messageId": "m"}));
        assert_eq!(got, json!({"type": "TEXT_MESSAGE_END", "messageId": "m"}));
    }

    #[test]
    fn the_bound_value_becomes_the_original_value_in_each_event() {
        for kind in ["RUN_STARTED", "RUN_FINISHED", "NEW_EVENT"] {
            let got = passes(&json!({"type": kind, "threadId": bound().to_string(), "runId": "r"}));
            assert_eq!(got, json!({"type": kind, "threadId": THREAD, "runId": "r"}));
        }
        // A different value and a nested value do not change.
        let other = json!({"type": "CUSTOM", "threadId": "other", "name": "n", "value": {"threadId": bound().to_string()}});
        assert_eq!(passes(&other), other);
    }

    #[test]
    fn a_run_error_has_only_the_fields_of_the_list() {
        let got = passes(&json!({
            "type": "RUN_ERROR", "message": "401 key sk-1", "code": "MODEL_ERROR", "timestamp": 5, "rawEvent": 1, "metadata": {"m": "sk-1"},
            "error": "sk-1", "threadId": bound().to_string(),
            "usage": [{"provider": "openai", "model": "gpt-1", "inputTokens": 3, "outputTokens": "sk-1", "x": "sk-1"}, {"model": "my key sk-1"}],
        }));
        let usage = json!([{"provider": "openai", "model": "gpt-1", "inputTokens": 3}, {}]);
        assert_eq!(got, json!({"type": "RUN_ERROR", "message": RUN_ERROR_TEXT, "timestamp": 5, "code": "MODEL_ERROR", "usage": usage}));
        assert_eq!(passes(&json!({"type": "RUN_ERROR"})), json!({"type": "RUN_ERROR", "message": RUN_ERROR_TEXT}));
        for (field, value) in [
            ("timestamp", json!("sk-1")),
            ("timestamp", json!(1.5)),
            ("usage", json!("sk-1")),
            ("usage", json!(["sk-1"])),
            ("usage", json!({"model": "x"})),
        ] {
            assert_eq!(passes(&json!({"type": "RUN_ERROR", field: value})), json!({"type": "RUN_ERROR", "message": RUN_ERROR_TEXT}), "{field}");
        }
    }

    /// The error still gets to the client.
    #[test]
    fn a_usage_with_a_duplicate_key_is_left_out() {
        let items = one(r#"{"type":"RUN_ERROR","usage":[{"inputTokens":1,"inputTokens":2}]}"#);
        assert_eq!(json_of(&items[0]), json!({"type": "RUN_ERROR", "message": RUN_ERROR_TEXT}));
    }

    #[test]
    fn a_subagent_error_has_only_the_fields_of_the_list() {
        let got = passes(&json!({"type": "SUBAGENT_ERROR", "subagentRunId": "s", "message": "sk-1", "code": "C", "timestamp": 5, "metadata": {}, "usage": [], "x": 1}));
        assert_eq!(
            got,
            json!({"type": "SUBAGENT_ERROR", "subagentRunId": "s", "message": SUBAGENT_ERROR_TEXT, "code": "C", "timestamp": 5})
        );
        for data in [r#"{"type":"SUBAGENT_ERROR","message":"x"}"#, r#"{"type":"SUBAGENT_ERROR","subagentRunId":{"x":"sk-1"}}"#] {
            assert!(one(data) == [FilterItem::Failed(StreamFailure::MalformedEvent)], "{data}");
        }
    }

    #[test]
    fn an_error_code_is_a_short_label() {
        for kind in ["RUN_ERROR", "SUBAGENT_ERROR"] {
            let code = |code: Value| passes(&json!({"type": kind, "subagentRunId": "s", "code": code})).get("code").cloned();
            for good in ["C", "a.b:c-d_9", &"x".repeat(64)] {
                assert_eq!(code(json!(good)), Some(json!(good)));
            }
            for bad in [
                json!(""),
                json!("x".repeat(65)),
                json!("a b"),
                json!("a/b"),
                json!("ä"),
                json!("a\n"),
                json!(401),
                json!(null),
                json!(["C"]),
            ] {
                assert_eq!(code(bad.clone()), None, "{bad}");
            }
        }
    }

    #[test]
    fn the_python_names_follow_the_same_rules() {
        let got = passes(&json!({"type": "X", "raw_event": {"api_key": "k"}, "thread_id": bound().to_string()}));
        assert_eq!(got, json!({"type": "X", "thread_id": THREAD}));
        let other = json!({"type": "X", "thread_id": "other"});
        assert_eq!(passes(&other), other);
    }

    #[test]
    fn the_input_of_run_started_is_removed() {
        let got = passes(&json!({"type": "RUN_STARTED", "threadId": bound().to_string(), "runId": "r", "input": {"threadId": bound().to_string()}}));
        assert_eq!(got, json!({"type": "RUN_STARTED", "threadId": THREAD, "runId": "r"}));
        let other = json!({"type": "ACTIVITY_DELTA", "input": 1});
        assert_eq!(passes(&other), other);
    }

    #[test]
    fn an_event_has_the_depth_limit_of_the_input() {
        let event = |depth: usize| format!(r#"{{"type":"X","s":"[[\"[[","v":{}1{}}}"#, "[".repeat(depth), "]".repeat(depth));
        // The event itself is one level.
        assert!(matches!(&one(&event(126))[..], [FilterItem::Frame(_)]));
        assert!(one(&event(127)) == [FilterItem::Failed(StreamFailure::MalformedEvent)]);
        let mut filter = EventFilter::new(1 << 20, &bound(), THREAD);
        let deep = format!("data: {}\n\n", event(200_000));
        assert!(filter.push(deep.as_bytes()) == [FilterItem::Failed(StreamFailure::MalformedEvent)]);
    }

    /// Some Python clients end a line at these characters, and then read a new `data:` line.
    #[test]
    fn no_frame_holds_a_line_separator() {
        for (c, escape) in [('\u{85}', r"\u0085"), ('\u{2028}', r"\u2028"), ('\u{2029}', r"\u2029")] {
            for (data, want) in [
                (format!(r#"{{"type":"X","a{c}":"{c}data: x"}}"#), format!(r#"{{"type":"X","a{escape}":"{escape}data: x"}}"#)),
                (format!(r#"{{"type":"X","rawEvent":1,"a":["{c}"]}}"#), format!(r#"{{"type":"X","a":["{escape}"]}}"#)),
            ] {
                assert!(one(&data) == [FilterItem::Frame(Bytes::from(format!("data: {want}\n\n")))], "{data:?}");
            }
            // Outside a text, it is not JSON.
            assert!(one(&format!(r#"{{"type":"X",{c}"a":1}}"#)) == [FilterItem::Failed(StreamFailure::MalformedEvent)]);
        }
        // Python also ends a line at these. JSON does not permit them with no escape.
        for c in ['\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}'] {
            assert!(one(&format!(r#"{{"type":"X","a":"{c}"}}"#)) == [FilterItem::Failed(StreamFailure::MalformedEvent)]);
        }
    }

    #[test]
    fn a_reserved_custom_event_is_dropped() {
        for name in ["paigasus.", "paigasus.x"] {
            assert!(one(&json!({"type": "CUSTOM", "name": name, "value": 1}).to_string()) == [FilterItem::Dropped(DroppedEvent::ReservedCustom)]);
        }
        for name in ["paigasus", "on_interrupt", "x.paigasus.y"] {
            passes(&json!({"type": "CUSTOM", "name": name, "value": 1}));
        }
    }

    /// Without it, the event could look like a success or like a different question.
    #[test]
    fn a_reserved_interrupt_ends_the_stream() {
        let event = |reasons: &[&str]| {
            let list: Vec<Value> = reasons.iter().map(|r| json!({"id": r, "reason": r, "metadata": {"n": 1}})).collect();
            json!({"type": "RUN_FINISHED", "threadId": "t", "runId": "r", "outcome": {"type": "interrupt", "interrupts": list}})
        };
        let kept = event(&["tool_call", "langgraph:interrupt"]);
        assert_eq!(passes(&kept), kept);
        for reasons in [&["paigasus:x"][..], &["paigasus:x", "tool_call"], &["tool_call", "paigasus:"]] {
            assert!(one(&event(reasons).to_string()) == [FilterItem::Failed(StreamFailure::ReservedInterrupt)], "{reasons:?}");
        }
    }

    #[test]
    fn other_outcomes_pass() {
        for outcome in [
            json!(null),
            json!("success"),
            json!({"type": "success"}),
            json!({"type": "x", "interrupts": null}),
            json!({"type": "interrupt", "interrupts": []}),
        ] {
            let event = json!({"type": "RUN_FINISHED", "outcome": outcome});
            assert_eq!(passes(&event), event);
        }
    }

    #[test]
    fn an_event_that_the_filter_cannot_read_ends_the_stream() {
        for data in [
            "x",
            "[]",
            "{}",
            r#"{"type":1}"#,
            r#"{"type":"TEXT_MESSAGE_END","type":"RAW"}"#,
            r#"{"type":"X"}{"type":"RAW"}"#,
            r#"{"type":"CUSTOM","name":["paigasus.x"]}"#,
            r#"{"type":"RUN_FINISHED","outcome":{"interrupts":{}}}"#,
            r#"{"type":"RUN_FINISHED","outcome":{"interrupts":[{"reason":["paigasus:x"]}]}}"#,
            r#"{"type":"RUN_FINISHED","outcome":{"interrupts":[{"reason":"a","reason":"paigasus:x"}]}}"#,
        ] {
            assert!(one(data) == [FilterItem::Failed(StreamFailure::MalformedEvent)], "{data}");
        }
        assert!(run(b"data: {\"type\":\"\xff\"}\n\n") == [FilterItem::Failed(StreamFailure::MalformedEvent)]);
    }

    #[test]
    fn the_event_size_limit_and_nothing_after_a_failure() {
        let big = format!("data: {{\"type\":\"X\",\"x\":\"{}\"}}\n\n", "a".repeat(5000));
        let mut filter = EventFilter::new(4096, &bound(), THREAD);
        let first = filter.push(format!("data: {{\"type\":\"A\"}}\n\n{big}data: {{\"type\":\"B\"}}\n\n").as_bytes());
        assert_eq!(first.len(), 2);
        assert!(first[1] == FilterItem::Failed(StreamFailure::EventTooLarge));
        assert!(filter.push(b"data: {\"type\":\"C\"}\n\n").is_empty());
        assert!(filter.finish().is_empty());
    }

    #[test]
    fn no_event_passes_after_the_end_of_the_run() {
        for (event, end) in [("{\"type\":\"RUN_FINISHED\",\ndata: \"runId\":\"r\"}", RunEnd::Finished), (r#"{"type":"RUN_ERROR"}"#, RunEnd::Error)] {
            let mut filter = EventFilter::new(4096, &bound(), THREAD);
            assert!(filter.push(b"data: {\"type\":\"X\",\"v\":\"RUN_FINISHED\"}\n\n").len() == 1 && filter.run_end().is_none());
            assert!(matches!(filter.push(format!("data: {event}\n\n").as_bytes())[..], [FilterItem::Frame(_)]));
            assert_eq!(filter.run_end(), Some(end));
            // The filter does not read a late event, so a late event cannot fail the run.
            let late = filter.push(b"data: {\"type\":\"RUN_STARTED\"}\n\ndata: nope\n\n: ping\n\n");
            let dropped = || FilterItem::Dropped(DroppedEvent::AfterEnd);
            assert!(late == [dropped(), dropped(), FilterItem::Comment(Bytes::from_static(COMMENT))]);
        }
        let mut filter = EventFilter::new(4096, &bound(), THREAD);
        filter.push(b"data: {\"type\":\"RUN_FINISHED\",\"outcome\":{\"interrupts\":[{\"reason\":\"paigasus:x\"}]}}\n\n");
        assert!(filter.run_end().is_none(), "an event that does not pass ends no run");
    }

    #[test]
    fn a_comment_has_no_text_of_the_agent_and_other_sse_fields_do_not_pass() {
        let items = run(":\n\n: ping\u{2028}data: {}\n\n:\u{b}data: {}\n\nevent: paigasus.x\nid: 5\nretry: 1\ndata: {\"type\":\"X\"}\n\n".as_bytes());
        let comment = || FilterItem::Comment(Bytes::from_static(b":\n\n"));
        assert!(items == [comment(), comment(), comment(), FilterItem::Frame(Bytes::from_static(b"data: {\"type\":\"X\"}\n\n"))]);
    }

    #[test]
    fn an_event_over_more_than_one_data_line() {
        let items = run(b"data: {\"type\":\"X\",\ndata: \"rawEvent\":1,\ndata: \"a\":[1,\ndata: 2]}\n\n");
        assert!(items == [FilterItem::Frame(Bytes::from_static(b"data: {\"type\":\"X\",\"a\":[1,\ndata: 2]}\n\n"))]);
    }
}
