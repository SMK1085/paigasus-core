// SPDX-License-Identifier: Apache-2.0

//! Test helpers: the production pipeline with a capturing exporter in place of OTLP.
//!
//! The public API names no OpenTelemetry type, so a test in another crate needs no OTel crate.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use opentelemetry::KeyValue;
use opentelemetry::trace::Status;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use tracing_subscriber::layer::SubscriberExt as _;

use crate::config::{ExporterConfig, OtlpExporterConfig, TracesConfig};
use crate::observer::{DropReason, TraceExportObserver};
use crate::provider::{BoxedLayer, ServiceInfo, Telemetry, build};

/// The service of the capture pipeline.
const SERVICE: ServiceInfo = ServiceInfo {
    name: "paigasus-test",
    version: "0.0.0-test",
};

/// A config with one OTLP exporter for each `(name, root_spans, capture_content)` entry. The
/// endpoint is `http://127.0.0.1:9/v1/traces` and `scheduled_delay_ms` is 10. The other values
/// are the defaults.
pub fn traces_config(exporters: &[(&str, &[&str], bool)]) -> TracesConfig {
    TracesConfig {
        exporters: exporters
            .iter()
            .map(|(name, roots, capture_content)| {
                ExporterConfig::Otlp(OtlpExporterConfig {
                    name: (*name).to_string(),
                    endpoint: "http://127.0.0.1:9/v1/traces".to_string(),
                    headers_file: None,
                    extra_ca_bundle_path: None,
                    capture_content: *capture_content,
                    root_spans: roots.iter().map(|r| (*r).to_string()).collect(),
                    timeout_secs: 10,
                    max_queue_size: 2048,
                    max_export_batch_size: 512,
                    scheduled_delay_ms: 10,
                })
            })
            .collect(),
        ..TracesConfig::default()
    }
}

/// The spans that one capturing exporter received.
pub(crate) type Store = Arc<Mutex<Vec<SpanData>>>;

/// Stores each batch. With `block`, an export never returns.
#[derive(Debug)]
struct CaptureExporter {
    store: Store,
    block: bool,
}

impl SpanExporter for CaptureExporter {
    fn export(&self, batch: Vec<SpanData>) -> impl Future<Output = OTelSdkResult> + Send {
        let store = self.store.clone();
        let block = self.block;
        async move {
            if block {
                std::future::pending::<()>().await;
            }
            store.lock().unwrap_or_else(PoisonError::into_inner).extend(batch);
            Ok(())
        }
    }
}

/// Counts the observer calls.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    dropped: Mutex<HashMap<(String, DropReason), u64>>,
    failures: Mutex<HashMap<String, u64>>,
}

impl Counts {
    /// The spans of `exporter` that were dropped for `reason`.
    pub(crate) fn dropped(&self, exporter: &str, reason: DropReason) -> u64 {
        self.dropped.lock().unwrap_or_else(PoisonError::into_inner).get(&(exporter.to_string(), reason)).copied().unwrap_or(0)
    }

    /// The failed exports of `exporter`.
    pub(crate) fn failures(&self, exporter: &str) -> u64 {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner).get(exporter).copied().unwrap_or(0)
    }
}

impl TraceExportObserver for Counts {
    fn spans_dropped(&self, exporter: &str, reason: DropReason, count: u64) {
        *self.dropped.lock().unwrap_or_else(PoisonError::into_inner).entry((exporter.to_string(), reason)).or_default() += count;
    }

    fn export_failed(&self, exporter: &str) {
        *self.failures.lock().unwrap_or_else(PoisonError::into_inner).entry(exporter.to_string()).or_default() += 1;
    }
}

/// The capture pipeline: what each exporter received and what the observer counted.
#[derive(Debug)]
pub struct Capture {
    pub(crate) telemetry: Telemetry,
    stores: Vec<(String, Store)>,
    observer: Arc<Counts>,
}

impl Capture {
    /// The spans that `exporter` received. It force-flushes every processor first.
    ///
    /// # Panics
    ///
    /// When no exporter has the name.
    pub fn spans(&self, exporter: &str) -> Vec<FinishedSpan> {
        self.telemetry.force_flush();
        let store = self.store(exporter);
        let spans = store.lock().unwrap_or_else(PoisonError::into_inner);
        spans.iter().map(finished).collect()
    }

    /// The name of each span that `exporter` received, with the number of raw attribute entries
    /// for `key`. The map in `FinishedSpan` hides a duplicate entry. It force-flushes every
    /// processor first.
    ///
    /// # Panics
    ///
    /// When no exporter has the name.
    pub fn attribute_counts(&self, exporter: &str, key: &str) -> Vec<(String, usize)> {
        self.telemetry.force_flush();
        let store = self.store(exporter);
        let spans = store.lock().unwrap_or_else(PoisonError::into_inner);
        spans.iter().map(|s| (s.name.to_string(), s.attributes.iter().filter(|kv| kv.key.as_str() == key).count())).collect()
    }

    /// The spans of `exporter` that were dropped for `reason`.
    pub fn dropped(&self, exporter: &str, reason: DropReason) -> u64 {
        self.observer.dropped(exporter, reason)
    }

    /// The failed exports of `exporter`.
    pub fn failures(&self, exporter: &str) -> u64 {
        self.observer.failures(exporter)
    }

    /// The handle that shuts the pipeline down.
    pub fn into_telemetry(self) -> Telemetry {
        self.telemetry
    }

    /// The store of `exporter`.
    pub(crate) fn store(&self, exporter: &str) -> Store {
        self.stores.iter().find(|(name, _)| name == exporter).map(|(_, store)| store.clone()).expect("a configured exporter")
    }
}

/// A finished span, with every value as a string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedSpan {
    /// The span name.
    pub name: String,
    /// The trace id, 32 hex digits.
    pub trace_id: String,
    /// The span id, 16 hex digits.
    pub span_id: String,
    /// The parent span id, 16 hex digits. All zeros for a root.
    pub parent_span_id: String,
    /// The span attributes.
    pub attributes: BTreeMap<String, String>,
    /// The span events.
    pub events: Vec<FinishedEvent>,
    /// The span links.
    pub links: Vec<FinishedLink>,
    /// Whether the status is `Error`.
    pub status_error: bool,
    /// The description of an `Error` status. Empty for any other status.
    pub status_description: String,
}

/// A span event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedEvent {
    /// The event name.
    pub name: String,
    /// The event attributes.
    pub attributes: BTreeMap<String, String>,
}

/// A span link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedLink {
    /// The trace id of the linked span.
    pub trace_id: String,
    /// The span id of the linked span.
    pub span_id: String,
    /// The link attributes.
    pub attributes: BTreeMap<String, String>,
}

fn map(attributes: &[KeyValue]) -> BTreeMap<String, String> {
    attributes.iter().map(|kv| (kv.key.to_string(), kv.value.to_string())).collect()
}

/// Convert an SDK span.
pub(crate) fn finished(span: &SpanData) -> FinishedSpan {
    let (status_error, status_description) = match &span.status {
        Status::Error { description } => (true, description.to_string()),
        _ => (false, String::new()),
    };
    FinishedSpan {
        name: span.name.to_string(),
        trace_id: span.span_context.trace_id().to_string(),
        span_id: span.span_context.span_id().to_string(),
        parent_span_id: span.parent_span_id.to_string(),
        attributes: map(&span.attributes),
        events: span
            .events
            .iter()
            .map(|e| FinishedEvent {
                name: e.name.to_string(),
                attributes: map(&e.attributes),
            })
            .collect(),
        links: span
            .links
            .iter()
            .map(|l| FinishedLink {
                trace_id: l.span_context.trace_id().to_string(),
                span_id: l.span_context.span_id().to_string(),
                attributes: map(&l.attributes),
            })
            .collect(),
        status_error,
        status_description,
    }
}

fn capture_layer_with(cfg: &TracesConfig, blocking: &[&str]) -> (Capture, BoxedLayer) {
    let observer = Arc::new(Counts::default());
    let mut stores = Vec::new();
    let installed = build(cfg, SERVICE, observer.clone(), |o| {
        let store = Store::default();
        stores.push((o.name.clone(), store.clone()));
        Ok(CaptureExporter {
            store,
            block: blocking.contains(&o.name.as_str()),
        })
    })
    .expect("a valid config")
    .expect("at least one exporter");
    (
        Capture {
            telemetry: installed.telemetry,
            stores,
            observer,
        },
        installed.layer,
    )
}

/// The production pipeline and layer, with a capturing exporter for each configured exporter.
///
/// # Panics
///
/// When the config is not valid or has no exporter.
pub fn capture_layer(cfg: &TracesConfig) -> (Capture, BoxedLayer) {
    capture_layer_with(cfg, &[])
}

/// `capture_layer`, installed as the default subscriber of this thread: a `Registry` with the
/// layer only.
///
/// # Panics
///
/// When the config is not valid or has no exporter.
pub fn capture(cfg: &TracesConfig) -> (Capture, tracing::subscriber::DefaultGuard) {
    let (capture, layer) = capture_layer(cfg);
    (capture, tracing::subscriber::set_default(tracing_subscriber::registry().with(layer)))
}

/// `capture`, where an export of each exporter in `blocking` never returns.
#[cfg(test)]
pub(crate) fn capture_blocking(cfg: &TracesConfig, blocking: &[&str]) -> (Capture, tracing::subscriber::DefaultGuard) {
    let (capture, layer) = capture_layer_with(cfg, blocking);
    (capture, tracing::subscriber::set_default(tracing_subscriber::registry().with(layer)))
}

/// The resource attributes of an OTLP request, as strings.
#[cfg(test)]
pub(crate) fn resource_of(request: &opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest) -> BTreeMap<String, String> {
    use opentelemetry_proto::tonic::common::v1::any_value::Value as Any;
    let resource = request.resource_spans[0].resource.as_ref().expect("resource");
    resource
        .attributes
        .iter()
        .map(|kv| {
            let value = match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
                Some(Any::StringValue(s)) => s.clone(),
                other => format!("{other:?}"),
            };
            (kv.key.clone(), value)
        })
        .collect()
}

/// What a local collector received: the headers and the body of each request.
#[cfg(test)]
pub(crate) type Requests = Arc<Mutex<Vec<(http::HeaderMap, bytes::Bytes)>>>;

/// A local OTLP collector on `/v1/traces`. It waits `delay`, records the request, and answers
/// 200 with an empty body.
#[cfg(test)]
pub(crate) async fn collector(delay: std::time::Duration) -> (std::net::SocketAddr, Requests) {
    let seen = Requests::default();
    let record = seen.clone();
    let app = axum::Router::new().route(
        "/v1/traces",
        axum::routing::post(move |headers: http::HeaderMap, body: bytes::Bytes| {
            let record = record.clone();
            async move {
                tokio::time::sleep(delay).await;
                record.lock().unwrap_or_else(PoisonError::into_inner).push((headers, body));
                http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await });
    (addr, seen)
}
