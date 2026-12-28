// SPDX-License-Identifier: Apache-2.0
//! The events of the answer (spec 8.3 and 8.4). The filter does not check the order of the events,
//! and an event type that it does not know passes.

use bytes::Bytes;
use serde_json::value::RawValue;

use super::input::Members;
use super::thread::BoundThreadId;
use crate::sse::{SseItem, SseSplitter, frame};

/// The text of each `RUN_ERROR` event of an agent. The text of the agent can hold data of its model
/// client.
pub const RUN_ERROR_TEXT: &str = "The agent reported an error.";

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
    /// One interrupt with a reason of the platform. The event itself passes without it.
    ReservedInterrupt,
}

/// Why the stream must end. The filter gives no frame after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum StreamFailure {
    #[error("an event of the agent is larger than the limit")]
    EventTooLarge,
    /// An event that is not a JSON object with a `type`, or that has a duplicate key or a wrong type
    /// where the filter reads it. The filter cannot apply its rules to it.
    #[error("an event of the agent is not a valid AG-UI event")]
    MalformedEvent,
    /// Each interrupt of the run has a reason of the platform. With no interrupt left, the event is
    /// not valid, and an event with no outcome means success.
    #[error("the run of the agent stopped at an interrupt with a reserved reason")]
    ReservedInterrupt,
}

/// One result of the filter, in the order of the stream. A frame holds content of the agent, so the
/// type has no `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum FilterItem {
    /// One SSE event for the client.
    Frame(Bytes),
    /// One SSE comment of the agent.
    Comment(Bytes),
    Dropped(DroppedEvent),
    /// The last item.
    Failed(StreamFailure),
}

/// Reads the answer of the agent and gives the frames for the client.
pub struct EventFilter {
    splitter: SseSplitter,
    bound: String,
    /// The `threadId` of the client as JSON text.
    thread_id: Box<RawValue>,
    failed: bool,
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
        }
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
                SseItem::Comment(c) => {
                    out.push(FilterItem::Comment(c.frame()));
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

    fn event(&self, data: &[u8], out: &mut Vec<FilterItem>) -> Result<(), StreamFailure> {
        let Members(members) = serde_json::from_slice(data).map_err(|_| StreamFailure::MalformedEvent)?;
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
            _ => {}
        }

        let mut changed = false;
        let mut event: Vec<(String, Box<RawValue>)> = Vec::with_capacity(members.len() + 1);
        for (key, value) in members {
            let new = match key.as_str() {
                "rawEvent" => {
                    changed = true;
                    continue;
                }
                "threadId" if is_text(value, &self.bound) => Some(self.thread_id.clone()),
                "message" if kind == "RUN_ERROR" => continue, // added below
                "outcome" if kind == "RUN_FINISHED" => outcome(value, out)?,
                _ => None,
            };
            changed |= new.is_some();
            event.push((key, new.unwrap_or_else(|| value.to_owned())));
        }
        if kind == "RUN_ERROR" {
            changed = true;
            event.push(("message".to_owned(), json_text(RUN_ERROR_TEXT)));
        }
        out.push(FilterItem::Frame(if changed { frame(None, object(&event).as_bytes()) } else { frame(None, data) }));
        Ok(())
    }
}

/// The outcome of a `RUN_FINISHED` event without the reserved interrupts. `None` when it has none.
fn outcome(raw: &RawValue, out: &mut Vec<FilterItem>) -> Result<Option<Box<RawValue>>, StreamFailure> {
    // Only an object can hold interrupts.
    if !raw.get().starts_with('{') {
        return Ok(None);
    }
    let Members(members) = parse(raw)?;
    let Some(list) = member(&members, "interrupts").filter(|l| l.get() != "null") else {
        return Ok(None);
    };
    let interrupts: Vec<&RawValue> = parse(list)?;
    let total = interrupts.len();
    let mut kept = Vec::with_capacity(total);
    for interrupt in interrupts {
        let Members(fields) = parse(interrupt)?;
        let reason = member(&fields, "reason").map(text).transpose()?;
        if reason.is_some_and(|r| r.starts_with(RESERVED_REASON_PREFIX)) {
            out.push(FilterItem::Dropped(DroppedEvent::ReservedInterrupt));
        } else {
            kept.push(interrupt.get());
        }
    }
    if kept.len() == total {
        return Ok(None);
    }
    if kept.is_empty() {
        return Err(StreamFailure::ReservedInterrupt);
    }
    let kept = raw_json(format!("[{}]", kept.join(",")));
    let members: Vec<_> = members
        .into_iter()
        .map(|(key, value)| {
            let value = if key == "interrupts" { kept.clone() } else { value.to_owned() };
            (key, value)
        })
        .collect();
    Ok(Some(raw_json(object(&members))))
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

/// `json` is made of values that serde_json accepted.
fn raw_json(json: String) -> Box<RawValue> {
    RawValue::from_string(json).expect("a list or an object of valid JSON values is valid JSON")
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
    fn the_text_of_a_run_error_is_replaced() {
        let got = passes(&json!({"type": "RUN_ERROR", "message": "401 key sk-1", "code": "C", "rawEvent": 1}));
        assert_eq!(got, json!({"type": "RUN_ERROR", "code": "C", "message": RUN_ERROR_TEXT}));
        assert_eq!(passes(&json!({"type": "RUN_ERROR"}))["message"], RUN_ERROR_TEXT);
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

    #[test]
    fn a_reserved_interrupt_is_dropped() {
        let event = |reasons: &[&str]| {
            let list: Vec<Value> = reasons.iter().map(|r| json!({"id": r, "reason": r, "metadata": {"n": 1}})).collect();
            json!({"type": "RUN_FINISHED", "threadId": "t", "runId": "r", "outcome": {"type": "interrupt", "interrupts": list}})
        };
        let all_kept = event(&["tool_call", "langgraph:interrupt"]);
        assert_eq!(passes(&all_kept), all_kept);
        let items = one(&event(&["paigasus:approval", "tool_call"]).to_string());
        assert!(items[0] == FilterItem::Dropped(DroppedEvent::ReservedInterrupt));
        assert_eq!(json_of(&items[1]), event(&["tool_call"]));
    }

    /// Without its last interrupt, the event must not look like a success.
    #[test]
    fn an_outcome_with_only_reserved_interrupts_ends_the_stream() {
        let items = one(r#"{"type":"RUN_FINISHED","outcome":{"type":"interrupt","interrupts":[{"id":"1","reason":"paigasus:x"}]}}"#);
        assert!(items == [FilterItem::Dropped(DroppedEvent::ReservedInterrupt), FilterItem::Failed(StreamFailure::ReservedInterrupt)]);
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
    fn comments_pass_and_other_sse_fields_do_not() {
        let items = run(b":\n\n: ping\n\nevent: paigasus.x\nid: 5\nretry: 1\ndata: {\"type\":\"X\"}\n\n");
        let want = [
            FilterItem::Comment(Bytes::from_static(b":\n\n")),
            FilterItem::Comment(Bytes::from_static(b": ping\n\n")),
            FilterItem::Frame(Bytes::from_static(b"data: {\"type\":\"X\"}\n\n")),
        ];
        assert!(items == want);
    }

    #[test]
    fn an_event_over_more_than_one_data_line() {
        let items = run(b"data: {\"type\":\"X\",\ndata: \"rawEvent\":1,\ndata: \"a\":[1,\ndata: 2]}\n\n");
        assert!(items == [FilterItem::Frame(Bytes::from_static(b"data: {\"type\":\"X\",\"a\":[1,\ndata: 2]}\n\n"))]);
    }
}
