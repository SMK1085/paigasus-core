// SPDX-License-Identifier: Apache-2.0

//! Optional TLS on the gRPC listener of the agent host (SMA-1064). The listener code is in
//! `paigasus_tls::listener`, which IAM uses too: TLS 1.3 only, ALPN `h2`, no client certificate, and
//! the certificate is read again every minute with no restart.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use paigasus_observability::names;
use paigasus_tls::listener::accept::{AcceptLimits, server_config, tls_incoming};
use paigasus_tls::listener::reload::{RELOAD_INTERVAL, ReloadingCertificate};
use paigasus_tls::listener::{GrpcTlsConfig, ListenerMetrics};
use rustls::ServerConfig;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_stream::Stream;
use tonic::transport::server::{Connected, TcpIncoming};

/// The metric names of the listener.
pub struct AgentGrpcTlsMetrics;

impl ListenerMetrics for AgentGrpcTlsMetrics {
    const CERTIFICATE_EXPIRY: &'static str = names::AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS;
    const RELOAD_FAILURES: &'static str = names::AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL;
    const HANDSHAKE_FAILURES: &'static str = names::AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL;
}

/// The loaded certificate and the TLS settings of the listener.
pub struct AgentGrpcTls {
    config: Arc<ServerConfig>,
    cert: Arc<ReloadingCertificate<AgentGrpcTlsMetrics>>,
    reload_interval: Duration,
}

impl AgentGrpcTls {
    /// Loads the certificate of `[grpc_tls]`. Call it after the metrics recorder is installed: it
    /// sets the expiry gauge and makes each counter series at zero.
    ///
    /// # Errors
    /// When a file cannot be read or used, or when the key does not match the certificate. The error
    /// names the file and never holds its content.
    pub fn boot(cfg: GrpcTlsConfig) -> anyhow::Result<Self> {
        let cert = ReloadingCertificate::boot(cfg).context("cannot use the certificate of grpc_tls")?;
        Ok(Self {
            config: server_config(cert.clone())?,
            cert,
            reload_interval: RELOAD_INTERVAL,
        })
    }

    /// Sets the time between two reads of the files. The binary uses [`RELOAD_INTERVAL`]; a test
    /// cannot wait for that.
    #[must_use]
    pub fn with_reload_interval(mut self, interval: Duration) -> Self {
        self.reload_interval = interval;
        self
    }

    /// Puts TLS on `listener` and returns the finished connections. It spawns the accept driver and
    /// the certificate reload on `servers`. Both end only on `shutdown`; the driver also ends when the
    /// returned stream is dropped.
    pub fn incoming(
        self,
        listener: TcpListener,
        shutdown: &watch::Receiver<()>,
        servers: &mut JoinSet<anyhow::Result<()>>,
    ) -> impl Stream<Item = io::Result<impl AsyncRead + AsyncWrite + Connected + Unpin + Send + 'static>> + Send + 'static {
        let incoming = TcpIncoming::from(listener).with_nodelay(Some(true));
        let (connections, driver) = tls_incoming::<AgentGrpcTlsMetrics>(incoming, self.config, AcceptLimits::default(), shutdown.clone());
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
