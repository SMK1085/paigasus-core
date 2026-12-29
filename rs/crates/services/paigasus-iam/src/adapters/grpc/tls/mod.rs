// SPDX-License-Identifier: Apache-2.0

//! TLS for the IAM gRPC listener (SMA-972). The code is in `paigasus_tls::listener` (SMA-1064), which
//! the agent host uses too. This module gives it the metric names of IAM.

use paigasus_observability::names;
use paigasus_tls::listener::ListenerMetrics;

/// The metric names of the IAM gRPC listener.
pub struct IamGrpcTlsMetrics;

impl ListenerMetrics for IamGrpcTlsMetrics {
    const CERTIFICATE_EXPIRY: &'static str = names::IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS;
    const RELOAD_FAILURES: &'static str = names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL;
    const HANDSHAKE_FAILURES: &'static str = names::IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL;
}

pub mod accept {
    pub use paigasus_tls::listener::accept::{AcceptLimits, server_config};

    use rustls::ServerConfig;
    use std::io;
    use std::sync::Arc;
    use tokio::net::TcpStream;
    use tokio::sync::watch;
    use tokio_rustls::server::TlsStream;
    use tokio_stream::Stream;
    use tonic::transport::server::TcpIncoming;

    /// [`paigasus_tls::listener::accept::tls_incoming`] with the metric names of IAM.
    pub fn tls_incoming(
        incoming: TcpIncoming,
        config: Arc<ServerConfig>,
        limits: AcceptLimits,
        shutdown: watch::Receiver<()>,
    ) -> (impl Stream<Item = io::Result<TlsStream<TcpStream>>> + Send + 'static, impl Future<Output = ()> + Send + 'static) {
        paigasus_tls::listener::accept::tls_incoming::<super::IamGrpcTlsMetrics>(incoming, config, limits, shutdown)
    }
}

pub mod reload {
    pub use paigasus_tls::listener::reload::RELOAD_INTERVAL;

    /// The certificate that new handshakes of the IAM gRPC listener get.
    pub type ReloadingCertificate = paigasus_tls::listener::reload::ReloadingCertificate<super::IamGrpcTlsMetrics>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The alerts and the dashboards of IAM read these names. The move to the library must not change them.
    #[test]
    fn the_metric_names_of_iam_stay_the_same() {
        assert_eq!(IamGrpcTlsMetrics::CERTIFICATE_EXPIRY, "iam_grpc_tls_certificate_expiry_timestamp_seconds");
        assert_eq!(IamGrpcTlsMetrics::RELOAD_FAILURES, "iam_grpc_tls_reload_failures_total");
        assert_eq!(IamGrpcTlsMetrics::HANDSHAKE_FAILURES, "iam_grpc_tls_handshake_failures_total");
    }
}
