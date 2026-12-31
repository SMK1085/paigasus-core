// SPDX-License-Identifier: Apache-2.0

//! The tool grant RPCs over gRPC (SMA-917, spec sections 5.4 and 5.8). Docker-gated like the other
//! gRPC suites. The compiler is a shell script that always answers with the same accepted result:
//! the grant rules do not go through the compiler, so the tests read them from the compiled fetch.

mod support;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::uow::recover_txn;
use paigasus_iam::adapters::persistence::{PgToolGrants, SeaOrmUnitOfWork};
use paigasus_iam::config::ToolPoliciesConfig;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::UnitOfWork;
use paigasus_iam_core::tool_grant::{GrantKey, GrantLevel, StoredGrant, SubjectKind, ToolGrantRepository, split_served};
use paigasus_iam_core::tool_policy::tenant_schema_json;
use paigasus_kernel::tool_policy::{Declared, Effect, Facts, Findings, RequestInfo, SessionInfo, ToolInput, ToolInvocation, ToolPolicies, decide};
use paigasus_kernel::{Prn, to_cedar_uid};
use paigasus_proto::paigasus::iam::v1::authn_service_client::AuthnServiceClient;
use paigasus_proto::paigasus::iam::v1::service_account_service_client::ServiceAccountServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_client::ToolPolicyServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    ArchiveProjectRequest, CompiledToolPolicySet, CreateProjectRequest, CreateServiceAccountRequest, DeleteToolGrantRequest, GetCompiledToolPoliciesRequest, GetToolGrantRequest, GetToolGrantResponse,
    GetToolPolicySetRequest, IntrospectApiKeyRequest, IssueApiKeyRequest, ListProjectsRequest, PutToolGrantRequest, PutToolGrantResponse, PutToolPolicySetRequest, PutToolPolicySettingsRequest,
    PutToolRequest, RevokeApiKeyRequest, ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState, ToolGrantSubject, ToolKind, ToolPolicyFailMode, ToolPolicyMode, delete_tool_grant_response,
    put_tool_grant_response, put_tool_policy_set_response, tool_grant_subject,
};
use support::{MockIdp, accepted_result, fake_compiler_script, set_compiler_result};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Response, Status};
use uuid::Uuid;

/// The tenant text of every test: one permit, so a generated grant forbid decides a call.
const TENANT: &str = "@id(\"allow-all\")\npermit(principal, action, resource);\n";
const LOCK_PREFIX: &str = "select live_version, next_revision%";

struct Env {
    _node: support::TestPostgres,
    dir: TempDir,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    admin: String,
    admin_prn: String,
    org_prn: String,
    org: Uuid,
}

impl Env {
    fn client(&self) -> ToolPolicyServiceClient<Channel> {
        ToolPolicyServiceClient::new(self.ch.clone())
    }

    fn tenancy(&self) -> TenancyServiceClient<Channel> {
        TenancyServiceClient::new(self.ch.clone())
    }

    fn admin_id(&self) -> PrincipalId {
        PrincipalId::from_prn(Prn::parse(&self.admin_prn).unwrap())
    }

    /// A principal with one role at the node `node_prn`, and its token.
    async fn principal_with(&self, sub: &str, role: &str, node_prn: &str) -> String {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        support::seed_org_role(&self.state, &prn, node_prn, role).await;
        token
    }

    async fn team(&self, slug: &str) -> String {
        self.state.teams.create(self.org, slug, slug, &self.admin_id()).await.expect("create the team").node.id.canonical()
    }

    async fn project(&self, team_prn: &str, slug: &str) -> String {
        let team = Prn::parse(team_prn).unwrap().resource_id();
        self.state.projects.create(team, slug, slug, &self.admin_id()).await.expect("create the project").node.id.canonical()
    }

    /// An API key scoped to `scope_prn`. Returns its id and its token.
    async fn key(&self, name: &str, scope_prn: &str) -> (String, String) {
        let mut sa = ServiceAccountServiceClient::new(self.ch.clone());
        let account = sa
            .create_service_account(authed(
                CreateServiceAccountRequest {
                    owner_prn: self.org_prn.clone(),
                    name: name.to_string(),
                },
                &self.admin,
            ))
            .await
            .expect("create the service account")
            .into_inner()
            .service_account
            .expect("account");
        let issued = sa
            .issue_api_key(authed(
                IssueApiKeyRequest {
                    service_account_prn: account.prn,
                    scope_prn: scope_prn.to_string(),
                    expires_at: None,
                    scope_actions: Vec::new(),
                    scope_roles: Vec::new(),
                },
                &self.admin,
            ))
            .await
            .expect("issue the key")
            .into_inner();
        (issued.api_key.expect("api_key").id, issued.token)
    }

    async fn compiled(&self) -> CompiledToolPolicySet {
        self.client()
            .get_compiled_tool_policies(authed(
                GetCompiledToolPoliciesRequest {
                    org_prn: self.org_prn.clone(),
                    version: None,
                },
                &self.admin,
            ))
            .await
            .expect("the compiled fetch")
            .into_inner()
            .set
            .expect("a set")
    }

    async fn tenant_version(&self) -> u64 {
        self.client()
            .get_tool_policy_set(authed(
                GetToolPolicySetRequest {
                    org_prn: self.org_prn.clone(),
                    version: None,
                },
                &self.admin,
            ))
            .await
            .expect("the tenant set")
            .into_inner()
            .set
            .expect("a set")
            .version
    }

    async fn put_catalog(&self) {
        let mut c = self.client();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            c.put_tool(authed(
                PutToolRequest {
                    org_prn: self.org_prn.clone(),
                    name: (*name).to_string(),
                    kind: ToolKind::Function as i32,
                    input_schema_json: String::new(),
                    expected_catalog_revision: i as u64,
                },
                &self.admin,
            ))
            .await
            .expect("put a tool");
        }
    }

    async fn put_settings(&self, mode: ToolPolicyMode) {
        self.client()
            .put_tool_policy_settings(authed(
                PutToolPolicySettingsRequest {
                    org_prn: self.org_prn.clone(),
                    mode: mode as i32,
                    fail_mode: ToolPolicyFailMode::Closed as i32,
                    webhooks: None,
                    judge: None,
                },
                &self.admin,
            ))
            .await
            .expect("put the settings");
    }

    /// The catalog `a`, `b`, `c` and a live tenant set in mode enforce.
    async fn prepare(&self) {
        self.put_catalog().await;
        self.put_settings(ToolPolicyMode::LogOnly).await;
        self.put_settings(ToolPolicyMode::Enforce).await;
    }

    async fn put_grant(&self, token: &str, subject: Option<ToolGrantSubject>, names: &[&str], expected: u64) -> Result<PutToolGrantResponse, Status> {
        put_grant(self.ch.clone(), token, subject, names, expected).await
    }

    async fn get_grant(&self, token: &str, subject: Option<ToolGrantSubject>) -> Result<GetToolGrantResponse, Status> {
        self.client().get_tool_grant(authed(GetToolGrantRequest { subject }, token)).await.map(Response::into_inner)
    }

    /// A team grant written by the platform admin. Returns the accepted revision.
    async fn admin_put(&self, subject: Option<ToolGrantSubject>, names: &[&str]) -> u64 {
        accepted(self.put_grant(&self.admin, subject, names, 0).await.expect("the put")).revision
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn put_grant(ch: Channel, token: &str, subject: Option<ToolGrantSubject>, names: &[&str], expected: u64) -> Result<PutToolGrantResponse, Status> {
    ToolPolicyServiceClient::new(ch)
        .put_tool_grant(authed(
            PutToolGrantRequest {
                subject,
                names: names.iter().map(|n| (*n).to_string()).collect(),
                expected_revision: expected,
            },
            token,
        ))
        .await
        .map(Response::into_inner)
}

/// `max_grant_bytes`: the budget of the generated grant rules. `None` keeps the default.
async fn setup(max_grant_bytes: Option<usize>) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let path = fake_compiler_script(dir.path(), &accepted_result(TENANT, &tenant_schema_json(&[])));
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    let mut tp = ToolPoliciesConfig {
        enabled: true,
        compiler_path: path,
        ..ToolPoliciesConfig::default()
    };
    if let Some(bytes) = max_grant_bytes {
        tp.max_grant_bytes = bytes;
    }
    cfg.tool_policies = tp;
    let state = AppState::new(db, &cfg).await.expect("AppState::new");
    let compiler = paigasus_iam::adapters::policy_compiler::probe(&cfg.tool_policies)
        .await
        .map(|compiler| Arc::new(compiler) as Arc<dyn paigasus_iam_core::tool_policy::PolicyCompiler>);
    let state = state.with_tool_policies(compiler, &cfg.tool_policies);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("tg-admin", Some("tg-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let out = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization");
    let org_prn = out.organization.id.canonical();
    let org = Prn::parse(&org_prn).unwrap().resource_id();
    Some(Env {
        _node: node,
        dir,
        state,
        idp,
        ch,
        server,
        admin,
        admin_prn,
        org_prn,
        org,
    })
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

fn node(prn: &str) -> Option<ToolGrantSubject> {
    Some(ToolGrantSubject {
        subject: Some(tool_grant_subject::Subject::NodePrn(prn.to_string())),
    })
}

fn key_subject(id: &str) -> Option<ToolGrantSubject> {
    Some(ToolGrantSubject {
        subject: Some(tool_grant_subject::Subject::ApiKeyId(id.to_string())),
    })
}

fn accepted(response: PutToolGrantResponse) -> paigasus_proto::paigasus::iam::v1::ToolGrantWriteAccepted {
    match response.result.expect("a result") {
        put_tool_grant_response::Result::Accepted(a) => a,
        put_tool_grant_response::Result::Rejected(r) => panic!("the put was rejected: {r:?}"),
    }
}

fn rejected_reasons(response: PutToolGrantResponse) -> Vec<String> {
    match response.result.expect("a result") {
        put_tool_grant_response::Result::Rejected(r) => r.rejections.into_iter().map(|r| r.reason).collect(),
        put_tool_grant_response::Result::Accepted(a) => panic!("the put was accepted: {a:?}"),
    }
}

fn assert_denied(result: Result<impl std::fmt::Debug, Status>) {
    let status = result.expect_err("the call must be denied");
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
}

fn names_of(response: &GetToolGrantResponse) -> Vec<String> {
    response.names.iter().map(|n| n.name.clone()).collect()
}

fn id_of(prn: &str) -> Uuid {
    Prn::parse(prn).unwrap().resource_id()
}

// ---- the authorization table ----------------------------------------------------------------

#[tokio::test]
async fn the_authorization_table_holds() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let project = env.project(&team, "api").await;
    let (key_id, _) = env.key("ci-bot", &project).await;

    let org_admin = env.principal_with("tg-org-admin", "org_admin", &env.org_prn).await;
    let org_member = env.principal_with("tg-org-member", "org_member", &env.org_prn).await;
    let team_admin = env.principal_with("tg-team-admin", "team_admin", &team).await;
    let project_admin = env.principal_with("tg-project-admin", "project_admin", &project).await;

    // A team subject: the org admin saves, the team admin of that team does not.
    assert_denied(env.put_grant(&team_admin, node(&team), &["a", "b"], 0).await);
    let saved = accepted(env.put_grant(&org_admin, node(&team), &["a", "b"], 0).await.expect("org admin saves a team grant"));
    assert!(saved.revision > 0);
    let team_view = env.get_grant(&org_admin, node(&team)).await.expect("get");
    assert_eq!(team_view.set_at_level, ToolGrantLevel::Org as i32, "the saver's level is the org");

    // A project subject: the team admin saves, the project admin of it does not.
    assert_denied(env.put_grant(&project_admin, node(&project), &["a"], 0).await);
    let saved = accepted(env.put_grant(&team_admin, node(&project), &["a"], 0).await.expect("team admin saves a project grant"));
    assert!(saved.revision > 0);
    let project_view = env.get_grant(&team_admin, node(&project)).await.expect("get");
    assert_eq!(project_view.set_at_level, ToolGrantLevel::Team as i32, "the saver's level is the team");

    // A key of the project: the project admin saves, an org member does not.
    assert_denied(env.put_grant(&org_member, key_subject(&key_id), &["a"], 0).await);
    let saved = accepted(env.put_grant(&project_admin, key_subject(&key_id), &["a"], 0).await.expect("project admin saves a key grant"));
    assert!(saved.revision > 0);

    // A read: the team admin reads its team, an org member reads nothing.
    let own = env.get_grant(&team_admin, node(&team)).await.expect("team admin reads its team");
    assert!(own.restricted);
    assert_denied(env.get_grant(&org_member, node(&team)).await);
}

#[tokio::test]
async fn an_unknown_key_id_is_permission_denied() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let unknown = key_subject(&Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_dead_beef).to_string());
    assert_denied(env.get_grant(&env.admin, unknown.clone()).await);
    assert_denied(env.put_grant(&env.admin, unknown, &["a"], 0).await);
}

// ---- the served version ---------------------------------------------------------------------

#[tokio::test]
async fn a_grant_save_does_not_change_the_tenant_set_version() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;

    let tenant_before = env.tenant_version().await;
    let (t0, g0) = split_served(env.compiled().await.version);
    env.admin_put(node(&team), &["a"]).await;
    let tenant_after = env.tenant_version().await;
    let (t1, g1) = split_served(env.compiled().await.version);

    assert_eq!(tenant_before, tenant_after, "the tenant set version does not move");
    assert_eq!((t1, g1), (t0, g0 + 1), "the grants part moves by one");
    assert_eq!(t0, tenant_before);
}

#[tokio::test]
async fn two_parallel_grant_saves_for_different_subjects_both_land() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let (one, two) = (env.team("one").await, env.team("two").await);

    let (r1, r2) = tokio::join!(env.put_grant(&env.admin, node(&one), &["a"], 0), env.put_grant(&env.admin, node(&two), &["b"], 0));
    accepted(r1.expect("first put"));
    accepted(r2.expect("second put"));

    let cedar = env.compiled().await.cedar_policies;
    for prn in [&one, &two] {
        let id = format!("grant/team/{}", id_of(prn));
        assert!(cedar.contains(&id), "{id} is missing from:\n{cedar}");
    }
}

// ---- the locks ------------------------------------------------------------------------------

/// The grants row of the org exists, so a racer blocks on the row lock and not on an insert.
async fn seed_lock_row(env: &Env) {
    let repo = PgToolGrants::new(env.state.db.clone());
    let tx = SeaOrmUnitOfWork::new(env.state.db.clone()).begin().await.unwrap();
    repo.lock_state_in(&*tx, env.org).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_grant_save_waits_for_the_grants_lock() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    seed_lock_row(&env).await;

    let repo = PgToolGrants::new(env.state.db.clone());
    let holder = SeaOrmUnitOfWork::new(env.state.db.clone()).begin().await.unwrap();
    repo.lock_state_in(&*holder, env.org).await.unwrap();
    let holder_pid = support::race::backend_pid(recover_txn(&*holder).unwrap()).await;

    let (ch, token) = (env.ch.clone(), env.admin.clone());
    let mut racer = tokio::spawn(async move { put_grant(ch, &token, node(&team), &["a"], 0).await });
    support::race::expect_racer_blocked(&env.state.db, holder_pid, &mut racer, LOCK_PREFIX, |r| format!("{r:?}")).await;

    holder.commit().await.unwrap();
    let saved = accepted(racer.await.unwrap().expect("the put succeeds after the lock is free"));
    assert!(saved.revision > 0);
}

/// The answer of a grant write: the rejection reasons, or the gRPC code.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Accepted,
    Rejected(Vec<String>),
    Failed(Code),
}

impl Answer {
    fn rejected(reason: &str) -> Self {
        Self::Rejected(vec![reason.to_string()])
    }
}

/// A put when `put` is true, else a delete.
async fn write_grant(ch: Channel, token: &str, subject: Option<ToolGrantSubject>, put: bool, expected: u64) -> Answer {
    if put {
        return match put_grant(ch, token, subject, &["a"], expected).await {
            Ok(response) => match response.result.expect("a result") {
                put_tool_grant_response::Result::Accepted(_) => Answer::Accepted,
                put_tool_grant_response::Result::Rejected(r) => Answer::Rejected(r.rejections.into_iter().map(|x| x.reason).collect()),
            },
            Err(status) => Answer::Failed(status.code()),
        };
    }
    let request = DeleteToolGrantRequest { subject, expected_revision: expected };
    match ToolPolicyServiceClient::new(ch).delete_tool_grant(authed(request, token)).await {
        Ok(response) => match response.into_inner().result.expect("a result") {
            delete_tool_grant_response::Result::Accepted(_) => Answer::Accepted,
            delete_tool_grant_response::Result::Rejected(r) => Answer::Rejected(r.rejections.into_iter().map(|x| x.reason).collect()),
        },
        Err(status) => Answer::Failed(status.code()),
    }
}

/// The change that another caller commits while the grant write waits for the lock.
enum Change {
    ArchiveProject(Uuid),
    ArchiveTeam(Uuid),
    RevokeKey(String),
}

/// A write of each kind passes its checks, waits for the grants lock, and then the subject
/// changes. The write must get the answer that it gets when the change comes first, and the
/// stored grant must stay as it is.
async fn a_change_during_the_wait_refuses(put: bool) {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let repo = PgToolGrants::new(env.state.db.clone());

    let own_team = env.team("own").await;
    let own_project = env.project(&own_team, "own-api").await;
    let key_project = env.project(&own_team, "key-api").await;
    let (key, _) = env.key("ci-bot", &key_project).await;
    let scope_project = env.project(&own_team, "scope-api").await;
    let (scope_key, _) = env.key("scope-bot", &scope_project).await;
    let team = env.team("gone").await;
    let project_of_team = env.project(&team, "team-api").await;
    let lone_team = env.team("lone").await;

    let cases = [
        (
            "archived project",
            SubjectKind::Project,
            own_project.clone(),
            Change::ArchiveProject(id_of(&own_project)),
            Answer::rejected("tool-grant-subject-archived"),
        ),
        (
            "archived team, itself",
            SubjectKind::Team,
            lone_team.clone(),
            Change::ArchiveTeam(id_of(&lone_team)),
            Answer::rejected("tool-grant-subject-archived"),
        ),
        ("revoked key", SubjectKind::Key, key.clone(), Change::RevokeKey(key), Answer::rejected("tool-grant-subject-invalid")),
        // The parent is archived: `forbid-archived-writes` denies the write.
        (
            "archived team of a project",
            SubjectKind::Project,
            project_of_team,
            Change::ArchiveTeam(id_of(&team)),
            Answer::Failed(Code::PermissionDenied),
        ),
        (
            "archived scope of a key",
            SubjectKind::Key,
            scope_key,
            Change::ArchiveProject(id_of(&scope_project)),
            Answer::Failed(Code::PermissionDenied),
        ),
    ];
    for (what, kind, name, change, want) in cases {
        let (subject, id) = match kind {
            SubjectKind::Key => (key_subject(&name), name.parse::<paigasus_iam_core::ApiKeyId>().expect("a key id").uuid()),
            _ => (node(&name), id_of(&name)),
        };
        let grant_key = GrantKey { org: env.org, kind, id };
        // A delete needs a grant to remove. A put starts with none.
        let expected = if put { 0 } else { env.admin_put(subject.clone(), &["a"]).await };
        seed_lock_row(&env).await;
        let before = repo.grant(&grant_key).await.unwrap();

        let holder = SeaOrmUnitOfWork::new(env.state.db.clone()).begin().await.unwrap();
        repo.lock_state_in(&*holder, env.org).await.unwrap();
        let holder_pid = support::race::backend_pid(recover_txn(&*holder).unwrap()).await;
        let mut racer = tokio::spawn({
            let (ch, token, subject) = (env.ch.clone(), env.admin.clone(), subject.clone());
            async move { write_grant(ch, &token, subject, put, expected).await }
        });
        support::race::expect_racer_blocked(&env.state.db, holder_pid, &mut racer, LOCK_PREFIX, |r| format!("{r:?}")).await;

        // None of these takes the grants lock, so each commits while the write waits.
        match change {
            Change::ArchiveProject(id) => drop(env.state.projects.archive(id, &env.admin_id()).await.expect("archive the project")),
            Change::ArchiveTeam(id) => drop(env.state.teams.archive(id, &env.admin_id()).await.expect("archive the team")),
            Change::RevokeKey(id) => drop(
                ServiceAccountServiceClient::new(env.ch.clone())
                    .revoke_api_key(authed(RevokeApiKeyRequest { id }, &env.admin))
                    .await
                    .expect("revoke the key"),
            ),
        }
        holder.commit().await.unwrap();

        assert_eq!(racer.await.unwrap(), want, "{what}: the answer after the lock");
        assert_eq!(repo.grant(&grant_key).await.unwrap(), before, "{what}: the stored grant");
        // The same write, sent after the change, is refused by the checks before the lock.
        assert_eq!(write_grant(env.ch.clone(), &env.admin, subject, put, expected).await, want, "{what}: the answer before the lock");
    }
}

#[tokio::test]
async fn a_put_that_waits_for_the_lock_is_refused_when_its_subject_changes() {
    a_change_during_the_wait_refuses(true).await;
}

#[tokio::test]
async fn a_delete_that_waits_for_the_lock_is_refused_when_its_subject_changes() {
    a_change_during_the_wait_refuses(false).await;
}

#[tokio::test]
async fn create_project_waits_for_a_held_grants_lock() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let team_id = id_of(&team);
    seed_lock_row(&env).await;

    // Tx A holds the lock. No team grant is committed yet.
    let repo = PgToolGrants::new(env.state.db.clone());
    let holder = SeaOrmUnitOfWork::new(env.state.db.clone()).begin().await.unwrap();
    repo.lock_state_in(&*holder, env.org).await.unwrap();
    let holder_pid = support::race::backend_pid(recover_txn(&*holder).unwrap()).await;

    let (state, actor) = (env.state.clone(), env.admin_id());
    let mut racer = tokio::spawn(async move { state.projects.create(team_id, "late", "late", &actor).await.map(|v| v.node.id.canonical()) });
    support::race::expect_racer_blocked(&env.state.db, holder_pid, &mut racer, LOCK_PREFIX, |r| format!("{r:?}")).await;

    // Tx A stores a team grant and commits. The racer then sees it.
    let revision = repo.take_revision_in(&*holder, env.org).await.unwrap();
    repo.put_grant_in(
        &*holder,
        &StoredGrant {
            key: GrantKey {
                org: env.org,
                kind: SubjectKind::Team,
                id: team_id,
            },
            names: BTreeSet::from(["a".to_string()]),
            revision,
            set_by: env.admin_prn.clone(),
            set_at_level: GrantLevel::Org,
            catalog_revision: 0,
            updated_at: Utc::now(),
        },
    )
    .await
    .unwrap();
    holder.commit().await.unwrap();

    let project = racer.await.unwrap().expect("the project is created after the lock is free");
    let cedar = env.compiled().await.cedar_policies;
    assert!(cedar.contains(&project), "the team rule lists the new project {project}:\n{cedar}");
}

#[tokio::test]
async fn a_new_project_joins_the_team_rule() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    env.admin_put(node(&team), &["a"]).await;
    let (_, g0) = split_served(env.compiled().await.version);

    let project = env.project(&team, "api").await;
    let compiled = env.compiled().await;
    assert!(compiled.cedar_policies.contains(&project), "the team rule lists {project}:\n{}", compiled.cedar_policies);
    assert_eq!(split_served(compiled.version).1, g0 + 1);
}

// ---- the decision ---------------------------------------------------------------------------

#[tokio::test]
async fn a_project_scoped_key_is_decided_against_the_served_set() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let project = env.project(&team, "api").await;
    let (_, token) = env.key("ci-bot", &project).await;
    env.admin_put(node(&team), &["a"]).await;

    let ctx = AuthnServiceClient::new(env.ch.clone())
        .introspect_api_key(IntrospectApiKeyRequest { token })
        .await
        .expect("introspect")
        .into_inner();
    assert_eq!(ctx.scope_prn, project);

    let set = env.compiled().await;
    let floor = Arc::new(ToolPolicies::compile_floor("").expect("floor"));
    let policies = ToolPolicies::compile(floor, &set.cedar_policies, &set.catalog_names).expect("the served set compiles");
    let principal = to_cedar_uid(&Prn::parse(&ctx.principal_prn).unwrap());
    let facts = Facts::new(principal, env.org, RequestInfo::new(&ctx.scope_prn, "chat_completions", "m", &ctx.key_id), SessionInfo::placeholder());
    let verdict = |name: &str| decide(&ToolInvocation::new(name, ToolInput::Json("{}".into()), Declared::Yes), &facts, &Findings::new(), &policies).decision;
    assert_eq!(verdict("a"), Effect::Allow);
    assert_eq!(verdict("b"), Effect::Deny);
}

// ---- the size budget ------------------------------------------------------------------------

/// The size of the grant rules in the served text: everything after the tenant text.
async fn grant_bytes(env: &Env) -> usize {
    env.compiled().await.cedar_policies.len() - TENANT.len()
}

#[tokio::test]
async fn the_size_budget_rejects_a_save_and_fails_create_project() {
    // A save over the budget.
    {
        let Some(env) = setup(Some(10)).await else { return };
        env.prepare().await;
        let team = env.team("platform").await;
        let reasons = rejected_reasons(env.put_grant(&env.admin, node(&team), &["a"], 0).await.expect("the put answers"));
        assert_eq!(reasons, ["tool-grant-set-too-large"]);
    }

    // Measure the rules of one team grant with no project, and with one project.
    let (empty, one) = {
        let Some(env) = setup(None).await else { return };
        env.prepare().await;
        let team = env.team("platform").await;
        env.admin_put(node(&team), &["a"]).await;
        let empty = grant_bytes(&env).await;
        env.project(&team, "api").await;
        (empty, grant_bytes(&env).await)
    };
    assert!(one >= empty + 20, "a project must add bytes to the team rule: {empty} then {one}");

    // A budget between the two: the grant fits, the project does not.
    let Some(env) = setup(Some(empty + (one - empty) / 2)).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    env.admin_put(node(&team), &["a"]).await;
    let status = env
        .tenancy()
        .create_project(authed(
            CreateProjectRequest {
                team_prn: team.clone(),
                slug: "api".into(),
                name: "api".into(),
            },
            &env.admin,
        ))
        .await
        .expect_err("the project does not fit");
    assert_eq!(support::reason_of(&status), "tool-grant-set-too-large", "{status:?}");
    let listed = env
        .tenancy()
        .list_projects(authed(
            ListProjectsRequest {
                team_prn: team,
                limit: 0,
                offset: 0,
                ..Default::default()
            },
            &env.admin,
        ))
        .await
        .expect("list")
        .into_inner();
    assert!(listed.projects.is_empty(), "the failed create left no project: {listed:?}");
}

// ---- rejections -----------------------------------------------------------------------------

#[tokio::test]
async fn an_archived_subject_and_a_revoked_key_are_rejected() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let project = env.project(&team, "api").await;
    let (archived_key, _) = env.key("old-bot", &project).await;
    let live = env.project(&team, "web").await;
    let (key_id, _) = env.key("ci-bot", &live).await;

    env.tenancy()
        .archive_project(authed(ArchiveProjectRequest { prn: project.clone() }, &env.admin))
        .await
        .expect("archive the project");
    let reasons = rejected_reasons(env.put_grant(&env.admin, node(&project), &["a"], 0).await.expect("the put answers"));
    assert_eq!(reasons, ["tool-grant-subject-archived"]);
    // A key's parent is its scope node. The one audited check runs there, so
    // `forbid-archived-writes` denies a key of the archived project before the application check.
    assert_denied(env.put_grant(&env.admin, key_subject(&archived_key), &["a"], 0).await);

    let revoked = ServiceAccountServiceClient::new(env.ch.clone())
        .revoke_api_key(authed(RevokeApiKeyRequest { id: key_id.clone() }, &env.admin))
        .await;
    revoked.expect("revoke the key");
    let reasons = rejected_reasons(env.put_grant(&env.admin, key_subject(&key_id), &["a"], 0).await.expect("the put answers"));
    assert_eq!(reasons, ["tool-grant-subject-invalid"]);
}

#[tokio::test]
async fn a_tenant_save_with_a_grant_id_is_rejected_over_grpc() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let version = env.tenant_version().await;
    let source = format!("{TENANT}@id(\"grant/team/x\")\nforbid(principal, action, resource);\n");
    set_compiler_result(env.dir.path(), &accepted_result(&source, &tenant_schema_json(&[])));
    let response = env
        .client()
        .put_tool_policy_set(authed(
            PutToolPolicySetRequest {
                org_prn: env.org_prn.clone(),
                source,
                expected_version: version,
            },
            &env.admin,
        ))
        .await
        .expect("the put answers")
        .into_inner();
    match response.result.expect("a result") {
        put_tool_policy_set_response::Result::Rejected(r) => {
            assert!(r.rejections.iter().any(|r| r.reason == "tool-policy-id-invalid" && r.policy_id == "grant/team/x"), "{r:?}");
        }
        put_tool_policy_set_response::Result::Accepted(a) => panic!("the save was accepted: {a:?}"),
    }
}

#[tokio::test]
async fn an_organization_prn_subject_is_invalid_argument() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let status = env.get_grant(&env.admin, node(&env.org_prn)).await.expect_err("get refuses an organization");
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    let status = env.put_grant(&env.admin, node(&env.org_prn), &["a"], 0).await.expect_err("put refuses an organization");
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    for bad in [None, Some(ToolGrantSubject { subject: None })] {
        let status = env.get_grant(&env.admin, bad).await.expect_err("a missing subject");
        assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    }
    let status = env.get_grant(&env.admin, key_subject("not-a-uuid")).await.expect_err("a bad key id");
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
}

/// A team or project PRN with a forged region names a stored node, but it is not the stored
/// canonical PRN. Get, Put and Delete refuse it with `prn-mismatch`, like the node RPCs, and
/// write nothing.
#[tokio::test]
async fn a_subject_prn_with_a_forged_region_is_a_prn_mismatch() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let project = env.project(&team, "api").await;
    let org_member = env.principal_with("tg-org-member", "org_member", &env.org_prn).await;

    for canonical in [&team, &project] {
        let forged = support::prn_with_region(canonical, "eu-west-1");
        let assert_mismatch = |status: Status, rpc: &str| {
            assert_eq!(status.code(), Code::InvalidArgument, "{rpc} {forged}: {status:?}");
            assert_eq!(support::reason_of(&status), "prn-mismatch", "{rpc} {forged}");
        };
        assert_mismatch(env.get_grant(&env.admin, node(&forged)).await.expect_err("get refuses a forged region"), "get");
        assert_mismatch(env.put_grant(&env.admin, node(&forged), &["a"], 0).await.expect_err("put refuses a forged region"), "put");
        let delete = env
            .client()
            .delete_tool_grant(authed(
                DeleteToolGrantRequest {
                    subject: node(&forged),
                    expected_revision: 0,
                },
                &env.admin,
            ))
            .await;
        assert_mismatch(delete.expect_err("delete refuses a forged region"), "delete");
        // The authorization check runs first: a caller with no access learns nothing.
        assert_denied(env.get_grant(&org_member, node(&forged)).await);
        assert_denied(env.put_grant(&org_member, node(&forged), &["a"], 0).await);
        assert!(!env.get_grant(&env.admin, node(canonical)).await.expect("get").restricted, "a refused put writes no grant");
    }
}

// ---- the read -------------------------------------------------------------------------------

#[tokio::test]
async fn get_reports_the_parent_effective_names() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let project = env.project(&team, "api").await;

    let open = env.get_grant(&env.admin, node(&project)).await.expect("get");
    assert!(!open.restricted);
    assert!(open.names.is_empty());
    assert_eq!((open.revision, open.set_by.as_str()), (0, ""));
    let parent: Vec<_> = open.parent_effective.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(parent, ["a", "b", "c"], "the project inherits the whole catalog");

    env.admin_put(node(&team), &["a", "b"]).await;
    let after = env.get_grant(&env.admin, node(&project)).await.expect("get");
    let parent: Vec<_> = after.parent_effective.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(parent, ["a", "b"], "the team grant narrows the parent");

    accepted(env.put_grant(&env.admin, node(&project), &["a", "b"], 0).await.expect("project grant"));
    env.admin_put_team_again(&team, &["a"]).await;
    let narrowed = env.get_grant(&env.admin, node(&project)).await.expect("get");
    assert!(narrowed.restricted);
    let states: Vec<_> = narrowed.names.iter().map(|n| (n.name.as_str(), n.state, n.blocked_at)).collect();
    assert_eq!(
        states,
        [
            ("a", ToolGrantNameState::Effective as i32, ToolGrantLevel::Unspecified as i32),
            ("b", ToolGrantNameState::BlockedAbove as i32, ToolGrantLevel::Team as i32)
        ]
    );
    assert_eq!(names_of(&narrowed), ["a", "b"]);
}

impl Env {
    /// The platform admin saves the team grant again, with the revision it holds.
    async fn admin_put_team_again(&self, team: &str, names: &[&str]) {
        let revision = self.get_grant(&self.admin, node(team)).await.expect("get").revision;
        accepted(self.put_grant(&self.admin, node(team), names, revision).await.expect("the second put"));
    }
}

#[tokio::test]
async fn get_reports_the_enforcement_state() {
    let Some(env) = setup(None).await else { return };
    env.put_catalog().await;
    let team = env.team("platform").await;
    // A team admin cannot read the tenant settings, so the grant answer carries the state.
    let team_admin = env.principal_with("tg-team-admin", "team_admin", &team).await;
    async fn state(env: &Env, token: String, team: String) -> i32 {
        env.get_grant(&token, node(&team)).await.expect("get").enforcement
    }

    assert_eq!(state(&env, team_admin.clone(), team.clone()).await, ToolGrantEnforcement::NoTenantSet as i32);

    let version = env.tenant_version_or_zero().await;
    env.client()
        .put_tool_policy_set(authed(
            PutToolPolicySetRequest {
                org_prn: env.org_prn.clone(),
                source: TENANT.to_string(),
                expected_version: version,
            },
            &env.admin,
        ))
        .await
        .expect("save the tenant set");
    env.put_settings(ToolPolicyMode::LogOnly).await;
    env.put_settings(ToolPolicyMode::Enforce).await;
    assert_eq!(state(&env, team_admin.clone(), team.clone()).await, ToolGrantEnforcement::Enforced as i32);
    env.put_settings(ToolPolicyMode::LogOnly).await;
    assert_eq!(state(&env, team_admin.clone(), team.clone()).await, ToolGrantEnforcement::LogOnly as i32);
    env.put_settings(ToolPolicyMode::Off).await;
    assert_eq!(state(&env, team_admin, team).await, ToolGrantEnforcement::Off as i32);
}

impl Env {
    /// The live tenant version, or 0 when the org has no live tenant set.
    async fn tenant_version_or_zero(&self) -> u64 {
        match self
            .client()
            .get_tool_policy_set(authed(
                GetToolPolicySetRequest {
                    org_prn: self.org_prn.clone(),
                    version: None,
                },
                &self.admin,
            ))
            .await
        {
            Ok(r) => r.into_inner().set.map_or(0, |s| s.version),
            Err(_) => 0,
        }
    }
}

// ---- delete ---------------------------------------------------------------------------------

#[tokio::test]
async fn a_delete_returns_revision_zero_and_the_subject_inherits_again() {
    let Some(env) = setup(None).await else { return };
    env.prepare().await;
    let team = env.team("platform").await;
    let revision = env.admin_put(node(&team), &["a"]).await;

    let response = env
        .client()
        .delete_tool_grant(authed(
            DeleteToolGrantRequest {
                subject: node(&team),
                expected_revision: revision,
            },
            &env.admin,
        ))
        .await
        .expect("delete")
        .into_inner();
    match response.result.expect("a result") {
        delete_tool_grant_response::Result::Accepted(a) => assert_eq!(a.revision, 0),
        delete_tool_grant_response::Result::Rejected(r) => panic!("the delete was rejected: {r:?}"),
    }
    assert!(!env.get_grant(&env.admin, node(&team)).await.expect("get").restricted);
}
