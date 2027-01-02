// SPDX-License-Identifier: Apache-2.0

//! The probe work of the gateway: claim the agents that are due for a health probe, and store what
//! the gateway observed (SMA-1047 spec 5.3 and 5.4). The registry owns the fence of each report.
//!
//! **The right** is `ReportAgentObservations` at Root, for the two calls. See [`AgentRoutes`].

use paigasus_agent_host_core::external_agent::{ClaimedProbe, CredentialReport, HealthReport};
use paigasus_agent_host_core::framework::FrameworkReport;
use paigasus_observability::names;

use super::{AgentRoutes, rules};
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
    Framework(Option<FrameworkReport>),
    /// An entry with no observation, or with one that this binary does not know.
    Unknown,
}

/// The value of the label `kind` for a health report.
const HEALTH: &str = "health";
/// The value of the label `kind` for a credential report.
const CREDENTIAL: &str = "credential";
/// The value of the label `kind` for a framework report.
const FRAMEWORK: &str = "framework";
/// The values of the label `kind` of the report counter.
const KINDS: [&str; 3] = [HEALTH, CREDENTIAL, FRAMEWORK];

/// Make each series of the report counter at 0, so that `increase()` sees the first entry.
pub fn prime_agent_observation_metrics() {
    for kind in KINDS {
        for applied in [true, false] {
            metrics::counter!(names::AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL, "kind" => kind, "result" => result_label(applied)).increment(0);
        }
    }
}

/// The value of the label `result` of the report counter.
fn result_label(applied: bool) -> &'static str {
    if applied { "applied" } else { "ignored" }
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
        let claim = self.registry.claim_health_probes(max, self.timing).await?;
        // A claim with no row has no age. The gauge then keeps its value.
        if let Some(age) = claim.oldest_due_age {
            metrics::gauge!(names::AGENT_HOST_AGENT_PROBE_LAG_SECONDS).set(age.as_secs_f64());
        }
        Ok(claim.probes)
    }

    /// The length of a claim in full seconds.
    #[must_use]
    pub fn claim_secs(&self) -> u32 {
        u32::try_from(self.timing.claim.as_secs()).unwrap_or(u32::MAX)
    }

    /// Store the entries in their order. Each entry is its own transaction. So after a store error,
    /// the entries before it stay stored. A credential report that changed the stored result gives the
    /// route event of its change number (SMA-1175).
    ///
    /// A framework report that breaks a limit is refused as a whole and counts as ignored. It is no
    /// error of the call, so the other entries are stored (SMA-1050).
    pub async fn report_observations(&self, caller: &Caller, reports: Vec<ObservationReport>) -> Result<ReportCounts, AdminError> {
        authorize_root(self.iam.as_ref(), caller, REPORT_AGENT_OBSERVATIONS_ACTION).await?;
        if reports.len() > MAX_REPORTS {
            return Err(AdminError::InvalidField("reports"));
        }
        let mut counts = ReportCounts::default();
        for report in &reports {
            let (kind, applied) = match report {
                ObservationReport::Health(Some(report)) => (Some(HEALTH), self.registry.report_health(report).await?),
                ObservationReport::Credential(Some(report)) => {
                    let stored = self.registry.report_credential(report).await?;
                    if let Some(stamp) = &stored.stamp {
                        self.events.route_changed(stamp);
                    }
                    (Some(CREDENTIAL), stored.applied)
                }
                ObservationReport::Framework(Some(report)) => (Some(FRAMEWORK), self.store_framework(report).await?),
                ObservationReport::Framework(None) => (Some(FRAMEWORK), false),
                ObservationReport::Health(None) => (Some(HEALTH), false),
                ObservationReport::Credential(None) => (Some(CREDENTIAL), false),
                ObservationReport::Unknown => (None, false),
            };
            if let Some(kind) = kind {
                metrics::counter!(names::AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL, "kind" => kind, "result" => result_label(applied)).increment(1);
            }
            if applied {
                counts.applied += 1;
            } else {
                counts.ignored += 1;
            }
        }
        Ok(counts)
    }

    /// The log names the field and not the value, because the value is text of the agent side.
    async fn store_framework(&self, report: &FrameworkReport) -> Result<bool, AdminError> {
        if let Err(field) = rules::check_framework_report(report) {
            let agent = report.agent.uuid();
            tracing::warn!(%agent, field, "a framework report breaks a limit, so the host refuses it");
            return Ok(false);
        }
        Ok(self.registry.report_framework(report).await?)
    }
}
