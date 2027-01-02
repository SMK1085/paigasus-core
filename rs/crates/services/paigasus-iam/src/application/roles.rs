// SPDX-License-Identifier: Apache-2.0

//! `RoleService`: grant/revoke/list role-grant management use cases (SMA-444 Task 17,
//! ADR-0013). `grant` enforces the anti-escalation invariant — only an actor who may already
//! `GrantRole` AT the target scope itself (Root, or a tenancy node) may grant a role there,
//! so a principal can never bootstrap authority it doesn't already hold. `list`'s exposure
//! rule (SMA-676 D4, widening SMA-444's "M3" rule): self is always visible; a request with a
//! scope needs `ListRoleGrants` AT that scope node; anyone else's grants with no scope need
//! `ListRoleGrants` at Root — see [`RoleService::list`]'s doc.
//!
//! **SMA-444 cross-tenant-escalation fix (defense-in-depth):** `parse_grant_scope` builds a
//! `TenancyNodeRef` straight from the caller's raw `scope_prn` string, whose org slot
//! `TenancyNodeRef::from_prn` only checks is PRESENT, never that it's CORRECT
//! (`tenancy::check`) — a team/project scope can name a real node's uuid paired with an
//! arbitrary org uuid. The root-cause fix lives in `PgEntitySliceLoader` (the `Team` branch
//! now parents on the node's REAL stored org, never the caller's PRN), which alone closes the
//! escalation for every decision path. `grant` additionally calls [`RoleService::resolve_scope`]
//! before persisting: it re-resolves the scope node against the DB and rejects a caller PRN
//! that doesn't byte-match the node's real canonical PRN — mirroring the forged-org-slot
//! defense `PgMembershipRepository::attach`/`InMemoryMemberships::attach` already apply to a
//! membership's `node_prn` (`RepositoryError::PrnMismatch`). Without this, a grant made by an
//! actor who legitimately holds authority over the node's REAL parent could still persist a
//! `RoleGrant` whose `scope.canonical_prn()` misrepresents that parent — a data-integrity gap
//! this closes, on top of (not instead of) the entity-slice loader's own fix.
//!
//! **SMA-446 Slice B — the Unit-of-Work reference pattern (Task B4, copied verbatim by
//! B5–B7):** once `grant`/`revoke`'s existing authorize/resolve checks pass, the mutation, its
//! [`DomainEvent`], and its [`AuditEntry`] all share ONE freshly-minted `correlation_id` and
//! commit together on ONE [`UnitOfWork`]-scoped transaction (`grants.grant_in`/`revoke_in`,
//! `outbox.enqueue`, `audit.record`, then `tx.commit()`) — so a mid-txn failure leaves NONE of
//! the three behind, never a partial write. Only once that commit succeeds does the service
//! run its one post-commit side effect: an AWAITED `gen_bumper.bump()` (best-effort/swallowed
//! by the [`PolicyGenBumper`] impl itself) — awaited so the bump is guaranteed to have
//! happened by the time `grant`/`revoke` returns (preserves AC1: the very next `is_authorized`
//! call sees the change), and never run before the commit, so a rolled-back mutation can never
//! bump the generation counter for a change that was never actually persisted. `revoke` of an
//! already-gone grant (`revoke_in` returns `false` — an idempotent race, not an error) emits
//! NOTHING: no event, no audit entry, no bump — a no-op stays a true no-op. The application
//! layer never imports `crate::adapters::authz::Generations` directly; it depends only on the
//! [`PolicyGenBumper`] port (ADR-0005).
//!
//! **SMA-932 — the last admin of a node stays.** `revoke` refuses to remove the last active
//! holder of an admin role at its node (`LastAdmin`). The check is the [`LastAdminGuard`] port.
//! It runs on the transaction of the delete, so two concurrent revokes cannot together remove
//! the last admin. Nobody bypasses it, also not a platform admin: grant the role to another
//! principal first.

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::memberships::parse_principal_prn;
use crate::application::pagination::Page;
use crate::application::principal_kind::PrincipalKindFilter;
use chrono::{DateTime, Utc};
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::authz::roles as authz_roles;
use paigasus_iam_core::{
    Action, AgentId, AuditEntry, AuditLog, AuditOutcome, Clock, DomainEvent, EventType, GrantScope, IdGenerator, LastAdminGuard, OrganizationId, OrganizationRepository, Outbox, PolicyGenBumper,
    PrincipalId, PrincipalRepository, ProjectRepository, RoleGrant, RoleGrantFilter, RoleGrantQuery, RoleGrantStore, TeamRepository, TenancyNodeRef, UnitOfWork,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// The system role of the agent host decision path. Only a platform admin grants it (SMA-793 sweep).
const AGENT_HOST_ROLE_KEY: &str = "agent_host";

/// Parses the PRN of the organization whose agent grants a caller lists (SMA-1073). A team, a project,
/// an agent and Root are `InvalidPrn`.
fn parse_agent_org(raw: &str) -> Result<OrganizationId, TenancyError> {
    let prn = Prn::parse(raw).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
    Ok(OrganizationId::from_prn(prn)?)
}

/// Parses a raw grant-scope PRN string into a [`GrantScope`]: the synthetic Root sentinel's
/// own canonical PRN maps to `GrantScope::Root`; a PRN of the type `agent` of the service
/// `agents` becomes `GrantScope::Agent` (SMA-1073); anything else must parse as a tenancy-node
/// PRN (`TenancyNodeRef::from_prn`, whose `DomainError` auto-converts to `TenancyError::
/// InvalidPrn`) and becomes `GrantScope::Node`.
fn parse_grant_scope(raw: &str) -> Result<GrantScope, TenancyError> {
    if raw == root_prn().canonical() {
        return Ok(GrantScope::Root);
    }
    let prn = Prn::parse(raw).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
    if AgentId::is_agent_prn(&prn) {
        return Ok(GrantScope::Agent(AgentId::from_prn(prn)?));
    }
    Ok(GrantScope::Node(TenancyNodeRef::from_prn(prn)?))
}

/// The `Prn` a [`GrantScope`] represents as an authorization *resource* — `root_prn()` for
/// `Root`, or the own PRN of the tenancy node or the agent. This is what `grant`/`revoke` authorize the actor
/// against: the scope node itself, not the grant's target principal (the anti-escalation
/// invariant — see module docs).
fn scope_resource_prn(scope: &GrantScope) -> Prn {
    scope.prn()
}

/// May `actor` confer `role_key` at `scope`? The ONE copy of the grant rule (SMA-793 sweep).
/// `RoleService::grant` calls it, and so does step 3 of
/// [`KeyIssueGuard::check`](crate::application::key_issue_guard::KeyIssueGuard::check) for each
/// grant of the service account: a key (or an inbox bind) wields every grant of the account, so
/// it needs the same right as a direct grant of each one (D15).
///
/// 1. `actor` must hold `Action::GrantRole` AT the scope (the anti-escalation check).
/// 2. For `agent_host`, `actor` must also be a platform admin. An org admin holds `GrantRole` at
///    its org, and would otherwise confer the screen route on its own service account. The mark
///    of a platform admin is `GrantRole` AT Root: "may grant roles at platform scope". In the
///    starter policy set only `platform_admin` holds it. Every other role is granted below Root,
///    and Cedar's `resource in ?resource` never puts Root under a lower scope. The other Root
///    roles are `tool_policy_reader`, `model_credential_resealer`, `agent_gateway`,
///    `agent_credential_resealer` and `usage_export_resealer`, and none holds `GrantRole`. `agent_gateway` holds
///    `ReadAgentRoutes` and `ReportAgentObservations`. `tool_policy_reader` holds
///    `ReadCompiledToolPolicies`, `ReadMcpServers`, `ReadModelRoutes` and
///    `ReadUsageExportRoutes`.
///    `model_credential_resealer` holds only `ResealModelCredentials`.
///    `agent_credential_resealer` holds only `ResealAgentCredentials`. `usage_export_resealer` holds
///    only `ResealUsageExportTargets`. A custom Cedar policy needs
///    `PutPolicy`, which is Root-only.
///
/// A denial is `Forbidden`.
pub(crate) async fn authorize_grant_of(authorize: &Authorize, actor: &Prn, role_key: &str, scope: &GrantScope) -> Result<(), TenancyError> {
    for (action, resource) in grant_rights(role_key, scope) {
        authorize.check(actor, action, &resource).await?;
    }
    Ok(())
}

/// The rights that [`authorize_grant_of`] checks, in order, as `(action, resource)` pairs. The
/// first login that applies an invite decides on the same pairs for the inviter (SMA-930 § 8.2).
pub(crate) fn grant_rights(role_key: &str, scope: &GrantScope) -> Vec<(Action, Prn)> {
    let mut rights = vec![(Action::GrantRole, scope_resource_prn(scope))];
    if role_key == AGENT_HOST_ROLE_KEY {
        rights.push((Action::GrantRole, root_prn()));
    }
    rights
}

/// The outbox event and the audit entry of one grant by `actor`. The first login that applies an
/// invite writes the same two records (SMA-930).
pub(crate) fn grant_records(ids: &dyn IdGenerator, grant: &RoleGrant, actor: &Prn, corr: Uuid) -> (DomainEvent, AuditEntry) {
    let event = DomainEvent {
        id: ids.new_event_id(),
        event_type: EventType::RoleGranted,
        schema_version: 1,
        aggregate_prn: grant.principal.canonical(),
        actor_prn: Some(actor.canonical()),
        occurred_at: grant.created_at,
        payload: serde_json::json!({"grant_id": grant.id, "role_key": grant.role_key, "scope": grant.scope.canonical_prn()}),
        correlation_id: Some(corr),
    };
    let entry = AuditEntry {
        id: ids.new_audit_id(),
        occurred_at: grant.created_at,
        actor_prn: Some(actor.canonical()),
        action: "GrantRole".into(),
        resource_prn: Some(scope_resource_prn(&grant.scope).canonical()),
        outcome: AuditOutcome::Committed,
        determining_policies: vec![],
        detail: serde_json::json!({"role_key": grant.role_key, "scope": grant.scope.canonical_prn()}),
        correlation_id: Some(corr),
    };
    (event, entry)
}

/// The outbox event and the audit entry of one revoke by `actor`. The end of an organization
/// membership writes the same two records for each agent grant that it deletes (SMA-1073). Then
/// `cascade_of` is the id of the membership, and only the audit detail has it (SMA-606 D9: no
/// provenance in the event).
pub(crate) fn revoke_records(ids: &dyn IdGenerator, grant: &RoleGrant, actor: &Prn, now: DateTime<Utc>, corr: Uuid, cascade_of: Option<Uuid>) -> (DomainEvent, AuditEntry) {
    let event = DomainEvent {
        id: ids.new_event_id(),
        event_type: EventType::RoleRevoked,
        schema_version: 1,
        aggregate_prn: grant.principal.canonical(),
        actor_prn: Some(actor.canonical()),
        occurred_at: now,
        payload: serde_json::json!({"grant_id": grant.id, "role_key": grant.role_key, "scope": grant.scope.canonical_prn()}),
        correlation_id: Some(corr),
    };
    let mut detail = serde_json::json!({"role_key": grant.role_key, "scope": grant.scope.canonical_prn()});
    if let Some(id) = cascade_of {
        detail["cascade_of"] = serde_json::json!(id);
    }
    let entry = AuditEntry {
        id: ids.new_audit_id(),
        occurred_at: now,
        actor_prn: Some(actor.canonical()),
        action: "RevokeRole".into(),
        resource_prn: Some(scope_resource_prn(&grant.scope).canonical()),
        outcome: AuditOutcome::Committed,
        determining_policies: vec![],
        detail,
        correlation_id: Some(corr),
    };
    (event, entry)
}

/// A raw wire string, or `None` when the caller left it out or sent only whitespace. A proto3
/// string field is `""` when absent, so blank and absent are one case on both transports.
fn non_blank(raw: Option<String>) -> Option<String> {
    raw.filter(|s| !s.trim().is_empty())
}

/// The raw input of [`RoleService::list`]. Both adapters only move fields in (D10): the
/// service owns D3, D4, D6 and D7. `limit`/`offset` stay raw because only the query path
/// validates them (D6) — a `Page` built by the adapter would refuse `limit = 500` on the
/// principal-only path, which must keep ignoring it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListRoleGrantsInput {
    pub principal_prn: Option<String>,
    pub scope_prn: Option<String>,
    /// The PRN of an organization: every grant at an agent of it (SMA-1073).
    pub agent_org_prn: Option<String>,
    pub role_key: Option<String>,
    pub principal_kind: PrincipalKindFilter,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Role-grant lifecycle use cases. `grants` is `Arc<dyn RoleGrantStore>` (not generic-DI) —
/// it's the same shared handle `AppState` composes into `PolicySnapshot`, so a later task's
/// wiring clones one `Arc` rather than standing up a second store instance. `orgs`/`teams`/
/// `projects` are likewise `Arc<dyn ...>` trait objects (SMA-444 cross-tenant-escalation fix,
/// module docs) — [`RoleService::resolve_scope`]'s own DB-lookup defense, independent of
/// `grants`. `principals` is [`RoleService::resolve_principal`]'s own lookup of the grant's
/// target principal (SMA-649). `uow`/`outbox`/`audit`/`gen_bumper` are SMA-446 Slice B's
/// Unit-of-Work reference pattern (module docs): `grant`/`revoke` drive the mutation + its
/// outbox event + its audit entry through `uow` atomically, then run `gen_bumper`'s awaited,
/// best-effort post-commit bump. `ids`/`clock` stay generic-DI, mirroring `MembershipService`. `query` is the
/// SMA-676 read port (`RoleGrantQuery`): the list query path and `grant`'s idempotency
/// pre-check read through it. `last_admin` is the SMA-932 guard that `revoke` asks on its own
/// transaction.
#[derive(Clone)]
pub struct RoleService<I, C> {
    grants: Arc<dyn RoleGrantStore>,
    query: Arc<dyn RoleGrantQuery>,
    orgs: Arc<dyn OrganizationRepository>,
    teams: Arc<dyn TeamRepository>,
    projects: Arc<dyn ProjectRepository>,
    principals: Arc<dyn PrincipalRepository>,
    authorize: Authorize,
    uow: Arc<dyn UnitOfWork>,
    outbox: Arc<dyn Outbox>,
    audit: Arc<dyn AuditLog>,
    gen_bumper: Arc<dyn PolicyGenBumper>,
    last_admin: Arc<dyn LastAdminGuard>,
    agent_grants_enabled: bool,
    ids: I,
    clock: C,
}

/// Named-field constructor params for [`RoleService::new`] (SMA-446 Slice B Task B4) — the
/// DI-params idiom sibling services (B5–B7) should copy verbatim rather than growing another
/// long positional-argument constructor: one field per dependency, built with struct syntax at
/// the call site so each argument is self-labeling and reordering/inserting a field can't
/// silently swap two same-typed dependencies past the compiler.
pub struct RoleServiceDeps<I, C> {
    pub grants: Arc<dyn RoleGrantStore>,
    pub query: Arc<dyn RoleGrantQuery>,
    pub orgs: Arc<dyn OrganizationRepository>,
    pub teams: Arc<dyn TeamRepository>,
    pub projects: Arc<dyn ProjectRepository>,
    pub principals: Arc<dyn PrincipalRepository>,
    pub authorize: Authorize,
    pub uow: Arc<dyn UnitOfWork>,
    pub outbox: Arc<dyn Outbox>,
    pub audit: Arc<dyn AuditLog>,
    pub gen_bumper: Arc<dyn PolicyGenBumper>,
    pub last_admin: Arc<dyn LastAdminGuard>,
    /// `authz.agent_grants_enabled` (SMA-1073). Only [`RoleService::grant`] reads it.
    pub agent_grants_enabled: bool,
    pub ids: I,
    pub clock: C,
}

impl<I, C> RoleService<I, C>
where
    I: IdGenerator,
    C: Clock,
{
    pub fn new(deps: RoleServiceDeps<I, C>) -> Self {
        Self {
            grants: deps.grants,
            query: deps.query,
            orgs: deps.orgs,
            teams: deps.teams,
            projects: deps.projects,
            principals: deps.principals,
            authorize: deps.authorize,
            uow: deps.uow,
            outbox: deps.outbox,
            audit: deps.audit,
            gen_bumper: deps.gen_bumper,
            last_admin: deps.last_admin,
            agent_grants_enabled: deps.agent_grants_enabled,
            ids: deps.ids,
            clock: deps.clock,
        }
    }

    /// Resolves `scope`'s tenancy node against the DB and confirms the caller-supplied PRN
    /// byte-matches its REAL, stored canonical PRN — `GrantScope::Root` has no forgeable slot
    /// and is a no-op. `NotFound` if the node doesn't exist; `PrnMismatch` if it does but the
    /// caller's org slot doesn't match the stored one (module docs).
    async fn resolve_scope(&self, scope: &GrantScope) -> Result<(), TenancyError> {
        let (claimed, stored) = match scope {
            GrantScope::Root => return Ok(()),
            GrantScope::Node(TenancyNodeRef::Organization(id)) => {
                let view = self.orgs.find(id.uuid()).await?.ok_or(TenancyError::NotFound)?;
                (id.canonical(), view.node.id.canonical())
            }
            GrantScope::Node(TenancyNodeRef::Team(id)) => {
                let view = self.teams.find(id.uuid()).await?.ok_or(TenancyError::NotFound)?;
                (id.canonical(), view.node.id.canonical())
            }
            GrantScope::Node(TenancyNodeRef::Project(id)) => {
                let view = self.projects.find(id.uuid()).await?.ok_or(TenancyError::NotFound)?;
                (id.canonical(), view.node.id.canonical())
            }
            // IAM stores no agent, so it checks only the organization (SMA-1073). It cannot refuse a
            // grant at an agent that does not exist. Such a grant permits only that one id.
            GrantScope::Agent(id) => {
                let org = OrganizationId::from_uuid(id.org_uuid());
                let view = self.orgs.find(org.uuid()).await?.ok_or(TenancyError::NotFound)?;
                (org.canonical(), view.node.id.canonical())
            }
        };
        if claimed != stored {
            return Err(TenancyError::PrnMismatch);
        }
        Ok(())
    }

    /// SMA-649 §4.7: the principal twin of [`RoleService::resolve_scope`]. Loads the grant's
    /// target principal by uuid and confirms that the caller-supplied PRN is the STORED one.
    /// `list` calls it too, for a principal filter (§4.8). `NotFound` if no principal has that uuid; `PrnMismatch` if the stored PRN differs from
    /// the canonical form of the supplied PRN (a forged region or organization slot). Without
    /// this, `grant` wrote the caller's forged PRN into the event's `aggregate_prn` and into the
    /// response (the SMA-606 D2 hazard). No log line, the same as `resolve_scope` (spec Q2).
    async fn resolve_principal(&self, principal: &PrincipalId) -> Result<(), TenancyError> {
        let stored = self.principals.find_principal(principal).await?.ok_or(TenancyError::NotFound)?;
        if stored.id.canonical() != principal.canonical() {
            return Err(TenancyError::PrnMismatch);
        }
        Ok(())
    }

    /// The grant of `role_key` to `principal` at `scope`, if one exists (SMA-676 D9). An exact
    /// (principal, role, scope) filter: the duplicate key `uq_role_grant_principal_role_scope`.
    async fn existing_grant(&self, principal: &PrincipalId, role_key: &str, scope: &GrantScope) -> Result<Option<RoleGrant>, TenancyError> {
        let filter = RoleGrantFilter::new(Some(principal.clone()), Some(scope.clone()), Some(role_key.to_string()), None).ok_or(TenancyError::Internal)?;
        Ok(self.query.find(&filter, 1, 0).await?.into_iter().next())
    }

    /// Grants `role_key` to `principal_prn` at `scope_prn`. Order of checks: (1) the
    /// principal PRN parses; (2) `role_key` names a known system role (else `UnknownRole`);
    /// (3) `scope_prn` parses into a `GrantScope`; (4) the scope's `NodeKind` is one the role
    /// allows (else `InvalidScope` — e.g. granting an `Organization`-scoped role at a
    /// `Team`); (5) **the anti-escalation check**: `actor` must itself be authorized for
    /// `Action::GrantRole` AT the scope (the scope node is the resource, not the target
    /// principal) — only someone who already has authority there may hand more of it out; the
    /// scope's Cedar identity is derived from its REAL tenancy ancestry regardless of a forged
    /// PRN (the entity-slice loader's own root-cause fix, SMA-444 cross-tenant-escalation
    /// fix), so a forged-org-slot escalation attempt is denied HERE, `Forbidden`; (6)
    /// [`RoleService::resolve_scope`] re-resolves the scope node against the DB and rejects a
    /// scope PRN that doesn't byte-match the node's real canonical form (else
    /// `NotFound`/`PrnMismatch` — defense-in-depth against persisting a grant whose stored
    /// scope misrepresents its real tenancy, module docs), run only once `actor` is already
    /// authorized so the anti-escalation check above is what a forged-but-unauthorized attempt
    /// actually trips; (7) [`RoleService::resolve_principal`] confirms the target principal PRN
    /// against the stored principal (else `NotFound`/`PrnMismatch`, SMA-649), also only once
    /// `actor` is authorized, and BEFORE the idempotency pre-check below, so a forged PRN never
    /// reaches the existing-grant OK path. Only after all seven succeed is the grant minted; it
    /// is then committed atomically with its `DomainEvent`/`AuditEntry` (module docs, the UoW
    /// reference pattern), and only once that commit succeeds does the awaited `gen_bumper.bump()` run.
    /// SMA-676 D9: after step 7, an existing grant for the same (principal, role, scope) is
    /// returned with OK — no event, no audit row, no bump. If the insert loses a race
    /// (AuthzError::DuplicateGrant), the transaction is dropped and the winner's grant is
    /// returned. SMA-793 sweep: step 5 is [`authorize_grant_of`], so a grant of `agent_host` also needs a
    /// platform admin, else `Forbidden`. SMA-1073: between steps 5 and 6, a grant at one agent is
    /// `AgentGrantsDisabled` while `authz.agent_grants_enabled` is off.
    pub async fn grant(&self, actor: &Prn, principal_prn: &str, role_key: &str, scope_prn: &str) -> Result<RoleGrant, TenancyError> {
        let principal = parse_principal_prn(principal_prn)?;
        let role = authz_roles::role(role_key).ok_or_else(|| TenancyError::UnknownRole(role_key.to_string()))?;
        let scope = parse_grant_scope(scope_prn)?;
        if !role.scope_kinds.contains(&scope.kind()) {
            return Err(TenancyError::InvalidScope(scope_prn.to_string()));
        }

        authorize_grant_of(&self.authorize, actor, &role.key, &scope).await?;
        // SMA-1073: an older pod cannot read this row. AFTER the authorization check, so a caller
        // with no right gets the same answer as before.
        if matches!(scope, GrantScope::Agent(_)) && !self.agent_grants_enabled {
            return Err(TenancyError::AgentGrantsDisabled);
        }
        self.resolve_scope(&scope).await?;
        self.resolve_principal(&principal).await?;

        // SMA-676 D9: idempotent. AFTER the authorization check, so a caller without
        // `GrantRole` at the scope learns nothing about existing grants (§6).
        if let Some(existing) = self.existing_grant(&principal, role.key.as_str(), &scope).await? {
            return Ok(existing);
        }

        let id = self.ids.new_membership_id();
        let now = self.clock.now();
        let grant = RoleGrant {
            id,
            principal,
            role_key: role.key,
            scope,
            linked_policy_id: format!("grant:{id}"),
            created_at: now,
        };

        let corr = self.ids.new_correlation_id();
        let (event, entry) = grant_records(&self.ids, &grant, actor, corr);

        let tx = self.uow.begin().await?;
        match self.grants.grant_in(&*tx, &grant).await {
            Ok(()) => {}
            // D9: a concurrent insert of the same (principal, role, scope) won. The database
            // aborted this transaction; drop it (a rollback) and return the winner's grant.
            // The winner already wrote its event and audit row and bumped policy_gen.
            Err(paigasus_iam_core::AuthzError::DuplicateGrant) => {
                drop(tx);
                return self.existing_grant(&grant.principal, &grant.role_key, &grant.scope).await?.ok_or(TenancyError::Internal);
            }
            Err(e) => return Err(e.into()),
        }
        self.outbox.enqueue(&*tx, &event).await?;
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;

        // Post-commit, awaited (module docs): guarantees the bump has happened by the time
        // `grant` returns (AC1), and can only ever run for a mutation that actually committed.
        self.gen_bumper.bump().await;
        Ok(grant)
    }

    /// Revokes a grant by id. `NotFound` if it doesn't exist (or was already revoked) at the
    /// initial lookup. Authorizes `actor` for `Action::RevokeRole` against the EXISTING
    /// grant's own scope — mirrors `grant`'s anti-escalation posture: revoking requires the
    /// same authority granting there would.
    ///
    /// `LastAdmin` if the grant is the last active admin of its node (SMA-932). This check runs
    /// after the authorization, so an unauthorized caller gets `Forbidden` and learns nothing
    /// about the admins of the node. `LastPlatformAdmin` is the same for `platform_admin` at Root
    /// (SMA-1120). A refusal rolls back: no event, no audit entry, no bump.
    ///
    /// The delete, its `DomainEvent`, and its
    /// `AuditEntry` then commit atomically (module docs). `grants.revoke_in` returning `false`
    /// (a benign TOCTOU race: the grant vanished between the lookup above and this txn — e.g.
    /// a concurrent revoke of the same id) is treated as an idempotent no-op: nothing is
    /// enqueued or recorded, and the post-commit bump never runs, since nothing was actually
    /// revoked by THIS call.
    pub async fn revoke(&self, actor: &Prn, id: Uuid) -> Result<(), TenancyError> {
        let grant = self.grants.find(id).await?.ok_or(TenancyError::NotFound)?;
        self.authorize.check(actor, Action::RevokeRole, &scope_resource_prn(&grant.scope)).await?;

        let now = self.clock.now();
        let corr = self.ids.new_correlation_id();
        let (event, entry) = revoke_records(&self.ids, &grant, actor, now, corr, None);

        let tx = self.uow.begin().await?;
        // SMA-932. The guard locks the node, or the platform access lock at Root, until `tx` ends. So it
        // must run on this transaction and before the delete. The early return drops `tx`, which is a rollback.
        if authz_roles::is_admin_role_at(&grant.role_key, grant.scope.kind()) && self.last_admin.removes_last_admin_in(&*tx, &grant).await? {
            return Err(match grant.scope {
                GrantScope::Root => TenancyError::LastPlatformAdmin,
                GrantScope::Node(_) | GrantScope::Agent(_) => TenancyError::LastAdmin,
            });
        }
        let existed = self.grants.revoke_in(&*tx, id).await?;
        if existed {
            self.outbox.enqueue(&*tx, &event).await?;
            self.audit.record(&*tx, &entry).await?;
        }
        tx.commit().await?;

        if existed {
            self.gen_bumper.bump().await;
        }
        Ok(())
    }

    /// Lists role grants (SMA-676). Order of checks: parse the principal and the scope PRN
    /// (`InvalidPrn`); resolve the kind (D7, `InvalidPrincipalKind`); build the filter (D3,
    /// `MissingRequiredField("principal_prn|scope_prn")`); then authorize, BEFORE any read (D4):
    /// (a) the principal is the actor → no check; (b) else a scope is set → `ListRoleGrants` at
    /// the scope node (`scope_resource_prn`; under Cedar's `resource in ?resource`, an
    /// `org_admin` passes at its own org only, and a forged team PRN is decided against the
    /// team's STORED ancestry); an `agent_org_prn` is authorized the same way, at that organization
    /// (SMA-1073), and it excludes a scope (`MutuallyExclusiveFields`); (c) else → `ListRoleGrants` at Root (only `platform_admin`).
    /// Then SMA-649 §4.8: a principal filter is confirmed against the stored principal
    /// ([`RoleService::resolve_principal`]: `NotFound` / `PrnMismatch`), on every read path and
    /// also for a self listing, before the page check. Then D6: the bare principal request —
    /// the only shape callers sent before SMA-676 — returns every row through
    /// `list_by_principal` and ignores `limit`/`offset`; every other request reads
    /// `RoleGrantQuery::find` with `Page::new` (1..=200, default 50), ordered by `principal_id`,
    /// then `id`.
    pub async fn list(&self, actor: &Prn, input: ListRoleGrantsInput) -> Result<Vec<RoleGrant>, TenancyError> {
        let principal = non_blank(input.principal_prn).map(|raw| parse_principal_prn(&raw)).transpose()?;
        let scope = non_blank(input.scope_prn).map(|raw| parse_grant_scope(&raw)).transpose()?;
        let role_key = non_blank(input.role_key);
        let principal_kind = input.principal_kind.resolve()?;
        let agent_org = non_blank(input.agent_org_prn).map(|raw| parse_agent_org(&raw)).transpose()?;
        let filter = match (scope, agent_org) {
            (Some(_), Some(_)) => return Err(TenancyError::MutuallyExclusiveFields("scope_prn|agent_org_prn")),
            (None, Some(org)) => RoleGrantFilter::at_agents_of(org, principal, role_key, principal_kind),
            (scope, None) => RoleGrantFilter::new(principal, scope, role_key, principal_kind).ok_or(TenancyError::MissingRequiredField("principal_prn|scope_prn"))?,
        };

        let is_self = filter.principal().is_some_and(|p| p.canonical() == actor.canonical());
        if !is_self {
            let resource = match (filter.scope(), filter.agent_org()) {
                (Some(scope), _) => scope_resource_prn(scope),
                (None, Some(org)) => org.prn().clone(),
                (None, None) => root_prn(),
            };
            self.authorize.check(actor, Action::ListRoleGrants, &resource).await?;
        }

        // SMA-649 §4.8: confirm the principal filter against the stored principal, on both read
        // paths and also on the self path, after D4 and before `Page::new` and any read.
        if let Some(principal) = filter.principal() {
            self.resolve_principal(principal).await?;
        }

        if let Some(principal) = filter.principal_only() {
            return Ok(self.grants.list_by_principal(principal).await?);
        }
        let page = Page::new(input.limit, input.offset)?;
        Ok(self.query.find(&filter, page.limit, page.offset).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeOutbox, FakePolicyGenBumper, FakeUnitOfWork, FixedClock, InMemoryOrgs, InMemoryProjects, InMemoryRoleGrantQuery, InMemoryRoleGrants, InMemoryTeams,
        InMemoryTenancyPrincipals, SeqIds, TenancyStore, test_stamp,
    };
    use crate::application::principal_kind::PrincipalKindFilter;
    use async_trait::async_trait;
    use chrono::{TimeZone, Utc};
    use paigasus_iam_core::{AuthzError, Organization, OrganizationId, PrincipalKind, Slug, Team, TeamId, Transaction};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    fn principal_prn(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap()
    }

    fn org_prn(n: u128) -> Prn {
        Prn::build("iam", "", None, "organization", Uuid::from_u128(n)).unwrap()
    }

    /// SMA-649: `grant` confirms its target principal against storage (`resolve_principal`).
    /// Every grant test here grants to `principal_prn(2)`, so every harness seeds it into
    /// `store.principals` with its canonical PRN. `principal_prn(3)` is never seeded: the
    /// unknown-principal tests use it. Tests that reach the principal check and rely on this
    /// seed: `grant_succeeds_for_an_authorized_actor`,
    /// `grant_emits_one_event_and_one_audit_entry_sharing_a_correlation_id_and_awaits_the_bump`,
    /// `a_store_error_mid_txn_rolls_back_and_never_emits_or_bumps_guard_d2`,
    /// `a_second_grant_returns_the_existing_grant_and_emits_nothing` and
    /// `a_lost_insert_race_returns_the_winner_s_grant_and_emits_nothing`.
    fn seed_grant_target(store: &TenancyStore) {
        seed_principal(store, 2);
    }

    /// Seeds `principal_prn(n)` into `store.principals` (uuid -> stored canonical PRN).
    fn seed_principal(store: &TenancyStore, n: u128) {
        let id = PrincipalId::from_prn(principal_prn(n));
        store.principals.lock().unwrap().insert(id.uuid(), id.canonical());
    }

    /// Builds a `RoleService` over an EMPTY tenancy store: fine for every scenario that only
    /// ever reaches `resolve_scope` with `GrantScope::Root` (a no-op) or gets rejected before
    /// `resolve_scope` even runs (e.g. `grant_rejects_a_disallowed_scope_kind`'s scope-kind
    /// check, which — by construction — happens BEFORE `resolve_scope` in `grant`'s check
    /// order) — see `new_service_with_store` for scenarios that need real seeded nodes.
    fn new_service(fake: FakeAuthorizer) -> RoleService<SeqIds, FixedClock> {
        new_service_with_store(fake, TenancyStore::default())
    }

    /// Like `new_service`, but over a caller-supplied `TenancyStore` — for scenarios (SMA-444
    /// cross-tenant-escalation fix) that need `resolve_scope`'s DB lookup to see real seeded
    /// org/team/project rows. The SMA-446 Slice B ports (`uow`/`outbox`/`audit`/`gen_bumper`)
    /// are wired to fresh, unshared fakes — fine for every scenario here that doesn't itself
    /// assert on what got emitted (see `new_service_with_fakes` for those).
    fn new_service_with_store(fake: FakeAuthorizer, store: TenancyStore) -> RoleService<SeqIds, FixedClock> {
        let grants = InMemoryRoleGrants::default();
        let query = InMemoryRoleGrantQuery::over(&grants, &store);
        new_service_with_fakes(fake, Arc::new(grants), Arc::new(query), store).svc
    }

    /// Bundles a `RoleService` together with the SMA-446 Slice B fakes it was built over, so
    /// a test can assert on exactly what `grant`/`revoke` emitted through them (the reference
    /// pattern's `outbox`/`audit`/`gen_bumper` — B5-B7 will copy this test shape too).
    struct ServiceWithFakes {
        svc: RoleService<SeqIds, FixedClock>,
        outbox: FakeOutbox,
        audit: FakeAuditLog,
        bumper: FakePolicyGenBumper,
    }

    /// Like `new_service_with_store`, but over a caller-supplied `grants` store (so a test can
    /// inject one that errors mid-txn) and returning the outbox/audit/gen-bumper fakes
    /// alongside the service for direct assertion.
    /// The last-admin guard always passes here (see `new_service_with_guard`).
    fn new_service_with_fakes(fake: FakeAuthorizer, grants: Arc<dyn RoleGrantStore>, query: Arc<dyn RoleGrantQuery>, store: TenancyStore) -> ServiceWithFakes {
        new_service_with_guard(fake, grants, query, store, FakeLastAdminGuard::answering(Ok(false)))
    }

    /// Like `new_service_with_fakes`, but over a caller-supplied last-admin guard (SMA-932).
    fn new_service_with_guard(fake: FakeAuthorizer, grants: Arc<dyn RoleGrantStore>, query: Arc<dyn RoleGrantQuery>, store: TenancyStore, last_admin: FakeLastAdminGuard) -> ServiceWithFakes {
        seed_grant_target(&store);
        // SMA-649 §4.8: `list` confirms a principal filter against storage, also on the self
        // path, and the list tests filter on the actor `principal_prn(1)`. `principal_prn(3)`
        // stays unseeded for the unknown-principal tests.
        seed_principal(&store, 1);
        let outbox = FakeOutbox::default();
        let audit = FakeAuditLog::default();
        let bumper = FakePolicyGenBumper::default();
        let svc = RoleService::new(RoleServiceDeps {
            grants,
            query,
            orgs: Arc::new(InMemoryOrgs(store.clone())),
            teams: Arc::new(InMemoryTeams(store.clone())),
            principals: Arc::new(InMemoryTenancyPrincipals(store.clone())),
            projects: Arc::new(InMemoryProjects(store)),
            authorize: Authorize::new(Arc::new(fake)),
            uow: Arc::new(FakeUnitOfWork::default()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            gen_bumper: Arc::new(bumper.clone()),
            last_admin: Arc::new(last_admin),
            agent_grants_enabled: true,
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        ServiceWithFakes { svc, outbox, audit, bumper }
    }

    /// A `LastAdminGuard` with one scripted answer (SMA-932). It counts its calls, so a test can
    /// prove that `revoke` did not ask it. `Err` becomes an `AuthzError::Backend`.
    #[derive(Clone)]
    struct FakeLastAdminGuard {
        answer: Result<bool, &'static str>,
        calls: Arc<AtomicUsize>,
    }

    impl FakeLastAdminGuard {
        fn answering(answer: Result<bool, &'static str>) -> Self {
            Self {
                answer,
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl LastAdminGuard for FakeLastAdminGuard {
        async fn removes_last_admin_in(&self, _tx: &dyn Transaction, _grant: &RoleGrant) -> Result<bool, AuthzError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.answer.map_err(|e| AuthzError::Backend(Box::new(std::io::Error::other(e))))
        }
    }

    /// A `RoleGrantStore` whose `grant_in` always fails — simulates a store error mid-txn
    /// (guard D2): `RoleService::grant` must roll back before ever touching the outbox/audit
    /// log, and its post-commit bump must never run for a mutation that never committed.
    #[derive(Default)]
    struct FailingGrantStore;

    #[async_trait]
    impl RoleGrantStore for FailingGrantStore {
        async fn grant(&self, _g: &RoleGrant) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }

        async fn revoke(&self, _id: Uuid) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }

        async fn grant_in(&self, _tx: &dyn Transaction, _g: &RoleGrant) -> Result<(), AuthzError> {
            Err(AuthzError::Backend(Box::new(std::io::Error::other("simulated mid-txn store failure"))))
        }

        async fn revoke_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<bool, AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }

        async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(Vec::new())
        }

        async fn list_by_principal(&self, _p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(Vec::new())
        }

        async fn find(&self, _id: Uuid) -> Result<Option<RoleGrant>, AuthzError> {
            Ok(None)
        }
    }

    /// A `RoleGrantStore` whose `find` reports a grant that has already vanished by the time
    /// `revoke_in` runs — simulates a benign TOCTOU race (e.g. a concurrent revoke of the
    /// same id winning first): `RoleService::revoke` must treat `revoke_in`'s `false` as an
    /// idempotent no-op, emitting nothing.
    struct VanishesBeforeRevoke {
        grant: RoleGrant,
    }

    #[async_trait]
    impl RoleGrantStore for VanishesBeforeRevoke {
        async fn grant(&self, _g: &RoleGrant) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises find/revoke_in")
        }

        async fn revoke(&self, _id: Uuid) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises find/revoke_in")
        }

        async fn grant_in(&self, _tx: &dyn Transaction, _g: &RoleGrant) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises find/revoke_in")
        }

        async fn revoke_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<bool, AuthzError> {
            // The grant `find` just reported is already gone by the time the txn runs.
            Ok(false)
        }

        async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(vec![self.grant.clone()])
        }

        async fn list_by_principal(&self, _p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(vec![self.grant.clone()])
        }

        async fn find(&self, id: Uuid) -> Result<Option<RoleGrant>, AuthzError> {
            Ok(if id == self.grant.id { Some(self.grant.clone()) } else { None })
        }
    }

    #[tokio::test]
    async fn grant_rejects_an_unknown_role() {
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);
        let err = svc.grant(&actor, &principal_prn(2).canonical(), "no-such-role", &root_prn().canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::UnknownRole("no-such-role".to_string()));
    }

    #[tokio::test]
    async fn grant_rejects_a_disallowed_scope_kind() {
        // `platform_admin` only allows `NodeKind::Root` — an organization scope must be
        // rejected even before the authorizer is ever consulted.
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);
        let err = svc.grant(&actor, &principal_prn(2).canonical(), "platform_admin", &org_prn(100).canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::InvalidScope(org_prn(100).canonical()));
    }

    /// SMA-793: `agent_host` is Organization-only, so a grant at Root is rejected before the
    /// authorizer is consulted.
    #[tokio::test]
    async fn grant_rejects_agent_host_at_root() {
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);
        let err = svc.grant(&actor, &principal_prn(2).canonical(), "agent_host", &root_prn().canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::InvalidScope(root_prn().canonical()));
    }

    /// A store holding org 700, so a grant at that org passes `resolve_scope`.
    fn store_with_org_700() -> (TenancyStore, OrganizationId) {
        let store = TenancyStore::default();
        let stamp = test_stamp(Utc.timestamp_opt(0, 0).unwrap(), 1);
        let org = OrganizationId::from_uuid(Uuid::from_u128(700));
        store
            .orgs
            .lock()
            .unwrap()
            .insert(org.uuid(), Organization::new(org.clone(), Slug::parse("acme").unwrap(), "Acme", &stamp).unwrap());
        (store, org)
    }

    /// SMA-793 sweep: an org admin holds `GrantRole` at its org, but not the Root-only
    /// platform-admin authority. It must not grant `agent_host`. Without the check this
    /// grant succeeds (red).
    #[tokio::test]
    async fn an_org_admin_cannot_grant_agent_host() {
        let (store, org) = store_with_org_700();
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, org.prn());
        let svc = new_service_with_store(fake, store);
        let target = principal_prn(2);

        let err = svc.grant(&principal_prn(1), &target.canonical(), "agent_host", &org.canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert!(svc.list(&target, by_principal(&target.canonical())).await.unwrap().is_empty(), "no grant is stored");
    }

    /// A platform admin (holds `GrantRole` at Root) still grants `agent_host`.
    #[tokio::test]
    async fn a_platform_admin_can_grant_agent_host() {
        let (store, org) = store_with_org_700();
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, org.prn());
        fake.allow(Action::GrantRole, &root_prn());
        let svc = new_service_with_store(fake, store);
        let target = principal_prn(2);

        let grant = svc.grant(&principal_prn(1), &target.canonical(), "agent_host", &org.canonical()).await.unwrap();
        assert_eq!(grant.role_key, "agent_host");
    }

    /// An org admin still grants an ordinary role at its org.
    #[tokio::test]
    async fn an_org_admin_can_still_grant_an_ordinary_role() {
        let (store, org) = store_with_org_700();
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, org.prn());
        let svc = new_service_with_store(fake, store);
        let target = principal_prn(2);

        let grant = svc.grant(&principal_prn(1), &target.canonical(), "org_member", &org.canonical()).await.unwrap();
        assert_eq!(grant.role_key, "org_member");
    }

    #[tokio::test]
    async fn grant_denies_an_unauthorized_actor() {
        // The authorizer never allows `GrantRole` at `Root` — the actor lacks the authority
        // to grant there, so the grant must be denied before ever touching the store.
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);
        let err = svc.grant(&actor, &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn grant_succeeds_for_an_authorized_actor() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let svc = new_service(fake);
        let actor = principal_prn(1);
        let target = principal_prn(2);

        let grant = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();
        assert_eq!(grant.role_key, "platform_admin");
        assert_eq!(grant.scope, GrantScope::Root);
        assert_eq!(grant.linked_policy_id, format!("grant:{}", grant.id));

        let listed = svc.list(&target, by_principal(&target.canonical())).await.unwrap();
        assert_eq!(listed, vec![grant]);
    }

    /// SMA-446 Slice B — the UoW reference pattern's core contract: `grant` enqueues exactly
    /// one `DomainEvent` and records exactly one `AuditEntry`, the two sharing ONE
    /// correlation id, and its post-commit `PolicyGenBumper::bump()` has already run — is
    /// AWAITED, not fire-and-forget — by the time `grant` returns (AC1).
    #[tokio::test]
    async fn grant_emits_one_event_and_one_audit_entry_sharing_a_correlation_id_and_awaits_the_bump() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let ServiceWithFakes { svc, outbox, audit, bumper } =
            new_service_with_fakes(fake, Arc::new(InMemoryRoleGrants::default()), Arc::new(InMemoryRoleGrantQuery::default()), TenancyStore::default());
        let actor = principal_prn(1);
        let target = principal_prn(2);

        let grant = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();

        let events = outbox.0.lock().unwrap();
        assert_eq!(events.len(), 1, "grant must enqueue exactly one domain event");
        assert_eq!(events[0].event_type, EventType::RoleGranted);
        assert_eq!(events[0].aggregate_prn, target.canonical());
        assert_eq!(events[0].actor_prn, Some(actor.canonical()));
        assert_eq!(events[0].payload["grant_id"], serde_json::json!(grant.id));

        let entries = audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1, "grant must record exactly one audit entry");
        assert_eq!(entries[0].action, "GrantRole");
        assert_eq!(entries[0].outcome, AuditOutcome::Committed);
        assert_eq!(entries[0].actor_prn, Some(actor.canonical()));

        assert!(events[0].correlation_id.is_some());
        assert_eq!(events[0].correlation_id, entries[0].correlation_id, "the event and the audit entry must share one correlation id");

        assert_eq!(bumper.calls(), 1, "the post-commit gen bump must have been awaited exactly once by the time grant returns");
    }

    /// Guard D2 (SMA-446 Slice B): a store error mid-txn must roll the whole unit of work
    /// back — `grant` must never enqueue an event, record an audit entry, or run its
    /// post-commit bump for a mutation that never actually committed.
    #[tokio::test]
    async fn a_store_error_mid_txn_rolls_back_and_never_emits_or_bumps_guard_d2() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let ServiceWithFakes { svc, outbox, audit, bumper } = new_service_with_fakes(fake, Arc::new(FailingGrantStore), Arc::new(InMemoryRoleGrantQuery::default()), TenancyStore::default());
        let actor = principal_prn(1);
        let target = principal_prn(2);

        let err = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::Internal, "AuthzError::Backend from a mid-txn store failure maps to Internal");

        assert!(outbox.0.lock().unwrap().is_empty(), "a rolled-back grant must not enqueue an event");
        assert!(audit.0.lock().unwrap().is_empty(), "a rolled-back grant must not record an audit entry");
        assert_eq!(bumper.calls(), 0, "a rolled-back grant must never bump policy_gen (guard D2)");
    }

    /// SMA-444 cross-tenant-escalation fix (FIX 2, defense-in-depth): `resolve_scope` must
    /// reject a team-scope PRN whose org slot doesn't match the team's REAL stored org, even
    /// though `TenancyNodeRef::from_prn` happily parses it (it only checks an org slot is
    /// PRESENT, never that it's correct — `tenancy::check`) and even when the authorizer would
    /// otherwise ALLOW the grant. Without this check, `grant` would return `Forbidden` (the
    /// always-deny-by-default fake never having been told to allow anything) rather than
    /// `PrnMismatch` — so asserting `PrnMismatch` specifically here proves `resolve_scope` ran
    /// and rejected the forgery BEFORE the authorizer was ever consulted, not merely that SOME
    /// check happened to deny it. This test fails (`Forbidden`, not `PrnMismatch`) without FIX
    /// 2's `resolve_scope` call in `grant`.
    #[tokio::test]
    async fn grant_rejects_a_team_scope_with_a_forged_org_slot_even_when_the_authorizer_would_allow() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let stamp = test_stamp(now, 1);
        let real_org = Uuid::from_u128(500);
        let wrong_org = Uuid::from_u128(501);
        let team_uuid = Uuid::from_u128(502);
        store
            .orgs
            .lock()
            .unwrap()
            .insert(real_org, Organization::new(OrganizationId::from_uuid(real_org), Slug::parse("acme").unwrap(), "Acme", &stamp).unwrap());
        store
            .teams
            .lock()
            .unwrap()
            .insert(team_uuid, Team::new(TeamId::from_parts(real_org, team_uuid), Slug::parse("eng").unwrap(), "Eng", &stamp).unwrap());

        // The forged scope PRN the caller submits: `team_uuid`'s REAL uuid, but `wrong_org`'s
        // uuid in the org slot (the team really lives under `real_org`).
        let forged_team = TeamId::from_parts(wrong_org, team_uuid);

        let fake = FakeAuthorizer::default();
        // Even an authorizer that WOULD allow `GrantRole` against the forged resource must
        // never be reached — `resolve_scope` rejects the forgery first.
        fake.allow(Action::GrantRole, forged_team.prn());

        let svc = new_service_with_store(fake, store);
        let actor = principal_prn(1);
        let target = principal_prn(2);

        let err = svc.grant(&actor, &target.canonical(), "team_admin", &forged_team.canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::PrnMismatch);

        // No grant was persisted for the forged scope.
        assert!(svc.list(&target, by_principal(&target.canonical())).await.unwrap().is_empty());
    }

    /// `resolve_scope` must also reject a scope PRN naming a node that doesn't exist at all
    /// (as opposed to one that exists but under the wrong org) — `NotFound`, not a silent pass.
    #[tokio::test]
    async fn grant_rejects_a_scope_naming_a_nonexistent_team() {
        let fake = FakeAuthorizer::default();
        let team = TeamId::from_parts(Uuid::from_u128(600), Uuid::from_u128(601));
        fake.allow(Action::GrantRole, team.prn());

        let svc = new_service(fake);
        let actor = principal_prn(1);
        let target = principal_prn(2);
        let err = svc.grant(&actor, &target.canonical(), "team_admin", &team.canonical()).await.unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
    }

    #[tokio::test]
    async fn revoke_missing_grant_is_not_found() {
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);
        assert_eq!(svc.revoke(&actor, Uuid::from_u128(999)).await.unwrap_err(), TenancyError::NotFound);
    }

    #[tokio::test]
    async fn revoke_denies_an_unauthorized_actor_then_succeeds_once_authorized() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let svc = new_service(fake.clone());
        let actor = principal_prn(1);
        let target = principal_prn(2);
        let grant = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();

        // `RevokeRole` was never allowed — only `GrantRole` was — so revoke must deny.
        assert_eq!(svc.revoke(&actor, grant.id).await.unwrap_err(), TenancyError::Forbidden);

        fake.allow(Action::RevokeRole, &root_prn());
        svc.revoke(&actor, grant.id).await.unwrap();
        assert!(svc.list(&target, by_principal(&target.canonical())).await.unwrap().is_empty());
    }

    /// SMA-446 Slice B: `revoke_in` returning `false` (the grant vanished between `find` and
    /// the txn — a benign TOCTOU race) is an idempotent no-op — `revoke` must succeed WITHOUT
    /// enqueuing an event, recording an audit entry, or running its post-commit bump, since
    /// nothing was actually revoked by this call.
    #[tokio::test]
    async fn revoke_of_a_grant_that_vanished_before_revoke_in_is_an_idempotent_no_op() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::RevokeRole, &root_prn());
        let grant = RoleGrant {
            id: Uuid::from_u128(42),
            principal: PrincipalId::from_prn(principal_prn(2)),
            role_key: "platform_admin".to_string(),
            scope: GrantScope::Root,
            linked_policy_id: "grant:42".to_string(),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        };
        let ServiceWithFakes { svc, outbox, audit, bumper } = new_service_with_fakes(
            fake,
            Arc::new(VanishesBeforeRevoke { grant: grant.clone() }),
            Arc::new(InMemoryRoleGrantQuery::default()),
            TenancyStore::default(),
        );
        let actor = principal_prn(1);

        svc.revoke(&actor, grant.id).await.unwrap();

        assert!(outbox.0.lock().unwrap().is_empty(), "an idempotent no-op revoke must not enqueue an event");
        assert!(audit.0.lock().unwrap().is_empty(), "an idempotent no-op revoke must not record an audit entry");
        assert_eq!(bumper.calls(), 0, "an idempotent no-op revoke must never bump policy_gen");
    }

    /// A service with one stored grant of `role_key` at org 100, over the given guard.
    fn revoke_harness(fake: FakeAuthorizer, role_key: &str, guard: &FakeLastAdminGuard) -> (ServiceWithFakes, InMemoryRoleGrants, Uuid) {
        let id = Uuid::from_u128(42);
        let grants = InMemoryRoleGrants::default();
        grants.0.lock().unwrap().insert(
            id,
            RoleGrant {
                id,
                principal: PrincipalId::from_prn(principal_prn(2)),
                role_key: role_key.to_string(),
                scope: org_scope(100),
                linked_policy_id: format!("grant:{id}"),
                created_at: Utc.timestamp_opt(0, 0).unwrap(),
            },
        );
        let harness = new_service_with_guard(fake, Arc::new(grants.clone()), Arc::new(InMemoryRoleGrantQuery::default()), TenancyStore::default(), guard.clone());
        (harness, grants, id)
    }

    /// Asserts that `revoke` changed nothing: the grant stays, no event, no audit entry, no bump.
    fn assert_nothing_revoked(h: &ServiceWithFakes, grants: &InMemoryRoleGrants, id: Uuid) {
        assert!(grants.0.lock().unwrap().contains_key(&id), "the grant must stay in the store");
        assert!(h.outbox.0.lock().unwrap().is_empty(), "a refused revoke enqueues no event");
        assert!(h.audit.0.lock().unwrap().is_empty(), "a refused revoke records no audit entry");
        assert_eq!(h.bumper.calls(), 0, "a refused revoke never bumps policy_gen");
    }

    #[tokio::test]
    async fn revoke_of_the_last_admin_is_refused_and_emits_nothing() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::RevokeRole, &org_prn(100));
        let guard = FakeLastAdminGuard::answering(Ok(true));
        let (h, grants, id) = revoke_harness(fake, "org_admin", &guard);

        assert_eq!(h.svc.revoke(&principal_prn(1), id).await.unwrap_err(), TenancyError::LastAdmin);

        assert_eq!(guard.calls(), 1);
        assert_nothing_revoked(&h, &grants, id);
    }

    /// SMA-1120: at Root the refusal says who counts there.
    #[tokio::test]
    async fn revoke_of_the_last_platform_admin_is_refused_with_its_own_error() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::RevokeRole, &root_prn());
        let guard = FakeLastAdminGuard::answering(Ok(true));
        let (h, grants, id) = revoke_harness(fake, "platform_admin", &guard);
        grants.0.lock().unwrap().get_mut(&id).unwrap().scope = GrantScope::Root;

        assert_eq!(h.svc.revoke(&principal_prn(1), id).await.unwrap_err(), TenancyError::LastPlatformAdmin);

        assert_eq!(guard.calls(), 1);
        assert_nothing_revoked(&h, &grants, id);
    }

    /// The refusal tells that the node has no other active admin. A caller without `RevokeRole`
    /// must not learn it, so the guard must not run before the authorization.
    #[tokio::test]
    async fn an_unauthorized_revoke_never_reaches_the_guard() {
        let guard = FakeLastAdminGuard::answering(Ok(true));
        let (h, grants, id) = revoke_harness(FakeAuthorizer::default(), "org_admin", &guard);

        assert_eq!(h.svc.revoke(&principal_prn(1), id).await.unwrap_err(), TenancyError::Forbidden);

        assert_eq!(guard.calls(), 0);
        assert_nothing_revoked(&h, &grants, id);
    }

    #[tokio::test]
    async fn a_failing_guard_stops_the_revoke() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::RevokeRole, &org_prn(100));
        let guard = FakeLastAdminGuard::answering(Err("simulated guard failure"));
        let (h, grants, id) = revoke_harness(fake, "org_admin", &guard);

        assert_eq!(h.svc.revoke(&principal_prn(1), id).await.unwrap_err(), TenancyError::Internal);

        assert_eq!(guard.calls(), 1);
        assert_nothing_revoked(&h, &grants, id);
    }

    /// The scripted answer is `true`, so a revoke that asks the guard by mistake fails here.
    #[tokio::test]
    async fn a_role_that_is_not_an_admin_role_does_not_take_the_guard() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::RevokeRole, &org_prn(100));
        let guard = FakeLastAdminGuard::answering(Ok(true));
        let (h, grants, id) = revoke_harness(fake, "org_member", &guard);

        h.svc.revoke(&principal_prn(1), id).await.unwrap();

        assert_eq!(guard.calls(), 0);
        assert!(grants.0.lock().unwrap().is_empty(), "the grant is revoked");
        assert_eq!(h.outbox.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn list_allows_self_without_authorization_but_denies_listing_another_principal() {
        let svc = new_service(FakeAuthorizer::default());
        let actor = principal_prn(1);

        // Self-listing never consults the (always-deny-by-default) fake authorizer.
        assert!(svc.list(&actor, by_principal(&actor.canonical())).await.unwrap().is_empty());

        // Listing someone else's grants requires platform-level ListRoleGrants at Root.
        let other = principal_prn(2);
        assert_eq!(svc.list(&actor, by_principal(&other.canonical())).await.unwrap_err(), TenancyError::Forbidden);
    }

    fn by_principal(prn: &str) -> ListRoleGrantsInput {
        ListRoleGrantsInput {
            principal_prn: Some(prn.to_string()),
            ..ListRoleGrantsInput::default()
        }
    }

    fn at_scope(scope_prn: &str) -> ListRoleGrantsInput {
        ListRoleGrantsInput {
            scope_prn: Some(scope_prn.to_string()),
            ..ListRoleGrantsInput::default()
        }
    }

    fn org_scope(n: u128) -> GrantScope {
        GrantScope::Node(TenancyNodeRef::Organization(OrganizationId::from_uuid(Uuid::from_u128(n))))
    }

    /// A service plus direct handles on its grant store and query, for the `list` tests.
    struct ListHarness {
        svc: RoleService<SeqIds, FixedClock>,
        grants: InMemoryRoleGrants,
        query: InMemoryRoleGrantQuery,
    }

    fn list_harness(fake: FakeAuthorizer) -> ListHarness {
        let store = TenancyStore::default();
        let grants = InMemoryRoleGrants::default();
        let query = InMemoryRoleGrantQuery::over(&grants, &store);
        let svc = new_service_with_fakes(fake, Arc::new(grants.clone()), Arc::new(query.clone()), store).svc;
        ListHarness { svc, grants, query }
    }

    fn seed(h: &ListHarness, id: u128, principal: u128, role: &str, scope: GrantScope, kind: PrincipalKind) -> RoleGrant {
        let g = RoleGrant {
            id: Uuid::from_u128(id),
            principal: PrincipalId::from_prn(principal_prn(principal)),
            role_key: role.to_string(),
            scope,
            linked_policy_id: format!("grant:{}", Uuid::from_u128(id)),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        };
        h.grants.0.lock().unwrap().insert(g.id, g.clone());
        h.query.set_kind(&g.principal, kind);
        g
    }

    /// D4 (a): an actor may list their OWN grants with no check, with or without a scope. A
    /// second principal's grant at the SAME scope must not leak in — the self path still
    /// restricts to the actor's own principal.
    #[tokio::test]
    async fn list_self_needs_no_check_even_with_a_scope() {
        let h = list_harness(FakeAuthorizer::default());
        let mine = seed(&h, 10, 1, "gateway_user", org_scope(100), PrincipalKind::User);
        seed(&h, 17, 2, "gateway_user", org_scope(100), PrincipalKind::User);
        let input = ListRoleGrantsInput {
            scope_prn: Some(org_prn(100).canonical()),
            ..by_principal(&principal_prn(1).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap(), vec![mine]);
    }

    /// D4 (b): the scope path checks `ListRoleGrants` at the scope node, and the filters AND.
    #[tokio::test]
    async fn list_scope_path_checks_at_the_scope_node_and_filters() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &org_prn(100));
        let h = list_harness(fake);
        let person = seed(&h, 11, 2, "gateway_user", org_scope(100), PrincipalKind::User);
        seed(&h, 12, 3, "gateway_user", org_scope(100), PrincipalKind::ServiceAccount);
        seed(&h, 13, 2, "org_admin", org_scope(100), PrincipalKind::User);
        seed(&h, 14, 4, "gateway_user", org_scope(101), PrincipalKind::User);
        let input = ListRoleGrantsInput {
            role_key: Some("gateway_user".to_string()),
            principal_kind: PrincipalKindFilter::Only(PrincipalKind::User),
            ..at_scope(&org_prn(100).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap(), vec![person]);
    }

    #[tokio::test]
    async fn list_scope_path_denies_without_the_grant_at_that_scope() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &org_prn(101));
        let h = list_harness(fake);
        assert_eq!(h.svc.list(&principal_prn(1), at_scope(&org_prn(100).canonical())).await.unwrap_err(), TenancyError::Forbidden);
    }

    /// D4 (c): another principal with no scope still needs `ListRoleGrants` at Root.
    #[tokio::test]
    async fn list_other_principal_without_scope_checks_at_root() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &org_prn(100));
        let h = list_harness(fake.clone());
        assert_eq!(h.svc.list(&principal_prn(1), by_principal(&principal_prn(2).canonical())).await.unwrap_err(), TenancyError::Forbidden);
        fake.allow(Action::ListRoleGrants, &root_prn());
        assert!(h.svc.list(&principal_prn(1), by_principal(&principal_prn(2).canonical())).await.is_ok());
    }

    /// D5: the Root sentinel as a scope matches Root grants, and D4 (b) checks at Root.
    #[tokio::test]
    async fn list_root_sentinel_scope_checks_at_root() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &org_prn(100));
        let h = list_harness(fake.clone());
        let root_grant = seed(&h, 15, 2, "platform_admin", GrantScope::Root, PrincipalKind::User);
        seed(&h, 16, 2, "org_admin", org_scope(100), PrincipalKind::User);
        assert_eq!(h.svc.list(&principal_prn(1), at_scope(&root_prn().canonical())).await.unwrap_err(), TenancyError::Forbidden);
        fake.allow(Action::ListRoleGrants, &root_prn());
        assert_eq!(h.svc.list(&principal_prn(1), at_scope(&root_prn().canonical())).await.unwrap(), vec![root_grant]);
    }

    /// D3: neither a principal nor a scope is `MissingRequiredField("principal_prn|scope_prn")`.
    #[tokio::test]
    async fn list_with_neither_principal_nor_scope_is_missing_required_field() {
        let h = list_harness(FakeAuthorizer::default());
        let input = ListRoleGrantsInput {
            role_key: Some("gateway_user".to_string()),
            ..ListRoleGrantsInput::default()
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap_err(), TenancyError::MissingRequiredField("principal_prn|scope_prn"));
    }

    /// Review Focus 5: a whitespace-only field is "absent", not a PRN to parse.
    #[tokio::test]
    async fn list_treats_blank_strings_as_absent() {
        let h = list_harness(FakeAuthorizer::default());
        let input = ListRoleGrantsInput {
            principal_prn: Some("   ".to_string()),
            scope_prn: Some(String::new()),
            role_key: Some(" ".to_string()),
            ..ListRoleGrantsInput::default()
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap_err(), TenancyError::MissingRequiredField("principal_prn|scope_prn"));
    }

    /// D7: an unknown kind is refused, even on the self path, and never read as "any".
    #[tokio::test]
    async fn list_refuses_an_unknown_kind_even_for_self() {
        let h = list_harness(FakeAuthorizer::default());
        let input = ListRoleGrantsInput {
            principal_kind: PrincipalKindFilter::Unknown,
            ..by_principal(&principal_prn(1).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap_err(), TenancyError::InvalidPrincipalKind("principal_kind"));
    }

    /// D6: the scope path honours `Page::new` (1..=200) and orders by principal, then id.
    #[tokio::test]
    async fn list_scope_path_honours_page_bounds_and_order() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &org_prn(100));
        let h = list_harness(fake);
        let b = seed(&h, 21, 3, "gateway_user", org_scope(100), PrincipalKind::User);
        let a2 = seed(&h, 22, 2, "org_admin", org_scope(100), PrincipalKind::User);
        seed(&h, 20, 2, "gateway_user", org_scope(100), PrincipalKind::User);
        let too_big = ListRoleGrantsInput {
            limit: Some(201),
            ..at_scope(&org_prn(100).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), too_big).await.unwrap_err(), TenancyError::InvalidPagination);
        let second_page = ListRoleGrantsInput {
            limit: Some(2),
            offset: Some(1),
            ..at_scope(&org_prn(100).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), second_page).await.unwrap(), vec![a2, b]);
    }

    /// D6 and Review Focus 2: the principal-only path is unchanged — every row, and `limit`/
    /// `offset` are ignored, even out of `Page`'s bounds.
    #[tokio::test]
    async fn list_principal_only_path_ignores_limit_and_offset() {
        let h = list_harness(FakeAuthorizer::default());
        for id in 30..33 {
            seed(&h, id, 1, "gateway_user", org_scope(100 + id), PrincipalKind::User);
        }
        let input = ListRoleGrantsInput {
            limit: Some(500),
            offset: Some(-1),
            ..by_principal(&principal_prn(1).canonical())
        };
        assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap().len(), 3);
    }

    /// A `RoleGrantStore` whose `grant_in` loses a concurrent-insert race: the winner's row
    /// appears in the shared map, then the insert fails with `DuplicateGrant` (D9).
    struct RaceLostGrantStore {
        map: Arc<std::sync::Mutex<std::collections::HashMap<Uuid, RoleGrant>>>,
        winner: RoleGrant,
    }

    #[async_trait]
    impl RoleGrantStore for RaceLostGrantStore {
        async fn grant(&self, _g: &RoleGrant) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }
        async fn revoke(&self, _id: Uuid) -> Result<(), AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }
        async fn grant_in(&self, _tx: &dyn Transaction, _g: &RoleGrant) -> Result<(), AuthzError> {
            self.map.lock().unwrap().insert(self.winner.id, self.winner.clone());
            Err(AuthzError::DuplicateGrant)
        }
        async fn revoke_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<bool, AuthzError> {
            unimplemented!("this fake only exercises grant_in")
        }
        async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(Vec::new())
        }
        async fn list_by_principal(&self, _p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(Vec::new())
        }
        async fn find(&self, _id: Uuid) -> Result<Option<RoleGrant>, AuthzError> {
            Ok(None)
        }
    }

    /// D9: a second grant of the same role at the same scope returns the FIRST grant with OK,
    /// and writes no event, no audit row and no policy-generation bump.
    #[tokio::test]
    async fn a_second_grant_returns_the_existing_grant_and_emits_nothing() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let grants = InMemoryRoleGrants::default();
        let query = InMemoryRoleGrantQuery::over(&grants, &TenancyStore::default());
        let ServiceWithFakes { svc, outbox, audit, bumper } = new_service_with_fakes(fake, Arc::new(grants.clone()), Arc::new(query), TenancyStore::default());
        let (actor, target) = (principal_prn(1), principal_prn(2));

        let first = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();
        let second = svc.grant(&actor, &target.canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();

        assert_eq!(second, first, "D9: the existing grant, not a new one");
        assert_eq!(grants.0.lock().unwrap().len(), 1);
        assert_eq!(outbox.0.lock().unwrap().len(), 1, "only the first grant enqueues an event");
        assert_eq!(audit.0.lock().unwrap().len(), 1, "only the first grant records an audit row");
        assert_eq!(bumper.calls(), 1, "only the first grant bumps policy_gen");
    }

    /// D9, §6: the pre-check runs AFTER the authorization check, so an actor without
    /// `GrantRole` at the scope learns nothing about an existing grant.
    #[tokio::test]
    async fn the_existing_grant_is_not_revealed_to_an_actor_without_grant_role() {
        let grants = InMemoryRoleGrants::default();
        let existing = RoleGrant {
            id: Uuid::from_u128(55),
            principal: PrincipalId::from_prn(principal_prn(2)),
            role_key: "platform_admin".to_string(),
            scope: GrantScope::Root,
            linked_policy_id: "grant:55".to_string(),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        };
        grants.0.lock().unwrap().insert(existing.id, existing);
        let query = InMemoryRoleGrantQuery::over(&grants, &TenancyStore::default());
        let svc = new_service_with_fakes(FakeAuthorizer::default(), Arc::new(grants), Arc::new(query), TenancyStore::default()).svc;
        let err = svc
            .grant(&principal_prn(1), &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical())
            .await
            .unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
    }

    /// D9 and Review Focus 4: a concurrent insert won. The transaction rolled back; `grant`
    /// reads the winner's grant and returns it, and emits nothing of its own.
    #[tokio::test]
    async fn a_lost_insert_race_returns_the_winner_s_grant_and_emits_nothing() {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let shared = InMemoryRoleGrants::default();
        let winner = RoleGrant {
            id: Uuid::from_u128(777),
            principal: PrincipalId::from_prn(principal_prn(2)),
            role_key: "platform_admin".to_string(),
            scope: GrantScope::Root,
            linked_policy_id: "grant:777".to_string(),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        };
        let store = RaceLostGrantStore {
            map: shared.0.clone(),
            winner: winner.clone(),
        };
        let query = InMemoryRoleGrantQuery::over(&shared, &TenancyStore::default());
        let ServiceWithFakes { svc, outbox, audit, bumper } = new_service_with_fakes(fake, Arc::new(store), Arc::new(query), TenancyStore::default());

        let got = svc.grant(&principal_prn(1), &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();

        assert_eq!(got, winner);
        assert!(outbox.0.lock().unwrap().is_empty(), "the loser enqueues no event");
        assert!(audit.0.lock().unwrap().is_empty(), "the loser records no audit row");
        assert_eq!(bumper.calls(), 0, "the loser does not bump; the winner already did");
    }

    /// SMA-649: a principal PRN string with `region` and `org` in the two slots and
    /// `principal_prn(n)`'s uuid. A stored principal PRN has both slots empty.
    fn forged_principal(n: u128, region: &str, org: &str) -> String {
        format!("prn:pgs:iam:{region}:{org}:principal/{}", Uuid::from_u128(n))
    }

    /// A harness whose authorizer allows `GrantRole` at Root, over a store with one real org
    /// (uuid 100), with direct handles on the grant map and the emission fakes.
    fn grant_harness() -> (ServiceWithFakes, InMemoryRoleGrants, TenancyStore) {
        let store = TenancyStore::default();
        let stamp = test_stamp(Utc.timestamp_opt(0, 0).unwrap(), 1);
        let real_org = Uuid::from_u128(100);
        store
            .orgs
            .lock()
            .unwrap()
            .insert(real_org, Organization::new(OrganizationId::from_uuid(real_org), Slug::parse("acme").unwrap(), "Acme", &stamp).unwrap());
        let fake = FakeAuthorizer::default();
        fake.allow(Action::GrantRole, &root_prn());
        let grants = InMemoryRoleGrants::default();
        let query = InMemoryRoleGrantQuery::over(&grants, &store);
        let harness = new_service_with_fakes(fake, Arc::new(grants.clone()), Arc::new(query), store.clone());
        (harness, grants, store)
    }

    /// Asserts that `grant` wrote nothing: no grant row, no event, no audit entry, no bump.
    fn assert_nothing_written(h: &ServiceWithFakes, grants: &InMemoryRoleGrants, label: &str) {
        assert!(grants.0.lock().unwrap().is_empty(), "{label}: a refused grant stores no row");
        assert!(h.outbox.0.lock().unwrap().is_empty(), "{label}: a refused grant enqueues no event");
        assert!(h.audit.0.lock().unwrap().is_empty(), "{label}: a refused grant records no audit entry");
        assert_eq!(h.bumper.calls(), 0, "{label}: a refused grant never bumps policy_gen");
    }

    /// SMA-649 G1, G2, AC11, Review Focus 1 and 2: a forged region or organization slot on the
    /// target principal answers `PrnMismatch` and writes nothing. Control: the canonical PRN
    /// grants, and the one event carries the STORED canonical PRN (AC13).
    #[tokio::test]
    async fn grant_refuses_a_forged_principal_prn() {
        let (h, grants, store) = grant_harness();
        let actor = principal_prn(1);
        // 0xab: a seeded principal whose uuid contains letters, for the upper-case shape.
        seed_principal(&store, 0xab);
        let upper_uuid = Uuid::from_u128(0xab).to_string().to_uppercase();
        for (shape, forged) in [
            ("non-empty region", forged_principal(2, "eu-west-1", "")),
            ("real org uuid in the org slot", forged_principal(2, "", &Uuid::from_u128(100).to_string())),
            ("random org uuid in the org slot", forged_principal(2, "", &Uuid::from_u128(0x0f49).to_string())),
            ("both slots", forged_principal(2, "eu-west-1", &Uuid::from_u128(0x0f49).to_string())),
            ("upper-case uuid and a region", format!("prn:pgs:iam:eu-west-1::principal/{upper_uuid}")),
        ] {
            let err = h.svc.grant(&actor, &forged, "platform_admin", &root_prn().canonical()).await.unwrap_err();
            assert_eq!(err, TenancyError::PrnMismatch, "{shape}");
            assert_nothing_written(&h, &grants, shape);
        }

        let grant = h.svc.grant(&actor, &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();
        assert_eq!(grant.principal.canonical(), principal_prn(2).canonical());
        let events = h.outbox.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].aggregate_prn, principal_prn(2).canonical());
    }

    /// SMA-649 G3, AC12: an unknown principal uuid answers `NotFound` (before SMA-649 the FK
    /// violation surfaced as `Internal`) and writes nothing.
    #[tokio::test]
    async fn grant_answers_not_found_for_an_unknown_principal() {
        let (h, grants, _store) = grant_harness();
        let err = h
            .svc
            .grant(&principal_prn(1), &principal_prn(3).canonical(), "platform_admin", &root_prn().canonical())
            .await
            .unwrap_err();
        assert_eq!(err, TenancyError::NotFound);
        assert_nothing_written(&h, &grants, "unknown principal");
        h.svc
            .grant(&principal_prn(1), &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical())
            .await
            .expect("control: the seeded principal grants");
    }

    /// SMA-649 G4: the canonical PRN with an upper-case uuid grants, and the event carries the
    /// lower-case stored PRN. The uuid must contain letters, or the case changes nothing.
    #[tokio::test]
    async fn grant_accepts_an_upper_case_uuid() {
        let (h, _grants, store) = grant_harness();
        seed_principal(&store, 0xab);
        let upper = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0xab).to_string().to_uppercase());
        assert_ne!(upper, principal_prn(0xab).canonical());
        let grant = h.svc.grant(&principal_prn(1), &upper, "platform_admin", &root_prn().canonical()).await.unwrap();
        assert_eq!(grant.principal.canonical(), principal_prn(0xab).canonical());
        assert_eq!(h.outbox.0.lock().unwrap()[0].aggregate_prn, principal_prn(0xab).canonical());
    }

    /// SMA-649 G6: a forged PRN for an EXISTING (principal, role, scope) grant answers
    /// `PrnMismatch`, not the existing grant. The principal check runs before `existing_grant`.
    #[tokio::test]
    async fn grant_refuses_a_forged_principal_prn_for_an_existing_grant() {
        let (h, _grants, _store) = grant_harness();
        let existing = h.svc.grant(&principal_prn(1), &principal_prn(2).canonical(), "platform_admin", &root_prn().canonical()).await.unwrap();
        let err = h
            .svc
            .grant(&principal_prn(1), &forged_principal(2, "eu-west-1", ""), "platform_admin", &root_prn().canonical())
            .await
            .unwrap_err();
        assert_eq!(err, TenancyError::PrnMismatch, "not Ok({existing:?})");
        assert_eq!(h.outbox.0.lock().unwrap().len(), 1, "only the first grant emitted");
    }

    /// SMA-649 G5, AC14: an actor without `GrantRole` at the scope gets `Forbidden` for a forged
    /// and for an unknown principal PRN alike. Authorization runs before the principal lookup.
    #[tokio::test]
    async fn grant_with_a_forged_principal_prn_is_denied_before_the_lookup() {
        let svc = new_service(FakeAuthorizer::default());
        for (label, prn) in [("forged region", forged_principal(2, "eu-west-1", "")), ("unknown principal", principal_prn(3).canonical())] {
            let err = svc.grant(&principal_prn(1), &prn, "platform_admin", &root_prn().canonical()).await.unwrap_err();
            assert_eq!(err, TenancyError::Forbidden, "{label}");
        }
    }

    /// SMA-649 §4.8: a list harness whose authorizer allows `ListRoleGrants` at Root. The target
    /// is `principal_prn(0xab)` (its uuid contains letters, for the upper-case shapes), seeded in
    /// `store.principals`, with one Root grant (returned) and one grant at org 100.
    fn list_guard_harness() -> (ListHarness, RoleGrant) {
        let fake = FakeAuthorizer::default();
        fake.allow(Action::ListRoleGrants, &root_prn());
        let store = TenancyStore::default();
        seed_principal(&store, 0xab);
        let grants = InMemoryRoleGrants::default();
        let query = InMemoryRoleGrantQuery::over(&grants, &store);
        let svc = new_service_with_fakes(fake, Arc::new(grants.clone()), Arc::new(query.clone()), store).svc;
        let h = ListHarness { svc, grants, query };
        let root_grant = seed(&h, 40, 0xab, "platform_admin", GrantScope::Root, PrincipalKind::User);
        seed(&h, 41, 0xab, "gateway_user", org_scope(100), PrincipalKind::User);
        (h, root_grant)
    }

    /// SMA-649 §4.8: the same principal filter on both read paths — principal-only (D6,
    /// `RoleGrantStore::list_by_principal`) and principal + the Root scope (`RoleGrantQuery::find`).
    fn on_both_paths(prn: &str) -> [(&'static str, ListRoleGrantsInput); 2] {
        [
            ("principal-only", by_principal(prn)),
            (
                "principal + Root scope",
                ListRoleGrantsInput {
                    scope_prn: Some(root_prn().canonical()),
                    ..by_principal(prn)
                },
            ),
        ]
    }

    /// SMA-649 L1–L3, AC15: a forged region or organization slot on the principal filter answers
    /// `PrnMismatch` on both read paths. Control: the canonical PRN lists the seeded Root grant on
    /// both paths, so the refusal cannot pass because `list` is broken for every input.
    #[tokio::test]
    async fn list_refuses_a_forged_principal_prn() {
        let (h, root_grant) = list_guard_harness();
        let actor = principal_prn(1);
        for (path, input) in on_both_paths(&principal_prn(0xab).canonical()) {
            assert!(h.svc.list(&actor, input).await.unwrap().contains(&root_grant), "control, {path}");
        }
        let random_org = Uuid::from_u128(0x0f49).to_string();
        let upper_uuid = Uuid::from_u128(0xab).to_string().to_uppercase();
        for (shape, forged) in [
            ("non-empty region", forged_principal(0xab, "eu-west-1", "")),
            ("org uuid 100 in the org slot", forged_principal(0xab, "", &Uuid::from_u128(100).to_string())),
            ("random org uuid in the org slot", forged_principal(0xab, "", &random_org)),
            ("both slots", forged_principal(0xab, "eu-west-1", &random_org)),
            ("upper-case uuid and a region", format!("prn:pgs:iam:eu-west-1::principal/{upper_uuid}")),
        ] {
            for (path, input) in on_both_paths(&forged) {
                assert_eq!(h.svc.list(&actor, input).await.unwrap_err(), TenancyError::PrnMismatch, "{shape}, {path}");
            }
        }
    }

    /// SMA-649 L4, AC16: an unknown principal uuid answers `NotFound` on both read paths, not an
    /// empty OK list.
    #[tokio::test]
    async fn list_answers_not_found_for_an_unknown_principal() {
        let (h, _root_grant) = list_guard_harness();
        for (path, input) in on_both_paths(&principal_prn(3).canonical()) {
            assert_eq!(h.svc.list(&principal_prn(1), input).await.unwrap_err(), TenancyError::NotFound, "{path}");
        }
    }

    /// SMA-649 L5, AC17: the canonical PRN with an upper-case uuid is still correct, on both
    /// read paths. The guard compares canonical forms, never the raw request string.
    #[tokio::test]
    async fn list_accepts_an_upper_case_uuid_in_a_correct_principal_prn() {
        let (h, root_grant) = list_guard_harness();
        let upper = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0xab).to_string().to_uppercase());
        assert_ne!(upper, principal_prn(0xab).canonical(), "the uuid must contain letters, or the case changes nothing");
        for (path, input) in on_both_paths(&upper) {
            assert!(h.svc.list(&principal_prn(1), input).await.unwrap().contains(&root_grant), "{path}");
        }
    }

    /// SMA-649 L9: the guard runs before `Page::new`. On the query path with `limit` 201, a
    /// forged PRN answers `PrnMismatch` and an unknown uuid `NotFound`; the canonical PRN still
    /// answers `InvalidPagination`, so the page check itself still runs.
    #[tokio::test]
    async fn list_refuses_a_forged_principal_prn_before_the_page_check() {
        let (h, _root_grant) = list_guard_harness();
        let too_big = |prn: String| ListRoleGrantsInput {
            scope_prn: Some(root_prn().canonical()),
            limit: Some(201),
            ..by_principal(&prn)
        };
        let actor = principal_prn(1);
        assert_eq!(h.svc.list(&actor, too_big(forged_principal(0xab, "eu-west-1", ""))).await.unwrap_err(), TenancyError::PrnMismatch);
        assert_eq!(h.svc.list(&actor, too_big(principal_prn(3).canonical())).await.unwrap_err(), TenancyError::NotFound);
        assert_eq!(h.svc.list(&actor, too_big(principal_prn(0xab).canonical())).await.unwrap_err(), TenancyError::InvalidPagination);
    }

    /// SMA-649 L7, L8, AC18: the actor's own uuid with a forged region is NOT a self listing (the
    /// canonical forms differ), so an actor with no grant gets `Forbidden`, before the lookup. The
    /// actor's canonical PRN is a self listing and still lists (empty here).
    #[tokio::test]
    async fn list_with_a_forged_own_principal_prn_is_not_self() {
        let h = list_harness(FakeAuthorizer::default());
        let actor = principal_prn(1);
        let err = h.svc.list(&actor, by_principal(&forged_principal(1, "eu-west-1", ""))).await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert!(h.svc.list(&actor, by_principal(&actor.canonical())).await.unwrap().is_empty());
    }
}
