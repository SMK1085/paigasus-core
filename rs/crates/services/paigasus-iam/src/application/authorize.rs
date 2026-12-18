// SPDX-License-Identifier: Apache-2.0

//! `Authorize`: the application-layer wrapper around the `Authorizer` port (ADR-0013) that
//! every authz-aware use case (`RoleService`, `PolicyService`, and the `IsAuthorized` query
//! handlers) calls through, rather than reaching for the shared `Arc<dyn Authorizer>`
//! directly. `check` is the enforcement entry point: it collapses a `Decision` into a
//! `Result`, mapping `Effect::Deny` onto the wire-stable `TenancyError::Forbidden` (SMA-444
//! task-16 brief: the 403 body never carries the denying policy id) while a genuine
//! evaluation/backend failure from the authorizer itself surfaces as `TenancyError::Internal`
//! via `From<AuthzError>` — a deny and an error are never conflated. `decide` is a thin
//! passthrough for callers that need the raw `Decision` (including `determining_policies`)
//! rather than a collapsed allow/deny `Result`. `decide_gated` layers the `IsAuthorized`
//! self/admin exposure rule on top of `decide` — see its own doc for the rule itself; both
//! `adapters::http::authz::is_authorized` and `adapters::grpc::authz::AuthzGrpc::is_authorized`
//! (SMA-444 Task 18/19) call it exclusively, so the two transports can never diverge.

use crate::application::agent_egress;
use crate::application::error::TenancyError;
use chrono::Utc;
use paigasus_iam_core::authz::model::AuthzDecisionEvent;
use paigasus_iam_core::{AccessRequest, Action, AuditSink, Authorizer, AuthzError, Decision, Effect, RequestContext};
use paigasus_kernel::Prn;
use std::sync::Arc;

/// Wraps the shared `Arc<dyn Authorizer>` (the same handle `AppState.authz` holds) behind the
/// two operations application services need: enforce (`check`) and inspect (`decide`).
/// `Clone` is cheap (an `Arc` clone) — every service that embeds an `Authorize` derives
/// `Clone` too, mirroring `MembershipService`/`OrganizationService`'s posture.
#[derive(Clone)]
pub struct Authorize {
    authorizer: Arc<dyn Authorizer>,
    /// Where `check` records an agent-egress refusal (SMA-954 §6.9). `None` records nothing.
    egress_audit: Option<Arc<dyn AuditSink>>,
}

impl Authorize {
    #[must_use]
    pub fn new(authorizer: Arc<dyn Authorizer>) -> Self {
        Self { authorizer, egress_audit: None }
    }

    /// Records every agent-egress refusal of [`Authorize::check`] in `sink` (SMA-954 §6.9).
    /// The composition root passes the sink that the Cedar authorizer records its decisions in,
    /// so the refusal is audited like any other deny.
    #[must_use]
    pub fn with_egress_audit(self, sink: Arc<dyn AuditSink>) -> Self {
        Self { egress_audit: Some(sink), ..self }
    }

    /// Builds an `AccessRequest` with an empty `RequestContext` (no Task 17 use case needs
    /// context attributes) and enforces it: `Effect::Allow` -> `Ok(())`, `Effect::Deny` ->
    /// `TenancyError::Forbidden`. An `AuthzError` from the authorizer itself (evaluation or
    /// backend failure, not a denial) propagates via `?`/`From<AuthzError>` as
    /// `TenancyError::Internal` — never as `Forbidden`, so callers can't mistake "the policy
    /// engine broke" for "the policy engine said no."
    ///
    /// SMA-954 §6.9: this is the one site that refuses a request with the agent marker. When
    /// [`agent_egress::is_marked`] is `true` and `action` is in
    /// `Action::REFUSED_FOR_AGENT_EGRESS`, `check` records a deny with the reason
    /// `agent_egress` and returns `TenancyError::Forbidden` before the authorizer is asked.
    pub async fn check(&self, actor: &Prn, action: Action, resource: &Prn) -> Result<(), TenancyError> {
        if agent_egress::is_marked() && action.refused_for_agent_egress() {
            if let Some(sink) = &self.egress_audit {
                let event = AuthzDecisionEvent {
                    principal_prn: actor.canonical(),
                    action: action.as_wire().to_owned(),
                    resource_prn: resource.canonical(),
                    effect: Effect::Deny,
                    determining_policies: vec!["agent_egress".to_owned()],
                    at: Utc::now(),
                };
                sink.record(&event).await;
            }
            return Err(TenancyError::Forbidden);
        }
        let req = AccessRequest {
            principal: actor.clone(),
            action,
            resource: resource.clone(),
            context: RequestContext::empty(),
        };
        let decision = self.authorizer.is_authorized(&req).await?;
        match decision.effect {
            Effect::Allow => Ok(()),
            Effect::Deny => Err(TenancyError::Forbidden),
        }
    }

    /// Passthrough for callers that need the raw `Decision`, not collapsed into a
    /// `Result<(), _>`. `decide_gated` is what the `IsAuthorized` query handlers actually
    /// call; this stays public for `decide_gated`'s own self-query path and for tests.
    ///
    /// Does not read the agent-egress flag; a policy write must authorize through `check`.
    pub async fn decide(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.authorizer.is_authorized(req).await
    }

    /// Like [`Authorize::decide`], but the adapter writes no audit event (SMA-802). The
    /// `AuthorizeAudited` handler records the decision itself.
    ///
    /// Does not read the agent-egress flag; a policy write must authorize through `check`.
    pub async fn decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.authorizer.decide_unaudited(req).await
    }

    /// Like [`Authorize::decide_unaudited`], and the decision cache is neither read nor written.
    /// For a filter that only shapes an answer (the MCP server list of the compiled-policy
    /// fetch), so that it cannot hide the audit event of a later enforced call.
    ///
    /// Does not read the agent-egress flag; a policy write must authorize through `check`.
    pub async fn decide_uncached_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.authorizer.decide_uncached_unaudited(req).await
    }

    /// The `IsAuthorized` self/admin exposure rule (spec §9.2, SMA-444 Task 18/19), shared by
    /// every transport so they can never diverge: `actor` may always ask about themselves
    /// (`req.principal == actor`) and gets back the raw `Decision`. Asking about a DIFFERENT
    /// principal requires `actor` to already hold `Action::ListRoleGrants` AT `req.resource`
    /// — i.e. to already administer roles there. If that check denies,
    /// `TenancyError::Forbidden` propagates BEFORE `req` is ever decided for the probed
    /// principal — a caller who wasn't permitted to ask the question never sees a `Decision`
    /// (whose `determining_policies` can carry `grant:<uuid>` ids) or even the `allowed` bit.
    /// `adapters::http::authz::is_authorized` and `adapters::grpc::authz::AuthzGrpc::
    /// is_authorized` both call ONLY this (never `decide` directly) to decide a wire
    /// `IsAuthorized` request.
    ///
    /// Does not read the agent-egress flag; a policy write must authorize through `check`.
    pub async fn decide_gated(&self, actor: &Prn, req: &AccessRequest) -> Result<Decision, TenancyError> {
        if req.principal.canonical() != actor.canonical() {
            self.check(actor, Action::ListRoleGrants, &req.resource).await?;
        }
        Ok(self.decide(req).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::agent_egress;
    use crate::application::fakes::FakeAuthorizer;
    use paigasus_iam_core::authz::model::root_prn;
    use uuid::Uuid;

    fn principal(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap()
    }

    /// Records every audit event, for the agent-egress refusal tests.
    #[derive(Default)]
    struct RecordingSink(std::sync::Mutex<Vec<AuthzDecisionEvent>>);

    #[async_trait::async_trait]
    impl AuditSink for RecordingSink {
        async fn record(&self, ev: &AuthzDecisionEvent) {
            self.0.lock().unwrap().push(ev.clone());
        }
    }

    /// An authorizer that allows every action at the root, a recording sink, and the check.
    fn allow_all_with_sink() -> (Authorize, Arc<RecordingSink>) {
        let fake = FakeAuthorizer::default();
        for a in Action::ALL {
            fake.allow(*a, &root_prn());
        }
        let sink = Arc::new(RecordingSink::default());
        let authorize = Authorize::new(Arc::new(fake)).with_egress_audit(sink.clone() as Arc<dyn AuditSink>);
        (authorize, sink)
    }

    /// SMA-954 §6.9: a marked request is refused for every listed action before the authorizer
    /// is asked, and each refusal is audited as a deny with the reason `agent_egress`.
    #[tokio::test]
    async fn a_marked_check_refuses_every_listed_action_and_audits_it() {
        let (authorize, sink) = allow_all_with_sink();
        let actor = principal(1);
        let resource = root_prn();
        agent_egress::scope(true, async {
            for a in Action::REFUSED_FOR_AGENT_EGRESS {
                assert_eq!(authorize.check(&actor, *a, &resource).await.unwrap_err(), TenancyError::Forbidden, "{a:?}");
            }
            assert!(authorize.check(&actor, Action::ReadToolPolicies, &resource).await.is_ok());
        })
        .await;
        let events = sink.0.lock().unwrap().clone();
        assert_eq!(events.len(), Action::REFUSED_FOR_AGENT_EGRESS.len());
        for (ev, a) in events.iter().zip(Action::REFUSED_FOR_AGENT_EGRESS) {
            assert_eq!(ev.action, a.as_wire());
            assert_eq!(ev.principal_prn, actor.canonical());
            assert_eq!(ev.resource_prn, resource.canonical());
            assert_eq!(ev.effect, Effect::Deny);
            assert_eq!(ev.determining_policies, vec!["agent_egress".to_owned()]);
        }
    }

    #[tokio::test]
    async fn an_unmarked_check_is_unchanged() {
        let (authorize, sink) = allow_all_with_sink();
        let actor = principal(1);
        let resource = root_prn();
        agent_egress::scope(false, async {
            for a in Action::REFUSED_FOR_AGENT_EGRESS {
                assert!(authorize.check(&actor, *a, &resource).await.is_ok(), "{a:?}");
            }
        })
        .await;
        assert!(sink.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn check_allow_is_ok() {
        let fake = FakeAuthorizer::default();
        let resource = root_prn();
        fake.allow(Action::ListOrganizations, &resource);
        let authorize = Authorize::new(Arc::new(fake));

        assert!(authorize.check(&principal(1), Action::ListOrganizations, &resource).await.is_ok());
    }

    #[tokio::test]
    async fn check_deny_maps_to_forbidden_not_an_error() {
        let authorize = Authorize::new(Arc::new(FakeAuthorizer::default()));
        let resource = root_prn();

        assert_eq!(authorize.check(&principal(1), Action::ListOrganizations, &resource).await.unwrap_err(), TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn decide_passes_through_the_raw_decision() {
        let fake = FakeAuthorizer::default();
        let resource = root_prn();
        fake.allow(Action::PutPolicy, &resource);
        let authorize = Authorize::new(Arc::new(fake));

        let req = AccessRequest {
            principal: principal(1),
            action: Action::PutPolicy,
            resource,
            context: RequestContext::empty(),
        };
        let decision = authorize.decide(&req).await.unwrap();
        assert_eq!(decision.effect, Effect::Allow);
    }

    #[tokio::test]
    async fn decide_gated_self_query_never_consults_the_authorizer_for_the_gate() {
        // Self is always visible — the default-deny fake never grants `ListRoleGrants`, so a
        // gate check here would fail; the raw (denied) `Decision` for the query itself is
        // still returned, not an error.
        let authorize = Authorize::new(Arc::new(FakeAuthorizer::default()));
        let actor = principal(1);
        let req = AccessRequest {
            principal: actor.clone(),
            action: Action::ListOrganizations,
            resource: root_prn(),
            context: RequestContext::empty(),
        };

        let decision = authorize.decide_gated(&actor, &req).await.unwrap();
        assert_eq!(decision.effect, Effect::Deny);
    }

    #[tokio::test]
    async fn decide_gated_non_self_denies_without_list_role_grants_at_the_resource() {
        let authorize = Authorize::new(Arc::new(FakeAuthorizer::default()));
        let actor = principal(1);
        let other = principal(2);
        let req = AccessRequest {
            principal: other,
            action: Action::ListOrganizations,
            resource: root_prn(),
            context: RequestContext::empty(),
        };

        assert_eq!(authorize.decide_gated(&actor, &req).await.unwrap_err(), TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn decide_gated_non_self_succeeds_once_the_actor_holds_list_role_grants() {
        let fake = FakeAuthorizer::default();
        let resource = root_prn();
        fake.allow(Action::ListRoleGrants, &resource);
        fake.allow(Action::ListOrganizations, &resource);
        let authorize = Authorize::new(Arc::new(fake));
        let actor = principal(1);
        let other = principal(2);
        let req = AccessRequest {
            principal: other,
            action: Action::ListOrganizations,
            resource,
            context: RequestContext::empty(),
        };

        let decision = authorize.decide_gated(&actor, &req).await.unwrap();
        assert_eq!(decision.effect, Effect::Allow);
    }
}
