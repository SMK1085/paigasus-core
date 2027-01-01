// SPDX-License-Identifier: Apache-2.0

//! The probe claim and the observation report over `AgentRouteService` of the agent host (SMA-1047).
//!
//! Each call uses the rules of the link of the route source: see `link`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_iam_core::tenancy::AgentId;
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_client::AgentRouteServiceClient;
use tonic::transport::Channel;

use super::AgentHostAddress;
use super::link::AgentLink;
use super::source::{LinkCredential, agent_id_of};
use crate::domain::agent_probe::{AgentObservations, ClaimedWork, Observation, ObservationReport, ProbeFailure, ProbeWork};
use crate::domain::agent_routes::{AgentSourceError, CredentialResult};

/// Claims probe work and sends reports.
pub struct GrpcAgentObservations {
    client: AgentRouteServiceClient<Channel>,
    link: AgentLink,
}

impl GrpcAgentObservations {
    /// A client over `channel`. It makes no call before `address` is resolved.
    pub fn new(channel: Channel, credential: LinkCredential, call_timeout: Duration, address: Arc<AgentHostAddress>) -> Self {
        Self {
            client: AgentRouteServiceClient::new(channel),
            link: AgentLink::new(credential, call_timeout, address),
        }
    }
}

#[async_trait]
impl AgentObservations for GrpcAgentObservations {
    async fn claim(&self, max: u32) -> Result<ClaimedWork, AgentSourceError> {
        let request = self
            .link
            .request(pb::ClaimAgentProbesRequest {
                max,
                kinds: vec![pb::AgentProbeKind::Health as i32],
            })
            .await?;
        let mut client = self.client.clone();
        let answer = self.link.answer(client.claim_agent_probes(request)).await?;
        Ok(work_from_response(answer))
    }

    async fn report(&self, reports: &[ObservationReport]) -> Result<(), AgentSourceError> {
        let request = self
            .link
            .request(pb::ReportAgentObservationsRequest {
                reports: reports.iter().map(report_on_the_wire).collect(),
            })
            .await?;
        let mut client = self.client.clone();
        self.link.answer(client.report_agent_observations(request)).await.map(drop)
    }
}

/// The rows that the gateway can probe. A row that it cannot probe is dropped, and `returned` counts it.
/// One bad row does not fail the answer: each row is separate work.
fn work_from_response(answer: pb::ClaimAgentProbesResponse) -> ClaimedWork {
    ClaimedWork {
        returned: answer.probes.len(),
        claim: Duration::from_secs(u64::from(answer.claim_secs)),
        work: answer.probes.into_iter().filter_map(work_of).collect(),
    }
}

fn work_of(row: pb::AgentProbe) -> Option<ProbeWork> {
    if row.kind() != pb::AgentProbeKind::Health || row.protocol() != pb::ExternalAgentProtocol::AgUi || row.url.is_empty() {
        return None;
    }
    let org = Prn::parse(&row.org_prn).ok()?;
    if org.service() != "iam" || org.resource_type() != "organization" {
        return None;
    }
    let org = org.resource_id();
    Some(ProbeWork {
        org,
        agent_id: agent_id_of(org, &row.agent_prn).ok()?,
        url: row.url,
        health_path: Some(row.health_path).filter(|path| !path.is_empty()),
        generation: row.route_generation,
        claim_id: row.claim_id,
    })
}

fn report_on_the_wire(report: &ObservationReport) -> pb::AgentObservationReport {
    use pb::agent_observation_report::Observation as Wire;

    let observation = match &report.observation {
        Observation::Health { claim_id, result } => {
            let (failure, http_status) = match result {
                Ok(()) => (pb::AgentProbeFailure::Unspecified, 0),
                Err(failure) => failure_on_the_wire(*failure),
            };
            Wire::Health(pb::AgentHealthObservation {
                claim_id: claim_id.clone(),
                reachable: result.is_ok(),
                failure: failure as i32,
                http_status,
            })
        }
        Observation::Credential(value) => {
            let result = match value {
                CredentialResult::NotKnown => pb::AgentCredentialResult::NotKnown,
                CredentialResult::Accepted => pb::AgentCredentialResult::Accepted,
                CredentialResult::Refused => pb::AgentCredentialResult::Refused,
            };
            Wire::Credential(pb::AgentCredentialObservation { result: result as i32 })
        }
    };
    pb::AgentObservationReport {
        agent_prn: AgentId::from_parts(report.org, report.agent_id).canonical(),
        route_generation: report.generation,
        observation: Some(observation),
    }
}

/// The wire value of a failure, and the HTTP status for `HTTP_STATUS`.
fn failure_on_the_wire(failure: ProbeFailure) -> (pb::AgentProbeFailure, u32) {
    use pb::AgentProbeFailure as Wire;

    match failure {
        ProbeFailure::AddressRefused => (Wire::AddressRefused, 0),
        ProbeFailure::Dns => (Wire::Dns, 0),
        ProbeFailure::Connect => (Wire::Connect, 0),
        ProbeFailure::Tls => (Wire::Tls, 0),
        ProbeFailure::Timeout => (Wire::Timeout, 0),
        ProbeFailure::Redirect => (Wire::Redirect, 0),
        ProbeFailure::HttpStatus(status) => (Wire::HttpStatus, u32::from(status)),
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const AGENT: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000b2);

    fn org_prn(org: Uuid) -> String {
        format!("prn:pgs:iam:::organization/{org}")
    }

    fn row() -> pb::AgentProbe {
        pb::AgentProbe {
            agent_prn: format!("prn:pgs:agents::{ORG}:agent/{AGENT}"),
            org_prn: org_prn(ORG),
            kind: pb::AgentProbeKind::Health as i32,
            url: "https://agent.example.test/invocations".to_owned(),
            health_path: "/ping".to_owned(),
            protocol: pb::ExternalAgentProtocol::AgUi as i32,
            protocol_version: "1".to_owned(),
            route_generation: 7,
            claim_id: "claim-1".to_owned(),
        }
    }

    fn read(rows: Vec<pb::AgentProbe>) -> ClaimedWork {
        work_from_response(pb::ClaimAgentProbesResponse { probes: rows, claim_secs: 90 })
    }

    #[test]
    fn each_field_of_a_row_is_read() {
        let claimed = read(vec![row()]);
        assert_eq!((claimed.returned, claimed.claim), (1, Duration::from_secs(90)));
        assert!(
            claimed.work
                == vec![ProbeWork {
                    org: ORG,
                    agent_id: AGENT,
                    url: "https://agent.example.test/invocations".to_owned(),
                    health_path: Some("/ping".to_owned()),
                    generation: 7,
                    claim_id: "claim-1".to_owned(),
                }]
        );
        let mut no_path = row();
        no_path.health_path = String::new();
        assert_eq!(read(vec![no_path]).work[0].health_path, None);
        let debug = format!("{:?}", claimed.work);
        assert!(!debug.contains("invocations") && !debug.contains("ping"), "{debug}");
    }

    /// One bad row does not fail the answer, unlike the routes.
    #[test]
    fn a_row_that_cannot_be_probed_is_dropped() {
        let changes: [fn(&mut pb::AgentProbe); 7] = [
            |r| r.agent_prn = format!("prn:pgs:agents::{AGENT}:agent/{AGENT}"),
            |r| r.org_prn = "canary".to_owned(),
            |r| r.org_prn = format!("prn:pgs:iam::{ORG}:team/{ORG}"),
            |r| r.kind = 0,
            |r| r.kind = 99,
            |r| r.protocol = 99,
            |r| r.url = String::new(),
        ];
        let mut rows = vec![row()];
        for change in changes {
            let mut bad = row();
            change(&mut bad);
            rows.push(bad);
        }
        let claimed = read(rows);
        assert_eq!((claimed.returned, claimed.work.len()), (8, 1));
    }

    #[test]
    fn each_report_has_its_wire_form() {
        use pb::AgentProbeFailure as Wire;
        use pb::agent_observation_report::Observation as WireObservation;

        let report = |observation| ObservationReport {
            org: ORG,
            agent_id: AGENT,
            generation: 7,
            observation,
        };
        let health = |result| {
            report_on_the_wire(&report(Observation::Health {
                claim_id: "claim-1".to_owned(),
                result,
            }))
        };
        for (result, reachable, failure, http_status) in [
            (Ok(()), true, Wire::Unspecified, 0),
            (Err(ProbeFailure::AddressRefused), false, Wire::AddressRefused, 0),
            (Err(ProbeFailure::Dns), false, Wire::Dns, 0),
            (Err(ProbeFailure::Connect), false, Wire::Connect, 0),
            (Err(ProbeFailure::Tls), false, Wire::Tls, 0),
            (Err(ProbeFailure::Timeout), false, Wire::Timeout, 0),
            (Err(ProbeFailure::Redirect), false, Wire::Redirect, 0),
            (Err(ProbeFailure::HttpStatus(503)), false, Wire::HttpStatus, 503),
        ] {
            let wire = health(result);
            assert_eq!((wire.agent_prn.as_str(), wire.route_generation), (format!("prn:pgs:agents::{ORG}:agent/{AGENT}").as_str(), 7));
            let want = pb::AgentHealthObservation {
                claim_id: "claim-1".to_owned(),
                reachable,
                failure: failure as i32,
                http_status,
            };
            assert_eq!(wire.observation, Some(WireObservation::Health(want)), "{result:?}");
        }
        for (value, want) in [
            (CredentialResult::Accepted, pb::AgentCredentialResult::Accepted),
            (CredentialResult::Refused, pb::AgentCredentialResult::Refused),
        ] {
            let wire = report_on_the_wire(&report(Observation::Credential(value)));
            assert_eq!(wire.observation, Some(WireObservation::Credential(pb::AgentCredentialObservation { result: want as i32 })));
        }
    }
}
