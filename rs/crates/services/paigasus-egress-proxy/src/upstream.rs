// SPDX-License-Identifier: Apache-2.0

//! The upstream side of the proxy (spec §8.3, §8.4 items 3 and 4, §8.6): the client TLS config,
//! the checked connector, the upstream pool and the websocket handshake.
//!
//! The connector resolves the name once, checks every address with the `AddressPolicy`, and
//! connects only to an address that passed, so DNS rebinding cannot change the address after
//! the check. It dials the URI port, which the route checked, so a resolver cannot redirect the
//! port. Only a test resolver opts in to the port of its answer
//! (`Resolver::honours_answer_port`). TLS uses the platform verifier plus the extra roots of a
//! credential, with the URI host as SNI and as the name to verify. The pool follows no redirect and uses no proxy.

use std::collections::HashMap;
use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::header::HOST;
use http::uri::Scheme;
use http::{HeaderValue, Request, Response, StatusCode, Uri, Version};
use http_body_util::combinators::UnsyncBoxBody;
use hyper::body::Incoming;
use hyper::upgrade::Upgraded;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use ipnet::IpNet;
use rustls::ClientConfig;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use uuid::Uuid;

use crate::net::{AddressPolicy, Resolver};

/// The time for one name lookup.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
/// The time for one TCP connect, per address.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time for the TLS handshake.
pub const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The error type of a request body.
pub type BoxError = Box<dyn StdError + Send + Sync>;
/// The request body of the upstream clients.
pub type BoxBody = UnsyncBoxBody<Bytes, BoxError>;
/// One pooled upstream client. It follows no redirect and uses no proxy.
pub type UpstreamClient = Client<CheckedConnector, BoxBody>;

/// Why the connector did not give a connection. The text holds no host and no address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    /// No resolved address passed the address policy.
    #[error("no resolved address is allowed")]
    AddressDenied,
    #[error("the name did not resolve")]
    Resolve,
    #[error("the upstream connection failed")]
    Connect,
    #[error("the upstream TLS handshake failed")]
    Tls,
    #[error("the upstream did not answer in time")]
    Timeout,
    /// Not an `https` URI with a DNS host.
    #[error("the upstream URI is not valid")]
    InvalidUri,
}

/// The connector error inside `err` or its sources (the hyper-util client wraps it).
pub fn connect_error<'a>(err: &'a (dyn StdError + 'static)) -> Option<&'a ConnectError> {
    let mut current = Some(err);
    while let Some(e) = current {
        if let Some(found) = e.downcast_ref::<ConnectError>() {
            return Some(found);
        }
        current = e.source();
    }
    None
}

#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    /// The extra CA is not one or more PEM certificates.
    #[error("the extra CA is not a valid PEM certificate")]
    InvalidCa,
    #[error("the upstream TLS configuration could not be built")]
    TlsConfig,
    #[error("the upstream request is not valid")]
    InvalidRequest,
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("the upstream HTTP exchange failed")]
    Http(#[source] hyper::Error),
}

/// The client TLS config of an upstream: the platform verifier with the extra roots added (not
/// replacing the platform roots), the provider of `paigasus-tls`, no client auth.
pub fn client_tls(extra_ca_pem: Option<&str>, alpn: &[&[u8]]) -> Result<Arc<ClientConfig>, UpstreamError> {
    let provider = paigasus_tls::provider();
    let verifier = match extra_ca_pem {
        None => rustls_platform_verifier::Verifier::new(Arc::clone(&provider)),
        Some(pem) => {
            let roots = CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<Vec<_>, _>>().map_err(|_| UpstreamError::InvalidCa)?;
            if roots.is_empty() {
                return Err(UpstreamError::InvalidCa);
            }
            rustls_platform_verifier::Verifier::new_with_extra_roots(roots, Arc::clone(&provider))
        }
    }
    .map_err(|_| UpstreamError::TlsConfig)?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| UpstreamError::TlsConfig)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(config))
}

/// The one connector of the upstream and token clients (decision D2).
#[derive(Clone)]
pub struct CheckedConnector {
    resolver: Arc<dyn Resolver>,
    policy: Arc<dyn AddressPolicy>,
    /// The private ranges of a credential route. Empty for an egress domain.
    private_allow: Arc<[IpNet]>,
    tls: Arc<ClientConfig>,
}

impl CheckedConnector {
    pub fn new(resolver: Arc<dyn Resolver>, policy: Arc<dyn AddressPolicy>, private_allow: Arc<[IpNet]>, tls: Arc<ClientConfig>) -> CheckedConnector {
        CheckedConnector { resolver, policy, private_allow, tls }
    }

    async fn connect(self, uri: Uri, tls: Arc<ClientConfig>) -> Result<UpstreamIo, ConnectError> {
        if uri.scheme() != Some(&Scheme::HTTPS) {
            return Err(ConnectError::InvalidUri);
        }
        let host = uri.host().ok_or(ConnectError::InvalidUri)?;
        let port = uri.port_u16().unwrap_or(443);
        let server_name = ServerName::try_from(host.to_owned()).map_err(|_| ConnectError::InvalidUri)?;

        // Resolve once. Every connect below goes to an address from this one answer.
        let addrs = tokio::time::timeout(RESOLVE_TIMEOUT, self.resolver.resolve(host, port))
            .await
            .map_err(|_| ConnectError::Timeout)?
            .map_err(|_| ConnectError::Resolve)?;
        if addrs.is_empty() {
            return Err(ConnectError::Resolve);
        }

        let mut last = ConnectError::AddressDenied;
        let answer_port = self.resolver.honours_answer_port();
        // True only for a name that a test resolver maps; the system resolver never skips.
        let skip_policy = self.resolver.skips_address_policy(host);
        for answer in addrs {
            if !skip_policy && self.policy.check(answer.ip(), &self.private_allow).is_err() {
                continue;
            }
            // The URI port, which the route checked. Only a test resolver that opts in moves it
            // (the fixed port 443 of an egress domain to an HTTPS test server).
            let target = if answer_port { answer } else { SocketAddr::new(answer.ip(), port) };
            match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(target)).await {
                Ok(Ok(tcp)) => {
                    // Best effort: a failure only costs latency.
                    let _ = tcp.set_nodelay(true);
                    // A failed handshake goes on to the next address of the same checked
                    // answer: the name, the verifier and the deadlines stay the same.
                    match handshake(tcp, server_name.clone(), Arc::clone(&tls)).await {
                        Ok(io) => return Ok(io),
                        Err(e) => last = e,
                    }
                }
                Ok(Err(_)) => last = ConnectError::Connect,
                Err(_) => last = ConnectError::Timeout,
            }
        }
        Err(last)
    }
}

async fn handshake(tcp: TcpStream, server_name: ServerName<'static>, tls: Arc<ClientConfig>) -> Result<UpstreamIo, ConnectError> {
    let stream = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, TlsConnector::from(tls).connect(server_name, tcp))
        .await
        .map_err(|_| ConnectError::Timeout)?
        .map_err(|_| ConnectError::Tls)?;
    let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2".as_slice());
    Ok(UpstreamIo { inner: TokioIo::new(stream), h2 })
}

impl tower::Service<Uri> for CheckedConnector {
    type Response = UpstreamIo;
    type Error = ConnectError;
    type Future = Pin<Box<dyn Future<Output = Result<UpstreamIo, ConnectError>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), ConnectError>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let this = self.clone();
        let tls = Arc::clone(&self.tls);
        Box::pin(this.connect(uri, tls))
    }
}

/// A verified TLS connection to an upstream.
pub struct UpstreamIo {
    inner: TokioIo<TlsStream<TcpStream>>,
    /// ALPN gave `h2`.
    h2: bool,
}

impl Connection for UpstreamIo {
    fn connected(&self) -> Connected {
        let connected = Connected::new();
        if self.h2 { connected.negotiated_h2() } else { connected }
    }
}

impl hyper::rt::Read for UpstreamIo {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: hyper::rt::ReadBufCursor<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for UpstreamIo {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }
}

/// The pool key inside one run's pool. A credential is keyed by its id and generation, so a
/// replaced credential never reuses a connection made with the old CA or private ranges (ruling
/// F13). The hyper-util client keys by authority inside (spec §8.4 item 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PoolKey {
    Credential(Uuid, i64),
    Egress,
}

/// The upstream clients of one run, each with the connector it was built on (a websocket
/// handshake uses the connector, not the pooled client).
#[derive(Default)]
pub struct UpstreamPool {
    clients: Mutex<HashMap<PoolKey, (CheckedConnector, UpstreamClient)>>,
}

impl UpstreamPool {
    /// The client of `key`. `make` builds the connector when the key has no client yet. A new
    /// generation of a credential drops the clients of its older generations.
    pub fn client(&self, key: PoolKey, make: impl FnOnce() -> CheckedConnector) -> UpstreamClient {
        match self.try_entry(key, || Ok::<_, std::convert::Infallible>(make())) {
            Ok((_, client)) => client,
            Err(never) => match never {},
        }
    }

    /// The connector and the client of `key`, as [`UpstreamPool::client`]. A `make` error leaves
    /// the pool unchanged.
    pub fn try_entry<E>(&self, key: PoolKey, make: impl FnOnce() -> Result<CheckedConnector, E>) -> Result<(CheckedConnector, UpstreamClient), E> {
        let mut clients = self.clients.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(found) = clients.get(&key) {
            return Ok(found.clone());
        }
        let connector = make()?;
        if let PoolKey::Credential(id, _) = key {
            clients.retain(|k, _| !matches!(k, PoolKey::Credential(other, _) if *other == id));
        }
        let client = build_client(connector.clone());
        clients.insert(key, (connector.clone(), client.clone()));
        Ok((connector, client))
    }
}

/// A hyper-util client on `connector`. hyper-util follows no redirect and has no proxy.
pub fn build_client(connector: CheckedConnector) -> UpstreamClient {
    Client::builder(TokioExecutor::new()).timer(TokioTimer::new()).pool_timer(TokioTimer::new()).build(connector)
}

/// A websocket handshake on one new HTTP/1.1 connection (ALPN `http/1.1` only, not pooled,
/// decision D9). The request URI must be the absolute `https` URI of the upstream; it is sent in
/// origin form with `Host` set from its authority. On `101` the second value is the upgraded
/// stream; on any other status it is `None` and the answer goes back to the client.
pub async fn websocket_handshake(connector: &CheckedConnector, mut req: Request<BoxBody>) -> Result<(Response<Incoming>, Option<Upgraded>), UpstreamError> {
    let uri = req.uri().clone();
    let authority = uri.authority().ok_or(UpstreamError::InvalidRequest)?;
    let host = HeaderValue::from_str(authority.as_str()).map_err(|_| UpstreamError::InvalidRequest)?;
    let origin_form: Uri = uri.path_and_query().map_or("/", |pq| pq.as_str()).parse().map_err(|_| UpstreamError::InvalidRequest)?;

    let mut tls = (*connector.tls).clone();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let io = connector.clone().connect(uri, Arc::new(tls)).await?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io).await.map_err(UpstreamError::Http)?;
    tokio::spawn(async move {
        // The connection ends with the stream; its error has nowhere to go.
        let _ = connection.with_upgrades().await;
    });

    *req.uri_mut() = origin_form;
    *req.version_mut() = Version::HTTP_11;
    req.headers_mut().insert(HOST, host);
    let mut response = sender.send_request(req).await.map_err(UpstreamError::Http)?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Ok((response, None));
    }
    let upgraded = hyper::upgrade::on(&mut response).await.map_err(UpstreamError::Http)?;
    Ok((response, Some(upgraded)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{IanaAddressPolicy, SystemResolver};
    use async_trait::async_trait;

    /// Maps every name to one address, dials its port, and skips the policy for `api.test` only.
    struct Double(SocketAddr);

    #[async_trait]
    impl Resolver for Double {
        async fn resolve(&self, _host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
            Ok(vec![self.0])
        }

        fn honours_answer_port(&self) -> bool {
            true
        }

        fn skips_address_policy(&self, host: &str) -> bool {
            host == "api.test"
        }
    }

    fn connector(resolver: Arc<dyn Resolver>) -> CheckedConnector {
        let tls = client_tls(None, &[]).expect("tls");
        CheckedConnector::new(resolver, Arc::new(IanaAddressPolicy::default()), Arc::from(Vec::<IpNet>::new()), tls)
    }

    async fn dial(c: CheckedConnector, host: &str) -> ConnectError {
        let uri: Uri = format!("https://{host}/").parse().unwrap();
        let tls = Arc::clone(&c.tls);
        match c.connect(uri, tls).await {
            Ok(_) => panic!("a plain TCP listener cannot finish a TLS handshake"),
            Err(e) => e,
        }
    }

    #[test]
    fn the_system_resolver_never_skips_the_policy() {
        assert!(!SystemResolver.skips_address_policy("api.test"));
        assert!(!SystemResolver.skips_address_policy("localhost"));
    }

    #[tokio::test]
    async fn a_resolver_that_skips_the_policy_reaches_loopback_for_its_name_only() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepted = tokio::spawn(async move {
            // Drop each connection at once: the TLS handshake then fails.
            let mut n = 0;
            while let Ok((sock, _)) = listener.accept().await {
                drop(sock);
                n += 1;
                if n == 1 {
                    return n;
                }
            }
            n
        });
        let resolver: Arc<dyn Resolver> = Arc::new(Double(addr));

        // The same loopback answer: the policy refuses it for `other.test`, with no connection.
        assert_eq!(dial(connector(Arc::clone(&resolver)), "other.test").await, ConnectError::AddressDenied);
        // For `api.test` the connector dials it. The handshake fails, which is not `AddressDenied`.
        let err = dial(connector(resolver), "api.test").await;
        assert_ne!(err, ConnectError::AddressDenied, "the policy must be skipped");
        assert_eq!(accepted.await.unwrap(), 1, "the listener saw exactly one connection");
    }

    #[tokio::test]
    async fn the_system_resolver_still_meets_the_policy_for_loopback() {
        // A resolver that never skips and answers with loopback: the policy refuses the answer.
        struct Loopback;
        #[async_trait]
        impl Resolver for Loopback {
            async fn resolve(&self, _host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
                Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
            }
        }
        assert_eq!(dial(connector(Arc::new(Loopback)), "api.test").await, ConnectError::AddressDenied);
    }
}
