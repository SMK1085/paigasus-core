// SPDX-License-Identifier: Apache-2.0

//! The probe work of the gateway: claim the agents that are due for a health probe, and store what
//! the gateway observed (SMA-1047 spec 5.3 and 5.4). The registry owns the fence of each report.
//!
//! **The right** is `ReportAgentObservations` at Root, for the two calls. See [`AgentRoutes`].

use paigasus_agent_host_core::external_agent::{ClaimedProbe, CredentialReport, HealthReport};

use super::AgentRoutes;
use crate::application::agents::AdminError;
use crate::application::auth::{Caller, REPORT_AGENT_OBSERVATIONS_ACTION, authorize_root};

/// The most probes of one claim.
pub const MAX_CLAIM: u32 = 50;
/// The most entries of one report.
pub const MAX_REPORTS: usize = 100;

/// One entry of a report. `None` is an entry that the transport cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservationReport {
    Health(Option<HealthReport>),
    Credential(Option<CredentialReport>),
    /// An entry with no observation, or with one that this binary does not know.
    Unknown,
}

/// The result of one report. An entry that is late or not valid counts as ignored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportCounts {
    pub applied: u32,
    pub ignored: u32,
}

impl AgentRoutes {
    /// Claim at most `max` agents of all organizations whose health probe is due, and never more than
    /// [`MAX_CLAIM`].
    ///
    /// `health` is false when the caller names only other probe kinds. Then nothing is claimed.
    pub async fn claim_probes(&self, caller: &Caller, max: u32, health: bool) -> Result<Vec<ClaimedProbe>, AdminError> {
        authorize_root(self.iam.as_ref(), caller, REPORT_AGENT_OBSERVATIONS_ACTION).await?;
        let max = max.min(MAX_CLAIM);
        if !health || max == 0 {
            return Ok(Vec::new());
        }
        Ok(self.registry.claim_health_probes(max, self.timing).await?.probes)
    }

    /// The length of a claim in full seconds.
    #[must_use]
    pub fn claim_secs(&self) -> u32 {
        u32::try_from(self.timing.claim.as_secs()).unwrap_or(u32::MAX)
    }

    /// Store the entries in their order. Each entry is its own transaction. So after a store error,
    /// the entries before it stay stored.
    pub async fn report_observations(&self, caller: &Caller, reports: Vec<ObservationReport>) -> Result<ReportCounts, AdminError> {
        authorize_root(self.iam.as_ref(), caller, REPORT_AGENT_OBSERVATIONS_ACTION).await?;
        if reports.len() > MAX_REPORTS {
            return Err(AdminError::InvalidField("reports"));
        }
        let mut counts = ReportCounts::default();
        for report in &reports {
            let applied = match report {
                ObservationReport::Health(Some(report)) => self.registry.report_health(report).await?,
                ObservationReport::Credential(Some(report)) => self.registry.report_credential(report).await?,
                ObservationReport::Health(None) | ObservationReport::Credential(None) | ObservationReport::Unknown => false,
            };
            if applied {
                counts.applied += 1;
            } else {
                counts.ignored += 1;
            }
        }
        Ok(counts)
    }
}
