// SPDX-License-Identifier: Apache-2.0

//! The production log stack with the trace layer (SMA-798 spec 7.2, 7.4 and 8). No Docker.
//!
//! The stack is `paigasus_logging`'s production subscriber with the capture pipeline of
//! `paigasus-telemetry` as the extra layer. Each test sets `RUST_LOG`, so it needs one process
//! for each test (nextest).

use paigasus_telemetry::testing::{capture_layer, traces_config};
use paigasus_telemetry::{INPUT_KEY, set_content};

/// Set `RUST_LOG` for this process, or remove it with `None`.
fn set_rust_log(value: Option<&str>) {
    // The `set_var` and `remove_var` calls are sound only when no other test shares this
    // process. nextest sets `NEXTEST_EXECUTION_MODE=process-per-test` in each test process.
    assert_eq!(std::env::var("NEXTEST_EXECUTION_MODE").as_deref(), Ok("process-per-test"), "run this test under nextest");
    // SAFETY: one test in this process (checked above), and no other thread runs yet.
    unsafe {
        match value {
            Some(v) => std::env::set_var("RUST_LOG", v),
            None => std::env::remove_var("RUST_LOG"),
        }
    }
}

/// Spec 7.4: content goes to the exporter that opts in, and never to the JSON log.
#[test]
fn content_is_in_the_exported_span_and_not_in_the_json_log() {
    set_rust_log(None);
    let (capture, layer) = capture_layer(&traces_config(&[("a", &["agent_host.run"], true)]));
    let (logs, _guard) = paigasus_logging::test_support::capture_json("trace", Some(layer));
    // The content field is declared, so a regression that records content as a `tracing` field
    // puts it into the JSON span list of the next event.
    let span = tracing::info_span!(target: "paigasus_agent_host::test", parent: None, "agent_host.run", langfuse.observation.input = tracing::field::Empty);
    span.in_scope(|| tracing::info!(target: "paigasus_agent_host::test", "inside"));
    set_content(&span, INPUT_KEY, "MARKER-7c1");
    // Ruling P6: one more event inside the span, after the content is set.
    span.in_scope(|| tracing::info!(target: "paigasus_agent_host::test", "after-content"));
    drop(span);

    // Positive control: the exporter got the content.
    let spans = capture.spans("a");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].attributes.get(INPUT_KEY).map(String::as_str), Some("MARKER-7c1"), "{spans:?}");
    let text = logs.text();
    assert!(text.contains("inside") && text.contains("after-content"), "the JSON layer must log both events: {text:?}");
    assert!(!text.contains("MARKER-7c1"), "content reached the JSON log: {text:?}");
}

/// Spec 7.2: `RUST_LOG` filters the JSON log only. An INFO span still reaches the trace layer.
#[test]
fn rust_log_warn_still_exports_spans() {
    set_rust_log(Some("warn"));
    let (capture, layer) = capture_layer(&traces_config(&[("a", &["agent_host.run"], false)]));
    let (logs, _guard) = paigasus_logging::test_support::capture_json("info", Some(layer));
    let span = tracing::info_span!(target: "paigasus_agent_host::test", parent: None, "agent_host.run");
    span.in_scope(|| tracing::info!(target: "paigasus_agent_host::test", "info-probe"));
    drop(span);
    // Positive control: the JSON layer works and writes a WARN line.
    tracing::warn!(target: "paigasus_agent_host::test", "warn-probe");

    let spans = capture.spans("a");
    assert_eq!(spans.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["agent_host.run"], "the INFO span must be exported");
    assert_eq!(spans[0].events.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["info-probe"], "the INFO event must be exported");
    let text = logs.text();
    assert!(text.contains("warn-probe"), "RUST_LOG=warn keeps WARN in the JSON log: {text:?}");
    assert!(!text.contains("info-probe"), "RUST_LOG=warn must hide the INFO event from the JSON log: {text:?}");
    assert!(!text.contains("agent_host.run"), "RUST_LOG=warn must hide the INFO span from the JSON log: {text:?}");
}
