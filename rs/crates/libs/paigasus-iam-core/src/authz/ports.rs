// SPDX-License-Identifier: Apache-2.0

//! Hexagonal ports (traits) for authorization (ADR-0013): the pure core depends on these
//! abstractions, not on the eventual Postgres/cache/audit adapters (ADR-0005). Later M3
//! tasks provide the service-crate implementations.

use super::model::{AccessRequest, AuthzDecisionEvent, AuthzError, Decision, EntitySlice, PolicyDocument, PutOutcome, Role, RoleGrant, RoleGrantFilter};
use super::reconcile::{RoleOutcome, StarterPolicyOutcome};
use crate::ports::Transaction;
use crate::tenancy::OrganizationId;
use crate::value::PrincipalId;
use async_trait::async_trait;
use paigasus_kernel::Prn;
use uuid::Uuid;

/// Decides one [`AccessRequest`] and returns its [`Decision`]. The service-facing entry
/// point that wraps the pure `authz::engine::PolicyEngine` with whatever policy/entity
/// loading and caching an adapter needs.
#[async_trait]
pub trait Authorizer: Send + Sync {
    async fn is_authorized(&self, req: &AccessRequest) -> Result<Decision, AuthzError>;

    /// Decides like [`Authorizer::is_authorized`] but writes nothing to the audit sink, on a
    /// miss or on a cached deny (SMA-802). The `AuthorizeAudited` handler writes its own
    /// audit row, so the adapter must not write a second one. The default body calls
    /// `is_authorized`, so a fake with no audit sink needs no override.
    async fn decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.is_authorized(req).await
    }

    /// Decides like [`Authorizer::decide_unaudited`], and also bypasses the decision cache: it
    /// neither reads nor writes a cached decision, and it writes nothing to the audit sink. For
    /// a filter that only shapes an answer and is not an enforcement point (the MCP server list
    /// of `GetCompiledToolPolicies`). A cached Allow is never audited again, so a filter that
    /// wrote the cache would hide the audit event of a later enforced call by the same principal.
    /// The default body calls `decide_unaudited`, so a fake with no cache needs no override.
    async fn decide_uncached_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.decide_unaudited(req).await
    }
}

/// Persistence port for authored Cedar policies/templates ([`PolicyDocument`]).
#[async_trait]
pub trait PolicyStore: Send + Sync {
    /// One repeatable-read txn (impl detail) — every document is a consistent snapshot.
    async fn list_all(&self) -> Result<Vec<PolicyDocument>, AuthzError>;
    /// Validates; rejects system-owned documents.
    async fn put(&self, doc: &PolicyDocument) -> Result<(), AuthzError>;
    /// Rejects system-owned documents.
    async fn delete(&self, policy_id: &str) -> Result<(), AuthzError>;
    /// Txn-scoped twin of [`PolicyStore::put`] (SMA-446, Slice B Task B5 — the
    /// `PolicyService::put` reference pattern, copying `RoleGrantStore::grant_in`'s posture):
    /// validates and writes `doc` on the caller's own `tx`. A same-content unique-violation
    /// race absorbs into [`PutOutcome::AbsorbedIdempotent`] via an internal SAVEPOINT (only
    /// the savepoint rolls back, never the caller's outer `tx`) rather than the pre-Slice-B
    /// posture of aborting the whole transaction and re-reading on a fresh connection; a
    /// different-content race still surfaces as `AuthzError::Conflict`. Deliberately never
    /// bumps the policy generation counter itself — the caller bumps it once, post-commit,
    /// via `PolicyGenBumper`, and only when the outcome is `Inserted`/`Updated` (never for
    /// `AbsorbedIdempotent` — the winning writer already bumped it for this row).
    async fn put_in(&self, tx: &dyn Transaction, doc: &PolicyDocument) -> Result<PutOutcome, AuthzError>;
    /// Txn-scoped twin of [`PolicyStore::delete`]: deletes `policy_id` on the caller's own
    /// `tx`, returning whether a row actually existed to delete — mirrors
    /// [`RoleGrantStore::revoke_in`]'s idempotent-DELETE posture (the caller only
    /// enqueues/records/bumps when this is `true`). Deliberately never bumps the generation
    /// counter itself, same reasoning as [`PolicyStore::put_in`].
    async fn delete_in(&self, tx: &dyn Transaction, policy_id: &str) -> Result<bool, AuthzError>;
    async fn policy_gen(&self) -> Result<u64, AuthzError>;
    async fn bump_policy_gen(&self) -> Result<u64, AuthzError>;
}

/// Persistence port for materialized [`RoleGrant`]s.
#[async_trait]
pub trait RoleGrantStore: Send + Sync {
    /// Inserts the grant row and bumps the policy generation counter.
    async fn grant(&self, g: &RoleGrant) -> Result<(), AuthzError>;
    /// Deletes the grant in a one-shot transaction.
    ///
    /// Does not run the [`LastAdminGuard`]. A production caller must run the guard first. It has
    /// no production caller today.
    async fn revoke(&self, id: Uuid) -> Result<(), AuthzError>;
    /// Txn-scoped twin of [`RoleGrantStore::grant`] (SMA-446, Slice B — the
    /// `RoleService::grant` reference pattern): inserts the row on the caller's own `tx`,
    /// deliberately WITHOUT bumping the policy generation counter — the caller bumps it
    /// itself, once, as an awaited POST-COMMIT step via `PolicyGenBumper`, mirroring
    /// `Outbox::enqueue`/`AuditLog::record`'s in-txn posture.
    async fn grant_in(&self, tx: &dyn Transaction, g: &RoleGrant) -> Result<(), AuthzError>;
    /// Txn-scoped twin of [`RoleGrantStore::revoke`]: deletes the row on the caller's own
    /// `tx`, returning whether a row actually existed to delete — the caller only
    /// enqueues/records/bumps when this is `true`; `false` is an idempotent no-op (mirrors
    /// `revoke`'s own idempotent-DELETE posture). Deliberately never bumps the generation
    /// counter itself, same reasoning as [`RoleGrantStore::grant_in`].
    ///
    /// Does not run the [`LastAdminGuard`]. A production caller must run the guard first, on the
    /// same transaction.
    async fn revoke_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, AuthzError>;
    /// Every grant. A row that this version cannot read is an error.
    async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError>;
    /// The grants for a compile with exactly `policies` (SMA-1073). An implementation can leave out a
    /// grant with a scope kind of a later version, but only when this cannot widen a right under
    /// `policies`. Only the policy load uses it. Every other read must fail on such a row: a grant
    /// that the caller does not see is a grant that nobody checked.
    async fn list_for_compile(&self, policies: &[PolicyDocument]) -> Result<Vec<RoleGrant>, AuthzError> {
        let _ = policies;
        self.list_all().await
    }
    async fn list_by_principal(&self, p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError>;
    /// Looks up a single grant by id — `None` if it was never granted or has since been
    /// revoked. `RoleService::revoke` (SMA-444 Task 17) uses this to resolve the grant's
    /// `GrantScope` before authorizing the revoke itself against it.
    async fn find(&self, id: Uuid) -> Result<Option<RoleGrant>, AuthzError>;
}

/// Reports if a revoke removes the last admin of a node (SMA-932), or the last platform administrator
/// (SMA-1120). The caller refuses. A separate port, not a [`RoleGrantStore`] method: that trait has many
/// implementations, most of them test fakes.
///
/// # Root
///
/// For `platform_admin` at Root, a principal counts when it is an active user and has a linked external
/// identity, so that a person can sign in with it. A service account does not count. The answer is `true`
/// when the holder of the grant is active and no OTHER principal counts.
///
/// A future call that disables, archives or deletes a user must ask this guard, because it can remove the
/// last platform administrator. No such call exists today.
///
/// Accepted limits:
/// - The count does not evaluate custom policies. A `forbid` can take the rights of an administrator who
///   counts.
/// - The unlink of an external identity does not ask this guard, because it is the way to contain a
///   compromised account.
#[async_trait]
pub trait LastAdminGuard: Send + Sync {
    /// Locks the node of `grant` until `tx` ends, or takes the platform access lock at Root (the lock of
    /// [`PlatformAccessGuard`]). Then reports if the revoke of `grant` removes the last active holder of
    /// its role at that node, or the last platform administrator.
    ///
    /// The lock lasts until `tx` commits or ends. The caller must delete the grant on the same
    /// `tx`, so a second revoke waits for the first one and then counts again.
    ///
    /// Returns `false` for:
    /// - a role that is not the admin role of the node kind of the grant (see
    ///   `authz::roles::is_admin_role_at`),
    /// - a grant or a node that no longer exists,
    /// - a holder that is not active, because its grant does not remove an active admin.
    ///
    /// Needs READ COMMITTED, which is the database default. Under REPEATABLE READ the count
    /// uses the old snapshot and misses a commit that the lock waited for.
    async fn removes_last_admin_in(&self, tx: &dyn Transaction, grant: &RoleGrant) -> Result<bool, AuthzError>;
}

/// What decides if a principal can manage policies: every stored policy, the role grants of that
/// principal, and each grant that collides with a stored row.
#[derive(Debug, Clone, Default)]
pub struct PlatformAccess {
    pub policies: Vec<PolicyDocument>,
    pub caller_grants: Vec<RoleGrant>,
    /// The grants of any principal whose linked policy id `grant:<uuid>` is the id of a row in
    /// `policies`. The policy load cannot link such a grant beside the row.
    pub row_grants: Vec<RoleGrant>,
}

/// Puts the changes that can take away the control of the platform in series (SMA-1120): a policy
/// change, and the revoke of `platform_admin` at Root ([`LastAdminGuard`] takes the same lock). A
/// separate port, for the reason that [`LastAdminGuard`] gives: [`PolicyStore`] has many fakes.
#[async_trait]
pub trait PlatformAccessGuard: Send + Sync {
    /// Takes the platform access lock until `tx` ends. Then reads all policies, all grants of `caller`,
    /// and each grant whose linked id is the id of a row, in new statements on `tx`. It must be the first lock of `tx`. Needs READ COMMITTED,
    /// which is the database default.
    ///
    /// The wait is bounded, here and for each later lock of `tx`: a lock that is not free in time is
    /// [`AuthzError::LockTimeout`]. Without the bound, one holder that waits for a row would stop every
    /// policy change and every revoke at Root.
    ///
    /// The result leaves out a policy row and a grant that this version cannot read.
    async fn lock_and_load_in(&self, tx: &dyn Transaction, caller: &PrincipalId) -> Result<PlatformAccess, AuthzError>;
}

/// Deletes the grants at the agents of one organization for one principal (SMA-1073).
/// `MembershipService::detach` calls it when the organization membership ends. A separate port, for
/// the reason that [`LastAdminGuard`] gives.
#[async_trait]
pub trait AgentGrantRemover: Send + Sync {
    /// Deletes on the caller's own `tx`, and returns exactly the grants that this call deleted. The
    /// caller writes one event and one audit entry for each, and bumps the policy generation after the
    /// commit. `agent_user` is no admin role, so there is no [`LastAdminGuard`] to run.
    async fn remove_agent_grants_in(&self, tx: &dyn Transaction, principal: &PrincipalId, org: &OrganizationId) -> Result<Vec<RoleGrant>, AuthzError>;
}

/// Read port: role grants that match a [`RoleGrantFilter`] (SMA-676 D2), ordered by
/// `principal_id`, then `id`, with `limit`/`offset` applied after the order (D6). A separate
/// port, not a new [`RoleGrantStore`] method: that trait has eleven implementations, ten of
/// them test fakes that would gain a method nothing calls — the rule
/// [`SystemPolicyReconciler`] records.
#[async_trait]
pub trait RoleGrantQuery: Send + Sync {
    async fn find(&self, f: &RoleGrantFilter, limit: u64, offset: u64) -> Result<Vec<RoleGrant>, AuthzError>;
}

/// Loads the minimal [`EntitySlice`] needed to decide one request (principal, resource,
/// ancestor chain, synthetic `Root`).
#[async_trait]
pub trait EntitySliceLoader: Send + Sync {
    async fn load(&self, resource: &Prn, principal: &Prn) -> Result<EntitySlice, AuthzError>;
    async fn entity_gen(&self) -> Result<u64, AuthzError>;
}

/// Caches previously-computed [`Decision`]s, keyed by the adapter's own cache-key scheme
/// (e.g. request + policy/entity generation).
#[async_trait]
pub trait DecisionCache: Send + Sync {
    async fn get(&self, key: &str) -> Option<Decision>;
    async fn put(&self, key: &str, decision: &Decision);
}

/// Records an [`AuthzDecisionEvent`] for audit.
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn record(&self, ev: &AuthzDecisionEvent);
}

/// Boot-only reconciliation of the code-owned starter policy set (SMA-477 D5). Deliberately
/// NOT a [`PolicyStore`] method: `PolicyStore` has seven implementations, six of which are test
/// fakes on the request path that would gain a method nothing calls.
#[async_trait]
pub trait SystemPolicyReconciler: Send + Sync {
    /// Converge the persisted row for `doc.policy_id` to `doc`, stamping `revision`, and report
    /// what happened. Writes nothing when the outcome is
    /// [`StarterPolicyOutcome::Unchanged`] or [`StarterPolicyOutcome::StaleBinary`] — including
    /// a `StaleBinary` whose `provenance_ok` is `false`: this binary reports the divergence but
    /// must not repair it, or convergence stops being monotonic. Bumps `policy_gen`
    /// best-effort, and only when policy CONTENT changed.
    ///
    /// It also writes nothing when the outcome is [`StarterPolicyOutcome::OperatorAuthored`]:
    /// the row is an operator's policy at a starter id, and the caller refuses to boot.
    async fn reconcile_system(&self, doc: &PolicyDocument, revision: u32) -> Result<StarterPolicyOutcome, AuthzError>;
    /// Ids of persisted rows at the ids of `docs` that classify as
    /// [`StarterPolicyOutcome::OperatorAuthored`] against their code-defined document at
    /// `revision`. Read-only. Boot calls it BEFORE it writes any starter row, so a refusal by this
    /// pre-scan writes no policy row. Boot also calls it for one row whose `reconcile_system`
    /// failed, to prove that the stored row is not an operator's policy. A refusal in the loop
    /// does not have the no-write guarantee: other starter rows can converge before boot fails.
    /// Sorted ascending by id, so the error message is stable.
    async fn operator_authored_starter_ids(&self, docs: &[PolicyDocument], revision: u32) -> Result<Vec<String>, AuthzError>;
    /// Ids of persisted `system = true` rows NOT in `known` — retired starter policies that
    /// nothing can now delete ([`PolicyStore::delete`] refuses a system row). Reported, never
    /// removed: a safe retirement path has its own ordering constraints and is out of scope.
    /// Sorted ascending by id: boot logs one line per orphan, and an unstable order would
    /// reshuffle those lines run to run.
    async fn orphaned_system_policy_ids(&self, known: &[&str]) -> Result<Vec<String>, AuthzError>;
    /// Every persisted `policy_id`, captured once before reconciliation so boot can tell a
    /// SURVIVABLE convergence failure (the row exists and still governs) from a FATAL seeding
    /// failure (the row is missing, so the compiled snapshot would be incomplete) — SMA-477 D12.
    async fn existing_policy_ids(&self) -> Result<Vec<String>, AuthzError>;
}

/// Boot-only reconciliation of the code-defined system role catalog (SMA-477 D7). Symmetric to
/// [`SystemPolicyReconciler`] so `reconcile_starter` is fully fakeable without a database.
///
/// No fingerprint and no audit: these columns are introspectable-only — nothing parses them
/// back at runtime (the `role_key -> Role` lookup is always code-defined), so there is no
/// operator-edit story worth preserving and no security-relevant content to record.
#[async_trait]
pub trait SystemRoleReconciler: Send + Sync {
    async fn reconcile_role(&self, role: &Role) -> Result<RoleOutcome, AuthzError>;
    /// Keys of persisted `system = true` rows NOT in `known` — retired roles. Reported, never
    /// removed (same posture, and same out-of-scope retirement path, as
    /// [`SystemPolicyReconciler::orphaned_system_policy_ids`]).
    ///
    /// Sorted ascending by key, for the same reason its policy twin is: boot logs one line per
    /// orphan, and an unstable order would reshuffle those lines run to run.
    async fn orphaned_system_role_keys(&self, known: &[&str]) -> Result<Vec<String>, AuthzError>;
    /// Every persisted `role.key`, captured once before reconciliation — the exact twin of
    /// [`SystemPolicyReconciler::existing_policy_ids`], and load-bearing for the same reason:
    /// boot must tell a SURVIVABLE convergence failure (the row exists; its columns are
    /// introspectable-only, so stale ones cost nothing for one boot) from a FATAL seeding
    /// failure. A missing `role` row is not cosmetic — `role_grant.role_key` carries an FK to it
    /// (`fk_role_grant_role`), so a replica that booted past a failed INSERT fails the first
    /// bootstrap-admin grant with a raw foreign-key violation at authentication time instead of
    /// refusing to start.
    async fn existing_role_keys(&self) -> Result<Vec<String>, AuthzError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time proof the authz ports are object-safe (injected as trait objects).
    #[allow(dead_code)]
    fn assert_object_safe(_: &dyn Authorizer, _: &dyn PolicyStore, _: &dyn RoleGrantStore, _: &dyn EntitySliceLoader, _: &dyn DecisionCache, _: &dyn AuditSink) {}

    #[allow(dead_code)]
    fn assert_guards_object_safe(_: &dyn LastAdminGuard, _: &dyn PlatformAccessGuard) {}

    #[allow(dead_code)]
    fn assert_reconciler_object_safe(_: &dyn SystemPolicyReconciler, _: &dyn SystemRoleReconciler) {}

    #[allow(dead_code)]
    fn assert_query_object_safe(_: &dyn RoleGrantQuery, _: &dyn crate::ports::MembershipListQuery) {}
}
