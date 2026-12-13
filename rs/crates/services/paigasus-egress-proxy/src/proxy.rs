// SPDX-License-Identifier: Apache-2.0

//! The proxy of one run (spec §8.1, §8.2): the accept loop of the run socket and the outer
//! HTTP/1.1 server, which accepts only `CONNECT host:port`.
//!
//! The order of the checks of a `CONNECT`: the method (405 `denied_method`), the target (400
//! `denied_host`), the suspension (503 `suspended`), the route of the normalized host (403
//! `denied_host` with no DNS query, `ambiguous_binding` or `credential_unusable`), the leaf of
//! the run CA (503 `limited` at the cap). Only then `200` and the tunnel.
//!
//! The 405 and 400 lines log the host `-`: a raw target can hold userinfo (a token). Only the
//! host of a target that `parse_connect` accepted is logged, and it accepts no userinfo.

use std::convert::Infallible;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Empty;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use paigasus_egress_core::{Authority, HeaderPolicy, Outcome, parse_connect};
use rustls::ClientConfig;
use rustls::sign::CertifiedKey;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::audit::log_connect;
use crate::bindings::Route;
use crate::ca::CaError;
use crate::config::EgressLimits;
use crate::forward::route_credential;
use crate::net::{AddressPolicy, Resolver};
use crate::oauth::refresh::RefreshService;
use crate::registry::RunEntry;
use crate::tunnel::{self, TunnelContext};
use crate::upstream::UpstreamPool;

/// The time for the head of the `CONNECT` request.
pub const CONNECT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The host of the audit line of a target that is not a parsed `CONNECT` target. A raw target
/// can hold userinfo, for example a token, so it is never logged (spec §8.10).
pub const UNPARSED_TARGET: &str = "-";

/// What the proxy of every run needs.
pub struct ProxyDeps {
    pub resolver: Arc<dyn Resolver>,
    pub addresses: Arc<dyn AddressPolicy>,
    pub limits: Arc<EgressLimits>,
    /// The only uid that may connect to a run socket (spec delta 8).
    pub worker_uid: u32,
    pub policy: Arc<HeaderPolicy>,
    /// The flag of `RegistryDeps::suspended` (one shared `Arc`, ruling F11).
    pub suspended: Arc<AtomicBool>,
    /// The client TLS config of the egress-domain path: the platform roots. A test injects its
    /// own roots here, as it injects the resolver.
    pub egress_tls: Arc<ClientConfig>,
    /// The OAuth tokens of every run (spec §8.7).
    pub refresh: Arc<RefreshService>,
}

/// Serve the run socket of `entry` until the run is cancelled. At most
/// `max_connections_per_run` connections are open: at the cap the loop does not accept. Every
/// open connection and tunnel ends with the run.
pub async fn serve_run(entry: Arc<RunEntry>, deps: Arc<ProxyDeps>) {
    let Some(listener) = entry.take_listener() else { return };
    let permits = Arc::new(Semaphore::new(deps.limits.max_connections_per_run));
    let pool = Arc::new(UpstreamPool::default());
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            () = entry.cancel.cancelled() => break,
            // Reap the ended connections, so the set does not grow.
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
            accepted = accept(&listener, &permits) => match accepted {
                Ok((stream, permit)) => {
                    conns.spawn(serve_connection(stream, permit, Arc::clone(&entry), Arc::clone(&deps), Arc::clone(&pool)));
                }
                Err(e) => {
                    tracing::warn!(run_id = %entry.run_id, error = %e, "run socket: accept failed");
                    // An accept error such as EMFILE repeats at once; do not spin on it.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
    conns.abort_all();
}

/// A permit first, then a connection: at the cap, no connection is accepted.
async fn accept(listener: &UnixListener, permits: &Arc<Semaphore>) -> io::Result<(UnixStream, OwnedSemaphorePermit)> {
    let permit = Arc::clone(permits).acquire_owned().await.map_err(|_| io::Error::other("the connection semaphore is closed"))?;
    let (stream, _) = listener.accept().await?;
    Ok((stream, permit))
}

/// The tunnel that a `CONNECT` of this connection opened. It runs after the HTTP/1.1
/// connection hands its stream over.
struct PendingTunnel {
    on_upgrade: OnUpgrade,
    connect: Authority,
    route: Route,
    leaf: Arc<CertifiedKey>,
}

async fn serve_connection(stream: UnixStream, permit: OwnedSemaphorePermit, entry: Arc<RunEntry>, deps: Arc<ProxyDeps>, pool: Arc<UpstreamPool>) {
    match stream.peer_cred() {
        Ok(cred) if cred.uid() == deps.worker_uid => {}
        Ok(cred) => {
            tracing::warn!(run_id = %entry.run_id, peer_uid = cred.uid(), "run socket: a peer with another uid connected; connection dropped");
            return;
        }
        Err(e) => {
            tracing::warn!(run_id = %entry.run_id, error = %e, "run socket: the peer credentials cannot be read; connection dropped");
            return;
        }
    }
    let pending: Arc<Mutex<Option<PendingTunnel>>> = Arc::default();
    let service = {
        let pending = Arc::clone(&pending);
        let entry = Arc::clone(&entry);
        let deps = Arc::clone(&deps);
        service_fn(move |req| {
            let response = outer(req, &entry, &deps, &pending);
            async move { Ok::<_, Infallible>(response) }
        })
    };
    let served = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(CONNECT_HEADER_READ_TIMEOUT)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
    if let Err(e) = served {
        tracing::debug!(run_id = %entry.run_id, error = %e, "run socket: the connection ended with an error");
    }
    let Some(tunnel) = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() else {
        return;
    };
    let Ok(upgraded) = tunnel.on_upgrade.await else { return };
    let ctx = TunnelContext {
        entry,
        deps,
        pool,
        permit: Arc::new(permit),
    };
    tunnel::serve(upgraded, tunnel.connect, tunnel.route, tunnel.leaf, ctx).await;
}

/// The answer to one request of the outer server.
fn outer(mut req: Request<Incoming>, entry: &RunEntry, deps: &ProxyDeps, pending: &Mutex<Option<PendingTunnel>>) -> Response<Empty<Bytes>> {
    let run = entry.run_id;
    // The raw target can hold userinfo (`user:<token>@host`): it is never logged.
    if req.method() != Method::CONNECT {
        return refuse(run, None, UNPARSED_TARGET, StatusCode::METHOD_NOT_ALLOWED, Outcome::DeniedMethod);
    }
    // The target of a `CONNECT` is in authority form: a host and a port. A scheme or a path
    // makes it another form, and the proxy refuses it instead of cutting the authority out.
    let uri = req.uri();
    let target = if uri.scheme().is_none() && uri.path_and_query().is_none() {
        uri.authority().map(|a| a.as_str()).unwrap_or_default()
    } else {
        ""
    };
    let Ok(connect) = parse_connect(target) else {
        return refuse(run, None, UNPARSED_TARGET, StatusCode::BAD_REQUEST, Outcome::DeniedHost);
    };
    if deps.suspended.load(Ordering::Acquire) {
        return refuse(run, None, connect.host(), StatusCode::SERVICE_UNAVAILABLE, Outcome::Suspended);
    }
    // The host is normalized (`parse_connect`); nothing is resolved before this match.
    let route = entry.current_bindings().route(connect.host(), connect.port());
    let credential = route_credential(&route).map(|c| c.id);
    let outcome = match &route {
        Route::Deny => return refuse(run, None, connect.host(), StatusCode::FORBIDDEN, Outcome::DeniedHost),
        Route::Ambiguous => return refuse(run, None, connect.host(), StatusCode::FORBIDDEN, Outcome::AmbiguousBinding),
        Route::Unusable => return refuse(run, None, connect.host(), StatusCode::FORBIDDEN, Outcome::CredentialUnusable),
        Route::Inject(_) => Outcome::Injected,
        Route::Pass => Outcome::Passed,
    };
    // A leaf only after the route matched, so a denied host mints none.
    let leaf = match entry.leaf(&connect) {
        Ok(leaf) => leaf,
        Err(CaError::LeafCapReached) => return refuse(run, credential, connect.host(), StatusCode::SERVICE_UNAVAILABLE, Outcome::Limited),
        Err(CaError::Build) => {
            tracing::warn!(run_id = %run, "run socket: a leaf certificate could not be built");
            return refuse(run, credential, connect.host(), StatusCode::INTERNAL_SERVER_ERROR, Outcome::UpstreamError);
        }
    };
    log_connect(run, credential, connect.host(), outcome);
    *pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(PendingTunnel {
        on_upgrade: hyper::upgrade::on(&mut req),
        connect,
        route,
        leaf,
    });
    Response::new(Empty::new())
}

/// A refused `CONNECT`: the audit line, the count and an empty answer.
fn refuse(run: uuid::Uuid, credential: Option<uuid::Uuid>, host: &str, status: StatusCode, outcome: Outcome) -> Response<Empty<Bytes>> {
    log_connect(run, credential, host, outcome);
    let mut response = Response::new(Empty::new());
    *response.status_mut() = status;
    response
}

/// The proxy deps of the crate's unit tests; no test connects to their runs.
#[cfg(test)]
pub(crate) fn test_proxy() -> Arc<ProxyDeps> {
    Arc::new(ProxyDeps {
        resolver: Arc::new(crate::net::SystemResolver),
        addresses: Arc::new(crate::net::IanaAddressPolicy::default()),
        limits: Arc::new(EgressLimits {
            allow_domains: Vec::new(),
            allowed_ports: vec![443],
            allow_private_cidrs: Vec::new(),
            deny_cidrs: Vec::new(),
            strip_headers: Vec::new(),
            max_runs: 1,
            max_connections_per_run: 1,
        }),
        worker_uid: 1,
        policy: Arc::new(paigasus_egress_core::HeaderPolicy::default()),
        suspended: Arc::new(AtomicBool::new(false)),
        egress_tls: crate::upstream::client_tls(None, &crate::forward::UPSTREAM_ALPN).unwrap(),
        refresh: RefreshService::new(
            sea_orm::DatabaseConnection::default(),
            Arc::new(paigasus_egress_core::KeyRing::new(vec![zeroize::Zeroizing::new([1u8; 32])], &paigasus_egress_core::KeyId::of(&[1u8; 32]).to_hex()).unwrap()),
            Arc::new(EgressLimits {
                allow_domains: Vec::new(),
                allowed_ports: vec![443],
                allow_private_cidrs: Vec::new(),
                deny_cidrs: Vec::new(),
                strip_headers: Vec::new(),
                max_runs: 1,
                max_connections_per_run: 1,
            }),
            Arc::new(crate::net::SystemResolver),
            Arc::new(crate::net::IanaAddressPolicy::default()),
        ),
    })
}
