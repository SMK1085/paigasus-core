// SPDX-License-Identifier: Apache-2.0

//! Shared observability plumbing for Paigasus services: a global `metrics`-facade Prometheus
//! recorder, a `GET /metrics` router, an axum request-metrics layer, a gRPC handler helper, and
//! the canonical metric-name registry. Mirrors `paigasus-logging`'s role for tracing.

pub mod correlation;
pub mod grpc;
pub mod health;
pub mod http;
pub mod names;
pub mod promql;

pub use correlation::{CorrelationLayer, RequestIds, Retryable, current_ids};
pub use grpc::{describe_grpc, record_grpc};
pub use http::http_metrics_layer;

use std::sync::OnceLock;

use axum::{Router, http::header, response::IntoResponse, routing::get};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};

/// Default latency histogram buckets (seconds) for every `*_seconds` family.
const LATENCY_BUCKETS: &[f64] = &[0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

/// Buckets of the token histograms (tokens, not seconds).
const TOKEN_BUCKETS: &[f64] = &[500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0, 32_000.0, 64_000.0, 128_000.0];

/// Buckets of the run duration histogram (seconds): a run takes seconds to an hour.
const RUN_DURATION_BUCKETS: &[f64] = &[0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0];

/// Buckets of the timer fire lag histogram (seconds): a fire is 0.1 s to an hour late.
const FIRE_LAG_BUCKETS: &[f64] = &[0.1, 0.5, 1.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 900.0, 1800.0, 3600.0];

/// Buckets of the outbox delivery latency histogram (seconds): a delivery is sent 0.1 s to a day after its base time.
const DELIVERY_LATENCY_BUCKETS: &[f64] = &[0.1, 0.5, 1.0, 5.0, 15.0, 60.0, 300.0, 900.0, 3600.0, 14400.0, 43200.0, 86400.0];

/// Buckets of the per-run token histograms (tokens): a run uses 1 000 to 4 000 000 tokens.
const RUN_TOKEN_BUCKETS: &[f64] = &[1_000.0, 4_000.0, 16_000.0, 64_000.0, 128_000.0, 256_000.0, 512_000.0, 1_000_000.0, 2_000_000.0, 4_000_000.0];

static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

/// The builder that `init` installs: the latency buckets for every family, and a bucket override
/// for each of these histograms: the run duration of the agent host and of the gateway, the timer fire lag, the outbox delivery latency,
/// the run tokens (input and output) and the overhead tokens. A test builds a recorder from it, so
/// a lost bucket reds the test.
///
/// It sets no idle timeout, and the staleness alerts of `agent-host.rules.yml` depend on that: a
/// frozen gauge must stay in the render.
pub fn configured_builder() -> PrometheusBuilder {
    PrometheusBuilder::new()
        .set_buckets(LATENCY_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_OVERHEAD_TOKENS.to_owned()), TOKEN_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_DURATION_SECONDS.to_owned()), RUN_DURATION_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::GATEWAY_AGENT_RUN_DURATION_SECONDS.to_owned()), RUN_DURATION_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_INPUT_TOKENS.to_owned()), RUN_TOKEN_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_RUN_OUTPUT_TOKENS.to_owned()), RUN_TOKEN_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_TIMER_FIRE_LAG_SECONDS.to_owned()), FIRE_LAG_BUCKETS)
        .expect("static non-empty buckets")
        .set_buckets_for_metric(Matcher::Full(names::AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS.to_owned()), DELIVERY_LATENCY_BUCKETS)
        .expect("static non-empty buckets")
}

/// Install the global Prometheus recorder for `service` (once per process) and return the render
/// handle. A second in-process call returns a clone of the cached first handle — never a freshly
/// built, disconnected one (`install_recorder` succeeds at most once per process). `service` is
/// used only for the startup log line; the Prometheus scrape `job` label identifies the service.
pub fn init(service: &str) -> PrometheusHandle {
    HANDLE
        .get_or_init(|| {
            let handle = configured_builder().install_recorder().expect("global metrics recorder installs once");
            tracing::info!(service, "metrics recorder installed");
            handle
        })
        .clone()
}

/// An axum router serving `GET /metrics` as Prometheus text exposition.
pub fn metrics_router(handle: PrometheusHandle) -> Router {
    Router::new().route(
        "/metrics",
        get(move || {
            let body = handle.render();
            std::future::ready(([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response())
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics::counter;

    #[test]
    fn init_installs_recorder_and_second_call_returns_working_handle() {
        let h1 = init("test-svc");
        counter!("obs_test_init_counter").increment(1);
        assert!(h1.render().contains("obs_test_init_counter"), "first handle renders the metric");
        // Second call must NOT return a disconnected, empty handle (the install_recorder foot-gun).
        let h2 = init("test-svc");
        assert!(h2.render().contains("obs_test_init_counter"), "second handle still reflects the global recorder");
    }

    #[test]
    fn the_overhead_histogram_has_token_buckets() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::histogram!(names::AGENT_HOST_RUN_OVERHEAD_TOKENS).record(3000.0);
        });
        let text = handle.render();
        assert!(text.contains("agent_host_run_overhead_tokens_bucket{le=\"4000\"} 1"), "{text}");
        assert!(text.contains("agent_host_run_overhead_tokens_bucket{le=\"2000\"} 0"), "{text}");
        assert!(!text.contains("agent_host_run_overhead_tokens_bucket{le=\"0.005\"}"), "{text}");
    }

    #[test]
    fn the_run_duration_histogram_has_run_buckets() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::histogram!(names::AGENT_HOST_RUN_DURATION_SECONDS).record(1200.0);
            metrics::histogram!(names::GATEWAY_AGENT_RUN_DURATION_SECONDS).record(1200.0);
        });
        let text = handle.render();
        assert!(text.contains("gateway_agent_run_duration_seconds_bucket{le=\"1800\"} 1"), "{text}");
        assert!(text.contains("agent_host_run_duration_seconds_bucket{le=\"1800\"} 1"), "{text}");
        assert!(text.contains("agent_host_run_duration_seconds_bucket{le=\"600\"} 0"), "{text}");
        assert!(!text.contains("agent_host_run_duration_seconds_bucket{le=\"0.005\"}"), "{text}");
    }

    #[test]
    fn the_run_token_histograms_have_run_token_buckets() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::histogram!(names::AGENT_HOST_RUN_INPUT_TOKENS).record(50_000.0);
            metrics::histogram!(names::AGENT_HOST_RUN_OUTPUT_TOKENS).record(50_000.0);
        });
        let text = handle.render();
        for family in ["agent_host_run_input_tokens", "agent_host_run_output_tokens"] {
            assert!(text.contains(&format!("{family}_bucket{{le=\"64000\"}} 1")), "{text}");
            assert!(text.contains(&format!("{family}_bucket{{le=\"16000\"}} 0")), "{text}");
            assert!(!text.contains(&format!("{family}_bucket{{le=\"0.005\"}}")), "{text}");
        }
    }

    #[test]
    fn the_fire_lag_histogram_has_fire_buckets() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::histogram!(names::AGENT_HOST_TIMER_FIRE_LAG_SECONDS, "kind" => "follow_up").record(200.0);
        });
        let text = handle.render();
        assert!(text.contains("agent_host_timer_fire_lag_seconds_bucket{kind=\"follow_up\",le=\"300\"} 1"), "{text}");
        assert!(text.contains("agent_host_timer_fire_lag_seconds_bucket{kind=\"follow_up\",le=\"120\"} 0"), "{text}");
        assert!(!text.contains("agent_host_timer_fire_lag_seconds_bucket{kind=\"follow_up\",le=\"0.005\"}"), "{text}");
    }

    #[test]
    fn the_delivery_latency_histogram_has_delivery_buckets() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::histogram!(names::AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS, "kind" => "webhook").record(7200.0);
        });
        let text = handle.render();
        assert!(text.contains("agent_host_outbox_delivery_latency_seconds_bucket{kind=\"webhook\",le=\"14400\"} 1"), "{text}");
        assert!(text.contains("agent_host_outbox_delivery_latency_seconds_bucket{kind=\"webhook\",le=\"3600\"} 0"), "{text}");
        assert!(!text.contains("agent_host_outbox_delivery_latency_seconds_bucket{kind=\"webhook\",le=\"0.005\"}"), "{text}");
    }

    #[test]
    fn a_gauge_that_is_not_set_again_stays_in_the_render() {
        let recorder = configured_builder().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            metrics::gauge!("obs_test_frozen_gauge").set(42.0);
        });
        // The first render registers the gauge for the idle check. The second one sees it unchanged.
        let _ = handle.render();
        handle.run_upkeep();
        let text = handle.render();
        assert!(text.lines().any(|l| l == "obs_test_frozen_gauge 42"), "{text}");
    }

    #[tokio::test]
    async fn metrics_router_returns_exposition() {
        use tower::ServiceExt;
        let handle = init("test-svc");
        counter!("obs_test_router_counter").increment(1);
        let app = metrics_router(handle);
        let resp = app.oneshot(axum::http::Request::builder().uri("/metrics").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()[axum::http::header::CONTENT_TYPE], "text/plain; version=0.0.4");
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("obs_test_router_counter"));
    }
}
