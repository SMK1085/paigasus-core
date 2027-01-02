// SPDX-License-Identifier: Apache-2.0

//! The probe work of the gateway: claim the agents that are due for a health probe (SMA-1047) or for a
//! detection probe (SMA-1052), and store what the gateway observed. The registry owns the fence of each report.
//!
//! **The right** is `ReportAgentObservations` at Root, for the two calls. See [`AgentRoutes`].

use std::time::Duration;

use paigasus_agent_host_core::external_agent::{ClaimedProbe, CredentialReport, HealthReport, ProbeKind, ProbeTiming};
use paigasus_agent_host_core::framework::FrameworkReport;
use paigasus_observability::names;

use super::{AgentRoutes, rules};
use crate::application::agents::AdminError;
use crate::application::auth::{Caller, REPORT_AGENT_OBSERVATIONS_ACTION, authorize_root};

/// The most probes of one claim.
pub const MAX_CLAIM: u32 = 50;
/// The most entries of one report.
pub const MAX_REPORTS: usize = 100;

/// The time from a claim of a detection probe to the next due time, before the jitter, when no report
/// comes. The gateway sends no report when the agent did not give a full answer. So this time limits the
/// requests to an agent that is not reachable. A stored report sets the longer `detection_period_secs`.
const DETECTION_RETRY: Duration = Duration::from_secs(3600);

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
    /// Claim at most `max` probes of these kinds that are due, over all organizations, and never more
    /// than [`MAX_CLAIM`]. The kinds are in order of their priority.
    pub async fn claim_probes(&self, caller: &Caller, max: u32, kinds: &[ProbeKind]) -> Result<Vec<ClaimedProbe>, AdminError> {
        authorize_root(self.iam.as_ref(), caller, REPORT_AGENT_OBSERVATIONS_ACTION).await?;
        let max = max.min(MAX_CLAIM) as usize;
        let mut probes = Vec::new();
        for kind in kinds {
            let free = max - probes.len();
            if free == 0 {
                break;
            }
            let timing = match kind {
                ProbeKind::Health => self.timing,
                ProbeKind::Detection => ProbeTiming {
                    period: DETECTION_RETRY,
                    claim: self.timing.claim,
                },
            };
            let claim = self.registry.claim_probes(*kind, free as u32, timing).await?;
            // A claim with no row has no age. The gauge then keeps its value.
            if let (ProbeKind::Health, Some(age)) = (kind, claim.oldest_due_age) {
                metrics::gauge!(names::AGENT_HOST_AGENT_PROBE_LAG_SECONDS).set(age.as_secs_f64());
            }
            probes.extend(claim.probes);
        }
        Ok(probes)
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
        Ok(self.registry.report_framework(report, self.detection_period).await?)
    }
}
