// SPDX-License-Identifier: Apache-2.0

//! The span helpers that the host calls.
//!
//! They take a `tracing::Span` and plain strings. No signature names an OpenTelemetry type (R11).
//! Content goes only through the OpenTelemetry path. It is never a `tracing` field, so the JSON
//! log never sees it.

use opentelemetry::KeyValue;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use crate::filter::{MAX_ATTRIBUTE_VALUE_BYTES, is_content_key, truncate_utf8};
use crate::traceparent::{format_traceparent, parse_traceparent};

/// The span attribute for the input of an observation.
pub const INPUT_KEY: &str = "langfuse.observation.input";
/// The span attribute for the output of an observation.
pub const OUTPUT_KEY: &str = "langfuse.observation.output";
/// The span attribute that is `"true"` when `set_content` cut a value.
pub const CONTENT_TRUNCATED_KEY: &str = "paigasus.content.truncated";

const STATUS_FIELD: &str = "otel.status_description";

fn key_values(attributes: &[(&'static str, String)]) -> Vec<KeyValue> {
    attributes.iter().map(|(k, v)| KeyValue::new(*k, v.clone())).collect()
}

/// Add a link from `span` to the context in `traceparent`.
///
/// Returns `true` when a link was added. A value that is not a valid `traceparent` adds no link.
pub fn link_traceparent(span: &tracing::Span, traceparent: &str, attributes: &[(&'static str, String)]) -> bool {
    let Some(cx) = parse_traceparent(traceparent) else {
        return false;
    };
    span.add_link_with_attributes(cx, key_values(attributes));
    true
}

/// The `traceparent` of `span`. `None` when the span is not sampled.
pub fn traceparent_of(span: &tracing::Span) -> Option<String> {
    let context = span.context();
    let otel_span = opentelemetry::trace::TraceContextExt::span(&context);
    let cx = otel_span.span_context();
    (cx.is_valid() && cx.is_sampled()).then(|| format_traceparent(cx))
}

/// Set a content attribute on `span`, for the exporters that opt in.
///
/// A key that is not a content key writes nothing. A value over 32 KiB is cut at a UTF-8 char
/// boundary, and `paigasus.content.truncated` is set to `"true"`.
pub fn set_content(span: &tracing::Span, key: &'static str, value: &str) {
    if !is_content_key(key) {
        return;
    }
    let cut = truncate_utf8(value, MAX_ATTRIBUTE_VALUE_BYTES);
    span.set_attribute(key, cut.to_string());
    if cut.len() < value.len() {
        span.set_attribute(CONTENT_TRUNCATED_KEY, "true");
    }
}

/// Set a metadata attribute on `span`. The attribute reaches the exporters only. A content key is
/// still stripped for an exporter that does not opt in.
pub fn set_metadata(span: &tracing::Span, key: &'static str, value: &str) {
    span.set_attribute(key, value.to_string());
}

/// Add a span event to `span`. The event reaches the exporters only, not the log.
pub fn add_event(span: &tracing::Span, name: &'static str, attributes: &[(&'static str, String)]) {
    span.add_event(name, key_values(attributes));
}

/// Set the status of `span` to `Error`, with `class` as the description.
///
/// The span must declare `otel.status_description = tracing::field::Empty`. The status comes only
/// from this field. ERROR events never reach the trace layer (ruling C).
///
/// When the span does not declare the field, the record does nothing. The helper then logs one
/// warning with the span name. A debug build also panics.
pub fn set_error_status(span: &tracing::Span, class: &str) {
    if let Some(meta) = span.metadata()
        && meta.fields().field(STATUS_FIELD).is_none()
    {
        tracing::warn!(span = meta.name(), "set_error_status: the span does not declare {STATUS_FIELD}, so the status stays unset");
        debug_assert!(false, "set_error_status: span `{}` does not declare {STATUS_FIELD}", meta.name());
        return;
    }
    span.record(STATUS_FIELD, class);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FinishedSpan, capture, capture_layer, traces_config};
    use std::sync::{Arc, Mutex, PoisonError};
    use tracing_subscriber::layer::SubscriberExt as _;

    const T: &str = "paigasus_agent_host::test";
    const GOOD: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    fn root_cfg() -> crate::config::TracesConfig {
        traces_config(&[("a", &["r"], true)])
    }

    fn only(spans: Vec<FinishedSpan>) -> FinishedSpan {
        assert_eq!(spans.len(), 1, "{spans:?}");
        spans.into_iter().next().expect("one span")
    }

    #[test]
    fn a_valid_traceparent_gives_a_link_with_attributes() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        assert!(link_traceparent(&span, GOOD, &[("cloudevents.event_id", "e1".to_string())]));
        drop(span);
        let s = only(cap.spans("a"));
        assert_eq!(s.links.len(), 1, "{s:?}");
        assert_eq!(s.links[0].trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(s.links[0].span_id, "00f067aa0ba902b7");
        assert_eq!(s.links[0].attributes.get("cloudevents.event_id").map(String::as_str), Some("e1"));
    }

    #[test]
    fn an_invalid_traceparent_gives_no_link() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        assert!(!link_traceparent(&span, "00-nonsense", &[]));
        drop(span);
        assert!(only(cap.spans("a")).links.is_empty());
    }

    #[test]
    fn traceparent_of_a_sampled_span_has_its_ids() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        let header = traceparent_of(&span).expect("sampled");
        drop(span);
        let s = only(cap.spans("a"));
        assert_eq!(header, format!("00-{}-{}-01", s.trace_id, s.span_id));
    }

    #[test]
    fn traceparent_of_a_dropped_span_is_none() {
        let mut cfg = root_cfg();
        cfg.sample_ratio = 0.0;
        let (_cap, _guard) = capture(&cfg);
        let span = tracing::info_span!(target: T, "r");
        assert_eq!(traceparent_of(&span), None);
    }

    #[test]
    fn set_content_truncates_and_flags() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        // Three-byte chars: 13334 of them are 40002 bytes, and 32768 is not a multiple of 3.
        let long = "\u{20ac}".repeat(13_334);
        set_content(&span, INPUT_KEY, &long);
        set_content(&span, OUTPUT_KEY, "short");
        drop(span);
        let s = only(cap.spans("a"));
        let input = &s.attributes[INPUT_KEY];
        assert!(input.len() <= MAX_ATTRIBUTE_VALUE_BYTES && input.len() > MAX_ATTRIBUTE_VALUE_BYTES - 3, "{}", input.len());
        assert!(input.chars().all(|c| c == '\u{20ac}'));
        assert_eq!(s.attributes[CONTENT_TRUNCATED_KEY], "true");
        assert_eq!(s.attributes[OUTPUT_KEY], "short");

        let span = tracing::info_span!(target: T, "r");
        set_content(&span, INPUT_KEY, "short");
        drop(span);
        let spans = cap.spans("a");
        let short = spans.iter().find(|s| !s.attributes.contains_key(CONTENT_TRUNCATED_KEY)).expect("the short span has no flag");
        assert_eq!(short.attributes[INPUT_KEY], "short");
    }

    #[test]
    fn set_content_refuses_a_key_that_is_not_content() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        set_content(&span, "paigasus.run.id", "x");
        set_content(&span, INPUT_KEY, "positive control");
        drop(span);
        let s = only(cap.spans("a"));
        assert!(!s.attributes.contains_key("paigasus.run.id"), "{s:?}");
        assert_eq!(s.attributes[INPUT_KEY], "positive control");
    }

    #[test]
    fn content_reaches_only_the_exporter_that_opts_in() {
        let cfg = traces_config(&[("a", &["r"], true), ("b", &["r"], false)]);
        let (cap, _guard) = capture(&cfg);
        let span = tracing::info_span!(target: T, "r");
        set_content(&span, INPUT_KEY, "m1");
        set_metadata(&span, "input.value", "m2");
        add_event(&span, "e", &[("gen_ai.prompt", "m3".to_string())]);
        assert!(link_traceparent(&span, GOOD, &[("output.value", "m4".to_string())]));
        set_metadata(&span, "paigasus.x", "1");
        drop(span);
        let a = only(cap.spans("a"));
        assert_eq!(a.attributes[INPUT_KEY], "m1");
        assert_eq!(a.attributes["input.value"], "m2");
        assert_eq!(a.events[0].attributes["gen_ai.prompt"], "m3");
        assert_eq!(a.links[0].attributes["output.value"], "m4");
        assert_eq!(a.attributes["paigasus.x"], "1");
        let b = only(cap.spans("b"));
        assert!(!b.attributes.contains_key(INPUT_KEY) && !b.attributes.contains_key("input.value"), "{b:?}");
        assert!(b.events[0].attributes.is_empty(), "{b:?}");
        assert!(b.links[0].attributes.is_empty(), "{b:?}");
        assert_eq!(b.attributes["paigasus.x"], "1");
    }

    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn add_event_and_metadata_go_to_otel_only() {
        let (cap, layer) = capture_layer(&root_cfg());
        let log = Buf::default();
        let sink = log.clone();
        let fmt = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(move || sink.clone());
        let subscriber = tracing_subscriber::registry().with(layer).with(fmt);
        let _guard = tracing::subscriber::set_default(subscriber);
        let span = tracing::info_span!(target: T, "r");
        span.in_scope(|| {
            set_content(&span, INPUT_KEY, "MARK-CONTENT");
            set_metadata(&span, "paigasus.meta", "MARK-META");
            add_event(&span, "MARK-EVENT", &[("k", "MARK-ATTR".to_string())]);
            tracing::info!(target: T, "after the helpers");
        });
        drop(span);
        let s = only(cap.spans("a"));
        assert_eq!(s.attributes[INPUT_KEY], "MARK-CONTENT");
        assert_eq!(s.attributes["paigasus.meta"], "MARK-META");
        assert_eq!(s.events.iter().filter(|e| e.name == "MARK-EVENT").count(), 1, "{s:?}");
        let text = String::from_utf8(log.0.lock().unwrap_or_else(PoisonError::into_inner).clone()).expect("utf8");
        assert!(text.contains("after the helpers"), "positive control: {text}");
        for marker in ["MARK-CONTENT", "MARK-META", "MARK-EVENT", "MARK-ATTR"] {
            assert!(!text.contains(marker), "{marker} reached the log: {text}");
        }
    }

    #[test]
    #[should_panic(expected = "does not declare otel.status_description")]
    fn set_error_status_on_a_span_without_the_field_is_visible() {
        let (_cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        set_error_status(&span, "transient");
    }

    #[test]
    fn set_error_status_on_a_disabled_span_does_not_panic() {
        set_error_status(&tracing::Span::none(), "transient");
    }

    #[test]
    fn set_error_status_records_the_class_as_the_description() {
        let (cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r", otel.status_description = tracing::field::Empty);
        set_error_status(&span, "transient");
        drop(span);
        let s = only(cap.spans("a"));
        assert!(s.status_error, "{s:?}");
        assert_eq!(s.status_description, "transient");
    }
}
