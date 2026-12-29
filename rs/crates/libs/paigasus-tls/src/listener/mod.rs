// SPDX-License-Identifier: Apache-2.0

//! TLS for the gRPC listener of a service (SMA-972, moved out of IAM by SMA-1064).
//!
//! The listener speaks TLS 1.3 only, with ALPN `h2` and no client certificate. It reads the
//! certificate again on a period, with no restart. A service gives its own metric names through
//! [`ListenerMetrics`] and binds its own socket.

pub mod accept;
pub mod load;
pub mod reload;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The `[grpc_tls]` section of a service. An unknown key, a missing key or an empty section is an
/// error. The service checks that both paths are absolute.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GrpcTlsConfig {
    /// PEM, the leaf first, then the intermediates. An absolute path (env
    /// `<PREFIX>_GRPC_TLS__CERT_PATH`).
    pub cert_path: PathBuf,
    /// PEM: PKCS#8, PKCS#1 or SEC1, not encrypted. An absolute path (env
    /// `<PREFIX>_GRPC_TLS__KEY_PATH`).
    pub key_path: PathBuf,
}

/// The metric names of one listener. Each service registers its own three families, so the type
/// holds the names and no value.
pub trait ListenerMetrics: 'static {
    /// A gauge: the `notAfter` of the leaf that new handshakes get, in Unix seconds.
    const CERTIFICATE_EXPIRY: &'static str;
    /// A counter: reload attempts that kept the old certificate.
    const RELOAD_FAILURES: &'static str;
    /// A counter: handshakes that did not complete, by `reason` (`failed`, `timeout`, `evicted`).
    const HANDSHAKE_FAILURES: &'static str;
}

#[cfg(test)]
mod test_metrics {
    pub(super) struct TestMetrics;

    impl super::ListenerMetrics for TestMetrics {
        const CERTIFICATE_EXPIRY: &'static str = "test_grpc_tls_certificate_expiry_timestamp_seconds";
        const RELOAD_FAILURES: &'static str = "test_grpc_tls_reload_failures_total";
        const HANDSHAKE_FAILURES: &'static str = "test_grpc_tls_handshake_failures_total";
    }
}
