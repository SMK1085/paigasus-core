// SPDX-License-Identifier: Apache-2.0

//! A fake IAM gRPC server for the tests that need a real gRPC link (the latency test). It serves
//! `IntrospectApiKey` and `IsAuthorized` on plaintext h2c at `127.0.0.1:0`. It also serves
//! `GetCompiledAgentPolicies` with the default agent set (SMA-793), because every tool call of
//! the real binary loads that set. A test can set another answer with `set_agent_set`. It serves
//! `Introspect` for the OIDC users that a test adds with `add_oidc_user`. It serves `ListAvailableModels` with the models that a test sets (SMA-986). Every other RPC returns `Status::unimplemented`. (The in-process stub of the `Iam` port is `stub_iam.rs`.)

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::authn_service_server::{AuthnService, AuthnServiceServer};
use paigasus_proto::paigasus::iam::v1::authorization_service_server::{AuthorizationService, AuthorizationServiceServer};
use paigasus_proto::paigasus::iam::v1::model_service_server::{ModelService, ModelServiceServer};
use paigasus_proto::paigasus::iam::v1::tool_policy_service_server::{ToolPolicyService, ToolPolicyServiceServer};
use paigasus_proto::paigasus::iam::v1::{
    AuthorizeAuditedRequest, AuthorizeAuditedResponse, DeletePolicyRequest, DeletePolicyResponse, GrantRoleRequest, GrantRoleResponse, IntrospectApiKeyRequest, IntrospectApiKeyResponse,
    IntrospectRequest, IntrospectResponse, IsAuthorizedRequest, IsAuthorizedResponse, ListPoliciesRequest, ListPoliciesResponse, ListRoleGrantsRequest, ListRoleGrantsResponse, PutPolicyRequest,
    PutPolicyResponse, RetireSystemPolicyRequest, RetireSystemPolicyResponse, RevokeRoleRequest, RevokeRoleResponse, WhoAmIRequest, WhoAmIResponse,
};
use tokio::task::JoinHandle;
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// The IAM key that `PermissionsStack` writes for the agent host (`[permissions] iam_api_key_file`).
/// The fake answers its introspection with a key scoped to [`HOST_ORG`] (the boot probe, SMA-793).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const HOST_KEY: &str = "iam-test-key";

/// The prefix of the gateway keys of the tests. The boot probe introspects the gateway key, and
/// the fake answers each key with this prefix as an active key of the agent host principal, scoped
/// to [`HOST_ORG`] unless a test sets another org.
pub const GATEWAY_KEY_PREFIX: &str = "sk-gw-";

/// The principal of [`HOST_KEY`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const HOST_PRINCIPAL: Uuid = Uuid::from_u128(0x4057_0001);

/// The organization of the scope of [`HOST_KEY`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const HOST_ORG: Uuid = Uuid::from_u128(0x4057_0126);

/// One active API key, and the host key of the permission check. The self-query allows every
/// action, except the actions that a test denies.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct FakeIam {
    token: String,
    principal: Uuid,
    introspections: AtomicUsize,
    authorizations: AtomicUsize,
    agent_policy_loads: AtomicUsize,
    /// The answer of `CheckAgentPrincipal`: `(in_org, active)`.
    standing: std::sync::Mutex<(bool, bool)>,
    /// The principal kind of `CheckAgentPrincipal` for a member of the org.
    principal_kind: std::sync::Mutex<pb::PrincipalKind>,
    /// The `(principal_prn, org_prn)` of each `CheckAgentPrincipal` request, in arrival order.
    principal_checks: std::sync::Mutex<Vec<(String, String)>>,
    /// The action of each `IsAuthorized` request, in arrival order.
    actions: std::sync::Mutex<Vec<String>>,
    /// The principal of each `IsAuthorized` request, in arrival order.
    self_query_principals: std::sync::Mutex<Vec<String>>,
    /// The actions that the self-query refuses.
    denied_actions: std::sync::Mutex<Vec<String>>,
    /// The `(principal_prn, action)` pairs that the self-query refuses: a grant for each caller.
    denied_for: std::sync::Mutex<Vec<(String, String)>>,
    /// The grants `(principal_prn, action, resource_prn)`. A principal with a grant for an action is
    /// allowed that action in the listed resources only, and refused in any other.
    grants: std::sync::Mutex<Vec<(String, String, String)>>,
    /// Whether `IsAuthorized` fails with `unavailable`.
    authorization_fails: std::sync::atomic::AtomicBool,
    /// Whether `CheckAgentPrincipal` fails with `unavailable`.
    principal_check_fails: std::sync::atomic::AtomicBool,
    /// Whether `GetCompiledAgentPolicies` fails.
    policy_read_fails: std::sync::atomic::AtomicBool,
    /// The answer of `GetCompiledAgentPolicies`. `None`: the default agent set at version 1.
    agent_set: std::sync::Mutex<Option<pb::GetCompiledAgentPoliciesResponse>>,
    /// The org of the scope of every gateway key ([`GATEWAY_KEY_PREFIX`]). The default is [`HOST_ORG`].
    gateway_key_org: std::sync::Mutex<Uuid>,
    /// The `email` of the `WhoAmI` answer (SMA-792). Empty by default.
    who_am_i_email: std::sync::Mutex<String>,
    /// The `authorization` metadata of each `WhoAmI` request, in arrival order.
    who_am_i_credentials: std::sync::Mutex<Vec<String>>,
    /// The OIDC users that `Introspect` knows: token to `(principal, member orgs)`.
    oidc_users: std::sync::Mutex<std::collections::HashMap<String, OidcUser>>,
    /// Whether both introspect RPCs fail with `unavailable`.
    introspection_fails: std::sync::atomic::AtomicBool,
    /// The answer of `ListAvailableModels` (SMA-986). Empty by default.
    available_models: std::sync::Mutex<Vec<pb::AvailableModel>>,
}

/// An OIDC user of the fake: principal, member orgs, issuer and authorized party.
type OidcUser = (Uuid, Vec<Uuid>, String, String);

/// The issuer that the fake reports for an OIDC user.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const FAKE_ISSUER: &str = "https://idp.test/realms/paigasus";
/// The approver client that `add_oidc_user` reports.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const APPROVER_CLIENT: &str = "paigasus-console";

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl FakeIam {
    /// A fake with one active API key `token` of `principal`.
    pub fn new(token: &str, principal: Uuid) -> Arc<FakeIam> {
        Arc::new(FakeIam {
            token: token.to_owned(),
            principal,
            introspections: AtomicUsize::new(0),
            authorizations: AtomicUsize::new(0),
            agent_policy_loads: AtomicUsize::new(0),
            standing: std::sync::Mutex::new((true, true)),
            principal_kind: std::sync::Mutex::new(pb::PrincipalKind::User),
            principal_checks: std::sync::Mutex::default(),
            actions: std::sync::Mutex::default(),
            self_query_principals: std::sync::Mutex::default(),
            denied_actions: std::sync::Mutex::default(),
            denied_for: std::sync::Mutex::default(),
            grants: std::sync::Mutex::default(),
            authorization_fails: std::sync::atomic::AtomicBool::new(false),
            principal_check_fails: std::sync::atomic::AtomicBool::new(false),
            policy_read_fails: std::sync::atomic::AtomicBool::new(false),
            agent_set: std::sync::Mutex::new(None),
            gateway_key_org: std::sync::Mutex::new(HOST_ORG),
            who_am_i_email: std::sync::Mutex::default(),
            who_am_i_credentials: std::sync::Mutex::default(),
            oidc_users: std::sync::Mutex::default(),
            introspection_fails: std::sync::atomic::AtomicBool::new(false),
            available_models: std::sync::Mutex::default(),
        })
    }

    /// The answer of `ListAvailableModels` (SMA-986): one model of each `(name, provider)`, with
    /// the limits 16000 and 200000.
    pub fn set_available_models(&self, models: &[(&str, pb::ModelProvider)]) {
        let rows = models
            .iter()
            .map(|(name, provider)| pb::AvailableModel {
                name: (*name).to_owned(),
                provider: *provider as i32,
                max_output_tokens: 16_000,
                context_window_tokens: 200_000,
                ..Default::default()
            })
            .collect();
        self.set_available_model_rows(rows);
    }

    /// The answer of `ListAvailableModels`, as the wire rows that a test builds.
    pub fn set_available_model_rows(&self, models: Vec<pb::AvailableModel>) {
        *self.available_models.lock().expect("the models lock") = models;
    }

    /// Add an active OIDC user: `Introspect` answers `token` with `principal` and a membership of
    /// each org of `orgs`.
    /// The issuer is [`FAKE_ISSUER`] and the client is [`APPROVER_CLIENT`].
    pub fn add_oidc_user(&self, token: &str, principal: Uuid, orgs: &[Uuid]) {
        self.add_oidc_user_from(token, principal, orgs, FAKE_ISSUER, APPROVER_CLIENT);
    }

    /// Like `add_oidc_user`, with the issuer and the authorized party that `Introspect` reports.
    /// An empty `authorized_party` gives the empty field.
    pub fn add_oidc_user_from(&self, token: &str, principal: Uuid, orgs: &[Uuid], issuer: &str, authorized_party: &str) {
        self.oidc_users
            .lock()
            .expect("the OIDC user lock")
            .insert(token.to_owned(), (principal, orgs.to_vec(), issuer.to_owned(), authorized_party.to_owned()));
    }

    /// Make `Introspect` and `IntrospectApiKey` fail with `unavailable`: an IAM outage.
    pub fn fail_introspection(&self) {
        self.introspection_fails.store(true, Ordering::SeqCst);
    }

    /// Scope every gateway key to `org` (CodeRabbit T7: the boot refuses a gateway key of another
    /// org than the IAM key).
    pub fn set_gateway_key_org(&self, org: Uuid) {
        *self.gateway_key_org.lock().expect("the gateway key org lock") = org;
    }

    /// Set the `email` of the `WhoAmI` answer.
    pub fn set_who_am_i_email(&self, email: &str) {
        *self.who_am_i_email.lock().expect("the email lock") = email.to_owned();
    }

    /// The `authorization` metadata of each `WhoAmI` request, in arrival order.
    pub fn who_am_i_credentials(&self) -> Vec<String> {
        self.who_am_i_credentials.lock().expect("the who_am_i credential lock").clone()
    }

    /// How many `IntrospectApiKey` calls arrived.
    pub fn introspections(&self) -> usize {
        self.introspections.load(Ordering::SeqCst)
    }

    /// How many `IsAuthorized` calls arrived.
    pub fn authorizations(&self) -> usize {
        self.authorizations.load(Ordering::SeqCst)
    }

    /// Set the answer of `CheckAgentPrincipal` to `(in_org, active)`. The default is `(true, true)`.
    pub fn set_standing(&self, in_org: bool, active: bool) {
        *self.standing.lock().expect("the standing lock") = (in_org, active);
    }

    /// Set the principal kind of `CheckAgentPrincipal`. The default is `User`. Like IAM, the fake
    /// answers `Unspecified` when the principal is not in the org.
    pub fn set_principal_kind(&self, kind: pb::PrincipalKind) {
        *self.principal_kind.lock().expect("the principal kind lock") = kind;
    }

    /// The `(principal_prn, org_prn)` of each `CheckAgentPrincipal` request, in arrival order.
    pub fn principal_checks(&self) -> Vec<(String, String)> {
        self.principal_checks.lock().expect("the principal check lock").clone()
    }

    /// The action of each `IsAuthorized` request, in arrival order.
    pub fn actions(&self) -> Vec<String> {
        self.actions.lock().expect("the action lock").clone()
    }

    /// The principal PRN of each `IsAuthorized` request, in arrival order.
    pub fn self_query_principals(&self) -> Vec<String> {
        self.self_query_principals.lock().expect("the principal lock").clone()
    }

    /// Make the self-query refuse `action`.
    pub fn deny_action(&self, action: &str) {
        self.denied_actions.lock().expect("the denied action lock").push(action.to_owned());
    }

    /// Make the self-query refuse `action` for `principal` only. Any other principal keeps the
    /// answer of [`FakeIam::deny_action`] and the default (allowed).
    pub fn deny_action_for(&self, principal: Uuid, action: &str) {
        self.denied_for
            .lock()
            .expect("the denied-for lock")
            .push((format!("prn:pgs:iam:::principal/{principal}"), action.to_owned()));
    }

    /// Grant `action` to `principal` in the org `org` only. Once a principal has a grant for an
    /// action, the self-query refuses that action for that principal in every other org. A
    /// principal with no grant for the action keeps the default (allowed).
    pub fn grant_action_in_org(&self, principal: Uuid, action: &str, org: Uuid) {
        self.grants
            .lock()
            .expect("the grants lock")
            .push((format!("prn:pgs:iam:::principal/{principal}"), action.to_owned(), format!("prn:pgs:iam:::organization/{org}")));
    }

    /// Grant `action` to `principal` at the Root node only. As with [`FakeIam::grant_action_in_org`],
    /// the self-query then refuses that action for that principal in every other resource.
    pub fn grant_action_at_root(&self, principal: Uuid, action: &str) {
        let grant = (format!("prn:pgs:iam:::principal/{principal}"), action.to_owned(), super::stub_iam::ROOT_PRN.to_owned());
        self.grants.lock().expect("the grants lock").push(grant);
    }

    /// Make `IsAuthorized` fail with `unavailable`, or stop failing. `Introspect` is not affected.
    pub fn fail_authorizations(&self, fail: bool) {
        self.authorization_fails.store(fail, Ordering::SeqCst);
    }

    /// Make `CheckAgentPrincipal` fail with `unavailable`. The request is still recorded.
    pub fn fail_principal_checks(&self) {
        self.principal_check_fails.store(true, Ordering::SeqCst);
    }

    /// Make `GetCompiledAgentPolicies` fail.
    pub fn fail_policy_reads(&self) {
        self.policy_read_fails.store(true, Ordering::SeqCst);
    }

    /// Set the answer of `GetCompiledAgentPolicies` for every org: a fixture file of
    /// `tests/fixtures/agent_policies/` (`version`, `cedar`, `schema_revision`).
    pub fn set_agent_set(&self, fixture: &serde_json::Value) {
        let field = |name: &str| fixture.get(name).unwrap_or_else(|| panic!("the fixture has no {name}"));
        let set = pb::GetCompiledAgentPoliciesResponse {
            version: field("version").as_u64().expect("version is a u64"),
            cedar: field("cedar").as_str().expect("cedar is a string").to_owned(),
            schema_revision: u32::try_from(field("schema_revision").as_u64().expect("schema_revision is a u64")).expect("schema_revision fits a u32"),
        };
        *self.agent_set.lock().expect("the agent set lock") = Some(set);
    }

    /// How many `GetCompiledAgentPolicies` calls arrived.
    pub fn agent_policy_loads(&self) -> usize {
        self.agent_policy_loads.load(Ordering::SeqCst)
    }
}

/// The tonic service wrapper. The generated traits are foreign, so a local type implements them.
struct Svc(Arc<FakeIam>);

#[tonic::async_trait]
impl AuthnService for Svc {
    /// The OIDC users of `add_oidc_user`. Every other token is `unauthenticated`.
    async fn introspect(&self, request: Request<IntrospectRequest>) -> Result<Response<IntrospectResponse>, Status> {
        if self.0.introspection_fails.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the fake IAM fails the introspection"));
        }
        let token = request.into_inner().token;
        let Some((principal, orgs, issuer, authorized_party)) = self.0.oidc_users.lock().expect("the OIDC user lock").get(&token).cloned() else {
            return Err(Status::unauthenticated("unknown token"));
        };
        let principal_prn = format!("prn:pgs:iam:::principal/{principal}");
        Ok(Response::new(IntrospectResponse {
            principal_prn: principal_prn.clone(),
            status: "active".to_owned(),
            issuer,
            authorized_party,
            memberships: orgs
                .iter()
                .map(|org| pb::Membership {
                    principal_prn: principal_prn.clone(),
                    node_prn: format!("prn:pgs:iam:::organization/{org}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }))
    }

    async fn introspect_api_key(&self, request: Request<IntrospectApiKeyRequest>) -> Result<Response<IntrospectApiKeyResponse>, Status> {
        self.0.introspections.fetch_add(1, Ordering::SeqCst);
        if self.0.introspection_fails.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the fake IAM fails the introspection"));
        }
        let token = request.into_inner().token;
        if token == HOST_KEY {
            return Ok(Response::new(IntrospectApiKeyResponse {
                status: "active".to_owned(),
                principal_prn: format!("prn:pgs:iam:::principal/{}", HOST_PRINCIPAL),
                scope_prn: format!("prn:pgs:iam:::organization/{HOST_ORG}"),
                key_id: "host-key".to_owned(),
                ..Default::default()
            }));
        }
        if token.starts_with(GATEWAY_KEY_PREFIX) {
            let org = *self.0.gateway_key_org.lock().expect("the gateway key org lock");
            return Ok(Response::new(IntrospectApiKeyResponse {
                status: "active".to_owned(),
                principal_prn: format!("prn:pgs:iam:::principal/{}", HOST_PRINCIPAL),
                scope_prn: format!("prn:pgs:iam:::organization/{org}"),
                key_id: "gateway-key".to_owned(),
                ..Default::default()
            }));
        }
        if token != self.0.token {
            return Err(Status::unauthenticated("unknown key"));
        }
        Ok(Response::new(IntrospectApiKeyResponse {
            status: "active".to_owned(),
            principal_prn: format!("prn:pgs:iam:::principal/{}", self.0.principal),
            scope_prn: "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned(),
            key_id: "key-1".to_owned(),
            ..Default::default()
        }))
    }

    async fn who_am_i(&self, request: Request<WhoAmIRequest>) -> Result<Response<WhoAmIResponse>, Status> {
        let credential = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        self.0.who_am_i_credentials.lock().expect("the who_am_i credential lock").push(credential);
        let email = self.0.who_am_i_email.lock().expect("the email lock").clone();
        Ok(Response::new(WhoAmIResponse { email, ..Default::default() }))
    }
}

#[tonic::async_trait]
impl AuthorizationService for Svc {
    /// The answer is the standing and the kind that the test set (default: an active user that is
    /// a member of every org). The request is recorded.
    async fn check_agent_principal(
        &self,
        request: Request<paigasus_proto::paigasus::iam::v1::CheckAgentPrincipalRequest>,
    ) -> Result<Response<paigasus_proto::paigasus::iam::v1::CheckAgentPrincipalResponse>, Status> {
        let request = request.into_inner();
        self.0.principal_checks.lock().expect("the principal check lock").push((request.principal_prn, request.org_prn));
        if self.0.principal_check_fails.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the fake IAM fails the principal check"));
        }
        let (in_org, active) = *self.0.standing.lock().expect("the standing lock");
        let kind = if in_org {
            *self.0.principal_kind.lock().expect("the principal kind lock")
        } else {
            pb::PrincipalKind::Unspecified
        };
        Ok(Response::new(paigasus_proto::paigasus::iam::v1::CheckAgentPrincipalResponse {
            in_org,
            active,
            principal_kind: kind.into(),
        }))
    }

    async fn check_principal_bind(
        &self,
        _request: Request<paigasus_proto::paigasus::iam::v1::CheckPrincipalBindRequest>,
    ) -> Result<Response<paigasus_proto::paigasus::iam::v1::CheckPrincipalBindResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn authorize_audited(&self, _request: Request<AuthorizeAuditedRequest>) -> Result<Response<AuthorizeAuditedResponse>, Status> {
        Err(Status::unimplemented("AuthorizeAudited"))
    }

    async fn is_authorized(&self, request: Request<IsAuthorizedRequest>) -> Result<Response<IsAuthorizedResponse>, Status> {
        self.0.authorizations.fetch_add(1, Ordering::SeqCst);
        let request = request.into_inner();
        let action = request.action;
        if self.0.authorization_fails.load(Ordering::SeqCst) {
            return Err(Status::unavailable("the fake IAM fails the self-query"));
        }
        let principal_prn = request.principal_prn.clone();
        let denied_for = self.0.denied_for.lock().expect("the denied-for lock").contains(&(principal_prn.clone(), action.clone()));
        self.0.self_query_principals.lock().expect("the principal lock").push(request.principal_prn.clone());
        let granted = {
            let grants = self.0.grants.lock().expect("the grants lock");
            let mut mine = grants.iter().filter(|(p, a, _)| *p == principal_prn && *a == action).peekable();
            mine.peek().is_none() || mine.any(|(_, _, r)| *r == request.resource_prn)
        };
        let allowed = granted && !denied_for && !self.0.denied_actions.lock().expect("the denied action lock").contains(&action);
        self.0.actions.lock().expect("the action lock").push(action);
        Ok(Response::new(IsAuthorizedResponse { allowed, ..Default::default() }))
    }

    async fn put_policy(&self, _request: Request<PutPolicyRequest>) -> Result<Response<PutPolicyResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn delete_policy(&self, _request: Request<DeletePolicyRequest>) -> Result<Response<DeletePolicyResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn list_policies(&self, _request: Request<ListPoliciesRequest>) -> Result<Response<ListPoliciesResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn grant_role(&self, _request: Request<GrantRoleRequest>) -> Result<Response<GrantRoleResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn revoke_role(&self, _request: Request<RevokeRoleRequest>) -> Result<Response<RevokeRoleResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn list_role_grants(&self, _request: Request<ListRoleGrantsRequest>) -> Result<Response<ListRoleGrantsResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }

    async fn retire_system_policy(&self, _request: Request<RetireSystemPolicyRequest>) -> Result<Response<RetireSystemPolicyResponse>, Status> {
        Err(Status::unimplemented("not served"))
    }
}

fn not_served<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not served"))
}

/// `ListAvailableModels` only (SMA-986). The caller is the gateway key of the host; the fake
/// does not check it.
#[tonic::async_trait]
impl ModelService for Svc {
    async fn list_available_models(&self, _request: Request<pb::ListAvailableModelsRequest>) -> Result<Response<pb::ListAvailableModelsResponse>, Status> {
        let models = self.0.available_models.lock().expect("the models lock").clone();
        Ok(Response::new(pb::ListAvailableModelsResponse { models }))
    }
    async fn put_model_credential(&self, _: Request<pb::PutModelCredentialRequest>) -> Result<Response<pb::PutModelCredentialResponse>, Status> {
        not_served()
    }
    async fn replace_model_credential_secret(&self, _: Request<pb::ReplaceModelCredentialSecretRequest>) -> Result<Response<pb::ReplaceModelCredentialSecretResponse>, Status> {
        not_served()
    }
    async fn delete_model_credential(&self, _: Request<pb::DeleteModelCredentialRequest>) -> Result<Response<pb::DeleteModelCredentialResponse>, Status> {
        not_served()
    }
    async fn list_model_credentials(&self, _: Request<pb::ListModelCredentialsRequest>) -> Result<Response<pb::ListModelCredentialsResponse>, Status> {
        not_served()
    }
    async fn put_model(&self, _: Request<pb::PutModelRequest>) -> Result<Response<pb::PutModelResponse>, Status> {
        not_served()
    }
    async fn delete_model(&self, _: Request<pb::DeleteModelRequest>) -> Result<Response<pb::DeleteModelResponse>, Status> {
        not_served()
    }
    async fn list_models(&self, _: Request<pb::ListModelsRequest>) -> Result<Response<pb::ListModelsResponse>, Status> {
        not_served()
    }
    async fn put_model_grant(&self, _: Request<pb::PutModelGrantRequest>) -> Result<Response<pb::PutModelGrantResponse>, Status> {
        not_served()
    }
    async fn delete_model_grant(&self, _: Request<pb::DeleteModelGrantRequest>) -> Result<Response<pb::DeleteModelGrantResponse>, Status> {
        not_served()
    }
    async fn list_model_grants(&self, _: Request<pb::ListModelGrantsRequest>) -> Result<Response<pb::ListModelGrantsResponse>, Status> {
        not_served()
    }
    async fn get_model_routes(&self, _: Request<pb::GetModelRoutesRequest>) -> Result<Response<pb::GetModelRoutesResponse>, Status> {
        not_served()
    }
    async fn get_scope_model_routes(&self, _: Request<pb::GetScopeModelRoutesRequest>) -> Result<Response<pb::GetScopeModelRoutesResponse>, Status> {
        not_served()
    }
    async fn get_route_credential(&self, _: Request<pb::GetRouteCredentialRequest>) -> Result<Response<pb::GetRouteCredentialResponse>, Status> {
        not_served()
    }
    async fn list_reseal_candidates(&self, _: Request<pb::ListResealCandidatesRequest>) -> Result<Response<pb::ListResealCandidatesResponse>, Status> {
        not_served()
    }
    async fn reseal_model_credential(&self, _: Request<pb::ResealModelCredentialRequest>) -> Result<Response<pb::ResealModelCredentialResponse>, Status> {
        not_served()
    }
}

#[tonic::async_trait]
impl ToolPolicyService for Svc {
    // SMA-917 stub: a later task of the plan serves the tool grant rpcs.
    async fn get_tool_grant(&self, _request: Request<pb::GetToolGrantRequest>) -> Result<Response<pb::GetToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }
    async fn put_tool_grant(&self, _request: Request<pb::PutToolGrantRequest>) -> Result<Response<pb::PutToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }
    async fn delete_tool_grant(&self, _request: Request<pb::DeleteToolGrantRequest>) -> Result<Response<pb::DeleteToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn put_agent_policy_set(&self, _: Request<pb::PutAgentPolicySetRequest>) -> Result<Response<pb::PutAgentPolicySetResponse>, Status> {
        not_served()
    }
    async fn get_agent_policy_set(&self, _: Request<pb::GetAgentPolicySetRequest>) -> Result<Response<pb::GetAgentPolicySetResponse>, Status> {
        not_served()
    }
    /// The set of `set_agent_set`, else the default agent set at version 1, for every org.
    async fn get_compiled_agent_policies(&self, _: Request<pb::GetCompiledAgentPoliciesRequest>) -> Result<Response<pb::GetCompiledAgentPoliciesResponse>, Status> {
        self.0.agent_policy_loads.fetch_add(1, Ordering::SeqCst);
        if self.0.policy_read_fails.load(Ordering::SeqCst) {
            return Err(Status::internal("the policy read is set to fail"));
        }
        if let Some(set) = self.0.agent_set.lock().expect("the agent set lock").clone() {
            return Ok(Response::new(set));
        }
        let compiled = paigasus_kernel::agent_policy::compile(paigasus_kernel::agent_policy::DEFAULT_AGENT_POLICY).expect("the default agent set compiles");
        Ok(Response::new(pb::GetCompiledAgentPoliciesResponse {
            version: 1,
            cedar: compiled.cedar,
            schema_revision: compiled.schema_revision,
        }))
    }
    async fn put_tool(&self, _: Request<pb::PutToolRequest>) -> Result<Response<pb::PutToolResponse>, Status> {
        not_served()
    }
    async fn delete_tool(&self, _: Request<pb::DeleteToolRequest>) -> Result<Response<pb::DeleteToolResponse>, Status> {
        not_served()
    }
    async fn list_tools(&self, _: Request<pb::ListToolsRequest>) -> Result<Response<pb::ListToolsResponse>, Status> {
        not_served()
    }
    async fn import_tools(&self, _: Request<pb::ImportToolsRequest>) -> Result<Response<pb::ImportToolsResponse>, Status> {
        not_served()
    }
    async fn put_mcp_server(&self, _: Request<pb::PutMcpServerRequest>) -> Result<Response<pb::PutMcpServerResponse>, Status> {
        not_served()
    }
    async fn delete_mcp_server(&self, _: Request<pb::DeleteMcpServerRequest>) -> Result<Response<pb::DeleteMcpServerResponse>, Status> {
        not_served()
    }
    async fn list_mcp_servers(&self, _: Request<pb::ListMcpServersRequest>) -> Result<Response<pb::ListMcpServersResponse>, Status> {
        not_served()
    }
    async fn put_tool_policy_set(&self, _: Request<pb::PutToolPolicySetRequest>) -> Result<Response<pb::PutToolPolicySetResponse>, Status> {
        not_served()
    }
    async fn get_tool_policy_set(&self, _: Request<pb::GetToolPolicySetRequest>) -> Result<Response<pb::GetToolPolicySetResponse>, Status> {
        not_served()
    }
    async fn put_floor_policy_set(&self, _: Request<pb::PutFloorPolicySetRequest>) -> Result<Response<pb::PutFloorPolicySetResponse>, Status> {
        not_served()
    }
    async fn get_floor_policy_set(&self, _: Request<pb::GetFloorPolicySetRequest>) -> Result<Response<pb::GetFloorPolicySetResponse>, Status> {
        not_served()
    }
    async fn get_tool_policy_settings(&self, _: Request<pb::GetToolPolicySettingsRequest>) -> Result<Response<pb::GetToolPolicySettingsResponse>, Status> {
        not_served()
    }
    async fn put_tool_policy_settings(&self, _: Request<pb::PutToolPolicySettingsRequest>) -> Result<Response<pb::PutToolPolicySettingsResponse>, Status> {
        not_served()
    }
    async fn get_compiled_tool_policies(&self, _: Request<pb::GetCompiledToolPoliciesRequest>) -> Result<Response<pb::GetCompiledToolPoliciesResponse>, Status> {
        not_served()
    }
    async fn get_compiled_floor_policies(&self, _: Request<pb::GetCompiledFloorPoliciesRequest>) -> Result<Response<pb::GetCompiledFloorPoliciesResponse>, Status> {
        not_served()
    }
    async fn list_held_tool_policy_versions(&self, _: Request<pb::ListHeldToolPolicyVersionsRequest>) -> Result<Response<pb::ListHeldToolPolicyVersionsResponse>, Status> {
        not_served()
    }
    async fn accept_held_tool_policy_version(&self, _: Request<pb::AcceptHeldToolPolicyVersionRequest>) -> Result<Response<pb::AcceptHeldToolPolicyVersionResponse>, Status> {
        not_served()
    }
    async fn discard_held_tool_policy_version(&self, _: Request<pb::DiscardHeldToolPolicyVersionRequest>) -> Result<Response<pb::DiscardHeldToolPolicyVersionResponse>, Status> {
        not_served()
    }
    async fn run_tool_policy_recompile(&self, _: Request<pb::RunToolPolicyRecompileRequest>) -> Result<Response<pb::RunToolPolicyRecompileResponse>, Status> {
        not_served()
    }
}

/// Serves the fake on `127.0.0.1:0` over plaintext h2c. The task ends when the test calls
/// `abort`, or when the test process ends.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn serve_grpc(iam: Arc<FakeIam>) -> (SocketAddr, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind the fake IAM");
    let addr = listener.local_addr().expect("local addr");
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let handle = tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(AuthnServiceServer::new(Svc(iam.clone())))
            .add_service(AuthorizationServiceServer::new(Svc(iam.clone())))
            .add_service(ToolPolicyServiceServer::new(Svc(iam.clone())))
            .add_service(ModelServiceServer::new(Svc(iam)))
            .serve_with_incoming(incoming)
            .await
            .expect("the fake IAM server");
    });
    (addr, handle)
}
