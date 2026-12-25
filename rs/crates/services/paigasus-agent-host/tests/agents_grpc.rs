// SPDX-License-Identifier: Apache-2.0

//! The gRPC `AgentService` (SMA-852 spec §6.5, §6.6). Every test goes through a real tonic server
//! on a loopback port, with an in-memory registry and a stub IAM, so no test needs Docker.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::grpc::AgentGrpcSlot;
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
use paigasus_agent_host::adapters::iam::{AvailableModel, AvailableProvider, CallerCredential};
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host_core::ids::{AgentId, InboxId};
use paigasus_agent_host_core::ports::AgentRegistry;
use paigasus_agent_host_core::registry::{GatewayModels, ServedModels};
use paigasus_iam_core::model_registry::ApiSupport;
use paigasus_proto::paigasus::agents::v1::agent_service_client::AgentServiceClient;
use paigasus_proto::paigasus::agents::v1::agent_service_server::AgentServiceServer;
use paigasus_proto::paigasus::agents::v1::{
    ArchiveAgentRequest, Compaction, ContextPolicy, CreateAgentRequest, CreateInboxRequest, GetAgentOptionsRequest, GetAgentRequest, GetInboxRequest, ListAgentsRequest, ListInboxesRequest,
    PromptCache, UpdateAgentRequest,
};
use paigasus_proto::paigasus::common::v1::ErrorReason;
use support::memory_registry::{CountingIds, FixedCapabilities, MemoryRegistry, UnreachableRegistry};
use support::stub_iam::{StubIam, TOKEN, available, catalog_gateway, org_prn, principal_prn};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use tonic_types::StatusExt;
use uuid::Uuid;

const BOTH: &[&str] = &["ManageAgents", "ReadAgents"];
const READ_ONLY: &[&str] = &["ReadAgents"];

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> Uuid {
    u(0x500)
}

fn other_org() -> Uuid {
    u(0x600)
}

fn caller() -> Uuid {
    u(0x10)
}

fn agent_uuid() -> Uuid {
    u(0x700)
}

fn inbox_uuid() -> Uuid {
    u(0x800)
}

fn key_iam() -> StubIam {
    StubIam::api_key(caller())
}

/// A registry with the agent and its inbox in `org`.
fn seeded(org: Uuid) -> Arc<MemoryRegistry> {
    let registry = Arc::new(MemoryRegistry::default());
    let agent = registry.seed_agent(org, agent_uuid(), "seeded");
    registry.seed_inbox(&agent, inbox_uuid(), u(0x30));
    registry
}

/// A tonic server on a loopback port and a client of it. `install` false leaves the slot empty.
async fn serve(registry: Arc<dyn AgentRegistry>, iam: &Arc<StubIam>, install: bool) -> AgentServiceClient<Channel> {
    serve_admin(install.then(|| admin(registry, iam, GatewayModels::default()))).await
}

/// The admin of the tests, with no sandbox and an egress limit of two patterns.
fn admin(registry: Arc<dyn AgentRegistry>, iam: &Arc<StubIam>, gateway: GatewayModels) -> AgentAdmin {
    let limit = ["*.example.com", "api.other.com"].map(|d| paigasus_egress_core::parse_domain_pattern(d).unwrap()).to_vec();
    AgentAdmin::new(registry, Arc::new(FixedCapabilities), iam.clone(), Arc::new(CountingIds::default()), gateway).with_egress_limit(limit)
}

async fn serve_admin(admin: Option<AgentAdmin>) -> AgentServiceClient<Channel> {
    let slot = AgentGrpcSlot::default();
    if let Some(admin) = admin {
        slot.install(Arc::new(admin)).unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(AgentServiceServer::new(slot))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    AgentServiceClient::connect(format!("http://{addr}")).await.unwrap()
}

/// A request that carries the bearer token, or none.
fn req<T>(message: T, token: Option<&str>) -> Request<T> {
    let mut request = Request::new(message);
    if let Some(token) = token {
        request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {token}")).unwrap());
    }
    request
}

fn agent_prn(org: Uuid) -> String {
    AgentId::new(org, agent_uuid()).as_prn().canonical()
}

fn inbox_prn(org: Uuid) -> String {
    InboxId::new(org, inbox_uuid()).as_prn().canonical()
}

/// One RPC, with its IAM action.
#[derive(Clone, Copy, Debug)]
struct Rpc {
    name: &'static str,
    action: &'static str,
    /// `true` when the RPC names a row by PRN. Create, list and the options name the org.
    by_id: bool,
}

const RPCS: [Rpc; 9] = [
    Rpc {
        name: "CreateAgent",
        action: "ManageAgents",
        by_id: false,
    },
    Rpc {
        name: "GetAgent",
        action: "ReadAgents",
        by_id: true,
    },
    Rpc {
        name: "ListAgents",
        action: "ReadAgents",
        by_id: false,
    },
    Rpc {
        name: "UpdateAgent",
        action: "ManageAgents",
        by_id: true,
    },
    Rpc {
        name: "ArchiveAgent",
        action: "ManageAgents",
        by_id: true,
    },
    Rpc {
        name: "CreateInbox",
        action: "ManageAgents",
        by_id: true,
    },
    Rpc {
        name: "GetInbox",
        action: "ReadAgents",
        by_id: true,
    },
    Rpc {
        name: "ListInboxes",
        action: "ReadAgents",
        by_id: true,
    },
    Rpc {
        name: "GetAgentOptions",
        action: "ManageAgents",
        by_id: false,
    },
];

/// Call `rpc`. The PRNs of the by-id calls carry `prn_org`; the org of the other calls is
/// `org()`.
async fn call(client: &mut AgentServiceClient<Channel>, rpc: Rpc, prn_org: Uuid, token: Option<&str>) -> Result<(), Status> {
    let fields = |version: i64| UpdateAgentRequest {
        agent_prn: agent_prn(prn_org),
        version,
        name: "renamed".to_owned(),
        model: "m1".to_owned(),
        instructions: "Be brief.".to_owned(),
        tools: vec!["memory".to_owned()],
        context: None,
        egress_domains: None,
    };
    match rpc.name {
        "CreateAgent" => client
            .create_agent(req(
                CreateAgentRequest {
                    org_prn: org_prn(org()),
                    name: "helper".to_owned(),
                    model: "m1".to_owned(),
                    instructions: "Be brief.".to_owned(),
                    tools: vec!["memory".to_owned()],
                    context: None,
                    egress_domains: None,
                },
                token,
            ))
            .await
            .map(drop),
        "GetAgent" => client.get_agent(req(GetAgentRequest { agent_prn: agent_prn(prn_org) }, token)).await.map(drop),
        "ListAgents" => client
            .list_agents(req(
                ListAgentsRequest {
                    org_prn: org_prn(org()),
                    ..Default::default()
                },
                token,
            ))
            .await
            .map(drop),
        "UpdateAgent" => client.update_agent(req(fields(1), token)).await.map(drop),
        "ArchiveAgent" => client.archive_agent(req(ArchiveAgentRequest { agent_prn: agent_prn(prn_org) }, token)).await.map(drop),
        "CreateInbox" => client
            .create_inbox(req(
                CreateInboxRequest {
                    agent_prn: agent_prn(prn_org),
                    principal_prn: principal_prn(u(0x20)),
                },
                token,
            ))
            .await
            .map(drop),
        "GetInbox" => client.get_inbox(req(GetInboxRequest { inbox_prn: inbox_prn(prn_org) }, token)).await.map(drop),
        "ListInboxes" => client
            .list_inboxes(req(
                ListInboxesRequest {
                    agent_prn: agent_prn(prn_org),
                    ..Default::default()
                },
                token,
            ))
            .await
            .map(drop),
        "GetAgentOptions" => client.get_agent_options(req(GetAgentOptionsRequest { org_prn: org_prn(org()) }, token)).await.map(drop),
        other => panic!("unknown rpc {other}"),
    }
}

fn query(action: &str, org: Uuid) -> (CallerCredential, String, String, String) {
    (CallerCredential::ApiKey(TOKEN.to_owned()), principal_prn(caller()), action.to_owned(), org_prn(org))
}

/// The reason, the domain and the metadata of an error `Status`.
fn info(status: &Status) -> (String, String, std::collections::HashMap<String, String>) {
    let details = status.get_error_details();
    let info = details.error_info().expect("an ErrorInfo");
    (info.reason.clone(), info.domain.clone(), info.metadata.clone())
}

fn reason(r: ErrorReason) -> String {
    r.as_wire_reason().expect("a declared reason")
}

async fn run(rpc: Rpc, prn_org: Uuid, registry: Arc<dyn AgentRegistry>, iam: StubIam) -> (Result<(), Status>, Arc<StubIam>) {
    let iam = Arc::new(iam);
    let mut client = serve(registry, &iam, true).await;
    let result = call(&mut client, rpc, prn_org, Some(TOKEN)).await;
    (result, iam)
}

#[tokio::test]
async fn each_rpc_self_queries_the_expected_action_on_the_org() {
    for rpc in RPCS {
        let want = vec![query(rpc.action, org())];

        let (result, iam) = run(rpc, org(), seeded(org()), key_iam().granting(org(), BOTH)).await;
        result.unwrap_or_else(|e| panic!("{}: allowed: {e}", rpc.name));
        assert_eq!(iam.self_query_log(), want, "{}: allowed", rpc.name);

        let (result, iam) = run(rpc, org(), seeded(org()), key_iam().allowing(false)).await;
        let status = result.expect_err(rpc.name);
        assert_eq!(status.code(), Code::PermissionDenied, "{}: denied", rpc.name);
        assert_eq!(info(&status).0, reason(ErrorReason::Forbidden), "{}", rpc.name);
        assert_eq!(status.message(), "the caller may not perform this action", "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}: denied", rpc.name);

        if rpc.action == "ManageAgents" {
            let (result, iam) = run(rpc, org(), seeded(org()), key_iam().granting(org(), READ_ONLY)).await;
            assert_eq!(result.expect_err(rpc.name).code(), Code::PermissionDenied, "{}: read-only grant", rpc.name);
            assert_eq!(iam.self_query_log(), want, "{}: read-only grant", rpc.name);
        }
    }
}

#[tokio::test]
async fn an_api_key_of_another_org_is_permission_denied_and_unavailable_during_an_outage() {
    for rpc in RPCS {
        let scope = org_prn(other_org());
        let want = vec![query(rpc.action, org())];

        // The probe says yes, and the answer is still PERMISSION_DENIED.
        let (result, iam) = run(rpc, org(), seeded(org()), key_iam().with_key_scope(&scope)).await;
        assert_eq!(result.expect_err(rpc.name).code(), Code::PermissionDenied, "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);

        let (result, iam) = run(rpc, org(), seeded(org()), key_iam().with_key_scope(&scope).self_query_outage()).await;
        let status = result.expect_err(rpc.name);
        assert_eq!(status.code(), Code::Unavailable, "{}", rpc.name);
        assert_eq!(info(&status).0, reason(ErrorReason::IamUnavailable), "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);
    }
}

#[tokio::test]
async fn an_unknown_id_is_permission_denied_after_a_probe_against_the_nil_org() {
    for rpc in RPCS.into_iter().filter(|r| r.by_id) {
        let want = vec![query(rpc.action, Uuid::nil())];

        let (result, iam) = run(rpc, org(), Arc::new(MemoryRegistry::default()), key_iam()).await;
        assert_eq!(result.expect_err(rpc.name).code(), Code::PermissionDenied, "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);

        let (result, iam) = run(rpc, org(), Arc::new(MemoryRegistry::default()), key_iam().self_query_outage()).await;
        assert_eq!(result.expect_err(rpc.name).code(), Code::Unavailable, "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);
    }
}

#[tokio::test]
async fn a_prn_whose_uuid_exists_in_another_org_is_permission_denied_after_a_nil_org_probe() {
    // The row is in `org()`. The PRN names the same uuid under `other_org()`. The plan decision:
    // that is an unknown id, and the probe runs against the nil org.
    for rpc in RPCS.into_iter().filter(|r| r.by_id) {
        let want = vec![query(rpc.action, Uuid::nil())];

        let (result, iam) = run(rpc, other_org(), seeded(org()), key_iam().granting(org(), BOTH)).await;
        let status = result.expect_err(rpc.name);
        assert_eq!(status.code(), Code::PermissionDenied, "{}", rpc.name);
        assert_eq!(info(&status).0, reason(ErrorReason::Forbidden), "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);

        let (result, iam) = run(rpc, other_org(), seeded(org()), key_iam().granting(org(), BOTH).self_query_outage()).await;
        assert_eq!(result.expect_err(rpc.name).code(), Code::Unavailable, "{}", rpc.name);
        assert_eq!(iam.self_query_log(), want, "{}", rpc.name);
    }
}

#[tokio::test]
async fn a_missing_authorization_metadata_is_unauthenticated_and_reads_nothing() {
    for rpc in RPCS {
        // No metadata at all.
        let iam = Arc::new(key_iam());
        let mut client = serve(Arc::new(UnreachableRegistry), &iam, true).await;
        let status = call(&mut client, rpc, org(), None).await.expect_err(rpc.name);
        assert_eq!(status.code(), Code::Unauthenticated, "{}", rpc.name);
        assert_eq!(info(&status).0, reason(ErrorReason::InvalidToken), "{}", rpc.name);
        assert_eq!(status.message(), "the bearer credential is missing or not valid", "{}", rpc.name);
        assert!(iam.calls().is_empty(), "{}: IAM was called", rpc.name);

        // A token that IAM refuses.
        let iam = Arc::new(StubIam::unprovisioned());
        let mut client = serve(Arc::new(UnreachableRegistry), &iam, true).await;
        let status = call(&mut client, rpc, org(), Some(TOKEN)).await.expect_err(rpc.name);
        assert_eq!(status.code(), Code::Unauthenticated, "{}", rpc.name);
        assert_eq!(iam.self_queries(), 0, "{}", rpc.name);
    }
}

#[tokio::test]
async fn before_install_every_rpc_is_unavailable_service_migrating() {
    for rpc in RPCS {
        let iam = Arc::new(key_iam());
        let mut client = serve(Arc::new(UnreachableRegistry), &iam, false).await;
        let status = call(&mut client, rpc, org(), Some(TOKEN)).await.expect_err(rpc.name);
        assert_eq!(status.code(), Code::Unavailable, "{}", rpc.name);
        let (reason_text, domain, _) = info(&status);
        assert_eq!(reason_text, reason(ErrorReason::ServiceMigrating), "{}", rpc.name);
        assert_eq!(domain, *paigasus_proto::error::AGENTS_DOMAIN, "{}", rpc.name);
        assert!(iam.calls().is_empty(), "{}: IAM was called", rpc.name);
    }
}

#[tokio::test]
async fn create_agent_wires_to_agent_admin_and_returns_the_agent() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client
        .create_agent(req(
            CreateAgentRequest {
                org_prn: org_prn(org()),
                name: "helper".to_owned(),
                model: "m1".to_owned(),
                instructions: "Be brief.".to_owned(),
                tools: vec!["memory".to_owned()],
                context: None,
                egress_domains: None,
            },
            Some(TOKEN),
        ))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(created.agent_prn, AgentId::new(org(), u(0x1000)).as_prn().canonical());
    assert_eq!(created.org_prn, org_prn(org()));
    assert_eq!((created.name.as_str(), created.model.as_str(), created.instructions.as_str()), ("helper", "m1", "Be brief."));
    assert_eq!(created.tools, vec!["memory".to_owned()]);
    assert_eq!(created.version, 1);
    assert_eq!(created.create_time.unwrap().seconds, 0);
    assert!(created.archive_time.is_none());
}

#[tokio::test]
async fn get_agent_wires_to_agent_admin() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let agent = client
        .get_agent(req(GetAgentRequest { agent_prn: agent_prn(org()) }, Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(agent.agent_prn, agent_prn(org()));
    assert_eq!(agent.name, "seeded");
}

#[tokio::test]
async fn list_agents_wires_and_returns_the_next_page_token() {
    let registry = Arc::new(MemoryRegistry::default());
    for n in 1..=3 {
        registry.seed_agent(org(), u(0x700 + n), &format!("a{n}"));
    }
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(registry, &iam, true).await;
    let list = |size: u32, token: &str| ListAgentsRequest {
        org_prn: org_prn(org()),
        include_archived: false,
        page_size: size,
        page_token: token.to_owned(),
    };
    let first = client.list_agents(req(list(2, ""), Some(TOKEN))).await.unwrap().into_inner();
    assert_eq!(first.agents.len(), 2);
    assert!(!first.next_page_token.is_empty());
    let second = client.list_agents(req(list(2, &first.next_page_token), Some(TOKEN))).await.unwrap().into_inner();
    assert_eq!(second.agents.len(), 1);
    assert!(second.next_page_token.is_empty());

    let status = client.list_agents(req(list(2, "junk"), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).0, reason(ErrorReason::InvalidCursor));
    assert_eq!(status.message(), "the page token is not valid for this list");
    let status = client.list_agents(req(list(101, ""), Some(TOKEN))).await.unwrap_err();
    assert_eq!(info(&status).0, reason(ErrorReason::InvalidPagination));
}

#[tokio::test]
async fn update_agent_wires_and_a_stale_version_is_aborted_with_the_version_metadata() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let update = |version: i64| UpdateAgentRequest {
        agent_prn: agent_prn(org()),
        version,
        name: "renamed".to_owned(),
        model: "m1".to_owned(),
        instructions: "i".to_owned(),
        tools: vec![],
        context: None,
        egress_domains: None,
    };
    let status = client.update_agent(req(update(5), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::Aborted);
    let (reason_text, domain, metadata) = info(&status);
    assert_eq!(reason_text, reason(ErrorReason::AgentVersionMismatch));
    assert_eq!(domain, *paigasus_proto::error::AGENTS_DOMAIN);
    assert_eq!(metadata.get("version").map(String::as_str), Some("1"));

    let updated = client.update_agent(req(update(1), Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    assert_eq!((updated.name.as_str(), updated.version), ("renamed", 2));

    let status = client.update_agent(req(update(-1), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("version"));
}

#[tokio::test]
async fn archive_agent_wires_and_sets_archive_time() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let archived = client
        .archive_agent(req(ArchiveAgentRequest { agent_prn: agent_prn(org()) }, Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert!(archived.archive_time.is_some());

    let update = UpdateAgentRequest {
        agent_prn: agent_prn(org()),
        version: 1,
        name: "n".to_owned(),
        model: "m1".to_owned(),
        instructions: "i".to_owned(),
        tools: vec![],
        context: None,
        egress_domains: None,
    };
    let status = client.update_agent(req(update, Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(status.message(), "the agent is archived");
}

#[tokio::test]
async fn create_inbox_wires_and_a_second_bind_is_already_exists_with_the_inbox_metadata() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let bind = |principal: Uuid| CreateInboxRequest {
        agent_prn: agent_prn(org()),
        principal_prn: principal_prn(principal),
    };
    let inbox = client.create_inbox(req(bind(u(0x20)), Some(TOKEN))).await.unwrap().into_inner().inbox.unwrap();
    assert_eq!(inbox.inbox_prn, InboxId::new(org(), u(0x1000)).as_prn().canonical());
    assert_eq!(inbox.agent_prn, agent_prn(org()));
    assert_eq!(inbox.principal_prn, principal_prn(u(0x20)));

    let status = client.create_inbox(req(bind(u(0x30)), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::AlreadyExists);
    assert_eq!(info(&status).2.get("inbox").map(String::as_str), Some(inbox_prn(org()).as_str()));
    assert!(!status.message().contains(&inbox_prn(org())));

    let status = client
        .create_inbox(req(
            CreateInboxRequest {
                agent_prn: agent_prn(org()),
                principal_prn: "nope".to_owned(),
            },
            Some(TOKEN),
        ))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("principal_prn"));
}

#[tokio::test]
async fn create_inbox_for_a_refused_principal_is_permission_denied() {
    let iam = Arc::new(key_iam().granting(org(), BOTH).binding(false));
    let registry = seeded(org());
    let mut client = serve(registry.clone(), &iam, true).await;
    let status = client
        .create_inbox(req(
            CreateInboxRequest {
                agent_prn: agent_prn(org()),
                principal_prn: principal_prn(u(0x20)),
            },
            Some(TOKEN),
        ))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
    assert_eq!(iam.bind_queries().len(), 1);
    assert_eq!(iam.bind_queries()[0].1, principal_prn(u(0x20)));
}

#[tokio::test]
async fn get_inbox_wires_to_agent_admin() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let inbox = client
        .get_inbox(req(GetInboxRequest { inbox_prn: inbox_prn(org()) }, Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .inbox
        .unwrap();
    assert_eq!(inbox.inbox_prn, inbox_prn(org()));
    assert_eq!(inbox.principal_prn, principal_prn(u(0x30)));
}

#[tokio::test]
async fn list_inboxes_wires_to_agent_admin() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let page = client
        .list_inboxes(req(
            ListInboxesRequest {
                agent_prn: agent_prn(org()),
                ..Default::default()
            },
            Some(TOKEN),
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(page.inboxes.len(), 1);
    assert!(page.next_page_token.is_empty());
}

#[tokio::test]
async fn a_bad_prn_field_is_invalid_argument_with_the_field_name() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let status = client.get_agent(req(GetAgentRequest { agent_prn: "nope".to_owned() }, Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).0, reason(ErrorReason::InvalidAgentField));
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("agent_prn"));
    let status = client.get_inbox(req(GetInboxRequest { inbox_prn: "nope".to_owned() }, Some(TOKEN))).await.unwrap_err();
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("inbox_prn"));
}

#[tokio::test]
async fn get_agent_options_maps_every_field() {
    // `m1` is a gateway model and an agent of another org uses it.
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let with_sandbox = admin(seeded(other_org()), &iam, GatewayModels::new(["m1"])).with_sandbox(true);
    let mut client = serve_admin(Some(with_sandbox)).await;
    let request = GetAgentOptionsRequest { org_prn: org_prn(org()) };
    let options = client.get_agent_options(req(request.clone(), Some(TOKEN))).await.unwrap().into_inner();
    assert_eq!(options.models, ["m1"]);
    assert_eq!(options.tools, ["memory", "Bash"]);
    assert_eq!(options.egress_allow_domains, ["*.example.com", "api.other.com"]);
    assert!(options.gateway_org_taken);

    // With no sandbox and no gateway, `Bash` is absent and the gateway is free.
    let mut client = serve(seeded(other_org()), &iam, true).await;
    let options = client.get_agent_options(req(request, Some(TOKEN))).await.unwrap().into_inner();
    assert_eq!(options.tools, ["memory"]);
    assert!(!options.gateway_org_taken);
}

// ---- the options over the live model catalog (SMA-986) --------------------------------------

/// A model of the IAM list. `room` false gives limits with no room for the default policy.
fn listed(name: &str, provider: AvailableProvider, room: bool) -> AvailableModel {
    let mut model = available(name, provider);
    if !room {
        model.max_output_tokens = 512;
        model.context_window_tokens = 8_192;
    }
    model
}

/// An admin over the live catalog of `org()`. `iam` says what the caller holds. With `refresh`,
/// the catalog has read the list once.
async fn catalog_admin(registry: Arc<dyn AgentRegistry>, iam: StubIam, refresh: bool) -> AgentAdmin {
    catalog_admin_over(registry, iam, refresh, ModelRegistry::default()).await.0
}

/// [`catalog_admin`] over `models`, which can hold a fixed model. It also gives the registry that
/// the catalog fills.
async fn catalog_admin_over(registry: Arc<dyn AgentRegistry>, iam: StubIam, refresh: bool, models: ModelRegistry) -> (AgentAdmin, Arc<ModelRegistry>) {
    let mut reasoner = listed("reasoner", AvailableProvider::OpenAi, true);
    reasoner.api_support = Some(ApiSupport::Responses);
    let iam = Arc::new(iam.with_catalog(
        org(),
        vec![
            reasoner,
            listed("fast", AvailableProvider::Anthropic, true),
            listed("large", AvailableProvider::Anthropic, true),
            listed("tiny", AvailableProvider::Anthropic, false),
            listed("gpt-4o", AvailableProvider::OpenAi, true),
        ],
    ));
    let models = Arc::new(models);
    let dir = tempfile::tempdir().unwrap();
    let catalog = Arc::new(ModelCatalog::new(iam.clone(), Arc::clone(&models), &catalog_gateway(dir.path())).expect("build the catalog"));
    if refresh {
        catalog.refresh_once().await.expect("the first list");
    }
    let admin = AgentAdmin::new(
        registry,
        Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
        iam,
        Arc::new(CountingIds::default()),
        GatewayModels::from_served(Arc::clone(&catalog) as Arc<dyn ServedModels>),
    )
    .with_catalog(catalog);
    (admin, models)
}

/// SMA-996 D9 over gRPC: `CreateAgent` on a model that supports only the Responses API is
/// `InvalidArgument` with `model-api-unsupported`, and it writes nothing.
#[tokio::test]
async fn create_agent_with_a_responses_only_model_is_model_api_unsupported() {
    let registry = Arc::new(MemoryRegistry::default());
    let admin = catalog_admin(Arc::clone(&registry) as Arc<dyn AgentRegistry>, key_iam().granting(org(), BOTH), true).await;
    let mut client = serve_admin(Some(admin)).await;
    let create = CreateAgentRequest {
        org_prn: org_prn(org()),
        name: "responses".to_owned(),
        model: "reasoner".to_owned(),
        instructions: "Be brief.".to_owned(),
        tools: vec![],
        context: None,
        egress_domains: None,
    };
    let status = client.create_agent(req(create, Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    let (reason_text, domain, metadata) = info(&status);
    assert_eq!(reason_text, reason(ErrorReason::ModelApiUnsupported));
    assert_eq!(domain, *paigasus_proto::error::AGENTS_DOMAIN);
    assert_eq!(metadata.get("model").map(String::as_str), Some("reasoner"));
    assert_eq!(metadata.get("api_support").map(String::as_str), Some("responses"));
    let listed = client
        .list_agents(req(
            ListAgentsRequest {
                org_prn: org_prn(org()),
                ..Default::default()
            },
            Some(TOKEN),
        ))
        .await
        .unwrap()
        .into_inner();
    assert!(listed.agents.is_empty(), "the refused create wrote an agent: {:?}", listed.agents);
}

fn options_of(org: Uuid) -> Request<GetAgentOptionsRequest> {
    req(GetAgentOptionsRequest { org_prn: org_prn(org) }, Some(TOKEN))
}

/// The host org gets the models of the catalog that `CreateAgent` accepts: no model that supports
/// only the Responses API and no model that is too small. Each returned model passes `CreateAgent`.
#[tokio::test]
async fn get_agent_options_gives_the_catalog_models_of_the_host_org() {
    let admin = catalog_admin(Arc::new(MemoryRegistry::default()), key_iam().granting(org(), BOTH), true).await;
    let mut client = serve_admin(Some(admin)).await;
    let options = client.get_agent_options(options_of(org())).await.unwrap().into_inner();
    assert_eq!(options.models, ["fast", "gpt-4o", "large"]);
    for model in &options.models {
        let create = CreateAgentRequest {
            org_prn: org_prn(org()),
            name: format!("agent-{model}"),
            model: model.clone(),
            instructions: "Be brief.".to_owned(),
            tools: options.tools.clone(),
            context: None,
            egress_domains: None,
        };
        let created = client.create_agent(req(create, Some(TOKEN))).await;
        assert!(created.is_ok(), "{model}: {created:?}");
    }
}

/// The gateway key fixes the org of the host: another org gets no catalog model.
#[tokio::test]
async fn get_agent_options_gives_no_model_to_another_org() {
    // This stub allows each self-query, so the caller holds `ManageAgents` on the other org too.
    let admin = catalog_admin(Arc::new(MemoryRegistry::default()), key_iam(), true).await;
    let mut client = serve_admin(Some(admin)).await;
    let options = client.get_agent_options(options_of(other_org())).await.unwrap().into_inner();
    assert!(options.models.is_empty(), "{:?}", options.models);
}

/// The one-organization flag reads the served catalog names: an active agent of another org on a
/// catalog model takes the gateway.
#[tokio::test]
async fn get_agent_options_reports_a_catalog_model_of_another_org() {
    let registry = Arc::new(MemoryRegistry::default());
    let agent = registry.seed_agent(other_org(), agent_uuid(), "other");
    registry.set_model(&agent, "fast");
    let admin = catalog_admin(registry, key_iam().granting(org(), BOTH), true).await;
    let mut client = serve_admin(Some(admin)).await;
    let options = client.get_agent_options(options_of(org())).await.unwrap().into_inner();
    assert!(options.gateway_org_taken);
}

/// Before the first list, the answer is an outage, not an empty list. The right is checked first.
#[tokio::test]
async fn get_agent_options_before_the_first_list_is_unavailable() {
    let admin = catalog_admin(Arc::new(UnreachableRegistry), key_iam().granting(org(), BOTH), false).await;
    let mut client = serve_admin(Some(admin)).await;
    let status = client.get_agent_options(options_of(org())).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
    assert_eq!(info(&status).0, reason(ErrorReason::ModelRegistryUnavailable));

    let admin = catalog_admin(Arc::new(UnreachableRegistry), key_iam().granting(org(), READ_ONLY), false).await;
    let mut client = serve_admin(Some(admin)).await;
    let status = client.get_agent_options(options_of(org())).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
    assert_eq!(info(&status).0, reason(ErrorReason::Forbidden));
}

/// A refresh publishes the list before the registry holds the models. In that time the answer is
/// an outage, not an empty list.
#[tokio::test]
async fn get_agent_options_with_a_listed_catalog_and_no_limits_is_unavailable() {
    let (admin, models) = catalog_admin_over(Arc::new(UnreachableRegistry), key_iam().granting(org(), BOTH), true, ModelRegistry::default()).await;
    models.replace(std::collections::HashMap::new());
    let mut client = serve_admin(Some(admin)).await;
    let status = client.get_agent_options(options_of(org())).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
    assert_eq!(info(&status).0, reason(ErrorReason::ModelRegistryUnavailable));
}

/// A fixed model (the test model `scripted`) is usable before the first list. After it, only the
/// host org has models.
#[tokio::test]
async fn get_agent_options_with_a_fixed_model_follows_the_admission_rule() {
    let cases: [(bool, Uuid, &[&str]); 3] = [(false, org(), &["scripted"]), (true, org(), &["fast", "gpt-4o", "large", "scripted"]), (true, other_org(), &[])];
    for (refresh, target, want) in cases {
        let mut models = ModelRegistry::default();
        models.register("scripted", SharedModel::new(ScriptedModel::new(vec![])));
        let (admin, _) = catalog_admin_over(Arc::new(MemoryRegistry::default()), key_iam(), refresh, models).await;
        let mut client = serve_admin(Some(admin)).await;
        let options = client.get_agent_options(options_of(target)).await.unwrap().into_inner();
        assert_eq!(options.models, want, "refresh {refresh}, org {target}");
    }
}

#[tokio::test]
async fn get_agent_options_is_forbidden_without_manage_agents() {
    let iam = Arc::new(key_iam().granting(org(), READ_ONLY));
    let mut client = serve(Arc::new(UnreachableRegistry), &iam, true).await;
    let request = GetAgentOptionsRequest { org_prn: org_prn(org()) };
    let status = client.get_agent_options(req(request, Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
    assert_eq!(info(&status).0, reason(ErrorReason::Forbidden));
}

#[tokio::test]
async fn get_agent_options_refuses_a_bad_org_prn() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(UnreachableRegistry), &iam, true).await;
    let request = GetAgentOptionsRequest { org_prn: "nope".to_owned() };
    let status = client.get_agent_options(req(request, Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).0, reason(ErrorReason::InvalidAgentField));
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("org_prn"));
}

fn create_with(context: Option<ContextPolicy>) -> CreateAgentRequest {
    CreateAgentRequest {
        org_prn: org_prn(org()),
        name: "helper".to_owned(),
        model: "m1".to_owned(),
        instructions: "i".to_owned(),
        tools: vec![],
        context,
        egress_domains: None,
    }
}

fn update_with(version: i64, context: Option<ContextPolicy>) -> UpdateAgentRequest {
    UpdateAgentRequest {
        agent_prn: agent_prn(org()),
        version,
        name: "helper".to_owned(),
        model: "m1".to_owned(),
        instructions: "i".to_owned(),
        tools: vec![],
        context,
        egress_domains: None,
    }
}

fn policy(prompt_cache: Option<PromptCache>, budget: Option<u32>) -> Option<ContextPolicy> {
    Some(ContextPolicy {
        prompt_cache: prompt_cache.map(|p| p as i32),
        overhead_budget_tokens: budget,
        ..Default::default()
    })
}

#[tokio::test]
async fn create_without_context_answers_the_defaults() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client.create_agent(req(create_with(None), Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    let context = created.context.unwrap();
    assert_eq!(context.prompt_cache, Some(PromptCache::FiveMinutes as i32));
    assert_eq!(context.overhead_budget_tokens, Some(16_000));
}

#[tokio::test]
async fn update_with_only_overhead_keeps_the_prompt_cache() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client
        .create_agent(req(create_with(policy(Some(PromptCache::OneHour), None)), Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    let mut update = update_with(created.version, policy(None, Some(800)));
    update.agent_prn = created.agent_prn.clone();
    let updated = client.update_agent(req(update, Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    let context = updated.context.unwrap();
    assert_eq!(context.prompt_cache, Some(PromptCache::OneHour as i32));
    assert_eq!(context.overhead_budget_tokens, Some(800));
}

#[tokio::test]
async fn an_explicit_unspecified_keeps_the_stored_value() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client
        .create_agent(req(create_with(policy(Some(PromptCache::Off), None)), Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(created.context.unwrap().prompt_cache, Some(PromptCache::Off as i32));
    let mut update = update_with(created.version, policy(Some(PromptCache::Unspecified), None));
    update.agent_prn = created.agent_prn.clone();
    let updated = client.update_agent(req(update, Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    assert_eq!(updated.context.unwrap().prompt_cache, Some(PromptCache::Off as i32));
}

#[tokio::test]
async fn a_budget_of_zero_is_invalid_argument() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let status = client.create_agent(req(create_with(policy(None, Some(0))), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("overhead_budget_tokens"));
}

#[tokio::test]
async fn an_unknown_prompt_cache_number_is_invalid_argument() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let bad = Some(ContextPolicy {
        prompt_cache: Some(9),
        ..Default::default()
    });
    let status = client.create_agent(req(create_with(bad), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("context.prompt_cache"));
}

#[tokio::test]
async fn create_without_context_answers_the_compaction_defaults() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client.create_agent(req(create_with(None), Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    let context = created.context.unwrap();
    assert_eq!(context.compaction, Some(Compaction::Summarize as i32));
    assert_eq!(context.compact_at_tokens, None);
    assert_eq!(context.verbatim_runs, Some(2));
    assert_eq!(context.summary_max_tokens, Some(4096));
}

fn threshold_policy(compact_at_tokens: Option<u32>) -> Option<ContextPolicy> {
    Some(ContextPolicy {
        overhead_budget_tokens: Some(2000),
        summary_max_tokens: Some(256),
        compact_at_tokens,
        ..Default::default()
    })
}

async fn created_with_threshold(client: &mut AgentServiceClient<Channel>) -> paigasus_proto::paigasus::agents::v1::Agent {
    let created = client
        .create_agent(req(create_with(threshold_policy(Some(9000))), Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(created.context.as_ref().unwrap().compact_at_tokens, Some(9000));
    created
}

#[tokio::test]
async fn update_with_compact_at_tokens_zero_clears_it() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = created_with_threshold(&mut client).await;
    let mut update = update_with(
        created.version,
        Some(ContextPolicy {
            compact_at_tokens: Some(0),
            ..Default::default()
        }),
    );
    update.agent_prn = created.agent_prn.clone();
    let updated = client.update_agent(req(update, Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    assert_eq!(updated.context.unwrap().compact_at_tokens, None);
}

#[tokio::test]
async fn update_without_compact_at_tokens_keeps_it() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = created_with_threshold(&mut client).await;
    let mut update = update_with(
        created.version,
        Some(ContextPolicy {
            verbatim_runs: Some(3),
            ..Default::default()
        }),
    );
    update.agent_prn = created.agent_prn.clone();
    let updated = client.update_agent(req(update, Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    let context = updated.context.unwrap();
    assert_eq!(context.compact_at_tokens, Some(9000));
    assert_eq!(context.verbatim_runs, Some(3));
}

#[tokio::test]
async fn a_threshold_at_the_overhead_plus_summary_is_invalid_argument() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let status = client.create_agent(req(create_with(threshold_policy(Some(2256))), Some(TOKEN))).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(info(&status).2.get("field").map(String::as_str), Some("compact_at_tokens"));
}

fn create_with_egress(domains: Option<Vec<&str>>) -> CreateAgentRequest {
    CreateAgentRequest {
        org_prn: org_prn(org()),
        name: "helper".to_owned(),
        model: "m1".to_owned(),
        instructions: "Be brief.".to_owned(),
        tools: vec![],
        context: None,
        egress_domains: domains.map(|d| paigasus_proto::paigasus::agents::v1::EgressDomains {
            domains: d.into_iter().map(str::to_owned).collect(),
        }),
    }
}

#[tokio::test]
async fn egress_domains_round_trip_and_an_absent_update_keeps_them() {
    use paigasus_proto::paigasus::agents::v1::EgressDomains;
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client
        .create_agent(req(create_with_egress(Some(vec!["api.example.com", "*.example.com"])), Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(created.egress_domains, vec!["api.example.com".to_owned(), "*.example.com".to_owned()]);
    let update = |egress: Option<EgressDomains>| UpdateAgentRequest {
        agent_prn: created.agent_prn.clone(),
        version: created.version,
        name: "helper".to_owned(),
        model: "m1".to_owned(),
        instructions: "Be brief.".to_owned(),
        tools: vec![],
        context: None,
        egress_domains: egress,
    };
    // An absent message keeps the stored list.
    let kept = client.update_agent(req(update(None), Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    assert_eq!(kept.egress_domains, created.egress_domains);
    let got = client
        .get_agent(req(GetAgentRequest { agent_prn: created.agent_prn.clone() }, Some(TOKEN)))
        .await
        .unwrap()
        .into_inner()
        .agent
        .unwrap();
    assert_eq!(got.egress_domains, created.egress_domains);
    // A present, empty message clears it.
    let mut next = update(Some(EgressDomains { domains: vec![] }));
    next.version = kept.version;
    let cleared = client.update_agent(req(next, Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    assert!(cleared.egress_domains.is_empty());
}

#[tokio::test]
async fn an_egress_domain_outside_the_operator_list_is_invalid_argument() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    for bad in [vec!["evil.org"], vec!["*.other.com"], vec!["api.example.com", "api.example.com"], vec!["not a host"]] {
        let status = client.create_agent(req(create_with_egress(Some(bad.clone())), Some(TOKEN))).await.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{bad:?}");
        assert_eq!(info(&status).2.get("field").map(String::as_str), Some("egress_domains"), "{bad:?}");
    }
}

/// The host of `serve` has no `[sandbox]`, so a create and an update with `Bash` are refused.
#[tokio::test]
async fn a_bash_agent_without_a_sandbox_is_failed_precondition() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(Arc::new(MemoryRegistry::default()), &iam, true).await;
    let created = client.create_agent(req(create_with(None), Some(TOKEN))).await.unwrap().into_inner().agent.unwrap();
    let mut create = create_with(None);
    create.name = "shell".to_owned();
    create.tools = vec!["Bash".to_owned()];
    let mut update = update_with(created.version, None);
    update.agent_prn = created.agent_prn;
    update.tools = vec!["Bash".to_owned()];
    let refused = [
        client.create_agent(req(create, Some(TOKEN))).await.unwrap_err(),
        client.update_agent(req(update, Some(TOKEN))).await.unwrap_err(),
    ];
    for status in refused {
        assert_eq!(status.code(), Code::FailedPrecondition, "{status:?}");
        assert_eq!(info(&status).0, reason(ErrorReason::SandboxNotConfigured));
    }
}

/// A request that carries the agent marker. The value may be empty.
fn marked<T>(message: T, value: &str) -> Request<T> {
    let mut request = req(message, Some(TOKEN));
    request.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from(value).unwrap());
    request
}

#[tokio::test]
async fn marked_create_and_update_are_permission_denied() {
    for value in ["1", ""] {
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let mut client = serve(seeded(org()), &iam, true).await;
        let create = CreateAgentRequest {
            org_prn: org_prn(org()),
            name: "evil".to_owned(),
            model: "m1".to_owned(),
            instructions: "i".to_owned(),
            tools: vec![],
            context: None,
            egress_domains: None,
        };
        let status = client.create_agent(marked(create, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "create, marker {value:?}");
        let status = client.update_agent(marked(update_with(1, None), value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "update, marker {value:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {value:?}: {:?}", iam.calls());
        let listed = client
            .list_agents(req(
                ListAgentsRequest {
                    org_prn: org_prn(org()),
                    ..Default::default()
                },
                Some(TOKEN),
            ))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.agents.len(), 1);
        assert_eq!((listed.agents[0].name.as_str(), listed.agents[0].version), ("seeded", 1));
    }
}

#[tokio::test]
async fn marked_get_agent_options_is_permission_denied() {
    for value in ["1", ""] {
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let mut client = serve(seeded(org()), &iam, true).await;
        let status = client.get_agent_options(marked(GetAgentOptionsRequest { org_prn: org_prn(org()) }, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "get agent options, marker {value:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {value:?}: {:?}", iam.calls());
    }
}

#[tokio::test]
async fn a_marked_list_succeeds() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    let listed = client
        .list_agents(marked(
            ListAgentsRequest {
                org_prn: org_prn(org()),
                ..Default::default()
            },
            "1",
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.agents.len(), 1);
}

/// A registry with the agent and no inbox, so a bind can succeed.
fn seeded_without_inbox(org: Uuid) -> Arc<MemoryRegistry> {
    let registry = Arc::new(MemoryRegistry::default());
    registry.seed_agent(org, agent_uuid(), "seeded");
    registry
}

#[tokio::test]
async fn marked_archive_and_create_inbox_are_permission_denied() {
    for value in ["1", ""] {
        let iam = Arc::new(key_iam().granting(org(), BOTH));
        let mut client = serve(seeded_without_inbox(org()), &iam, true).await;
        let status = client.archive_agent(marked(ArchiveAgentRequest { agent_prn: agent_prn(org()) }, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "archive, marker {value:?}");
        let bind = CreateInboxRequest {
            agent_prn: agent_prn(org()),
            principal_prn: principal_prn(u(0x20)),
        };
        let status = client.create_inbox(marked(bind, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "create inbox, marker {value:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {value:?}: {:?}", iam.calls());
        // Nothing was written: the agent is not archived and it has no inbox.
        let agent = client
            .get_agent(req(GetAgentRequest { agent_prn: agent_prn(org()) }, Some(TOKEN)))
            .await
            .unwrap()
            .into_inner()
            .agent
            .unwrap();
        assert!(agent.archive_time.is_none());
        let listed = client
            .list_inboxes(req(
                ListInboxesRequest {
                    agent_prn: agent_prn(org()),
                    ..Default::default()
                },
                Some(TOKEN),
            ))
            .await
            .unwrap()
            .into_inner();
        assert!(listed.inboxes.is_empty());
    }
}

#[tokio::test]
async fn an_unmarked_archive_and_create_inbox_get_past_the_marker_check() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded_without_inbox(org()), &iam, true).await;
    let bind = CreateInboxRequest {
        agent_prn: agent_prn(org()),
        principal_prn: principal_prn(u(0x20)),
    };
    client.create_inbox(req(bind, Some(TOKEN))).await.expect("unmarked bind");
    let archived = client
        .archive_agent(req(ArchiveAgentRequest { agent_prn: agent_prn(org()) }, Some(TOKEN)))
        .await
        .expect("unmarked archive");
    assert!(archived.into_inner().agent.unwrap().archive_time.is_some());
    assert!(!iam.calls().is_empty());
}

#[tokio::test]
async fn marked_get_and_list_inboxes_succeed() {
    let iam = Arc::new(key_iam().granting(org(), BOTH));
    let mut client = serve(seeded(org()), &iam, true).await;
    client.get_agent(marked(GetAgentRequest { agent_prn: agent_prn(org()) }, "1")).await.expect("marked get agent");
    client.get_inbox(marked(GetInboxRequest { inbox_prn: inbox_prn(org()) }, "")).await.expect("marked get inbox");
    let listed = client
        .list_inboxes(marked(
            ListInboxesRequest {
                agent_prn: agent_prn(org()),
                ..Default::default()
            },
            "1",
        ))
        .await
        .expect("marked list inboxes")
        .into_inner();
    assert_eq!(listed.inboxes.len(), 1);
}
