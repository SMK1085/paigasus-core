// SPDX-License-Identifier: Apache-2.0

//! One tunnel after a `CONNECT` (spec §8.4): TLS termination with the leaf of the run CA, then
//! an HTTP/1.1 or HTTP/2 server whose service is the `EgressPolicyLayer` over [`Forward`].
//!
//! A ClientHello with no SNI, or with an SNI that is not the `CONNECT` host after normalization,
//! closes the tunnel (`denied_fronting`). The h2 server has explicit limits (spec §8.9).
//!
//! Known behaviour: an idle HTTP/1.1 tunnel closes after 30 s (`HEADER_READ_TIMEOUT`). hyper
//! starts the header-read timer when it starts to wait for a request head, so the timer also
//! covers the idle time between two requests. An HTTP/2 tunnel does not close when it is idle.
//! A client sees a normal close of an idle keep-alive connection and dials again. A
//! non-idempotent request sent at the moment of the close can fail, and a client does not retry it.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::upgrade::Upgraded;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use paigasus_egress_core::{Authority, EgressPolicy, EgressPolicyLayer, MaskSkipped, MaskedBody, Outcome};
use rustls::ServerConfig;
use rustls::server::Acceptor;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use tokio::sync::OwnedSemaphorePermit;
use tokio_rustls::LazyConfigAcceptor;
use tower::{Layer as _, Service as _};
use uuid::Uuid;

use crate::audit::{log_connect, log_request};
use crate::bindings::Route;
use crate::forward::{Forward, RouteInjector, route_credential};
use crate::proxy::ProxyDeps;
use crate::registry::RunEntry;
use crate::upstream::{BoxBody, UpstreamPool};

/// The time for the TLS handshake of the agent, the ClientHello included.
pub const TLS_ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time for the head of one request inside an HTTP/1.1 tunnel.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The ALPN protocols that the tunnel offers.
pub const TUNNEL_ALPN: [&[u8]; 2] = [b"h2", b"http/1.1"];
/// The h2 server limits (spec §8.9).
pub const H2_MAX_CONCURRENT_STREAMS: u32 = 100;
pub const H2_MAX_HEADER_LIST_SIZE: u32 = 65_536;
pub const H2_MAX_PENDING_ACCEPT_RESET_STREAMS: usize = 20;
pub const H2_MAX_LOCAL_ERROR_RESET_STREAMS: usize = 1024;

/// What a tunnel needs from its run.
pub struct TunnelContext {
    pub entry: Arc<RunEntry>,
    pub deps: Arc<ProxyDeps>,
    pub pool: Arc<UpstreamPool>,
    pub permit: Arc<OwnedSemaphorePermit>,
}

/// The host of an SNI in the form of a normalized `CONNECT` host: lower case, no trailing dot.
fn normalize(sni: &str) -> String {
    let lower = sni.to_ascii_lowercase();
    lower.strip_suffix('.').map(str::to_owned).unwrap_or(lower)
}

enum Handshake {
    Done(Box<tokio_rustls::server::TlsStream<TokioIo<Upgraded>>>, String),
    Fronting,
    Failed,
}

async fn handshake(upgraded: Upgraded, connect: &Authority, leaf: Arc<CertifiedKey>) -> Handshake {
    let Ok(start) = LazyConfigAcceptor::new(Acceptor::default(), TokioIo::new(upgraded)).await else {
        return Handshake::Failed;
    };
    let sni = match start.client_hello().server_name() {
        Some(sni) if normalize(sni) == connect.host() => sni.to_owned(),
        _ => return Handshake::Fronting,
    };
    let Ok(config) = ServerConfig::builder_with_provider(paigasus_tls::provider()).with_safe_default_protocol_versions() else {
        return Handshake::Failed;
    };
    let mut config = config.with_no_client_auth().with_cert_resolver(Arc::new(SingleCertAndKey::from(leaf)));
    config.alpn_protocols = TUNNEL_ALPN.iter().map(|p| p.to_vec()).collect();
    match start.into_stream(Arc::new(config)).await {
        Ok(tls) => Handshake::Done(Box::new(tls), sni),
        Err(_) => Handshake::Failed,
    }
}

/// Serve one tunnel until the agent closes it or the run ends. `route` is `Inject` or `Pass`.
pub async fn serve(upgraded: Upgraded, connect: Authority, route: Route, leaf: Arc<CertifiedKey>, ctx: TunnelContext) {
    let run = ctx.entry.run_id;
    let credential = route_credential(&route).map(|c| c.id);
    let (tls, sni) = match tokio::time::timeout(TLS_ACCEPT_TIMEOUT, handshake(upgraded, &connect, leaf)).await {
        Ok(Handshake::Done(tls, sni)) => (tls, sni),
        Ok(Handshake::Fronting) => {
            log_connect(run, credential, connect.host(), Outcome::DeniedFronting);
            return;
        }
        Ok(Handshake::Failed) | Err(_) => {
            tracing::debug!(run_id = %run, "egress tunnel: the TLS handshake failed");
            return;
        }
    };
    let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2".as_slice());
    let cancel = ctx.entry.cancel.clone();
    let forward = Forward::new(connect.clone(), &route, Arc::clone(&ctx.deps), ctx.pool, cancel.clone(), ctx.permit);
    let injector = Arc::new(RouteInjector::new(Arc::clone(&ctx.entry), connect.clone(), &route, Arc::clone(&ctx.deps.refresh)));
    let layer = EgressPolicyLayer::new(connect.clone(), sni, Arc::clone(&ctx.deps.policy), injector);
    let service = InnerService {
        inner: layer.layer(forward),
        deps: ctx.deps,
        run,
        credential,
        host: connect.host().to_owned(),
    };
    let io = TokioIo::new(*tls);
    let served = async move {
        if h2 {
            let mut builder = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
            builder
                .max_concurrent_streams(H2_MAX_CONCURRENT_STREAMS)
                .max_header_list_size(H2_MAX_HEADER_LIST_SIZE)
                .max_pending_accept_reset_streams(H2_MAX_PENDING_ACCEPT_RESET_STREAMS)
                .max_local_error_reset_streams(H2_MAX_LOCAL_ERROR_RESET_STREAMS)
                // An extended `CONNECT` (RFC 8441) must reach the layer, which answers 405.
                .enable_connect_protocol();
            builder.serve_connection(io, service).await
        } else {
            hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .serve_connection(io, service)
                .with_upgrades()
                .await
        }
    };
    tokio::select! {
        () = cancel.cancelled() => {}
        result = served => {
            if let Err(e) = result {
                tracing::debug!(run_id = %run, error = %e, "egress tunnel: the connection ended with an error");
            }
        }
    }
}

type Inner = EgressPolicy<Forward>;
type TunnelResponse = Response<MaskedBody<BoxBody>>;

/// The hyper service of a tunnel: the suspension check, the layer, and the audit line.
#[derive(Clone)]
struct InnerService {
    inner: Inner,
    deps: Arc<ProxyDeps>,
    run: Uuid,
    credential: Option<Uuid>,
    host: String,
}

impl hyper::service::Service<Request<Incoming>> for InnerService {
    type Response = TunnelResponse;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<TunnelResponse, Infallible>> + Send>>;

    fn call(&self, req: Request<Incoming>) -> Self::Future {
        let this = self.clone();
        Box::pin(async move {
            let method = req.method().clone();
            // The path only: the query never reaches a log line.
            let path = req.uri().path().to_owned();
            let response = if this.deps.suspended.load(Ordering::Acquire) {
                suspended()
            } else {
                let mut inner = this.inner.clone();
                match std::future::poll_fn(|cx| inner.poll_ready(cx)).await {
                    Ok(()) => match inner.call(req).await {
                        Ok(response) => response,
                        Err(never) => match never {},
                    },
                    Err(never) => match never {},
                }
            };
            // The layer and the forwarder set an outcome on every response; a missing one is a
            // defect and counts as an upstream error.
            let outcome = response.extensions().get::<Outcome>().copied().unwrap_or(Outcome::UpstreamError);
            let mask_skipped = response.extensions().get::<MaskSkipped>().is_some();
            log_request(this.run, this.credential, &this.host, &method, &path, response.status().as_u16(), outcome, mask_skipped);
            Ok(response)
        })
    }
}

/// 503 for a request while every run is suspended (two failed re-checks in a row).
fn suspended() -> TunnelResponse {
    let mut response = Response::new(MaskedBody::new(BoxBody::default(), Arc::from(Vec::new())));
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response.extensions_mut().insert(Outcome::Suspended);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_sni_is_normalized_like_a_connect_host() {
        assert_eq!(normalize("API.Test."), "api.test");
        assert_eq!(normalize("api.test"), "api.test");
        assert_eq!(normalize("api.test.."), "api.test.");
    }
}
