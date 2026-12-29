// SPDX-License-Identifier: Apache-2.0

//! The one rustls crypto provider of every Paigasus service (SMA-912, ADR-0029).
//!
//! `provider()` is exactly `aws_lc_rs::default_provider()`. Its key-exchange list starts with the
//! hybrid post-quantum group `X25519MLKEM768`. `describe()` reports the backend and the groups for
//! the boot log line of each service.
//!
//! The feature `listener` adds [`listener`]: the TLS of the gRPC listener of IAM and of the agent
//! host (SMA-1064).

#[cfg(feature = "listener")]
pub mod listener;

use std::fmt;
use std::sync::Arc;

use rustls::NamedGroup;
use rustls::crypto::CryptoProvider;

/// The rustls provider to give to `ServerConfig` and `ClientConfig` builders.
pub fn provider() -> Arc<CryptoProvider> {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    Arc::new(provider)
}

/// The backend name and the key-exchange groups of `provider()`, in preference order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsProviderInfo {
    backend: &'static str,
    kx_groups: Vec<NamedGroup>,
}

impl TlsProviderInfo {
    /// The name of the crypto backend.
    pub fn backend(&self) -> &'static str {
        self.backend
    }

    /// The key-exchange groups, most preferred first.
    pub fn kx_groups(&self) -> &[NamedGroup] {
        &self.kx_groups
    }
}

impl fmt::Display for TlsProviderInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (kx: ", self.backend)?;
        for (i, group) in self.kx_groups.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{group:?}")?;
        }
        f.write_str(")")
    }
}

/// Describe `provider()` for a log line.
pub fn describe() -> TlsProviderInfo {
    TlsProviderInfo {
        backend: "aws-lc-rs",
        kx_groups: provider().kx_groups.iter().map(|g| g.name()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_is_the_aws_lc_rs_default() {
        let want = rustls::crypto::aws_lc_rs::default_provider();
        let got = provider();
        let suites = |p: &CryptoProvider| p.cipher_suites.iter().map(|s| s.suite()).collect::<Vec<_>>();
        let groups = |p: &CryptoProvider| p.kx_groups.iter().map(|g| g.name()).collect::<Vec<_>>();
        assert_eq!(suites(&got), suites(&want));
        assert_eq!(groups(&got), groups(&want));
    }

    #[test]
    fn describe_names_the_backend_and_the_groups_in_order() {
        let info = describe();
        assert_eq!(info.backend(), "aws-lc-rs");
        assert_eq!(info.kx_groups(), provider().kx_groups.iter().map(|g| g.name()).collect::<Vec<_>>().as_slice());
        assert!(info.to_string().starts_with("aws-lc-rs (kx: X25519MLKEM768, "), "{info}");
    }
}
