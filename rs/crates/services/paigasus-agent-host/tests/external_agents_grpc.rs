// SPDX-License-Identifier: Apache-2.0

//! The gRPC `ExternalAgentService` and `AgentRouteService` (SMA-1039 spec 6.1 and 6.2). Every test
//! goes through a real tonic server, a stub IAM and a real Postgres.

mod support;

use std::sync::Arc;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::grpc::{AgentRouteGrpcSlot, ExternalAgentGrpcSlot};
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::application::external_agents::{AgentRoutes, ExternalAgentAdmin};
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::{ExternalAgentRegistry, IdSource};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::agent_route_service_client::AgentRouteServiceClient;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::AgentRouteServiceServer;
use paigasus_proto::paigasus::agents::v1::external_agent_service_client::ExternalAgentServiceClient;
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::ExternalAgentServiceServer;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use sea_orm::DatabaseConnection;
use support::external::{blob, external_fields, key_author, register as register_external};
use support::inbox::{insert_agent, migrated_postgres};
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use tonic_types::StatusExt;
use uuid::Uuid;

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

/// One server with the two services over `db`, for a caller with the rights of `iam`.
async fn serve(db: &DatabaseConnection, iam: StubIam) -> Clients {
    let iam = Arc::new(iam);
    let registry = Arc::new(PgExternalAgentRegistry::new(db.clone()));
    let (admin, routes) = (ExternalAgentGrpcSlot::default(), AgentRouteGrpcSlot::default());
    admin.install(Arc::new(ExternalAgentAdmin::new(registry.clone(), iam.clone(), Arc::new(RandomIds), 2))).unwrap();
    routes.install(Arc::new(AgentRoutes::new(registry, iam.clone()))).unwrap();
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
        ("Register", true, code(c.admin.register_external_agent(req(register("second"))).await.map(drop))),
        (
            "Archive",
            true,
            code(c.admin.archive_external_agent(req(pb::ArchiveExternalAgentRequest { agent_prn: prn() })).await.map(drop)),
        ),
    ]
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

/// SMA-1045: the host cannot store a credential yet. It refuses one, and it does not drop it. Tasks
/// 7 and 8 of the plan replace this test.
#[tokio::test]
async fn a_credential_is_refused_and_not_dropped() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let mut c = serve(&db, key(MANAGE)).await;
    let secret = || pb::AgentCredentialSecret { bearer: "CANARY-VALUE".to_owned() };
    let refused = |status: Status| {
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(info(&status, "field"), (reason(ErrorReason::InvalidAgentField), Some("credential".to_owned())));
        assert!(!status.message().contains("CANARY"), "{}", status.message());
    };
    let request = pb::RegisterExternalAgentRequest {
        credential: Some(secret()),
        ..register("support")
    };
    refused(c.admin.register_external_agent(req(request)).await.expect_err("a registration with a credential"));
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM agent").await, 0);

    let made = registered(&mut c, "support").await;
    use pb::update_external_agent_request::CredentialChange::{NewCredential, RemoveCredential};
    for change in [NewCredential(secret()), RemoveCredential(true)] {
        let request = pb::UpdateExternalAgentRequest {
            agent_prn: made.agent_prn.clone(),
            version: 1,
            description: Some("changed".to_owned()),
            credential_change: Some(change),
            ..Default::default()
        };
        refused(c.admin.update_external_agent(req(request)).await.expect_err("an update with a credential"));
    }
    let read = c.admin.get_external_agent(req(pb::GetExternalAgentRequest { agent_prn: made.agent_prn.clone() }));
    assert_eq!(read.await.unwrap().into_inner().agent, Some(made), "no refused update changed the agent");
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
    };
    assert_eq!(found, [want], "the disabled agent is not there");

    for actions in [MANAGE, READ, &["ManageAgents"]] {
        let status = routes(&mut serve(&db, key(actions)).await, false).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "{actions:?}");
    }
    let status = routes(&mut serve(&db, key(ROUTES).self_query_outage()).await, false).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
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
    } = pb::AgentRoute::default();
}
