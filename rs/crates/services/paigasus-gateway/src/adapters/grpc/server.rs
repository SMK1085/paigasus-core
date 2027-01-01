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

use super::connections::limit_connections;
use super::tls::UsageGrpcTls;
use super::usage::UsageGrpc;

/// Stops a call that the time limit of the service did not stop. It is above `CALL_LIMIT`, so the
/// service gives its typed answer first.
const CALL_BACKSTOP: Duration = Duration::from_millis(9_500);
/// The longest wait for the calls in flight at a shutdown. A client that stays connected must not
/// stop the drain of the usage records, which starts after the servers end.
const DRAIN: Duration = Duration::from_secs(9);
/// The headers of one call. An access token can be several kibibytes.
const MAX_HEADER_LIST: u32 = 64 * 1024;
/// A usage request holds some short texts only.
const MAX_REQUEST: usize = 64 * 1024;
const MAX_STREAMS_PER_CONNECTION: u32 = 100;
/// An HTTP/2 ping at this interval, and the end of a connection with no answer in
/// [`KEEPALIVE_TIMEOUT`].
const KEEPALIVE: Duration = Duration::from_secs(30);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);
/// The connections of the listener at one time. The only client is the gateway console, and one
/// process of it holds a few connections.
const MAX_CONNECTIONS: usize = 256;

/// Serves `service` on `listener`, with TLS when `tls` is there. The tasks go on `servers` and end
/// on `shutdown`.
pub fn spawn_usage_server(listener: TcpListener, tls: Option<UsageGrpcTls>, service: UsageGrpc, shutdown: &watch::Receiver<()>, servers: &mut JoinSet<anyhow::Result<()>>) {
    let router = Server::builder()
        .layer(paigasus_observability::CorrelationLayer)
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
    let limit = shutdown.clone();
    match tls {
        Some(tls) => {
            let connections = limit_connections(tls.incoming(incoming, shutdown, servers), MAX_CONNECTIONS);
            servers.spawn(bounded_drain(router.serve_with_incoming_shutdown(connections, stop), limit));
        }
        None => {
            let connections = limit_connections(incoming, MAX_CONNECTIONS);
            servers.spawn(bounded_drain(router.serve_with_incoming_shutdown(connections, stop), limit));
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
