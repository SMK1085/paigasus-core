// SPDX-License-Identifier: Apache-2.0

//! SMA-1047: the health probe of the external agents over real gRPC. The agent host here is a fake.

mod support;

use std::sync::Arc;
use std::time::Duration;

use paigasus_gateway::adapters::agent_host::{AgentHostAddress, GrpcAgentObservations, LinkCredential, LookupRules};
use paigasus_gateway::domain::agent_probe::{AgentObservations as _, Observation, ObservationReport};
use paigasus_gateway::domain::agent_routes::{AgentSourceError, CredentialResult};
use paigasus_net_guard::SystemLookup;
use paigasus_proto::paigasus::agents::v1 as pb;
use support::agent_host::{FakeAgentHost, probe_row};
use tempfile::TempDir;
use tonic::Status;
use tonic::transport::Channel;
use uuid::Uuid;

const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
const KEY: &str = "canary-agent-credential-7c2e";

/// The client of the gateway for `host`, with the credential of the link in a file of `dir`.
async fn observations(host: &FakeAgentHost, dir: &TempDir) -> GrpcAgentObservations {
    let file = dir.path().join("agent-key");
    std::fs::write(&file, KEY).expect("write");
    let address = Arc::new(AgentHostAddress::new("127.0.0.1".to_owned(), host.addr.port(), Arc::new(SystemLookup)));
    address.resolve(LookupRules::default()).await;
    let channel = Channel::from_shared(format!("http://{}", host.addr)).expect("a URL").connect_lazy();
    GrpcAgentObservations::new(channel, LinkCredential { file, iam_file: None }, Duration::from_secs(5), address)
}

#[tokio::test]
async fn a_claim_and_a_report_use_the_credential_of_the_link() {
    let host = FakeAgentHost::start().await;
    let dir = TempDir::new().expect("a directory");
    let source = observations(&host, &dir).await;
    let report = ObservationReport {
        org: ORG,
        agent_id: Uuid::from_u128(1),
        generation: 1,
        observation: Observation::Credential(CredentialResult::Accepted),
    };
    let reports = std::slice::from_ref(&report);

    // An agent host of an old release.
    assert_eq!(source.claim(7).await.err(), Some(AgentSourceError::Unsupported));
    assert_eq!(source.report(reports).await, Err(AgentSourceError::Unsupported));

    host.serve_probes(vec![probe_row(ORG, 1, "https://agent.example.test/run", "/ping")]);
    let claimed = source.claim(7).await.expect("a claim");
    assert_eq!((claimed.returned, claimed.work.len()), (1, 1));
    assert_eq!((claimed.work[0].org, claimed.work[0].agent_id), (ORG, Uuid::from_u128(1)));
    source.report(reports).await.expect("a report");
    let claim = host.claims().pop().expect("a claim");
    assert_eq!((claim.max, claim.kinds), (7, vec![pb::AgentProbeKind::Health as i32]));
    assert_eq!(claim.authorization, Some(format!("Bearer {KEY}")));
    assert_eq!(host.reports().len(), 1);

    host.fail_probes(Status::permission_denied("canary"));
    for error in [source.claim(7).await.expect_err("refused"), source.report(reports).await.expect_err("refused")] {
        assert!(matches!(error, AgentSourceError::Unavailable(_)), "{error:?}");
        assert!(!error.to_string().contains("canary"), "{error}");
    }
}
