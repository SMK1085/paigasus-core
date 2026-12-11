// SPDX-License-Identifier: Apache-2.0

//! The metrics of the trace export (SMA-798 spec 7.2, R10).
//!
//! `paigasus-telemetry` reports dropped spans and failed exports through its
//! [`TraceExportObserver`] trait. This adapter turns each report into a counter of
//! `paigasus-observability`.

use paigasus_observability::names;
use paigasus_telemetry::{DropReason, TraceExportObserver};

/// Counts the reports of the trace export pipeline in the two trace counters.
#[derive(Debug, Default, Clone, Copy)]
pub struct MetricsTraceObserver;

impl TraceExportObserver for MetricsTraceObserver {
    fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64) {
        metrics::counter!(names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, "exporter" => exporter.to_owned(), "reason" => reason.as_str()).increment(count);
    }

    fn export_failed(&self, exporter: &str) {
        metrics::counter!(names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, "exporter" => exporter.to_owned()).increment(1);
    }
}

/// Set each trace counter series to 0: one dropped series for each exporter and each reason, and
/// one failure series for each exporter. A new series starts at its first sample, so without
/// this prime `increase()` does not see the first drop or the first failure.
pub fn prime_trace_metrics(exporters: &[String]) {
    for exporter in exporters {
        for reason in DropReason::ALL {
            metrics::counter!(names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, "exporter" => exporter.clone(), "reason" => reason.as_str()).increment(0);
        }
        metrics::counter!(names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, "exporter" => exporter.clone()).increment(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    type Snapshot = Vec<(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, DebugValue)>;

    /// The value of the sample of `name` whose labels are exactly `labels`.
    fn sample<'a>(snapshot: &'a Snapshot, name: &str, labels: &[(&str, &str)]) -> Option<&'a DebugValue> {
        snapshot
            .iter()
            .find(|(key, _, _, _)| {
                let have: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
                key.key().name() == name && have.len() == labels.len() && labels.iter().all(|want| have.contains(want))
            })
            .map(|entry| &entry.3)
    }

    #[test]
    fn prime_trace_metrics_sets_every_series_to_zero() {
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        prime_trace_metrics(&["tempo".to_owned(), "langfuse".to_owned()]);
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        for exporter in ["tempo", "langfuse"] {
            for reason in ["queue_full", "shutdown"] {
                assert_eq!(
                    sample(&snapshot, names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, &[("exporter", exporter), ("reason", reason)]),
                    Some(&DebugValue::Counter(0)),
                    "{exporter} {reason}"
                );
            }
            assert_eq!(
                sample(&snapshot, names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, &[("exporter", exporter)]),
                Some(&DebugValue::Counter(0)),
                "{exporter}"
            );
        }
        assert_eq!(snapshot.len(), 6, "4 dropped series and 2 failure series, and nothing else");
    }

    #[test]
    fn the_observer_counts_drops_and_failures() {
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let observer = MetricsTraceObserver;
        observer.spans_dropped("tempo", DropReason::QueueFull, 3);
        observer.spans_dropped("tempo", DropReason::QueueFull, 4);
        observer.spans_dropped("tempo", DropReason::Shutdown, 2);
        observer.export_failed("langfuse");
        observer.export_failed("langfuse");
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, &[("exporter", "tempo"), ("reason", "queue_full")]),
            Some(&DebugValue::Counter(7))
        );
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, &[("exporter", "tempo"), ("reason", "shutdown")]),
            Some(&DebugValue::Counter(2))
        );
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, &[("exporter", "langfuse")]),
            Some(&DebugValue::Counter(2))
        );
        assert_eq!(snapshot.len(), 3, "the observer writes only the series it reports");
    }
}
