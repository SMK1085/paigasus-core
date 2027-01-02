// SPDX-License-Identifier: Apache-2.0

//! Each committed write of [`ExternalAgentAdmin`] hands its stamp to the route event sink (SMA-1175
//! spec 7), and so does a credential report of a gateway that changed the stored result. The registry
//! here is a fake: `tests/external_agents_pg.rs` tests the numbers themselves.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::external_agent::{
    CredentialReport, CredentialResult, ExternalAgentProtocol, HealthReport, Observation, ProbeClaim, ProbeKind, Reachability, ResealCandidate, ResealWrite, RouteStamp, SealedBlob,
    StoredCredentialReport,
};
use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkDetection, FrameworkReport, UNKNOWN};
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::permission::PrincipalStanding;
use paigasus_agent_host_core::registry::{Page, RegistryError};
use paigasus_model_seal::{AgentCredentialAad, BLOB_OVERHEAD, BLOB_VERSION, KeyId};
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};

use super::probes::{ObservationReport, ReportCounts};
use super::sealer::SealerError;
use super::*;
use crate::adapters::iam::{AvailableModel, CallerCredential, CompiledAgentSet, IamError};

const ORG: Uuid = Uuid::from_u128(0x500);
const AGENT: Uuid = Uuid::from_u128(0x501);

fn key() -> KeyId {
    KeyId::from_bytes([1; 8])
}

/// A blob with the version, the id of [`key`] and one byte of payload.
fn blob() -> Vec<u8> {
    let mut blob = vec![0; BLOB_OVERHEAD + 1];
    blob[0] = BLOB_VERSION;
    blob[1..9].copy_from_slice(key().as_bytes());
    blob
}

#[derive(Default)]
struct RecordingSink(Mutex<Vec<RouteStamp>>);

impl RouteEventSink for RecordingSink {
    fn route_changed(&self, stamp: &RouteStamp) {
        self.0.lock().unwrap().push(*stamp);
    }
}

impl RecordingSink {
    fn take(&self) -> Vec<RouteStamp> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// A registry that accepts each write. It gives a new stamp to each one.
#[derive(Default)]
struct FakeRegistry {
    seq: AtomicI64,
    /// Each write fails.
    fail: AtomicBool,
    /// Each write succeeds and changes nothing.
    unchanged: AtomicBool,
}

impl FakeRegistry {
    fn record() -> ExternalAgentRecord {
        ExternalAgentRecord {
            id: AgentId::new(ORG, AGENT),
            label: "a".to_owned(),
            fields: fields(),
            version: 1,
            route_generation: 1,
            credential_generation: 0,
            credential_blob: None,
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
            archived_at: None,
            declared_framework: None,
            observation: Observation {
                reachability: Reachability::NotChecked,
                reason: String::new(),
                last_check_at: None,
                last_success_at: None,
                credential_result: CredentialResult::NotKnown,
                credential_checked_at: None,
                framework: FrameworkDetection::default(),
            },
        }
    }

    fn stamp(&self) -> Result<Option<RouteStamp>, RegistryError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(RegistryError::Store("down".to_owned()));
        }
        if self.unchanged.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some(RouteStamp {
            org: ORG,
            epoch: Uuid::from_u128(0xe),
            seq,
            route_seq: seq,
        }))
    }

    fn write(&self) -> Result<WrittenAgent, RegistryError> {
        Ok(WrittenAgent {
            record: Self::record(),
            stamp: self.stamp()?,
        })
    }
}

#[async_trait]
impl ExternalAgentRegistry for FakeRegistry {
    async fn register(&self, _: &AgentId, _: &str, _: &ExternalAgentFields, _: Option<&SealedBlob>, _: u32, _: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.write()
    }
    async fn get(&self, _: Uuid) -> Result<Option<ExternalAgentRecord>, RegistryError> {
        Ok(Some(Self::record()))
    }
    async fn list(&self, _: Uuid, _: bool, _: PageRequest) -> Result<Page<ExternalAgentRecord>, RegistryError> {
        unimplemented!()
    }
    async fn update(&self, _: &AgentId, _: Option<u64>, _: &ExternalAgentPatch, _: &CredentialChange, _: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.write()
    }
    async fn set_credential(&self, _: &AgentId, _: u64, _: &NewCredential, _: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.write()
    }
    async fn clear_credential(&self, _: &AgentId, _: u64, _: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.write()
    }
    async fn set_declared_framework(&self, _: &AgentId, _: u64, _: Option<&str>, _: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError> {
        Ok(Self::record())
    }
    async fn archive(&self, _: &AgentId, _: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.write()
    }
    async fn changes(&self, _: &AgentId, _: PageRequest) -> Result<Page<ChangeRecord>, RegistryError> {
        unimplemented!()
    }
    async fn routes(&self, _: Uuid) -> Result<RouteSnapshot, RegistryError> {
        unimplemented!()
    }
    async fn route_changes(&self, _: Option<RouteCursor>, _: u32) -> Result<RouteChanges, RegistryError> {
        unimplemented!()
    }
    async fn reseal_candidates(&self, _: Option<[u8; 9]>, _: Option<Uuid>, _: u32) -> Result<Vec<ResealCandidate>, RegistryError> {
        unimplemented!()
    }
    async fn reseal_credential(&self, _: &ResealWrite, _: &ChangeAuthor) -> Result<(i64, RouteStamp), RegistryError> {
        // A reseal always writes a change row, so a registry that changes nothing refuses it.
        Ok((2, self.stamp()?.ok_or(RegistryError::AgentCredentialChanged)?))
    }
    async fn claim_probes(&self, _: ProbeKind, _: u32, _: ProbeTiming) -> Result<ProbeClaim, RegistryError> {
        unimplemented!()
    }
    async fn report_health(&self, _: &HealthReport) -> Result<bool, RegistryError> {
        unimplemented!()
    }
    async fn report_credential(&self, _: &CredentialReport) -> Result<StoredCredentialReport, RegistryError> {
        Ok(StoredCredentialReport { applied: true, stamp: self.stamp()? })
    }
    async fn report_framework(&self, _: &FrameworkReport, _: Duration) -> Result<bool, RegistryError> {
        Ok(true)
    }
}

/// An IAM that permits each action.
struct AllowIam;

#[async_trait]
impl Iam for AllowIam {
    async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        unimplemented!()
    }
    async fn introspect_token(&self, _: &str) -> Result<IntrospectResponse, IamError> {
        unimplemented!()
    }
    async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
        Ok(true)
    }
    async fn get_compiled_agent_policies(&self, _: &CallerCredential, _: &str) -> Result<CompiledAgentSet, IamError> {
        unimplemented!()
    }
    async fn check_agent_principal(&self, _: &CallerCredential, _: &str, _: &str) -> Result<PrincipalStanding, IamError> {
        unimplemented!()
    }
    async fn check_principal_bind(&self, _: &CallerCredential, _: &str, _: &str) -> Result<bool, IamError> {
        unimplemented!()
    }
    async fn caller_email(&self, _: &CallerCredential) -> Result<String, IamError> {
        unimplemented!()
    }
    async fn list_available_models(&self, _: &CallerCredential) -> Result<Vec<AvailableModel>, IamError> {
        unimplemented!()
    }
}

struct Ids;

impl IdSource for Ids {
    fn new_uuid(&self) -> Uuid {
        AGENT
    }
}

struct Sealer;

#[async_trait]
impl AgentCredentialSealer for Sealer {
    async fn seal(&self, _: &AgentCredentialAad<'_>, _: &str) -> Result<Vec<u8>, SealerError> {
        Ok(blob())
    }
    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Ok(key())
    }
}

fn fields() -> ExternalAgentFields {
    ExternalAgentFields {
        description: String::new(),
        url: "https://agent.example.com/run".to_owned(),
        protocol: ExternalAgentProtocol::AgUi,
        protocol_version: String::new(),
        enabled: true,
        entry_paths: Vec::new(),
        allow_system_messages: false,
        health_path: None,
    }
}

fn admin() -> (ExternalAgentAdmin, Arc<FakeRegistry>, Arc<RecordingSink>) {
    let registry = Arc::new(FakeRegistry::default());
    let sink = Arc::new(RecordingSink::default());
    let admin = ExternalAgentAdmin::new(registry.clone(), Arc::new(AllowIam), Arc::new(Ids), Arc::new(Sealer), 50, sink.clone());
    (admin, registry, sink)
}

fn caller() -> Caller {
    Caller {
        principal: PrincipalId::from_uuid(Uuid::from_u128(0x10)),
        credential: CallerCredential::ApiKey("key".to_owned()),
        kind: CallerKind::Oidc {
            member_orgs: Vec::new(),
            issuer: "https://issuer.example.com".to_owned(),
            authorized_party: None,
        },
    }
}

const KEY: ResourceKey = ResourceKey { id: AGENT, org: Some(ORG) };

/// Run each write of the service once, and give the name and the result of each with the stamps that
/// it handed to `sink`.
async fn each_write(admin: &ExternalAgentAdmin, sink: &RecordingSink) -> Vec<(&'static str, bool, Vec<RouteStamp>)> {
    let caller = caller();
    let secret = || Zeroizing::new("value".to_owned());
    let mut out = Vec::new();
    let ok = admin.register(&caller, ORG, "a", fields(), None).await.is_ok();
    out.push(("register", ok, sink.take()));
    let ok = admin.update(&caller, KEY, 1, ExternalAgentPatch::default(), CredentialIntent::Nothing).await.is_ok();
    out.push(("update", ok, sink.take()));
    let ok = admin.set_enabled(&caller, KEY, false, None).await.is_ok();
    out.push(("set_enabled", ok, sink.take()));
    let ok = admin.archive(&caller, KEY).await.is_ok();
    out.push(("archive", ok, sink.take()));
    let ok = admin.set_credential(&caller, KEY, 1, secret()).await.is_ok();
    out.push(("set_credential", ok, sink.take()));
    let ok = admin.clear_credential(&caller, KEY, 1).await.is_ok();
    out.push(("clear_credential", ok, sink.take()));
    let write = ResealWrite {
        agent: AgentId::new(ORG, AGENT),
        expected_generation: 1,
        expected_key_id: *key().as_bytes(),
        blob: SealedBlob::new(blob()),
    };
    let ok = admin.reseal_credential(&caller, write).await.is_ok();
    out.push(("reseal_credential", ok, sink.take()));
    out
}

#[tokio::test]
async fn each_write_of_the_admin_service_hands_one_stamp_to_the_sink() {
    let (admin, _, sink) = admin();
    for (n, (write, ok, stamps)) in (1..).zip(each_write(&admin, &sink).await) {
        assert!(ok, "{write}");
        // The fake counts up, so the stamp is the one of this write.
        assert_eq!(stamps.iter().map(|s| (s.org, s.seq)).collect::<Vec<_>>(), [(ORG, n)], "{write}");
    }
}

#[tokio::test]
async fn a_failed_write_hands_nothing_to_the_sink() {
    let (admin, registry, sink) = admin();
    registry.fail.store(true, Ordering::SeqCst);
    for (write, ok, stamps) in each_write(&admin, &sink).await {
        assert!(!ok, "{write}");
        assert_eq!(stamps, [], "{write}");
    }
}

#[tokio::test]
async fn a_write_that_changed_nothing_hands_nothing_to_the_sink() {
    let (admin, registry, sink) = admin();
    registry.unchanged.store(true, Ordering::SeqCst);
    // The fake refuses a reseal here, as it has no stamp to give.
    for (write, ok, stamps) in each_write(&admin, &sink).await.into_iter().filter(|(write, ..)| *write != "reseal_credential") {
        assert!(ok, "{write}");
        assert_eq!(stamps, [], "{write}");
    }
}

/// SMA-1050: a framework value is no part of a route.
#[tokio::test]
async fn a_framework_value_hands_nothing_to_the_sink() {
    let (admin, _, sink) = admin();
    admin.set_declared_framework(&caller(), KEY, 1, "strands").await.expect("the write");
    assert_eq!(sink.take(), []);

    let (routes, _, sink) = routes();
    let report = FrameworkReport {
        agent: AgentId::new(ORG, AGENT),
        route_generation: 1,
        claim_seq: None,
        detected: DetectedFramework {
            framework: UNKNOWN.to_owned(),
            version: None,
            confidence: None,
        },
        evidence: Vec::new(),
    };
    let counts = routes.report_observations(&caller(), vec![ObservationReport::Framework(Some(report))]).await.expect("the report");
    assert_eq!(counts, ReportCounts { applied: 1, ignored: 0 });
    assert_eq!(sink.take(), []);
}

// ---- The credential report of a gateway ----

fn routes() -> (AgentRoutes, Arc<FakeRegistry>, Arc<RecordingSink>) {
    let registry = Arc::new(FakeRegistry::default());
    let sink = Arc::new(RecordingSink::default());
    let timing = ProbeTiming {
        period: Duration::from_secs(60),
        claim: Duration::from_secs(60),
    };
    let routes = AgentRoutes::new(registry.clone(), Arc::new(AllowIam), timing, Duration::from_secs(86_400), sink.clone());
    (routes, registry, sink)
}

fn credential_reports(n: usize) -> Vec<ObservationReport> {
    let report = CredentialReport {
        agent: AgentId::new(ORG, AGENT),
        route_generation: 1,
        accepted: true,
    };
    vec![ObservationReport::Credential(Some(report)); n]
}

#[tokio::test]
async fn a_credential_report_with_a_new_result_hands_its_stamp_to_the_sink() {
    let (routes, _, sink) = routes();
    let counts = routes.report_observations(&caller(), credential_reports(2)).await.expect("the report");
    assert_eq!(counts, ReportCounts { applied: 2, ignored: 0 });
    assert_eq!(sink.take().iter().map(|s| (s.org, s.seq)).collect::<Vec<_>>(), [(ORG, 1), (ORG, 2)]);
}

#[tokio::test]
async fn a_credential_report_with_the_stored_result_hands_nothing_to_the_sink() {
    let (routes, registry, sink) = routes();
    registry.unchanged.store(true, Ordering::SeqCst);
    let counts = routes.report_observations(&caller(), credential_reports(1)).await.expect("the report");
    assert_eq!(counts, ReportCounts { applied: 1, ignored: 0 });
    assert_eq!(sink.take(), []);
}

#[tokio::test]
async fn a_failed_credential_report_hands_nothing_to_the_sink() {
    let (routes, registry, sink) = routes();
    registry.fail.store(true, Ordering::SeqCst);
    assert!(routes.report_observations(&caller(), credential_reports(1)).await.is_err());
    assert_eq!(sink.take(), []);
}
