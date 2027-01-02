// SPDX-License-Identifier: Apache-2.0

//! The probes of the external agents: the probe work that the agent host gives, the results, and the port
//! to the agent host. The health probe is SMA-1047. The detection probe is SMA-1052.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_gateway_core::framework::Classification;
use uuid::Uuid;

use crate::domain::agent_routes::{AgentSourceError, CredentialResult};

/// What a probe looks for. Each kind has its own claims and its own worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    Health,
    /// Which framework does the agent use?
    Detection,
}

impl ProbeKind {
    /// The value of the metric label `kind`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Health => "health",
            Self::Detection => "detection",
        }
    }
}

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

/// The result of one health probe.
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
    /// The result of one detection probe. The agent host replaces its stored result with it, so it must
    /// come from all the signals of the agent.
    Framework {
        claim_id: String,
        found: Classification,
    },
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

/// The end of one probe, for the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeEnd {
    /// The value of the metric label `result`.
    pub result: &'static str,
    /// For a log line. It holds no text of the agent.
    pub code: &'static str,
    /// `None` gives no report.
    pub observation: Option<Observation>,
}

impl ProbeEnd {
    /// A fault of the gateway. It says nothing about the agent.
    pub const SKIPPED: Self = Self {
        result: "skipped",
        code: "gateway-not-ready",
        observation: None,
    };

    /// The end of the health probe of `work`.
    #[must_use]
    pub fn health(work: &ProbeWork, result: ProbeResult) -> Self {
        let (label, code, result) = match result {
            ProbeResult::Reachable => ("reachable", "reachable", Ok(())),
            ProbeResult::NotReachable(failure) => ("not_reachable", failure.code(), Err(failure)),
            ProbeResult::GatewayNotReady => return Self::SKIPPED,
        };
        Self {
            result: label,
            code,
            observation: Some(Observation::Health {
                claim_id: work.claim_id.clone(),
                result,
            }),
        }
    }
}

/// The probe of one kind.
#[async_trait]
pub trait AgentProber: Send + Sync {
    fn kind(&self) -> ProbeKind;
    /// The gateway can probe. While it is `false`, the worker makes no claim.
    fn ready(&self) -> bool;
    async fn probe(&self, work: &ProbeWork) -> ProbeEnd;
}

/// The end of one `GET` of the detection probe. It holds input of the agent, so it has no `Debug`.
pub enum Fetched {
    Answer {
        status: u16,
        /// Empty when the caller did not ask for it, when the status is not 2xx, or when the body is over
        /// its limit.
        body: Vec<u8>,
    },
    Failed(ProbeFailure),
    /// A fault of the gateway.
    GatewayNotReady,
}

/// The requests of the detection probe.
#[async_trait]
pub trait AgentFetcher: Send + Sync {
    /// As [`AgentProber::ready`].
    fn ready(&self) -> bool;
    /// One `GET` of `path` at the origin of the URL of the agent, with no credential. It follows no
    /// redirect. `read_body` is `false` when only the status counts.
    async fn fetch(&self, work: &ProbeWork, path: &'static str, read_body: bool) -> Fetched;
}

/// The probe work and the reports of the agent host.
#[async_trait]
pub trait AgentObservations: Send + Sync {
    /// Claim `max` probes of one kind at most.
    async fn claim(&self, kind: ProbeKind, max: u32) -> Result<ClaimedWork, AgentSourceError>;
    /// Send the entries in their order. The agent host applies them in this order.
    async fn report(&self, reports: &[ObservationReport]) -> Result<(), AgentSourceError>;
}
