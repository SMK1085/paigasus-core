// SPDX-License-Identifier: Apache-2.0

//! The tonic server of the usage reads (SMA-1158) and its limits.

use std::future::Future;
use std::time::Duration;

use paigasus_proto::paigasus::gateway::v1::usage_service_server::UsageServiceServer;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;

use super::connections::{ListenerLimits, limit_connections};
use super::tls::UsageGrpcTls;
use super::usage::UsageGrpc;
use crate::application::usage_read::limits::CALL_LIMIT;

/// Stops a call that the time limits of the service did not stop. It is above `CALL_LIMIT`, so the
/// service gives its typed answer first.
const CALL_BACKSTOP: Duration = CALL_LIMIT.saturating_add(Duration::from_millis(500));
/// The longest wait for the calls in flight at a shutdown. A client that stays connected must not
/// stop the drain of the usage records, which starts after the servers end. With the drains after
/// it, the shutdown stays below the 30 seconds that Kubernetes gives a Pod.
const DRAIN: Duration = CALL_LIMIT;
/// The headers of one call. An access token can be several kibibytes.
const MAX_HEADER_LIST: u32 = 64 * 1024;
/// A usage request holds some short texts only.
const MAX_REQUEST: usize = 64 * 1024;
/// The calls in flight of one connection. The replica admits 32 reads at one time.
const MAX_STREAMS_PER_CONNECTION: u32 = 32;
/// An HTTP/2 ping at this interval, and the end of a connection with no answer in
/// [`KEEPALIVE_TIMEOUT`].
const KEEPALIVE: Duration = Duration::from_secs(30);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);
/// Serves `service` on `listener`, with TLS when `tls` is there. The tasks go on `servers` and end
/// on `shutdown`.
pub fn spawn_usage_server(listener: TcpListener, tls: Option<UsageGrpcTls>, service: UsageGrpc, shutdown: &watch::Receiver<()>, servers: &mut JoinSet<anyhow::Result<()>>) {
    spawn_with_limits(listener, tls, service, ListenerLimits::default(), shutdown, servers);
}

fn spawn_with_limits(listener: TcpListener, tls: Option<UsageGrpcTls>, service: UsageGrpc, limits: ListenerLimits, shutdown: &watch::Receiver<()>, servers: &mut JoinSet<anyhow::Result<()>>) {
    let router = Server::builder()
        .layer(paigasus_observability::CorrelationLayer)
        // The `GOAWAY` of the age limit. Do not set `max_connection_age_grace` of tonic: with it,
        // tonic 0.14 sends no `GOAWAY`, and it drops the connection after the age and the grace
        // time. The cut after the grace time is in `connections`.
        .max_connection_age(limits.max_age)
        .timeout(CALL_BACKSTOP)
        .http2_max_header_list_size(MAX_HEADER_LIST)
        .max_concurrent_streams(MAX_STREAMS_PER_CONNECTION)
        .http2_keepalive_interval(Some(KEEPALIVE))
        .http2_keepalive_timeout(Some(KEEPALIVE_TIMEOUT))
        .add_service(UsageServiceServer::new(service).max_decoding_message_size(MAX_REQUEST));
    let incoming = TcpIncoming::from(listener).with_nodelay(Some(true));
    let mut signal = shutdown.clone();
    let stop = async move {
        let _ = signal.changed().await;
    };
    let drained = shutdown.clone();
    match tls {
        Some(tls) => {
            let connections = limit_connections(tls.incoming(incoming, shutdown, servers), limits);
            servers.spawn(bounded_drain(router.serve_with_incoming_shutdown(connections, stop), drained));
        }
        None => {
            let connections = limit_connections(incoming, limits);
            servers.spawn(bounded_drain(router.serve_with_incoming_shutdown(connections, stop), drained));
        }
    }
}

/// `serve`, but at most [`DRAIN`] after the shutdown signal.
async fn bounded_drain(serve: impl Future<Output = Result<(), tonic::transport::Error>>, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
    let deadline = async {
        let _ = shutdown.changed().await;
        tokio::time::sleep(DRAIN).await;
    };
    tokio::select! {
        served = serve => served.map_err(anyhow::Error::from),
        () = deadline => {
            tracing::warn!("shutdown: usage reads still ran after the drain limit of the gRPC listener");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use paigasus_proto::paigasus::gateway::v1::usage_service_client::UsageServiceClient;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::time::Instant;
    use tonic::transport::{Channel, Endpoint};

    use super::*;
    use crate::adapters::grpc::usage::tests::{report_request, request, service_for_listener};

    struct Listener {
        addr: SocketAddr,
        _stop: watch::Sender<()>,
        _servers: JoinSet<anyhow::Result<()>>,
    }

    /// A plaintext listener with a service that answers each read after `read_time`.
    async fn listen(limits: ListenerLimits, read_time: Duration) -> Listener {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("an address");
        let (stop, stopped) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_with_limits(listener, None, service_for_listener(read_time), limits, &stopped, &mut servers);
        Listener { addr, _stop: stop, _servers: servers }
    }

    async fn client(addr: SocketAddr) -> UsageServiceClient<Channel> {
        let channel = Endpoint::from_shared(format!("http://{addr}")).expect("an endpoint").connect().await.expect("connect");
        UsageServiceClient::new(channel)
    }

    /// `true`: the server closed the connection within `within`.
    async fn closed(stream: &mut TcpStream, within: Duration) -> bool {
        let mut buffer = [0u8; 1024];
        tokio::time::timeout(within, async { while matches!(stream.read(&mut buffer).await, Ok(n) if n > 0) {} }).await.is_ok()
    }

    /// `true`: the server keeps the new connection. It sends its HTTP/2 settings first.
    async fn kept(stream: &mut TcpStream) -> bool {
        let mut first = [0u8; 9];
        matches!(tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut first)).await, Ok(Ok(_)))
    }

    /// A client with no credential holds each place, with no byte. It loses them.
    #[tokio::test]
    async fn silent_connections_lose_their_places_and_a_new_call_works() {
        let limits = ListenerLimits {
            per_peer: 1_000,
            first_call: Duration::from_secs(2),
            ..ListenerLimits::default()
        };
        let listener = listen(limits, Duration::ZERO).await;
        let mut held = Vec::new();
        for n in 0..256 {
            let mut stream = TcpStream::connect(listener.addr).await.expect("connect");
            assert!(kept(&mut stream).await, "connection {n}");
            held.push(stream);
        }
        let mut over = TcpStream::connect(listener.addr).await.expect("connect");
        assert!(!kept(&mut over).await, "a connection above the limit");
        for stream in &mut held {
            assert!(closed(stream, Duration::from_secs(10)).await);
        }
        client(listener.addr).await.get_usage_report(request(report_request())).await.expect("a read");
    }

    #[tokio::test]
    async fn one_peer_has_a_limit_below_the_limit_of_the_listener() {
        let limits = ListenerLimits {
            per_peer: 2,
            ..ListenerLimits::default()
        };
        let listener = listen(limits, Duration::ZERO).await;
        let mut held = Vec::new();
        for _ in 0..2 {
            let mut stream = TcpStream::connect(listener.addr).await.expect("connect");
            assert!(kept(&mut stream).await);
            held.push(stream);
        }
        let mut over = TcpStream::connect(listener.addr).await.expect("connect");
        assert!(!kept(&mut over).await, "a third connection of one peer");
        assert_eq!(ListenerLimits::default().per_peer, 64);
        assert_eq!(ListenerLimits::default().connections, 256);
    }

    /// The HTTP/2 preface and pings are no call.
    #[tokio::test]
    async fn a_connection_that_only_pings_is_closed() {
        let limits = ListenerLimits {
            first_call: Duration::from_secs(1),
            ..ListenerLimits::default()
        };
        let listener = listen(limits, Duration::ZERO).await;
        let stream = TcpStream::connect(listener.addr).await.expect("connect");
        let (mut from_server, mut to_server) = stream.into_split();
        // The preface and an empty SETTINGS frame.
        to_server.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0").await.expect("the preface");
        let pings = tokio::spawn(async move {
            let ping = [0, 0, 8, 6, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            while to_server.write_all(&ping).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        let started = Instant::now();
        let mut buffer = [0u8; 1024];
        let ended = tokio::time::timeout(Duration::from_secs(10), async { while matches!(from_server.read(&mut buffer).await, Ok(n) if n > 0) {} }).await;
        assert!(ended.is_ok(), "the connection stayed open");
        assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
        pings.abort();
    }

    const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0";

    /// Reads frames until a `GOAWAY`. `false`: the server ended the connection with none.
    async fn reads_a_goaway(stream: &mut TcpStream) -> bool {
        loop {
            let mut header = [0u8; 9];
            if stream.read_exact(&mut header).await.is_err() {
                return false;
            }
            let length = u32::from_be_bytes([0, header[0], header[1], header[2]]);
            let mut payload = vec![0u8; length as usize];
            if stream.read_exact(&mut payload).await.is_err() {
                return false;
            }
            if header[3] == 7 {
                return true;
            }
        }
    }

    /// At the age limit the server asks the client to close the connection. A client that does not
    /// do it is cut when the grace time is over, and not before.
    #[tokio::test]
    async fn the_age_limit_sends_a_goaway_and_cuts_after_the_grace_time() {
        let limits = ListenerLimits {
            max_age: Duration::from_secs(1),
            age_grace: Duration::from_secs(3),
            ..ListenerLimits::default()
        };
        let listener = listen(limits, Duration::ZERO).await;
        let started = Instant::now();
        let mut stream = TcpStream::connect(listener.addr).await.expect("connect");
        stream.write_all(PREFACE).await.expect("the preface");
        assert!(tokio::time::timeout(Duration::from_secs(3), reads_a_goaway(&mut stream)).await.expect("a GOAWAY in time"), "no GOAWAY");
        assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
        assert!(closed(&mut stream, Duration::from_secs(8)).await, "the connection stayed open");
        assert!(started.elapsed() >= Duration::from_millis(3_900), "{:?}", started.elapsed());
    }

    /// A proxy that counts the connections of the client.
    async fn counting_proxy(to: SocketAddr) -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("an address");
        let count = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&count);
        tokio::spawn(async move {
            while let Ok((mut from, _)) = listener.accept().await {
                accepted.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut server = TcpStream::connect(to).await.expect("connect");
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut server).await;
                });
            }
        });
        (addr, count)
    }

    /// A read that is in flight at the age limit ends well. A read that starts after the limit
    /// uses a new connection, also while the first one still runs, so no cut reaches it.
    #[tokio::test]
    async fn a_read_after_the_age_limit_uses_a_new_connection_and_is_not_cut() {
        let limits = ListenerLimits {
            max_age: Duration::from_secs(1),
            age_grace: Duration::from_secs(2),
            ..ListenerLimits::default()
        };
        let listener = listen(limits, Duration::from_millis(1_800)).await;
        let (proxy, connections) = counting_proxy(listener.addr).await;
        let mut first = client(proxy).await;
        let mut second = first.clone();
        let in_flight = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            first.get_usage_report(request(report_request())).await
        });
        // On the first connection this read would end after the cut at 3 s.
        tokio::time::sleep(Duration::from_millis(1_600)).await;
        // The client of tonic gives up a call that it did not send, while the first connection
        // still drains: `CANCELLED`. The next call opens the new connection. The client of the
        // console (connect-node) opens it for the first call.
        if let Err(status) = second.get_usage_report(request(report_request())).await {
            assert_eq!(status.code(), tonic::Code::Cancelled, "{status:?}");
            second.get_usage_report(request(report_request())).await.expect("a read after the age limit");
        }
        in_flight.await.expect("the task").expect("the read in flight at the age limit");
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    /// The server states its bounds of streams and of header bytes in its first frame.
    #[tokio::test]
    async fn the_server_states_its_bounds_of_streams_and_headers() {
        let listener = listen(ListenerLimits::default(), Duration::ZERO).await;
        let mut stream = TcpStream::connect(listener.addr).await.expect("connect");
        stream.write_all(PREFACE).await.expect("the preface");
        let mut header = [0u8; 9];
        stream.read_exact(&mut header).await.expect("a frame");
        assert_eq!(header[3], 4, "the first frame is SETTINGS");
        let mut payload = vec![0u8; u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize];
        stream.read_exact(&mut payload).await.expect("the settings");
        let setting = |id: u16| {
            payload
                .as_chunks::<6>()
                .0
                .iter()
                .find(|entry| u16::from_be_bytes([entry[0], entry[1]]) == id)
                .map(|entry| u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]]))
        };
        // SETTINGS_MAX_CONCURRENT_STREAMS and SETTINGS_MAX_HEADER_LIST_SIZE.
        assert_eq!((setting(3), setting(6)), (Some(32), Some(64 * 1024)));
    }

    #[tokio::test]
    async fn a_request_above_64_kib_is_refused() {
        let listener = listen(ListenerLimits::default(), Duration::ZERO).await;
        let mut message = report_request();
        message.filter.get_or_insert_default().model_name = "m".repeat(64 * 1024);
        let status = client(listener.addr).await.get_usage_report(request(message)).await.unwrap_err();
        assert_eq!(status.code(), tonic::Code::OutOfRange, "{status:?}");
    }

    /// A call that outlives the grace time is cut. The grace time of the listener is above the time
    /// limit of a call.
    #[test]
    fn the_grace_time_is_above_the_time_of_a_call() {
        assert!(ListenerLimits::default().age_grace > CALL_BACKSTOP);
        assert!(CALL_BACKSTOP > CALL_LIMIT);
    }
}
