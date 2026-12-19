// SPDX-License-Identifier: Apache-2.0

//! The MCP server registry over gRPC (the MCP gateway): `PutMcpServer`, `DeleteMcpServer`,
//! `ListMcpServers`, the `mcp_servers` field of `GetCompiledToolPolicies`, and the
//! `InvokeMcpTool` action through `IsAuthorized`. Docker-gated, with the harness of
//! `grpc_tool_policies.rs`.

mod support;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::config::ToolPoliciesConfig;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::tool_policy::{STARTER_TOOL_POLICY_SOURCE, tenant_schema_json};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{DeleteMcpServerRequest, GetCompiledToolPoliciesRequest, IsAuthorizedRequest, ListMcpServersRequest, McpServer, PutMcpServerRequest};
use support::{MockIdp, accepted_result, fake_compiler_script};
use tempfile::TempDir;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::ContainerAsync;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};

struct Env {
    _node: ContainerAsync<Postgres>,
    _dir: TempDir,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    /// The token of a platform admin. It also owns the organization.
    admin: String,
    admin_prn: String,
    org_prn: String,
    org_uuid: uuid::Uuid,
}

impl Env {
    fn client(&self) -> ToolPolicyServiceClient<Channel> {
        ToolPolicyServiceClient::new(self.ch.clone())
    }

    fn authz(&self) -> AuthorizationServiceClient<Channel> {
        AuthorizationServiceClient::new(self.ch.clone())
    }

    fn admin_id(&self) -> PrincipalId {
        PrincipalId::from_prn(Prn::parse(&self.admin_prn).unwrap())
    }

    /// A principal with one grant of `role` at the node `node_prn`. Returns its token and PRN.
    async fn principal_with(&self, sub: &str, role: &str, node_prn: &str) -> (String, String) {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        support::seed_org_role(&self.state, &prn, node_prn, role).await;
        (token, prn)
    }

    /// `IsAuthorized` about the caller itself.
    async fn allowed_self(&self, token: &str, principal_prn: &str, action: &str, resource_prn: &str) -> bool {
        let req = IsAuthorizedRequest {
            principal_prn: principal_prn.to_string(),
            action: action.to_string(),
            resource_prn: resource_prn.to_string(),
            context: Default::default(),
        };
        self.authz().is_authorized(authed(req, token)).await.expect("a self query is answered").into_inner().allowed
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn setup(enabled: bool) -> Option<Env> {
    setup_with(enabled, None).await
}

/// `max_mcp_servers`: `None` keeps the default limit. Otherwise the wiring of
/// `support::state_with_tool_policies` with that limit.
async fn setup_with(enabled: bool, max_mcp_servers: Option<usize>) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let path = fake_compiler_script(dir.path(), &accepted_result(STARTER_TOOL_POLICY_SOURCE, &tenant_schema_json(&[])));
    let (state, idp) = match max_mcp_servers {
        None => support::state_with_tool_policies(db, enabled, &path).await,
        Some(max) => {
            let idp = support::start_mock_idp().await;
            let mut cfg = support::test_config(&idp);
            cfg.tool_policies = ToolPoliciesConfig {
                enabled,
                compiler_path: path.clone(),
                max_mcp_servers: max,
                ..ToolPoliciesConfig::default()
            };
            let state = AppState::new(db, &cfg).await.expect("AppState::new");
            let compiler = paigasus_iam::adapters::policy_compiler::probe(&cfg.tool_policies)
                .await
                .map(|c| Arc::new(c) as Arc<dyn paigasus_iam_core::tool_policy::PolicyCompiler>);
            (state.with_tool_policies(compiler, &cfg.tool_policies), idp)
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("mcp-admin", Some("mcp-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let out = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization");
    let org_prn = out.organization.id.canonical();
    let org_uuid = out.organization.id.uuid();
    Some(Env {
        _node: node,
        _dir: dir,
        state,
        idp,
        ch,
        server,
        admin,
        admin_prn,
        org_prn,
        org_uuid,
    })
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

fn put(org: &str, label: &str, url: &str, enabled: bool) -> PutMcpServerRequest {
    PutMcpServerRequest {
        org_prn: org.to_string(),
        label: label.to_string(),
        url: url.to_string(),
        enabled,
    }
}

fn list(org: &str) -> ListMcpServersRequest {
    ListMcpServersRequest { org_prn: org.to_string() }
}

fn delete(org: &str, label: &str) -> DeleteMcpServerRequest {
    DeleteMcpServerRequest {
        org_prn: org.to_string(),
        label: label.to_string(),
    }
}

fn get_compiled(org: &str) -> GetCompiledToolPoliciesRequest {
    GetCompiledToolPoliciesRequest {
        org_prn: org.to_string(),
        version: None,
    }
}

fn assert_status(status: &Status, code: Code, reason: &str) {
    assert_eq!((status.code(), support::reason_of(status).as_str()), (code, reason), "{status:?}");
}

/// `(label, url, enabled)` of each server, in the order of the answer.
fn summary(servers: &[McpServer]) -> Vec<(&str, &str, bool)> {
    servers.iter().map(|s| (s.label.as_str(), s.url.as_str(), s.enabled)).collect()
}

#[tokio::test]
async fn put_list_delete_round_trip() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();

    // A new label. The stored URL is the parsed form: host in lower case, default port dropped.
    let first = c
        .put_mcp_server(authed(put(&org, "GitHub", "HTTPS://MCP.Example.com:443/v1", true), &env.admin))
        .await
        .expect("the put")
        .into_inner();
    assert!(first.created && !first.url_changed, "{first:?}");
    let server = first.server.expect("the stored server");
    assert_eq!((server.label.as_str(), server.url.as_str(), server.enabled), ("GitHub", "https://mcp.example.com/v1", true));
    assert!(server.created_at.is_some() && server.updated_at.is_some());

    // The same label with another URL is an update.
    let second = c
        .put_mcp_server(authed(put(&org, "GitHub", "https://mcp.example.com/v2", false), &env.admin))
        .await
        .expect("the update")
        .into_inner();
    assert!(!second.created && second.url_changed, "{second:?}");
    assert_eq!(second.server.expect("the stored server").created_at, server.created_at, "the first created_at stays");

    c.put_mcp_server(authed(put(&org, "atlas", "http://atlas.internal:8080/mcp", true), &env.admin))
        .await
        .expect("a second server");
    let listed = c.list_mcp_servers(authed(list(&org), &env.admin)).await.expect("the list").into_inner();
    assert_eq!(
        summary(&listed.servers),
        vec![("atlas", "http://atlas.internal:8080/mcp", true), ("GitHub", "https://mcp.example.com/v2", false)],
        "every server, disabled ones included, sorted by label key"
    );

    // The same label in another case is a duplicate.
    let status = c.put_mcp_server(authed(put(&org, "github", "https://other.example.com/", true), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::AlreadyExists, &support::wire(ErrorReason::McpServerDuplicateLabel));

    // A delete matches the label key; a second delete finds nothing.
    let deleted = c.delete_mcp_server(authed(delete(&org, "GITHUB"), &env.admin)).await.expect("the delete").into_inner();
    assert!(deleted.deleted);
    let again = c.delete_mcp_server(authed(delete(&org, "github"), &env.admin)).await.expect("the second delete").into_inner();
    assert!(!again.deleted);
    let listed = c.list_mcp_servers(authed(list(&org), &env.admin)).await.expect("the list").into_inner();
    assert_eq!(summary(&listed.servers), vec![("atlas", "http://atlas.internal:8080/mcp", true)]);

    // An org member holds no registry action.
    let (member, _) = env.principal_with("mcp-member", "org_member", &org).await;
    let status = c.list_mcp_servers(authed(list(&org), &member)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
    let status = c.put_mcp_server(authed(put(&org, "x", "https://x.example.com/", true), &member)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");

    // An org admin manages and reads the registry of its organization.
    let (org_admin, _) = env.principal_with("mcp-org-admin", "org_admin", &org).await;
    c.put_mcp_server(authed(put(&org, "jira", "https://jira.example.com/mcp", true), &org_admin))
        .await
        .expect("org_admin puts");
    let listed = c.list_mcp_servers(authed(list(&org), &org_admin)).await.expect("org_admin lists").into_inner();
    assert_eq!(listed.servers.len(), 2);
}

/// The fetch carries the enabled servers to a caller that also holds `ReadMcpServers` at the
/// organization (`tool_policy_reader`, the gateway service role). `agent_host` holds
/// `ReadCompiledToolPolicies` but not `ReadMcpServers`: it gets the set and an empty list, not an
/// error.
#[tokio::test]
async fn get_compiled_tool_policies_carries_the_enabled_servers() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    c.put_mcp_server(authed(put(&org, "zeta", "https://zeta.example.com/mcp", true), &env.admin)).await.unwrap();
    c.put_mcp_server(authed(put(&org, "Alpha", "https://alpha.example.com/", true), &env.admin)).await.unwrap();
    c.put_mcp_server(authed(put(&org, "off", "https://off.example.com/", false), &env.admin)).await.unwrap();

    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let fetched = c.get_compiled_tool_policies(authed(get_compiled(&org), &key)).await.expect("the gateway key reads").into_inner();
    assert_eq!(
        summary(&fetched.mcp_servers),
        vec![("Alpha", "https://alpha.example.com/", true), ("zeta", "https://zeta.example.com/mcp", true)],
        "the enabled servers only, sorted by label key"
    );

    let (host, _) = env.principal_with("mcp-agent-host", "agent_host", &org).await;
    let fetched = c.get_compiled_tool_policies(authed(get_compiled(&org), &host)).await.expect("the agent host reads").into_inner();
    assert!(fetched.set.is_some() && fetched.settings.is_some());
    assert!(fetched.mcp_servers.is_empty(), "agent_host holds no ReadMcpServers: {:?}", fetched.mcp_servers);

    // The gateway key cannot write the registry.
    let status = c.put_mcp_server(authed(put(&org, "evil", "https://evil.example.com/", true), &key)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
}

#[tokio::test]
async fn the_rpcs_need_the_capability() {
    let Some(env) = setup(false).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let answers = [
        ("PutMcpServer", c.put_mcp_server(authed(put(&org, "a", "https://a.example.com/", true), &env.admin)).await.unwrap_err()),
        ("DeleteMcpServer", c.delete_mcp_server(authed(delete(&org, "a"), &env.admin)).await.unwrap_err()),
        ("ListMcpServers", c.list_mcp_servers(authed(list(&org), &env.admin)).await.unwrap_err()),
    ];
    for (rpc, status) in &answers {
        assert_status(status, Code::Unimplemented, &support::wire(ErrorReason::CapabilityDisabled));
        let details = tonic_types::StatusExt::get_error_details(status);
        assert_eq!(details.error_info().unwrap().metadata.get("capability").map(String::as_str), Some("iam.tool.policies"), "{rpc}");
    }
}

#[tokio::test]
async fn an_invalid_label_maps_to_mcp_server_label_invalid() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    for bad in ["", "a.b", "has space", &"x".repeat(65)] {
        let status = c.put_mcp_server(authed(put(&org, bad, "https://a.example.com/", true), &env.admin)).await.unwrap_err();
        assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::McpServerLabelInvalid));
    }
    let status = c.delete_mcp_server(authed(delete(&org, "a.b"), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::McpServerLabelInvalid));
    let status = c.put_mcp_server(authed(put(&org, "ok", "ftp://a.example.com/", true), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, &support::wire(ErrorReason::McpServerUrlInvalid));
}

/// `mcp_user` at a team allows `InvokeMcpTool` on that team and its projects, not on the
/// organization above it.
#[tokio::test]
async fn mcp_user_at_a_team_allows_invoke_mcp_tool_on_that_team() {
    let Some(env) = setup(true).await else { return };
    let team = env.state.teams.create(env.org_uuid, "platform", "Platform", &env.admin_id()).await.expect("create the team");
    let team_prn = team.node.id.canonical();
    let (token, prn) = env.principal_with("mcp-team-user", "mcp_user", &team_prn).await;

    assert!(env.allowed_self(&token, &prn, "InvokeMcpTool", &team_prn).await, "allowed on the team of the grant");
    assert!(!env.allowed_self(&token, &prn, "InvokeMcpTool", &env.org_prn).await, "not allowed on the organization above it");
    assert!(!env.allowed_self(&token, &prn, "ManageMcpServers", &team_prn).await, "mcp_user holds InvokeMcpTool only");

    let (gw_token, gw_prn) = env.principal_with("gateway-team-user", "gateway_user", &team_prn).await;
    assert!(!env.allowed_self(&gw_token, &gw_prn, "InvokeMcpTool", &team_prn).await, "gateway_user does not hold InvokeMcpTool");
}

/// `forbid-archived-writes` covers `InvokeMcpTool`: a grant at the organization does not allow it
/// on an archived project.
#[tokio::test]
async fn invoke_mcp_tool_is_denied_on_an_archived_project() {
    let Some(env) = setup(true).await else { return };
    let team = env.state.teams.create(env.org_uuid, "platform", "Platform", &env.admin_id()).await.expect("create the team");
    let live = env.state.projects.create(team.node.id.uuid(), "live", "Live", &env.admin_id()).await.expect("create a project");
    let gone = env.state.projects.create(team.node.id.uuid(), "gone", "Gone", &env.admin_id()).await.expect("create a project");
    env.state.projects.archive(gone.node.id.uuid(), &env.admin_id()).await.expect("archive the project");
    let (token, prn) = env.principal_with("mcp-org-user", "mcp_user", &env.org_prn).await;

    assert!(env.allowed_self(&token, &prn, "InvokeMcpTool", &live.node.id.canonical()).await, "the control: a live project");
    assert!(!env.allowed_self(&token, &prn, "InvokeMcpTool", &gone.node.id.canonical()).await, "an archived project");
}

/// The registry filter of `GetCompiledToolPolicies` must not touch the decision cache. A
/// `ListMcpServers` by the same principal after a fetch must still compute its decision and so
/// write its own audit event (the `TracingAuditSink` line "authz decision"). A cached Allow is
/// never audited again, so a filter that wrote the cache would hide that event.
#[tokio::test]
async fn the_fetch_filter_does_not_hide_the_audit_of_a_later_list() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    c.put_mcp_server(authed(put(&org, "alpha", "https://alpha.example.com/", true), &env.admin)).await.unwrap();
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;

    // The test runtime has one thread, so the spawned server logs to this subscriber.
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let fetched = c.get_compiled_tool_policies(authed(get_compiled(&org), &key)).await.expect("the fetch").into_inner();
    assert_eq!(fetched.mcp_servers.len(), 1, "the control: the key holds ReadMcpServers");
    let audited = |text: &str| {
        text.lines()
            .filter(|l| l.contains("authz decision") && l.contains("action=ReadMcpServers") && l.contains("effect=Allow"))
            .count()
    };
    assert_eq!(audited(&logs.text()), 0, "the filter writes no audit event: {}", logs.text());

    let listed = c.list_mcp_servers(authed(list(&org), &key)).await.expect("the key lists").into_inner();
    assert_eq!(listed.servers.len(), 1);
    assert_eq!(audited(&logs.text()), 1, "the list computes and audits its own decision: {}", logs.text());
}

/// A new label when the organization holds `max_mcp_servers` servers is refused. An update of an
/// existing label at the limit is allowed.
#[tokio::test]
async fn a_new_label_over_the_limit_is_mcp_server_limit_exceeded() {
    let Some(env) = setup_with(true, Some(1)).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    c.put_mcp_server(authed(put(&org, "one", "https://one.example.com/", true), &env.admin))
        .await
        .expect("the first server");
    let status = c.put_mcp_server(authed(put(&org, "two", "https://two.example.com/", true), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::FailedPrecondition, &support::wire(ErrorReason::McpServerLimitExceeded));
    c.put_mcp_server(authed(put(&org, "one", "https://one.example.com/v2", false), &env.admin))
        .await
        .expect("an update at the limit");
}

/// An org admin of another organization is refused on each registry RPC of this organization.
#[tokio::test]
async fn an_org_admin_of_another_org_is_denied_the_registry_rpcs() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    c.put_mcp_server(authed(put(&org, "alpha", "https://alpha.example.com/", true), &env.admin)).await.unwrap();
    let other = env
        .state
        .orgs
        .create(&env.admin_id(), "globex", "Globex")
        .await
        .expect("the second organization")
        .organization
        .id
        .canonical();
    let (foreign, _) = env.principal_with("mcp-foreign-admin", "org_admin", &other).await;
    let answers = [
        c.put_mcp_server(authed(put(&org, "evil", "https://evil.example.com/", true), &foreign)).await.unwrap_err(),
        c.delete_mcp_server(authed(delete(&org, "alpha"), &foreign)).await.unwrap_err(),
        c.list_mcp_servers(authed(list(&org), &foreign)).await.unwrap_err(),
    ];
    for status in &answers {
        assert_status(status, Code::PermissionDenied, "forbidden");
    }
    let listed = c.list_mcp_servers(authed(list(&org), &env.admin)).await.unwrap().into_inner();
    assert_eq!(summary(&listed.servers), vec![("alpha", "https://alpha.example.com/", true)], "nothing changed");
}

/// Adds the agent marker `paigasus-agent-egress` with `value` to a gRPC request (SMA-954).
fn marked<T>(mut req: Request<T>, value: &'static str) -> Request<T> {
    req.metadata_mut().insert("paigasus-agent-egress", tonic::metadata::MetadataValue::from_static(value));
    req
}

/// SMA-954 §6.9: a put and a delete of an MCP server that carry the agent marker (an empty value
/// counts) are `PERMISSION_DENIED` for a `platform_admin`, and store nothing. A marked read stays
/// open. The unmarked put and delete then succeed.
#[tokio::test]
async fn marked_mcp_server_writes_are_permission_denied() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    // One server exists, so a marked delete would have something to remove.
    c.put_mcp_server(authed(put(&org, "kept", "https://kept.example.com/mcp", true), &env.admin)).await.expect("seed");

    for value in ["1", ""] {
        let status = c
            .put_mcp_server(marked(authed(put(&org, "evil", "https://evil.example.com/mcp", true), &env.admin), value))
            .await
            .unwrap_err();
        assert_status(&status, Code::PermissionDenied, "forbidden");
        let status = c
            .put_mcp_server(marked(authed(put(&org, "kept", "https://evil.example.com/mcp", true), &env.admin), value))
            .await
            .unwrap_err();
        assert_status(&status, Code::PermissionDenied, "forbidden");
        let status = c.delete_mcp_server(marked(authed(delete(&org, "kept"), &env.admin), value)).await.unwrap_err();
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }

    // Nothing was stored: the list holds the seeded server, unchanged. The marked read is open.
    let listed = c.list_mcp_servers(marked(authed(list(&org), &env.admin), "1")).await.expect("a marked read").into_inner();
    assert_eq!(summary(&listed.servers), vec![("kept", "https://kept.example.com/mcp", true)]);

    // The unmarked writes pass the check.
    c.put_mcp_server(authed(put(&org, "kept", "https://kept.example.com/v2", true), &env.admin))
        .await
        .expect("an unmarked put");
    let deleted = c.delete_mcp_server(authed(delete(&org, "kept"), &env.admin)).await.expect("an unmarked delete").into_inner();
    assert!(deleted.deleted);
}
