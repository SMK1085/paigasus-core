// SPDX-License-Identifier: Apache-2.0

//! The limits of the connections of the usage listener (SMA-1158). Each connection holds a file of
//! the process, and the HTTP listener of the chat calls needs files too.
//!
//! - A connection over the limit of the listener, or over the limit of its peer address, is closed
//!   at once.
//! - A connection that sends no call ends after [`ListenerLimits::first_call`]. A client that sends
//!   nothing, that stops in the HTTP/2 preface, that only answers pings or that calls no method of
//!   the service is such a client.
//! - An accept error does not go to the server, because the loop of tonic asks again at once. After
//!   an error such as "no free file descriptor", the listener accepts nothing for
//!   [`ACCEPT_ERROR_PAUSE`].
//! - A connection with no call in flight ends after [`ListenerLimits::idle`].
//! - The server asks a client to close a connection at [`ListenerLimits::max_age`] (`GOAWAY`, the
//!   setting `max_connection_age` of the server). The calls in flight go on, and the client opens a
//!   new connection for the next call. A connection that is still open
//!   [`ListenerLimits::age_grace`] later is closed here.
//!
//! The peer address is the address of the connection. Behind a proxy, each client has one address,
//! and then the bound of a peer does not separate them.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};
use tokio_stream::{Stream, StreamExt};
use tonic::transport::server::{Connected, TcpConnectInfo, TlsConnectInfo};

use crate::application::usage_read::limits::CALL_LIMIT;

/// The time with no accept after an error such as "no free file descriptor". The next accept
/// fails in the same way, so a loop with no pause uses a whole CPU. The TLS listener of
/// `paigasus-tls` has the same pause.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(100);
/// The shortest time between two log lines about such an error.
const ACCEPT_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// The limits of the connections of the listener.
#[derive(Debug, Clone, Copy)]
pub struct ListenerLimits {
    /// The connections of the listener at one time.
    pub connections: usize,
    /// The connections of one peer address at one time. One process of the console holds one
    /// connection.
    pub per_peer: usize,
    /// The time for the first call of a connection.
    pub first_call: Duration,
    /// The longest time with no call in flight.
    pub idle: Duration,
    /// The age at which the server asks the client to close the connection.
    pub max_age: Duration,
    /// The time for the calls in flight after `max_age`. Then the connection ends, also with a
    /// call in flight.
    pub age_grace: Duration,
}

impl Default for ListenerLimits {
    fn default() -> Self {
        Self {
            connections: 256,
            per_peer: 64,
            first_call: Duration::from_secs(10),
            idle: Duration::from_secs(5 * 60),
            max_age: Duration::from_secs(10 * 60),
            age_grace: CALL_LIMIT.saturating_add(Duration::from_millis(1_500)),
        }
    }
}

/// What the listener knows about one connection. The server puts it into each request.
#[derive(Clone)]
pub struct ConnectionInfo {
    pub peer: Option<IpAddr>,
    calls: Arc<Mutex<Calls>>,
}

struct Calls {
    running: usize,
    any: bool,
    /// The accept of the connection, or the end of its last call.
    quiet_since: Instant,
}

impl ConnectionInfo {
    #[must_use]
    pub fn new(peer: Option<IpAddr>) -> Self {
        Self {
            peer,
            calls: Arc::new(Mutex::new(Calls {
                running: 0,
                any: false,
                quiet_since: Instant::now(),
            })),
        }
    }

    /// A call of the service is in flight until the drop of the answer. A request that reaches no
    /// method of the service is not a call.
    #[must_use]
    pub fn start_call(&self) -> RunningCall {
        let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        calls.running += 1;
        calls.any = true;
        RunningCall(Arc::clone(&self.calls))
    }

    /// When the connection ends, if no call starts. `None`: a call is in flight.
    fn deadline(&self, limits: &ListenerLimits) -> Option<Instant> {
        let calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        (calls.running == 0).then(|| calls.quiet_since + if calls.any { limits.idle } else { limits.first_call })
    }
}

/// One call in flight.
pub struct RunningCall(Arc<Mutex<Calls>>);

impl Drop for RunningCall {
    fn drop(&mut self) {
        let mut calls = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        calls.running -= 1;
        calls.quiet_since = Instant::now();
    }
}

/// The address of the other end of a connection.
pub trait PeerAddress {
    fn peer_ip(&self) -> Option<IpAddr>;
}

impl PeerAddress for TcpConnectInfo {
    fn peer_ip(&self) -> Option<IpAddr> {
        self.remote_addr().map(|addr| addr.ip())
    }
}

impl PeerAddress for TlsConnectInfo<TcpConnectInfo> {
    fn peer_ip(&self) -> Option<IpAddr> {
        self.get_ref().peer_ip()
    }
}

/// The connections of each peer address. No entry has the count zero.
type Peers = Arc<Mutex<HashMap<Option<IpAddr>, usize>>>;

struct PeerPlace {
    peers: Peers,
    peer: Option<IpAddr>,
}

impl PeerPlace {
    fn take(peers: &Peers, peer: Option<IpAddr>, limit: usize) -> Option<Self> {
        let mut all = peers.lock().unwrap_or_else(PoisonError::into_inner);
        if all.get(&peer).is_some_and(|count| *count >= limit) {
            return None;
        }
        *all.entry(peer).or_insert(0) += 1;
        Some(Self { peers: Arc::clone(peers), peer })
    }
}

impl Drop for PeerPlace {
    fn drop(&mut self) {
        let mut all = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = all.get_mut(&self.peer) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.peer);
            }
        }
    }
}

/// One connection, its places and its time limits. The drop gives the places back.
pub struct Limited<T> {
    inner: T,
    info: ConnectionInfo,
    limits: ListenerLimits,
    timer: Pin<Box<Sleep>>,
    /// The end of the connection for its age, also with a call in flight.
    end: Instant,
    ended: bool,
    _place: OwnedSemaphorePermit,
    _of_peer: PeerPlace,
}

impl<T> Limited<T> {
    fn new(inner: T, info: ConnectionInfo, limits: ListenerLimits, place: OwnedSemaphorePermit, of_peer: PeerPlace) -> Self {
        let now = Instant::now();
        let end = now + limits.max_age + limits.age_grace;
        Self {
            inner,
            info,
            limits,
            timer: Box::pin(tokio::time::sleep_until(end.min(now + limits.first_call))),
            end,
            ended: false,
            _place: place,
            _of_peer: of_peer,
        }
    }

    /// An error when the time of the connection is over. It also registers the task for the next
    /// look at the clock, so a silent connection ends too.
    fn check_time(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        while !self.ended && self.timer.as_mut().poll(cx).is_ready() {
            let now = Instant::now();
            match self.info.deadline(&self.limits) {
                _ if now >= self.end => self.ended = true,
                Some(deadline) if deadline <= now => self.ended = true,
                Some(deadline) => self.timer.as_mut().reset(self.end.min(deadline)),
                None => self.timer.as_mut().reset(self.end.min(now + self.limits.idle)),
            }
        }
        if self.ended {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the time of the connection is over"));
        }
        Ok(())
    }
}

/// The connections of `incoming`, with no error. An error that a client can cause for one
/// connection is dropped. Each other error pauses the accept.
fn without_accept_errors<T>(incoming: impl Stream<Item = io::Result<T>>) -> impl Stream<Item = T> {
    let mut logged: Option<Instant> = None;
    incoming
        .then(move |accepted| {
            let pause = accepted.as_ref().err().is_some_and(|error| !is_about_one_connection(error));
            if pause && logged.is_none_or(|at| at.elapsed() >= ACCEPT_ERROR_LOG_INTERVAL) {
                logged = Some(Instant::now());
                if let Err(error) = &accepted {
                    tracing::warn!(%error, "cannot accept a usage connection; the listener waits and tries again");
                }
            }
            async move {
                if pause {
                    tokio::time::sleep(ACCEPT_ERROR_PAUSE).await;
                }
                accepted.ok()
            }
        })
        .filter_map(|connection| connection)
}

/// True for an accept error that a client can cause and that says nothing about the next accept.
/// `paigasus-tls` and hyper use the same list.
fn is_about_one_connection(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset)
}

/// `incoming`, within `limits`. The result holds no error: its type is for the server only.
pub fn limit_connections<T>(incoming: impl Stream<Item = io::Result<T>>, limits: ListenerLimits) -> impl Stream<Item = io::Result<Limited<T>>>
where
    T: Connected,
    T::ConnectInfo: PeerAddress,
{
    let places = Arc::new(Semaphore::new(limits.connections));
    let peers = Peers::default();
    without_accept_errors(incoming).filter_map(move |inner| {
        let peer = inner.connect_info().peer_ip();
        // The drop of the connection closes it.
        let of_peer = PeerPlace::take(&peers, peer, limits.per_peer)?;
        let place = Arc::clone(&places).try_acquire_owned().ok()?;
        Some(Ok(Limited::new(inner, ConnectionInfo::new(peer), limits, place, of_peer)))
    })
}

impl<T> Connected for Limited<T> {
    type ConnectInfo = ConnectionInfo;

    fn connect_info(&self) -> Self::ConnectInfo {
        self.info.clone()
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Limited<T> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.check_time(cx)?;
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Limited<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.check_time(cx)?;
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_time(cx)?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bufs: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
        self.check_time(cx)?;
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use super::*;

    fn limits() -> ListenerLimits {
        ListenerLimits {
            first_call: Duration::from_secs(10),
            idle: Duration::from_secs(60),
            ..ListenerLimits::default()
        }
    }

    /// A limited connection over a pipe, and the other end of the pipe.
    fn connection() -> (Limited<DuplexStream>, DuplexStream) {
        let (inner, client) = tokio::io::duplex(1024);
        let limits = limits();
        let places = Arc::new(Semaphore::new(1));
        let place = places.try_acquire_owned().expect("a place");
        let of_peer = PeerPlace::take(&Peers::default(), None, 1).expect("a place");
        let limited = Limited::new(inner, ConnectionInfo::new(None), limits, place, of_peer);
        (limited, client)
    }

    /// The time from now until the connection ends. The client sends one byte every second: a
    /// ping or a part of a preface does not keep a connection open.
    async fn ends_after(connection: &mut Limited<DuplexStream>, client: &mut DuplexStream) -> Duration {
        let started = Instant::now();
        let mut byte = [0u8; 1];
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                read = connection.read(&mut byte) => {
                    if let Err(error) = read {
                        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                        return started.elapsed();
                    }
                }
                _ = tick.tick() => {
                    let _ = client.write_all(b"x").await;
                }
            }
            assert!(started.elapsed() < Duration::from_secs(3_600), "the connection did not end");
        }
    }

    /// A connection with no transport, for the stream of the listener.
    #[derive(Debug)]
    struct Accepted;

    impl Connected for Accepted {
        type ConnectInfo = TcpConnectInfo;

        fn connect_info(&self) -> Self::ConnectInfo {
            TcpConnectInfo { local_addr: None, remote_addr: None }
        }
    }

    /// `n` times "no free file descriptor", then one good connection. The counter says how many
    /// errors the listener took. The number is limited, so a loop with no pause fails the test
    /// and does not hang it.
    fn errors_then_a_connection(n: usize) -> (impl Stream<Item = io::Result<Accepted>>, Arc<AtomicUsize>) {
        let taken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&taken);
        let errors = (0..n).map(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::from_raw_os_error(24))
        });
        (tokio_stream::iter(errors).chain(tokio_stream::iter([Ok(Accepted)])).chain(tokio_stream::pending()), taken)
    }

    /// The next good connection, as the accept loop of tonic reads the stream: it goes on after an
    /// error at once.
    async fn next_good<T>(incoming: &mut (impl Stream<Item = io::Result<T>> + Unpin)) -> T {
        loop {
            match incoming.next().await.expect("an open stream") {
                Ok(connection) => return connection,
                Err(_) => tokio::task::yield_now().await,
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_accept_error_that_stays_does_not_use_a_cpu() {
        let (errors, taken) = errors_then_a_connection(1_000);
        let mut incoming = std::pin::pin!(limit_connections(errors, limits()));
        let waited = tokio::time::timeout(Duration::from_secs(1), next_good(&mut incoming)).await;
        assert!(waited.is_err(), "the errors go on for longer than one second");
        let taken = taken.load(Ordering::SeqCst);
        assert!((2..=11).contains(&taken), "{taken} polls in one second");
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_after_accept_errors_is_served() {
        let (errors, taken) = errors_then_a_connection(25);
        let mut incoming = std::pin::pin!(limit_connections(errors, limits()));
        let started = Instant::now();
        let _connection = next_good(&mut incoming).await;
        assert_eq!((taken.load(Ordering::SeqCst), started.elapsed()), (25, Duration::from_millis(2_500)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_with_no_call_ends_after_the_time_for_the_first_call() {
        let (mut connection, mut client) = connection();
        assert_eq!(ends_after(&mut connection, &mut client).await, Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_ends_after_the_idle_time_from_its_last_call() {
        let (mut connection, mut client) = connection();
        let info = connection.connect_info();
        let call = info.start_call();
        let ended = tokio::spawn(async move { (ends_after(&mut connection, &mut client).await, connection) });
        // A call in flight keeps the connection for longer than each limit.
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(!ended.is_finished());
        drop(call);
        let started = Instant::now();
        let _ = ended.await.unwrap();
        // The timer looks again at most one idle time later.
        assert!(started.elapsed() >= Duration::from_secs(60) && started.elapsed() <= Duration::from_secs(120), "{:?}", started.elapsed());
    }

    /// A call in flight keeps a connection until the grace time after the age limit ends, and
    /// not longer.
    #[tokio::test(start_paused = true)]
    async fn a_connection_ends_after_the_grace_time_also_with_a_call() {
        let (mut connection, mut client) = connection();
        let _call = connection.connect_info().start_call();
        let limits = limits();
        assert_eq!(ends_after(&mut connection, &mut client).await, limits.max_age + limits.age_grace);
    }

    /// A call that ends near the age end does not move the end of the connection: the idle time
    /// of that call is after it.
    #[tokio::test(start_paused = true)]
    async fn the_idle_time_of_a_late_call_does_not_pass_the_age_end() {
        let (mut connection, mut client) = connection();
        let call = connection.connect_info().start_call();
        let limits = limits();
        let end = limits.max_age + limits.age_grace;
        let ended = tokio::spawn(async move { ends_after(&mut connection, &mut client).await });
        tokio::time::sleep(limits.max_age).await;
        drop(call);
        assert_eq!(ended.await.unwrap(), end);
    }

    /// The default bounds of time.
    #[test]
    fn the_default_times_of_a_connection() {
        let limits = ListenerLimits::default();
        assert_eq!(
            (limits.first_call, limits.idle, limits.max_age, limits.age_grace),
            (Duration::from_secs(10), Duration::from_secs(300), Duration::from_secs(600), Duration::from_millis(15_500))
        );
    }
}
