// SPDX-License-Identifier: Apache-2.0

//! The observer trait and the observed exporter.
//!
//! The host implements the trait to count dropped spans and export failures. The observed
//! exporter wraps a real exporter. It lowers the in-flight counter and reports each failure.

use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Why the pipeline dropped a span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// The queue of the exporter was full.
    QueueFull,
    /// The exporter was shutting down.
    Shutdown,
}

impl DropReason {
    /// Every reason, in a fixed order.
    pub const ALL: [Self; 2] = [Self::QueueFull, Self::Shutdown];

    /// The metric label value of the reason.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QueueFull => "queue_full",
            Self::Shutdown => "shutdown",
        }
    }
}

/// Receives the events of the trace export pipeline. A method must not block.
pub trait TraceExportObserver: Send + Sync + 'static {
    /// `count` spans of `exporter` were dropped for `reason`.
    fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64);
    /// An export call of `exporter` failed.
    fn export_failed(&self, exporter: &str);
}

/// The interval of the failure warning of one exporter.
const WARN_INTERVAL: Duration = Duration::from_secs(60);

/// Allows at most one warning in each interval. It counts every failure.
#[derive(Debug)]
pub struct FailureWarnLimiter {
    interval: Duration,
    state: Mutex<LimiterState>,
}

#[derive(Debug, Default)]
struct LimiterState {
    failures_since_warning: u64,
    last_warning: Option<Instant>,
}

impl FailureWarnLimiter {
    /// A limiter that allows one warning in each `interval`.
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            state: Mutex::new(LimiterState::default()),
        }
    }

    /// Records one failure at `now`. Returns the count of failures since the last warning, this
    /// one included, when a warning is due. Returns `None` when the warning is rate limited.
    pub fn on_failure(&self, now: Instant) -> Option<u64> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.failures_since_warning += 1;
        let due = match state.last_warning {
            None => true,
            Some(last) => now.saturating_duration_since(last) >= self.interval,
        };
        if due {
            state.last_warning = Some(now);
            Some(std::mem::take(&mut state.failures_since_warning))
        } else {
            None
        }
    }
}

/// A short, safe name for an export error. It never holds a header value or a response body.
///
/// The texts that it reads come from `opentelemetry-otlp` 0.33.1, not from this crate:
/// `HTTP export failed with status code: {code}` (`src/exporter/http/mod.rs:554`) and
/// `HTTP export failed: network error` (`mod.rs:532`). The test
/// `error_class_reads_the_errors_of_the_real_otlp_exporter` in `provider.rs` pins them. If an
/// update changes them, the class falls back to `export_error`, which is still safe.
pub fn error_class(error: &OTelSdkError) -> String {
    match error {
        OTelSdkError::Timeout(_) => "timeout".to_string(),
        OTelSdkError::AlreadyShutdown => "shutdown".to_string(),
        OTelSdkError::InternalFailure(message) => {
            if let Some((_, rest)) = message.split_once("status code: ") {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                if digits.len() == 3 {
                    return format!("status {digits}");
                }
            }
            if message == "HTTP export failed: network error" {
                "network".to_string()
            } else {
                "export_error".to_string()
            }
        }
    }
}

/// Lowers the in-flight counter by `count` when it drops. It drops on success, on failure and
/// when the export future is dropped before it completes.
struct SlotGuard {
    in_flight: Arc<AtomicUsize>,
    count: usize,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(self.count, Ordering::AcqRel);
    }
}

/// Wraps an exporter. It releases the in-flight slots of each batch and reports each failure.
pub struct ObservedExporter<E> {
    name: Arc<str>,
    inner: E,
    in_flight: Arc<AtomicUsize>,
    observer: Arc<dyn TraceExportObserver>,
    limiter: FailureWarnLimiter,
}

impl<E> fmt::Debug for ObservedExporter<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObservedExporter").field("name", &self.name).finish_non_exhaustive()
    }
}

impl<E> ObservedExporter<E> {
    /// `in_flight` is the counter that the filtering processor of the same exporter raises.
    pub fn new(name: Arc<str>, inner: E, in_flight: Arc<AtomicUsize>, observer: Arc<dyn TraceExportObserver>) -> Self {
        Self {
            name,
            inner,
            in_flight,
            observer,
            limiter: FailureWarnLimiter::new(WARN_INTERVAL),
        }
    }
}

impl<E: SpanExporter> SpanExporter for ObservedExporter<E> {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        // The guard exists from the call, so a future that is dropped, even before its first
        // poll, still releases the slots.
        let guard = SlotGuard {
            in_flight: self.in_flight.clone(),
            count: batch.len(),
        };
        async move {
            let result = self.inner.export(batch).await;
            drop(guard);
            if let Err(error) = &result {
                self.observer.export_failed(&self.name);
                if let Some(failures) = self.limiter.on_failure(Instant::now()) {
                    tracing::warn!(exporter = %self.name, failures, error = %error_class(error), "trace export failed");
                }
            }
            result
        }
    }

    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.inner.shutdown_with_timeout(timeout)
    }

    fn force_flush(&self) -> OTelSdkResult {
        self.inner.force_flush()
    }

    fn set_resource(&mut self, resource: &Resource) {
        self.inner.set_resource(resource);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::InstrumentationScope;
    use opentelemetry::trace::{SpanContext, SpanId, SpanKind, Status};
    use paigasus_logging::test_support::capture_logs;
    use std::time::SystemTime;

    #[test]
    fn drop_reason_labels_are_the_metric_values() {
        assert_eq!(DropReason::QueueFull.as_str(), "queue_full");
        assert_eq!(DropReason::Shutdown.as_str(), "shutdown");
        assert_eq!(DropReason::ALL.len(), 2);
    }

    #[derive(Default)]
    struct Failures(Mutex<Vec<String>>);

    impl TraceExportObserver for Failures {
        fn spans_dropped(&self, _exporter: &str, _reason: DropReason, _count: u64) {}
        fn export_failed(&self, exporter: &str) {
            self.0.lock().unwrap().push(exporter.to_string());
        }
    }

    /// Returns the stored result. `hang` makes the future wait for ever.
    #[derive(Debug)]
    struct Fake {
        result: Result<(), String>,
        hang: bool,
    }

    impl SpanExporter for Fake {
        fn export(&self, _batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
            let result = self.result.clone().map_err(OTelSdkError::InternalFailure);
            let hang = self.hang;
            async move {
                if hang {
                    std::future::pending::<()>().await;
                }
                result
            }
        }
    }

    fn span() -> SpanData {
        SpanData {
            span_context: SpanContext::empty_context(),
            parent_span_id: SpanId::INVALID,
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: "s".into(),
            start_time: SystemTime::UNIX_EPOCH,
            end_time: SystemTime::UNIX_EPOCH,
            attributes: vec![],
            dropped_attributes_count: 0,
            events: Default::default(),
            links: Default::default(),
            status: Status::Unset,
            instrumentation_scope: InstrumentationScope::builder("t").build(),
        }
    }

    fn rig(result: Result<(), String>, hang: bool) -> (ObservedExporter<Fake>, Arc<AtomicUsize>, Arc<Failures>) {
        let in_flight = Arc::new(AtomicUsize::new(5));
        let observer = Arc::new(Failures::default());
        let exporter = ObservedExporter::new(Arc::from("tempo"), Fake { result, hang }, in_flight.clone(), observer.clone());
        (exporter, in_flight, observer)
    }

    #[tokio::test]
    async fn an_export_releases_its_slots_on_success_and_on_failure() {
        let (ok, in_flight, _) = rig(Ok(()), false);
        assert!(ok.export(vec![span(), span(), span()]).await.is_ok());
        assert_eq!(in_flight.load(Ordering::Acquire), 2, "success releases the batch");

        let (bad, in_flight, _) = rig(Err("boom".into()), false);
        assert!(bad.export(vec![span(), span(), span()]).await.is_err());
        assert_eq!(in_flight.load(Ordering::Acquire), 2, "failure releases the batch");
    }

    #[tokio::test]
    async fn a_dropped_export_future_releases_its_slots() {
        let (exporter, in_flight, _) = rig(Ok(()), true);
        let mut future = Box::pin(exporter.export(vec![span(), span(), span()]));
        let waited = tokio::time::timeout(Duration::from_millis(20), future.as_mut()).await;
        assert!(waited.is_err(), "the fake export must still run");
        assert_eq!(in_flight.load(Ordering::Acquire), 5, "slots stay held while the export runs");
        drop(future);
        assert_eq!(in_flight.load(Ordering::Acquire), 2, "a dropped future releases the batch");

        // A future that is dropped before its first poll releases the slots too.
        drop(exporter.export(vec![span()]));
        assert_eq!(in_flight.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn a_failed_export_is_counted() {
        let (exporter, _, observer) = rig(Err("boom".into()), false);
        assert!(exporter.export(vec![span()]).await.is_err());
        assert!(exporter.export(vec![span()]).await.is_err());
        assert_eq!(*observer.0.lock().unwrap(), vec!["tempo".to_string(), "tempo".to_string()]);

        let (exporter, _, observer) = rig(Ok(()), false);
        assert!(exporter.export(vec![span()]).await.is_ok());
        assert!(observer.0.lock().unwrap().is_empty(), "a good export is not a failure");
    }

    #[test]
    fn the_failure_warning_is_rate_limited() {
        let limiter = FailureWarnLimiter::new(Duration::from_secs(60));
        let t0 = Instant::now();
        assert_eq!(limiter.on_failure(t0), Some(1));
        for s in 1..=5 {
            assert_eq!(limiter.on_failure(t0 + Duration::from_secs(s)), None);
        }
        assert_eq!(limiter.on_failure(t0 + Duration::from_secs(61)), Some(6));
        assert_eq!(limiter.on_failure(t0 + Duration::from_secs(62)), None);
    }

    #[test]
    fn error_class_names_the_status_or_the_class() {
        let f = |m: &str| error_class(&OTelSdkError::InternalFailure(m.to_string()));
        assert_eq!(f("HTTP export failed with status code: 401"), "status 401");
        assert_eq!(f("HTTP export failed: network error"), "network");
        assert_eq!(error_class(&OTelSdkError::Timeout(Duration::from_secs(1))), "timeout");
        assert_eq!(f("Authorization: Bearer sk-secret"), "export_error");
    }

    #[tokio::test]
    async fn the_warning_holds_no_secret() {
        let (logs, _guard) = capture_logs();
        let (exporter, _, _) = rig(Err("HTTP export failed: Authorization: Bearer sk-secret body=xyz".into()), false);
        assert!(exporter.export(vec![span()]).await.is_err());
        let text = logs.text();
        assert!(text.contains("trace export failed"), "{text}");
        assert!(text.contains("tempo"), "{text}");
        assert!(text.contains("failures=1"), "{text}");
        assert!(!text.contains("sk-secret"), "{text}");
        assert!(!text.contains("xyz"), "{text}");
    }
}
