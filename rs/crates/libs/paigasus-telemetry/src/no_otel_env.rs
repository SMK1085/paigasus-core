// SPDX-License-Identifier: Apache-2.0

//! The pipeline reads no `OTEL_*` variable (spec 7.2). The one test sets every known variable.
//! The test runs only under nextest, which runs each test in its own process, so the variables
//! do not reach another test. Under `cargo test` it fails at its first line.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use opentelemetry::trace::{SpanContext, SpanId, TraceFlags, TraceId, TraceState};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use prost::Message as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::layer::SubscriberExt as _;

use crate::config::ExporterConfig;
use crate::provider::{ServiceInfo, init};
use crate::testing::{Counts, collector, resource_of, traces_config};

const T: &str = "paigasus_agent_host::test";
const SERVICE: ServiceInfo = ServiceInfo {
    name: "agent-host-env",
    version: "9.9.9",
};

#[test]
fn the_otel_variables_change_nothing() {
    // The `set_var` calls below are sound only when no other test shares this process. nextest
    // (0.9.152 here) sets `NEXTEST_EXECUTION_MODE=process-per-test` in each test process;
    // `cargo test` runs every test as a thread of one process and sets no such variable.
    assert_eq!(std::env::var("NEXTEST_EXECUTION_MODE").as_deref(), Ok("process-per-test"), "run this test under nextest");
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let (configured, configured_seen) = runtime.block_on(collector(Duration::from_millis(200)));
    let (second, second_seen) = runtime.block_on(collector(Duration::ZERO));
    let second_url = format!("http://{second}");
    let vars: Vec<(&str, String)> = vec![
        ("OTEL_EXPORTER_OTLP_ENDPOINT", second_url.clone()),
        ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", format!("{second_url}/v1/traces")),
        ("OTEL_EXPORTER_OTLP_HEADERS", "x-env=1".into()),
        // The SDK reads this variable and adds its headers to the request. The two reserved
        // headers must not reach the wire: the body is protobuf and is not compressed.
        ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", "x-env=1,content-encoding=gzip,content-type=text%2Fplain".into()),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "1".into()),
        ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "1".into()),
        ("OTEL_EXPORTER_OTLP_COMPRESSION", "gzip".into()),
        ("OTEL_EXPORTER_OTLP_TRACES_COMPRESSION", "gzip".into()),
        ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc".into()),
        ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "grpc".into()),
        ("OTEL_BSP_MAX_QUEUE_SIZE", "1".into()),
        ("OTEL_BSP_SCHEDULE_DELAY", "600000".into()),
        ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "1".into()),
        ("OTEL_BSP_EXPORT_TIMEOUT", "1".into()),
        ("OTEL_TRACES_SAMPLER", "always_off".into()),
        ("OTEL_TRACES_SAMPLER_ARG", "0".into()),
        ("OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT", "1".into()),
        ("OTEL_SPAN_EVENT_COUNT_LIMIT", "1".into()),
        ("OTEL_SPAN_LINK_COUNT_LIMIT", "1".into()),
        ("OTEL_RESOURCE_ATTRIBUTES", "env.key=1".into()),
        ("OTEL_SERVICE_NAME", "env-name".into()),
        ("OTEL_SDK_DISABLED", "true".into()),
    ];
    for (name, value) in &vars {
        // SAFETY: the assertion at the top proves that nextest runs this test alone in its
        // process, so no other test reads or writes the environment. The runtime threads of this
        // test are idle and read no environment variable while this loop runs.
        unsafe { std::env::set_var(name, value) };
    }

    let mut cfg = traces_config(&[("a", &["agent_host.run"], false)]);
    for e in &mut cfg.exporters {
        let ExporterConfig::Otlp(o) = e;
        o.endpoint = format!("http://{configured}/v1/traces");
        o.scheduled_delay_ms = 50;
    }
    let observer = Arc::new(Counts::default());
    let installed = init(&cfg, SERVICE, runtime.handle().clone(), observer.clone()).expect("init").expect("installed");
    {
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(installed.layer));
        let root = tracing::info_span!(target: T, "agent_host.run", a = 1, b = 2, c = 3);
        for i in 1..=3u64 {
            root.add_link(SpanContext::new(TraceId::from(u128::from(i)), SpanId::from(i), TraceFlags::SAMPLED, true, TraceState::NONE));
        }
        root.in_scope(|| {
            for n in 0..3 {
                tracing::info!(target: T, n, "e");
            }
        });
    }

    let start = Instant::now();
    while configured_seen.lock().expect("requests").is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "no request reached the configured listener in 5 s");
        std::thread::sleep(Duration::from_millis(20));
    }
    runtime.block_on(installed.telemetry.shutdown(Duration::from_secs(5)));

    assert!(second_seen.lock().expect("requests").is_empty(), "the env endpoint got a request");
    let requests = configured_seen.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    let (headers, body) = &requests[0];
    assert!(headers.get("x-env").is_none(), "{headers:?}");
    assert!(headers.get(http::header::CONTENT_ENCODING).is_none(), "{headers:?}");
    assert_eq!(headers.get(http::header::CONTENT_TYPE).map(|v| v.as_bytes()), Some(&b"application/x-protobuf"[..]));
    assert_eq!(observer.failures("a"), 0, "the 200 ms server delay must not fail the export");

    let request = ExportTraceServiceRequest::decode(body.clone()).expect("an OTLP protobuf body");
    let spans: Vec<_> = request.resource_spans.iter().flat_map(|r| &r.scope_spans).flat_map(|s| &s.spans).collect();
    assert_eq!(spans.len(), 1);
    let span = spans[0];
    // The layer adds a `target` attribute (its `with_target` default), so the three fields make
    // four attributes. The limit of 1 from the environment would keep one.
    for key in ["a", "b", "c"] {
        assert!(span.attributes.iter().any(|kv| kv.key == key), "{key} is missing: {:?}", span.attributes);
    }
    assert_eq!(span.events.len(), 3);
    assert_eq!(span.links.len(), 3);
    let expected = BTreeMap::from([("service.name".to_string(), SERVICE.name.to_string()), ("service.version".to_string(), SERVICE.version.to_string())]);
    assert_eq!(resource_of(&request), expected);
}
