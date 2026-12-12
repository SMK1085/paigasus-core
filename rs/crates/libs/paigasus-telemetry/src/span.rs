// SPDX-License-Identifier: Apache-2.0

//! The span helpers that the host calls.
//!
//! They take a `tracing::Span` and plain strings. No signature names an OpenTelemetry type (R11).
//! Content goes only through the OpenTelemetry path. It is never a `tracing` field, so the JSON
//! log never sees it.

use std::sync::{Arc, OnceLock};

use opentelemetry::{Context, KeyValue};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use crate::filter::{MAX_ATTRIBUTE_VALUE_BYTES, is_content_key, truncate_utf8};
use crate::traceparent::{format_traceparent, parse_traceparent};

/// The span attribute for the input of an observation.
pub const INPUT_KEY: &str = "langfuse.observation.input";
/// The span attribute for the output of an observation.
pub const OUTPUT_KEY: &str = "langfuse.observation.output";
/// The span attribute that is `"true"` when `set_content` cut a value.
pub const CONTENT_TRUNCATED_KEY: &str = "paigasus.content.truncated";

/// The span attribute for the Langfuse session.
pub const SESSION_ID_KEY: &str = "langfuse.session.id";
/// The span attribute for the Langfuse user.
pub const USER_ID_KEY: &str = "langfuse.user.id";

const STATUS_FIELD: &str = "otel.status_description";

/// The Langfuse ids of one trace.
pub(crate) struct Ids {
    pub(crate) session: String,
    pub(crate) user: String,
}

/// The shared cell for the ids of one trace. A child span inherits the OpenTelemetry context of
/// its parent, so it reads the same cell. It is a typed context value and not baggage: no
/// propagator sends it.
#[derive(Clone, Default)]
pub(crate) struct TraceIds(pub(crate) Arc<OnceLock<Ids>>);

fn key_values(attributes: &[(&'static str, String)]) -> Vec<KeyValue> {
    attributes.iter().map(|(k, v)| KeyValue::new(*k, v.clone())).collect()
}

/// Add a link from `span` to the context in `traceparent`.
///
/// Returns `true` when the header parsed and a link was attempted. It does not prove that a link
/// attached: a disabled span (`Span::none()`) takes no link and still gives `true`. A value that is
/// not a valid `traceparent` gives `false` and no link.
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

/// Prepare the root span `span` to share its ids with its descendants. Call it right after the
/// span is made, before the first enter, link or event. The call removes any parent of `span`, so
/// use it on a root only.
///
/// Returns `false` when the span has already started, when it is disabled, or when no trace layer
/// is installed. Then `set_trace_ids` does nothing for this span.
pub fn prepare_trace_ids(span: &tracing::Span) -> bool {
    span.set_parent(Context::new().with_value(TraceIds::default())).is_ok()
}

/// Set the Langfuse ids on `span` and on each descendant that starts later. `span` is a root that
/// `prepare_trace_ids` prepared, or a descendant of it that started before the ids were known. The
/// first call wins. The ids reach the exporters only, not the log.
pub fn set_trace_ids(span: &tracing::Span, session: &str, user: &str) {
    let cx = span.context();
    let Some(cell) = cx.get::<TraceIds>() else {
        return;
    };
    let ids = Ids {
        session: session.to_owned(),
        user: user.to_owned(),
    };
    if cell.0.set(ids).is_ok() {
        set_metadata(span, SESSION_ID_KEY, session);
        set_metadata(span, USER_ID_KEY, user);
    }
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

    fn named<'a>(spans: &'a [FinishedSpan], name: &str) -> &'a FinishedSpan {
        let found: Vec<_> = spans.iter().filter(|s| s.name == name).collect();
        assert_eq!(found.len(), 1, "{name}: {spans:?}");
        found[0]
    }

    fn ids(span: &FinishedSpan) -> (Option<&str>, Option<&str>) {
        (span.attributes.get(SESSION_ID_KEY).map(String::as_str), span.attributes.get(USER_ID_KEY).map(String::as_str))
    }

    /// The root `r`, the child `early` from before the ids, then the child `c` and the grandchild
    /// `g`.
    fn trace_with_ids() {
        let root = tracing::info_span!(target: T, parent: None, "r");
        assert!(prepare_trace_ids(&root));
        root.in_scope(|| {
            tracing::info_span!(target: T, "early").in_scope(|| {});
            set_trace_ids(&tracing::Span::current(), "s1", "u1");
            // The first call wins.
            set_trace_ids(&tracing::Span::current(), "s2", "u2");
            tracing::info_span!(target: T, "c").in_scope(|| tracing::info_span!(target: T, "g").in_scope(|| {}));
        });
    }

    #[test]
    fn the_ids_reach_every_later_descendant() {
        let (cap, _guard) = capture(&traces_config(&[("a", &["r"], true), ("b", &["r"], false)]));
        trace_with_ids();
        for exporter in ["a", "b"] {
            let spans = cap.spans(exporter);
            assert_eq!(spans.len(), 4, "{spans:?}");
            let root = named(&spans, "r");
            assert_eq!(root.parent_span_id, "0000000000000000", "still a root: {root:?}");
            assert!(spans.iter().all(|s| s.trace_id == root.trace_id), "one trace: {spans:?}");
            for name in ["r", "c", "g"] {
                assert_eq!(ids(named(&spans, name)), (Some("s1"), Some("u1")), "{exporter} {name}");
            }
            assert_eq!(ids(named(&spans, "early")), (None, None), "{exporter}");
        }
    }

    #[test]
    fn an_id_is_written_once_on_each_span() {
        let (cap, _guard) = capture(&traces_config(&[("a", &["r"], true), ("b", &["r"], false)]));
        trace_with_ids();
        for exporter in ["a", "b"] {
            assert_eq!(cap.spans(exporter).len(), 4, "the flush filled the store");
            let store = cap.store(exporter);
            let raw = store.lock().expect("the store");
            for span in raw.iter() {
                let want = usize::from(span.name != "early");
                for key in [SESSION_ID_KEY, USER_ID_KEY] {
                    let count = span.attributes.iter().filter(|kv| kv.key.as_str() == key).count();
                    assert_eq!(count, want, "{exporter} {} {key}: {:?}", span.name, span.attributes);
                }
            }
        }
    }

    #[test]
    fn a_root_made_inside_the_run_gets_no_ids() {
        let (cap, _guard) = capture(&traces_config(&[("a", &["r", "other"], true)]));
        let root = tracing::info_span!(target: T, parent: None, "r");
        assert!(prepare_trace_ids(&root));
        root.in_scope(|| {
            set_trace_ids(&root, "s1", "u1");
            tracing::info_span!(target: T, parent: None, "other").in_scope(|| {});
        });
        assert!(!prepare_trace_ids(&root), "the span has started");
        drop(root);
        let spans = cap.spans("a");
        assert_eq!(ids(named(&spans, "r")), (Some("s1"), Some("u1")), "positive control");
        let other = named(&spans, "other");
        assert_ne!(other.trace_id, named(&spans, "r").trace_id);
        assert_eq!(ids(other), (None, None), "{other:?}");
    }

    #[test]
    fn a_prepared_root_keeps_the_sampling_decision() {
        let mut cfg = root_cfg();
        cfg.sample_ratio = 0.0;
        let (cap, _guard) = capture(&cfg);
        trace_with_ids();
        assert!(cap.spans("a").is_empty());
    }

    #[test]
    fn the_trace_ids_do_not_reach_the_log() {
        let (cap, layer) = capture_layer(&root_cfg());
        let (log, _guard) = paigasus_logging::test_support::capture_json("info", Some(layer));
        let root = tracing::info_span!(target: T, parent: None, "r");
        assert!(prepare_trace_ids(&root));
        set_trace_ids(&root, "MARK-SESSION", "MARK-USER");
        root.in_scope(|| tracing::info_span!(target: T, "c").in_scope(|| tracing::info!(target: T, "in the child")));
        drop(root);
        assert_eq!(ids(named(&cap.spans("a"), "c")), (Some("MARK-SESSION"), Some("MARK-USER")), "positive control");
        let text = log.text();
        assert!(text.contains("in the child"), "positive control: {text}");
        assert!(!text.contains("MARK-"), "an id reached the log: {text}");
    }

    #[test]
    fn add_event_and_metadata_go_to_otel_only() {
        let (cap, layer) = capture_layer(&root_cfg());
        let (log, _guard) = paigasus_logging::test_support::capture_json("info", Some(layer));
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
        let text = log.text();
        assert!(text.contains("after the helpers"), "positive control: {text}");
        for marker in ["MARK-CONTENT", "MARK-META", "MARK-EVENT", "MARK-ATTR"] {
            assert!(!text.contains(marker), "{marker} reached the log: {text}");
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "does not declare otel.status_description")]
    fn set_error_status_on_a_span_without_the_field_is_visible() {
        let (_cap, _guard) = capture(&root_cfg());
        let span = tracing::info_span!(target: T, "r");
        set_error_status(&span, "transient");
    }

    #[test]
    #[cfg(not(debug_assertions))]
    fn set_error_status_on_a_span_without_the_field_does_not_panic_in_release() {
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
