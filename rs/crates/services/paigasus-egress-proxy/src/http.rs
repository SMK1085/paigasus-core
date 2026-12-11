// SPDX-License-Identifier: Apache-2.0

//! Health and metrics over HTTP.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use metrics_exporter_prometheus::PrometheusHandle;

/// `/healthz` is always 200. `/readyz` is 200 only after `ready` is set (the migration is applied
/// and the control socket is bound), else 503. `/metrics` is served when `metrics` is set.
pub fn router(ready: Arc<AtomicBool>, metrics: Option<PrometheusHandle>) -> Router {
    let router = Router::new().route("/healthz", get(|| async { StatusCode::OK })).route(
        "/readyz",
        get(move || {
            let ready = ready.load(Ordering::Acquire);
            async move { if ready { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE } }
        }),
    );
    match metrics {
        Some(handle) => router.merge(paigasus_observability::metrics_router(handle)),
        None => router,
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use super::*;

    async fn serve(ready: Arc<AtomicBool>) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router(ready, None)).await.unwrap() });
        addr
    }

    async fn probe(addr: SocketAddr, path: &'static str) -> bool {
        tokio::task::spawn_blocking(move || paigasus_observability::health::probe(addr, path, Duration::from_secs(2)).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn readyz_is_503_until_ready_and_healthz_is_200() {
        let ready = Arc::new(AtomicBool::new(false));
        let addr = serve(ready.clone()).await;
        assert!(probe(addr, "/healthz").await);
        assert!(!probe(addr, "/readyz").await);
        ready.store(true, Ordering::Release);
        assert!(probe(addr, "/readyz").await);
    }
}
