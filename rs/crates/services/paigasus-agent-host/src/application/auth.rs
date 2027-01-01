// SPDX-License-Identifier: Apache-2.0

//! The authenticated caller and the org authorization through IAM. Ingress and the agent API
//! share this code (SMA-852 spec §6.5). It holds no transport type: `adapters::http::auth`
//! authenticates the caller and maps an [`AuthError`] to its HTTP answer.
//!
//! The steps of [`authorize_org`] (spec §6.5 steps 3 and 4):
//! 1. **Key scope.** The `scope_prn` of an API key is Root or exactly the target org. Out of
//!    scope runs the probe ([`refusal_after_probe`]) and then refuses.
//! 2. **The self-query.** `IsAuthorized` with the caller's own credential, the caller's own
//!    principal PRN, the action, and the org PRN.
//!
//! [`authorize_org`] itself has no owner path. The delivery settings (SMA-792 spec §5.4) add one
//! in `application::delivery`: a principal manages its own settings without the self-query when
//! [`may_act_in_org`] holds and the principal has an inbox in the org.
//!
//! [`deny_unknown`] is step 2 of §6.5: the probe against the nil org, for an id with no row.

use std::sync::LazyLock;

use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_kernel::resource_name::Prn;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use tonic::{Code, Status};
use tonic_types::StatusExt;
use uuid::Uuid;

use crate::adapters::iam::{CallerCredential, Iam, IamError};

/// The IAM action of a write to the agent registry: create, update, archive and bind. It is the
/// wire form of `Action::ManageAgents` in `paigasus-iam-core`.
pub const MANAGE_AGENTS_ACTION: &str = "ManageAgents";
/// The IAM action of a read of the agent registry. It is the wire form of `Action::ReadAgents`.
pub const READ_AGENTS_ACTION: &str = "ReadAgents";
/// The IAM action of a write to the registry of external agents (SMA-1039). It also permits the
/// reads of that registry. It is the wire form of `Action::ManageExternalAgents`.
pub const MANAGE_EXTERNAL_AGENTS_ACTION: &str = "ManageExternalAgents";
/// The IAM action of the gateway that reads the routes of the external agents. It is the wire form
/// of `Action::ReadAgentRoutes`.
pub const READ_AGENT_ROUTES_ACTION: &str = "ReadAgentRoutes";
/// The IAM action of a write to the credential vault on the admin path (SMA-919 spec §6.6). It is
/// the wire form of `Action::ManageCredentials` in `paigasus-iam-core`.
pub const MANAGE_CREDENTIALS_ACTION: &str = "ManageCredentials";
/// The IAM action of a read of the credential vault on the admin path. It is the wire form of
/// `Action::ReadCredentials`.
pub const READ_CREDENTIALS_ACTION: &str = "ReadCredentials";
/// The IAM action of the gateway operator that seals the credentials of the external agents again
/// (SMA-1045). It is the wire form of `Action::ResealAgentCredentials`.
pub(crate) const RESEAL_AGENT_CREDENTIALS_ACTION: &str = "ResealAgentCredentials";
/// The IAM action of the gateway that claims the probe work of the external agents and reports what
/// it observed (SMA-1047). It is the wire form of `Action::ReportAgentObservations`.
pub(crate) const REPORT_AGENT_OBSERVATIONS_ACTION: &str = "ReportAgentObservations";

/// The PRN parts of the IAM tenancy nodes.
pub(crate) const IAM_SERVICE: &str = "iam";
pub(crate) const ORGANIZATION: &str = "organization";
pub(crate) const ROOT: &str = "root";

/// What the credential is, with the data that authorisation needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallerKind {
    /// An API key. `scope_prn` is the scope the key was issued under. `key_id` is the id of the key,
    /// for the change record of an external agent. It is never the key.
    ApiKey { scope_prn: String, key_id: String },
    /// An OIDC user. `member_orgs` are the orgs of the memberships of `Introspect`.
    Oidc {
        member_orgs: Vec<Uuid>,
        /// The issuer that IAM reports for the token.
        issuer: String,
        /// The OAuth client the token was issued to, or `None` when IAM cannot name it.
        authorized_party: Option<String>,
    },
}

/// An authenticated caller. `credential` is the caller's own credential, for the self-query.
/// `Debug` prints no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub principal: PrincipalId,
    pub credential: CallerCredential,
    pub kind: CallerKind,
}

/// A refusal of the authorization. The transport maps each variant to its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// IAM refused the caller's credential.
    InvalidToken,
    /// The caller may not do this.
    Forbidden,
    /// IAM cannot be reached. The client can retry.
    IamUnavailable,
    /// An unexpected fault. The detail stays in the logs.
    Internal,
}

/// Spec §6.5 steps 3 and 4: the key scope (the probe on a refusal), then the self-query with
/// `action` against `org`. It has no owner path: the owner path of the delivery settings is
/// [`may_act_in_org`], which the delivery service checks before it calls this function.
pub(crate) async fn authorize_org(iam: &dyn Iam, caller: &Caller, org: Uuid, action: &'static str) -> Result<(), AuthError> {
    if let CallerKind::ApiKey { scope_prn, .. } = &caller.kind
        && !key_scope_allows(scope_prn, org)
    {
        return Err(refusal_after_probe(iam, caller, org, action).await);
    }
    self_query(iam, caller, org, action).await
}

/// As [`authorize_org`], for a call that any one of `actions` permits. It returns the first action
/// that IAM permits, so the order says which right counts more. An IAM outage on one action ends
/// the check.
pub(crate) async fn authorize_org_any(iam: &dyn Iam, caller: &Caller, org: Uuid, actions: &[&'static str]) -> Result<&'static str, AuthError> {
    for action in actions {
        match authorize_org(iam, caller, org, action).await {
            Ok(()) => return Ok(action),
            Err(AuthError::Forbidden) => {}
            Err(e) => return Err(e),
        }
    }
    Err(AuthError::Forbidden)
}

/// As [`deny_unknown`], for a call that any one of `actions` permits. It makes one probe for each
/// action, as [`authorize_org_any`] does for a caller that IAM refuses on a row that exists.
pub(crate) async fn deny_unknown_any(iam: &dyn Iam, caller: &Caller, actions: &[&'static str]) -> AuthError {
    for action in actions {
        if deny_unknown(iam, caller, action).await == AuthError::IamUnavailable {
            return AuthError::IamUnavailable;
        }
    }
    AuthError::Forbidden
}

/// May the caller act in `org` at all, by the same rules as [`authorize_org`] but with no IAM
/// call? An API key needs a scope that [`key_scope_allows`] allows. An OIDC caller needs a
/// membership of `org`. It grants no action: the delivery service uses it for the owner path
/// only (SMA-792 spec §5.4), so a key scoped to org A cannot change its settings in org B.
#[must_use]
pub(crate) fn may_act_in_org(caller: &Caller, org: Uuid) -> bool {
    match &caller.kind {
        CallerKind::ApiKey { scope_prn, .. } => key_scope_allows(scope_prn, org),
        CallerKind::Oidc { member_orgs, .. } => member_orgs.contains(&org),
    }
}

/// Is the caller an API key with a Root scope? [`may_act_in_org`] is true in every org for such a
/// key, so the owner path of the credential vault refuses it (SMA-919 spec §6.6). A scope that
/// does not parse is not Root here; [`may_act_in_org`] refuses it anyway.
#[must_use]
pub(crate) fn is_root_scoped(caller: &Caller) -> bool {
    let CallerKind::ApiKey { scope_prn, .. } = &caller.kind else {
        return false;
    };
    Prn::parse(scope_prn).is_ok_and(|prn| prn.service() == IAM_SERVICE && prn.resource_type() == ROOT)
}

/// Spec §6.5 step 2: the answer for an id with no row. It runs the self-query with `action`
/// against the nil org and returns [`AuthError::Forbidden`], or [`AuthError::IamUnavailable`]
/// during an outage. So an unknown id costs the same IAM calls as a refused caller on a row that
/// exists, and an outage gives the same answer for both.
pub(crate) async fn deny_unknown(iam: &dyn Iam, caller: &Caller, action: &'static str) -> AuthError {
    refusal_after_probe(iam, caller, Uuid::nil(), action).await
}

/// The self-query `IsAuthorized(caller principal, action, org PRN)` with the caller's own
/// credential. Denied gives [`AuthError::Forbidden`]. An error maps through [`authz_error`].
pub(crate) async fn self_query(iam: &dyn Iam, caller: &Caller, org: Uuid, action: &'static str) -> Result<(), AuthError> {
    let (org_prn, _) = self_query_prns(caller, org);
    self_query_on(iam, caller, &org_prn, action).await
}

/// Asks IAM about the Root node. The scope of an API key is not a rule here: no API key has the Root
/// scope, so the grant of the action at Root is the control.
///
/// It is for a call over all organizations. Such a call never asks at the organization of a row. IAM
/// refuses each write at an archived organization, and a row of that organization needs the call too.
pub(crate) async fn authorize_root(iam: &dyn Iam, caller: &Caller, action: &'static str) -> Result<(), AuthError> {
    let root_prn = Prn::build(IAM_SERVICE, "", None, ROOT, Uuid::nil()).expect("static Root PRN parts are valid").canonical();
    self_query_on(iam, caller, &root_prn, action).await
}

/// The common part of [`self_query`] and [`authorize_root`], for the node `resource_prn`.
async fn self_query_on(iam: &dyn Iam, caller: &Caller, resource_prn: &str, action: &'static str) -> Result<(), AuthError> {
    let principal_prn = caller.principal.as_prn().canonical();
    match iam.is_authorized_self(&caller.credential, &principal_prn, action, resource_prn).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(AuthError::Forbidden),
        Err(err) => {
            let mapped = authz_error(err);
            if mapped == AuthError::Internal {
                // An exposure-gate denial of a self-query must not occur. Log it.
                tracing::error!(principal_prn = %principal_prn, "the self-query IsAuthorized returned an unexpected error; possible broken self-query");
            }
            Err(mapped)
        }
    }
}

/// The check at the inbox bind (SMA-793 spec 5.11): `CheckPrincipalBind(principal, org)` with the
/// caller's own credential. IAM answers `false` for a principal that does not exist and for one
/// that the caller may not bind, so both give [`AuthError::Forbidden`]. An error maps through
/// [`authz_error`]. It is never a pass.
pub(crate) async fn check_bind(iam: &dyn Iam, caller: &Caller, org: Uuid, principal: &PrincipalId) -> Result<(), AuthError> {
    let (org_prn, _) = self_query_prns(caller, org);
    match iam.check_principal_bind(&caller.credential, &principal.as_prn().canonical(), &org_prn).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(AuthError::Forbidden),
        Err(err) => Err(authz_error(err)),
    }
}

/// Run a self-query with `action` for its outage only. The verdict and every other error are
/// ignored: the refusal is already decided. A probe can fail in ways that a real self-query
/// cannot (a key of another org), and these failures must not change the answer.
pub(crate) async fn refusal_after_probe(iam: &dyn Iam, caller: &Caller, org: Uuid, action: &'static str) -> AuthError {
    let (org_prn, principal_prn) = self_query_prns(caller, org);
    let outage = match iam.is_authorized_self(&caller.credential, &principal_prn, action, &org_prn).await {
        Err(err) => authz_error(err) == AuthError::IamUnavailable,
        Ok(_) => false,
    };
    if outage { AuthError::IamUnavailable } else { AuthError::Forbidden }
}

/// The org PRN and the principal PRN of a self-query for `org`.
fn self_query_prns(caller: &Caller, org: Uuid) -> (String, String) {
    let org_prn = Prn::build(IAM_SERVICE, "", None, ORGANIZATION, org).expect("static organization PRN parts are valid").canonical();
    (org_prn, caller.principal.as_prn().canonical())
}

/// The scope of a key is the Root node, or exactly the organization `org`. A team, a project,
/// another org, and a scope that does not parse are all refused. UUIDs are compared.
#[must_use]
pub(crate) fn key_scope_allows(scope_prn: &str, org: Uuid) -> bool {
    let Ok(prn) = Prn::parse(scope_prn) else {
        return false;
    };
    if prn.service() != IAM_SERVICE || !prn.region().is_empty() || prn.org().is_some() {
        return false;
    }
    match prn.resource_type() {
        ROOT => prn.resource_id().is_nil(),
        ORGANIZATION => prn.resource_id() == org,
        _ => false,
    }
}

/// The reasons IAM sends on `PermissionDenied`. `as_wire_reason` allocates, so each is a
/// `LazyLock` (the gateway pattern). `expect`: a reason that the registry stops to declare must
/// fail loudly, not make each comparison false.
static PRINCIPAL_INACTIVE: LazyLock<String> = LazyLock::new(|| ErrorReason::PrincipalInactive.as_wire_reason().expect("a declared reason is never the sentinel"));
static PROVISIONING_FAILED: LazyLock<String> = LazyLock::new(|| ErrorReason::ProvisioningFailed.as_wire_reason().expect("a declared reason is never the sentinel"));

/// The `ErrorInfo` reason of an IAM `Status`, read on the IAM domain only, never from the
/// message. A `PermissionDenied` with no `ErrorInfo` is version skew, so it writes one warning.
#[must_use]
pub(crate) fn iam_reason(status: &Status) -> Option<String> {
    let details = status.get_error_details();
    let Some(info) = details.error_info() else {
        tracing::warn!("IAM returned a PermissionDenied with no ErrorInfo; rolling-upgrade skew?");
        return None;
    };
    (info.domain == *paigasus_proto::error::IAM_DOMAIN).then(|| info.reason.clone())
}

/// Map an error of the self-query, or of another IAM call with the caller's own credential
/// (`WhoAmI` for the delivery settings). `PermissionDenied` is read by its reason:
/// `principal-inactive` and `provisioning-failed` are IAM refusing the caller's credential (401).
/// Any other `PermissionDenied` means that IAM denied a self-query, which is a fault (500).
pub(crate) fn authz_error(err: IamError) -> AuthError {
    match err {
        IamError::Connect(_) | IamError::BadAnswer(_) => AuthError::IamUnavailable,
        IamError::Rpc(status) => match status.code() {
            Code::PermissionDenied => match iam_reason(&status).as_deref() {
                Some(reason) if reason == PRINCIPAL_INACTIVE.as_str() || reason == PROVISIONING_FAILED.as_str() => AuthError::InvalidToken,
                _ => AuthError::Internal,
            },
            Code::Unauthenticated => AuthError::InvalidToken,
            _ => AuthError::IamUnavailable,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use paigasus_agent_host_core::permission::PrincipalStanding;
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};

    use super::*;
    use crate::adapters::iam::{AvailableModel, CompiledAgentSet};

    /// An IAM that gives one answer to each self-query and records the action and the node.
    struct FakeIam {
        answer: fn() -> Result<bool, IamError>,
        asked: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, _token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            panic!("not used");
        }
        async fn introspect_token(&self, _token: &str) -> Result<IntrospectResponse, IamError> {
            panic!("not used");
        }
        async fn is_authorized_self(&self, _caller: &CallerCredential, _principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
            self.asked.lock().unwrap().push((action.to_owned(), resource_prn.to_owned()));
            (self.answer)()
        }
        async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<CompiledAgentSet, IamError> {
            panic!("not used");
        }
        async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<PrincipalStanding, IamError> {
            panic!("not used");
        }
        async fn check_principal_bind(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<bool, IamError> {
            panic!("not used");
        }
        async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
            panic!("not used");
        }
        async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError> {
            panic!("not used");
        }
    }

    /// Each scope of a key gives one question about Root, and the answer of IAM decides.
    #[tokio::test]
    async fn the_root_check_asks_only_about_root_for_each_key_scope() {
        const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";
        type Answer = fn() -> Result<bool, IamError>;
        let answers: [(Answer, Result<(), AuthError>); 4] = [
            (|| Ok(true), Ok(())),
            (|| Ok(false), Err(AuthError::Forbidden)),
            (|| Err(IamError::Connect("down".to_owned())), Err(AuthError::IamUnavailable)),
            // An IAM of an older release does not know the action.
            (|| Err(IamError::Rpc(Status::invalid_argument("invalid action"))), Err(AuthError::IamUnavailable)),
        ];
        for scope in [ROOT_PRN, "prn:pgs:iam:::organization/00000000-0000-0000-0000-000000000500", "not a PRN"] {
            for (answer, want) in answers {
                let iam = FakeIam { answer, asked: Mutex::default() };
                let caller = Caller {
                    principal: PrincipalId::from_uuid(Uuid::from_u128(0x10)),
                    credential: CallerCredential::ApiKey("key".to_owned()),
                    kind: CallerKind::ApiKey {
                        scope_prn: scope.to_owned(),
                        key_id: "key-1".to_owned(),
                    },
                };
                assert_eq!(authorize_root(&iam, &caller, RESEAL_AGENT_CREDENTIALS_ACTION).await, want, "{scope}");
                assert_eq!(*iam.asked.lock().unwrap(), [("ResealAgentCredentials".to_owned(), ROOT_PRN.to_owned())], "{scope}");
            }
        }
    }
}
