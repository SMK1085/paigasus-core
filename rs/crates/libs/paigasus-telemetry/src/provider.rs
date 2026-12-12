// SPDX-License-Identifier: Apache-2.0

//! The trace provider: one chain (filter, batch processor, observed exporter) for each exporter,
//! the root sampler, the `tracing` layer and the async shutdown (SMA-798 spec 7.2).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use opentelemetry::trace::{Span as _, TracerProvider as _};
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::{Protocol, RetryPolicy, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor, SdkTracerProvider, Span, SpanData, SpanExporter, SpanLimits, SpanProcessor};
use tokio::task::JoinSet;
use tracing::Level;
use tracing_subscriber::Layer as _;
use tracing_subscriber::filter::{FilterExt as _, Targets, filter_fn};

use crate::config::{ExporterConfig, OtlpExporterConfig, TracesConfig, read_headers_file};
use crate::error::InitError;
use crate::filter::FilteringProcessor;
use crate::http::{TokioHttpClient, read_extra_roots};
use crate::observer::{ObservedExporter, TraceExportObserver, error_class};
use crate::sampler::RootSampler;
use crate::span::{SESSION_ID_KEY, TraceIds, USER_ID_KEY};

/// The `tracing` layer that exports spans. It holds its own target filter.
pub type BoxedLayer = Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;

/// The name and the version of the service. They are the only resource attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The value of `service.name`.
    pub name: &'static str,
    /// The value of `service.version`.
    pub version: &'static str,
}

/// What `init` returns when at least one exporter is configured.
pub struct Installed {
    /// The handle that shuts the processors down.
    pub telemetry: Telemetry,
    /// The layer to add to the subscriber.
    pub layer: BoxedLayer,
}

impl fmt::Debug for Installed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Installed").field("telemetry", &self.telemetry).finish_non_exhaustive()
    }
}

/// The span limits (spec 7.2): 628 events (500 for the claim batch limit, plus 128) and 500 links.
/// The other limits keep the SDK default of 128.
const SPAN_LIMITS: SpanLimits = SpanLimits {
    max_events_per_span: 628,
    max_links_per_span: 500,
    max_attributes_per_span: 128,
    max_attributes_per_event: 128,
    max_attributes_per_link: 128,
};

/// The span processor of one exporter: the filter around the batch processor.
type Chain = Arc<FilteringProcessor<BatchSpanProcessor>>;

/// Owns the processors. `shutdown` flushes and stops them.
#[derive(Debug)]
pub struct Telemetry {
    processors: Vec<Chain>,
}

impl Telemetry {
    /// Stop every processor, in parallel. The wait for admitted spans and the processor shutdowns
    /// share `deadline`. The runtime must still run, because the HTTP client sends on it.
    pub async fn shutdown(self, deadline: Duration) {
        // The admission wait uses the same budget: `deadline` bounds the whole shutdown.
        let start = Instant::now();
        // The cap keeps the addition in range. A deadline of a year is not a real budget.
        let budget = deadline.min(Duration::from_secs(365 * 24 * 3600));
        // The admission wait can use half of the budget at most. A stalled `on_end` then cannot
        // take the flush time of the processor shutdowns below: each keeps half of the budget.
        let until = start + budget / 2;
        for processor in &self.processors {
            processor.begin_shutdown(until);
        }
        // `begin_shutdown` waits for every admitted `on_end`, so each admitted span is in its
        // queue before the shutdown below closes the queue. At `until` it counts each span that
        // is still admitted as a `shutdown` drop instead.
        let deadline = budget.saturating_sub(start.elapsed());
        let mut joins = JoinSet::new();
        for processor in self.processors {
            joins.spawn_blocking(move || {
                let result = processor.shutdown_with_timeout(deadline);
                (processor, result)
            });
        }
        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok((_, Ok(()))) => {}
                Ok((processor, Err(error))) => {
                    tracing::warn!(exporter = processor.name(), error = %error_class(&error), "trace processor shutdown failed");
                }
                Err(_) => tracing::warn!("a trace processor shutdown task failed"),
            }
        }
    }

    /// Flush every processor. An error is ignored.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn force_flush(&self) {
        for processor in &self.processors {
            let _ = processor.force_flush();
        }
    }

    /// The in-flight count of the named exporter.
    #[cfg(test)]
    pub(crate) fn in_flight(&self, exporter: &str) -> usize {
        self.processors.iter().find(|p| p.name() == exporter).map(|p| p.in_flight()).expect("a configured exporter")
    }
}

/// The processor that the provider holds. It forwards the span calls only. Its flush, shutdown
/// and resource calls do nothing, so a provider drop never blocks: `Telemetry` owns the
/// lifecycle of the processors.
#[derive(Debug)]
struct Delegate(Chain);

impl SpanProcessor for Delegate {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        self.0.on_start(span, cx);
    }

    fn on_end(&self, span: SpanData) {
        self.0.on_end(span);
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }

    fn set_resource(&mut self, _resource: &Resource) {}
}

/// Sets the Langfuse ids of the trace on each span that starts after `set_trace_ids`. The provider
/// holds one for all the exporters: a second one adds duplicate attributes.
#[derive(Debug)]
struct TraceIdsProcessor;

impl SpanProcessor for TraceIdsProcessor {
    fn on_start(&self, span: &mut Span, cx: &Context) {
        // `cx` is the context of the parent. The cell of a root is still empty here.
        if let Some(ids) = cx.get::<TraceIds>().and_then(|cell| cell.0.get()) {
            span.set_attribute(KeyValue::new(SESSION_ID_KEY, ids.session.clone()));
            span.set_attribute(KeyValue::new(USER_ID_KEY, ids.user.clone()));
        }
    }

    fn on_end(&self, _span: SpanData) {}

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
        Ok(())
    }
}

/// Build the trace pipeline. Returns `Ok(None)` when no exporter is configured: then there is no
/// layer and no provider. The function reads no `OTEL_*` variable and installs no global.
pub fn init(cfg: &TracesConfig, service: ServiceInfo, runtime: tokio::runtime::Handle, observer: Arc<dyn TraceExportObserver>) -> Result<Option<Installed>, InitError> {
    build(cfg, service, observer, |o| otlp_exporter(o, &runtime))
}

/// The OTLP/HTTP protobuf exporter of one config entry.
fn otlp_exporter(o: &OtlpExporterConfig, runtime: &tokio::runtime::Handle) -> Result<opentelemetry_otlp::SpanExporter, InitError> {
    let failed = |source: Box<dyn std::error::Error + Send + Sync>| InitError::Exporter { exporter: o.name.clone(), source };
    let headers = o.headers_file.as_deref().map(read_headers_file).transpose()?.unwrap_or_default();
    let roots = o.extra_ca_bundle_path.as_deref().map(read_extra_roots).transpose()?.unwrap_or_default();
    let timeout = Duration::from_secs(o.timeout_secs);
    let endpoint = url::Url::parse(&o.endpoint).map_err(|e| failed(e.into()))?;
    let client = TokioHttpClient::new(endpoint, headers, roots, timeout, runtime.clone(), &o.name)?;
    opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_http_client(client)
        .with_endpoint(o.endpoint.clone())
        .with_timeout(timeout)
        .with_protocol(Protocol::HttpBinary)
        // 3 retries, 100 ms first delay, 1600 ms most, 100 ms jitter. A retry sleeps on the
        // batch thread, never on a run.
        .with_retry_policy(RetryPolicy::recommended())
        .build()
        .map_err(|e| failed(e.into()))
}

/// Build the pipeline with the exporter that `exporter` makes for each config entry.
pub(crate) fn build<E, F>(cfg: &TracesConfig, service: ServiceInfo, observer: Arc<dyn TraceExportObserver>, mut exporter: F) -> Result<Option<Installed>, InitError>
where
    E: SpanExporter + 'static,
    F: FnMut(&OtlpExporterConfig) -> Result<E, InitError>,
{
    // The host checks the config at boot. This guard keeps the mask shift in range.
    cfg.validate()?;
    if cfg.exporters.is_empty() {
        return Ok(None);
    }
    let resource = Resource::builder_empty()
        .with_service_name(service.name)
        .with_attribute(KeyValue::new("service.version", service.version))
        .build();
    let mut processors: Vec<Chain> = Vec::with_capacity(cfg.exporters.len());
    let mut lists = Vec::with_capacity(cfg.exporters.len());
    for (index, entry) in (0u32..).zip(&cfg.exporters) {
        let ExporterConfig::Otlp(o) = entry;
        let name: Arc<str> = Arc::from(o.name.as_str());
        let in_flight = Arc::new(AtomicUsize::new(0));
        let observed = ObservedExporter::new(name.clone(), exporter(o)?, in_flight.clone(), observer.clone());
        let batch = BatchConfigBuilder::default()
            .with_max_queue_size(o.max_queue_size)
            .with_max_export_batch_size(o.max_export_batch_size)
            .with_scheduled_delay(Duration::from_millis(o.scheduled_delay_ms))
            .build();
        let mut processor = BatchSpanProcessor::builder(observed).with_batch_config(batch).build();
        // The provider calls `set_resource` on the `Delegate`, which cannot forward it through
        // the `Arc`. So the batch processor gets the resource here, before it is wrapped.
        processor.set_resource(&resource);
        processors.push(Arc::new(FilteringProcessor::new(
            index,
            name,
            o.capture_content,
            o.max_queue_size,
            in_flight,
            observer.clone(),
            processor,
        )));
        lists.push(o.root_spans.clone());
    }
    let mut builder = SdkTracerProvider::builder()
        .with_sampler(RootSampler::new(lists, cfg.sample_ratio))
        .with_span_limits(SPAN_LIMITS)
        .with_resource(resource)
        .with_span_processor(TraceIdsProcessor);
    for processor in &processors {
        builder = builder.with_span_processor(Delegate(processor.clone()));
    }
    let provider = builder.build();
    let targets = Targets::new().with_target("paigasus::core", Level::INFO).with_target("paigasus_agent_host", Level::INFO);
    // tracing-opentelemetry 0.34.0 sets `Status::error("")` on the span for each ERROR event, and
    // no layer flag stops it (`layer.rs:1444-1463`). Spec R7: an error event sets no status. So
    // ERROR events never reach this layer; they stay in the JSON log. Spans that pass the `Targets` filter pass,
    // and a span status recorded through `otel.status_code` or `otel.status_description` stays.
    // The `Targets` filter has an INFO ceiling for both targets. DEBUG and TRACE spans never
    // export. The second predicate removes ERROR events only. It does not remove ERROR spans.
    let filter = targets.and(filter_fn(|meta| !(meta.is_event() && *meta.level() == Level::ERROR)));
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer(service.name))
        .with_location(false)
        .with_threads(false)
        .with_tracked_inactivity(false)
        .with_error_events_to_status(false)
        .with_error_events_to_exceptions(false)
        .with_error_fields_to_exceptions(false)
        .with_error_records_to_exceptions(false)
        .with_filter(filter);
    Ok(Some(Installed {
        telemetry: Telemetry { processors },
        layer: Box::new(layer),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observer::DropReason;
    use crate::testing::{Counts, FinishedSpan, capture, capture_blocking, collector, finished, resource_of, traces_config};
    use opentelemetry::trace::{SpanContext, SpanId, TraceFlags, TraceId, TraceState};
    use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
    use prost::Message as _;
    use std::collections::BTreeMap;
    use std::time::Instant;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;
    use tracing_subscriber::layer::SubscriberExt as _;

    /// A target that the layer filter passes.
    const T: &str = "paigasus_agent_host::test";
    const SERVICE: ServiceInfo = ServiceInfo {
        name: "agent-host-test",
        version: "1.2.3",
    };

    fn link(i: u64) -> SpanContext {
        SpanContext::new(TraceId::from(u128::from(i) + 1), SpanId::from(i + 1), TraceFlags::SAMPLED, true, TraceState::NONE)
    }

    fn set_otlp(cfg: &mut TracesConfig, f: impl Fn(&mut OtlpExporterConfig)) {
        for e in &mut cfg.exporters {
            let ExporterConfig::Otlp(o) = e;
            f(o);
        }
    }

    #[test]
    fn init_with_no_exporter_returns_none() {
        let rt = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let installed = init(&TracesConfig::default(), SERVICE, rt.handle().clone(), Arc::new(Counts::default())).expect("init");
        assert!(installed.is_none());
    }

    #[test]
    fn init_refuses_an_invalid_config() {
        let rt = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        cfg.sample_ratio = 2.0;
        let result = init(&cfg, SERVICE, rt.handle().clone(), Arc::new(Counts::default()));
        assert!(matches!(result, Err(InitError::Config(crate::config::ConfigCheckError::SampleRatio))), "{result:?}");
    }

    #[test]
    fn a_child_of_an_allowed_root_reaches_only_the_exporters_that_list_the_root() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false), ("b", &["agent_host.compaction"], false)]);
        let (cap, _guard) = capture(&cfg);
        tracing::info_span!(target: T, "agent_host.run").in_scope(|| tracing::info_span!(target: T, "c").in_scope(|| {}));
        let a = cap.spans("a");
        assert_eq!(a.len(), 2, "{a:?}");
        assert_eq!(a[0].trace_id, a[1].trace_id);
        let mut names: Vec<_> = a.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["agent_host.run", "c"]);
        assert!(cap.spans("b").is_empty());
    }

    #[test]
    fn a_root_in_no_list_reaches_no_exporter() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false), ("b", &["agent_host.compaction"], false)]);
        let (cap, _guard) = capture(&cfg);
        tracing::info_span!(target: T, "nats_message").in_scope(|| tracing::info_span!(target: T, "agent_host.run").in_scope(|| {}));
        assert!(cap.spans("a").is_empty());
        assert!(cap.spans("b").is_empty());
    }

    #[test]
    fn the_sample_ratio_applies_to_allowed_roots_only() {
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        cfg.sample_ratio = 0.0;
        let (cap, _guard) = capture(&cfg);
        tracing::info_span!(target: T, "agent_host.run").in_scope(|| tracing::info_span!(target: T, "c").in_scope(|| {}));
        assert!(cap.spans("a").is_empty());
    }

    #[test]
    fn the_mask_survives_a_child_that_ends_before_its_root() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        let root = tracing::info_span!(target: T, "agent_host.run");
        let child = tracing::info_span!(target: T, parent: &root, "c");
        drop(child);
        assert!(cap.spans("a").iter().any(|s| s.name == "c"), "the child is exported before its root ends");
        drop(root);
        let a = cap.spans("a");
        assert_eq!(a.len(), 2, "{a:?}");
        let root = a.iter().find(|s| s.name == "agent_host.run").expect("root");
        let child = a.iter().find(|s| s.name == "c").expect("child");
        assert_eq!(child.parent_span_id, root.span_id);
    }

    #[test]
    fn the_span_limits_hold_a_full_claim() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        let root = tracing::info_span!(target: T, "agent_host.run");
        for i in 0..500 {
            root.add_link(link(i));
        }
        root.in_scope(|| {
            for n in 0..600 {
                tracing::info!(target: T, n, "e");
            }
        });
        drop(root);
        let a = cap.spans("a");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].links.len(), 500);
        assert_eq!(a[0].events.len(), 600);
    }

    #[test]
    fn the_layer_adds_no_location_thread_or_timing_attributes() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        tracing::info_span!(target: T, "agent_host.run", x = 1).in_scope(|| tracing::info!(target: T, y = 2, "e"));
        let a = cap.spans("a");
        assert_eq!(a.len(), 1);
        let keys: Vec<&String> = a[0].attributes.keys().chain(a[0].events.iter().flat_map(|e| e.attributes.keys())).collect();
        assert!(keys.iter().any(|k| *k == "x") && keys.iter().any(|k| *k == "y"), "positive control: {keys:?}");
        for key in keys {
            assert!(!key.starts_with("code.") && !key.starts_with("thread."), "{key}");
            assert!(key != "busy_ns" && key != "idle_ns", "{key}");
        }
    }

    #[test]
    fn an_error_event_sets_no_status_and_no_exception() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        let io = std::io::Error::other("boom");
        tracing::info_span!(target: T, "agent_host.run").in_scope(|| {
            tracing::error!(target: T, error = "boom", "failed");
            tracing::error!(target: T, error = "boom");
            tracing::error!(target: T, error = &io as &(dyn std::error::Error + 'static));
            // WARN events pass. Their `error` fields would hit each of the four `with_error_*`
            // flags if one were on.
            tracing::warn!(target: T, "careful");
            tracing::warn!(target: T, error = "boom");
            tracing::warn!(target: T, error = &io as &(dyn std::error::Error + 'static));
        });
        let a = cap.spans("a");
        assert_eq!(a.len(), 1);
        let span = &a[0];
        assert_eq!(span.events.len(), 3, "only the three WARN events: {span:?}");
        assert!(span.events.iter().all(|e| e.attributes.get("level").map(String::as_str) == Some("WARN")), "{span:?}");
        assert!(span.events.iter().any(|e| e.name == "careful"), "positive control: {span:?}");
        assert!(!span.status_error, "the status is Unset: {span:?}");
        assert_eq!(span.status_description, "");
        assert!(span.events.iter().all(|e| e.name != "exception"), "{span:?}");
        let keys = span.attributes.keys().chain(span.events.iter().flat_map(|e| e.attributes.keys()));
        for key in keys {
            assert!(!key.starts_with("exception."), "{key}");
        }
    }

    /// Record `field = value` on three spans: one while entered, one after the exit, and one
    /// that is never entered (it stays in the builder state until it closes). Each span gets a
    /// WARN event first. Returns the exported spans by state.
    fn record_status_in_three_states(field: &str, value: &str) -> Vec<(&'static str, FinishedSpan)> {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        let new_span = |which: &'static str| tracing::info_span!(target: T, "agent_host.run", which, otel.status_code = tracing::field::Empty, otel.status_description = tracing::field::Empty);
        let inside = new_span("inside");
        inside.in_scope(|| {
            tracing::warn!(target: T, "w");
            inside.record(field, value);
        });
        drop(inside);
        let after = new_span("after");
        after.in_scope(|| tracing::warn!(target: T, "w"));
        after.record(field, value);
        drop(after);
        let idle = new_span("idle");
        tracing::warn!(target: T, parent: &idle, "w");
        idle.record(field, value);
        drop(idle);
        let spans = cap.spans("a");
        assert_eq!(spans.len(), 3, "{spans:?}");
        ["inside", "after", "idle"]
            .into_iter()
            .map(|which| {
                let span = spans.iter().find(|s| s.attributes.get("which").map(String::as_str) == Some(which)).expect("span").clone();
                assert_eq!(span.events.len(), 1, "positive control: {span:?}");
                assert!(!span.attributes.keys().any(|k| k.starts_with("otel.")), "{span:?}");
                (which, span)
            })
            .collect()
    }

    /// Helikon core 0.9.0 records `otel.status_code = "ERROR"` with no description (for example
    /// `agent.rs:714`). tracing-opentelemetry makes that `Error("")` (`layer.rs:199-205`).
    #[test]
    fn a_helikon_style_status_code_error_is_kept() {
        for (which, span) in record_status_in_three_states("otel.status_code", "ERROR") {
            assert!(span.status_error, "{which}: {span:?}");
        }
    }

    /// The host form for the run status (spec 7.3): `otel.status_description = <class>`. It
    /// becomes `Error(<class>)` (`layer.rs:542-543`). It names no OTel type (R11).
    #[test]
    fn a_recorded_status_description_is_kept() {
        for (which, span) in record_status_in_three_states("otel.status_description", "transient") {
            assert!(span.status_error, "{which}: {span:?}");
            assert_eq!(span.status_description, "transient", "{which}");
        }
    }

    #[test]
    fn the_layer_filter_passes_only_the_two_targets() {
        let cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        let (cap, _guard) = capture(&cfg);
        tracing::info_span!(target: "paigasus_agent_host::x", "agent_host.run").in_scope(|| {});
        tracing::info_span!(target: "paigasus::core::agent", "agent_host.run").in_scope(|| {});
        tracing::info_span!(target: "reqwest", "agent_host.run").in_scope(|| {});
        tracing::info_span!(target: "paigasus_telemetry", "agent_host.run").in_scope(|| {});
        let mut targets: Vec<String> = cap.spans("a").iter().filter_map(|s| s.attributes.get("target").cloned()).collect();
        targets.sort_unstable();
        assert_eq!(targets, ["paigasus::core::agent", "paigasus_agent_host::x"]);
    }

    #[test]
    fn a_blocking_exporter_does_not_block_the_run_path() {
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| {
            o.max_queue_size = 4;
            o.max_export_batch_size = 1;
        });
        let (cap, _guard) = capture_blocking(&cfg, &["a"]);
        let start = Instant::now();
        for _ in 0..20 {
            tracing::info_span!(target: T, "agent_host.run").in_scope(|| {});
        }
        assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
        assert_eq!(cap.dropped("a", DropReason::QueueFull), 16);
        assert_eq!(cap.telemetry.in_flight("a"), 4, "the span inside the blocked export still holds its slot");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_processors_shut_down_in_parallel_within_the_deadline() {
        let roots: &[&str] = &["agent_host.run"];
        let cfg = traces_config(&[("a", roots, false), ("b", roots, false), ("d", roots, false), ("c", roots, false)]);
        let (cap, guard) = capture_blocking(&cfg, &["a", "b", "d"]);
        tracing::info_span!(target: T, "agent_host.run").in_scope(|| {});
        drop(guard);
        let store = cap.store("c");
        let start = Instant::now();
        cap.into_telemetry().shutdown(Duration::from_secs(1)).await;
        let took = start.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?}");
        let spans = store.lock().expect("store");
        assert_eq!(spans.len(), 1, "the capturing exporter has its span");
        assert_eq!(finished(&spans[0]).name, "agent_host.run");
    }

    /// `slow` takes 200 ms for each export. `stuck` never returns from an export.
    struct StallExporter {
        store: crate::testing::Store,
        stuck: bool,
    }

    impl fmt::Debug for StallExporter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("StallExporter").field("stuck", &self.stuck).finish_non_exhaustive()
        }
    }

    impl SpanExporter for StallExporter {
        fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
            let store = self.store.clone();
            let stuck = self.stuck;
            async move {
                if stuck {
                    std::future::pending::<()>().await;
                }
                // The batch worker thread runs this future, so a blocking sleep is safe here.
                std::thread::sleep(Duration::from_millis(200));
                store.lock().expect("store").extend(batch);
                Ok(())
            }
        }
    }

    /// Counts like `Counts`. A `queue_full` drop of `stuck` stalls inside the admitted `on_end`
    /// until `release` is set.
    #[derive(Default)]
    struct StallObserver {
        counts: Counts,
        stalled: std::sync::atomic::AtomicBool,
        release: std::sync::atomic::AtomicBool,
    }

    impl TraceExportObserver for StallObserver {
        fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64) {
            use std::sync::atomic::Ordering::SeqCst;
            self.counts.spans_dropped(exporter, reason, count);
            if exporter == "stuck" && reason == DropReason::QueueFull {
                self.stalled.store(true, SeqCst);
                while !self.release.load(SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        fn export_failed(&self, exporter: &str) {
            self.counts.export_failed(exporter);
        }
    }

    /// A stalled admitted `on_end` must not take the flush budget of the other processors, and a
    /// processor shutdown that times out must count the spans that it did not export.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_admission_keeps_a_flush_budget_and_a_timeout_counts_the_queue() {
        let roots: &[&str] = &["agent_host.run"];
        let mut cfg = traces_config(&[("slow", roots, false), ("stuck", roots, false)]);
        for e in &mut cfg.exporters {
            let ExporterConfig::Otlp(o) = e;
            if o.name == "slow" {
                // The spans wait in the queue until the shutdown flushes them.
                o.max_queue_size = 4;
                o.max_export_batch_size = 4;
                o.scheduled_delay_ms = 60_000;
            } else {
                o.max_queue_size = 1;
                o.max_export_batch_size = 1;
            }
        }
        let observer = Arc::new(StallObserver::default());
        let mut stores = BTreeMap::new();
        let installed = build(&cfg, SERVICE, observer.clone(), |o| {
            let store = crate::testing::Store::default();
            stores.insert(o.name.clone(), store.clone());
            Ok(StallExporter { store, stuck: o.name == "stuck" })
        })
        .expect("build")
        .expect("installed");
        let dispatch = tracing::Dispatch::new(tracing_subscriber::registry().with(installed.layer));
        // The first span fills `stuck`: its export never returns, so it holds the only slot.
        tracing::dispatcher::with_default(&dispatch, || tracing::info_span!(target: T, "agent_host.run").in_scope(|| {}));
        // The second span reaches the queue of `slow`, then stalls in the `queue_full` drop of
        // `stuck`, inside the admitted `on_end`.
        let emitter = {
            let dispatch = dispatch.clone();
            std::thread::spawn(move || tracing::dispatcher::with_default(&dispatch, || tracing::info_span!(target: T, "agent_host.run").in_scope(|| {})))
        };
        while !observer.stalled.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let start = Instant::now();
        installed.telemetry.shutdown(Duration::from_secs(1)).await;
        let took = start.elapsed();
        let slow = stores["slow"].lock().expect("store").len();
        observer.release.store(true, std::sync::atomic::Ordering::SeqCst);
        emitter.join().expect("emitter");
        assert!(took < Duration::from_secs(2), "{took:?}");
        assert_eq!(slow, 2, "`slow` flushed both queued spans: the stalled admission left it a flush budget");
        assert_eq!(observer.counts.dropped("slow", DropReason::Shutdown), 0);
        assert_eq!(observer.counts.dropped("stuck", DropReason::QueueFull), 1);
        // One span was still admitted when the wait stopped, and one was in the export that never
        // returned when the processor shutdown timed out.
        assert_eq!(observer.counts.dropped("stuck", DropReason::Shutdown), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_backend_that_is_down_does_not_fail_init() {
        let port = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| o.endpoint = format!("http://127.0.0.1:{port}/v1/traces"));
        let installed = init(&cfg, SERVICE, tokio::runtime::Handle::current(), Arc::new(Counts::default())).expect("init");
        let installed = installed.expect("an exporter is configured");
        installed.telemetry.shutdown(Duration::from_secs(1)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_otlp_request_decodes_and_carries_the_resource() {
        let (addr, seen) = collector(Duration::ZERO).await;
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| o.endpoint = format!("http://{addr}/v1/traces"));
        let installed = init(&cfg, SERVICE, tokio::runtime::Handle::current(), Arc::new(Counts::default())).expect("init").expect("installed");
        {
            let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(installed.layer));
            tracing::info_span!(target: T, "agent_host.run").in_scope(|| {});
        }
        installed.telemetry.shutdown(Duration::from_secs(5)).await;
        let requests = seen.lock().expect("requests").clone();
        assert_eq!(requests.len(), 1);
        let request = ExportTraceServiceRequest::decode(requests[0].1.clone()).expect("an OTLP protobuf body");
        let spans: Vec<_> = request.resource_spans.iter().flat_map(|r| &r.scope_spans).flat_map(|s| &s.spans).collect();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].name, "agent_host.run");
        let expected = BTreeMap::from([("service.name".to_string(), SERVICE.name.to_string()), ("service.version".to_string(), SERVICE.version.to_string())]);
        assert_eq!(resource_of(&request), expected);
    }

    fn one_span() -> SpanData {
        use opentelemetry::InstrumentationScope;
        use opentelemetry::trace::{SpanKind, Status};
        SpanData {
            span_context: SpanContext::new(TraceId::from(1u128), SpanId::from(1u64), TraceFlags::SAMPLED, false, TraceState::NONE),
            parent_span_id: SpanId::INVALID,
            parent_span_is_remote: false,
            span_kind: SpanKind::Internal,
            name: "s".into(),
            start_time: std::time::SystemTime::UNIX_EPOCH,
            end_time: std::time::SystemTime::UNIX_EPOCH,
            attributes: vec![],
            dropped_attributes_count: 0,
            events: Default::default(),
            links: Default::default(),
            status: Status::Unset,
            instrumentation_scope: InstrumentationScope::builder("t").build(),
        }
    }

    /// Export one span through the production OTLP exporter to `endpoint`, and classify the error.
    async fn class_of_export_to(endpoint: String) -> String {
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| o.endpoint = endpoint.clone());
        let ExporterConfig::Otlp(o) = &cfg.exporters[0];
        let exporter = otlp_exporter(o, &tokio::runtime::Handle::current()).expect("exporter");
        let error = exporter.export(vec![one_span()]).await.expect_err("the export fails");
        error_class(&error)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_exporter_error_keeps_its_cause() {
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| o.endpoint = "not a url".to_string());
        let ExporterConfig::Otlp(o) = &cfg.exporters[0];
        let error = otlp_exporter(o, &tokio::runtime::Handle::current()).expect_err("a bad endpoint");
        assert_eq!(error.to_string(), "cannot build the OTLP exporter a");
        let source = std::error::Error::source(&error).expect("a cause");
        assert!(source.downcast_ref::<url::ParseError>().is_some(), "{source:?}");
    }

    /// Pins the `opentelemetry-otlp` error texts that `error_class` reads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn error_class_reads_the_errors_of_the_real_otlp_exporter() {
        let app = axum::Router::new().fallback(|| async { (http::StatusCode::UNAUTHORIZED, "Bearer sk-echo") });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move { axum::serve(listener, app).await });
        assert_eq!(class_of_export_to(format!("http://{addr}/v1/traces")).await, "status 401");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
        assert_eq!(class_of_export_to(format!("http://127.0.0.1:{closed}/v1/traces")).await, "network");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_exported_span_carries_the_exporter_mask() {
        let (addr, seen) = collector(Duration::ZERO).await;
        let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
        set_otlp(&mut cfg, |o| o.endpoint = format!("http://{addr}/v1/traces"));
        let installed = init(&cfg, SERVICE, tokio::runtime::Handle::current(), Arc::new(Counts::default())).expect("init").expect("installed");
        {
            let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(installed.layer));
            // The child ends first. The sampler must still find the mask in its live parent.
            tracing::info_span!(target: T, "agent_host.run").in_scope(|| tracing::info_span!(target: T, "c").in_scope(|| {}));
        }
        installed.telemetry.shutdown(Duration::from_secs(5)).await;
        let requests = seen.lock().expect("requests").clone();
        let spans: Vec<_> = requests
            .iter()
            .map(|(_, body)| ExportTraceServiceRequest::decode(body.clone()).expect("an OTLP protobuf body"))
            .flat_map(|r| r.resource_spans)
            .flat_map(|r| r.scope_spans)
            .flat_map(|s| s.spans)
            .collect();
        let mut names: Vec<_> = spans.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["agent_host.run", "c"], "the child is still sampled after the strip");
        for span in &spans {
            assert!(!span.trace_state.contains(crate::sampler::MASK_KEY), "{}: {:?}", span.name, span.trace_state);
            assert_eq!(span.trace_state, "", "{}", span.name);
        }
    }
}
