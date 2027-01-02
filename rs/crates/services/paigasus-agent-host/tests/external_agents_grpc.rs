// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ExternalAgentService` and `AgentRouteService` (SMA-1039 spec 6.1 and 6.2). Every test
//! goes through a real tonic server, a stub IAM and a real Postgres.

mod support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::agent_credential::{FileSealer, UnconfiguredSealer};
use paigasus_agent_host::adapters::grpc::{AgentRouteGrpcSlot, ExternalAgentGrpcSlot};
use paigasus_agent_host::adapters::nats::route_events::NoRouteEvents;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::application::external_agents::sealer::{AgentCredentialSealer, SealerError};
use paigasus_agent_host::application::external_agents::{AgentRoutes, ExternalAgentAdmin};
use paigasus_agent_host_core::external_agent::{
    ChangeAction, ChangeAuthor, ChangeCredential, ChangeRecord, CredentialChange, CredentialReport, CredentialResult, ExternalAgentFields, ExternalAgentPatch, ExternalAgentRecord, HealthReport,
    NewCredential, ProbeClaim, ProbeKind, ProbeTiming, ResealCandidate, ResealWrite, RouteChanges, RouteCursor, RouteSnapshot, RouteStamp, SealedBlob, StoredCredentialReport, WrittenAgent,
};
use paigasus_agent_host_core::framework::FrameworkReport;
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::{ExternalAgentRegistry, IdSource};
use paigasus_agent_host_core::registry::{Page, PageRequest, RegistryError};
use paigasus_model_seal::{AgentCredentialAad, KeyId, KeyRing, RecipientPublicKey, blob_key_id, open_agent_credential, seal_agent_credential};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_observation_report::Observation as Observed;
use paigasus_proto::paigasus::agents::v1::agent_route_service_client::AgentRouteServiceClient;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::AgentRouteServiceServer;
use paigasus_proto::paigasus::agents::v1::external_agent_service_client::ExternalAgentServiceClient;
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::ExternalAgentServiceServer;
use paigasus_proto::paigasus::agents::v1::update_external_agent_request::CredentialChange::{self as WireChange, NewCredential as New, RemoveCredential as Remove};
use paigasus_proto::paigasus::common::v1::ErrorReason;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use support::external::{blob, external_fields, key_author, observation_state, register as register_external};
use support::inbox::{insert_agent, migrated_postgres, own_migrated_postgres};
use support::stub_iam::{ROOT_PRN, StubIam, TOKEN, org_prn, principal_prn};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use tonic_types::StatusExt;
use uuid::Uuid;
use zeroize::Zeroizing;

const MANAGE: &[&str] = &["ManageExternalAgents"];
const READ: &[&str] = &["ReadAgents"];
const ROUTES: &[&str] = &["ReadAgentRoutes"];
const URL: &str = "https://agent.example.com:8443/run";

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

struct RandomIds;

impl IdSource for RandomIds {
    fn new_uuid(&self) -> Uuid {
        Uuid::new_v4()
    }
}

struct Clients {
    admin: ExternalAgentServiceClient<Channel>,
    routes: AgentRouteServiceClient<Channel>,
    iam: Arc<StubIam>,
}

/// As [`serve_with`], for a host with no public key setting.
async fn serve(db: &DatabaseConnection, iam: StubIam) -> Clients {
    serve_with(db, iam, Arc::new(UnconfiguredSealer)).await
}

/// One server with the two services over `db`, for a caller with the rights of `iam`.
async fn serve_with(db: &DatabaseConnection, iam: StubIam, sealer: Arc<dyn AgentCredentialSealer>) -> Clients {
    serve_registry(Arc::new(PgExternalAgentRegistry::new(db.clone())), iam, sealer).await
}

/// As [`serve_with`], over a registry that the test gives.
async fn serve_registry(registry: Arc<dyn ExternalAgentRegistry>, iam: StubIam, sealer: Arc<dyn AgentCredentialSealer>) -> Clients {
    let iam = Arc::new(iam);
    let (admin, routes) = (ExternalAgentGrpcSlot::default(), AgentRouteGrpcSlot::default());
    admin
        .install(Arc::new(ExternalAgentAdmin::new(
            registry.clone(),
            iam.clone(),
            Arc::new(RandomIds),
            sealer,
            2,
            Arc::new(NoRouteEvents),
        )))
        .unwrap();
    let timing = ProbeTiming {
        period: Duration::from_secs(60),
        claim: Duration::from_secs(60),
    };
    routes
        .install(Arc::new(AgentRoutes::new(registry, iam.clone(), timing, Duration::from_secs(86_400), Arc::new(NoRouteEvents))))
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(ExternalAgentServiceServer::new(admin))
            .add_service(AgentRouteServiceServer::new(routes))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    Clients {
        admin: ExternalAgentServiceClient::connect(addr.clone()).await.unwrap(),
        routes: AgentRouteServiceClient::connect(addr).await.unwrap(),
        iam,
    }
}

fn key(actions: &'static [&'static str]) -> StubIam {
    StubIam::api_key(u(0x10)).granting(org(), actions)
}

fn req<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {TOKEN}")).unwrap());
    request
}

fn register(label: &str) -> pb::RegisterExternalAgentRequest {
    pb::RegisterExternalAgentRequest {
        org_prn: org_prn(org()),
        label: label.to_owned(),
        description: "an agent".to_owned(),
        url: URL.to_owned(),
        protocol: pb::ExternalAgentProtocol::AgUi.into(),
        entry_paths: vec![pb::AgentEntryPath::Interactive.into()],
        health_path: "/healthz".to_owned(),
        ..Default::default()
    }
}

/// The reason and one metadata value of an error.
fn info(status: &Status, key: &str) -> (String, Option<String>) {
    let details = status.get_error_details();
    let info = details.error_info().expect("an ErrorInfo");
    (info.reason.clone(), info.metadata.get(key).cloned())
}

fn reason(r: ErrorReason) -> String {
    r.as_wire_reason().expect("a declared reason")
}

/// Call each RPC of the `ExternalAgentService` on `agent_prn` and return (name, a write, the code).
async fn call_all(c: &mut Clients, agent_prn: &str) -> Vec<(&'static str, bool, Code)> {
    let prn = || agent_prn.to_owned();
    let code = |r: Result<(), Status>| r.err().map_or(Code::Ok, |s| s.code());
    let update = pb::UpdateExternalAgentRequest {
        agent_prn: prn(),
        version: 1,
        ..Default::default()
    };
    let enabled = pb::SetExternalAgentEnabledRequest {
        agent_prn: prn(),
        enabled: true,
        version: None,
    };
    let list = pb::ListExternalAgentsRequest {
        org_prn: org_prn(org()),
        ..Default::default()
    };
    let set = set_request(agent_prn, 1, "value");
    let clear = clear_request(agent_prn, 1);
    let reseal = reseal_request(agent_prn, 1, old_key(), &[0; 58]);
    vec![
        ("Get", false, code(c.admin.get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: prn() })).await.map(drop))),
        ("List", false, code(c.admin.list_external_agents(req(list)).await.map(drop))),
        (
            "Changes",
            false,
            code(
                c.admin
                    .list_agent_changes(req(pb::ListAgentChangesRequest {
                        agent_prn: prn(),
                        ..Default::default()
                    }))
                    .await
                    .map(drop),
            ),
        ),
        ("Update", true, code(c.admin.update_external_agent(req(update)).await.map(drop))),
        ("SetEnabled", true, code(c.admin.set_external_agent_enabled(req(enabled)).await.map(drop))),
        ("SetCredential", true, code(c.admin.set_external_agent_credential(req(set)).await.map(drop))),
        ("ClearCredential", true, code(c.admin.clear_external_agent_credential(req(clear)).await.map(drop))),
        (
            "SetDeclaredFramework",
            true,
            code(c.admin.set_declared_framework(req(declare_request(agent_prn, 1, ""))).await.map(drop)),
        ),
        // An operator call. No right on an organization permits it, so it counts as a write here.
        ("ListToReseal", true, code(to_reseal(c, "", 0).await.map(drop))),
        ("Reseal", true, code(c.admin.reseal_external_agent_credential(req(reseal)).await.map(drop))),
        ("Register", true, code(c.admin.register_external_agent(req(register("second"))).await.map(drop))),
        (
            "Archive",
            true,
            code(c.admin.archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: prn() })).await.map(drop)),
        ),
    ]
}

fn declare_request(agent_prn: &str, version: i64, framework: &str) -> pb::SetDeclaredFrameworkRequest {
    pb::SetDeclaredFrameworkRequest {
        agent_prn: agent_prn.to_owned(),
        version,
        framework: framework.to_owned(),
    }
}

async fn registered(c: &mut Clients, label: &str) -> pb::ExternalAgent {
    c.admin.register_external_agent(req(register(label))).await.expect("register").into_inner().agent.expect("the agent")
}

/// Criterion 1, the first half: a caller with the action manages an agent from the registration to
/// the archive.
#[tokio::test]
async fn a_caller_with_the_action_manages_an_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let made = registered(&mut c, "support").await;
    assert_eq!((made.label.as_str(), made.org_prn.clone(), made.url.as_str()), ("support", org_prn(org()), URL));
    assert_eq!(
        (made.enabled, made.address_redacted, made.version, made.route_generation),
        (true, false, 1, 1),
        "an absent `enabled` means true"
    );
    assert_eq!((made.entry_paths.clone(), made.health_path.as_str()), (vec![pb::AgentEntryPath::Interactive.into()], "/healthz"));
    let observation = made.observation.clone().expect("the observation");
    assert_eq!(observation.reachability, i32::from(pb::AgentReachability::NotChecked));
    assert!(made.create_time.is_some() && made.archive_time.is_none());

    let read = c
        .admin
        .get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: made.agent_prn.clone() }))
        .await
        .unwrap()
        .into_inner()
        .agent;
    assert_eq!(read, Some(made.clone()));

    let changed = c
        .admin
        .update_external_agent(req(pb::UpdateExternalAgentRequest {
            agent_prn: made.agent_prn.clone(),
            version: 1,
            url: Some("https://b.example.com/run".to_owned()),
            entry_paths: Some(pb::AgentEntryPaths::default()),
            health_path: Some(String::new()),
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!((changed.url.as_str(), changed.entry_paths.len(), changed.health_path.as_str()), ("https://b.example.com/run", 0, ""));
    assert_eq!(
        (changed.description.as_str(), changed.version, changed.route_generation),
        ("an agent", 2, 2),
        "an absent field keeps its value"
    );

    let off = pb::SetExternalAgentEnabledRequest {
        agent_prn: made.agent_prn.clone(),
        enabled: false,
        version: None,
    };
    assert!(!c.admin.set_external_agent_enabled(req(off)).await.unwrap().into_inner().agent.unwrap().enabled);
    let stale = pb::SetExternalAgentEnabledRequest {
        agent_prn: made.agent_prn.clone(),
        enabled: true,
        version: Some(1),
    };
    let status = c.admin.set_external_agent_enabled(req(stale)).await.unwrap_err();
    assert_eq!(info(&status, "current_version").0, reason(ErrorReason::AgentVersionMismatch));

    let archived = c
        .admin
        .archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: made.agent_prn.clone() }))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert!(archived.archive_time.is_some());

    let changes = c
        .admin
        .list_agent_changes(req(pb::ListAgentChangesRequest {
            agent_prn: made.agent_prn,
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner()
        .changes;
    use pb::AgentChangeAction::{Archive, Disable, Register, Update};
    assert_eq!(changes.iter().map(|c| c.action).collect::<Vec<_>>(), [Archive, Disable, Update, Register].map(i32::from));
    let update = &changes[2];
    assert_eq!(
        (update.caller_prn.clone(), update.credential_type, update.api_key_id.as_str()),
        (principal_prn(u(0x10)), pb::AgentChangeCredentialType::ApiKey.into(), "key-1")
    );
    let url = update.url_change.clone().expect("the mark of the URL change");
    assert_eq!((url.old_origin.as_str(), url.new_origin.as_str()), ("https://agent.example.com:8443", "https://b.example.com"));
    assert_eq!((url.old_url_sha256.len(), url.new_url_sha256.len()), (64, 64));
}

/// Criterion 1, the second half, and criterion 5: `ReadAgents` permits only the reads, and
/// `ReadAgentRoutes` permits no call of this service.
#[tokio::test]
async fn a_caller_without_the_action_is_refused() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = registered(&mut serve(&db, key(MANAGE)).await, "support").await;
    for (actions, reads) in [(READ, Code::Ok), (ROUTES, Code::PermissionDenied), (&["ManageAgents"], Code::PermissionDenied)] {
        let mut c = serve(&db, key(actions)).await;
        for (name, write, code) in call_all(&mut c, &made.agent_prn).await {
            assert_eq!(code, if write { Code::PermissionDenied } else { reads }, "{name} with {actions:?}");
        }
    }
    let mut c = serve(&db, key(MANAGE)).await;
    let read = c
        .admin
        .get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: made.agent_prn.clone() }))
        .await
        .unwrap()
        .into_inner()
        .agent;
    assert_eq!(read, Some(made), "no refused call changed the agent");
}

/// The key scope rule applies to this service: a key of another org is refused, also with a grant.
#[tokio::test]
async fn a_key_of_another_org_is_refused() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = registered(&mut serve(&db, key(MANAGE)).await, "support").await;
    let mut c = serve(&db, key(MANAGE).with_key_scope(&org_prn(u(0x600)))).await;
    for (name, _, code) in call_all(&mut c, &made.agent_prn).await {
        assert_eq!(code, Code::PermissionDenied, "{name}");
    }
}

/// An unknown id, a hosted id and an id under the wrong org all give the same answer. The check asks
/// IAM about the nil org, so the answer does not tell which ids exist.
#[tokio::test]
async fn an_unknown_and_a_hosted_id_give_the_answer_of_a_refusal() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_agent(&db, org(), u(0x700), "m", "i", &[]).await;
    let made = registered(&mut serve(&db, key(MANAGE)).await, "support").await;
    let external: Uuid = made.agent_prn.rsplit('/').next().unwrap().parse().unwrap();
    for (what, id) in [
        ("unknown", AgentId::new(org(), u(0x999))),
        ("hosted", AgentId::new(org(), u(0x700))),
        ("another org", AgentId::new(u(0x600), external)),
    ] {
        let mut c = serve(&db, key(MANAGE)).await;
        let status = c.admin.get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: id.as_prn().canonical() })).await.unwrap_err();
        assert_eq!((status.code(), info(&status, "").0), (Code::PermissionDenied, reason(ErrorReason::Forbidden)), "{what}");
        let asked: Vec<_> = c.iam.self_query_args().into_iter().map(|(_, action, org)| (action, org)).collect();
        assert_eq!(
            asked,
            [("ManageExternalAgents".to_owned(), org_prn(Uuid::nil())), ("ReadAgents".to_owned(), org_prn(Uuid::nil()))],
            "{what}"
        );
        let status = c
            .admin
            .archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: id.as_prn().canonical() }))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "{what}");
    }
}

/// The two lists follow their own page tokens. The list of agents refuses a token of a hosted list.
#[tokio::test]
async fn the_lists_follow_their_page_tokens() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let made = [registered(&mut c, "a").await, registered(&mut c, "b").await];
    let list = |page_token: String| pb::ListExternalAgentsRequest {
        org_prn: org_prn(org()),
        page_size: 1,
        page_token,
        ..Default::default()
    };
    let first = c.admin.list_external_agents(req(list(String::new()))).await.unwrap().into_inner();
    let second = c.admin.list_external_agents(req(list(first.next_page_token.clone()))).await.unwrap().into_inner();
    assert_eq!((first.agents.len(), second.agents.len(), second.next_page_token.as_str()), (1, 1, ""));
    assert_ne!(first.agents[0].agent_prn, second.agents[0].agent_prn);

    let hosted = paigasus_agent_host::application::agents::page_token::encode(org(), false, u(1));
    let status = c.admin.list_external_agents(req(list(hosted))).await.unwrap_err();
    assert_eq!((status.code(), info(&status, "").0), (Code::InvalidArgument, reason(ErrorReason::InvalidCursor)));

    let agent_prn = made[0].agent_prn.clone();
    c.admin
        .set_external_agent_enabled(req(pb::SetExternalAgentEnabledRequest {
            agent_prn: agent_prn.clone(),
            enabled: false,
            version: None,
        }))
        .await
        .unwrap();
    let changes = |page_token: String| pb::ListAgentChangesRequest {
        agent_prn: agent_prn.clone(),
        page_size: 1,
        page_token,
    };
    let first = c.admin.list_agent_changes(req(changes(String::new()))).await.unwrap().into_inner();
    let second = c.admin.list_agent_changes(req(changes(first.next_page_token))).await.unwrap().into_inner();
    assert_eq!((first.changes[0].version, second.changes[0].version, second.next_page_token.as_str()), (2, 1, ""));
}

/// Spec 6.1: a caller with only `ReadAgents` sees the address without its path.
#[tokio::test]
async fn a_read_only_caller_sees_no_path() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = registered(&mut serve(&db, key(MANAGE)).await, "support").await;
    let mut c = serve(&db, key(READ)).await;
    let read = c
        .admin
        .get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: made.agent_prn.clone() }))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    let listed = c
        .admin
        .list_external_agents(req(pb::ListExternalAgentsRequest {
            org_prn: org_prn(org()),
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner()
        .agents;
    assert_eq!(listed, std::slice::from_ref(&read));
    assert_eq!((read.url.as_str(), read.health_path.as_str(), read.address_redacted), ("https://agent.example.com:8443", "", true));
    let changes = c
        .admin
        .list_agent_changes(req(pb::ListAgentChangesRequest {
            agent_prn: made.agent_prn,
            ..Default::default()
        }))
        .await
        .unwrap()
        .into_inner()
        .changes;
    let url = changes[0].url_change.clone().expect("the mark");
    assert_eq!((url.new_origin.as_str(), url.new_url_sha256.as_str()), ("https://agent.example.com:8443", ""));
}

/// A request with the marker of the agent egress sidecar.
fn marked<T>(message: T) -> Request<T> {
    let mut request = req(message);
    request.metadata_mut().insert("paigasus-agent-egress", MetadataValue::from_static("1"));
    request
}

/// Spec 6.3 refuses `ManageExternalAgents` for agent egress. So a marked read counts only
/// `ReadAgents`, and its view is the reduced one, also for a key that holds the two actions.
#[tokio::test]
async fn a_marked_read_uses_only_read_agents() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(&["ManageExternalAgents", "ReadAgents"])).await;
    let made = registered(&mut c, "support").await;
    let get = || pb::GetExternalAgentRequest { agent_prn: made.agent_prn.clone() };
    let list = || pb::ListExternalAgentsRequest {
        org_prn: org_prn(org()),
        ..Default::default()
    };
    let changes = || pb::ListAgentChangesRequest {
        agent_prn: made.agent_prn.clone(),
        ..Default::default()
    };
    let full = c.admin.get_external_agent(req(get())).await.unwrap().into_inner().agent.unwrap();
    assert_eq!((full.url.as_str(), full.address_redacted), (URL, false), "with no marker");

    let read = c.admin.get_external_agent(marked(get())).await.unwrap().into_inner().agent.unwrap();
    assert_eq!((read.url.as_str(), read.health_path.as_str(), read.address_redacted), ("https://agent.example.com:8443", "", true));
    let listed = c.admin.list_external_agents(marked(list())).await.unwrap().into_inner().agents;
    assert_eq!(listed, [read]);
    let change = c.admin.list_agent_changes(marked(changes())).await.unwrap().into_inner().changes.remove(0);
    let url = change.url_change.expect("the mark");
    assert_eq!((url.new_origin.as_str(), url.new_url_sha256.as_str()), ("https://agent.example.com:8443", ""));

    let mut c = serve(&db, key(MANAGE)).await;
    assert_eq!(c.admin.get_external_agent(marked(get())).await.unwrap_err().code(), Code::PermissionDenied);
    assert_eq!(c.admin.list_external_agents(marked(list())).await.unwrap_err().code(), Code::PermissionDenied);
    assert_eq!(c.admin.list_agent_changes(marked(changes())).await.unwrap_err().code(), Code::PermissionDenied);
}

/// Criterion 2 and spec 16: each refused value names its field, and nothing is stored.
#[tokio::test]
async fn a_registration_refuses_a_bad_value() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let bad = |change: fn(&mut pb::RegisterExternalAgentRequest)| {
        let mut r = register("support");
        change(&mut r);
        r
    };
    for (field, request) in [
        ("url", bad(|r| r.url = "https://user:pw@agent.example.com/".to_owned())),
        ("url", bad(|r| r.url = "https://agent.example.com/?key=secret".to_owned())),
        ("url", bad(|r| r.url = "https://agent.example.com/#part".to_owned())),
        ("label", bad(|r| r.label = "MCP".to_owned())),
        ("label", bad(|r| r.label = "a b".to_owned())),
        ("protocol", bad(|r| r.protocol = 0)),
        ("protocol", bad(|r| r.protocol = 99)),
        ("protocol_version", bad(|r| r.protocol_version = "1".to_owned())),
        ("entry_paths", bad(|r| r.entry_paths = vec![pb::AgentEntryPath::AgentCall.into()])),
        ("entry_paths", bad(|r| r.entry_paths = vec![pb::AgentEntryPath::Inbox.into()])),
        ("entry_paths", bad(|r| r.entry_paths = vec![0])),
        ("entry_paths", bad(|r| r.entry_paths = vec![99])),
        ("health_path", bad(|r| r.health_path = "//other.example.com/".to_owned())),
        ("description", bad(|r| r.description = "a".repeat(513))),
    ] {
        let status = c.admin.register_external_agent(req(request)).await.expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}");
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some(field.to_owned())));
        assert!(!status.message().contains("secret") && !status.message().contains("pw"), "{}", status.message());
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 0);
}

/// Criterion 3 at the API, and the limit of the org.
#[tokio::test]
async fn a_taken_label_and_the_limit_have_their_own_answers() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let first = registered(&mut c, "Support").await;
    let status = c.admin.register_external_agent(req(register("support"))).await.unwrap_err();
    assert_eq!((status.code(), info(&status, "").0), (Code::AlreadyExists, reason(ErrorReason::AgentNameTaken)));
    registered(&mut c, "second").await;
    let status = c.admin.register_external_agent(req(register("third"))).await.unwrap_err();
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(info(&status, "limit"), (reason(ErrorReason::ExternalAgentLimitReached), Some("2".to_owned())));
    c.admin.archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: first.agent_prn })).await.unwrap();
    registered(&mut c, "support").await;
}

async fn routes(c: &mut Clients, accepts_sealed_credentials: bool) -> Result<Vec<pb::AgentRoute>, Status> {
    c.routes
        .list_agent_routes(req(pb::ListAgentRoutesRequest {
            org_prn: org_prn(org()),
            accepts_sealed_credentials,
        }))
        .await
        .map(|r| r.into_inner().routes)
}

/// Spec 6.2: only the IAM decision counts. A key of a different org with the grant reads the
/// routes. A caller with no `ReadAgentRoutes` gets a refusal, also with the other actions.
#[tokio::test]
async fn the_routes_need_read_agent_routes_and_no_key_scope() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut admin = serve(&db, key(MANAGE)).await;
    let made = registered(&mut admin, "support").await;
    let off = registered(&mut admin, "off").await;
    admin
        .admin
        .set_external_agent_enabled(req(pb::SetExternalAgentEnabledRequest {
            agent_prn: off.agent_prn,
            enabled: false,
            version: None,
        }))
        .await
        .unwrap();

    let mut gateway = serve(&db, key(ROUTES).with_key_scope(&org_prn(u(0x600)))).await;
    let found = routes(&mut gateway, false).await.expect("the grant is the control");
    assert_eq!(gateway.iam.self_query_args(), [(principal_prn(u(0x10)), "ReadAgentRoutes".to_owned(), org_prn(org()))]);
    let want = pb::AgentRoute {
        agent_prn: made.agent_prn,
        label: made.label,
        description: made.description,
        url: made.url,
        protocol: made.protocol,
        protocol_version: made.protocol_version,
        route_generation: 1,
        entry_paths: made.entry_paths,
        allow_system_messages: false,
        sealed_credential: None,
        credential_result: pb::AgentCredentialResult::NotKnown.into(),
    };
    assert_eq!(found, [want], "the disabled agent is not there");

    for actions in [MANAGE, READ, &["ManageAgents"]] {
        let status = routes(&mut serve(&db, key(actions)).await, false).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "{actions:?}");
    }
    let status = routes(&mut serve(&db, key(ROUTES).self_query_outage()).await, false).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
}

async fn route_changes(c: &mut Clients, epoch: &str, after_seq: i64) -> Result<pb::ListAgentRouteChangesResponse, Status> {
    let request = pb::ListAgentRouteChangesRequest { epoch: epoch.to_owned(), after_seq };
    Ok(c.routes.list_agent_route_changes(req(request)).await?.into_inner())
}

/// The gateway for the change feed. The scope of the key is one organization, because no API key has
/// the Root scope.
fn feed_reader() -> StubIam {
    StubIam::api_key(u(0x20)).granting_at_root(ROUTES).with_key_scope(&org_prn(org()))
}

/// SMA-1175: the routes carry the epoch and the last change number of their snapshot.
#[tokio::test]
async fn list_agent_routes_returns_the_epoch_and_the_head() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(ROUTES)).await;
    let list = || pb::ListAgentRoutesRequest {
        org_prn: org_prn(org()),
        accepts_sealed_credentials: false,
    };
    let empty = c.routes.list_agent_routes(req(list())).await.expect("the routes").into_inner();
    assert_eq!((empty.routes.len(), empty.as_of_seq), (0, 0));
    assert!(Uuid::parse_str(&empty.epoch).is_ok(), "{}", empty.epoch);

    register_external(&db, &AgentId::new(org(), u(1)), "a").await;
    register_external(&db, &AgentId::new(u(0x600), u(2)), "other").await;
    let found = c.routes.list_agent_routes(req(list())).await.expect("the routes").into_inner();
    assert_eq!((found.routes.len(), found.as_of_seq, found.epoch), (1, 2, empty.epoch), "the head is over all organizations");
}

/// SMA-1175: the change feed is over all organizations, so only the grant at Root permits it.
#[tokio::test]
async fn list_agent_route_changes_needs_the_grant_at_root() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, feed_reader()).await;
    route_changes(&mut c, "", 0).await.expect("the grant at Root");
    assert_eq!(c.iam.self_query_args(), [(principal_prn(u(0x20)), "ReadAgentRoutes".to_owned(), ROOT_PRN.to_owned())]);

    let others = StubIam::api_key(u(0x20)).granting_at_root(&["ManageExternalAgents", "ReadAgents", "ReportAgentObservations"]);
    for iam in [key(ROUTES), others] {
        let status = route_changes(&mut serve(&db, iam).await, "", 0).await.expect_err("no right");
        assert_eq!(status.code(), Code::PermissionDenied);
    }
    let status = route_changes(&mut serve(&db, feed_reader().self_query_outage()).await, "", 0).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
}

/// SMA-1175: after a cursor, the answer names each organization that changed, with its numbers.
#[tokio::test]
async fn list_agent_route_changes_returns_the_changed_orgs_after_the_cursor() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register_external(&db, &AgentId::new(u(0x700), u(1)), "before").await;
    let mut c = serve(&db, feed_reader()).await;

    // No cursor: a reset with the head, and no changes.
    let first = route_changes(&mut c, "", 0).await.expect("no cursor");
    assert_eq!((first.next_seq, first.changes.clone(), first.complete, first.reset), (1, Vec::new(), true, true));

    register_external(&db, &AgentId::new(org(), u(2)), "a").await;
    register_external(&db, &AgentId::new(u(0x600), u(3)), "b").await;
    let next = route_changes(&mut c, &first.epoch, first.next_seq).await.expect("the changes");
    let row = |org, seq| pb::AgentRouteOrgChange {
        org_prn: org_prn(org),
        seq,
        route_seq: seq,
    };
    assert_eq!(
        next,
        pb::ListAgentRouteChangesResponse {
            epoch: first.epoch,
            next_seq: 3,
            changes: vec![row(org(), 2), row(u(0x600), 3)],
            complete: true,
            reset: false,
        }
    );
}

#[tokio::test]
async fn a_cursor_that_is_no_uuid_is_invalid() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, feed_reader()).await;
    let status = route_changes(&mut c, "not-a-uuid", 0).await.expect_err("a bad epoch");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("epoch".to_owned())));
}

/// `ListAgentRouteChanges` is not a call of a sandbox. The refusal comes before IAM.
#[tokio::test]
async fn the_changes_call_is_refused_for_a_caller_with_the_egress_marker() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, feed_reader()).await;
    let status = c.routes.list_agent_route_changes(marked(pb::ListAgentRouteChangesRequest::default())).await.expect_err("a marked call");
    assert_eq!(status.code(), Code::PermissionDenied);
    assert!(c.iam.calls().is_empty(), "{:?}", c.iam.calls());
}

/// SMA-1047: the answers of the admin and of the gateway show the stored credential result.
#[tokio::test]
async fn an_answer_holds_the_credential_result() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let refused = AgentId::new(org(), u(1));
    let untouched = AgentId::new(org(), u(2));
    let accepted = AgentId::new(org(), u(3));
    register_external(&db, &refused, "a").await;
    db.execute_unprepared("UPDATE agent_observation SET credential_result = 'refused', credential_checked_at = 'epoch'::timestamptz + interval '1000 seconds'")
        .await
        .expect("store a result");
    register_external(&db, &untouched, "b").await;
    register_external(&db, &accepted, "c").await;
    db.execute_unprepared(&format!(
        "UPDATE agent_observation SET credential_result = 'accepted', credential_checked_at = now() WHERE agent_id = '{}'",
        accepted.uuid()
    ))
    .await
    .expect("store a result");

    let mut admin = serve(&db, key(MANAGE)).await;
    let mut observations = Vec::new();
    for id in [&refused, &untouched, &accepted] {
        let request = pb::GetExternalAgentRequest { agent_prn: id.as_prn().canonical() };
        let agent = admin.admin.get_external_agent(req(request)).await.expect("get").into_inner().agent.expect("the agent");
        observations.push(agent.observation.expect("the observation"));
    }
    assert_eq!(observations[0].credential_result, i32::from(pb::AgentCredentialResult::Refused));
    assert_eq!(observations[0].credential_check_time.as_ref().map(|t| t.seconds), Some(1000));
    assert_eq!(observations[1].credential_result, i32::from(pb::AgentCredentialResult::NotKnown));
    assert_eq!(observations[1].credential_check_time, None);
    assert_eq!(observations[2].credential_result, i32::from(pb::AgentCredentialResult::Accepted));

    let found = routes(&mut serve(&db, key(ROUTES)).await, false).await.expect("the routes");
    assert_eq!(found.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert_eq!((found[0].credential_result, found[0].route_generation), (i32::from(pb::AgentCredentialResult::Refused), 1));
    assert_eq!(found[1].credential_result, i32::from(pb::AgentCredentialResult::NotKnown));
    assert_eq!(found[2].credential_result, i32::from(pb::AgentCredentialResult::Accepted));
}

/// SMA-1045 spec 5.2: a gateway that does not ask for sealed credentials does not get an agent with a
/// credential. So it never calls that agent with no credential. The host counts the agent that it
/// leaves out.
#[tokio::test]
async fn a_route_with_a_credential_needs_the_flag() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    register_external(&db, &AgentId::new(org(), u(1)), "plain").await;
    PgExternalAgentRegistry::new(db.clone())
        .register(&AgentId::new(org(), u(2)), "sealed", &external_fields(), Some(&blob(9)), 500, &key_author())
        .await
        .expect("register an agent with a credential");
    let mut c = serve(&db, key(ROUTES)).await;

    // The server task runs on this thread, so the local recorder gets its counters.
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let mut total = 0;
    // A snapshot takes the value of each counter, so keep the sum.
    let mut skipped = move || {
        total += snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, ..)| key.key().name() == paigasus_observability::names::AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL)
            .map(|(.., value)| match value {
                DebugValue::Counter(n) => n,
                other => panic!("not a counter: {other:?}"),
            })
            .sum::<u64>();
        total
    };
    let labels = |routes: &[pb::AgentRoute]| routes.iter().map(|r| r.label.clone()).collect::<Vec<_>>();

    let old = routes(&mut c, false).await.expect("an old gateway");
    assert_eq!(labels(&old), ["plain"]);
    assert_eq!(skipped(), 1, "one agent, one answer");
    let new = routes(&mut c, true).await.expect("a new gateway");
    assert_eq!(labels(&new), ["plain", "sealed"]);
    assert_eq!(new[0].sealed_credential, None);
    assert_eq!(
        new[1].sealed_credential,
        Some(pb::SealedAgentCredential {
            blob: vec![9; 58].into(),
            generation: 1
        })
    );
    assert_eq!(skipped(), 1, "the new gateway loses no route");
}

/// Criterion 6: the message of a route has exactly these fields. A new field needs a change here, so
/// a field for the instructions, the model or the framework cannot arrive without a decision.
#[test]
fn a_route_has_no_field_for_the_instructions_the_model_or_the_framework() {
    let pb::AgentRoute {
        agent_prn: _,
        label: _,
        description: _,
        url: _,
        protocol: _,
        protocol_version: _,
        route_generation: _,
        entry_paths: _,
        allow_system_messages: _,
        // SMA-1045: a blob that only the gateway can open.
        sealed_credential: _,
        // SMA-1047: the last call result. It is no health state: the reachability is not here. SMA-1050:
        // no detected, declared or effective framework is here.
        credential_result: _,
    } = pb::AgentRoute::default();
}

/// The private keys of the test gateway. Only the tests hold them. No double that the host gets has
/// one (SMA-1045 spec 5.7).
fn gateway_keys() -> KeyRing {
    KeyRing::new(vec![Zeroizing::new([7; 32]), Zeroizing::new([8; 32])]).expect("two keys")
}

/// The public keys of [`gateway_keys`], in the same order. They are constants, so a double of the host
/// builds no private key to get them.
const PUBLIC_KEYS: [[u8; 32]; 2] = [
    [
        19, 190, 79, 234, 234, 242, 4, 199, 253, 51, 88, 252, 156, 0, 114, 24, 129, 209, 116, 39, 129, 40, 34, 126, 198, 116, 243, 127, 127, 233, 123, 109,
    ],
    [
        49, 212, 171, 106, 206, 236, 150, 17, 55, 145, 112, 55, 147, 110, 96, 113, 111, 172, 87, 58, 254, 148, 217, 218, 132, 168, 2, 4, 72, 223, 193, 18,
    ],
];

fn public_keys() -> Vec<RecipientPublicKey> {
    PUBLIC_KEYS.map(RecipientPublicKey::from_bytes).to_vec()
}

#[test]
fn the_public_keys_belong_to_the_gateway_keys() {
    let ring = gateway_keys();
    let derived: Vec<_> = ring.ids().iter().map(|id| ring.public_key(id).expect("a key of the ring").clone()).collect();
    assert!(derived == public_keys());
}

/// Open a blob as the gateway does.
fn open(agent: &ExternalAgentRecord, generation: i64, url: &str, blob: &[u8]) -> Option<String> {
    let aad = AgentCredentialAad {
        org: agent.id.org(),
        agent_id: agent.id.uuid(),
        generation,
        url,
    };
    open_agent_credential(&gateway_keys(), &aad, blob).ok().map(|clear| clear.to_string())
}

/// The sealer that the host gets. It holds public keys only.
struct PublicSealer {
    db: DatabaseConnection,
    keys: Vec<RecipientPublicKey>,
    seals: AtomicUsize,
    /// SQL that runs during the first `times` seals: a different writer in the middle of a call.
    during: Option<(&'static str, usize)>,
    /// The number of seals after which the file holds the second key.
    new_key_after: usize,
}

impl PublicSealer {
    fn new(db: &DatabaseConnection) -> Self {
        Self {
            db: db.clone(),
            keys: public_keys(),
            seals: AtomicUsize::new(0),
            during: None,
            new_key_after: usize::MAX,
        }
    }

    fn during(mut self, sql: &'static str, times: usize) -> Self {
        self.during = Some((sql, times));
        self
    }

    fn seals(&self) -> usize {
        self.seals.load(Ordering::SeqCst)
    }

    fn key(&self) -> &RecipientPublicKey {
        &self.keys[usize::from(self.seals() >= self.new_key_after)]
    }
}

#[async_trait]
impl AgentCredentialSealer for PublicSealer {
    async fn seal(&self, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError> {
        let key = self.key();
        let n = self.seals.fetch_add(1, Ordering::SeqCst);
        if let Some((sql, times)) = self.during
            && n < times
        {
            self.db.execute_unprepared(sql).await.expect("the write in between");
        }
        seal_agent_credential(key, aad, secret).map_err(|_| SealerError::Seal)
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Ok(self.key().id())
    }
}

/// A key file that holds a new key at each read of the key id.
struct RestlessSealer {
    key: RecipientPublicKey,
    seals: AtomicUsize,
    reads: AtomicU64,
}

#[async_trait]
impl AgentCredentialSealer for RestlessSealer {
    async fn seal(&self, aad: &AgentCredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealerError> {
        self.seals.fetch_add(1, Ordering::SeqCst);
        seal_agent_credential(&self.key, aad, secret).map_err(|_| SealerError::Seal)
    }

    async fn recipient_key_id(&self) -> Result<KeyId, SealerError> {
        Ok(KeyId::from_bytes(self.reads.fetch_add(1, Ordering::SeqCst).to_be_bytes()))
    }
}

/// A second admin that changes the URL and the version of each agent.
const SECOND_ADMIN: &str = "UPDATE agent_external SET url = 'https://second-admin.example.com/'; UPDATE agent SET version = version + 1";
/// The effect of a reseal on the numbers.
const RESEAL: &str = "UPDATE agent_external SET credential_generation = credential_generation + 1";

/// The real registry, with a second admin and with a limit of the reads.
struct SpyRegistry {
    inner: PgExternalAgentRegistry,
    db: DatabaseConnection,
    /// When true, [`SECOND_ADMIN`] runs after each write that found a different generation. So the
    /// service then reads a row with a version that the caller did not see.
    second_admin: bool,
    /// Each later read of an agent fails.
    max_reads: usize,
    reads: AtomicUsize,
    /// The version of each write of a credential.
    versions: Mutex<Vec<Option<u64>>>,
}

impl SpyRegistry {
    fn new(db: &DatabaseConnection) -> Self {
        Self {
            inner: PgExternalAgentRegistry::new(db.clone()),
            db: db.clone(),
            second_admin: false,
            max_reads: usize::MAX,
            reads: AtomicUsize::new(0),
            versions: Mutex::new(Vec::new()),
        }
    }

    async fn after_write(&self, version: Option<u64>, result: Result<WrittenAgent, RegistryError>) -> Result<WrittenAgent, RegistryError> {
        self.versions.lock().unwrap().push(version);
        if self.second_admin && result == Err(RegistryError::AgentCredentialChanged) {
            self.db.execute_unprepared(SECOND_ADMIN).await.expect("the write of the second admin");
        }
        result
    }
}

#[async_trait]
impl ExternalAgentRegistry for SpyRegistry {
    async fn register(&self, id: &AgentId, label: &str, fields: &ExternalAgentFields, credential: Option<&SealedBlob>, max_active: u32, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.inner.register(id, label, fields, credential, max_active, author).await
    }

    async fn get(&self, id: Uuid) -> Result<Option<ExternalAgentRecord>, RegistryError> {
        if self.reads.fetch_add(1, Ordering::SeqCst) >= self.max_reads {
            return Err(RegistryError::Store("a read too many".to_owned()));
        }
        self.inner.get(id).await
    }

    async fn list(&self, org: Uuid, include_archived: bool, page: PageRequest) -> Result<Page<ExternalAgentRecord>, RegistryError> {
        self.inner.list(org, include_archived, page).await
    }

    async fn update(&self, id: &AgentId, version: Option<u64>, patch: &ExternalAgentPatch, credential: &CredentialChange, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.after_write(version, self.inner.update(id, version, patch, credential, author).await).await
    }

    async fn set_credential(&self, id: &AgentId, version: u64, credential: &NewCredential, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.after_write(Some(version), self.inner.set_credential(id, version, credential, author).await).await
    }

    async fn clear_credential(&self, id: &AgentId, version: u64, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.inner.clear_credential(id, version, author).await
    }

    async fn set_declared_framework(&self, id: &AgentId, version: u64, framework: Option<&str>, author: &ChangeAuthor) -> Result<ExternalAgentRecord, RegistryError> {
        self.inner.set_declared_framework(id, version, framework, author).await
    }

    async fn archive(&self, id: &AgentId, author: &ChangeAuthor) -> Result<WrittenAgent, RegistryError> {
        self.inner.archive(id, author).await
    }

    async fn changes(&self, id: &AgentId, page: PageRequest) -> Result<Page<ChangeRecord>, RegistryError> {
        self.inner.changes(id, page).await
    }

    async fn routes(&self, org: Uuid) -> Result<RouteSnapshot, RegistryError> {
        self.inner.routes(org).await
    }

    async fn route_changes(&self, cursor: Option<RouteCursor>, limit: u32) -> Result<RouteChanges, RegistryError> {
        self.inner.route_changes(cursor, limit).await
    }

    async fn reseal_candidates(&self, header: Option<[u8; 9]>, after: Option<Uuid>, limit: u32) -> Result<Vec<ResealCandidate>, RegistryError> {
        self.inner.reseal_candidates(header, after, limit).await
    }

    async fn reseal_credential(&self, write: &ResealWrite, author: &ChangeAuthor) -> Result<(i64, RouteStamp), RegistryError> {
        self.inner.reseal_credential(write, author).await
    }

    async fn claim_probes(&self, kind: ProbeKind, max: u32, timing: ProbeTiming) -> Result<ProbeClaim, RegistryError> {
        self.inner.claim_probes(kind, max, timing).await
    }

    async fn report_health(&self, report: &HealthReport) -> Result<bool, RegistryError> {
        self.inner.report_health(report).await
    }

    async fn report_credential(&self, report: &CredentialReport) -> Result<StoredCredentialReport, RegistryError> {
        self.inner.report_credential(report).await
    }

    async fn report_framework(&self, report: &FrameworkReport, period: Duration) -> Result<bool, RegistryError> {
        self.inner.report_framework(report, period).await
    }
}

fn set_request(agent_prn: &str, version: i64, bearer: &str) -> pb::SetExternalAgentCredentialRequest {
    pb::SetExternalAgentCredentialRequest {
        agent_prn: agent_prn.to_owned(),
        version,
        credential: Some(pb::AgentCredentialSecret { bearer: bearer.to_owned() }),
    }
}

fn clear_request(agent_prn: &str, version: i64) -> pb::ClearExternalAgentCredentialRequest {
    pb::ClearExternalAgentCredentialRequest {
        agent_prn: agent_prn.to_owned(),
        version,
    }
}

async fn set(c: &mut Clients, agent_prn: &str, version: i64, bearer: &str) -> Result<pb::ExternalAgent, Status> {
    let answer = c.admin.set_external_agent_credential(req(set_request(agent_prn, version, bearer))).await?;
    Ok(answer.into_inner().agent.expect("the agent"))
}

async fn clear(c: &mut Clients, agent_prn: &str, version: i64) -> Result<pb::ExternalAgent, Status> {
    let answer = c.admin.clear_external_agent_credential(req(clear_request(agent_prn, version))).await?;
    Ok(answer.into_inner().agent.expect("the agent"))
}

/// The stored row, with the blob.
async fn stored(db: &DatabaseConnection, agent_prn: &str) -> ExternalAgentRecord {
    let id = agent_prn.rsplit('/').next().unwrap().parse().unwrap();
    PgExternalAgentRegistry::new(db.clone()).get(id).await.expect("a read").expect("the agent")
}

fn blob_of(record: &ExternalAgentRecord) -> Vec<u8> {
    record.credential_blob.as_ref().expect("a stored blob").as_bytes().to_vec()
}

/// SMA-1045 spec 5.1 and 5.4: the blob is bound to the org, the agent, the generation and the stored
/// form of the URL.
#[tokio::test]
async fn a_set_credential_opens_with_the_context_of_the_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let request = pb::RegisterExternalAgentRequest {
        url: "HTTPS://Agent.Example.com:443/run".to_owned(),
        ..register("support")
    };
    let made = c.admin.register_external_agent(req(request)).await.unwrap().into_inner().agent.unwrap();
    assert!(!made.credential_set);

    let agent = set(&mut c, &made.agent_prn, 1, "first").await.expect("a set");
    assert_eq!((agent.credential_set, agent.version, agent.route_generation), (true, 2, 2));
    let row = stored(&db, &made.agent_prn).await;
    let first = blob_of(&row);
    assert_eq!(row.credential_generation, 1);
    assert_eq!(open(&row, 1, "https://agent.example.com/run", &first).as_deref(), Some("first"));
    assert_eq!(open(&row, 1, "HTTPS://Agent.Example.com:443/run", &first), None, "the text of the caller");

    let agent = set(&mut c, &made.agent_prn, 2, "second").await.expect("a second set");
    assert_eq!((agent.credential_set, agent.version), (true, 3));
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!(row.credential_generation, 2);
    assert_eq!(open(&row, 2, &row.fields.url, &blob_of(&row)).as_deref(), Some("second"));
    assert_eq!(open(&row, 2, &row.fields.url, &first), None, "the old blob");
}

#[tokio::test]
async fn a_blob_of_one_agent_does_not_open_for_a_second_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = [registered(&mut c, "a").await, registered(&mut c, "b").await];
    for agent in &made {
        set(&mut c, &agent.agent_prn, 1, "value").await.expect("a set");
    }
    let (a, b) = (stored(&db, &made[0].agent_prn).await, stored(&db, &made[1].agent_prn).await);
    assert_eq!((a.fields.url.as_str(), a.credential_generation), (b.fields.url.as_str(), b.credential_generation));
    assert_eq!(open(&a, 1, URL, &blob_of(&a)).as_deref(), Some("value"));
    assert_eq!(open(&b, 1, URL, &blob_of(&a)), None);
}

/// Spec 5.4: a reseal raises only the generation of the credential.
#[tokio::test]
async fn a_reseal_between_the_read_and_the_write_is_not_lost() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db).during(RESEAL, 1));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    set(&mut c, &made.agent_prn, 1, "value").await.expect("a set");
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!((sealer.seals(), row.credential_generation), (2, 2));
    assert_eq!(open(&row, 2, URL, &blob_of(&row)).as_deref(), Some("value"));

    let sealer = Arc::new(PublicSealer::new(&db).during(RESEAL, usize::MAX));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let status = set(&mut c, &made.agent_prn, 2, "other").await.expect_err("a reseal in each try");
    assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)));
    let after = stored(&db, &made.agent_prn).await;
    assert_eq!((sealer.seals(), after.version, blob_of(&after)), (3, 2, blob_of(&row)), "nothing is stored");
}

/// A second admin changes the URL during the seal. The first write finds the new version, so there is
/// no second try. `a_second_try_sends_the_version_of_the_caller` tests the version of a second try.
#[tokio::test]
async fn a_url_change_during_a_set_is_a_version_mismatch() {
    const NEW_URL: &str = "UPDATE agent_external SET url = 'https://other.example.com/', credential_generation = credential_generation + 1; UPDATE agent SET version = version + 1";
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db).during(NEW_URL, 1));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    let status = set(&mut c, &made.agent_prn, 1, "value").await.expect_err("a new URL");
    assert_eq!(info(&status, "version"), (reason(ErrorReason::AgentVersionMismatch), Some("2".to_owned())));
    assert_eq!((sealer.seals(), stored(&db, &made.agent_prn).await.credential_blob), (1, None));
}

/// Spec 5.4: the key file changes after the seal and before the write.
#[tokio::test]
async fn a_key_that_changes_after_the_seal_is_used() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer {
        new_key_after: 1,
        ..PublicSealer::new(&db)
    });
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    set(&mut c, &made.agent_prn, 1, "value").await.expect("a set");
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!((sealer.seals(), blob_key_id(&blob_of(&row))), (2, Some(sealer.keys[1].id())));
    assert_eq!(open(&row, 1, URL, &blob_of(&row)).as_deref(), Some("value"));
}

/// Spec 5.4: the limit of the seals for a key file that does not stop changing.
#[tokio::test]
async fn a_key_that_changes_at_each_read_is_refused_after_three_seals() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(RestlessSealer {
        key: public_keys().remove(0),
        seals: AtomicUsize::new(0),
        reads: AtomicU64::new(0),
    });
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    let status = set(&mut c, &made.agent_prn, 1, "value").await.expect_err("a new key at each read");
    assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)));
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!((sealer.seals.load(Ordering::SeqCst), row.version, row.credential_blob), (3, 1, None));
}

/// Spec 5.4: after the last try there is no more read. So a failure of that read cannot hide the
/// answer.
#[tokio::test]
async fn the_last_refused_try_does_not_read_the_agent_again() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    // One read for the right, and one before each of the two further tries.
    let registry = Arc::new(SpyRegistry {
        max_reads: 3,
        ..SpyRegistry::new(&db)
    });
    let sealer = Arc::new(PublicSealer::new(&db).during(RESEAL, usize::MAX));
    let mut c = serve_registry(registry.clone(), key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    let status = set(&mut c, &made.agent_prn, 1, "value").await.expect_err("a reseal in each try");
    assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)));
    assert_eq!((sealer.seals(), registry.reads.load(Ordering::SeqCst)), (3, 3));
}

/// Spec 5.3: a second try sends the version of the caller, not the version of the row that the
/// service read again. With the version of the row, the credential goes to a URL that the caller did
/// not see, or the update removes the URL of the second admin.
#[tokio::test]
async fn a_second_try_sends_the_version_of_the_caller() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for (label, url) in [("set", None), ("update", Some(OTHER_URL))] {
        let registry = Arc::new(SpyRegistry {
            second_admin: true,
            ..SpyRegistry::new(&db)
        });
        let sealer = Arc::new(PublicSealer::new(&db).during(RESEAL, 1));
        let mut c = serve_registry(registry.clone(), key(MANAGE), sealer).await;
        let made = registered(&mut c, label).await;
        let answer = match url {
            Some(_) => update(&mut c, url_request(&made.agent_prn, 1, url, Some(New(secret("value"))))).await,
            None => set(&mut c, &made.agent_prn, 1, "value").await,
        };
        assert_eq!(*registry.versions.lock().unwrap(), [Some(1), Some(1)], "{label}");
        let status = answer.expect_err("the version of the second admin");
        assert_eq!(info(&status, "version"), (reason(ErrorReason::AgentVersionMismatch), Some("2".to_owned())), "{label}");
        let row = stored(&db, &made.agent_prn).await;
        assert_eq!((row.fields.url.as_str(), row.credential_blob), ("https://second-admin.example.com/", None), "{label}");
    }
}

#[tokio::test]
async fn a_set_needs_the_setting_and_a_clear_does_not() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let made = {
        let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
        let made = registered(&mut c, "support").await;
        set(&mut c, &made.agent_prn, 1, "value").await.expect("a set")
    };
    let dir = tempfile::tempdir().unwrap();
    let mut no_file = serve_with(&db, key(MANAGE), Arc::new(FileSealer::new(dir.path().join("missing")))).await;
    let status = set(&mut no_file, &made.agent_prn, 2, "other").await.expect_err("no key file");
    assert_eq!((status.code(), info(&status, "").0), (Code::Unavailable, reason(ErrorReason::AgentCredentialSealingFailed)));

    let mut c = serve(&db, key(MANAGE)).await;
    let status = set(&mut c, &made.agent_prn, 2, "other").await.expect_err("no setting");
    assert_eq!((status.code(), info(&status, "").0), (Code::FailedPrecondition, reason(ErrorReason::AgentCredentialNotConfigured)));
    for status in [set(&mut c, &made.agent_prn, 1, "other").await, clear(&mut c, &made.agent_prn, 1).await] {
        let status = status.expect_err("an old version");
        assert_eq!(info(&status, "version"), (reason(ErrorReason::AgentVersionMismatch), Some("2".to_owned())));
    }
    assert!(stored(&db, &made.agent_prn).await.credential_blob.is_some(), "no refused call changed the credential");

    let cleared = clear(&mut c, &made.agent_prn, 2).await.expect("a clear");
    assert_eq!((cleared.credential_set, cleared.version), (false, 3));
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!((row.credential_blob, row.credential_generation), (None, 1));

    c.admin
        .archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: made.agent_prn.clone() }))
        .await
        .unwrap();
    for status in [set(&mut c, &made.agent_prn, 3, "other").await, clear(&mut c, &made.agent_prn, 3).await] {
        let status = status.expect_err("an archived agent");
        assert_eq!((status.code(), info(&status, "").0), (Code::FailedPrecondition, reason(ErrorReason::AgentArchived)));
    }
}

/// Spec 5.3. The refusal comes before the seal, and a request with no credential message is one.
#[tokio::test]
async fn a_set_refuses_a_bad_value() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    let none = pb::SetExternalAgentCredentialRequest {
        credential: None,
        ..set_request(&made.agent_prn, 1, "")
    };
    for request in [none, set_request(&made.agent_prn, 1, ""), set_request(&made.agent_prn, 1, "Bearer CANARY-1045")] {
        let status = c.admin.set_external_agent_credential(req(request)).await.expect_err("a bad value");
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("credential".to_owned())));
        assert!(!format!("{status:?}").contains("CANARY"), "{status:?}");
    }
    assert_eq!((sealer.seals(), stored(&db, &made.agent_prn).await.version), (0, 1));

    // The right comes before the check of the value.
    let mut reader = serve_with(&db, key(READ), sealer).await;
    let status = set(&mut reader, &made.agent_prn, 1, "a b").await.expect_err("no right");
    assert_eq!((status.code(), info(&status, "").0), (Code::PermissionDenied, reason(ErrorReason::Forbidden)));
}

/// `text` does not hold the ciphertext as a byte list, as hex, or as the `b"\x.."` text that the
/// `Debug` of `Bytes` prints.
fn assert_no_blob(text: &str, blob: &[u8]) {
    let part = &blob[42..50];
    let bytes_debug = |bytes: &[u8]| {
        let message = pb::SealedAgentCredential {
            blob: bytes.to_vec().into(),
            generation: 0,
        };
        format!("{:?}", message.blob)
    };
    let escaped = bytes_debug(part);
    let escaped = escaped.strip_prefix("b\"").and_then(|t| t.strip_suffix('"')).expect("the text of `Bytes`");
    assert!(bytes_debug(blob).contains(escaped), "the search text is a part of the text of the full blob");
    let list = format!("{part:?}");
    let hex: String = part.iter().map(|b| format!("{b:02x}")).collect();
    for form in [list.trim_matches(['[', ']']), &hex, escaped] {
        assert!(!text.contains(form), "{form} in {text}");
    }
}

/// No log line holds the value or the blob, also at TRACE. The server and the client run on this
/// thread, so the capture sees each line of both.
#[tokio::test]
async fn no_log_line_of_a_set_holds_the_value_or_the_blob() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    let made = registered(&mut c, "support").await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    set(&mut c, &made.agent_prn, 1, "CANARY-1045").await.expect("a set");
    set(&mut c, &made.agent_prn, 2, "CANARY 1045").await.expect_err("a bad value");
    let row = stored(&db, &made.agent_prn).await;
    let text = logs.text();
    assert!(text.contains("SetExternalAgentCredential") && text.contains("credential_generation=1"), "{text}");
    assert!(!text.contains("CANARY"), "{text}");
    assert_no_blob(&text, &blob_of(&row));
}

/// The agent egress sidecar marks each request of a sandbox. The refusal comes before IAM.
#[tokio::test]
async fn a_marked_credential_write_is_refused_before_iam() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db));
    let made = {
        let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
        let made = registered(&mut c, "support").await;
        set(&mut c, &made.agent_prn, 1, "value").await.expect("a set")
    };
    let before = stored(&db, &made.agent_prn).await;
    let mut c = serve_with(&db, key(MANAGE), sealer).await;
    let answers = [
        c.admin.set_external_agent_credential(marked(set_request(&made.agent_prn, 2, "other"))).await.map(drop),
        c.admin.clear_external_agent_credential(marked(clear_request(&made.agent_prn, 2))).await.map(drop),
    ];
    for answer in answers {
        assert_eq!(answer.expect_err("a marked write").code(), Code::PermissionDenied);
    }
    assert!(c.iam.calls().is_empty(), "{:?}", c.iam.calls());
    assert_eq!(stored(&db, &made.agent_prn).await, before);
}

fn secret(bearer: &str) -> pb::AgentCredentialSecret {
    pb::AgentCredentialSecret { bearer: bearer.to_owned() }
}

/// An update of the URL and of the credential.
fn url_request(agent_prn: &str, version: i64, url: Option<&str>, credential_change: Option<WireChange>) -> pb::UpdateExternalAgentRequest {
    pb::UpdateExternalAgentRequest {
        agent_prn: agent_prn.to_owned(),
        version,
        url: url.map(str::to_owned),
        credential_change,
        ..Default::default()
    }
}

async fn update(c: &mut Clients, request: pb::UpdateExternalAgentRequest) -> Result<pb::ExternalAgent, Status> {
    Ok(c.admin.update_external_agent(req(request)).await?.into_inner().agent.expect("the agent"))
}

/// The change record of an agent: the action and the changed fields, newest first.
async fn change_rows(c: &mut Clients, agent_prn: &str) -> Vec<(i32, Vec<String>)> {
    let request = pb::ListAgentChangesRequest {
        agent_prn: agent_prn.to_owned(),
        ..Default::default()
    };
    let changes = c.admin.list_agent_changes(req(request)).await.expect("the changes").into_inner().changes;
    changes.into_iter().map(|c| (c.action, c.changed_fields)).collect()
}

/// A URL that no test agent has at its registration.
const OTHER_URL: &str = "https://other.example.com/run";

/// SMA-1045 spec 5.3: the table of an update with a URL change, and the effect on the numbers.
#[tokio::test]
async fn each_row_of_the_url_change_table() {
    /// The result of a row.
    enum Want {
        Refused(ErrorReason),
        /// The clear value after the write, the credential generation, and the changed fields. No
        /// field means that the write changed nothing.
        Stored(Option<&'static str>, i64, &'static [&'static str]),
    }
    use Want::{Refused, Stored};
    const SAME_URL: &str = "HTTPS://AGENT.example.com:443/run";
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    let new = || Some(New(secret("new")));
    let decide = || Refused(ErrorReason::AgentCredentialDecisionRequired);
    let invalid = || Refused(ErrorReason::InvalidAgentField);
    let rows = [
        ("1", true, Some(OTHER_URL), None, decide()),
        ("1, remove = false", true, Some(OTHER_URL), Some(Remove(false)), decide()),
        ("2", true, Some(OTHER_URL), new(), Stored(Some("new"), 2, &["credential", "url"])),
        ("3", true, Some(OTHER_URL), Some(Remove(true)), Stored(None, 1, &["credential", "url"])),
        ("4, nothing", false, Some(OTHER_URL), None, Stored(None, 0, &["url"])),
        ("4, remove", false, Some(OTHER_URL), Some(Remove(true)), Stored(None, 0, &["url"])),
        ("5", false, Some(OTHER_URL), new(), Stored(Some("new"), 1, &["credential", "url"])),
        ("6, replace", true, Some(SAME_URL), new(), Stored(Some("new"), 2, &["credential"])),
        ("6, set", false, Some(SAME_URL), new(), Stored(Some("new"), 1, &["credential"])),
        ("6, clear", true, Some(SAME_URL), Some(Remove(true)), Stored(None, 1, &["credential"])),
        ("6, nothing to clear", false, Some(SAME_URL), Some(Remove(true)), Stored(None, 0, &[])),
        ("7, new, stored", true, None, new(), invalid()),
        ("7, new", false, None, new(), invalid()),
        ("7, remove, stored", true, None, Some(Remove(true)), invalid()),
        ("7, remove", false, None, Some(Remove(true)), invalid()),
    ];
    for (n, (row, had, url, change, want)) in (0x100_u128..).zip(rows) {
        let id = AgentId::new(org(), u(n));
        let prn = id.as_prn().canonical();
        register_external(&db, &id, &format!("agent-{n}")).await;
        if had {
            set(&mut c, &prn, 1, "old").await.expect("a set");
        }
        let before = stored(&db, &prn).await;
        let changes = change_rows(&mut c, &prn).await;
        let version = i64::try_from(before.version).unwrap();
        let answer = update(&mut c, url_request(&prn, version, url, change)).await;
        let after = stored(&db, &prn).await;
        let (clear, generation, changed) = match want {
            Refused(want) => {
                let status = answer.expect_err(row);
                assert_eq!((status.code(), info(&status, "").0), (Code::InvalidArgument, reason(want)), "{row}");
                assert_eq!(after, before, "{row}");
                assert_eq!(change_rows(&mut c, &prn).await, changes, "{row}");
                continue;
            }
            Stored(clear, generation, changed) => (clear, generation, changed),
        };
        let answer = answer.unwrap_or_else(|status| panic!("{row}: {status:?}"));
        let step = u64::from(!changed.is_empty());
        assert_eq!((after.version, after.route_generation), (before.version + step, before.route_generation + step), "{row}");
        assert_eq!((after.credential_generation, answer.credential_set), (generation, clear.is_some()), "{row}");
        let url = if url == Some(OTHER_URL) { OTHER_URL } else { support::external::URL };
        assert_eq!((after.fields.url.as_str(), answer.url.as_str()), (url, url), "{row}");
        assert_eq!(after.credential_blob.is_some(), clear.is_some(), "{row}");
        if clear.is_some() {
            let blob = blob_of(&after);
            assert_eq!(open(&after, generation, url, &blob).as_deref(), clear, "{row}");
            if url == OTHER_URL {
                assert_eq!(open(&after, generation, support::external::URL, &blob), None, "{row}: the old URL");
            }
        }
        let mut rows = change_rows(&mut c, &prn).await;
        if step == 1 {
            let changed = changed.iter().map(|f| (*f).to_owned()).collect();
            assert_eq!(rows.remove(0), (pb::AgentChangeAction::Update.into(), changed), "{row}");
        }
        assert_eq!(rows, changes, "{row}: no other new row");
    }
}

/// Spec 5.3: the console compares the typed text, and the host compares the parsed form.
#[tokio::test]
async fn the_same_url_in_a_different_case_is_a_set() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    let made = registered(&mut c, "support").await;
    let request = url_request(&made.agent_prn, 1, Some("HTTPS://AGENT.example.com:8443/run"), Some(New(secret("value"))));
    let agent = update(&mut c, request).await.expect("an update");
    assert_eq!((agent.version, agent.route_generation, agent.url.as_str(), agent.credential_set), (2, 2, URL, true));
    let rows = change_rows(&mut c, &made.agent_prn).await;
    assert_eq!(
        rows,
        [
            (pb::AgentChangeAction::Update.into(), vec!["credential".to_owned()]),
            (pb::AgentChangeAction::Register.into(), Vec::new())
        ]
    );
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!(open(&row, 1, URL, &blob_of(&row)).as_deref(), Some("value"));
}

/// Spec 5.3: the two credential RPCs change a credential with no URL in the request.
#[tokio::test]
async fn an_update_with_no_url_does_not_take_a_credential() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    set(&mut c, &made.agent_prn, 1, "value").await.expect("a set");
    let before = stored(&db, &made.agent_prn).await;
    let request = |change| pb::UpdateExternalAgentRequest {
        description: Some("changed".to_owned()),
        ..url_request(&made.agent_prn, 2, None, Some(change))
    };
    for change in [New(secret("CANARY-1045")), Remove(true)] {
        let status = update(&mut c, request(change)).await.expect_err("no URL");
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("credential".to_owned())));
        assert!(!format!("{status:?}").contains("CANARY"), "{status:?}");
        assert_eq!(stored(&db, &made.agent_prn).await, before);
    }
    assert_eq!(sealer.seals(), 1, "no refused update made a seal");

    let agent = update(&mut c, request(Remove(false))).await.expect("a false flag says nothing");
    assert_eq!((agent.description.as_str(), agent.version, agent.credential_set), ("changed", 3, true));
    assert_eq!(stored(&db, &made.agent_prn).await.credential_blob, before.credential_blob);
}

/// The order of the checks of an update and of a registration with a credential: the right, the
/// value, archived, the version, and then the seal. So a host with no setting gives the correct
/// answer.
#[tokio::test]
async fn the_checks_come_before_the_seal() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let made = registered(&mut c, "support").await;
    let request = |version, bearer: &str| url_request(&made.agent_prn, version, Some(OTHER_URL), Some(New(secret(bearer))));

    let mut reader = serve(&db, key(READ)).await;
    let status = update(&mut reader, request(7, "a b")).await.expect_err("no right");
    assert_eq!(status.code(), Code::PermissionDenied);
    let second = pb::RegisterExternalAgentRequest {
        credential: Some(secret("a b")),
        ..register("second")
    };
    let status = reader.admin.register_external_agent(req(second)).await.expect_err("no right");
    assert_eq!(status.code(), Code::PermissionDenied);

    for (version, bearer, want) in [
        (7, "a b", ErrorReason::InvalidAgentField),
        (7, "value", ErrorReason::AgentVersionMismatch),
        (1, "value", ErrorReason::AgentCredentialNotConfigured),
    ] {
        let status = update(&mut c, request(version, bearer)).await.expect_err("a refusal");
        assert_eq!(info(&status, "").0, reason(want));
    }
    let archive = pb::ArchiveExternalAgentRequest { agent_prn: made.agent_prn.clone() };
    c.admin.archive_external_agent(req(archive)).await.unwrap();
    let status = update(&mut c, request(7, "value")).await.expect_err("an archived agent");
    assert_eq!(info(&status, "").0, reason(ErrorReason::AgentArchived));
}

/// Spec 5.3 and 5.4.
#[tokio::test]
async fn a_register_with_a_credential() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let request = |bearer: &str| pb::RegisterExternalAgentRequest {
        credential: Some(secret(bearer)),
        ..register("support")
    };
    let mut c = serve(&db, key(MANAGE)).await;
    let status = c.admin.register_external_agent(req(request("value"))).await.expect_err("no setting");
    assert_eq!((status.code(), info(&status, "").0), (Code::FailedPrecondition, reason(ErrorReason::AgentCredentialNotConfigured)));

    let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    for bad in ["", "Bearer CANARY-1045"] {
        let status = c.admin.register_external_agent(req(request(bad))).await.expect_err("a bad value");
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("credential".to_owned())));
        assert!(!format!("{status:?}").contains("CANARY"), "{status:?}");
    }
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 0);

    let made = c.admin.register_external_agent(req(request("value"))).await.expect("a registration").into_inner().agent.unwrap();
    assert_eq!((made.credential_set, made.version, made.route_generation), (true, 1, 1));
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!(row.credential_generation, 1);
    assert_eq!(open(&row, 1, URL, &blob_of(&row)).as_deref(), Some("value"));
    assert_eq!(change_rows(&mut c, &made.agent_prn).await, [(pb::AgentChangeAction::Register.into(), vec!["credential".to_owned()])]);
}

/// As `no_log_line_of_a_set_holds_the_value_or_the_blob`, for the registration and the update.
#[tokio::test]
async fn no_log_line_of_a_register_or_an_update_holds_the_value_or_the_blob() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let request = pb::RegisterExternalAgentRequest {
        credential: Some(secret("CANARY-1045")),
        ..register("support")
    };
    let made = c.admin.register_external_agent(req(request)).await.expect("a registration").into_inner().agent.unwrap();
    let first = blob_of(&stored(&db, &made.agent_prn).await);
    for (bearer, ok) in [("CANARY-1046", true), ("CANARY 1047", false)] {
        let request = url_request(&made.agent_prn, 1, Some(OTHER_URL), Some(New(secret(bearer))));
        assert_eq!(update(&mut c, request).await.is_ok(), ok);
    }
    let text = logs.text();
    assert!(text.contains("RegisterExternalAgent") && text.contains("UpdateExternalAgent"), "{text}");
    assert!(!text.contains("CANARY"), "{text}");
    for blob in [first, blob_of(&stored(&db, &made.agent_prn).await)] {
        assert_no_blob(&text, &blob);
    }
}

/// Spec 5.4: a reseal in the middle of a URL change. The second seal has the new URL and the next
/// generation.
#[tokio::test]
async fn a_reseal_during_a_url_change_is_not_lost() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let sealer = Arc::new(PublicSealer::new(&db).during(RESEAL, 1));
    let mut c = serve_with(&db, key(MANAGE), sealer.clone()).await;
    let made = registered(&mut c, "support").await;
    let request = url_request(&made.agent_prn, 1, Some(OTHER_URL), Some(New(secret("value"))));
    update(&mut c, request).await.expect("an update");
    let row = stored(&db, &made.agent_prn).await;
    assert_eq!((sealer.seals(), row.credential_generation, row.version), (2, 2, 2));
    assert_eq!(open(&row, 2, OTHER_URL, &blob_of(&row)).as_deref(), Some("value"));
}

/// The action of the two reseal RPCs.
const RESEAL_ACTION: &[&str] = &["ResealAgentCredentials"];

/// The key id of the key that the tests rotate away. [`PublicSealer`] seals to the other key.
fn old_key() -> KeyId {
    public_keys()[1].id()
}

/// The key id of the current public key of the host.
fn new_key() -> KeyId {
    public_keys()[0].id()
}

/// The gateway operator. The scope of the key is one organization, because no API key has the Root
/// scope.
fn operator() -> StubIam {
    StubIam::api_key(u(0x20)).granting_at_root(RESEAL_ACTION).with_key_scope(&org_prn(org()))
}

/// A blob for `id` at the test URL. `key` is the index of a key of [`public_keys`].
fn sealed_to(key: usize, id: &AgentId, generation: i64, secret: &str) -> Vec<u8> {
    let aad = AgentCredentialAad {
        org: id.org(),
        agent_id: id.uuid(),
        generation,
        url: support::external::URL,
    };
    seal_agent_credential(&public_keys()[key], &aad, secret).expect("a seal")
}

/// Register the agent `id` with `blob` as its stored credential.
async fn with_blob(db: &DatabaseConnection, id: &AgentId, blob: Option<Vec<u8>>) -> ExternalAgentRecord {
    PgExternalAgentRegistry::new(db.clone())
        .register(
            id,
            &format!("agent-{}", id.uuid().as_u128()),
            &external_fields(),
            blob.map(SealedBlob::new).as_ref(),
            500,
            &key_author(),
        )
        .await
        .expect("register an agent")
        .record
}

/// As [`with_blob`], with a blob for the old key.
async fn with_old_blob(db: &DatabaseConnection, id: &AgentId) -> ExternalAgentRecord {
    with_blob(db, id, Some(sealed_to(1, id, 1, "value"))).await
}

fn prn_of(id: &AgentId) -> String {
    id.as_prn().canonical()
}

async fn to_reseal(c: &mut Clients, cursor: &str, limit: u32) -> Result<pb::ListExternalAgentCredentialsToResealResponse, Status> {
    let request = pb::ListExternalAgentCredentialsToResealRequest { cursor: cursor.to_owned(), limit };
    Ok(c.admin.list_external_agent_credentials_to_reseal(req(request)).await?.into_inner())
}

/// The PRNs of a page.
fn prns(page: &pb::ListExternalAgentCredentialsToResealResponse) -> Vec<String> {
    page.credentials.iter().map(|c| c.agent_prn.clone()).collect()
}

fn reseal_request(agent_prn: &str, expected_generation: i64, expected_key_id: KeyId, blob: &[u8]) -> pb::ResealExternalAgentCredentialRequest {
    pb::ResealExternalAgentCredentialRequest {
        agent_prn: agent_prn.to_owned(),
        expected_generation,
        expected_key_id: expected_key_id.as_bytes().to_vec().into(),
        sealed_blob: blob.to_vec().into(),
    }
}

async fn reseal(c: &mut Clients, request: pb::ResealExternalAgentCredentialRequest) -> Result<i64, Status> {
    Ok(c.admin.reseal_external_agent_credential(req(request)).await?.into_inner().generation)
}

/// SMA-1045 spec 8.2 and 14: IAM refuses `ResealAgentCredentials` at an archived organization. So the
/// host asks only at Root, and the scope of the key is not a rule.
#[tokio::test]
async fn the_reseal_asks_only_at_root() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let ids = [AgentId::new(org(), u(1)), AgentId::new(u(0x600), u(2))];
    for id in &ids {
        with_old_blob(&db, id).await;
    }
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let page = to_reseal(&mut c, "", 0).await.expect("the list");
    assert_eq!(prns(&page), ids.each_ref().map(prn_of));
    for id in &ids {
        // The work of the gateway: open, seal for the next generation, write.
        let row = stored(&db, &prn_of(id)).await;
        let clear = open(&row, 1, &row.fields.url, &blob_of(&row)).expect("the old key opens it");
        let new = sealed_to(0, id, 2, &clear);
        assert_eq!(reseal(&mut c, reseal_request(&prn_of(id), 1, old_key(), &new)).await.expect("a reseal"), 2);
        let row = stored(&db, &prn_of(id)).await;
        assert_eq!(open(&row, 2, &row.fields.url, &blob_of(&row)).as_deref(), Some("value"));
    }
    assert_eq!(prns(&to_reseal(&mut c, "", 0).await.expect("the last list")), Vec::<String>::new());

    let asked: Vec<_> = c.iam.self_query_args().into_iter().map(|(_, action, node)| (action, node)).collect();
    assert_eq!(asked.len(), 4);
    assert!(asked.iter().all(|q| *q == ("ResealAgentCredentials".to_owned(), ROOT_PRN.to_owned())), "{asked:?}");
}

/// The right of the model credentials and the right of an agent admin do not permit a reseal.
#[tokio::test]
async fn the_reseal_needs_its_own_right() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    let before = with_old_blob(&db, &id).await;
    let new = sealed_to(0, &id, 2, "value");
    let model = StubIam::api_key(u(0x20)).granting_at_root(&["ResealModelCredentials"]);
    for iam in [key(MANAGE), key(RESEAL_ACTION), model] {
        let mut c = serve_with(&db, iam, Arc::new(PublicSealer::new(&db))).await;
        let list = to_reseal(&mut c, "", 0).await.map(drop);
        let write = reseal(&mut c, reseal_request(&prn_of(&id), 1, old_key(), &new)).await.map(drop);
        for answer in [list, write] {
            let status = answer.expect_err("no right");
            assert_eq!((status.code(), info(&status, "").0), (Code::PermissionDenied, reason(ErrorReason::Forbidden)));
        }
    }
    assert_eq!(stored(&db, &prn_of(&id)).await, before);
}

/// An IAM of an older release. The other calls continue.
#[tokio::test]
async fn an_iam_that_does_not_know_the_action_stops_only_the_reseal() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    with_old_blob(&db, &id).await;
    let iam = key(MANAGE).not_knowing("ResealAgentCredentials");
    let mut c = serve_with(&db, iam, Arc::new(PublicSealer::new(&db))).await;
    let list = to_reseal(&mut c, "", 0).await.map(drop);
    let write = reseal(&mut c, reseal_request(&prn_of(&id), 1, old_key(), &sealed_to(0, &id, 2, "value"))).await.map(drop);
    for answer in [list, write] {
        let status = answer.expect_err("an unknown action");
        assert_eq!((status.code(), info(&status, "").0), (Code::Unavailable, reason(ErrorReason::IamUnavailable)));
    }
    let get = pb::GetExternalAgentRequest { agent_prn: prn_of(&id) };
    assert!(c.admin.get_external_agent(req(get)).await.is_ok());
}

#[tokio::test]
async fn a_marked_reseal_call_is_refused_before_iam() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    let before = with_old_blob(&db, &id).await;
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let list = pb::ListExternalAgentCredentialsToResealRequest::default();
    let write = reseal_request(&prn_of(&id), 1, old_key(), &sealed_to(0, &id, 2, "value"));
    let answers = [
        c.admin.list_external_agent_credentials_to_reseal(marked(list)).await.map(drop),
        c.admin.reseal_external_agent_credential(marked(write)).await.map(drop),
    ];
    for answer in answers {
        assert_eq!(answer.expect_err("a marked call").code(), Code::PermissionDenied);
    }
    assert!(c.iam.calls().is_empty(), "{:?}", c.iam.calls());
    assert_eq!(stored(&db, &prn_of(&id)).await, before);
}

/// Spec 8.2. An operator removes the old key when this list is empty.
#[tokio::test]
async fn the_reseal_list_holds_each_blob_that_is_not_for_the_current_key() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let ids: Vec<_> = (1..=6).map(|n| AgentId::new(org(), u(n))).collect();
    let mut other_version = sealed_to(0, &ids[2], 1, "value");
    other_version[0] = 2;
    let blobs = [
        Some(sealed_to(1, &ids[0], 1, "value")),
        Some(sealed_to(0, &ids[1], 1, "value")),
        Some(other_version.clone()),
        Some(sealed_to(1, &ids[3], 1, "value")),
        Some(sealed_to(1, &ids[4], 1, "value")),
        None,
    ];
    // The last id first, so the order of the list is not the order of the rows.
    for (id, blob) in ids.iter().zip(&blobs).rev() {
        with_blob(&db, id, blob.clone()).await;
    }
    let off = ExternalAgentPatch {
        enabled: Some(false),
        ..Default::default()
    };
    registry.update(&ids[3], None, &off, &CredentialChange::Keep, &key_author()).await.expect("a disable");
    registry.archive(&ids[4], &key_author()).await.expect("an archive");

    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let page = to_reseal(&mut c, "", 0).await.expect("the list");
    let want: Vec<_> = [0, 2, 3]
        .map(|n| pb::ExternalAgentCredentialToReseal {
            agent_prn: prn_of(&ids[n]),
            url: support::external::URL.to_owned(),
            sealed: Some(pb::SealedAgentCredential {
                blob: blobs[n].clone().expect("a blob").into(),
                generation: 1,
            }),
        })
        .into();
    assert_eq!(page.credentials, want);
    assert_eq!((page.recipient_key_id.as_ref(), page.next_cursor.as_str()), (new_key().as_bytes().as_slice(), ""));

    // A blob of a different version has no key id, so no expected key id is correct.
    let write = reseal_request(&prn_of(&ids[2]), 1, new_key(), &sealed_to(0, &ids[2], 2, "value"));
    let status = reseal(&mut c, write).await.expect_err("a blob with no key id");
    assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)));
    assert_eq!(blob_of(&stored(&db, &prn_of(&ids[2])).await), other_version);
}

/// A newer release can store a word that this binary does not know. The blob needs the reseal too.
#[tokio::test]
async fn the_reseal_list_holds_a_row_with_an_unknown_word() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    with_old_blob(&db, &id).await;
    for sql in ["ALTER TABLE agent_external DROP CONSTRAINT agent_external_protocol_words", "UPDATE agent_external SET protocol = 'new'"] {
        db.execute_unprepared(sql).await.expect("a word of a newer release");
    }
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    assert_eq!(prns(&to_reseal(&mut c, "", 0).await.expect("the list")), [prn_of(&id)]);
    let write = reseal_request(&prn_of(&id), 1, old_key(), &sealed_to(0, &id, 2, "value"));
    assert_eq!(reseal(&mut c, write).await.expect("a reseal"), 2);
    assert!(to_reseal(&mut c, "", 0).await.expect("the last list").credentials.is_empty());
}

#[tokio::test]
async fn the_reseal_list_has_pages() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let ids = [1, 2, 3].map(|n| AgentId::new(org(), u(n)));
    for id in &ids {
        with_old_blob(&db, id).await;
    }
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let first = to_reseal(&mut c, "", 2).await.expect("the first page");
    assert_eq!(prns(&first), ids[..2].iter().map(prn_of).collect::<Vec<_>>());
    assert!(!first.next_cursor.is_empty());
    let second = to_reseal(&mut c, &first.next_cursor, 2).await.expect("the second page");
    assert_eq!((prns(&second), second.next_cursor.as_str()), (vec![prn_of(&ids[2])], ""));
    let exact = to_reseal(&mut c, "", 3).await.expect("a full last page");
    assert_eq!((exact.credentials.len(), exact.next_cursor.as_str()), (3, ""));

    let status = to_reseal(&mut c, "no cursor", 0).await.expect_err("a bad cursor");
    assert_eq!((status.code(), info(&status, "").0), (Code::InvalidArgument, reason(ErrorReason::InvalidCursor)));
}

/// Spec 8.3. An empty list means that the part is complete, so a missing key file is an error.
#[tokio::test]
async fn with_no_setting_each_blob_is_a_row() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, operator()).await;
    let none = to_reseal(&mut c, "", 0).await.expect("no agent");
    assert_eq!(none, pb::ListExternalAgentCredentialsToResealResponse::default());

    let ids = [1, 2].map(|n| AgentId::new(org(), u(n)));
    for (key, id) in ids.iter().enumerate() {
        with_blob(&db, id, Some(sealed_to(key, id, 1, "value"))).await;
    }
    let page = to_reseal(&mut c, "", 0).await.expect("the list");
    assert!(page.recipient_key_id.is_empty());
    assert_eq!(prns(&page), ids.each_ref().map(prn_of));
    let write = || reseal_request(&prn_of(&ids[1]), 1, old_key(), &sealed_to(0, &ids[1], 2, "value"));
    let status = reseal(&mut c, write()).await.expect_err("no setting");
    assert_eq!((status.code(), info(&status, "").0), (Code::FailedPrecondition, reason(ErrorReason::AgentCredentialNotConfigured)));

    let dir = tempfile::tempdir().unwrap();
    let mut no_file = serve_with(&db, operator(), Arc::new(FileSealer::new(dir.path().join("missing")))).await;
    let answers = [to_reseal(&mut no_file, "", 0).await.map(drop), reseal(&mut no_file, write()).await.map(drop)];
    for answer in answers {
        let status = answer.expect_err("no key file");
        assert_eq!((status.code(), info(&status, "").0), (Code::Unavailable, reason(ErrorReason::AgentCredentialSealingFailed)));
    }
    assert_eq!(stored(&db, &prn_of(&ids[1])).await.credential_generation, 1);
}

/// Spec 5.6 and 8.2. A reseal is not a change of the agent for an admin or for the route.
#[tokio::test]
async fn a_reseal_changes_only_the_blob_and_its_generation() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    with_old_blob(&db, &id).await;
    db.execute_unprepared(
        "UPDATE agent SET version = 5, updated_at = now() - interval '1 day'; UPDATE agent_external SET route_generation = 4; \
         UPDATE agent_observation SET reachability = 'not_reachable', reachability_reason = 'timeout', last_check_at = now(), last_success_at = now(), \
         credential_result = 'refused', credential_checked_at = now()",
    )
    .await
    .expect("an agent with a history");
    let before = stored(&db, &prn_of(&id)).await;
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let new = sealed_to(0, &id, 2, "value");
    assert_eq!(reseal(&mut c, reseal_request(&prn_of(&id), 1, old_key(), &new)).await.expect("a reseal"), 2);
    let want = ExternalAgentRecord {
        credential_blob: Some(SealedBlob::new(new)),
        credential_generation: 2,
        ..before
    };
    assert_eq!(stored(&db, &prn_of(&id)).await, want);

    let changes = PgExternalAgentRegistry::new(db.clone())
        .changes(&id, PageRequest { size: 10, after: None })
        .await
        .expect("the changes")
        .items;
    assert_eq!(changes.len(), 2, "the registration and the reseal");
    let row = &changes[0];
    assert_eq!((row.action, row.version, &row.url), (ChangeAction::ResealCredential, 5, &None));
    assert_eq!((row.changed_fields.len(), row.author.principal.uuid()), (0, u(0x20)));
    assert_eq!(row.author.credential, ChangeCredential::ApiKey { key_id: "key-1".to_owned() });
    let sql = "SELECT count(*) AS n FROM agent_change c WHERE row_to_json(c)::text LIKE '%";
    for key in [old_key(), new_key()] {
        assert_eq!(support::scalar_i64(&db, &format!("{sql}{}%'", key.to_hex())).await, 0, "a key id in a change row");
    }
}

/// Spec 8.2: a write with an old view, and a request with a bad value, write nothing.
#[tokio::test]
async fn a_reseal_refuses_an_old_view() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let registry = PgExternalAgentRegistry::new(db.clone());
    let [id, archived, cleared, unknown] = [1, 2, 3, 4].map(|n| AgentId::new(org(), u(n)));
    for id in [&id, &archived, &cleared] {
        with_old_blob(&db, id).await;
    }
    registry.archive(&archived, &key_author()).await.expect("an archive");
    registry.clear_credential(&cleared, 1, &key_author()).await.expect("a clear");
    let changes = "SELECT count(*) AS n FROM agent_change";
    let (count, mut before) = (support::scalar_i64(&db, changes).await, Vec::new());
    for id in [&id, &archived, &cleared] {
        before.push(stored(&db, &prn_of(id)).await);
    }

    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let blob = |id: &AgentId| sealed_to(0, id, 2, "value");
    let other_org = AgentId::new(u(0x600), id.uuid());
    for (what, request) in [
        ("an old generation", reseal_request(&prn_of(&id), 0, old_key(), &blob(&id))),
        ("a new generation", reseal_request(&prn_of(&id), 2, old_key(), &blob(&id))),
        ("a different key id", reseal_request(&prn_of(&id), 1, new_key(), &blob(&id))),
        ("an archived agent", reseal_request(&prn_of(&archived), 1, old_key(), &blob(&archived))),
        ("a cleared credential", reseal_request(&prn_of(&cleared), 1, old_key(), &blob(&cleared))),
        ("an unknown agent", reseal_request(&prn_of(&unknown), 1, old_key(), &blob(&unknown))),
        ("a different org", reseal_request(&prn_of(&other_org), 1, old_key(), &blob(&other_org))),
    ] {
        let status = reseal(&mut c, request).await.expect_err(what);
        assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)), "{what}");
    }

    // The header of the current key, with a length of the test.
    let long = |len: usize| {
        let mut bytes = blob(&id);
        bytes.resize(len, 7);
        bytes
    };
    let mut version = blob(&id);
    version[0] = 2;
    let good = || reseal_request(&prn_of(&id), 1, old_key(), &blob(&id));
    let bad_key = |len: usize| pb::ResealExternalAgentCredentialRequest {
        expected_key_id: vec![1; len].into(),
        ..good()
    };
    for (field, request) in [
        ("sealed_blob", reseal_request(&prn_of(&id), 1, old_key(), &[])),
        ("sealed_blob", reseal_request(&prn_of(&id), 1, old_key(), &long(57))),
        ("sealed_blob", reseal_request(&prn_of(&id), 1, old_key(), &long(4154))),
        ("sealed_blob", reseal_request(&prn_of(&id), 1, old_key(), &sealed_to(1, &id, 2, "value"))),
        ("sealed_blob", reseal_request(&prn_of(&id), 1, old_key(), &version)),
        ("expected_key_id", bad_key(0)),
        ("expected_key_id", bad_key(7)),
        ("expected_key_id", bad_key(9)),
        ("agent_prn", pb::ResealExternalAgentCredentialRequest { agent_prn: "x".to_owned(), ..good() }),
    ] {
        let status = reseal(&mut c, request).await.expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}");
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some(field.to_owned())));
    }
    for (id, before) in [&id, &archived, &cleared].into_iter().zip(before) {
        assert_eq!(stored(&db, &prn_of(id)).await, before);
    }
    assert_eq!(support::scalar_i64(&db, changes).await, count, "no refused call wrote a change row");

    // The two limits of the length are valid.
    for (generation, key, len) in [(1, old_key(), 58), (2, new_key(), 4153)] {
        let request = reseal_request(&prn_of(&id), generation, key, &long(len));
        assert_eq!(reseal(&mut c, request).await.expect("a valid length"), generation + 1);
    }
}

/// A reseal never replaces the newer value of an admin, and it does not stop the set of an admin.
#[tokio::test]
async fn a_set_and_a_reseal_in_each_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let [first, second] = [1, 2].map(|n| AgentId::new(org(), u(n)));
    for id in [&first, &second] {
        with_old_blob(&db, id).await;
    }
    let mut admin = serve_with(&db, key(MANAGE), Arc::new(PublicSealer::new(&db))).await;
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let request = |id: &AgentId| reseal_request(&prn_of(id), 1, old_key(), &sealed_to(0, id, 2, "value"));

    set(&mut admin, &prn_of(&first), 1, "newer").await.expect("a set");
    let status = reseal(&mut c, request(&first)).await.expect_err("the old view");
    assert_eq!((status.code(), info(&status, "").0), (Code::Aborted, reason(ErrorReason::AgentCredentialChanged)));
    let row = stored(&db, &prn_of(&first)).await;
    assert_eq!(open(&row, 2, &row.fields.url, &blob_of(&row)).as_deref(), Some("newer"));

    assert_eq!(reseal(&mut c, request(&second)).await.expect("a reseal"), 2);
    set(&mut admin, &prn_of(&second), 1, "newer").await.expect("a set with the version from before the reseal");
    let row = stored(&db, &prn_of(&second)).await;
    assert_eq!((row.version, row.credential_generation), (2, 3));
    assert_eq!(open(&row, 3, &row.fields.url, &blob_of(&row)).as_deref(), Some("newer"));
}

/// The two messages hold a blob. No log line holds it, also at TRACE.
#[tokio::test]
async fn no_log_line_of_a_reseal_holds_the_blob() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    let old = blob_of(&with_old_blob(&db, &id).await);
    let new = sealed_to(0, &id, 2, "value");
    let mut c = serve_with(&db, operator(), Arc::new(PublicSealer::new(&db))).await;
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    to_reseal(&mut c, "", 0).await.expect("the list");
    reseal(&mut c, reseal_request(&prn_of(&id), 1, old_key(), &new)).await.expect("a reseal");
    reseal(&mut c, reseal_request(&prn_of(&id), 1, old_key(), &new)).await.expect_err("an old view");
    let text = logs.text();
    assert!(text.contains("ResealExternalAgentCredential") && text.contains("credential_generation=2"), "{text}");
    for blob in [old, new] {
        assert_no_blob(&text, &blob);
    }
}

/// The two actions of the role `agent_gateway`.
const GATEWAY: &[&str] = &["ReadAgentRoutes", "ReportAgentObservations"];

/// The gateway. The scope of the key is one organization, because no API key has the Root scope.
fn gateway() -> StubIam {
    StubIam::api_key(u(0x20)).granting_at_root(GATEWAY).with_key_scope(&org_prn(org()))
}

async fn claim(c: &mut Clients, max: u32, kinds: &[i32]) -> Result<pb::ClaimAgentProbesResponse, Status> {
    let request = pb::ClaimAgentProbesRequest { max, kinds: kinds.to_vec() };
    Ok(c.routes.claim_agent_probes(req(request)).await?.into_inner())
}

/// Send the entries. The answer is (applied, ignored).
async fn observe(c: &mut Clients, reports: Vec<pb::AgentObservationReport>) -> Result<(u32, u32), Status> {
    let answer = c.routes.report_agent_observations(req(pb::ReportAgentObservationsRequest { reports })).await?.into_inner();
    Ok((answer.applied, answer.ignored))
}

/// A report for the route generation 1.
fn entry(id: &AgentId, observation: Option<Observed>) -> pb::AgentObservationReport {
    pb::AgentObservationReport {
        agent_prn: prn_of(id),
        route_generation: 1,
        observation,
    }
}

fn credential_entry(id: &AgentId, result: pb::AgentCredentialResult) -> pb::AgentObservationReport {
    entry(id, Some(Observed::Credential(pb::AgentCredentialObservation { result: result.into() })))
}

/// The report of a probe of the first claim that did not reach the agent.
fn failure_entry(id: &AgentId, failure: i32, http_status: u32) -> pb::AgentObservationReport {
    let health = pb::AgentHealthObservation {
        claim_id: "1".to_owned(),
        reachable: false,
        failure,
        http_status,
    };
    entry(id, Some(Observed::Health(health)))
}

/// SMA-1047, criterion 5. The work is over all organizations, so the host asks only at Root. The
/// scope of the key is not a rule.
#[tokio::test]
async fn the_probe_calls_ask_only_at_root() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let ids = [AgentId::new(org(), u(1)), AgentId::new(u(0x600), u(2))];
    for id in &ids {
        register_external(&db, id, "support").await;
    }
    let mut c = serve(&db, gateway()).await;
    let mut claimed: Vec<_> = claim(&mut c, 50, &[]).await.expect("a claim").probes.into_iter().map(|p| p.agent_prn).collect();
    claimed.sort();
    let mut want = ids.each_ref().map(prn_of);
    want.sort();
    assert_eq!(claimed, want);
    let reports = ids.iter().map(|id| credential_entry(id, pb::AgentCredentialResult::Accepted)).collect();
    assert_eq!(observe(&mut c, reports).await.expect("a report"), (2, 0));

    let asked: Vec<_> = c.iam.self_query_args().into_iter().map(|(_, action, node)| (action, node)).collect();
    assert_eq!(asked, vec![("ReportAgentObservations".to_owned(), ROOT_PRN.to_owned()); 2]);
}

/// SMA-1047, criterion 5. The right of an admin, a grant on one organization and the right to read
/// the routes do not permit the two calls.
#[tokio::test]
async fn the_probe_calls_need_their_own_right() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let before = observation_state(&db, &id).await;
    let reader = StubIam::api_key(u(0x20)).granting_at_root(ROUTES);
    for iam in [key(MANAGE), key(&["ReportAgentObservations"]), reader] {
        let mut c = serve(&db, iam).await;
        let claimed = claim(&mut c, 50, &[]).await.map(drop);
        let reported = observe(&mut c, vec![credential_entry(&id, pb::AgentCredentialResult::Refused)]).await.map(drop);
        for answer in [claimed, reported] {
            let status = answer.expect_err("no right");
            assert_eq!((status.code(), info(&status, "").0), (Code::PermissionDenied, reason(ErrorReason::Forbidden)));
        }
    }
    assert!(before.ends_with(" 0"), "the claim sequence is 0: {before}");
    assert_eq!(observation_state(&db, &id).await, before);
}

/// SMA-1047, criterion 5. The right to report observations permits no change of an agent.
#[tokio::test]
async fn a_gateway_key_cannot_change_an_agent() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    let before = register_external(&db, &id, "support").await;
    let mut c = serve(&db, gateway()).await;
    let change = url_request(&prn_of(&id), 1, Some(OTHER_URL), None);
    let disable = pb::SetExternalAgentEnabledRequest {
        agent_prn: prn_of(&id),
        enabled: false,
        version: None,
    };
    let answers = [
        c.admin.update_external_agent(req(change)).await.map(drop),
        c.admin.set_external_agent_enabled(req(disable)).await.map(drop),
        // Criterion 6 of SMA-1050.
        c.admin.set_declared_framework(req(declare_request(&prn_of(&id), 1, "strands"))).await.map(drop),
    ];
    for answer in answers {
        assert_eq!(answer.expect_err("no right").code(), Code::PermissionDenied);
    }
    assert_eq!(stored(&db, &prn_of(&id)).await, before);
}

#[tokio::test]
async fn a_marked_probe_call_is_refused_before_iam() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let before = observation_state(&db, &id).await;
    let mut c = serve(&db, gateway()).await;
    let work = pb::ClaimAgentProbesRequest { max: 50, kinds: Vec::new() };
    let report = pb::ReportAgentObservationsRequest {
        reports: vec![credential_entry(&id, pb::AgentCredentialResult::Refused)],
    };
    let answers = [
        c.routes.claim_agent_probes(marked(work)).await.map(drop),
        c.routes.report_agent_observations(marked(report)).await.map(drop),
    ];
    for answer in answers {
        assert_eq!(answer.expect_err("a marked call").code(), Code::PermissionDenied);
    }
    assert!(c.iam.calls().is_empty(), "{:?}", c.iam.calls());
    assert_eq!(observation_state(&db, &id).await, before);
}

#[tokio::test]
async fn a_claim_holds_the_probe() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let ids = [AgentId::new(org(), u(1)), AgentId::new(u(0x600), u(2))];
    let mut fields = external_fields();
    fields.health_path = Some("/healthz".to_owned());
    fields.protocol_version = "1.0".to_owned();
    let registry = PgExternalAgentRegistry::new(db.clone());
    registry.register(&ids[0], "first", &fields, None, 500, &key_author()).await.expect("register");
    register_external(&db, &ids[1], "second").await;

    let mut c = serve(&db, gateway()).await;
    let mut answer = claim(&mut c, 50, &[]).await.expect("a claim");
    answer.probes.sort_by_key(|p| p.health_path.is_empty());
    let probe = |id: &AgentId, health_path: &str, protocol_version: &str| pb::AgentProbe {
        agent_prn: prn_of(id),
        org_prn: org_prn(id.org()),
        kind: pb::AgentProbeKind::Health.into(),
        url: support::external::URL.to_owned(),
        health_path: health_path.to_owned(),
        protocol: pb::ExternalAgentProtocol::AgUi.into(),
        protocol_version: protocol_version.to_owned(),
        route_generation: 1,
        claim_id: "1".to_owned(),
    };
    let want = pb::ClaimAgentProbesResponse {
        probes: vec![probe(&ids[0], "/healthz", "1.0"), probe(&ids[1], "", "")],
        claim_secs: 60,
    };
    assert_eq!(answer, want);
}

#[tokio::test]
async fn a_claim_has_at_most_50_rows() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for n in 1..=51 {
        register_external(&db, &AgentId::new(org(), u(n)), &format!("agent-{n}")).await;
    }
    let mut c = serve(&db, gateway()).await;
    for (max, rows) in [(0, 0), (1000, 50), (1000, 1)] {
        assert_eq!(claim(&mut c, max, &[]).await.expect("a claim").probes.len(), rows, "{max}");
    }
}

/// A gateway gets no work that it cannot do. The work stays for a different gateway.
#[tokio::test]
async fn a_claim_returns_only_the_kinds_that_the_caller_names() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut c = serve(&db, gateway()).await;
    let health = i32::from(pb::AgentProbeKind::Health);
    for other in [99, pb::AgentProbeKind::Unspecified.into()] {
        assert_eq!(claim(&mut c, 50, &[other]).await.expect("a claim").probes, [], "{other}");
    }
    assert_eq!(claim(&mut c, 50, &[]).await.expect("a claim").probes.len(), 1, "no kind means health");

    let past = "UPDATE agent_observation SET health_due_at = now() - interval '1 hour', health_claim_expires_at = now() - interval '1 hour'";
    db.execute_unprepared(past).await.expect("end the claim");
    assert_eq!(claim(&mut c, 50, &[health, 99]).await.expect("a claim").probes.len(), 1, "a list with health");
}

#[tokio::test]
async fn a_report_applies_its_entries_in_order_and_ignores_a_bad_one() {
    use pb::{AgentCredentialResult as Credential, AgentProbeFailure as Failure};
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut c = serve(&db, gateway()).await;
    assert_eq!(claim(&mut c, 50, &[]).await.expect("a claim").probes[0].claim_id, "1");

    let http = i32::from(Failure::HttpStatus);
    let bad_prn = pb::AgentObservationReport {
        agent_prn: "not a PRN".to_owned(),
        ..credential_entry(&id, Credential::Accepted)
    };
    let bad_claim = pb::AgentHealthObservation {
        claim_id: "x".to_owned(),
        reachable: true,
        ..Default::default()
    };
    let reports = vec![
        credential_entry(&id, Credential::Accepted),
        credential_entry(&id, Credential::Refused),
        bad_prn,
        entry(&id, None),
        entry(&id, Some(Observed::Health(bad_claim))),
        failure_entry(&id, Failure::Unspecified.into(), 0),
        failure_entry(&id, 99, 0),
        failure_entry(&id, http, 99),
        failure_entry(&id, http, 600),
        credential_entry(&id, Credential::Unspecified),
        credential_entry(&id, Credential::NotKnown),
        failure_entry(&id, http, 503),
    ];
    assert_eq!(observe(&mut c, reports).await.expect("a report"), (3, 9));
    let observation = stored(&db, &prn_of(&id)).await.observation;
    assert_eq!((observation.credential_result, observation.reason.as_str()), (CredentialResult::Refused, "http-503"));
}

/// The first claim gives the id 1. The stored sequence of an agent with no claim is 0, so the id 0
/// must not match it.
#[tokio::test]
async fn a_report_with_the_claim_id_0_is_ignored_for_an_agent_with_no_claim() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let before = observation_state(&db, &id).await;
    assert_eq!(before, "not_checked not_known false true false false 0");
    let mut c = serve(&db, gateway()).await;
    let health = pb::AgentHealthObservation {
        claim_id: "0".to_owned(),
        reachable: true,
        ..Default::default()
    };
    assert_eq!(observe(&mut c, vec![entry(&id, Some(Observed::Health(health)))]).await.expect("a report"), (0, 1));
    assert_eq!(observation_state(&db, &id).await, before);
}

#[tokio::test]
async fn a_report_has_at_most_100_entries() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let before = observation_state(&db, &id).await;
    let mut c = serve(&db, gateway()).await;
    let accepted = |n: usize| vec![credential_entry(&id, pb::AgentCredentialResult::Accepted); n];
    let status = observe(&mut c, accepted(101)).await.expect_err("too many entries");
    assert_eq!(
        (status.code(), info(&status, "field")),
        (Code::InvalidArgument, (reason(ErrorReason::InvalidAgentField), Some("reports".to_owned())))
    );
    assert_eq!(observation_state(&db, &id).await, before);
    assert_eq!(observe(&mut c, accepted(100)).await.expect("a report"), (100, 0));
}

/// SMA-1047: the host counts each report entry that has a kind, and the gauge of the probe lag shows
/// the oldest due time of the last claim that returned a row.
#[tokio::test]
async fn the_reports_and_the_lag_have_metrics() {
    use paigasus_observability::names::{AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL, AGENT_HOST_AGENT_PROBE_LAG_SECONDS};

    // The test measures time, so it has its own server.
    let Some((_node, _url, db)) = own_migrated_postgres().await else { return };
    let ids = [AgentId::new(org(), u(1)), AgentId::new(org(), u(2))];
    for (id, (label, age)) in ids.iter().zip([("older", 90), ("newer", 5)]) {
        register_external(&db, id, label).await;
        let sql = format!("UPDATE agent_observation SET health_due_at = now() - interval '{age} seconds' WHERE agent_id = '{}'", id.uuid());
        db.execute_unprepared(&sql).await.expect("set the due time");
    }
    let mut c = serve(&db, gateway()).await;

    // The server task runs on this thread, so the local recorder gets its metrics.
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let lag = || {
        snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, value)| match value {
            DebugValue::Gauge(v) if key.key().name() == AGENT_HOST_AGENT_PROBE_LAG_SECONDS => Some(v.into_inner()),
            _ => None,
        })
    };

    assert_eq!(claim(&mut c, 50, &[]).await.expect("a claim").probes.len(), 2);
    let first = lag().expect("the gauge of the lag");
    assert!((90.0..120.0).contains(&first), "{first}");
    // A snapshot takes the value of the gauge. So set a mark that no claim can give.
    metrics::gauge!(AGENT_HOST_AGENT_PROBE_LAG_SECONDS).set(-1.0);
    assert_eq!(claim(&mut c, 50, &[]).await.expect("a claim").probes, []);
    assert_eq!(lag(), Some(-1.0), "a claim with no row does not set the gauge");

    let id = &ids[0];
    let unreadable = pb::AgentHealthObservation {
        claim_id: "x".to_owned(),
        reachable: true,
        ..Default::default()
    };
    let stale = pb::AgentHealthObservation {
        claim_id: "99".to_owned(),
        reachable: true,
        ..Default::default()
    };
    let reports = vec![
        failure_entry(id, pb::AgentProbeFailure::HttpStatus.into(), 503),
        entry(id, Some(Observed::Health(stale))),
        entry(id, Some(Observed::Health(unreadable))),
        credential_entry(id, pb::AgentCredentialResult::Accepted),
        entry(id, None),
    ];
    assert_eq!(observe(&mut c, reports).await.expect("a report"), (2, 3));
    let mut series: Vec<(String, u64)> = snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL)
        .map(|(key, _, _, value)| {
            let mut labels: Vec<_> = key.key().labels().map(|l| format!("{}={}", l.key(), l.value())).collect();
            labels.sort_unstable();
            match value {
                DebugValue::Counter(n) => (labels.join(" "), n),
                other => panic!("not a counter: {other:?}"),
            }
        })
        .collect();
    series.sort_unstable();
    let want = [("kind=credential result=applied", 1), ("kind=health result=applied", 1), ("kind=health result=ignored", 2)];
    assert_eq!(series, want.map(|(labels, n)| (labels.to_owned(), n)));
}

// SMA-1050: the framework of an external agent.

fn evidence(rule_id: &str, value: &str) -> pb::AgentFrameworkEvidence {
    pb::AgentFrameworkEvidence {
        signal: pb::AgentFrameworkSignal::Probe.into(),
        rule_id: rule_id.to_owned(),
        value: value.to_owned(),
        observe_time: None,
    }
}

fn framework(name: &str, version: &str, confidence: pb::AgentFrameworkConfidence) -> pb::AgentFrameworkObservation {
    pb::AgentFrameworkObservation {
        framework: name.to_owned(),
        version: version.to_owned(),
        confidence: confidence.into(),
        evidence: vec![evidence("strands.ping", "a fixed note")],
        claim_id: String::new(),
    }
}

fn framework_entry(id: &AgentId, framework: pb::AgentFrameworkObservation) -> pb::AgentObservationReport {
    entry(id, Some(Observed::Framework(framework)))
}

async fn get(c: &mut Clients, id: &AgentId) -> pb::ExternalAgent {
    let request = pb::GetExternalAgentRequest { agent_prn: prn_of(id) };
    c.admin.get_external_agent(req(request)).await.expect("get").into_inner().agent.expect("the agent")
}

/// The effective value as (framework, source, reason).
fn shown(agent: &pb::ExternalAgent) -> (&str, pb::AgentFrameworkSource, &str) {
    let e = agent.effective_framework.as_ref().expect("the effective framework");
    (&e.framework, e.source(), &e.unknown_reason)
}

/// Criteria 1, 2 and 3: a new agent shows `unknown`, a report sets the detected value, and a declared
/// value comes first until an admin clears it.
#[tokio::test]
async fn the_effective_framework_is_the_declared_or_the_detected_value() {
    use pb::AgentFrameworkConfidence as Confidence;
    use pb::AgentFrameworkSource as Source;
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut admin = serve(&db, key(MANAGE)).await;
    let mut gate = serve(&db, gateway()).await;
    let new = get(&mut admin, &id).await;
    assert_eq!(shown(&new), ("unknown", Source::None, "no-observation"));
    assert_eq!((new.observation.expect("the observation").framework, new.declared_framework.as_str()), (None, ""));

    let mut unknown = framework("unknown", "", Confidence::Unspecified);
    unknown.evidence.clear();
    assert_eq!(observe(&mut gate, vec![framework_entry(&id, unknown)]).await.expect("a report"), (1, 0));
    assert_eq!(shown(&get(&mut admin, &id).await), ("unknown", Source::Detected, "not-identified"));

    let strands = || framework_entry(&id, framework("strands", "1.2.0", Confidence::High));
    assert_eq!(observe(&mut gate, vec![strands()]).await.expect("a report"), (1, 0));
    // A reader sees the same values as an admin.
    for actions in [MANAGE, READ] {
        let agent = get(&mut serve(&db, key(actions)).await, &id).await;
        assert_eq!(shown(&agent), ("strands", Source::Detected, ""));
        let observation = agent.observation.expect("the observation");
        let found = observation.framework.expect("the detection");
        assert_eq!((found.framework.as_str(), found.version.as_str(), found.confidence()), ("strands", "1.2.0", Confidence::High));
        assert_eq!(found.first_time, found.last_time);
        let item = &found.evidence[0];
        assert_eq!(
            (item.signal(), item.rule_id.as_str(), item.value.as_str()),
            (pb::AgentFrameworkSignal::Probe, "strands.ping", "a fixed note")
        );
        assert!(found.last_time.is_some() && item.observe_time == found.last_time, "the host sets the time");
        let past: Vec<_> = observation.framework_history.iter().map(|p| (p.framework.as_str(), p.confidence())).collect();
        assert_eq!(past, [("unknown", Confidence::Unspecified)]);
    }

    let set = admin
        .admin
        .set_declared_framework(req(declare_request(&prn_of(&id), 1, "My own")))
        .await
        .expect("declare")
        .into_inner()
        .agent
        .expect("the agent");
    assert_eq!((shown(&set), set.version), (("My own", Source::Declared, ""), 2));
    assert_eq!(observe(&mut gate, vec![strands()]).await.expect("a report"), (1, 0));
    let agent = get(&mut admin, &id).await;
    assert_eq!((shown(&agent), agent.declared_framework.as_str()), (("My own", Source::Declared, ""), "My own"));
    let status = admin.admin.set_declared_framework(req(declare_request(&prn_of(&id), 1, ""))).await.expect_err("an old version");
    assert_eq!(info(&status, "").0, reason(ErrorReason::AgentVersionMismatch));
    let cleared = admin
        .admin
        .set_declared_framework(req(declare_request(&prn_of(&id), 2, "")))
        .await
        .expect("clear")
        .into_inner()
        .agent
        .expect("the agent");
    assert_eq!((shown(&cleared), cleared.version, cleared.route_generation), (("strands", Source::Detected, ""), 3, 1));

    let status = admin.admin.set_declared_framework(req(declare_request(&prn_of(&id), 3, "a\nb"))).await.expect_err("a line end");
    assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("framework".to_owned())));
    let request = pb::ListAgentChangesRequest {
        agent_prn: prn_of(&id),
        ..Default::default()
    };
    let changes = admin.admin.list_agent_changes(req(request)).await.expect("changes").into_inner().changes;
    let actions: Vec<_> = changes.iter().map(|c| c.action()).collect();
    use pb::AgentChangeAction as Action;
    assert_eq!(actions, [Action::ClearDeclaredFramework, Action::SetDeclaredFramework, Action::Register]);
    assert!(!format!("{changes:?}").contains("My own"), "the change record names the field and not the value");
}

/// Criterion 4: a report over a limit is refused as a whole. The health entry and the credential entry of
/// the same call are stored. Nothing of the refused text is in the log.
#[tokio::test]
async fn a_framework_report_over_a_limit_does_not_stop_the_other_entries() {
    use pb::AgentFrameworkConfidence as Confidence;
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut c = serve(&db, gateway()).await;
    assert_eq!(claim(&mut c, 50, &[]).await.expect("a claim").probes.len(), 1);
    let with = |change: fn(&mut pb::AgentFrameworkObservation)| {
        let mut framework = framework("strands", "1.2.0", Confidence::High);
        change(&mut framework);
        framework_entry(&id, framework)
    };
    let bad = [
        with(|f| f.version = "CANARY".repeat(11)),
        with(|f| f.version = "CANARY\n".to_owned()),
        with(|f| f.framework = "CANARY".to_owned()),
        with(|f| f.evidence[0].value = "\u{1b}CANARY".to_owned()),
        with(|f| f.evidence[0].value = "CANARY".repeat(22)),
        with(|f| f.evidence[0].signal = 0),
        with(|f| f.evidence[0].signal = 99),
        with(|f| f.confidence = 99),
        with(|f| f.evidence = vec![evidence("r", ""); 33]),
    ];
    let count = u32::try_from(bad.len()).expect("a small number");
    let mut reports = bad.to_vec();
    reports.push(failure_entry(&id, pb::AgentProbeFailure::Timeout.into(), 0));
    reports.push(credential_entry(&id, pb::AgentCredentialResult::Accepted));
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    assert_eq!(observe(&mut c, reports).await.expect("no error of the call"), (2, count));
    let text = logs.text();
    assert!(text.contains("evidence.value") && !text.contains("CANARY"), "{text}");
    let record = stored(&db, &prn_of(&id)).await;
    assert_eq!(record.observation.framework, Default::default());
    assert_eq!((record.observation.reason.as_str(), record.observation.credential_result), ("timeout", CredentialResult::Accepted));
}

/// Criterion 5: no framework value is in an answer for the gateway or in a request to IAM, and no value
/// changes the routes.
#[tokio::test]
async fn no_framework_value_reaches_a_route_or_iam() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut admin = serve(&db, key(MANAGE)).await;
    // The grants of the gateway at the organization and at Root: this IAM permits each question.
    let mut gate = serve(&db, StubIam::api_key(u(0x20))).await;
    async fn answers(c: &mut Clients) -> (pb::ListAgentRoutesResponse, pb::ListAgentRouteChangesResponse) {
        let request = pb::ListAgentRoutesRequest {
            org_prn: org_prn(org()),
            accepts_sealed_credentials: true,
        };
        let routes = c.routes.list_agent_routes(req(request)).await.expect("the routes").into_inner();
        let changes = route_changes(c, &routes.epoch, 0).await.expect("the changes");
        (routes, changes)
    }
    let before = answers(&mut gate).await;
    assert_eq!((before.0.routes.len(), before.1.changes.len()), (1, 1));

    let mut report = framework("helikon", "9.9-canary", pb::AgentFrameworkConfidence::High);
    report.evidence = vec![evidence("canary.rule", "CANARY value")];
    assert_eq!(observe(&mut gate, vec![framework_entry(&id, report)]).await.expect("a report"), (1, 0));
    admin.admin.set_declared_framework(req(declare_request(&prn_of(&id), 1, "CANARY declared"))).await.expect("declare");
    let agent = format!("{:?}", get(&mut admin, &id).await).to_lowercase();
    assert!(agent.contains("canary declared") && agent.contains("canary value") && agent.contains("helikon"), "{agent}");

    let after = answers(&mut gate).await;
    assert_eq!(after, before, "the generation, the numbers and each value of the routes stay");
    let mut work = claim(&mut gate, 50, &[]).await.expect("a claim");
    assert_eq!(work.probes.len(), 1);
    let sent = format!("{after:?} {:?}", work.probes.remove(0)).to_lowercase();
    let asked = [&admin, &gate].map(|c| format!("{:?} {:?} {:?}", c.iam.calls(), c.iam.self_query_log(), c.iam.bind_queries()).to_lowercase());
    for text in [&sent, &asked[0], &asked[1]] {
        assert!(!text.is_empty() && !text.contains("canary") && !text.contains("helikon"), "{text}");
    }
}

/// Criterion 7: a gateway that knows no framework entry, and a console that knows no framework field,
/// work as before. Their calls keep the two values.
#[tokio::test]
async fn old_clients_keep_the_framework_values() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut admin = serve(&db, key(MANAGE)).await;
    let mut gate = serve(&db, gateway()).await;
    let strands = framework("strands", "", pb::AgentFrameworkConfidence::Low);
    assert_eq!(observe(&mut gate, vec![framework_entry(&id, strands)]).await.expect("a report"), (1, 0));
    admin.admin.set_declared_framework(req(declare_request(&prn_of(&id), 1, "My own"))).await.expect("declare");
    let detected = get(&mut admin, &id).await.observation.expect("the observation").framework;
    assert!(detected.is_some());

    assert_eq!(claim(&mut gate, 50, &[]).await.expect("a claim").probes.len(), 1);
    let old = vec![failure_entry(&id, pb::AgentProbeFailure::Dns.into(), 0), credential_entry(&id, pb::AgentCredentialResult::Accepted)];
    assert_eq!(observe(&mut gate, old).await.expect("a report"), (2, 0));
    let update = pb::UpdateExternalAgentRequest {
        agent_prn: prn_of(&id),
        version: 2,
        description: Some("new".to_owned()),
        health_path: Some("/up".to_owned()),
        ..Default::default()
    };
    let agent = admin.admin.update_external_agent(req(update)).await.expect("update").into_inner().agent.expect("the agent");
    assert_eq!((agent.declared_framework.as_str(), agent.description.as_str()), ("My own", "new"));
    assert_eq!(agent.observation.expect("the observation").framework, detected);
}

// SMA-1052: the detection probe.

/// A gateway gets the detection work only when it names the kind. One call can ask for the two kinds.
#[tokio::test]
async fn a_claim_gives_detection_work_only_on_request() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    for n in [1, 2] {
        register_external(&db, &AgentId::new(org(), u(n)), &format!("agent-{n}")).await;
    }
    let mut c = serve(&db, gateway()).await;
    let (health, detection) = (i32::from(pb::AgentProbeKind::Health), i32::from(pb::AgentProbeKind::Detection));
    let kinds = async |c: &mut Clients, max: u32, asked: &[i32]| {
        let answer = claim(c, max, asked).await.expect("a claim");
        answer.probes.iter().map(|p| p.kind).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&mut c, 50, &[]).await, [health, health], "an older gateway names no kind");
    assert_eq!(kinds(&mut c, 50, &[health]).await, [0; 0]);
    assert_eq!(kinds(&mut c, 1, &[detection]).await, [detection]);

    db.execute_unprepared("UPDATE agent_observation SET health_due_at = now(), health_claim_expires_at = NULL")
        .await
        .expect("due again");
    assert_eq!(kinds(&mut c, 50, &[detection, 99, health]).await, [health, health, detection]);

    db.execute_unprepared("UPDATE agent_observation SET health_due_at = now(), health_claim_expires_at = NULL, detection_due_at = now(), detection_claim_expires_at = NULL")
        .await
        .expect("due again");
    assert_eq!(kinds(&mut c, 3, &[health, detection]).await, [health, health, detection], "one limit for the two kinds");
}

/// Criterion 8: a detection with its claim is stored, and the declared value stays the effective value. A
/// second detection is due only later. A claim id that is not valid is ignored.
#[tokio::test]
async fn a_detection_probe_reports_with_its_claim() {
    use pb::AgentFrameworkConfidence as Confidence;
    use pb::AgentFrameworkSource as Source;
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let id = AgentId::new(org(), u(1));
    register_external(&db, &id, "support").await;
    let mut admin = serve(&db, key(MANAGE)).await;
    let mut gate = serve(&db, gateway()).await;
    admin.admin.set_declared_framework(req(declare_request(&prn_of(&id), 1, "langgraph"))).await.expect("declare");
    let kind = [i32::from(pb::AgentProbeKind::Detection)];
    let probe = claim(&mut gate, 50, &kind).await.expect("a claim").probes.remove(0);
    let report = |claim_id: &str| {
        let found = pb::AgentFrameworkObservation {
            claim_id: claim_id.to_owned(),
            ..framework("helikon", "0.9.14", Confidence::High)
        };
        vec![framework_entry(&id, found)]
    };
    for bad in ["x", "0", "-1", "2"] {
        assert_eq!(observe(&mut gate, report(bad)).await.expect("a report"), (0, 1), "{bad}");
    }
    assert_eq!(get(&mut admin, &id).await.observation.expect("the observation").framework, None);
    assert_eq!(observe(&mut gate, report(&probe.claim_id)).await.expect("a report"), (1, 0));

    let agent = get(&mut admin, &id).await;
    assert_eq!(shown(&agent), ("langgraph", Source::Declared, ""));
    let found = agent.observation.expect("the observation").framework.expect("the detection");
    assert_eq!((found.framework.as_str(), found.version.as_str()), ("helikon", "0.9.14"));
    assert_eq!((agent.route_generation, agent.version), (1, 2), "the report changes no number");
    // The period of the server is one day.
    let next = "SELECT count(*) AS n FROM agent_observation WHERE detection_claim_expires_at IS NULL \
                AND detection_due_at BETWEEN now() + interval '21 hours' AND now() + interval '27 hours'";
    assert_eq!(support::scalar_i64(&db, next).await, 1);
}
