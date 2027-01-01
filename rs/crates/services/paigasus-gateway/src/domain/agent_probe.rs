// SPDX-License-Identifier: Apache-2.0

//! The health probe of the external agents (SMA-1047): the result of one probe.

/// Why a probe did not reach an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The gateway does not permit the scheme or the address for the org, or the URL has user info.
    AddressRefused,
    Dns,
    Connect,
    Tls,
    Timeout,
    /// A 3xx answer on a health path. The gateway does not follow it.
    Redirect,
    /// Each other status on a health path that is not 2xx.
    HttpStatus(u16),
}

impl ProbeFailure {
    /// For a log line. It holds no address.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::AddressRefused => "address-refused",
            Self::Dns => "dns-failed",
            Self::Connect => "connect-failed",
            Self::Tls => "tls-failed",
            Self::Timeout => "timeout",
            Self::Redirect => "redirect",
            Self::HttpStatus(_) => "http-status",
        }
    }
}

/// The result of one probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Reachable,
    NotReachable(ProbeFailure),
    /// A fault of the gateway. It gives no report.
    GatewayNotReady,
}
