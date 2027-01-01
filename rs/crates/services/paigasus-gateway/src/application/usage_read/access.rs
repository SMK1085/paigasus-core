// SPDX-License-Identifier: Apache-2.0

//! What a caller of a usage read can see (SMA-1158, spec section 7). This is the only place that
//! makes a [`UsageView`], and it does so only after IAM answered.
//!
//! IAM's `IsAuthorized` does not check the organization slot of a team or a project PRN. So an
//! allow on a team or a project is not enough: the gateway also reads the node with the credential
//! of the caller (`GetTeam`, `GetProject`). IAM answers that read only when the stored PRN is the
//! asked one, and the gateway compares the organization of the answer with the slot again.

use crate::adapters::http::auth::{UsageCaller, authorize_self_for, stored_node_for};
use crate::adapters::http::error::GatewayError;
use crate::adapters::iam::{Iam, NodeKind, TenancyNodes};
use crate::domain::usage_read::{UsageScope, UsageView};
use crate::domain::{KeyScope, key_scope_of};

/// Ask IAM what `caller` can see of `scope`, in this order: the scope of an API key (no call), then
/// `ReadUsage`, then the node of a team or a project, then, for a person and an organization only,
/// `ReadOwnUsage`.
///
/// # Errors
///
/// [`GatewayError::UsageScopeOutsideKey`] for an API key outside its scope,
/// [`GatewayError::AuthzDenied`] when IAM gives no right or the node is not in the organization of
/// the PRN, and the IAM errors of the calls. A fault of IAM never gives a smaller view.
pub async fn authorize_usage_read(iam: &dyn Iam, nodes: &dyn TenancyNodes, caller: &UsageCaller, scope: UsageScope) -> Result<UsageView, GatewayError> {
    let prn = scope.prn();
    if let Some(key_scope) = &caller.key_scope {
        // R16. A key of an organization holds each scope with that organization in the slot; the
        // node read below proves the slot. A narrower key holds its own node only.
        let inside = match key_scope_of(key_scope) {
            KeyScope::Org(org) => org == scope.org(),
            KeyScope::Narrower => *key_scope == prn,
            KeyScope::NoOrg => false,
        };
        if !inside {
            return Err(GatewayError::UsageScopeOutsideKey);
        }
    }
    match authorize_self_for(iam, &caller.credential, &caller.principal_prn, "ReadUsage", &prn, None).await {
        Ok(()) => proven_view(nodes, caller, scope, &prn).await,
        // Only a deny asks for the smaller view, and only for a person and an organization.
        Err(GatewayError::AuthzDenied) if caller.key_scope.is_none() && matches!(scope, UsageScope::Organization { .. }) => {
            authorize_self_for(iam, &caller.credential, &caller.principal_prn, "ReadOwnUsage", &prn, None).await?;
            Ok(UsageView::after_read_own_usage(scope.org(), caller.principal_prn.clone()))
        }
        Err(err) => Err(err),
    }
}

/// The view of the whole scope, after `ReadUsage`. An organization PRN has no slot to forge. A
/// team or a project needs the proof of IAM that the node is in the organization of the slot.
async fn proven_view(nodes: &dyn TenancyNodes, caller: &UsageCaller, scope: UsageScope, prn: &str) -> Result<UsageView, GatewayError> {
    let kind = match scope {
        // The proven organization is the organization itself: IAM allowed `ReadUsage` on it.
        UsageScope::Organization { org } => return UsageView::after_read_usage(scope, org).map_err(|_| GatewayError::Internal),
        UsageScope::Team { .. } => NodeKind::Team,
        UsageScope::Project { .. } => NodeKind::Project,
    };
    let node = stored_node_for(nodes, &caller.credential, kind, prn).await?;
    let organization = UsageScope::Organization { org: scope.org() }.prn();
    if node.prn != prn || node.org_prn != organization {
        return Err(GatewayError::AuthzDenied);
    }
    Ok(UsageView::after_verified_read_usage(scope))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;

    use axum::http::{HeaderMap, HeaderValue};
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
    use tonic::{Code, Status};
    use tonic_types::{ErrorDetails, StatusExt};
    use uuid::Uuid;

    use super::*;
    use crate::adapters::http::auth::authenticate_usage_caller;
    use crate::adapters::iam::client::CredentialSummary;
    use crate::adapters::iam::{CallerCredential, DpopContext, IamError, IamHealth, StoredNode};
    use crate::domain::usage_read::Visibility;

    const ORG_A: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00a1);
    const ORG_B: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00b2);
    const TEAM: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00c3);
    const PROJECT: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00d4);
    const PERSON: &str = "prn:pgs:iam:::principal/0190a100-0000-7000-8000-0000000000e5";

    fn org_scope(org: Uuid) -> UsageScope {
        UsageScope::Organization { org }
    }

    fn team_scope(org: Uuid) -> UsageScope {
        UsageScope::Team { org, team: TEAM }
    }

    fn project_scope(org: Uuid) -> UsageScope {
        UsageScope::Project { org, project: PROJECT }
    }

    /// A fake IAM: the answers of each right, and the stored organization of the team and project.
    #[derive(Default)]
    struct FakeIam {
        /// `(action, resource)` to the answer. A question with no entry is a deny.
        rights: HashMap<(&'static str, String), Result<bool, Code>>,
        /// `Some`: `GetTeam` and `GetProject` fail with this code and this reason.
        node_error: Option<(Code, Option<&'static str>)>,
        /// The organization that IAM stores for the node. `None`: the organization of the PRN.
        node_org: Option<Uuid>,
        /// The PRN of the node answer. `None`: the asked one.
        node_prn: Option<String>,
        /// The key introspection. `None`: the token is no API key.
        key_scope: Option<String>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeIam {
        fn allow(mut self, action: &'static str, scope: UsageScope) -> Self {
            self.rights.insert((action, scope.prn()), Ok(true));
            self
        }

        fn fault(mut self, action: &'static str, scope: UsageScope, code: Code) -> Self {
            self.rights.insert((action, scope.prn()), Err(code));
            self
        }

        fn key(mut self, scope_prn: impl Into<String>) -> Self {
            self.key_scope = Some(scope_prn.into());
            self
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn record(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }
    }

    #[async_trait::async_trait]
    impl Iam for FakeIam {
        async fn health(&self) -> Result<IamHealth, IamError> {
            unreachable!("no readiness here")
        }
        async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            self.record("IntrospectApiKey".to_owned());
            Ok(match &self.key_scope {
                Some(scope) => IntrospectApiKeyResponse {
                    principal_prn: PERSON.to_owned(),
                    status: "active".to_owned(),
                    key_id: "key-1".to_owned(),
                    scope_prn: scope.clone(),
                    ..Default::default()
                },
                None => IntrospectApiKeyResponse::default(),
            })
        }
        async fn introspect_token(&self, _: &str, dpop: Option<DpopContext>) -> Result<IntrospectResponse, IamError> {
            assert!(dpop.is_none());
            self.record("Introspect".to_owned());
            Ok(IntrospectResponse {
                principal_prn: PERSON.to_owned(),
                status: "active".to_owned(),
                ..Default::default()
            })
        }
        async fn is_authorized_self(&self, _: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
            assert_eq!(principal_prn, PERSON, "the principal comes from the answer of IAM");
            self.record(format!("{action} {resource_prn}"));
            let found = self.rights.iter().find(|((a, r), _)| *a == action && r == resource_prn);
            match found.map(|(_, answer)| *answer) {
                Some(Ok(allowed)) => Ok(allowed),
                Some(Err(code)) => Err(IamError::Rpc(Status::new(code, ""))),
                None => Ok(false),
            }
        }
        async fn authorize_audited(&self, _: &CallerCredential, _: &str, _: &str, _: &str, _: &BTreeMap<String, String>) -> Result<bool, IamError> {
            unreachable!("a usage read writes no audit row")
        }
        async fn list_model_credentials(&self, _: &CallerCredential, _: &str) -> Result<Vec<CredentialSummary>, IamError> {
            unreachable!("no vendor key here")
        }
    }

    #[async_trait::async_trait]
    impl TenancyNodes for FakeIam {
        async fn stored_node(&self, _: &CallerCredential, kind: NodeKind, prn: &str) -> Result<StoredNode, IamError> {
            self.record(format!("Get{kind:?} {prn}"));
            if let Some((code, reason)) = self.node_error {
                return Err(IamError::Rpc(match reason {
                    Some(reason) => Status::with_error_details(code, "", ErrorDetails::with_error_info(reason, "iam.paigasus.io", HashMap::new())),
                    None => Status::new(code, ""),
                }));
            }
            let asked = UsageScope::parse(prn).expect("a canonical PRN");
            let org = self.node_org.unwrap_or_else(|| asked.org());
            Ok(StoredNode {
                prn: self.node_prn.clone().unwrap_or_else(|| prn.to_owned()),
                org_prn: org_scope(org).prn(),
            })
        }
    }

    fn headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_str(value).unwrap());
        headers
    }

    /// Authentication, then the view: the two steps of the service.
    async fn view_of(iam: &FakeIam, scope: UsageScope) -> Result<UsageView, GatewayError> {
        let caller = authenticate_usage_caller(iam, &headers("Bearer the-token")).await?;
        authorize_usage_read(iam, iam, &caller, scope).await
    }

    #[tokio::test]
    async fn no_credential_and_x_api_key_are_missing_and_ask_nothing() {
        let iam = FakeIam::default();
        let mut key_only = HeaderMap::new();
        key_only.insert("x-api-key", HeaderValue::from_static("k"));
        for headers in [HeaderMap::new(), key_only, headers("Basic abc"), headers("Bearer ")] {
            assert_eq!(authenticate_usage_caller(&iam, &headers).await.unwrap_err(), GatewayError::MissingBearer);
        }
        assert!(iam.calls().is_empty(), "{:?}", iam.calls());
    }

    #[tokio::test]
    async fn the_dpop_scheme_is_refused_with_no_iam_call() {
        let iam = FakeIam::default();
        let mut with_proof = headers("DPoP the-token");
        with_proof.insert("dpop", HeaderValue::from_static("proof"));
        for headers in [with_proof, headers("DPoP the-token")] {
            assert_eq!(authenticate_usage_caller(&iam, &headers).await.unwrap_err(), GatewayError::UsageDpopUnsupported);
        }
        assert!(iam.calls().is_empty());
    }

    #[tokio::test]
    async fn the_caller_debug_holds_no_prn_and_no_token() {
        let iam = FakeIam::default().key(team_scope(ORG_A).prn());
        let caller = authenticate_usage_caller(&iam, &headers("Bearer the-token")).await.unwrap();
        let text = format!("{caller:?}");
        assert!(!text.contains("prn:") && !text.contains("the-token"), "{text}");
    }

    #[tokio::test]
    async fn read_usage_on_an_organization_gives_the_scope_view_with_one_question() {
        let iam = FakeIam::default().allow("ReadUsage", org_scope(ORG_A));
        let view = view_of(&iam, org_scope(ORG_A)).await.unwrap();
        assert_eq!((view.visibility(), *view.scope(), view.own_principal()), (Visibility::Scope, org_scope(ORG_A), None));
        assert_eq!(iam.calls()[2..], [format!("ReadUsage {}", org_scope(ORG_A).prn())]);
    }

    #[tokio::test]
    async fn a_team_and_a_project_view_need_the_node_of_iam() {
        for (scope, get) in [(team_scope(ORG_A), "GetTeam"), (project_scope(ORG_A), "GetProject")] {
            let iam = FakeIam::default().allow("ReadUsage", scope);
            let view = view_of(&iam, scope).await.unwrap();
            assert_eq!(*view.scope(), scope);
            assert!(view.verified_in_organization());
            assert_eq!(iam.calls()[2..], [format!("ReadUsage {}", scope.prn()), format!("{get} {}", scope.prn())]);
        }
    }

    /// The forged PRN: IAM allows it, because it does not check the slot, and the node is in
    /// another organization. A person and a platform administrator take this path too.
    #[tokio::test]
    async fn a_node_of_another_organization_is_refused_like_a_missing_right() {
        for scope in [team_scope(ORG_A), project_scope(ORG_A)] {
            let iam = FakeIam {
                node_org: Some(ORG_B),
                ..FakeIam::default()
            }
            .allow("ReadUsage", scope);
            assert_eq!(view_of(&iam, scope).await.unwrap_err(), GatewayError::AuthzDenied);
            // The control: the same right with the stored node of this organization gives a view.
            let control = FakeIam::default().allow("ReadUsage", scope);
            view_of(&control, scope).await.expect("the real node");
        }
    }

    #[tokio::test]
    async fn a_node_answer_for_another_node_is_refused() {
        let scope = team_scope(ORG_A);
        let other = UsageScope::Team { org: ORG_A, team: PROJECT }.prn();
        let iam = FakeIam {
            node_prn: Some(other),
            ..FakeIam::default()
        }
        .allow("ReadUsage", scope);
        assert_eq!(view_of(&iam, scope).await.unwrap_err(), GatewayError::AuthzDenied);
        view_of(&FakeIam::default().allow("ReadUsage", scope), scope).await.expect("the control: the asked node");
    }

    #[tokio::test]
    async fn each_refusal_of_the_node_read_is_a_deny_and_each_fault_is_an_outage() {
        for (code, reason, want) in [
            (Code::InvalidArgument, Some("prn-mismatch"), GatewayError::AuthzDenied),
            (Code::NotFound, None, GatewayError::AuthzDenied),
            (Code::PermissionDenied, Some("forbidden"), GatewayError::AuthzDenied),
            (Code::PermissionDenied, Some("principal-inactive"), GatewayError::InvalidCredential),
            (Code::Unauthenticated, None, GatewayError::InvalidCredential),
            (Code::Unavailable, None, GatewayError::IamUnavailable),
            (Code::DeadlineExceeded, None, GatewayError::IamUnavailable),
            (Code::Internal, None, GatewayError::IamUnavailable),
            (Code::Unimplemented, None, GatewayError::IamUnavailable),
        ] {
            let scope = team_scope(ORG_A);
            let iam = FakeIam {
                node_error: Some((code, reason)),
                ..FakeIam::default()
            }
            .allow("ReadUsage", scope);
            assert_eq!(view_of(&iam, scope).await.unwrap_err(), want, "{code:?}");
        }
    }

    #[tokio::test]
    async fn a_denied_person_gets_the_own_view_of_the_organization() {
        let iam = FakeIam::default().allow("ReadOwnUsage", org_scope(ORG_A));
        let view = view_of(&iam, org_scope(ORG_A)).await.unwrap();
        assert_eq!((view.visibility(), *view.scope(), view.own_principal()), (Visibility::Own, org_scope(ORG_A), Some(PERSON)));
        assert_eq!(iam.calls()[2..], [format!("ReadUsage {}", org_scope(ORG_A).prn()), format!("ReadOwnUsage {}", org_scope(ORG_A).prn())]);
    }

    #[tokio::test]
    async fn a_person_with_no_right_is_denied() {
        let iam = FakeIam::default();
        assert_eq!(view_of(&iam, org_scope(ORG_A)).await.unwrap_err(), GatewayError::AuthzDenied);
    }

    #[tokio::test]
    async fn a_team_or_a_project_has_no_own_view() {
        for scope in [team_scope(ORG_A), project_scope(ORG_A)] {
            let iam = FakeIam::default().allow("ReadOwnUsage", org_scope(ORG_A));
            assert_eq!(view_of(&iam, scope).await.unwrap_err(), GatewayError::AuthzDenied);
            assert_eq!(iam.calls()[2..], [format!("ReadUsage {}", scope.prn())]);
        }
    }

    #[tokio::test]
    async fn an_iam_fault_at_read_usage_does_not_ask_for_own_usage() {
        for (code, want) in [
            (Code::Unavailable, GatewayError::IamUnavailable),
            (Code::DeadlineExceeded, GatewayError::IamUnavailable),
            (Code::Internal, GatewayError::IamUnavailable),
            (Code::Cancelled, GatewayError::IamUnavailable),
            (Code::Unknown, GatewayError::IamUnavailable),
            (Code::Unauthenticated, GatewayError::InvalidCredential),
            // Not a deny: IAM refused our self-query, which is a plumbing fault.
            (Code::PermissionDenied, GatewayError::Internal),
        ] {
            let iam = FakeIam::default().allow("ReadOwnUsage", org_scope(ORG_A)).fault("ReadUsage", org_scope(ORG_A), code);
            assert_eq!(view_of(&iam, org_scope(ORG_A)).await.unwrap_err(), want, "{code:?}");
            assert_eq!(iam.calls().len(), 3, "{:?}", iam.calls());
        }
    }

    #[tokio::test]
    async fn an_iam_fault_at_read_own_usage_is_not_a_deny() {
        let iam = FakeIam::default().fault("ReadOwnUsage", org_scope(ORG_A), Code::Unavailable);
        assert_eq!(view_of(&iam, org_scope(ORG_A)).await.unwrap_err(), GatewayError::IamUnavailable);
    }

    #[tokio::test]
    async fn an_api_key_never_gets_the_own_view() {
        let iam = FakeIam::default().key(org_scope(ORG_A).prn()).allow("ReadOwnUsage", org_scope(ORG_A));
        assert_eq!(view_of(&iam, org_scope(ORG_A)).await.unwrap_err(), GatewayError::AuthzDenied);
        assert_eq!(iam.calls(), ["IntrospectApiKey".to_owned(), format!("ReadUsage {}", org_scope(ORG_A).prn())]);
    }

    /// R16: the outside scope is refused before a question about a right.
    #[tokio::test]
    async fn an_api_key_cannot_read_outside_its_scope() {
        let cases = [
            ("a project key, the organization", project_scope(ORG_A).prn(), org_scope(ORG_A)),
            ("a team key, another team", UsageScope::Team { org: ORG_A, team: PROJECT }.prn(), team_scope(ORG_A)),
            ("a team key, a project", team_scope(ORG_A).prn(), project_scope(ORG_A)),
            ("an organization key, another organization", org_scope(ORG_A).prn(), org_scope(ORG_B)),
            ("an organization key, a team with a foreign slot", org_scope(ORG_A).prn(), team_scope(ORG_B)),
            ("a team key, its team with a foreign slot", team_scope(ORG_A).prn(), team_scope(ORG_B)),
            ("a root key", "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned(), org_scope(ORG_A)),
            (
                "a key with no IAM scope",
                "prn:pgs:agents:::organization/0190a100-0000-7000-8000-0000000000a1".to_owned(),
                org_scope(ORG_A),
            ),
        ];
        for (name, key_scope, asked) in cases {
            // IAM would allow everything, so only the key check refuses.
            let iam = FakeIam::default().key(key_scope).allow("ReadUsage", asked);
            assert_eq!(view_of(&iam, asked).await.unwrap_err(), GatewayError::UsageScopeOutsideKey, "{name}");
            assert_eq!(iam.calls(), ["IntrospectApiKey"], "{name}");
        }
    }

    #[tokio::test]
    async fn an_api_key_can_read_inside_its_scope() {
        let cases = [
            (org_scope(ORG_A).prn(), org_scope(ORG_A)),
            (org_scope(ORG_A).prn(), team_scope(ORG_A)),
            (org_scope(ORG_A).prn(), project_scope(ORG_A)),
            (team_scope(ORG_A).prn(), team_scope(ORG_A)),
            (project_scope(ORG_A).prn(), project_scope(ORG_A)),
        ];
        for (key_scope, asked) in cases {
            let iam = FakeIam::default().key(key_scope).allow("ReadUsage", asked);
            assert_eq!(view_of(&iam, asked).await.unwrap().visibility(), Visibility::Scope);
        }
    }

    /// An organization key that names a team of another organization with its own slot: IAM denies
    /// it there, and an allow by a wide policy still ends at the node read.
    #[tokio::test]
    async fn an_organization_key_cannot_read_a_foreign_team_with_its_own_slot() {
        let scope = team_scope(ORG_A);
        let iam = FakeIam {
            node_org: Some(ORG_B),
            ..FakeIam::default()
        }
        .key(org_scope(ORG_A).prn())
        .allow("ReadUsage", scope);
        assert_eq!(view_of(&iam, scope).await.unwrap_err(), GatewayError::AuthzDenied);
        let control = FakeIam::default().key(org_scope(ORG_A).prn()).allow("ReadUsage", scope);
        view_of(&control, scope).await.expect("the control: a team of the organization of the key");
    }
}
