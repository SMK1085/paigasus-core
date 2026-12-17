// SPDX-License-Identifier: Apache-2.0

//! The three agent policy RPCs of `ToolPolicyService` over gRPC (SMA-793 Task 5). Docker-gated
//! like the other gRPC suites. The agent set needs no compiler, but the capability toggle and the
//! probe of the compiler still switch the service on.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::event_outbox;
use paigasus_iam_core::tool_policy::{STARTER_TOOL_POLICY_SOURCE, tenant_schema_json};
use paigasus_iam_core::{IdGenerator, PrincipalId};
use paigasus_kernel::Prn;
use paigasus_kernel::agent_policy::DEFAULT_AGENT_POLICY;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{GetAgentPolicySetRequest, GetCompiledAgentPoliciesRequest, PutAgentPolicySetRequest, PutAgentPolicySetResponse, put_agent_policy_set_response};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use support::{MockIdp, accepted_result, fake_compiler_script};
use tempfile::TempDir;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::ContainerAsync;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};

const ALLOW_ALL: &str = "@id(\"allow-all\")\npermit(principal, action, resource);\n";

struct Env {
    _node: ContainerAsync<Postgres>,
    _dir: TempDir,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    /// The token of a platform admin. It also owns the organization.
    admin: String,
    org_prn: String,
}

impl Env {
    fn client(&self) -> ToolPolicyServiceClient<Channel> {
        ToolPolicyServiceClient::new(self.ch.clone())
    }

    /// A principal with no grant but the given role at the organization, and its token.
    async fn principal_with(&self, sub: &str, role: &str) -> String {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        support::seed_org_role(&self.state, &prn, &self.org_prn, role).await;
        token
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// `enabled`: the config toggle. The compiler script is always present.
async fn setup(enabled: bool) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let path = fake_compiler_script(dir.path(), &accepted_result(STARTER_TOOL_POLICY_SOURCE, &tenant_schema_json(&[])));
    let (state, idp) = support::state_with_tool_policies(db, enabled, &path).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("ap-admin", Some("ap-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let out = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization");
    let org_prn = out.organization.id.canonical();
    Some(Env {
        _node: node,
        _dir: dir,
        state,
        idp,
        ch,
        server,
        admin,
        org_prn,
    })
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

fn put(org: &str, source: &str, expected: u64) -> PutAgentPolicySetRequest {
    PutAgentPolicySetRequest {
        org_prn: org.to_string(),
        source: source.to_string(),
        expected_version: expected,
    }
}

fn get(org: &str) -> GetAgentPolicySetRequest {
    GetAgentPolicySetRequest { org_prn: org.to_string() }
}

fn get_compiled(org: &str) -> GetCompiledAgentPoliciesRequest {
    GetCompiledAgentPoliciesRequest { org_prn: org.to_string() }
}

fn assert_status(status: &Status, code: Code, reason: &str) {
    assert_eq!((status.code(), support::reason_of(status).as_str()), (code, reason), "{status:?}");
}

async fn accepted(env: &Env, source: &str, expected: u64) -> u64 {
    let out = env
        .client()
        .put_agent_policy_set(authed(put(&env.org_prn, source, expected), &env.admin))
        .await
        .expect("the put is answered")
        .into_inner();
    match out.result {
        Some(put_agent_policy_set_response::Result::Accepted(v)) => v.version,
        other => panic!("not accepted: {other:?}"),
    }
}

fn rejected(out: PutAgentPolicySetResponse) -> Vec<(String, String)> {
    match out.result {
        Some(put_agent_policy_set_response::Result::Rejected(r)) => r.rejections.into_iter().map(|x| (x.reason, x.message)).collect(),
        other => panic!("not rejected: {other:?}"),
    }
}

async fn set_published_rows(env: &Env) -> Vec<event_outbox::Model> {
    event_outbox::Entity::find()
        .filter(event_outbox::Column::EventType.eq("iam.agent_policy.set_published"))
        .all(&env.state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn get_with_no_set_returns_version_zero_and_the_default_source() {
    let Some(env) = setup(true).await else { return };
    let set = env.client().get_agent_policy_set(authed(get(&env.org_prn), &env.admin)).await.unwrap().into_inner().set.unwrap();
    assert_eq!((set.version, set.source.as_str()), (0, DEFAULT_AGENT_POLICY));
    assert_eq!(set.org_id, support::principal_uuid(&env.org_prn).to_string());
    assert!(set.created_at.is_none());
}

#[tokio::test]
async fn get_compiled_with_no_set_returns_version_zero_and_the_compiled_default() {
    let Some(env) = setup(true).await else { return };
    let got = env.client().get_compiled_agent_policies(authed(get_compiled(&env.org_prn), &env.admin)).await.unwrap().into_inner();
    let expected = paigasus_kernel::agent_policy::compile(DEFAULT_AGENT_POLICY).unwrap();
    assert_eq!((got.version, got.cedar, got.schema_revision), (0, expected.cedar, expected.schema_revision));
}

#[tokio::test]
async fn a_put_with_expected_zero_creates_version_one_and_enqueues_one_event() {
    let Some(env) = setup(true).await else { return };
    assert_eq!(accepted(&env, ALLOW_ALL, 0).await, 1);
    let rows = set_published_rows(&env).await;
    assert_eq!(rows.len(), 1);
    let payload: serde_json::Value = serde_json::from_str(&rows[0].payload).unwrap();
    assert_eq!(payload["org_id"], support::principal_uuid(&env.org_prn).to_string());
    assert_eq!(payload["version"], 1);
    // The reads now answer with the stored version.
    let set = env.client().get_agent_policy_set(authed(get(&env.org_prn), &env.admin)).await.unwrap().into_inner().set.unwrap();
    assert_eq!((set.version, set.source.as_str()), (1, ALLOW_ALL));
    assert!(set.created_at.is_some());
    let compiled = env.client().get_compiled_agent_policies(authed(get_compiled(&env.org_prn), &env.admin)).await.unwrap().into_inner();
    assert_eq!(compiled.version, 1);
    assert!(compiled.cedar.contains("allow-all"), "{}", compiled.cedar);
}

#[tokio::test]
async fn a_stale_expected_version_is_a_conflict() {
    let Some(env) = setup(true).await else { return };
    assert_eq!(accepted(&env, ALLOW_ALL, 0).await, 1);
    let status = env.client().put_agent_policy_set(authed(put(&env.org_prn, ALLOW_ALL, 0), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::Aborted, "tool-policy-version-conflict");
    let status = env.client().put_agent_policy_set(authed(put(&env.org_prn, ALLOW_ALL, u64::MAX), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::Aborted, "tool-policy-version-conflict");
    assert_eq!(set_published_rows(&env).await.len(), 1);
}

#[tokio::test]
async fn a_put_that_does_not_compile_is_rejected() {
    let Some(env) = setup(true).await else { return };
    let no_id = "permit(principal, action, resource);\n";
    let out = env.client().put_agent_policy_set(authed(put(&env.org_prn, no_id, 0), &env.admin)).await.unwrap().into_inner();
    let got: Vec<String> = rejected(out).into_iter().map(|r| r.0).collect();
    assert_eq!(got, vec!["tool-policy-id-invalid".to_string()]);
    let out = env
        .client()
        .put_agent_policy_set(authed(put(&env.org_prn, "this is not cedar", 0), &env.admin))
        .await
        .unwrap()
        .into_inner();
    let got: Vec<String> = rejected(out).into_iter().map(|r| r.0).collect();
    assert_eq!(got, vec!["tool-policy-invalid".to_string()]);
    assert!(set_published_rows(&env).await.is_empty());
}

#[tokio::test]
async fn a_duplicate_id_is_rejected_with_the_tool_policy_shape() {
    let Some(env) = setup(true).await else { return };
    let twice = format!("{ALLOW_ALL}{ALLOW_ALL}");
    let out = env.client().put_agent_policy_set(authed(put(&env.org_prn, &twice, 0), &env.admin)).await.unwrap().into_inner();
    let got = rejected(out);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "tool-policy-id-invalid");
    assert!(!got[0].1.is_empty());
}

#[tokio::test]
async fn an_org_member_cannot_put_and_an_org_admin_of_another_org_is_denied() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let member = env.principal_with("ap-member", "org_member").await;
    let status = c.put_agent_policy_set(authed(put(&env.org_prn, ALLOW_ALL, 0), &member)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");

    let admin_prn = support::provision(&env.state, &env.admin).await;
    let org_b = env
        .state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "globex", "Globex")
        .await
        .unwrap()
        .organization
        .id
        .canonical();
    let org_admin = env.principal_with("ap-org-admin", "org_admin").await;
    // The control: the same token writes the set of its own organization.
    c.put_agent_policy_set(authed(put(&env.org_prn, ALLOW_ALL, 0), &org_admin)).await.expect("own organization");
    let status = c.put_agent_policy_set(authed(put(&org_b, ALLOW_ALL, 0), &org_admin)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
    let status = c.get_agent_policy_set(authed(get(&org_b), &org_admin)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
    let status = c.get_compiled_agent_policies(authed(get_compiled(&org_b), &org_admin)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
    let ghost = paigasus_iam::adapters::id::KernelIdGenerator.new_organization_id().canonical();
    let status = c.put_agent_policy_set(authed(put(&ghost, ALLOW_ALL, 0), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::NotFound, "not-found");
}

#[tokio::test]
async fn the_capability_off_disables_the_three_rpcs() {
    let Some(env) = setup(false).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let answers = [
        c.put_agent_policy_set(authed(put(&org, ALLOW_ALL, 0), &env.admin)).await.unwrap_err(),
        c.get_agent_policy_set(authed(get(&org), &env.admin)).await.unwrap_err(),
        c.get_compiled_agent_policies(authed(get_compiled(&org), &env.admin)).await.unwrap_err(),
    ];
    for status in &answers {
        assert_status(status, Code::Unimplemented, &support::wire(ErrorReason::CapabilityDisabled));
    }
}

/// A forgotten stub answers UNIMPLEMENTED. With the capability on, each RPC must answer with
/// success here.
#[tokio::test]
async fn no_agent_rpc_is_a_stub_when_the_capability_is_on() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    c.put_agent_policy_set(authed(put(&org, ALLOW_ALL, 0), &env.admin)).await.expect("put is served");
    c.get_agent_policy_set(authed(get(&org), &env.admin)).await.expect("get is served");
    c.get_compiled_agent_policies(authed(get_compiled(&org), &env.admin)).await.expect("get compiled is served");
}

/// The agent host role reads the compiled set of its own organization only. It cannot write.
/// This is the control that the org check of `GetCompiledAgentPolicies` needs: `org_admin` holds
/// no `ReadCompiledToolPolicies` even on its own organization.
#[tokio::test]
async fn an_agent_host_reads_compiled_policies_of_its_own_org_only() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let host = env.principal_with("ap-agent-host", "agent_host").await;
    let admin_prn = support::provision(&env.state, &env.admin).await;
    let org_b = env
        .state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "globex", "Globex")
        .await
        .unwrap()
        .organization
        .id
        .canonical();

    let own = c.get_compiled_agent_policies(authed(get_compiled(&env.org_prn), &host)).await.expect("own organization").into_inner();
    assert_eq!(own.version, 0);
    let status = c.get_compiled_agent_policies(authed(get_compiled(&org_b), &host)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
    let status = c.put_agent_policy_set(authed(put(&env.org_prn, ALLOW_ALL, 0), &host)).await.unwrap_err();
    assert_status(&status, Code::PermissionDenied, "forbidden");
}

/// SMA-954 §6.9: a `PutAgentPolicySet` that carries the agent marker (an empty value counts) is
/// `PERMISSION_DENIED` for a `platform_admin` and stores nothing. A marked read stays open, and the
/// unmarked put then creates version 1.
#[tokio::test]
async fn a_marked_put_agent_policy_set_is_permission_denied() {
    let Some(env) = setup(true).await else { return };
    let mut marked = authed(put(&env.org_prn, ALLOW_ALL, 0), &env.admin);
    marked.metadata_mut().insert("paigasus-agent-egress", tonic::metadata::MetadataValue::from_static(""));
    let status = env.client().put_agent_policy_set(marked).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
    assert!(set_published_rows(&env).await.is_empty(), "a marked put must enqueue nothing");

    let mut marked_read = authed(get(&env.org_prn), &env.admin);
    marked_read.metadata_mut().insert("paigasus-agent-egress", tonic::metadata::MetadataValue::from_static("1"));
    let set = env.client().get_agent_policy_set(marked_read).await.unwrap().into_inner().set.unwrap();
    assert_eq!(set.version, 0, "a marked put must store nothing");

    assert_eq!(accepted(&env, ALLOW_ALL, 0).await, 1);
}
