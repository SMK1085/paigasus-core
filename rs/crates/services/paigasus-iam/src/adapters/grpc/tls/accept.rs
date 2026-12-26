// SPDX-License-Identifier: Apache-2.0

//! The TLS accept loop of the gRPC listener (SMA-972).
//!
//! A driver task takes each TCP connection, runs its handshake in a task of its own and gives the
//! finished connection to the gRPC server. So a slow client does not block the others.

use super::reload::ReloadingCertificate;
use anyhow::Context as _;
use paigasus_observability::names;
use rustls::ServerConfig;
use rustls::server::NoServerSessionStorage;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::{Stream, StreamExt as _};
use tonic::transport::server::TcpIncoming;

/// Why a TLS handshake did not complete: the `reason` label of
/// `iam_grpc_tls_handshake_failures_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HandshakeFailure {
    /// A TLS error.
    Failed,
    /// Not done in the handshake limit.
    Timeout,
    /// Closed to make room for a newer handshake.
    Evicted,
}

impl HandshakeFailure {
    pub(super) const ALL: [Self; 3] = [Self::Failed, Self::Timeout, Self::Evicted];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Evicted => "evicted",
        }
    }

    /// Adds `n` to the series of this reason. `0` makes the series.
    pub(super) fn count(self, n: u64) {
        metrics::counter!(names::IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, "reason" => self.as_str()).increment(n);
    }
}

/// The limits of the handshakes that are not finished.
#[derive(Debug, Clone, Copy)]
pub struct AcceptLimits {
    /// The time that one handshake can take.
    pub handshake_timeout: Duration,
    /// The number of handshakes that run at one time. At the limit, a new connection closes the
    /// oldest one.
    pub max_pending: usize,
}

impl Default for AcceptLimits {
    fn default() -> Self {
        Self {
            handshake_timeout: Duration::from_secs(5),
            max_pending: 512,
        }
    }
}

/// The TLS settings of the listener: TLS 1.3 only, ALPN `h2`, no client authentication.
///
/// Session resumption is off. A resumed session shows the client the certificate of the old
/// session, so the client would not check a renewal.
///
/// # Errors
/// When the provider cannot do TLS 1.3.
pub fn server_config(cert: Arc<ReloadingCertificate>) -> anyhow::Result<Arc<ServerConfig>> {
    let mut config = ServerConfig::builder_with_provider(paigasus_tls::provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("the TLS provider has no TLS 1.3")?
        .with_no_client_auth()
        .with_cert_resolver(cert);
    config.alpn_protocols = vec![b"h2".to_vec()];
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

/// Puts TLS on `incoming`. It returns the finished connections for the gRPC server, and the driver
/// that the caller must run.
///
/// The driver ends on `shutdown`, a dropped sender included, and then drops the handshakes that are
/// not finished. It also ends when the stream is dropped. An accept error goes to the stream, so
/// the server handles it as it does with no TLS.
pub fn tls_incoming(
    incoming: TcpIncoming,
    config: Arc<ServerConfig>,
    limits: AcceptLimits,
    shutdown: watch::Receiver<()>,
) -> (impl Stream<Item = io::Result<TlsStream<TcpStream>>> + Send + 'static, impl Future<Output = ()> + Send + 'static) {
    // Unbounded, so that the driver never waits for the server. The server takes each item at once.
    let (ready, stream) = mpsc::unbounded_channel();
    let driver = drive(incoming, TlsAcceptor::from(config), limits, shutdown, ready);
    (UnboundedReceiverStream::new(stream), driver)
}

type Accepted = io::Result<TlsStream<TcpStream>>;

/// The driver of [`tls_incoming`]. It takes any stream, so that a test can send an accept error.
async fn drive<I>(mut incoming: I, acceptor: TlsAcceptor, limits: AcceptLimits, mut shutdown: watch::Receiver<()>, ready: mpsc::UnboundedSender<Accepted>)
where
    I: Stream<Item = io::Result<TcpStream>> + Unpin,
{
    let mut pending: JoinSet<Result<TlsStream<TcpStream>, HandshakeFailure>> = JoinSet::new();
    // The handshakes that run and are not evicted, the oldest first. `pending` can hold more: an
    // aborted task stays in it until it is joined.
    let mut order: VecDeque<AbortHandle> = VecDeque::new();
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => return,
            () = ready.closed() => return,
            Some(ended) = pending.join_next_with_id() => {
                let id = match &ended {
                    Ok((id, _)) => *id,
                    Err(e) => e.id(),
                };
                order.retain(|handshake| handshake.id() != id);
                match ended {
                    // The send fails only when the server is gone. The next turn sees that.
                    Ok((_, Ok(stream))) => drop(ready.send(Ok(stream))),
                    Ok((_, Err(reason))) => reason.count(1),
                    // Counted here and not at the abort: a handshake can finish just before it.
                    Err(e) if e.is_cancelled() => HandshakeFailure::Evicted.count(1),
                    Err(_) => {
                        tracing::debug!("a gRPC TLS handshake task panicked");
                        HandshakeFailure::Failed.count(1);
                    }
                }
            }
            accepted = incoming.next() => match accepted {
                None => return,
                Some(Err(e)) => drop(ready.send(Err(e))),
                Some(Ok(tcp)) => {
                    if order.len() >= limits.max_pending
                        && let Some(oldest) = order.pop_front()
                    {
                        oldest.abort();
                    }
                    order.push_back(pending.spawn(handshake(acceptor.clone(), tcp, limits.handshake_timeout)));
                }
            },
        }
    }
}

async fn handshake(acceptor: TlsAcceptor, tcp: TcpStream, limit: Duration) -> Result<TlsStream<TcpStream>, HandshakeFailure> {
    let peer = tcp.peer_addr().ok();
    match tokio::time::timeout(limit, acceptor.accept(tcp)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(error)) => {
            tracing::debug!(?peer, %error, "a gRPC TLS handshake failed");
            Err(HandshakeFailure::Failed)
        }
        Err(_) => {
            tracing::debug!(?peer, "a gRPC TLS handshake took too long");
            Err(HandshakeFailure::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GrpcTlsConfig;
    use rcgen::{CertificateParams, KeyPair};

    fn acceptor() -> TlsAcceptor {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GrpcTlsConfig {
            cert_path: dir.path().join("tls.crt"),
            key_path: dir.path().join("tls.key"),
        };
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
        std::fs::write(&cfg.cert_path, cert.pem()).unwrap();
        std::fs::write(&cfg.key_path, key.serialize_pem()).unwrap();
        TlsAcceptor::from(server_config(ReloadingCertificate::boot(cfg).unwrap()).unwrap())
    }

    #[test]
    fn the_default_limits() {
        let limits = AcceptLimits::default();
        assert_eq!((limits.handshake_timeout, limits.max_pending), (Duration::from_secs(5), 512));
    }

    #[tokio::test]
    async fn an_accept_error_goes_to_the_server_and_does_not_end_the_driver() {
        let errors = [io::ErrorKind::ConnectionAborted, io::ErrorKind::Other];
        let incoming = tokio_stream::iter(errors.map(|kind| Err(kind.into()))).chain(tokio_stream::pending());
        let (_shutdown, rx) = watch::channel(());
        let (ready, mut server) = mpsc::unbounded_channel();
        let driver = tokio::spawn(drive(incoming, acceptor(), AcceptLimits::default(), rx, ready));
        for kind in errors {
            let item = tokio::time::timeout(Duration::from_secs(20), server.recv()).await.unwrap().unwrap();
            assert_eq!(item.err().map(|e| e.kind()), Some(kind));
        }
        assert!(!driver.is_finished());
    }
}
