// SPDX-License-Identifier: Apache-2.0

//! Optional TLS on the gRPC listener of the usage reads (SMA-1158). The listener code is in
//! `paigasus_tls::listener`, which IAM and the agent host use too: TLS 1.3 only, ALPN `h2`, no
//! client certificate, and the certificate is read again every minute with no restart.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use paigasus_observability::names;
use paigasus_tls::listener::accept::{AcceptLimits, server_config, tls_incoming};
use paigasus_tls::listener::reload::{RELOAD_INTERVAL, ReloadingCertificate};
use paigasus_tls::listener::{GrpcTlsConfig, ListenerMetrics};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_stream::Stream;
use tonic::transport::server::{Connected, TcpConnectInfo, TcpIncoming, TlsConnectInfo};

/// The metric names of the listener.
pub struct GatewayGrpcTlsMetrics;

impl ListenerMetrics for GatewayGrpcTlsMetrics {
    const CERTIFICATE_EXPIRY: &'static str = names::GATEWAY_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS;
    const RELOAD_FAILURES: &'static str = names::GATEWAY_GRPC_TLS_RELOAD_FAILURES_TOTAL;
    const HANDSHAKE_FAILURES: &'static str = names::GATEWAY_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL;
}

/// The loaded certificate and the TLS settings of the listener.
pub struct UsageGrpcTls {
    config: Arc<ServerConfig>,
    cert: Arc<ReloadingCertificate<GatewayGrpcTlsMetrics>>,
    reload_interval: Duration,
}

impl UsageGrpcTls {
    /// Loads the certificate of `[grpc_tls]`. Call it after the metrics recorder is installed: it
    /// sets the expiry gauge and makes each counter series at zero.
    ///
    /// # Errors
    /// When a file cannot be read or used, or when the key does not match the certificate. The error
    /// names the configuration key and the class of the failure, never the path or the content.
    pub fn boot(cfg: GrpcTlsConfig) -> anyhow::Result<Self> {
        let cert_path = cfg.cert_path.clone();
        let cert = ReloadingCertificate::boot(cfg).map_err(|error| {
            let key = if error.path == cert_path { "cert_path" } else { "key_path" };
            anyhow::anyhow!("cannot use the certificate of grpc_tls: grpc_tls.{key}: {}", error.kind)
        })?;
        Ok(Self {
            config: server_config(cert.clone())?,
            cert,
            reload_interval: RELOAD_INTERVAL,
        })
    }

    /// Puts TLS on `incoming` and returns the finished connections. It spawns the accept driver and
    /// the certificate reload on `servers`. Both end only on `shutdown`; the driver also ends when
    /// the returned stream is dropped.
    pub(super) fn incoming(
        self,
        incoming: TcpIncoming,
        shutdown: &watch::Receiver<()>,
        servers: &mut JoinSet<anyhow::Result<()>>,
    ) -> impl Stream<Item = io::Result<impl AsyncRead + AsyncWrite + Connected<ConnectInfo = TlsConnectInfo<TcpConnectInfo>> + Unpin + Send + 'static>> + Send + 'static {
        let (connections, driver) = tls_incoming::<GatewayGrpcTlsMetrics>(incoming, self.config, AcceptLimits::default(), shutdown.clone());
        let reload = self.cert.run(self.reload_interval, shutdown.clone());
        servers.spawn(async move {
            driver.await;
            Ok(())
        });
        servers.spawn(async move {
            reload.await;
            Ok(())
        });
        connections
    }
}
