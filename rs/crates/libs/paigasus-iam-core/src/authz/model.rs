// SPDX-License-Identifier: Apache-2.0

//! Authorization domain model (ADR-0013): value objects, entities, and the `AuthzError`
//! error taxonomy shared by the Cedar engine, ports, stores, caches, and use cases (later
//! M3 tasks).

use super::action::Action;
use crate::principal::PrincipalKind;
use crate::tenancy::{AgentId, OrganizationId, TenancyNodeRef};
use crate::value::PrincipalId;
use chrono::{DateTime, Utc};
use paigasus_kernel::Prn;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The synthetic Cedar entity that sits above every organization (D4): `(entity_type,
/// entity_id)`, pinned to equal [`root_prn`]'s Cedar uid by a unit test below. Still
/// injected directly into every `EntitySlice` — there is no tenancy store row for it —
/// but as of [`root_prn`] it is also expressible as an ordinary `Prn`, so callers that
/// need a `Cedar` uid without building a `Prn` first (test fixtures, mostly) can use this
/// constant interchangeably with `to_cedar_uid(&root_prn())`.
pub const ROOT_ENTITY: (&str, &str) = ("Pgs::Iam::Root", "00000000-0000-0000-0000-000000000000");

/// The canonical sentinel `Prn` for the synthetic Cedar `Root` entity (D4): a well-known
/// nil-UUID `Prn` (`resource_type = "root"`) rather than a non-`Prn` special case, so every
/// PRN-shaped surface (`AccessRequest::resource`, wire `resource_prn`, `GrantScope`) can
/// express Root uniformly through `paigasus_kernel::to_cedar_uid` — no special-casing
/// anywhere. Its Cedar uid is pinned to equal [`ROOT_ENTITY`] by a unit test below.
#[must_use]
pub fn root_prn() -> Prn {
    Prn::build("iam", "", None, "root", Uuid::nil()).expect("root sentinel prn parts are valid")
}

/// The outcome of an authorization decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Allow,
    Deny,
}

/// An authorization decision: the [`Effect`] plus the id(s) of the policy/policies that
/// determined it (Cedar diagnostics, or a synthetic marker for default-deny / evaluation
/// errors — see `authz::engine`). `Serialize`/`Deserialize` so adapters can round-trip a
/// `Decision` through an external cache payload (`adapters::authz::decision_cache`, SMA-444
/// Task 14) without a bespoke wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub effect: Effect,
    pub determining_policies: Vec<String>,
}

/// A Cedar request-context attribute value. Deliberately minimal — only the primitive
/// kinds the embedded schema's actions currently need.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextValue {
    Str(String),
    Long(i64),
    Bool(bool),
}

/// Extra attributes for an [`AccessRequest`], beyond principal/action/resource. A
/// `BTreeMap` for deterministic ordering (stable test/log output, and a stable byte
/// sequence when serialized as part of `adapters::authz::decision_cache::decision_key`'s
/// hash input).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RequestContext(pub BTreeMap<String, ContextValue>);

impl RequestContext {
    /// An empty request context (the common case — most actions carry none).
    #[must_use]
    pub fn empty() -> Self {
        Self(BTreeMap::new())
    }
}

/// A single authorization question: "can `principal` perform `action` on `resource`,
/// given `context`?"
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRequest {
    pub principal: Prn,
    pub action: Action,
    pub resource: Prn,
    pub context: RequestContext,
}

/// The kind of node a [`GrantScope`] or [`Role`] targets. `Root` is the synthetic
/// platform-wide scope (D4); `Agent` is one agent of the agent host (SMA-1073); the rest mirror
/// [`TenancyNodeRef`]'s variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Root,
    Organization,
    Team,
    Project,
    Agent,
}

/// Where a [`RoleGrant`] applies: the synthetic platform [`Root`](GrantScope::Root), a concrete
/// tenancy node, or one agent.
///
/// `Agent` is a variant of its own and not a [`TenancyNodeRef`], because IAM stores no agent
/// (SMA-1073). Only the organization in its PRN is a node of IAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantScope {
    Root,
    Node(TenancyNodeRef),
    Agent(AgentId),
}

impl GrantScope {
    /// The scope's canonical identity string: [`root_prn`]'s canonical PRN string for
    /// [`GrantScope::Root`], or the node's canonical PRN — delegates to
    /// [`TenancyNodeRef::canonical`] for [`GrantScope::Node`].
    #[must_use]
    pub fn canonical_prn(&self) -> String {
        match self {
            GrantScope::Root => root_prn().canonical(),
            GrantScope::Node(node) => node.canonical(),
            GrantScope::Agent(id) => id.canonical(),
        }
    }

    /// The scope as an authorization resource: [`root_prn`], the PRN of the node, or the PRN of the
    /// agent.
    #[must_use]
    pub fn prn(&self) -> Prn {
        match self {
            GrantScope::Root => root_prn(),
            GrantScope::Node(TenancyNodeRef::Organization(id)) => id.prn().clone(),
            GrantScope::Node(TenancyNodeRef::Team(id)) => id.prn().clone(),
            GrantScope::Node(TenancyNodeRef::Project(id)) => id.prn().clone(),
            GrantScope::Agent(id) => id.prn().clone(),
        }
    }

    /// The scope's [`NodeKind`].
    #[must_use]
    pub fn kind(&self) -> NodeKind {
        match self {
            GrantScope::Root => NodeKind::Root,
            GrantScope::Node(TenancyNodeRef::Organization(_)) => NodeKind::Organization,
            GrantScope::Node(TenancyNodeRef::Team(_)) => NodeKind::Team,
            GrantScope::Node(TenancyNodeRef::Project(_)) => NodeKind::Project,
            GrantScope::Agent(_) => NodeKind::Agent,
        }
    }
}

/// A role definition: a stable `key`, the Cedar policy template it links (`template_id`),
/// the node kinds it may be granted at, a human `description`, and whether it's a
/// system-seeded role (immutable via the policy/role CRUD API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    pub key: String,
    pub template_id: String,
    pub scope_kinds: Vec<NodeKind>,
    pub description: String,
    pub system: bool,
}

/// A materialized grant of a [`Role`] to a principal at a [`GrantScope`], linked to a
/// Cedar template-linked policy (`linked_policy_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleGrant {
    pub id: Uuid,
    pub principal: PrincipalId,
    pub role_key: String,
    pub scope: GrantScope,
    pub linked_policy_id: String,
    pub created_at: DateTime<Utc>,
}

/// The AND-ed filter of a role-grant listing (SMA-676 D2). A filter always names a principal or
/// a scope, or both: [`RoleGrantFilter::new`] refuses a filter with neither (D3), so no caller
/// can list the grants of every tenant by leaving both out. The third form,
/// [`RoleGrantFilter::at_agents_of`], names an organization and has no scope (SMA-1073).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleGrantFilter {
    principal: Option<PrincipalId>,
    scope: Option<GrantScope>,
    agent_org: Option<OrganizationId>,
    role_key: Option<String>,
    principal_kind: Option<PrincipalKind>,
}

impl RoleGrantFilter {
    /// `None` when neither `principal` nor `scope` is set (D3).
    #[must_use]
    pub fn new(principal: Option<PrincipalId>, scope: Option<GrantScope>, role_key: Option<String>, principal_kind: Option<PrincipalKind>) -> Option<Self> {
        if principal.is_none() && scope.is_none() {
            return None;
        }
        Some(Self {
            principal,
            scope,
            agent_org: None,
            role_key,
            principal_kind,
        })
    }

    /// Every grant at an agent of `org` (SMA-1073). It does not match a grant at the organization or
    /// at a node below it. A scope filter is an exact match, so this is the only way to find a grant
    /// at an agent whose id the caller does not know.
    #[must_use]
    pub fn at_agents_of(org: OrganizationId, principal: Option<PrincipalId>, role_key: Option<String>, principal_kind: Option<PrincipalKind>) -> Self {
        Self {
            principal,
            scope: None,
            agent_org: Some(org),
            role_key,
            principal_kind,
        }
    }

    #[must_use]
    pub fn principal(&self) -> Option<&PrincipalId> {
        self.principal.as_ref()
    }

    #[must_use]
    pub fn scope(&self) -> Option<&GrantScope> {
        self.scope.as_ref()
    }

    /// The organization of [`RoleGrantFilter::at_agents_of`].
    #[must_use]
    pub fn agent_org(&self) -> Option<&OrganizationId> {
        self.agent_org.as_ref()
    }

    #[must_use]
    pub fn role_key(&self) -> Option<&str> {
        self.role_key.as_deref()
    }

    #[must_use]
    pub fn principal_kind(&self) -> Option<PrincipalKind> {
        self.principal_kind
    }

    /// The principal, when it is the ONLY filter: the request shape every caller sent before
    /// SMA-676. That path keeps its old behaviour — every row, no paging (D6).
    #[must_use]
    pub fn principal_only(&self) -> Option<&PrincipalId> {
        if self.scope.is_none() && self.agent_org.is_none() && self.role_key.is_none() && self.principal_kind.is_none() {
            self.principal.as_ref()
        } else {
            None
        }
    }

    /// Whether `grant` satisfies every set filter. The scope compares canonical PRNs, which is
    /// the stored `scope_node_prn` column's exact match (D5). `grantee_kind` is the grantee's
    /// stored kind; `None` (no principal row) never matches a kind filter, as an inner join
    /// drops such a row.
    #[must_use]
    pub fn matches(&self, grant: &RoleGrant, grantee_kind: Option<PrincipalKind>) -> bool {
        self.principal.as_ref().is_none_or(|p| *p == grant.principal)
            && self.scope.as_ref().is_none_or(|s| s.canonical_prn() == grant.scope.canonical_prn())
            && self.agent_org.as_ref().is_none_or(|o| matches!(&grant.scope, GrantScope::Agent(a) if a.org_uuid() == o.uuid()))
            && self.role_key.as_deref().is_none_or(|r| r == grant.role_key)
            && self.principal_kind.is_none_or(|k| grantee_kind == Some(k))
    }
}

/// A lightweight, wire-friendly reference to a [`RoleGrant`]'s scope + role — the scope's
/// canonical identity string (a tenancy PRN, or [`root_prn`]'s canonical PRN for `Root`)
/// plus the role key, without the grant's own id/timestamps/linked-policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleGrantRef {
    pub scope_prn: String,
    pub role_key: String,
}

/// Whether a [`PolicyDocument`] is a standalone static policy or a Cedar policy template
/// (linked per-grant, see `authz::engine::link_grant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyKind {
    Static,
    Template,
}

/// An authored Cedar policy (or template), as stored/served by the policy CRUD API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDocument {
    pub policy_id: String,
    pub kind: PolicyKind,
    pub source: String,
    pub description: String,
    pub system: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The outcome of [`super::ports::PolicyStore::put_in`] (SMA-446, Slice B — Task B5): which
/// of the three paths a `put` actually took. `Inserted`/`Updated` are genuine writes — the
/// application layer enqueues an outbox event and an audit entry, then bumps `policy_gen`,
/// only for these. `AbsorbedIdempotent` is the SAME-content unique-violation race absorption
/// (`pg_policies.rs` module docs, SMA-444 Task 17 follow-up): the row this call wanted to
/// create already exists with byte-identical content (another racer's write won), so nothing
/// new was actually persisted by THIS call — the application layer must emit no event, no
/// audit entry, and run no post-commit bump for it, mirroring `RoleGrantStore::revoke_in`
/// returning `false` for an already-gone grant (a true no-op stays a true no-op).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOutcome {
    Inserted,
    Updated,
    AbsorbedIdempotent,
}

/// One entity in an [`EntitySlice`]: its Cedar uid (`(entity_type, entity_id)`), parent
/// uids (membership-hierarchy edges), and attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceEntity {
    pub uid: (String, String),
    pub parents: Vec<(String, String)>,
    pub attrs: BTreeMap<String, ContextValue>,
}

/// The minimal set of Cedar entities (principal, resource, ancestor chain, synthetic
/// `Root`) needed to decide one [`AccessRequest`]. `Serialize`/`Deserialize` so the
/// entity-slice cache (`adapters::authz::entity_cache`, SMA-444 Task 14) can round-trip a
/// slice through Redis.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EntitySlice {
    pub entities: Vec<SliceEntity>,
}

/// An audit record of a single authorization decision (logged by callers, not the engine
/// itself — see `authz::engine::PolicyEngine::decide`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthzDecisionEvent {
    pub principal_prn: String,
    pub action: String,
    pub resource_prn: String,
    pub effect: Effect,
    pub determining_policies: Vec<String>,
    pub at: DateTime<Utc>,
}

/// The authorization error taxonomy — shared by the Cedar engine, ports, stores, caches,
/// and use cases (later M3 tasks).
#[derive(Debug, thiserror::Error)]
pub enum AuthzError {
    #[error("policy failed to parse: {0}")]
    PolicyParse(String),
    #[error("policy failed schema validation: {0}")]
    SchemaValidation(String),
    #[error("template link failed: {0}")]
    TemplateLink(String),
    #[error("policy evaluation failed: {0}")]
    Evaluation(String),
    #[error("unknown role: {0}")]
    UnknownRole(String),
    #[error("invalid grant scope: {0}")]
    InvalidScope(String),
    #[error("system-owned resource is immutable: {0}")]
    SystemImmutable(String),
    /// A tenancy node an [`EntitySliceLoader`](super::ports::EntitySliceLoader) needed to
    /// slice — typically the request's resource, sometimes an ancestor — does not exist.
    /// Surfaced as its own variant, distinct from [`Self::Backend`], so `CedarAuthorizer` can
    /// tell "the resource is genuinely missing" apart from "the backend broke" and fail
    /// CLOSED as a `Deny` for the former instead of a 500 (SMA-444 review fix) — never a
    /// silent existence oracle, and never a false deny for a real outage.
    #[error("resource not found: {0}")]
    ResourceNotFound(String),
    /// A mutation lost a concurrent-create race against a DIFFERENT document for the same id
    /// (e.g. `PolicyStore::put`, SMA-444 review fix): the caller's write was NOT applied — the
    /// stored row belongs to the race's winner, not this caller.
    #[error("conflict: {0}")]
    Conflict(String),
    /// A grant insert hit `uq_role_grant_principal_role_scope`: a grant for the same
    /// (principal, role, scope) already exists (SMA-676 D9). Raised ONLY by the grant insert.
    /// `RoleService::grant` answers it with the existing grant; nothing else may see it.
    #[error("a grant for this principal, role and scope already exists")]
    DuplicateGrant,
    /// A lock was not free within the lock timeout of the transaction (SMA-1120). The transaction is
    /// aborted and changed nothing. The same call can pass later.
    #[error("a lock was not free in time")]
    LockTimeout,
    /// Boot found operator-authored policies at starter policy ids. An older release accepted
    /// each id because it did not know it as a starter id. Boot does not overwrite these rows,
    /// because the operator's policy would then silently stop governing decisions. Boot refuses
    /// to start instead. Raised ONLY by `application::bootstrap::reconcile_policies`. Holds the
    /// colliding ids, sorted.
    #[error(
        "operator-authored policies use reserved starter policy ids: {}. Boot does not overwrite them. Rename each policy: with the previous release, or with SQL, create it again under a new policy_id and delete the old row. Then start this release again",
        .0.join(", ")
    )]
    StarterPolicyIdCollision(Vec<String>),
    /// A backend (storage/transport) failure. `#[error(transparent)]` forwards `Display`
    /// (and `source()`) to the wrapped error verbatim — callers never see more than what
    /// the underlying source already exposes.
    #[error(transparent)]
    Backend(#[from] Box<dyn std::error::Error + Send + Sync>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenancy::OrganizationId;

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn role_grant_ref_round_trips_its_fields() {
        let r = RoleGrantRef {
            scope_prn: "prn:pgs:iam:::organization/00000000-0000-7000-8000-000000000001".to_string(),
            role_key: "org_admin".to_string(),
        };
        let round_tripped = RoleGrantRef {
            scope_prn: r.scope_prn.clone(),
            role_key: r.role_key.clone(),
        };
        assert_eq!(r, round_tripped);
    }

    #[test]
    fn grant_scope_canonical_prn_for_root_is_the_sentinel_prns_canonical_string() {
        assert_eq!(GrantScope::Root.canonical_prn(), root_prn().canonical());
        assert_eq!(GrantScope::Root.kind(), NodeKind::Root);
    }

    /// Pins the two Root representations together: [`root_prn`]'s Cedar uid (via
    /// `paigasus_kernel::to_cedar_uid`) must equal [`ROOT_ENTITY`] exactly, so every call
    /// site free to choose either one gets the identical Cedar entity.
    #[test]
    fn to_cedar_uid_of_root_prn_matches_root_entity_constant() {
        let uid = paigasus_kernel::to_cedar_uid(&root_prn());
        assert_eq!(uid.entity_type, ROOT_ENTITY.0);
        assert_eq!(uid.entity_id, ROOT_ENTITY.1);
    }

    #[test]
    fn grant_scope_canonical_prn_for_node_delegates_to_tenancy_node_ref() {
        let org = TenancyNodeRef::Organization(OrganizationId::from_uuid(u(1)));
        let scope = GrantScope::Node(org.clone());
        assert_eq!(scope.canonical_prn(), org.canonical());
        assert_eq!(scope.kind(), NodeKind::Organization);
    }

    #[test]
    fn request_context_empty_has_no_entries() {
        assert!(RequestContext::empty().0.is_empty());
    }

    #[test]
    fn authz_error_display_is_non_empty_for_every_string_variant() {
        let variants = [
            AuthzError::PolicyParse("x".to_string()),
            AuthzError::SchemaValidation("x".to_string()),
            AuthzError::TemplateLink("x".to_string()),
            AuthzError::Evaluation("x".to_string()),
            AuthzError::UnknownRole("x".to_string()),
            AuthzError::InvalidScope("x".to_string()),
            AuthzError::SystemImmutable("x".to_string()),
            AuthzError::ResourceNotFound("x".to_string()),
            AuthzError::Conflict("x".to_string()),
        ];
        for v in &variants {
            assert!(!v.to_string().is_empty(), "{v:?}");
        }
    }

    #[test]
    fn authz_error_backend_display_is_exactly_the_wrapped_source_no_more_no_less() {
        let source: Box<dyn std::error::Error + Send + Sync> = "boom".into();
        let err = AuthzError::Backend(source);
        assert_eq!(err.to_string(), "boom");
    }

    fn pid(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", u(n)).unwrap())
    }

    fn org_scope(n: u128) -> GrantScope {
        GrantScope::Node(TenancyNodeRef::Organization(OrganizationId::from_uuid(u(n))))
    }

    fn a_grant(principal: u128, role: &str, scope: GrantScope) -> RoleGrant {
        RoleGrant {
            id: u(9),
            principal: pid(principal),
            role_key: role.to_string(),
            scope,
            linked_policy_id: "grant:9".to_string(),
            created_at: Utc::now(),
        }
    }

    /// SMA-676 D3: a filter needs a principal or a scope. A role key alone is not enough, so
    /// no caller can list every grant of one role across all tenants.
    #[test]
    fn role_grant_filter_needs_a_principal_or_a_scope() {
        assert_eq!(RoleGrantFilter::new(None, None, None, None), None);
        assert_eq!(RoleGrantFilter::new(None, None, Some("gateway_user".to_string()), Some(PrincipalKind::User)), None);
        assert!(RoleGrantFilter::new(Some(pid(1)), None, None, None).is_some());
        assert!(RoleGrantFilter::new(None, Some(GrantScope::Root), None, None).is_some());
    }

    /// SMA-676 D6: only the request shape of the pre-SMA-676 callers is "principal-only".
    #[test]
    fn principal_only_is_the_bare_principal_filter() {
        let bare = RoleGrantFilter::new(Some(pid(1)), None, None, None).unwrap();
        assert_eq!(bare.principal_only(), Some(&pid(1)));
        let with_role = RoleGrantFilter::new(Some(pid(1)), None, Some("gateway_user".to_string()), None).unwrap();
        assert_eq!(with_role.principal_only(), None);
        let with_kind = RoleGrantFilter::new(Some(pid(1)), None, None, Some(PrincipalKind::User)).unwrap();
        assert_eq!(with_kind.principal_only(), None);
        let with_scope = RoleGrantFilter::new(Some(pid(1)), Some(org_scope(5)), None, None).unwrap();
        assert_eq!(with_scope.principal_only(), None);
    }

    /// SMA-676 D2, D5: every set filter is AND-ed; the scope is an EXACT match on the canonical
    /// scope PRN (a team grant does not match its org); a kind filter needs a known kind.
    #[test]
    fn matches_ands_every_set_filter_with_an_exact_scope() {
        let g = a_grant(1, "gateway_user", org_scope(5));
        let f = RoleGrantFilter::new(None, Some(org_scope(5)), Some("gateway_user".to_string()), Some(PrincipalKind::User)).unwrap();
        assert!(f.matches(&g, Some(PrincipalKind::User)));
        assert!(!f.matches(&g, Some(PrincipalKind::ServiceAccount)));
        assert!(!f.matches(&g, None), "a grantee with no known kind never matches a kind filter");
        assert!(!f.matches(&a_grant(1, "org_admin", org_scope(5)), Some(PrincipalKind::User)));
        assert!(!f.matches(&a_grant(1, "gateway_user", org_scope(6)), Some(PrincipalKind::User)));
        let team = GrantScope::Node(TenancyNodeRef::Team(crate::tenancy::TeamId::from_parts(u(5), u(50))));
        assert!(!f.matches(&a_grant(1, "gateway_user", team), Some(PrincipalKind::User)), "D5: no descendant match");
        let by_principal = RoleGrantFilter::new(Some(pid(1)), None, None, None).unwrap();
        assert!(by_principal.matches(&g, None));
        assert!(!by_principal.matches(&a_grant(2, "gateway_user", org_scope(5)), None));
    }

    /// SMA-1073: the organization filter matches the grants at the agents of that organization only,
    /// and it is never the "principal only" request.
    #[test]
    fn at_agents_of_matches_only_the_agents_of_the_organization() {
        let org = |n| crate::tenancy::OrganizationId::from_uuid(u(n));
        let at_agent = |n| a_grant(1, "agent_user", GrantScope::Agent(AgentId::from_parts(u(n), u(50))));
        let f = RoleGrantFilter::at_agents_of(org(5), None, None, None);
        assert!(f.matches(&at_agent(5), None));
        assert!(!f.matches(&at_agent(6), None));
        assert!(!f.matches(&a_grant(1, "agent_user", org_scope(5)), None));
        assert!(!f.matches(&a_grant(1, "platform_admin", GrantScope::Root), None));
        let of_other = RoleGrantFilter::at_agents_of(org(5), Some(pid(2)), None, None);
        assert!(!of_other.matches(&at_agent(5), None));
        assert_eq!(of_other.principal_only(), None);
        assert_eq!(of_other.agent_org(), Some(&org(5)));
    }

    #[test]
    fn duplicate_grant_has_a_static_message() {
        assert_eq!(AuthzError::DuplicateGrant.to_string(), "a grant for this principal, role and scope already exists");
        let collision = AuthzError::StarterPolicyIdCollision(vec!["agent_event_writer".to_string(), "tool_policy_reader".to_string()]).to_string();
        assert!(collision.contains("reserved starter policy ids: agent_event_writer, tool_policy_reader."), "{collision}");
        assert!(collision.contains("Rename each policy"), "{collision}");
    }
}
