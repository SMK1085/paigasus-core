// SPDX-License-Identifier: Apache-2.0

//! The filtering span processor. One instance wraps the batch processor of one exporter.
//!
//! It passes a span only when the bit of the exporter is set in the mask. It removes content
//! attributes, cuts long strings and drops a span when the queue is full. It never blocks.

use crate::observer::{DropReason, TraceExportObserver};
use crate::sampler::{MASK_KEY, mask_of};
use opentelemetry::trace::{SpanContext, TraceState};
use opentelemetry::{Array, Context, KeyValue, StringValue, Value};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::trace::{Span, SpanData, SpanProcessor};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Attribute keys with these prefixes hold prompt or completion content. A key is content when it
/// equals a prefix or starts with it.
pub const CONTENT_KEY_PREFIXES: [&str; 12] = [
    "gen_ai.prompt",
    "gen_ai.completion",
    "gen_ai.input.",
    "gen_ai.output.",
    "gen_ai.tool.call.",
    "langfuse.observation.input",
    "langfuse.observation.output",
    "langfuse.trace.input",
    "langfuse.trace.output",
    "mlflow.span",
    "input.value",
    "output.value",
];

/// The longest string attribute value, in bytes.
pub const MAX_ATTRIBUTE_VALUE_BYTES: usize = 32 * 1024;

/// True when `key` is a content key.
pub fn is_content_key(key: &str) -> bool {
    CONTENT_KEY_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Cut `value` to at most `max` bytes, at a UTF-8 char boundary.
pub fn truncate_utf8(value: &str, max: usize) -> &str {
    if value.len() <= max {
        return value;
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn cut(s: &StringValue) -> Option<StringValue> {
    let text = s.as_str();
    (text.len() > MAX_ATTRIBUTE_VALUE_BYTES).then(|| StringValue::from(truncate_utf8(text, MAX_ATTRIBUTE_VALUE_BYTES).to_string()))
}

fn clean(attributes: &mut Vec<KeyValue>, capture_content: bool) {
    if !capture_content {
        attributes.retain(|kv| !is_content_key(kv.key.as_str()));
    }
    for kv in attributes.iter_mut() {
        match &mut kv.value {
            Value::String(s) => {
                if let Some(short) = cut(s) {
                    *s = short;
                }
            }
            Value::Array(Array::String(items)) => {
                for s in items.iter_mut() {
                    if let Some(short) = cut(s) {
                        *s = short;
                    }
                }
            }
            _ => {}
        }
    }
}

/// A copy of `cx` without the exporter mask. The mask is local: it must not reach a backend.
/// Other TraceState entries stay.
fn without_mask(cx: &SpanContext) -> SpanContext {
    if cx.trace_state().get(MASK_KEY).is_none() {
        return cx.clone();
    }
    let state = cx.trace_state().delete(MASK_KEY).unwrap_or(TraceState::NONE);
    SpanContext::new(cx.trace_id(), cx.span_id(), cx.trace_flags(), cx.is_remote(), state)
}

/// Filters the spans of one exporter, then hands them to `inner`.
pub struct FilteringProcessor<P> {
    index: u32,
    name: Arc<str>,
    capture_content: bool,
    max_queue_size: usize,
    in_flight: Arc<AtomicUsize>,
    observer: Arc<dyn TraceExportObserver>,
    shutting_down: AtomicBool,
    /// The `on_end` calls between the `shutting_down` check and the end of the enqueue.
    admitting: AtomicUsize,
    inner: P,
}

impl<P> fmt::Debug for FilteringProcessor<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilteringProcessor").field("name", &self.name).field("index", &self.index).finish_non_exhaustive()
    }
}

impl<P> FilteringProcessor<P> {
    /// `in_flight` counts the spans that wait in the queue of `inner`. The exporter side lowers it.
    pub fn new(index: u32, name: Arc<str>, capture_content: bool, max_queue_size: usize, in_flight: Arc<AtomicUsize>, observer: Arc<dyn TraceExportObserver>, inner: P) -> Self {
        Self {
            index,
            name,
            capture_content,
            max_queue_size,
            in_flight,
            observer,
            shutting_down: AtomicBool::new(false),
            admitting: AtomicUsize::new(0),
            inner,
        }
    }

    /// From now on, `on_end` drops every span with the reason `shutdown`. The call returns after
    /// every `on_end` that passed the check has put its span in the queue, or at `until`. So a
    /// span either reaches the queue before the queue closes, or it is counted as a `shutdown`
    /// drop.
    ///
    /// The wait stops at `until`, because an admitted `on_end` runs the code of the observer and
    /// of the inner processor, and this filter does not control that code. At `until`, each call
    /// that is still admitted is counted as one `shutdown` drop. A late call that then reaches the
    /// queue before the queue closes is counted, but also exported.
    ///
    /// `shutdown_with_timeout` counts the other case: when the inner shutdown fails (for example
    /// at its timeout), each span that is still in the queue or in an export is one `shutdown`
    /// drop. The batch worker can still export such a span later, if the process lives long
    /// enough. So a span can be counted in error, but no span is lost without a count.
    pub fn begin_shutdown(&self, until: Instant) {
        // `SeqCst` on the flag and on `admitting`, here and in `on_end`: either `on_end` sees the
        // flag, or this loop sees its increment.
        self.shutting_down.store(true, Ordering::SeqCst);
        loop {
            let admitted = self.admitting.load(Ordering::SeqCst);
            if admitted == 0 {
                return;
            }
            if Instant::now() >= until {
                tracing::warn!(exporter = %self.name, admitted, "trace shutdown stopped the wait for admitted spans at the deadline");
                self.observer.spans_dropped(&self.name, DropReason::Shutdown, admitted as u64);
                return;
            }
            std::thread::yield_now();
        }
    }

    /// The exporter name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The spans that wait in the queue or in an export.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }
}

/// One `on_end` call in `admitting`. The drop lowers the count, also on a panic.
struct Admitted<'a>(&'a AtomicUsize);

impl<'a> Admitted<'a> {
    fn enter(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Admitted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<P: SpanProcessor> SpanProcessor for FilteringProcessor<P> {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        self.inner.on_start(span, cx);
    }

    fn on_end(&self, mut span: SpanData) {
        if mask_of(span.span_context.trace_state()) & 1u32.checked_shl(self.index).unwrap_or(0) == 0 {
            return;
        }
        // `span` is this exporter's own copy of the ended span. The live span context, which the
        // sampler reads for a new child, keeps the mask.
        span.span_context = without_mask(&span.span_context);
        for link in &mut span.links.links {
            link.span_context = without_mask(&link.span_context);
        }
        clean(&mut span.attributes, self.capture_content);
        for event in &mut span.events.events {
            clean(&mut event.attributes, self.capture_content);
        }
        for link in &mut span.links.links {
            clean(&mut link.attributes, self.capture_content);
        }
        let _admitted = Admitted::enter(&self.admitting);
        if self.shutting_down.load(Ordering::SeqCst) {
            self.observer.spans_dropped(&self.name, DropReason::Shutdown, 1);
            return;
        }
        let max = self.max_queue_size;
        if self.in_flight.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < max).then_some(n + 1)).is_err() {
            self.observer.spans_dropped(&self.name, DropReason::QueueFull, 1);
            return;
        }
        self.inner.on_end(span);
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    /// When the inner shutdown fails, the SDK does not say how many spans it did not flush. The
    /// in-flight count does: it holds each span in the queue or in an export. Each of them is
    /// counted as a `shutdown` drop. A repeated call (`AlreadyShutdown`) counts nothing.
    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        let result = self.inner.shutdown_with_timeout(timeout);
        if matches!(result, Err(ref error) if !matches!(error, OTelSdkError::AlreadyShutdown)) {
            let unexported = self.in_flight.load(Ordering::Acquire);
            if unexported > 0 {
                tracing::warn!(exporter = %self.name, unexported, "trace shutdown failed with spans that were not exported");
                self.observer.spans_dropped(&self.name, DropReason::Shutdown, unexported as u64);
            }
        }
        result
    }

    // Production does not use this forward: the provider holds the filter through an `Arc`, so
    // `build` sets the resource on the batch processor before it wraps it.
    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::InstrumentationScope;
    use opentelemetry::trace::{Event, Link, SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceId, TraceState};
    use std::sync::Mutex;
    use std::time::SystemTime;

    #[derive(Debug, Default)]
    struct Capture(Arc<Mutex<Vec<SpanData>>>);

    impl SpanProcessor for Capture {
        fn on_start(&self, _span: &mut Span, _cx: &Context) {}
        fn on_end(&self, span: SpanData) {
            self.0.lock().unwrap().push(span);
        }
        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }
        fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Count(Mutex<Vec<(String, DropReason, u64)>>);

    impl TraceExportObserver for Count {
        fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64) {
            self.0.lock().unwrap().push((exporter.to_string(), reason, count));
        }
        fn export_failed(&self, _exporter: &str) {}
    }

    struct Rig {
        filter: FilteringProcessor<Capture>,
        seen: Arc<Mutex<Vec<SpanData>>>,
        observer: Arc<Count>,
        in_flight: Arc<AtomicUsize>,
    }

    fn rig(index: u32, capture_content: bool, max_queue: usize) -> Rig {
        let capture = Capture::default();
        let seen = capture.0.clone();
        let observer = Arc::new(Count::default());
        let in_flight = Arc::new(AtomicUsize::new(0));
        let filter = FilteringProcessor::new(index, Arc::from("exp"), capture_content, max_queue, in_flight.clone(), observer.clone(), capture);
        Rig { filter, seen, observer, in_flight }
    }

    fn span_with(mask: &str, attributes: Vec<KeyValue>, event_attributes: Vec<KeyValue>, link_attributes: Vec<KeyValue>) -> SpanData {
        let state = TraceState::NONE.insert("paigasus", mask).unwrap();
        let ctx = SpanContext::new(TraceId::from(1u128), SpanId::from(1u64), TraceFlags::SAMPLED, false, state);
        let mut span = SpanData {
            span_context: ctx.clone(),
            parent_span_id: SpanId::INVALID,
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: "s".into(),
            start_time: SystemTime::UNIX_EPOCH,
            end_time: SystemTime::UNIX_EPOCH,
            attributes,
            dropped_attributes_count: 0,
            events: Default::default(),
            links: Default::default(),
            status: Status::Unset,
            instrumentation_scope: InstrumentationScope::builder("t").build(),
        };
        span.events.events.push(Event::new("e", SystemTime::UNIX_EPOCH, event_attributes, 0));
        span.links.links.push(Link::new(ctx, link_attributes, 0));
        span
    }

    fn plain(mask: &str) -> SpanData {
        span_with(mask, vec![], vec![], vec![])
    }

    const CONTENT: [&str; 12] = [
        "gen_ai.prompt",
        "gen_ai.completion",
        "gen_ai.input.messages",
        "gen_ai.output.messages",
        "gen_ai.tool.call.arguments",
        "langfuse.observation.input",
        "langfuse.observation.output",
        "langfuse.trace.input",
        "langfuse.trace.output",
        "mlflow.spanInputs",
        "input.value",
        "output.value",
    ];

    fn content_attrs() -> Vec<KeyValue> {
        let mut v: Vec<KeyValue> = CONTENT.iter().map(|k| KeyValue::new(*k, "secret")).collect();
        v.push(KeyValue::new("paigasus.run.id", "r1"));
        v
    }

    fn keys(attrs: &[KeyValue]) -> Vec<String> {
        attrs.iter().map(|kv| kv.key.to_string()).collect()
    }

    #[test]
    fn a_span_without_the_bit_is_not_passed_and_not_counted() {
        let r = rig(0, false, 10);
        r.filter.on_end(plain("2"));
        assert_eq!(r.seen.lock().unwrap().len(), 0);
        assert_eq!(r.observer.0.lock().unwrap().len(), 0);
        assert_eq!(r.in_flight.load(Ordering::SeqCst), 0);
        // Mask "1" has only bit 0 set, so the exporter with index 1 must not pass it.
        let r1 = rig(1, false, 10);
        r1.filter.on_end(plain("1"));
        assert_eq!(r1.seen.lock().unwrap().len(), 0);
        assert_eq!(r1.observer.0.lock().unwrap().len(), 0);
        assert_eq!(r1.in_flight.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_span_with_the_bit_is_passed() {
        let r = rig(1, false, 10);
        r.filter.on_end(plain("2"));
        assert_eq!(r.seen.lock().unwrap().len(), 1);
        assert_eq!(r.in_flight.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn content_keys_are_removed_without_capture_content() {
        let r = rig(0, false, 10);
        r.filter.on_end(span_with("1", content_attrs(), content_attrs(), content_attrs()));
        let seen = r.seen.lock().unwrap();
        let span = &seen[0];
        assert_eq!(keys(&span.attributes), ["paigasus.run.id"]);
        assert_eq!(keys(&span.events.events[0].attributes), ["paigasus.run.id"]);
        assert_eq!(keys(&span.links.links[0].attributes), ["paigasus.run.id"]);
    }

    #[test]
    fn content_keys_stay_with_capture_content() {
        let r = rig(0, true, 10);
        r.filter.on_end(span_with("1", content_attrs(), content_attrs(), content_attrs()));
        let seen = r.seen.lock().unwrap();
        let span = &seen[0];
        assert_eq!(span.attributes.len(), 13);
        assert_eq!(span.events.events[0].attributes.len(), 13);
        assert_eq!(span.links.links[0].attributes.len(), 13);
    }

    fn len_of(kv: &KeyValue) -> usize {
        match &kv.value {
            Value::String(s) => s.as_str().len(),
            _ => panic!("not a string"),
        }
    }

    #[test]
    fn every_string_value_is_cut_to_32_kib() {
        let r = rig(0, true, 10);
        let big = || {
            vec![
                KeyValue::new("k", "a".repeat(40000)),
                KeyValue::new("arr", Value::Array(Array::String(vec![StringValue::from("b".repeat(40000))]))),
            ]
        };
        r.filter.on_end(span_with("1", big(), big(), big()));
        let seen = r.seen.lock().unwrap();
        let span = &seen[0];
        assert_eq!(len_of(&span.attributes[0]), 32768);
        assert_eq!(len_of(&span.events.events[0].attributes[0]), 32768);
        assert_eq!(len_of(&span.links.links[0].attributes[0]), 32768);
        for attrs in [&span.attributes, &span.events.events[0].attributes, &span.links.links[0].attributes] {
            match &attrs[1].value {
                Value::Array(Array::String(items)) => {
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0].as_str().len(), 32768);
                }
                other => panic!("not a string array: {other:?}"),
            }
        }
    }

    #[test]
    fn truncation_keeps_a_char_boundary() {
        let value = format!("{}é", "a".repeat(32767));
        let cut = truncate_utf8(&value, MAX_ATTRIBUTE_VALUE_BYTES);
        assert_eq!(cut.len(), 32767);
        let r = rig(0, true, 10);
        r.filter.on_end(span_with("1", vec![KeyValue::new("k", value)], vec![], vec![]));
        assert_eq!(len_of(&r.seen.lock().unwrap()[0].attributes[0]), 32767);
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let r = rig(0, false, 2);
        for _ in 0..3 {
            r.filter.on_end(plain("1"));
        }
        assert_eq!(r.seen.lock().unwrap().len(), 2);
        assert_eq!(*r.observer.0.lock().unwrap(), [("exp".to_string(), DropReason::QueueFull, 1)]);
    }

    #[test]
    fn a_span_after_begin_shutdown_is_dropped_as_shutdown() {
        let r = rig(0, false, 10);
        r.filter.begin_shutdown(Instant::now() + Duration::from_secs(5));
        r.filter.on_end(plain("1"));
        assert_eq!(r.seen.lock().unwrap().len(), 0);
        assert_eq!(*r.observer.0.lock().unwrap(), [("exp".to_string(), DropReason::Shutdown, 1)]);
    }

    /// An inner processor whose `on_end` waits until the test releases it.
    struct Gate {
        entered: std::sync::mpsc::SyncSender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
        seen: Arc<Mutex<Vec<SpanData>>>,
    }

    impl fmt::Debug for Gate {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("Gate")
        }
    }

    impl SpanProcessor for Gate {
        fn on_start(&self, _span: &mut Span, _cx: &Context) {}
        fn on_end(&self, span: SpanData) {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
            self.seen.lock().unwrap().push(span);
        }
        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }
        fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
            Ok(())
        }
    }

    #[test]
    fn begin_shutdown_waits_for_an_admitted_span() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Gate {
            entered: entered_tx,
            release: Mutex::new(release_rx),
            seen: seen.clone(),
        };
        let observer = Arc::new(Count::default());
        let filter = Arc::new(FilteringProcessor::new(0, Arc::from("exp"), false, 10, Arc::new(AtomicUsize::new(0)), observer.clone(), gate));
        // The span passes the check, then waits inside the enqueue.
        let ender = std::thread::spawn({
            let filter = filter.clone();
            move || filter.on_end(plain("1"))
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("the span reaches the inner processor");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let closer = std::thread::spawn({
            let filter = filter.clone();
            move || {
                filter.begin_shutdown(Instant::now() + Duration::from_secs(60));
                done_tx.send(()).unwrap();
            }
        });
        assert!(
            done_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "begin_shutdown returned while an admitted span was not yet in the queue"
        );
        release_tx.send(()).unwrap();
        done_rx.recv_timeout(Duration::from_secs(5)).expect("begin_shutdown returns after the enqueue");
        ender.join().unwrap();
        closer.join().unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1, "the admitted span reached the queue");
        assert!(observer.0.lock().unwrap().is_empty(), "no drop");
        // A span after the shutdown is dropped and counted. It does not reach the queue.
        filter.on_end(plain("1"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(*observer.0.lock().unwrap(), [("exp".to_string(), DropReason::Shutdown, 1)]);
    }

    #[test]
    fn begin_shutdown_stops_at_the_deadline_and_counts_the_admitted_span() {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Gate {
            entered: entered_tx,
            release: Mutex::new(release_rx),
            seen: seen.clone(),
        };
        let observer = Arc::new(Count::default());
        let filter = Arc::new(FilteringProcessor::new(0, Arc::from("exp"), false, 10, Arc::new(AtomicUsize::new(0)), observer.clone(), gate));
        // The span passes the check, then pauses inside the enqueue past the deadline.
        let ender = std::thread::spawn({
            let filter = filter.clone();
            move || filter.on_end(plain("1"))
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("the span reaches the inner processor");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let closer = std::thread::spawn({
            let filter = filter.clone();
            move || {
                filter.begin_shutdown(Instant::now() + Duration::from_millis(100));
                done_tx.send(()).unwrap();
            }
        });
        let returned = done_rx.recv_timeout(Duration::from_secs(5));
        // Release the paused span before an assert can fail, so that no thread stays blocked.
        release_tx.send(()).unwrap();
        ender.join().unwrap();
        assert!(returned.is_ok(), "begin_shutdown waited past its deadline for a paused span");
        closer.join().unwrap();
        assert_eq!(
            *observer.0.lock().unwrap(),
            [("exp".to_string(), DropReason::Shutdown, 1)],
            "the span that was admitted at the deadline is counted as a shutdown drop"
        );
    }

    #[test]
    fn the_exported_span_has_no_mask_and_keeps_other_entries() {
        let r = rig(0, false, 10);
        let mut span = plain("1");
        let state = TraceState::NONE.insert("paigasus", "1").unwrap().insert("vendor", "x").unwrap();
        let cx = &span.span_context;
        span.span_context = SpanContext::new(cx.trace_id(), cx.span_id(), cx.trace_flags(), cx.is_remote(), state);
        r.filter.on_end(span);
        let seen = r.seen.lock().unwrap();
        // The OTLP transform of the exporter writes these header strings on the wire.
        let wire = opentelemetry_proto::tonic::trace::v1::Span::from(seen[0].clone());
        assert_eq!(wire.trace_state, "vendor=x");
        assert_eq!(wire.links.len(), 1);
        assert_eq!(wire.links[0].trace_state, "", "the link in this fixture has the mask only");
    }

    #[test]
    fn is_content_key_matches_equal_and_prefixed_keys() {
        assert!(is_content_key("input.value"));
        assert!(is_content_key("input.value.x"));
        assert!(!is_content_key("input"));
        assert!(!is_content_key("paigasus.run.id"));
    }
}
