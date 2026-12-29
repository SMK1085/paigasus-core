// SPDX-License-Identifier: Apache-2.0

//! `AuthzGrpc`: the `AuthorizationService` gRPC server (7 RPCs from SMA-444 Task 19, plus
//! `RetireSystemPolicy` from SMA-501, plus `CheckAgentPrincipal` and `CheckPrincipalBind` from
//! SMA-793, which call `AppState.agent_principals`) — a thin
//! adapter over the same `AppState.authorize`/`policies`/`roles` use cases the HTTP
//! `/v1/authz/*` surface (`adapters::http::authz`) drives: parse the wire request -> call the
//! application service with the bearer-resolved actor -> convert the result, no business
//! logic in this layer (mirrors `grpc::tenancy`/`grpc::authn`'s posture).
//!
//! **Actor extraction:** every RPC here is bearer-enforced by `AuthLayer`/`AuthEnforce`
//! (`grpc::authn`) — `AuthorizationService` is NOT on the `:path` exemption list (see
//! `grpc::router`), so `AuthEnforce` always resolves the caller and inserts an
//! [`AuthContext`] into the request's extensions before this service ever runs. Tonic
//! preserves `http::Request` extensions through `Request::from_http_parts` when it decodes
//! the wire message, so [`actor_context`] reading `request.extensions().get::<AuthContext>()`
//! sees exactly what the layer inserted. Its absence would mean the layer didn't run — it
//! shouldn't happen for a non-exempt RPC, but is handled defensively as
//! `convert::missing_auth_context()` rather than a panic.
//!
//! **`IsAuthorized` self/admin exposure rule (spec §9.2):** enforced by
//! [`Authorize::decide_gated`](crate::application::authorize::Authorize::decide_gated) —
//! the SAME function `adapters::http::authz::is_authorized` calls, so the two transports
//! can never diverge (SMA-444 Task 19 brief). See that function's doc for the rule itself.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::Utc;
use paigasus_iam_core::authz::model::{ContextValue, PolicyKind};
use paigasus_iam_core::{AccessRequest, Action, AuditEntry, AuditOutcome, AuthnError, Effect, IdGenerator, PolicyDocument, PrincipalId, ProofDefect, RequestContext};
use paigasus_kernel::Prn;
use paigasus_observability::record_grpc;
use paigasus_proto::paigasus::iam::v1::authorization_service_server::AuthorizationService;
use paigasus_proto::paigasus::iam::v1::{
    AuthorizeAuditedRequest, AuthorizeAuditedResponse, CheckAgentPrincipalRequest, CheckAgentPrincipalResponse, CheckPrincipalBindRequest, CheckPrincipalBindResponse, DeletePolicyRequest,
    DeletePolicyResponse, GrantRoleRequest, GrantRoleResponse, IsAuthorizedRequest, IsAuthorizedResponse, ListPoliciesRequest, ListPoliciesResponse, ListRoleGrantsRequest, ListRoleGrantsResponse,
    PutPolicyRequest, PutPolicyResponse, RetireSystemPolicyRequest, RetireSystemPolicyResponse, RevokeRoleRequest, RevokeRoleResponse,
};
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::convert;
use crate::adapters::auth::AuthContext;
use crate::adapters::auth::DpopFollowUp;
use crate::adapters::http::AppState;
use crate::adapters::id::KernelIdGenerator;
use crate::application::error::TenancyError;
use crate::application::roles::ListRoleGrantsInput;

/// The `AuthorizationService` gRPC server — a thin adapter over the same `AppState` use
/// cases the HTTP surface uses.
pub struct AuthzGrpc {
    state: AppState,
}

impl AuthzGrpc {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

/// Extracts the bearer-resolved [`AuthContext`] from a gRPC request's extensions (see the
/// module docs). `convert::missing_auth_context()` rather than a panic — this "shouldn't
/// happen" for a non-exempt RPC, but a defensive error beats a 500/panic if it ever does.
fn actor_context<T>(request: &Request<T>) -> Result<AuthContext, Status> {
    request.extensions().get::<AuthContext>().cloned().ok_or_else(convert::missing_auth_context)
}

/// Mirrors `adapters::http::authz::parse_prn` (duplicated rather than shared across a
/// transport boundary — a five-line pure parse, same posture as `RoleService`'s duplicated
/// `parse_principal_prn`).
fn parse_prn(raw: &str) -> Result<Prn, TenancyError> {
    Prn::parse(raw).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))
}

/// A wire principal PRN (SMA-793): an `iam` PRN of type `principal`, else `InvalidPrn`. The
/// service checks it against the stored form.
fn parse_principal(raw: &str) -> Result<PrincipalId, Status> {
    convert::node_uuid(raw, "principal")?;
    parse_prn(raw).map(PrincipalId::from_prn).map_err(convert::status_to_grpc)
}

/// Mirrors `adapters::http::authz::parse_policy_kind`.
fn parse_policy_kind(raw: &str) -> Result<PolicyKind, TenancyError> {
    match raw {
        "static" => Ok(PolicyKind::Static),
        "template" => Ok(PolicyKind::Template),
        other => Err(TenancyError::PolicyInvalid(format!("unknown policy kind: {other}"))),
    }
}

/// The wire kind of a stored principal kind. `None` is `UNSPECIFIED`: the principal is not in the org.
fn kind_to_pb(kind: Option<paigasus_iam_core::PrincipalKind>) -> paigasus_proto::paigasus::iam::v1::PrincipalKind {
    use paigasus_proto::paigasus::iam::v1::PrincipalKind as Wire;
    match kind {
        None => Wire::Unspecified,
        Some(paigasus_iam_core::PrincipalKind::User) => Wire::User,
        Some(paigasus_iam_core::PrincipalKind::ServiceAccount) => Wire::ServiceAccount,
    }
}

/// SMA-505: policy/role-grant ADMINISTRATION is gated by `authz.admin_enabled`. `IsAuthorized`
/// is deliberately not — it is the gateway's per-request primitive, and no capability toggle
/// may break it. `UNIMPLEMENTED` is what a client would get from a server that never registered
/// the RPC, so a disabled capability is indistinguishable from a build that never had it.
fn require_authz_admin(state: &AppState) -> Result<(), Status> {
    if state.capabilities.authz_admin {
        Ok(())
    } else {
        Err(convert::capability_disabled("iam.authz.cedar"))
    }
}

/// SMA-802: the longest wait for the audit insert of an `AuthorizeAudited` call.
const AUDIT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// SMA-802: the audit detail limits (spec section 5.3).
const MAX_DETAIL_KEYS: usize = 8;
const MAX_DETAIL_KEY_BYTES: usize = 64;
const MAX_DETAIL_VALUE_BYTES: usize = 512;

/// Checks the `detail` map of an `AuthorizeAudited` call against the three limits.
fn check_detail(detail: &HashMap<String, String>) -> Result<(), Status> {
    if detail.len() > MAX_DETAIL_KEYS {
        return Err(convert::invalid_audit_detail(format!("detail has more than {MAX_DETAIL_KEYS} keys")));
    }
    if detail.keys().any(|k| k.len() > MAX_DETAIL_KEY_BYTES) {
        return Err(convert::invalid_audit_detail(format!("a detail key is longer than {MAX_DETAIL_KEY_BYTES} bytes")));
    }
    if detail.values().any(|v| v.len() > MAX_DETAIL_VALUE_BYTES) {
        return Err(convert::invalid_audit_detail(format!("a detail value is longer than {MAX_DETAIL_VALUE_BYTES} bytes")));
    }
    Ok(())
}

/// SMA-700 § 4.8: a DPoP follow-up answers only a self-query. The gateway always self-queries,
/// so this costs nothing; it binds the one-time ticket to the question.
fn follow_up_self_query(is_follow_up: bool, actor: &Prn, principal: &Prn) -> Result<(), Status> {
    if is_follow_up && principal != actor {
        return Err(convert::authn_status(&AuthnError::InvalidDpopProof(ProofDefect::FollowUp)));
    }
    Ok(())
}

#[tonic::async_trait]
impl AuthorizationService for AuthzGrpc {
    /// `CheckAgentPrincipal` (SMA-793, spec §5.10): the run-start check of the agent host. Needs
    /// `CheckAgentPrincipals` on the organization. No capability gate, like `IsAuthorized`.
    async fn check_agent_principal(&self, request: Request<CheckAgentPrincipalRequest>) -> Result<Response<CheckAgentPrincipalResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<CheckAgentPrincipalResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let principal = parse_principal(&req.principal_prn)?;
            let (org, _) = convert::node_uuid(&req.org_prn, "organization")?;
            let standing = self.state.agent_principals.check_agent_principal(&actor, &principal, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(CheckAgentPrincipalResponse {
                in_org: standing.in_org,
                active: standing.active,
                principal_kind: kind_to_pb(standing.kind).into(),
            }))
        }
        .await;
        record_grpc("Authorization", "CheckAgentPrincipal", started, &result);
        result
    }

    /// `CheckPrincipalBind` (SMA-793, spec §5.11): the inbox-bind check, with the caller's own
    /// credential. "Not found" and "not allowed" both answer `allowed = false`.
    async fn check_principal_bind(&self, request: Request<CheckPrincipalBindRequest>) -> Result<Response<CheckPrincipalBindResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<CheckPrincipalBindResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let principal = parse_principal(&req.principal_prn)?;
            let (org, _) = convert::node_uuid(&req.org_prn, "organization")?;
            let allowed = self.state.agent_principals.check_principal_bind(&actor, &principal, org).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(CheckPrincipalBindResponse { allowed }))
        }
        .await;
        record_grpc("Authorization", "CheckPrincipalBind", started, &result);
        result
    }

    /// `AuthorizeAudited` (SMA-802): a self-only decision that writes exactly one audit row per
    /// call. The handler calls `decide_unaudited`, so a deny does not also reach the denial
    /// buffer. An allow whose row cannot be written is never returned (fail closed).
    async fn authorize_audited(&self, request: Request<AuthorizeAuditedRequest>) -> Result<Response<AuthorizeAuditedResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<AuthorizeAuditedResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();

            let action = Action::parse(&req.action)
                .filter(|a| a.audits_allow())
                .ok_or_else(|| convert::status_to_grpc(TenancyError::InvalidAction(req.action.clone())))?;
            let principal = parse_prn(&req.principal_prn).map_err(|_| convert::status_to_grpc(TenancyError::Forbidden))?;
            if principal.canonical() != actor.canonical() {
                return Err(convert::status_to_grpc(TenancyError::Forbidden));
            }
            let resource = parse_prn(&req.resource_prn).map_err(convert::status_to_grpc)?;
            if resource.resource_type() != "organization" {
                return Err(convert::status_to_grpc(TenancyError::InvalidScope(resource.canonical())));
            }
            check_detail(&req.detail)?;

            let access_req = AccessRequest {
                principal,
                action,
                resource: resource.clone(),
                context: RequestContext::default(),
            };
            let decision = self.state.authorize.decide_unaudited(&access_req).await.map_err(|e| convert::status_to_grpc(e.into()))?;
            let allowed = decision.effect == Effect::Allow;

            let detail: serde_json::Map<String, serde_json::Value> = req.detail.into_iter().map(|(k, v)| (k, serde_json::Value::String(v))).collect();
            let ids = KernelIdGenerator;
            let entry = AuditEntry {
                id: ids.new_audit_id(),
                occurred_at: Utc::now(),
                actor_prn: Some(actor.canonical()),
                action: action.as_wire().to_string(),
                resource_prn: Some(resource.canonical()),
                outcome: if allowed { AuditOutcome::Allowed } else { AuditOutcome::Denied },
                determining_policies: decision.determining_policies.clone(),
                detail: serde_json::Value::Object(detail),
                correlation_id: Some(ids.new_correlation_id()),
            };
            let write = tokio::time::timeout(AUDIT_WRITE_TIMEOUT, self.state.audit_sink().record_out_of_band(&entry)).await;
            let cause = match write {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(_elapsed) => Some("timeout".to_owned()),
            };
            if let Some(cause) = cause {
                if allowed {
                    tracing::error!(error = %cause, "AuthorizeAudited: the audit write failed or timed out; the allow is not returned");
                    return Err(convert::audit_store_unavailable());
                }
                tracing::warn!(error = %cause, "AuthorizeAudited: the audit write for a deny failed or timed out; the deny is returned");
            }

            Ok(Response::new(AuthorizeAuditedResponse {
                allowed,
                determining_policies: decision.determining_policies,
                reason: if allowed { "allowed" } else { "denied" }.to_string(),
            }))
        }
        .await;
        record_grpc("Authorization", "AuthorizeAudited", started, &result);
        result
    }

    /// `IsAuthorized`: see the module docs for the self/admin exposure rule.
    async fn is_authorized(&self, request: Request<IsAuthorizedRequest>) -> Result<Response<IsAuthorizedResponse>, Status> {
        let started = Instant::now();
        let result: Result<Response<IsAuthorizedResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let is_follow_up = request.extensions().get::<DpopFollowUp>().is_some();
            let req = request.into_inner();

            let action = Action::parse(&req.action).ok_or_else(|| convert::status_to_grpc(TenancyError::InvalidAction(req.action.clone())))?;
            let principal = parse_prn(&req.principal_prn).map_err(convert::status_to_grpc)?;
            follow_up_self_query(is_follow_up, &actor, &principal)?;
            let resource = parse_prn(&req.resource_prn).map_err(convert::status_to_grpc)?;
            let context = RequestContext(req.context.into_iter().map(|(k, v)| (k, ContextValue::Str(v))).collect());
            let access_req = AccessRequest { principal, action, resource, context };

            // Self/admin exposure rule — `Authorize::decide_gated` is the single shared
            // implementation the HTTP surface also calls; see the module docs.
            let decision = self.state.authorize.decide_gated(&actor, &access_req).await.map_err(convert::status_to_grpc)?;

            Ok(Response::new(IsAuthorizedResponse {
                allowed: decision.effect == Effect::Allow,
                determining_policies: decision.determining_policies,
                reason: match decision.effect {
                    Effect::Allow => "allowed".to_string(),
                    Effect::Deny => "denied".to_string(),
                },
            }))
        }
        .await;
        record_grpc("Authorization", "IsAuthorized", started, &result);
        result
    }

    /// `PutPolicy`: upsert. `system` is always `false` for a client-authored document (mirrors
    /// `adapters::http::authz::put_policy`) — the store itself separately rejects mutating an
    /// already-persisted system row.
    async fn put_policy(&self, request: Request<PutPolicyRequest>) -> Result<Response<PutPolicyResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<PutPolicyResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let policy = req.policy.ok_or_else(|| convert::status_to_grpc(TenancyError::PolicyInvalid("policy is required".to_string())))?;
            let kind = parse_policy_kind(&policy.kind).map_err(convert::status_to_grpc)?;
            let now = Utc::now();
            let doc = PolicyDocument {
                policy_id: policy.policy_id,
                kind,
                source: policy.source,
                description: policy.description,
                system: false,
                created_at: now,
                updated_at: now,
            };
            self.state.policies.put(&actor, doc.clone()).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(PutPolicyResponse {
                policy: Some(convert::to_proto_policy(&doc)),
            }))
        }
        .await;
        record_grpc("Authorization", "PutPolicy", started, &result);
        result
    }

    async fn delete_policy(&self, request: Request<DeletePolicyRequest>) -> Result<Response<DeletePolicyResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<DeletePolicyResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            self.state.policies.delete(&actor, &req.policy_id).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(DeletePolicyResponse {}))
        }
        .await;
        record_grpc("Authorization", "DeletePolicy", started, &result);
        result
    }

    async fn list_policies(&self, request: Request<ListPoliciesRequest>) -> Result<Response<ListPoliciesResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<ListPoliciesResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let page = convert::to_page(req.limit, req.offset).map_err(convert::status_to_grpc)?;
            let docs = self.state.policies.list(&actor, page.limit, page.offset).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(ListPoliciesResponse {
                policies: docs.iter().map(convert::to_proto_policy).collect(),
            }))
        }
        .await;
        record_grpc("Authorization", "ListPolicies", started, &result);
        result
    }

    async fn grant_role(&self, request: Request<GrantRoleRequest>) -> Result<Response<GrantRoleResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<GrantRoleResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let grant = self
                .state
                .roles
                .grant(&actor, &req.principal_prn, &req.role_key, &req.scope_prn)
                .await
                .map_err(convert::status_to_grpc)?;
            Ok(Response::new(GrantRoleResponse {
                grant: Some(convert::to_proto_role_grant(&grant)),
            }))
        }
        .await;
        record_grpc("Authorization", "GrantRole", started, &result);
        result
    }

    async fn revoke_role(&self, request: Request<RevokeRoleRequest>) -> Result<Response<RevokeRoleResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<RevokeRoleResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            // `RevokeRoleRequest.id` is a bare uuid, not a PRN, so a malformed value is
            // `InvalidUuid` naming the segment (SMA-586). The field name reaches the client in
            // both the message and `ErrorInfo.metadata["field"]`.
            let id = Uuid::parse_str(&req.id).map_err(|_| convert::status_to_grpc(TenancyError::InvalidUuid("role_grant_id")))?;
            self.state.roles.revoke(&actor, id).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(RevokeRoleResponse {}))
        }
        .await;
        record_grpc("Authorization", "RevokeRole", started, &result);
        result
    }

    async fn list_role_grants(&self, request: Request<ListRoleGrantsRequest>) -> Result<Response<ListRoleGrantsResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<ListRoleGrantsResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            // SMA-676 D10: move fields only. `RoleService::list` owns D3, D4, D6 and D7. A
            // `limit` of 0 is "unset" on the wire (`to_page`'s rule).
            let input = ListRoleGrantsInput {
                principal_prn: Some(req.principal_prn),
                scope_prn: Some(req.scope_prn),
                agent_org_prn: Some(req.agent_org_prn),
                role_key: Some(req.role_key),
                principal_kind: convert::principal_kind_filter(req.principal_kind),
                limit: (req.limit != 0).then(|| i64::from(req.limit)),
                offset: Some(req.offset as i64),
            };
            let grants = self.state.roles.list(&actor, input).await.map_err(convert::status_to_grpc)?;
            Ok(Response::new(ListRoleGrantsResponse {
                grants: grants.iter().map(convert::to_proto_role_grant).collect(),
            }))
        }
        .await;
        record_grpc("Authorization", "ListRoleGrants", started, &result);
        result
    }

    /// `RetireSystemPolicy`: Root-only (enforced inside `SystemRetirementService::retire`), and
    /// additionally gated on `iam.authz.cedar` — mirroring HTTP, where
    /// `system_retirement::router()` is merged only under `caps.authz_admin`.
    ///
    /// **All three outcomes return `OK`**, discriminated by the response `oneof`: the two
    /// refusals are outcomes that are not `Retired`, not server errors (design D3, and the same
    /// argument `http::system_retirement`'s module doc makes). This DIVERGES from HTTP, which
    /// answers both refusals with a 409 carrying a registry error code — the payload fields are
    /// identical, the status is not. A consequence worth knowing: `record_grpc` labels a
    /// refusal `grpc_status="ok"`, so refusals do not feed the gRPC error-rate alert.
    ///
    /// The outcome -> response mapping lives in `convert::to_proto_retire_response`, a free
    /// function over an owned `RetireOutcome`, so every variant stays testable without an
    /// `AppState` — see its doc for the regression that made that necessary.
    async fn retire_system_policy(&self, request: Request<RetireSystemPolicyRequest>) -> Result<Response<RetireSystemPolicyResponse>, Status> {
        require_authz_admin(&self.state)?;
        let started = Instant::now();
        let result: Result<Response<RetireSystemPolicyResponse>, Status> = async {
            let actor = actor_context(&request)?.principal_id.prn().clone();
            let req = request.into_inner();
            let outcome = self
                .state
                .retirement
                .retire(&actor, &req.policy_id, req.acknowledge_decision_change)
                .await
                .map_err(convert::status_to_grpc)?;
            Ok(Response::new(convert::to_proto_retire_response(outcome)))
        }
        .await;
        record_grpc("Authorization", "RetireSystemPolicy", started, &result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_proto::paigasus::common::v1::ErrorReason;

    fn prn(id: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(id)).unwrap()
    }

    #[test]
    fn a_follow_up_must_be_a_self_query() {
        // SMA-700 § 4.8 / § 5.1: a self-query passes, another principal_prn is refused.
        assert!(follow_up_self_query(true, &prn(1), &prn(1)).is_ok());
        let status = follow_up_self_query(true, &prn(1), &prn(2)).unwrap_err();
        assert_eq!(status.code(), tonic::Code::Unauthenticated);
        let details = tonic_types::StatusExt::get_error_details(&status);
        assert_eq!(
            details.error_info().expect("ErrorInfo").reason,
            ErrorReason::InvalidDpopProof.as_wire_reason().expect("a declared reason")
        );
        // No follow-up: the exposure rule of `decide_gated` decides, as before.
        assert!(follow_up_self_query(false, &prn(1), &prn(2)).is_ok());
    }
}
