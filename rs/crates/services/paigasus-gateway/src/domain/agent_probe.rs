// SPDX-License-Identifier: Apache-2.0

//! The health probe of the external agents (SMA-1047): the probe work that the agent host gives, the
//! results, and the port to the agent host.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use uuid::Uuid;

use crate::domain::agent_routes::{AgentSourceError, CredentialResult};

/// Why a probe did not reach an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The gateway does not permit the scheme or the address for the org, or the URL has user info.
    AddressRefused,
    Dns,
    /// The connection failed, or it ended before a valid answer, also during the TLS handshake.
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

/// One claimed agent. Its `Debug` does not show the URL or the path.
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeWork {
    pub org: Uuid,
    pub agent_id: Uuid,
    pub url: String,
    pub health_path: Option<String>,
    /// The `route_generation` of the claim.
    pub generation: i64,
    /// Only the agent host reads this text. The report sends it back.
    pub claim_id: String,
}

impl fmt::Debug for ProbeWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProbeWork")
            .field("org", &self.org)
            .field("agent_id", &self.agent_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// The answer of one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedWork {
    /// The number of rows in the answer, with the rows that cannot be probed.
    pub returned: usize,
    pub work: Vec<ProbeWork>,
    /// The length of the claim.
    pub claim: Duration,
}

/// What the gateway observed about one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    Health {
        claim_id: String,
        result: Result<(), ProbeFailure>,
    },
    /// What a real call showed about the credential.
    Credential(CredentialResult),
}

/// One entry of a report to the agent host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationReport {
    pub org: Uuid,
    pub agent_id: Uuid,
    /// The `route_generation` of the probe or of the route.
    pub generation: i64,
    pub observation: Observation,
}

/// The health probe of one agent.
#[async_trait]
pub trait AgentProber: Send + Sync {
    /// The gateway can probe. While it is `false`, the worker makes no claim.
    fn ready(&self) -> bool;
    async fn probe(&self, work: &ProbeWork) -> ProbeResult;
}

/// The probe work and the reports of the agent host.
#[async_trait]
pub trait AgentObservations: Send + Sync {
    /// Claim `max` probes at most.
    async fn claim(&self, max: u32) -> Result<ClaimedWork, AgentSourceError>;
    /// Send the entries in their order. The agent host applies them in this order.
    async fn report(&self, reports: &[ObservationReport]) -> Result<(), AgentSourceError>;
}
