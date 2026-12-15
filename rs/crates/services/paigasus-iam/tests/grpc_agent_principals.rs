// SPDX-License-Identifier: Apache-2.0

//! The two principal checks of `AuthorizationService` over gRPC (SMA-793 Task 6, spec §5.10 and
//! §5.11): `CheckAgentPrincipal` at run start and `CheckPrincipalBind` at the inbox bind.
//! Docker-gated like the other gRPC suites.
//!
//! The fixture: a plain user `owner` creates organization A, so `owner` holds `org_admin` at A
//! and has no membership row. A platform admin `admin` holds only a Root grant. The agent host is
//! a service account owned by A, with `agent_host` at A, and it calls with its API key.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::membership;
use paigasus_iam::application::error::TenancyError;
use paigasus_iam_core::{PrincipalId, TenancyNodeRef};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::{CheckAgentPrincipalRequest, CheckAgentPrincipalResponse, CheckPrincipalBindRequest, CheckPrincipalBindResponse, PrincipalKind};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use support::MockIdp;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::ContainerAsync;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};

struct Env {
    _node: ContainerAsync<Postgres>,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    /// A platform admin with only a Root grant. It created no organization.
    admin: Prn,
    /// The creator of organization A: `org_admin` at A, no membership row.
    owner: String,
    owner_prn: String,
    org_a: TenancyNodeRef,
    /// Organization B, created by `owner_b`, who holds `org_admin` at B only.
    owner_b: String,
    org_b: TenancyNodeRef,
    /// The API key of the agent host: a service account of A with `agent_host` at A.
    host_key: String,
    /// The PRN of the agent host's service account.
    host_prn: String,
    /// The bearer token of `admin`.
    admin_token: String,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Env {
    fn client(&self) -> AuthorizationServiceClient<Channel> {
        AuthorizationServiceClient::new(self.ch.clone())
    }

    fn admin_id(&self) -> PrincipalId {
        PrincipalId::from_prn(self.admin.clone())
    }

    /// A new user with no grant and no membership. Returns its token and its PRN.
    async fn user(&self, sub: &str) -> (String, String) {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        (token, prn)
    }

    async fn member_of(&self, principal_prn: &str, node: &TenancyNodeRef) {
        self.state.memberships.attach(principal_prn, &node.canonical(), &self.admin_id()).await.expect("attach the membership");
    }

    /// A membership at `team` and no other link to its org. `attach` needs an org membership
    /// before a team membership, so this attaches both and then deletes the org row in storage.
    /// The database has no rule that ties the two rows together.
    async fn only_team_member_of(&self, principal_prn: &str, team: &TenancyNodeRef) {
        let TenancyNodeRef::Team(team_id) = team else { panic!("not a team") };
        let org = TenancyNodeRef::Organization(paigasus_iam_core::OrganizationId::from_uuid(team_id.org_uuid()));
        self.member_of(principal_prn, &org).await;
        self.member_of(principal_prn, team).await;
        let deleted = membership::Entity::delete_many()
            .filter(membership::Column::PrincipalId.eq(support::principal_uuid(principal_prn)))
            .filter(membership::Column::OrgId.is_not_null())
            .exec(&self.state.db)
            .await
            .expect("delete the org membership row");
        assert_eq!(deleted.rows_affected, 1, "the fixture: one org row deleted");
    }

    async fn team_of(&self, org: &TenancyNodeRef, slug: &str) -> TenancyNodeRef {
        let TenancyNodeRef::Organization(id) = org else { panic!("not an organization") };
        let team = self.state.teams.create(id.uuid(), slug, slug, &self.admin_id()).await.expect("create the team");
        TenancyNodeRef::Team(team.node.id)
    }

    /// A service account owned by `owner`, created by the platform admin. Returns its PRN.
    async fn service_account(&self, owner: TenancyNodeRef, name: &str) -> String {
        let sa = self.state.service_accounts.create(&self.admin, owner, name).await.expect("create the service account");
        sa.account.principal_id.canonical()
    }

    async fn check_as(&self, token: &str, principal_prn: &str, org: &TenancyNodeRef) -> Result<CheckAgentPrincipalResponse, Status> {
        let req = CheckAgentPrincipalRequest {
            principal_prn: principal_prn.to_string(),
            org_prn: org.canonical(),
        };
        self.client().check_agent_principal(authed(req, token)).await.map(tonic::Response::into_inner)
    }

    /// `CheckAgentPrincipal` as the agent host. Returns `(in_org, active)`.
    async fn check(&self, principal_prn: &str, org: &TenancyNodeRef) -> (bool, bool) {
        let out = self.check_as(&self.host_key, principal_prn, org).await.expect("the check is answered");
        (out.in_org, out.active)
    }

    async fn bind_answer(&self, token: &str, principal_prn: &str, org: &TenancyNodeRef) -> CheckPrincipalBindResponse {
        let req = CheckPrincipalBindRequest {
            principal_prn: principal_prn.to_string(),
            org_prn: org.canonical(),
        };
        self.client().check_principal_bind(authed(req, token)).await.expect("the bind check is answered").into_inner()
    }

    async fn bind(&self, token: &str, principal_prn: &str, org: &TenancyNodeRef) -> bool {
        self.bind_answer(token, principal_prn, org).await.allowed
    }
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

async fn org_created_by(state: &AppState, creator: &str, slug: &str) -> TenancyNodeRef {
    let creator = PrincipalId::from_prn(Prn::parse(creator).unwrap());
    let out = state.orgs.create(&creator, slug, slug).await.expect("create the organization");
    TenancyNodeRef::Organization(out.organization.id)
}

async fn setup() -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let (_router, state, idp) = support::app_with_state(db).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();

    let admin_token = idp.bearer("ap-admin", Some("ap-admin@example.com"), "paigasus", 3600);
    let admin = Prn::parse(&support::provision_platform_admin(&state, &admin_token).await).unwrap();
    let owner = idp.bearer("ap-owner", Some("ap-owner@example.com"), "paigasus", 3600);
    let owner_prn = support::provision(&state, &owner).await;
    let org_a = org_created_by(&state, &owner_prn, "org-a").await;
    let owner_b = idp.bearer("ap-owner-b", Some("ap-owner-b@example.com"), "paigasus", 3600);
    let owner_b_prn = support::provision(&state, &owner_b).await;
    let org_b = org_created_by(&state, &owner_b_prn, "org-b").await;

    let host = state.service_accounts.create(&admin, org_a.clone(), "agent-host").await.expect("create the agent host account");
    let host_id = host.account.principal_id.clone();
    support::seed_org_role(&state, &host_id.canonical(), &org_a.canonical(), "agent_host").await;
    let host_key = state
        .api_keys
        .issue(&admin, &host_id, org_a.clone(), None, Vec::new(), Vec::new())
        .await
        .expect("issue the agent host key")
        .plaintext;

    Some(Env {
        _node: node,
        state,
        idp,
        ch,
        server,
        admin,
        owner,
        owner_prn,
        org_a,
        owner_b,
        org_b,
        host_key,
        host_prn: host_id.canonical(),
        admin_token,
    })
}

fn missing_principal() -> String {
    PrincipalId::from_uuid(uuid::Uuid::from_u128(0x0123_4567_89ab_7def_8123_4567_89ab_cdef)).canonical()
}

// --- CheckAgentPrincipal ----------------------------------------------------------------------

#[tokio::test]
async fn a_member_user_is_in_the_org() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    assert_eq!(env.check(&member, &env.org_a).await, (true, true));
}

/// The "or under it" rule for membership rows: a team row with no org row and no grant.
#[tokio::test]
async fn a_user_with_only_a_team_membership_is_in_the_org_of_that_team() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("team-member").await;
    let team_a = env.team_of(&env.org_a, "builders").await;
    env.only_team_member_of(&member, &team_a).await;
    assert_eq!(env.check(&member, &env.org_a).await, (true, true));

    let (_, other) = env.user("other-team-member").await;
    let team_b = env.team_of(&env.org_b, "others").await;
    env.only_team_member_of(&other, &team_b).await;
    assert_eq!(env.check(&other, &env.org_a).await, (false, false), "a team of another org does not count");
}

#[tokio::test]
async fn a_user_with_only_a_grant_at_a_team_of_the_org_is_in_the_org() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    // No membership row: the grant at the team is the only link to the org.
    let (_, granted) = env.user("team-granted").await;
    support::seed_org_role(&env.state, &granted, &team.canonical(), "team_member").await;
    assert_eq!(env.check(&granted, &env.org_a).await, (true, true), "a grant at a team of the org counts");
}

#[tokio::test]
async fn the_org_creator_with_no_membership_row_is_in_the_org() {
    let Some(env) = setup().await else { return };
    let rows = env
        .state
        .memberships
        .list(
            paigasus_iam::application::memberships::MembershipFilter::Principal(env.owner_prn.clone()),
            paigasus_iam::application::principal_kind::PrincipalKindFilter::Any,
            paigasus_iam::application::pagination::Page::new(None, None).unwrap(),
        )
        .await
        .expect("list the memberships of the owner");
    assert!(rows.is_empty(), "the fixture: the creator has no membership row");
    assert_eq!(env.check(&env.owner_prn, &env.org_a).await, (true, true));
}

#[tokio::test]
async fn a_platform_admin_with_only_a_root_grant_is_not_in_the_org() {
    let Some(env) = setup().await else { return };
    assert_eq!(env.check(&env.admin.canonical(), &env.org_a).await, (false, false));
}

#[tokio::test]
async fn a_user_of_another_org_is_not_in_the_org() {
    let Some(env) = setup().await else { return };
    let (_, other) = env.user("other").await;
    env.member_of(&other, &env.org_b).await;
    support::seed_org_role(&env.state, &other, &env.org_b.canonical(), "org_member").await;
    // Fix round 1: a principal outside the org gets the answer of a missing principal, so the
    // agent host of A cannot learn which principals exist in other orgs.
    let foreign = env.check_as(&env.host_key, &other, &env.org_a).await.expect("the check is answered");
    let missing = env.check_as(&env.host_key, &missing_principal(), &env.org_a).await.expect("the check is answered");
    assert_eq!(foreign, missing, "a foreign and a missing principal give the same answer");
    assert_eq!((foreign.in_org, foreign.active), (false, false));
}

#[tokio::test]
async fn a_service_account_owned_by_a_team_of_the_org_is_in_the_org() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team, "builder-bot").await;
    assert_eq!(env.check(&sa, &env.org_a).await, (true, true));
}

/// The kind that IAM stores is part of the answer (the approval gate reads it at run start).
#[tokio::test]
async fn the_check_returns_the_user_kind() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("kind-user").await;
    env.member_of(&member, &env.org_a).await;
    let out = env.check_as(&env.host_key, &member, &env.org_a).await.expect("the check is answered");
    assert!(out.in_org);
    assert_eq!(out.principal_kind, PrincipalKind::User as i32);
}

#[tokio::test]
async fn the_check_returns_the_service_account_kind() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_a.clone(), "kind-bot").await;
    let out = env.check_as(&env.host_key, &sa, &env.org_a).await.expect("the check is answered");
    assert!(out.in_org);
    assert_eq!(out.principal_kind, PrincipalKind::ServiceAccount as i32);
}

/// A principal outside the org, and a missing principal, give no kind (C47).
#[tokio::test]
async fn a_principal_outside_the_org_has_an_unspecified_kind() {
    let Some(env) = setup().await else { return };
    let (_, other) = env.user("kind-other").await;
    env.member_of(&other, &env.org_b).await;
    let foreign = env.check_as(&env.host_key, &other, &env.org_a).await.expect("the check is answered");
    assert!(!foreign.in_org);
    assert_eq!(foreign.principal_kind, PrincipalKind::Unspecified as i32);
    let sa = env.service_account(env.org_b.clone(), "kind-other-bot").await;
    let foreign_sa = env.check_as(&env.host_key, &sa, &env.org_a).await.expect("the check is answered");
    assert_eq!(foreign_sa.principal_kind, PrincipalKind::Unspecified as i32);
    let missing = env.check_as(&env.host_key, &missing_principal(), &env.org_a).await.expect("the check is answered");
    assert_eq!(missing.principal_kind, PrincipalKind::Unspecified as i32);
}

#[tokio::test]
async fn a_service_account_of_another_org_is_not_in_the_org() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_b.clone(), "other-bot").await;
    // A grant at A does not make a service account of B a member of A: the owner node decides.
    support::seed_org_role(&env.state, &sa, &env.org_a.canonical(), "org_member").await;
    assert_eq!(env.check(&sa, &env.org_a).await, (false, false));
}

#[tokio::test]
async fn an_archived_owner_team_is_not_in_the_org() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team.clone(), "builder-bot").await;
    assert_eq!(env.check(&sa, &env.org_a).await, (true, true), "the control: in the org before the archive");
    let TenancyNodeRef::Team(team_id) = &team else { unreachable!() };
    env.state.teams.archive(team_id.uuid(), &env.admin_id()).await.expect("archive the team");
    assert_eq!(env.check(&sa, &env.org_a).await, (false, false));
}

#[tokio::test]
async fn an_archived_org_is_not_in_the_org() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    let sa = env.service_account(env.org_a.clone(), "org-bot").await;
    assert_eq!(env.check(&member, &env.org_a).await, (true, true), "the control: in the org before the archive");
    let TenancyNodeRef::Organization(org_id) = &env.org_a else { unreachable!() };
    env.state.orgs.archive(org_id.uuid(), &env.admin_id()).await.expect("archive the organization");
    assert_eq!(env.check(&member, &env.org_a).await, (false, false), "a member user");
    assert_eq!(env.check(&env.owner_prn, &env.org_a).await, (false, false), "the creator");
    assert_eq!(env.check(&sa, &env.org_a).await, (false, false), "a service account owned by the org");
}

#[tokio::test]
async fn a_disabled_principal_is_not_active() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_a.clone(), "retired-bot").await;
    assert_eq!(env.check(&sa, &env.org_a).await, (true, true), "the control: active before the archive");
    let sa_id = PrincipalId::from_prn(Prn::parse(&sa).unwrap());
    env.state.service_accounts.archive(&env.admin, &sa_id).await.expect("archive the service account");
    assert_eq!(env.check(&sa, &env.org_a).await, (true, false));
}

#[tokio::test]
async fn a_missing_principal_is_neither_in_the_org_nor_active() {
    let Some(env) = setup().await else { return };
    assert_eq!(env.check(&missing_principal(), &env.org_a).await, (false, false));
}

#[tokio::test]
async fn a_principal_prn_with_an_org_slot_is_treated_as_missing() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    let TenancyNodeRef::Organization(org_id) = &env.org_a else { unreachable!() };
    let forged = support::prn_with_org(&member, &org_id.uuid().to_string());
    assert_ne!(forged, member, "the fixture: the PRN differs from the stored one");
    assert_eq!(env.check(&forged, &env.org_a).await, (false, false));
}

#[tokio::test]
async fn a_caller_without_check_agent_principals_is_denied() {
    let Some(env) = setup().await else { return };
    let (token, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    support::seed_org_role(&env.state, &member, &env.org_a.canonical(), "org_member").await;
    let status = env.check_as(&token, &member, &env.org_a).await.expect_err("an org member may not check principals");
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
}

#[tokio::test]
async fn an_agent_host_of_another_org_is_denied() {
    let Some(env) = setup().await else { return };
    let (_, other) = env.user("other").await;
    env.member_of(&other, &env.org_b).await;
    let status = env.check_as(&env.host_key, &other, &env.org_b).await.expect_err("the host of A may not check principals of B");
    assert_eq!(status.code(), Code::PermissionDenied, "{status:?}");
}

// --- CheckPrincipalBind -----------------------------------------------------------------------

#[tokio::test]
async fn the_caller_itself_is_allowed() {
    let Some(env) = setup().await else { return };
    let (token, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    // The member holds no grant at all, so no `CheckAgentPrincipals` either.
    assert!(env.bind(&token, &member, &env.org_a).await);
}

#[tokio::test]
async fn the_caller_itself_outside_the_org_is_refused() {
    let Some(env) = setup().await else { return };
    let (token, other) = env.user("other").await;
    env.member_of(&other, &env.org_b).await;
    assert!(!env.bind(&token, &other, &env.org_a).await);
}

#[tokio::test]
async fn another_user_is_refused() {
    let Some(env) = setup().await else { return };
    let (_, member) = env.user("member").await;
    env.member_of(&member, &env.org_a).await;
    // The org admin of A cannot bind another user (spec §5.11).
    assert!(!env.bind(&env.owner, &member, &env.org_a).await);
}

#[tokio::test]
async fn a_service_account_is_allowed_when_the_caller_passes_d15() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team.clone(), "builder-bot").await;
    support::seed_org_role(&env.state, &sa, &team.canonical(), "team_member").await;
    assert!(env.bind(&env.owner, &sa, &env.org_a).await);
}

#[tokio::test]
async fn a_service_account_is_refused_without_grant_role_at_its_org_admin_grant_scope() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team.clone(), "builder-bot").await;
    support::seed_org_role(&env.state, &sa, &env.org_a.canonical(), "org_admin").await;
    // `team_admin` at the owner team holds `IssueApiKey` and `GrantRole` there, not at A.
    let (token, team_admin) = env.user("team-admin").await;
    support::seed_org_role(&env.state, &team_admin, &team.canonical(), "team_admin").await;
    assert!(!env.bind(&token, &sa, &env.org_a).await);
}

/// D15 step 2 alone: the caller may issue keys at A (step 4 passes), the account has no grant
/// (step 3 passes), but the owner node B is outside the caller's reach.
#[tokio::test]
async fn a_service_account_whose_owner_is_outside_the_callers_reach_is_refused() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_b.clone(), "other-bot").await;
    assert!(!env.bind(&env.owner, &sa, &env.org_a).await);
}

/// D15 step 3 alone: the owner is a team of A and the caller is `org_admin` at A (steps 2 and 4
/// pass), but the account holds a grant at B, where the caller may not grant roles.
#[tokio::test]
async fn a_service_account_with_a_grant_outside_the_callers_reach_is_refused() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team.clone(), "builder-bot").await;
    support::seed_org_role(&env.state, &sa, &env.org_b.canonical(), "org_member").await;
    assert!(!env.bind(&env.owner, &sa, &env.org_a).await);
}

/// D15 step 4 alone: the caller is `org_admin` at B, which owns the account (steps 2 and 3
/// pass), but the caller may not issue keys at the agent's org A.
#[tokio::test]
async fn a_service_account_is_refused_when_the_caller_cannot_issue_keys_at_the_org() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_b.clone(), "other-bot").await;
    assert!(env.bind(&env.owner_b, &sa, &env.org_b).await, "the control: the same caller binds at B");
    assert!(!env.bind(&env.owner_b, &sa, &env.org_a).await);
}

/// The owner-org rule: the caller holds every right at A and at B, so D15 passes, but the
/// account belongs to B and the agent belongs to A. The bind is refused, with the answer of a
/// missing principal. A service account of the agent's own org still binds (the control).
#[tokio::test]
async fn a_service_account_of_another_org_is_refused_when_the_caller_holds_every_right_at_both() {
    let Some(env) = setup().await else { return };
    let (token, caller) = env.user("both-orgs-admin").await;
    support::seed_org_role(&env.state, &caller, &env.org_a.canonical(), "org_admin").await;
    support::seed_org_role(&env.state, &caller, &env.org_b.canonical(), "org_admin").await;
    let own = env.service_account(env.org_a.clone(), "own-bot").await;
    let other = env.service_account(env.org_b.clone(), "other-bot").await;
    assert!(env.bind(&token, &own, &env.org_a).await, "the control: an account of A binds at A");
    assert!(env.bind(&token, &other, &env.org_b).await, "the control: an account of B binds at B");
    assert!(!env.bind(&token, &other, &env.org_a).await);
    let missing = env.bind_answer(&token, &missing_principal(), &env.org_a).await;
    let refused = env.bind_answer(&token, &other, &env.org_a).await;
    assert_eq!(missing, refused, "the answer does not tell which principals exist");
}

/// The stored-PRN rule at the bind: the same account passes D15, but a PRN with an org slot is
/// not the stored PRN, so the bind is refused.
#[tokio::test]
async fn a_service_account_prn_with_an_org_slot_is_refused_at_the_bind() {
    let Some(env) = setup().await else { return };
    let team = env.team_of(&env.org_a, "builders").await;
    let sa = env.service_account(team, "builder-bot").await;
    assert!(env.bind(&env.owner, &sa, &env.org_a).await, "the control: the stored PRN binds");
    let TenancyNodeRef::Organization(org_id) = &env.org_a else { unreachable!() };
    let forged = support::prn_with_org(&sa, &org_id.uuid().to_string());
    assert!(!env.bind(&env.owner, &forged, &env.org_a).await);
}

#[tokio::test]
async fn a_missing_and_a_refused_principal_give_the_same_answer() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_b.clone(), "other-bot").await;
    let missing = env.bind_answer(&env.owner, &missing_principal(), &env.org_a).await;
    let refused = env.bind_answer(&env.owner, &sa, &env.org_a).await;
    assert!(!missing.allowed, "a missing principal is refused");
    assert_eq!(missing, refused, "the answer does not tell which principals exist");
}

// --- Only a platform admin confers `agent_host` (SMA-793 sweep) -------------------------------

/// The org admin of A may not bind an inbox to the agent host's service account: the inbox would
/// act with `agent_host`, which only a platform admin may grant. The real Cedar engine decides.
/// Red without the shared grant rule in D15 step 3.
#[tokio::test]
async fn an_org_admin_cannot_bind_to_the_agent_host_account() {
    let Some(env) = setup().await else { return };
    assert!(!env.bind(&env.owner, &env.host_prn, &env.org_a).await);
}

/// A platform admin binds to the agent host's service account (the control of the test above).
#[tokio::test]
async fn a_platform_admin_can_bind_to_the_agent_host_account() {
    let Some(env) = setup().await else { return };
    assert!(env.bind(&env.admin_token, &env.host_prn, &env.org_a).await);
}

/// The org admin of A may not issue a key for the agent host's service account. A platform admin
/// may (it issues and rotates the agent host keys). Red without the shared grant rule.
#[tokio::test]
async fn only_a_platform_admin_issues_a_key_for_the_agent_host_account() {
    let Some(env) = setup().await else { return };
    let host = PrincipalId::from_prn(Prn::parse(&env.host_prn).unwrap());
    let owner = Prn::parse(&env.owner_prn).unwrap();
    let err = env.state.api_keys.issue(&owner, &host, env.org_a.clone(), None, Vec::new(), Vec::new()).await.unwrap_err();
    assert_eq!(err, TenancyError::Forbidden);
    env.state
        .api_keys
        .issue(&env.admin, &host, env.org_a.clone(), None, Vec::new(), Vec::new())
        .await
        .expect("a platform admin issues the key");
}

/// The grant itself, decided by the real Cedar engine over the starter policy set: the org admin
/// of A (`GrantRole` at A, no grant at Root) gets `Forbidden` for `agent_host` at A, and a platform
/// admin (`GrantRole` at Root) gets the grant. Red if the `agent_host` check is removed.
#[tokio::test]
async fn only_a_platform_admin_grants_agent_host_with_the_real_engine() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_a.clone(), "second-host").await;
    let owner = Prn::parse(&env.owner_prn).unwrap();
    let err = env.state.roles.grant(&owner, &sa, "agent_host", &env.org_a.canonical()).await.unwrap_err();
    assert_eq!(err, TenancyError::Forbidden);
    let ordinary = env.state.roles.grant(&owner, &sa, "org_member", &env.org_a.canonical()).await;
    assert!(ordinary.is_ok(), "the control: the org admin grants an ordinary role: {ordinary:?}");
    let grant = env
        .state
        .roles
        .grant(&env.admin, &sa, "agent_host", &env.org_a.canonical())
        .await
        .expect("a platform admin grants agent_host");
    assert_eq!(grant.role_key, "agent_host");
}

/// The control: the org admin of A still issues a key for an ordinary account of A.
#[tokio::test]
async fn an_org_admin_still_issues_a_key_for_an_ordinary_account() {
    let Some(env) = setup().await else { return };
    let sa = env.service_account(env.org_a.clone(), "plain-bot").await;
    support::seed_org_role(&env.state, &sa, &env.org_a.canonical(), "org_member").await;
    let sa = PrincipalId::from_prn(Prn::parse(&sa).unwrap());
    let owner = Prn::parse(&env.owner_prn).unwrap();
    env.state
        .api_keys
        .issue(&owner, &sa, env.org_a.clone(), None, Vec::new(), Vec::new())
        .await
        .expect("the org admin issues the key");
}

// --- Both RPCs --------------------------------------------------------------------------------

#[tokio::test]
async fn neither_principal_rpc_is_a_stub() {
    let Some(env) = setup().await else { return };
    let check = env.check_as(&env.host_key, &env.owner_prn, &env.org_a).await;
    assert!(check.is_ok(), "CheckAgentPrincipal answers: {check:?}");
    let req = CheckPrincipalBindRequest {
        principal_prn: env.owner_prn.clone(),
        org_prn: env.org_a.canonical(),
    };
    let bind = env.client().check_principal_bind(authed(req, &env.owner)).await;
    assert!(bind.is_ok(), "CheckPrincipalBind answers: {bind:?}");
}
