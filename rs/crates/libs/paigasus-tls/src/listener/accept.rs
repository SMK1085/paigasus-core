// SPDX-License-Identifier: Apache-2.0

//! The TLS accept loop of a gRPC listener (SMA-972).
//!
//! A driver task takes each TCP connection, runs its handshake in a task of its own and gives the
//! finished connection to the gRPC server. So a slow client does not block the others.

use super::ListenerMetrics;
use super::reload::ReloadingCertificate;
use anyhow::Context as _;
use rustls::ServerConfig;
use rustls::server::NoServerSessionStorage;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::{Stream, StreamExt as _};
use tonic::transport::server::TcpIncoming;

/// Why a TLS handshake did not complete: the `reason` label of
/// [`ListenerMetrics::HANDSHAKE_FAILURES`].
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
    pub(super) fn count<M: ListenerMetrics>(self, n: u64) {
        metrics::counter!(M::HANDSHAKE_FAILURES, "reason" => self.as_str()).increment(n);
    }
}

/// The time with no accept after an error such as "no free file descriptor". The next accept fails in
/// the same way, so a loop with no pause uses a whole CPU.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(100);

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
pub fn server_config<M: ListenerMetrics>(cert: Arc<ReloadingCertificate<M>>) -> anyhow::Result<Arc<ServerConfig>> {
    let mut config = ServerConfig::builder_with_provider(crate::provider())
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
/// not finished. It also ends when the stream is dropped. An accept error does not go to the stream,
/// so the stream never holds an `Err`: tonic only wants the type. `M` names the metrics.
pub fn tls_incoming<M: ListenerMetrics>(
    incoming: TcpIncoming,
    config: Arc<ServerConfig>,
    limits: AcceptLimits,
    shutdown: watch::Receiver<()>,
) -> (impl Stream<Item = io::Result<TlsStream<TcpStream>>> + Send + 'static, impl Future<Output = ()> + Send + 'static) {
    // Unbounded, so that the driver never waits for the server. The server takes each item at once.
    let (ready, stream) = mpsc::unbounded_channel();
    let driver = drive::<M, _>(incoming, TlsAcceptor::from(config), limits, shutdown, ready);
    (UnboundedReceiverStream::new(stream).map(Ok), driver)
}

/// The driver of [`tls_incoming`]. It takes any stream, so that a test can give it an accept error.
async fn drive<M, I>(mut incoming: I, acceptor: TlsAcceptor, limits: AcceptLimits, mut shutdown: watch::Receiver<()>, ready: mpsc::UnboundedSender<TlsStream<TcpStream>>)
where
    M: ListenerMetrics,
    I: Stream<Item = io::Result<TcpStream>> + Unpin,
{
    let mut pending: JoinSet<Result<TlsStream<TcpStream>, HandshakeFailure>> = JoinSet::new();
    // The handshakes that run and are not evicted, the oldest first. `pending` can hold more: an
    // aborted task stays in it until it is joined.
    let mut order: VecDeque<AbortHandle> = VecDeque::new();
    let mut paused = false;
    let mut pause = std::pin::pin!(tokio::time::sleep(Duration::ZERO));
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
                    Ok((_, Ok(stream))) => drop(ready.send(stream)),
                    Ok((_, Err(reason))) => reason.count::<M>(1),
                    // Counted here and not at the abort: a handshake can finish just before it.
                    Err(e) if e.is_cancelled() => HandshakeFailure::Evicted.count::<M>(1),
                    Err(_) => {
                        tracing::debug!("a gRPC TLS handshake task panicked");
                        HandshakeFailure::Failed.count::<M>(1);
                    }
                }
            }
            () = &mut pause, if paused => paused = false,
            accepted = incoming.next(), if !paused => match accepted {
                None => return,
                Some(Err(error)) => {
                    tracing::debug!(%error, "cannot accept a gRPC connection");
                    if !is_about_one_connection(&error) {
                        paused = true;
                        pause.as_mut().reset(Instant::now() + ACCEPT_ERROR_PAUSE);
                    }
                }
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

/// True for an accept error that a client can cause and that says nothing about the next accept.
/// hyper uses the same list.
fn is_about_one_connection(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset)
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
    use crate::listener::GrpcTlsConfig;
    use crate::listener::test_metrics::TestMetrics;
    use rcgen::{CertificateParams, KeyPair};
    use rustls::pki_types::{CertificateDer, ServerName};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsConnector;

    /// An acceptor and the certificate that it serves.
    fn acceptor() -> (TlsAcceptor, CertificateDer<'static>) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GrpcTlsConfig {
            cert_path: dir.path().join("tls.crt"),
            key_path: dir.path().join("tls.key"),
        };
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
        std::fs::write(&cfg.cert_path, cert.pem()).unwrap();
        std::fs::write(&cfg.key_path, key.serialize_pem()).unwrap();
        let config = server_config(ReloadingCertificate::<TestMetrics>::boot(cfg).unwrap()).unwrap();
        (TlsAcceptor::from(config), cert.der().clone())
    }

    fn no_free_file() -> io::Error {
        io::Error::from_raw_os_error(libc::EMFILE)
    }

    /// `n` accept errors and then no connection. The counter says how many the driver took. The
    /// number is limited, so a driver with no pause fails a test and does not hang it.
    fn errors(n: usize, error: fn(usize) -> io::Error) -> (impl Stream<Item = io::Result<TcpStream>> + Unpin + Send + 'static, Arc<AtomicUsize>) {
        let taken = Arc::new(AtomicUsize::new(0));
        let count = taken.clone();
        let errors = (0..n).map(move |i| {
            count.fetch_add(1, Ordering::SeqCst);
            Err(error(i))
        });
        (tokio_stream::iter(errors).chain(tokio_stream::pending()), taken)
    }

    /// Lets the driver run until it took `n` errors. It never sleeps, so paused time stands still.
    async fn wait_until_taken(taken: &AtomicUsize, n: usize) {
        for _ in 0..10_000 {
            if taken.load(Ordering::SeqCst) >= n {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the driver took {} errors, not {n}", taken.load(Ordering::SeqCst));
    }

    #[test]
    fn the_default_limits() {
        let limits = AcceptLimits::default();
        assert_eq!((limits.handshake_timeout, limits.max_pending), (Duration::from_secs(5), 512));
    }

    #[tokio::test(start_paused = true)]
    async fn accept_errors_that_repeat_do_not_spin_and_do_not_reach_the_server() {
        let (incoming, taken) = errors(1000, |_| no_free_file());
        let (_shutdown, rx) = watch::channel(());
        let (ready, mut server) = mpsc::unbounded_channel();
        let driver = drive::<TestMetrics, _>(incoming, acceptor().0, AcceptLimits::default(), rx, ready);
        assert!(tokio::time::timeout(Duration::from_millis(950), driver).await.is_err(), "the driver must go on");
        // One at the start and one after each pause of 100 ms.
        assert_eq!(taken.load(Ordering::SeqCst), 10);
        assert!(server.recv().await.is_none(), "an accept error must not reach the server");
    }

    #[tokio::test]
    async fn a_good_connection_after_accept_errors_is_served() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (tcp, _) = listener.accept().await.unwrap();
        let incoming = tokio_stream::iter([Err(no_free_file()), Err(no_free_file()), Ok(tcp)]).chain(tokio_stream::pending());
        let (acceptor, cert) = acceptor();
        let (_shutdown, rx) = watch::channel(());
        let (ready, mut server) = mpsc::unbounded_channel();
        let _driver = tokio::spawn(drive::<TestMetrics, _>(incoming, acceptor, AcceptLimits::default(), rx, ready));

        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let config = rustls::ClientConfig::builder_with_provider(crate::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connect = TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("localhost").unwrap(), client);
        tokio::time::timeout(Duration::from_secs(20), async {
            connect.await.unwrap();
            server.recv().await.expect("the server must get the connection");
        })
        .await
        .expect("the connection must be served");
    }

    #[tokio::test(start_paused = true)]
    async fn a_shutdown_in_a_pause_ends_the_driver_at_once() {
        let (incoming, taken) = errors(1000, |_| no_free_file());
        let (shutdown, rx) = watch::channel(());
        let (ready, _server) = mpsc::unbounded_channel();
        let driver = tokio::spawn(drive::<TestMetrics, _>(incoming, acceptor().0, AcceptLimits::default(), rx, ready));
        wait_until_taken(&taken, 1).await;

        let start = Instant::now();
        shutdown.send(()).unwrap();
        driver.await.unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(taken.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn errors_of_one_connection_cause_no_pause() {
        const KINDS: [io::ErrorKind; 3] = [io::ErrorKind::ConnectionAborted, io::ErrorKind::ConnectionReset, io::ErrorKind::ConnectionRefused];
        let (incoming, taken) = errors(300, |i| KINDS[i % KINDS.len()].into());
        let (_shutdown, rx) = watch::channel(());
        let (ready, mut server) = mpsc::unbounded_channel();
        let start = Instant::now();
        let driver = tokio::spawn(drive::<TestMetrics, _>(incoming, acceptor().0, AcceptLimits::default(), rx, ready));
        wait_until_taken(&taken, 300).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(!driver.is_finished());
        assert!(server.try_recv().is_err(), "an accept error must not reach the server");
    }
}
