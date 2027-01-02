// SPDX-License-Identifier: Apache-2.0

//! Hexagonal ports (traits) the service's adapters implement. Kept in the pure core so
//! use cases depend on abstractions, not on SeaORM/axum (ADR-0005).

use crate::api_key::{ApiKey, ApiKeyId};
use crate::audit::{AuditEntry, AuditFilter, AuditPage};
use crate::authn::{AuthnError, ExternalIdentity, Issuer, Jkt, ProofDefect, TokenScheme, ValidatedClaims};
use crate::authz::model::RoleGrant;
use crate::domain_event::DomainEvent;
use crate::invitation::{Invitation, InvitationLink, LinkHash};
use crate::list_sort::{ApiKeySortField, ListQuery, NodeSortField, ServiceAccountSortField, Sort, UserSortField};
use crate::principal::{Principal, PrincipalKind, PrincipalStatus};
use crate::service_account::{ServiceAccount, ServiceAccountRecord};
use crate::tenancy::{Membership, NodeStatus, Organization, OrganizationId, Project, ProjectId, Slug, Team, TeamId, TenancyNodeRef};
use crate::user::User;
use crate::value::{Email, PrincipalId, Stamp};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Kinds of uniqueness conflicts a repository can report (D7: never surface raw backend text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    SlugTaken,
    DuplicateMembership,
    EmailTaken,
    ExternalIdentityExists,
    ServiceAccountNameTaken,
    ApiKeyHashCollision,
    /// A live or dead invitation exists for the email and the node (SMA-930). The service maps
    /// it to `invitation-already-exists`.
    InvitationExists,
    /// A tool policy version write lost a race or skipped a version (SMA-774). The service maps
    /// it to `tool-policy-version-conflict`.
    ToolPolicyVersion,
    Other,
}

/// Kinds of precondition failures a repository can report (in-txn guards, D8/D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreconditionKind {
    ParentArchived,
    NodeArchived,
    MissingOrgMembership,
}

/// Persistence errors, source-preserving. The adapter maps its backend error (e.g. SeaORM
/// `DbErr`) into these; the core never imports the backend.
#[derive(Debug, thiserror::Error)]
pub enum RepositoryError {
    #[error("conflict: {0:?}")]
    Conflict(ConflictKind),
    #[error("not found")]
    NotFound,
    #[error("prn does not match stored resource")]
    PrnMismatch,
    #[error("precondition failed: {0:?}")]
    Precondition(PreconditionKind),
    /// A lock was not free within the lock timeout of the transaction (SMA-1120). The transaction is
    /// aborted and changed nothing. The same call can pass later. Only `Outbox::enqueue` and
    /// `AuditLog::record` raise it.
    #[error("a lock was not free in time")]
    LockTimeout,
    #[error("backend error")]
    Backend(#[from] Box<dyn std::error::Error + Send + Sync>),
}

/// A tenancy node together with its effective status (own status folded with ancestors, D1/D10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeView<T> {
    pub node: T,
    pub effective_status: NodeStatus,
}

/// A mutation's result plus whether it actually changed anything (SMA-606 D1).
///
/// `changed == false` is a no-op: SMA-440 D5 established that a write changing no stored
/// value must not restamp, and SMA-606 extends that to "and must not emit" — the service
/// skips the outbox and audit writes, exactly as `ApiKeyService::revoke` gates on
/// `revoke_in`'s bool. The post-commit generation bump still runs, because cache
/// invalidation is a separate concern from audit correctness (SMA-440 D5, preserved).
///
/// A named struct rather than a `(T, bool)` tuple: `.changed` states intent at the ten
/// implementations that construct it and the two services that read it, where `.1` would
/// not. The fields are public because ten implementations set them by hand — an accessor
/// would not make a wrong `changed` any less wrong. The control is behavioural, not
/// structural (spec Testing case 2).
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutated<T> {
    pub value: T,
    pub changed: bool,
}

/// A persisted membership row (D5: plain UUIDv7 id, no PRN).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipRecord {
    pub id: Uuid,
    pub principal_prn: String,
    pub node_prn: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<PrincipalId>,
}

/// Persistence port for user-principals.
#[async_trait]
pub trait PrincipalRepository: Send + Sync {
    async fn create_user(&self, principal: &Principal, user: &User) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`PrincipalRepository::create_user`] (SMA-446, Slice B Task B7 —
    /// the `CreateUser::execute` reference pattern, copying `RoleGrantStore::grant_in`'s
    /// posture): inserts the principal + user row pair on the caller's own `tx`. A
    /// duplicate-email unique-violation surfaces here exactly like `create_user`'s own
    /// (`Conflict(ConflictKind::EmailTaken)`) — the caller's UoW then rolls the whole
    /// transaction back without ever reaching `Outbox::enqueue`, so no `iam.principal.created`
    /// event is emitted for a create that never actually committed.
    async fn create_user_in(&self, tx: &dyn Transaction, principal: &Principal, user: &User) -> Result<(), RepositoryError>;
    async fn find_user(&self, id: &PrincipalId) -> Result<Option<(Principal, User)>, RepositoryError>;
    async fn find_principal(&self, id: &PrincipalId) -> Result<Option<Principal>, RepositoryError>;
}

/// Persistence port for external (IdP) identities linked to a principal.
#[async_trait]
pub trait ExternalIdentityRepository: Send + Sync {
    async fn find_by_issuer_subject(&self, issuer: &Issuer, subject: &str) -> Result<Option<ExternalIdentity>, RepositoryError>;
    /// One transaction spanning principal + user + external_identity (D9).
    async fn provision(&self, principal: &Principal, user: &User, identity: &ExternalIdentity) -> Result<(), RepositoryError>;
}

/// A user with its principal status and its external identities, in `(created_at, id)` order
/// (SMA-712). The read model of the operator identity-link calls.
#[derive(Debug, Clone, PartialEq)]
pub struct UserWithIdentities {
    pub user: User,
    pub status: PrincipalStatus,
    pub identities: Vec<ExternalIdentity>,
}

/// The two emails of one email change (SMA-712). `old` comes from the row that the transaction
/// locked, never from an earlier read, so each audit record names the correct old email.
///
/// `old` is the raw stored string, not an [`Email`]. A hand-edited row can hold a value that
/// `Email::parse` refuses, and `ChangeUserEmail` is the call that repairs such a row. So the
/// change must accept that value and record it as it is (SMA-712 code review F6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailChange {
    pub old: String,
    pub new: Email,
}

/// The narrow port of the operator identity-link calls (SMA-712 spec 6.2). It is separate from
/// [`ExternalIdentityRepository`], which stays read-and-provision only on the authentication
/// path. Every read that decides an audit value or a no-op happens inside the caller's
/// transaction.
///
/// **The stored-PRN rule (SMA-649, SMA-712 code review F1).** A method that takes a user
/// `PrincipalId` from the caller loads the principal by uuid and compares the stored
/// `principal.prn` byte for byte with `id.canonical()`. An absent principal is `None` (the
/// service answers `not-found`). A different PRN, for example one with a region or an
/// organization slot, is `Err(PrnMismatch)`. Every `PrincipalId` that a method RETURNS is built
/// from the stored `principal.prn`, never from the caller's value or from a bare uuid.
#[async_trait]
pub trait IdentityLinkStore: Send + Sync {
    /// The user with this exact email, or `None` when no USER has it.
    async fn find_user_by_email(&self, email: &Email) -> Result<Option<UserWithIdentities>, RepositoryError>;
    /// The users whose match key (`lower(email COLLATE "C")`, see `Email::match_key`) is `email_key`,
    /// at most `limit`, in principal id order. SMA-930: a lookup that finds no exact match reads
    /// two rows to tell one match from several.
    async fn find_users_by_email_key(&self, email_key: &str, limit: u64) -> Result<Vec<UserWithIdentities>, RepositoryError>;
    /// Applies the stored-PRN rule, then locks the `"user"` row FOR SHARE, and returns the stored
    /// `PrincipalId`. `None` when the principal is not a user (unknown id, or a service account).
    /// It does not read the email, so a stored email that does not parse does not block it.
    async fn lock_user_in(&self, tx: &dyn Transaction, id: &PrincipalId) -> Result<Option<PrincipalId>, RepositoryError>;
    /// The identity with this `(issuer, subject)`, or `None`.
    async fn find_identity_in(&self, tx: &dyn Transaction, issuer: &Issuer, subject: &str) -> Result<Option<ExternalIdentity>, RepositoryError>;
    /// Inserts the link. `Conflict(ExternalIdentityExists)` on the unique constraint.
    async fn link_in(&self, tx: &dyn Transaction, identity: &ExternalIdentity) -> Result<(), RepositoryError>;
    /// Deletes the identity only when it belongs to `user`, and returns the deleted row. `None`
    /// when no row matched.
    async fn unlink_in(&self, tx: &dyn Transaction, user: &PrincipalId, identity_id: Uuid) -> Result<Option<ExternalIdentity>, RepositoryError>;
    /// Applies the stored-PRN rule, locks the `"user"` row FOR UPDATE, then updates the email and
    /// `updated_at` when the email differs. `changed == false` is the no-op. `None` when the
    /// principal is not a user. `Conflict(EmailTaken)` when another user has the email. The old
    /// stored value need not parse as an [`Email`] (see [`EmailChange`]).
    async fn change_email_in(&self, tx: &dyn Transaction, user: &PrincipalId, email: &Email, now: DateTime<Utc>) -> Result<Option<Mutated<EmailChange>>, RepositoryError>;
    /// The user as the transaction sees it now, for the `ChangeUserEmail` response.
    async fn user_view_in(&self, tx: &dyn Transaction, id: &PrincipalId) -> Result<Option<UserWithIdentities>, RepositoryError>;
}

/// The sort key of a user search hit: the folded value of the sort column, then the stored PRN.
/// Both compare in byte order, so the keyset cursor is stable (SMA-928, SMA-1134).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSortKey {
    /// The folded display name or the folded email, as the sort of the query selects.
    pub value: String,
    pub prn: String,
}

/// One user in a search result. `email` is a `String`, not an [`Email`]: a hand-edited row with an
/// email that does not parse must not break the list (the SMA-712 F6 rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub principal_id: PrincipalId,
    pub email: String,
    pub display_name: String,
    pub status: PrincipalStatus,
}

/// A user and the key the next page continues after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSearchHit {
    pub user: UserSummary,
    pub key: UserSortKey,
}

/// A user search. `scope` is a node the caller already resolved to its STORED form. `text` is
/// trimmed, not escaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSearchQuery {
    pub text: String,
    pub scope: Option<TenancyNodeRef>,
    pub after: Option<UserSortKey>,
    pub limit: u64,
    /// `after` holds a value of this sort.
    pub sort: Sort<UserSortField>,
}

/// A batch read of users by PRN. `prns` holds 1..=200 distinct principal PRNs. `scope` is a
/// node the caller already resolved to its STORED form, as in `UserSearchQuery`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserBatchQuery {
    pub prns: Vec<PrincipalId>,
    pub scope: Option<TenancyNodeRef>,
}

/// Read port for the user directory (SMA-928). A hit is a USER; service accounts never match.
/// With a scope, a user matches when it holds a membership OR a node role grant on the scope node
/// or on any node below it. A Root grant never matches a node scope.
/// A user appears once, however many memberships it has. Order: `(value, prn)` in byte order, in the
/// direction of `UserSearchQuery::sort`.
#[async_trait]
pub trait UserDirectory: Send + Sync {
    async fn search(&self, query: &UserSearchQuery) -> Result<Vec<UserSearchHit>, RepositoryError>;
    /// One `UserSummary` for each PRN in `query.prns` that is a USER (never a service account)
    /// in scope and whose stored `principal.prn` equals `PrincipalId::canonical()`. Every other
    /// PRN is left out with no error. The order is not defined.
    async fn get_many(&self, query: &UserBatchQuery) -> Result<Vec<UserSummary>, RepositoryError>;
    /// The candidates of a member lookup (SMA-974), in ONE query. A candidate is a USER in `org`
    /// (a membership or a role grant on the organization or below it) whose email is `email`, or
    /// whose match key (`lower(email COLLATE "C")`) is `email_key`. The exact email comes first.
    /// At most two rows come back, enough to tell one match from several. A user outside `org`
    /// is never read, so the other organizations cannot change the result.
    async fn find_for_lookup(&self, org: &OrganizationId, email: &str, email_key: &str) -> Result<Vec<UserSummary>, RepositoryError>;
}

/// Persistence port for organizations.
#[async_trait]
pub trait OrganizationRepository: Send + Sync {
    /// One transaction: org + auto-provisioned default team (ADR-0014) + the creating
    /// principal's `org_admin` owner grant, scoped to the new org (spec D8) — a grant is a
    /// policy change, so implementations must also bump `policy_gen` (in addition to the
    /// usual `entity_gen` bump every tenancy mutation gets).
    /// `stamp` also stamps rows this method writes that are not entities — the owner grant.
    async fn create(&self, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, stamp: &Stamp) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`OrganizationRepository::create`] (SMA-606 D1): writes the org, its
    /// default team and the owner grant on the caller's own `tx`, so the service can enqueue
    /// the outbox rows and audit entries in the same transaction. Does **not** bump any
    /// generation — that moves to the service, post-commit, through
    /// [`EntityGenBumper`]/[`PolicyGenBumper`] (D7).
    async fn create_in(&self, tx: &dyn Transaction, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, stamp: &Stamp) -> Result<(), RepositoryError>;
    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Organization>>, RepositoryError>;
    /// The order is `q.sort`, then id in the same direction. The default is `created_at`, id
    /// (rule 9). `q.text` matches the name or the slug as a substring, without case.
    async fn list(&self, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Organization>>, RepositoryError>;
    /// In-txn guard: NotFound if missing; Precondition(NodeArchived) if own status archived.
    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError>;
    /// Txn-scoped twin of [`OrganizationRepository::rename`]. `Mutated::changed` is `false`
    /// when every supplied field already equalled the stored one — the SMA-440 D5 no-op — and
    /// the caller then writes no event and no audit entry (SMA-606 D2).
    async fn rename_in(&self, tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError>;
    /// Sets own status (D10). Idempotent: no-op (updated_at untouched) when already `status`.
    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError>;
    /// Txn-scoped twin of [`OrganizationRepository::set_status`]. `Mutated::changed` is
    /// `false` for the idempotent case (already at `status`).
    async fn set_status_in(&self, tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError>;
}

/// Persistence port for teams.
#[async_trait]
pub trait TeamRepository: Send + Sync {
    /// In-txn guards (D8): org row locked FOR SHARE; NotFound if org missing;
    /// Precondition(ParentArchived) if org effectively archived.
    async fn create(&self, team: &Team, stamp: &Stamp) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`TeamRepository::create`] (SMA-606 D1): writes the team on the
    /// caller's own `tx`, so the service can enqueue the outbox rows and audit entries in the
    /// same transaction. Does **not** bump any generation — that moves to the service,
    /// post-commit, through [`EntityGenBumper`] (D7).
    async fn create_in(&self, tx: &dyn Transaction, team: &Team, stamp: &Stamp) -> Result<(), RepositoryError>;
    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Team>>, RepositoryError>;
    /// Sort and filter as [`OrganizationRepository::list`].
    async fn list_by_org(&self, org: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Team>>, RepositoryError>;
    /// Guard: Precondition(NodeArchived) if team is EFFECTIVELY archived (own or org).
    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Team>, RepositoryError>;
    /// Txn-scoped twin of [`TeamRepository::rename`]. `Mutated::changed` is `false`
    /// when every supplied field already equalled the stored one — the SMA-440 D5 no-op — and
    /// the caller then writes no event and no audit entry (SMA-606 D2).
    async fn rename_in(&self, tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Team>>, RepositoryError>;
    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Team>, RepositoryError>;
    /// Txn-scoped twin of [`TeamRepository::set_status`]. `Mutated::changed` is
    /// `false` for the idempotent case (already at `status`).
    async fn set_status_in(&self, tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Team>>, RepositoryError>;
}

/// Persistence port for projects.
#[async_trait]
pub trait ProjectRepository: Send + Sync {
    /// In-txn guards: team+org locked FOR SHARE; NotFound if team missing; Precondition(ParentArchived)
    /// if team effectively archived; Backend if project.org != team.org (belt-and-braces, composite FK).
    async fn create(&self, project: &Project, stamp: &Stamp) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`ProjectRepository::create`] (SMA-606 D1): writes the project on
    /// the caller's own `tx`, so the service can enqueue the outbox rows and audit entries in
    /// the same transaction. Does **not** bump any generation — that moves to the service,
    /// post-commit, through [`EntityGenBumper`] (D7).
    async fn create_in(&self, tx: &dyn Transaction, project: &Project, stamp: &Stamp) -> Result<(), RepositoryError>;
    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Project>>, RepositoryError>;
    /// Sort and filter as [`OrganizationRepository::list`].
    async fn list_by_team(&self, team: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Project>>, RepositoryError>;
    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError>;
    /// Txn-scoped twin of [`ProjectRepository::rename`]. `Mutated::changed` is `false`
    /// when every supplied field already equalled the stored one — the SMA-440 D5 no-op — and
    /// the caller then writes no event and no audit entry (SMA-606 D2).
    async fn rename_in(&self, tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError>;
    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError>;
    /// Txn-scoped twin of [`ProjectRepository::set_status`]. `Mutated::changed` is
    /// `false` for the idempotent case (already at `status`).
    async fn set_status_in(&self, tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError>;
}

/// Persistence port for memberships.
#[async_trait]
pub trait MembershipRepository: Send + Sync {
    /// One transaction, all guards in-txn with FOR SHARE locks (D8, rule 8):
    /// principal exists + stored-prn byte-match (else NotFound / PrnMismatch);
    /// node exists + stored-prn byte-match; node effectively active (else Precondition(NodeArchived));
    /// team/project targets: org membership exists, locked (else Precondition(MissingOrgMembership));
    /// duplicate -> Conflict(DuplicateMembership).
    async fn attach(&self, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError>;
    /// Txn-scoped twin of [`MembershipRepository::attach`] (SMA-606 D1). The returned record
    /// carries the **stored** PRNs, which is what the caller must put in the event — never
    /// the caller's own input (D2's security corollary): this method byte-matches the
    /// supplied PRN against the stored one and answers `PrnMismatch`, and echoing the input
    /// would route a forged org slot straight past that check into the event stream.
    async fn attach_in(&self, tx: &dyn Transaction, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError>;
    async fn find(&self, id: Uuid) -> Result<Option<MembershipRecord>, RepositoryError>;
    /// NotFound if missing. Org memberships cascade: also deletes the principal's
    /// team/project memberships in that org, one transaction (rule 5).
    async fn detach(&self, id: Uuid) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`MembershipRepository::detach`], returning **every record it
    /// deleted** — the target row plus, for an org membership, each row the cascade removed
    /// (SMA-606 D6). The service holds only a `Uuid` and the `membership` table stores no PRN
    /// columns, so these records are the only place the cascaded PRNs exist; each becomes one
    /// audit entry and one event, all sharing the call's single correlation id.
    async fn detach_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Vec<MembershipRecord>, RepositoryError>;
    /// Filters on a bare uuid and confirms no PRN. Trusted callers only: the caller holds a
    /// `PrincipalId` that the server resolved, or the caller confirmed the supplied PRN against
    /// the stored principal before the call. Any other PRN from the wire goes through
    /// [`MembershipListQuery::list`], which confirms it against storage (SMA-649). Callers today:
    /// `principal_context::load_all_memberships` (server-resolved) and
    /// `agent_principals::user_in_org`. `standing` confirms the PRN against the stored-PRN rule
    /// (empty region and org slots), not against the stored row; see the call site.
    async fn list_by_principal_uuid_trusted(&self, principal: Uuid, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError>;
}

/// Which axis a membership listing reads: one principal's memberships, or one node's. The
/// principal arm carries the full `PrincipalId`, not a bare uuid, so the repository can
/// confirm the supplied PRN against the stored one (SMA-649).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipAxis {
    Principal(PrincipalId),
    Node(TenancyNodeRef),
}

/// Read port: the guarded wire membership listing (SMA-676 D8, SMA-649). A separate port, not a new
/// [`MembershipRepository`] method: that trait has six implementations, five of them test
/// fakes (the rule `authz::ports::SystemPolicyReconciler` records).
#[async_trait]
pub trait MembershipListQuery: Send + Sync {
    /// The listing that both transports use for every `ListMemberships` request. Order
    /// `created_at, id`, with `limit`/`offset` paging. Both axes confirm the supplied PRN
    /// against storage before any row is read: an absent principal or node answers
    /// `NotFound`, and a stored PRN that differs from the canonical form of the supplied PRN
    /// answers `PrnMismatch`. `kind = None` keeps every kind; `Some(kind)` keeps only
    /// memberships whose principal is of that kind.
    async fn list(&self, axis: &MembershipAxis, kind: Option<PrincipalKind>, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError>;
}

/// Mints new identities (UUIDv7 + PRN). Impure (clock + entropy) — hence a port.
pub trait IdGenerator: Send + Sync {
    fn new_principal_id(&self) -> PrincipalId;
    fn new_organization_id(&self) -> OrganizationId;
    fn new_team_id(&self, org: Uuid) -> TeamId;
    fn new_project_id(&self, org: Uuid) -> ProjectId;
    fn new_membership_id(&self) -> Uuid;
    fn new_external_identity_id(&self) -> Uuid;
    /// Service accounts are kind-agnostic `Principal`s (D16), so this mints the same
    /// `principal` PRN shape as [`IdGenerator::new_principal_id`].
    fn new_service_account_id(&self) -> PrincipalId;
    /// A bare UUIDv7 (API keys are not tenancy/authz resources, so no PRN wrapper).
    fn new_api_key_id(&self) -> ApiKeyId;
    /// A bare, ordered UUIDv7 (audit entries are not tenancy/authz resources, so no PRN
    /// wrapper) — the ordering backs newest-first / id-descending keyset paging in
    /// [`AuditLog::query`].
    fn new_audit_id(&self) -> Uuid;
    /// A bare UUIDv7 identifying an outbox row (SMA-446, Slice B) — mints the same shape as
    /// [`IdGenerator::new_audit_id`], no PRN wrapper (domain events are not tenancy/authz
    /// resources).
    fn new_event_id(&self) -> Uuid;
    /// A bare UUIDv7 correlating a [`DomainEvent`] with the audit-log entry (and any other
    /// artifacts) produced by the same mutation (SMA-446, Slice B).
    fn new_correlation_id(&self) -> Uuid;
    /// A bare UUIDv7 for a row of the model registry: a credential, a model or a grant (SMA-986).
    /// No PRN wrapper: these rows are not authz resources.
    fn new_model_record_id(&self) -> Uuid;
}

/// A source of the current time, truncated to microseconds so values round-trip through
/// Postgres `TIMESTAMPTZ` (µs resolution) bit-for-bit.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// Verifies a presented access token and extracts its claims.
#[async_trait]
pub trait Authenticator: Send + Sync {
    /// The pluggable port (ADR-0015). OIDC validator is the v1 impl. `scheme` decides the
    /// key-binding rule (SMA-700 § 4.3): `Bearer` refuses a bound token, `Dpop` requires one and
    /// returns its `cnf.jkt` in `ValidatedClaims::key_binding`.
    async fn authenticate(&self, token: &str, scheme: TokenScheme) -> Result<ValidatedClaims, AuthnError>;
}

/// The claims of a DPoP proof that passed checks 1-9 of SMA-700 § 4.4. `htu` stays a string: the
/// URL parse is in the application service, so this crate needs no `url` dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofClaims {
    pub jti: String,
    pub iat: i64,
    pub htm: String,
    pub htu: String,
}

/// The `jti` and `ath` of a follow-up proof, read with no signature check (SMA-700 § 4.8). The
/// follow-up relies on the digest of the bytes that `Introspect` verified, not on the signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowUpClaims {
    pub jti: String,
    pub ath: String,
}

/// The stateless checks of a DPoP proof (SMA-700 D2). The JOSE code is in the adapter
/// (`adapters/oidc/dpop.rs`), so the application service needs no JOSE crate.
pub trait DpopProofChecker: Send + Sync {
    /// Checks 1-9 of SMA-700 § 4.4 against the access token and the token's `cnf.jkt`.
    fn check(&self, proof: &str, token: &str, jkt: &Jkt) -> Result<ProofClaims, ProofDefect>;
    /// Checks 1 and 2 and the `jti` and `ath` part of check 7, with no signature check.
    fn follow_up_claims(&self, proof: &str) -> Result<FollowUpClaims, ProofDefect>;
    /// Check 8: `ath` is base64url, with no padding, of SHA-256 over the token's ASCII bytes.
    fn ath_matches(&self, ath: &str, token: &str) -> bool;
}

/// The replay key of one proof: the first 16 bytes of `blake3(jkt || 0x00 || jti)` (SMA-700
/// § 4.5). The application service derives it; the core has no hash dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProofKey(pub [u8; 16]);

/// One accepted proof for [`ReplayStore::record`] (SMA-700 § 4.5). `subject` and `jkt` are
/// 16-byte hashes, so the store holds no claim value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewProof {
    pub key: ProofKey,
    /// The first 16 bytes of `blake3(issuer || 0x00 || sub)`.
    pub subject: [u8; 16],
    /// The first 16 bytes of `blake3(jkt)`.
    pub jkt: [u8; 16],
    /// `iat + iat_window_secs`: the entry is live while `now <= expires_at`.
    pub expires_at: i64,
    /// `max(expires_at, now + 30)`: the follow-up ticket is live while `now <= follow_up_deadline`.
    pub follow_up_deadline: i64,
    /// `blake3` of the whole proof string, as received, with no trim.
    pub follow_up_digest: [u8; 32],
}

/// The answer of [`ReplayStore::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    Fresh,
    Replayed,
    /// A `jkt` or subject quota is full. `retry_after_secs` is the time until the oldest entry of
    /// that `jkt` or subject is removed (at least 1).
    QuotaExceeded {
        retry_after_secs: u32,
    },
    /// The global capacity is full. `entries` is the occupancy, for the `warn` line (D12).
    CapacityFull {
        entries: usize,
    },
}

/// The answer of [`ReplayStore::redeem_follow_up`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedeemOutcome {
    Redeemed,
    Refused,
}

/// The DPoP replay store (SMA-700 D3, § 4.5). Synchronous: the one adapter is in memory, and a
/// shared (Redis) adapter would change the port to async with it. Time comes only from `now`
/// (Unix seconds from the `Clock` port).
pub trait ReplayStore: Send + Sync {
    fn record(&self, entry: NewProof, now: i64) -> RecordOutcome;
    /// `Redeemed` only when the ticket of `key` is live, not used, and `proof_digest` equals the
    /// recorded digest. It then marks the ticket as used. A digest mismatch does not use it.
    fn redeem_follow_up(&self, key: ProofKey, proof_digest: [u8; 32], now: i64) -> RedeemOutcome;
}

/// Hashes and verifies API-key secrets. Non-async — a pure keyed-hash computation, not I/O.
/// The pepper is injected into the adapter (never into the core), so the port surface is
/// just the two operations: `hash` for HMAC-SHA-256(pepper, secret) at issuance time, and
/// `verify` for a constant-time comparison against the stored hash at authn time.
pub trait SecretHasher: Send + Sync {
    fn hash(&self, secret: &[u8]) -> Vec<u8>;
    fn verify(&self, secret: &[u8], expected: &[u8]) -> bool;
}

/// A source of API-key secret entropy. Non-async and getrandom-free at this layer (the core
/// stays getrandom-free per ADR-0005) — the adapter supplies the actual RNG.
pub trait KeyEntropy: Send + Sync {
    fn new_secret(&self) -> [u8; 32];
}

/// Persistence port for service accounts (non-human `Principal`s, D16).
#[async_trait]
pub trait ServiceAccountRepository: Send + Sync {
    /// One transaction spanning principal + service_account (mirrors `PrincipalRepository::
    /// create_user`'s D9 pattern).
    async fn create(&self, principal: &Principal, sa: &ServiceAccount) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`ServiceAccountRepository::create`] (SMA-446, Slice B Task B7 —
    /// the `ServiceAccountService::create` reference pattern, copying `RoleGrantStore::
    /// grant_in`'s posture): inserts the principal + service_account row pair on the caller's
    /// own `tx`. A duplicate-name-per-owner unique-violation surfaces here exactly like
    /// `create`'s own (`Conflict(ConflictKind::ServiceAccountNameTaken)`) — the caller's UoW
    /// then rolls the whole transaction back without ever reaching `Outbox::enqueue`, so no
    /// `iam.principal.created` event is emitted for a create that never actually committed.
    async fn create_in(&self, tx: &dyn Transaction, principal: &Principal, sa: &ServiceAccount) -> Result<(), RepositoryError>;
    /// Returns the `ServiceAccount` alongside its owning `Principal`'s lifecycle status (D16:
    /// status lives on the `Principal`, so a read of the account also reads the principal row).
    async fn find(&self, id: &PrincipalId) -> Result<Option<ServiceAccountRecord>, RepositoryError>;
    /// The accounts of `owner`, with the sort, the text filter (on the name) and the window of
    /// `q`. The id is the tiebreak, in the direction of the sort. The default sort is
    /// `created_at, id` (rule 9). Each entry's `status` is its own principal's status (mirrors
    /// `find`'s doc) — not the queried owner's, which has no status of its own here.
    async fn list_by_owner(&self, owner: &TenancyNodeRef, q: &ListQuery<ServiceAccountSortField>) -> Result<Vec<ServiceAccountRecord>, RepositoryError>;
    /// Sets the lifecycle status on the underlying `Principal` row (D16: status lives on
    /// `Principal`, not `ServiceAccount`).
    async fn set_principal_status(&self, id: &PrincipalId, status: PrincipalStatus) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`ServiceAccountRepository::set_principal_status`] (SMA-446, Slice B
    /// Task B7 — the `ServiceAccountService::archive` reference pattern): flips `id`'s
    /// principal status on the caller's own `tx`. `NotFound` if the principal row doesn't
    /// exist, mirroring `set_principal_status`'s own contract.
    async fn set_principal_status_in(&self, tx: &dyn Transaction, id: &PrincipalId, status: PrincipalStatus) -> Result<(), RepositoryError>;
}

/// Persistence port for API keys. The secret's hash is stored alongside the key metadata but
/// modeled separately from `ApiKey` (the domain entity never carries hash material).
#[async_trait]
pub trait ApiKeyRepository: Send + Sync {
    async fn issue(&self, key: &ApiKey, key_hash: &[u8]) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`ApiKeyRepository::issue`] (SMA-446, Slice B Task B6 — the
    /// `ApiKeyService::issue` reference pattern, copying `RoleGrantStore::grant_in`'s
    /// posture): inserts the row on the caller's own `tx`. Unlike `RoleGrantStore`/
    /// `PolicyStore`'s `_in` twins, there is no generation counter to skip bumping here —
    /// API-key issue/revoke never touch `policy_gen`/`entity_gen` at all (the caller's own
    /// post-commit side effect is the [`crate::adapters::api_keys::ApiKeyValidationCache`]
    /// evict on revoke, not a `PolicyGenBumper` bump).
    async fn issue_in(&self, tx: &dyn Transaction, key: &ApiKey, key_hash: &[u8]) -> Result<(), RepositoryError>;
    /// The key plus its stored hash, for the authn adapter to `SecretHasher::verify` against.
    async fn find_by_id(&self, id: ApiKeyId) -> Result<Option<(ApiKey, Vec<u8>)>, RepositoryError>;
    /// A thin one-shot-`UnitOfWork` wrapper over [`ApiKeyRepository::revoke_in`] (SMA-446,
    /// Slice B Task B6). Idempotent: revoking an id that doesn't exist (or is already revoked)
    /// is a no-op success — `Ok(())`, never `NotFound` — mirroring `revoke_in`'s own `false`
    /// return for that same case.
    async fn revoke(&self, id: ApiKeyId, now: DateTime<Utc>) -> Result<(), RepositoryError>;
    /// Txn-scoped twin of [`ApiKeyRepository::revoke`]: flips `id`'s status to `Revoked` on
    /// the caller's own `tx`, returning whether THIS call actually performed the transition.
    /// `false` is an idempotent no-op — the row was already revoked, or never existed at all
    /// (a benign TOCTOU race; the caller already resolved the key via `find_by_id` before
    /// opening this transaction) — mirroring `RoleGrantStore::revoke_in`/`PolicyStore::
    /// delete_in`'s posture: the caller only enqueues/records when this is `true`. The
    /// caller's post-commit cache-evict (SECURITY-CRITICAL, spec §9/D5) runs unconditionally
    /// after every successful commit regardless of this bool — even a no-op revoke call must
    /// still clear any stale cached validation for `id`.
    async fn revoke_in(&self, tx: &dyn Transaction, id: ApiKeyId, now: DateTime<Utc>) -> Result<bool, RepositoryError>;
    /// The keys of `sa`, with `sort` and the window. The id is the tiebreak, in the direction of
    /// the sort. A missing time is last in both directions. The default sort is `created_at, id`
    /// (rule 9).
    async fn list_by_service_account(&self, sa: &PrincipalId, sort: Sort<ApiKeySortField>, limit: u64, offset: u64) -> Result<Vec<ApiKey>, RepositoryError>;
    /// All key ids owned by a service account, for archive-evict (revoking every key when its
    /// service account is archived) — no pagination, the whole set is needed at once.
    async fn list_ids_by_service_account(&self, sa: &PrincipalId) -> Result<Vec<ApiKeyId>, RepositoryError>;
    /// Updates `last_used_at` if more than `throttle_secs` has elapsed since the last update,
    /// to bound write amplification from hot keys.
    async fn touch_last_used(&self, id: ApiKeyId, now: DateTime<Utc>, throttle_secs: u64) -> Result<(), RepositoryError>;
}

/// Persistence port for the append-only audit log (SMA-446). `record_out_of_band` is called
/// after the triggering transaction commits (or after a denial), never inside it — the audit
/// log is not part of the domain transaction's atomicity guarantee.
#[async_trait]
pub trait AuditLog: Send + Sync {
    async fn record_out_of_band(&self, e: &AuditEntry) -> Result<(), RepositoryError>;
    /// In-txn twin of [`AuditLog::record_out_of_band`] (Slice B): writes `e` on the caller's
    /// own `tx` (an opaque [`Transaction`], recovered by the adapter via its concrete
    /// downcast), so the audit row shares that transaction's atomicity — it becomes visible
    /// only if `tx` itself commits. Used when the audit entry must land alongside the
    /// mutation it describes (and typically that same mutation's [`Outbox::enqueue`]), unlike
    /// `record_out_of_band`'s deliberately-detached, always-durable write.
    async fn record(&self, tx: &dyn Transaction, e: &AuditEntry) -> Result<(), RepositoryError>;
    /// Results are newest-first by `id` (UUIDv7, so creation-time-ordered); keyset paging via
    /// [`AuditFilter::cursor`] also pages on that same `id`. `occurred_at` is assigned
    /// independently at entry-construction time and does not affect ordering or paging.
    /// The page also holds the time window that the store applied.
    async fn query(&self, f: &AuditFilter) -> Result<AuditPage, RepositoryError>;
}

/// Opens one atomic unit of work backed by a single database transaction (SMA-446, Slice B).
/// The application layer uses this to `begin` a [`Transaction`], drive one or more txn-scoped
/// mutations plus [`Outbox::enqueue`]/`AuditLog` writes through it, then commit — so the
/// aggregate mutation, its outbox row, and its audit row become visible atomically.
#[async_trait]
pub trait UnitOfWork: Send + Sync {
    async fn begin(&self) -> Result<Box<dyn Transaction>, RepositoryError>;
}

/// A single in-flight database transaction. The port itself is backend-agnostic (ADR-0005);
/// adapters recover their concrete transaction type via `as_any().downcast_ref` — the entry
/// point later `Pg*` adapters use to run txn-scoped writes against the same connection.
///
/// `Sync` (not just `Send`, SMA-446 Slice B): [`Outbox::enqueue`]/[`AuditLog::record`] take
/// `&dyn Transaction` as an argument, and `#[async_trait]`'s default expansion requires the
/// resulting future to be `Send` — which requires the captured `&dyn Transaction` itself to be
/// `Send`, which in turn requires `dyn Transaction: Sync`. Without this bound, `PgOutbox`/
/// `PgAuditLog`'s txn-scoped methods fail to compile with "future cannot be sent between
/// threads safely".
#[async_trait]
pub trait Transaction: Send + Sync {
    async fn commit(self: Box<Self>) -> Result<(), RepositoryError>;
    /// Opens a nested transaction (a Postgres `SAVEPOINT` in the concrete adapter) so a
    /// conflict-absorbing mutation can roll back just the savepoint without aborting the
    /// outer transaction.
    async fn savepoint(&mut self) -> Result<Box<dyn Savepoint<'_>>, RepositoryError>;
    /// Downcast entry point for adapters (mirrors [`Transaction`]'s own doc).
    fn as_any(&self) -> &dyn std::any::Any;
}

/// A nested transaction opened via [`Transaction::savepoint`], borrowing its parent
/// transaction for `'a`.
#[async_trait]
pub trait Savepoint<'a>: Send {
    async fn commit(self: Box<Self>) -> Result<(), RepositoryError>;
    async fn rollback(self: Box<Self>) -> Result<(), RepositoryError>;
    /// Downcast entry point for adapters (mirrors [`Transaction::as_any`]).
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Persistence port for the transactional outbox (SMA-446, Slice B): writes a [`DomainEvent`]
/// row in the same transaction as the mutation that produced it, so the event only becomes
/// visible if that mutation itself commits.
#[async_trait]
pub trait Outbox: Send + Sync {
    async fn enqueue(&self, tx: &dyn Transaction, ev: &DomainEvent) -> Result<(), RepositoryError>;
}

/// Publishes a relayed [`DomainEvent`] to an external sink (e.g. a message bus). Not part of
/// the domain transaction — invoked by the outbox relay after the event has already
/// committed, so failures here are retried out-of-band rather than rolling anything back.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    async fn publish(&self, ev: &DomainEvent) -> Result<(), PublishError>;
}

/// A use case's injected, best-effort, POST-COMMIT side effect that bumps the authz
/// `policy_gen` counter (SMA-446, Slice B — the `RoleService::grant`/`revoke` reference
/// pattern B5–B7 copy). Kept as a port (rather than a direct `Generations` dependency) so the
/// application layer never imports the adapter-layer `crate::adapters::authz::Generations`
/// type (ADR-0005). Implementations swallow/log their own errors and return nothing — the
/// triggering mutation has already committed by the time `bump` runs, so a bump failure (e.g.
/// Redis unreachable) must never surface as a use-case error; the change instead lands on the
/// policy snapshot's TTL backstop, whose reload rotates the decision cache's content-hash key
/// component with it — not on any expiry of the decision cache's own (mirrors the pre-Slice-B
/// `PgRoleGrantStore::bump_policy_gen_best_effort` this port's adapter impl is lifted from).
#[async_trait]
pub trait PolicyGenBumper: Send + Sync {
    async fn bump(&self);
}

/// Post-commit `entity_gen` bump port (SMA-606 D7), the entity-cache twin of
/// [`PolicyGenBumper`].
///
/// It exists because there was no way for a service to bump `entity_gen` at all:
/// `bump_entity_gen` is a *private inherent* method on each Pg tenancy repository, and
/// ADR-0005 keeps `crate::adapters::authz::Generations` out of the application layer. Once
/// the service owns the commit (D1), the bump has to move with it — left inside a repository
/// that no longer commits, it would invalidate the Cedar caches against a transaction that
/// may still roll back.
///
/// Implementations swallow and log their own errors and return nothing, for the same reason
/// [`PolicyGenBumper`] does: the mutation has already committed by the time `bump` runs, so a
/// failed invalidation must never surface as a use-case error — the caches self-heal on their
/// next TTL expiry instead.
#[async_trait]
pub trait EntityGenBumper: Send + Sync {
    async fn bump(&self);
}

/// Errors an [`EventPublisher`] can report, source-preserving like [`RepositoryError`] — the
/// core never assumes a specific transport.
///
/// A publisher returns [`PublishError::Permanent`] only for a failure it knows a retry cannot
/// fix. Everything else, including anything it cannot classify, is [`PublishError::Backend`].
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("backend error")]
    Backend(#[from] Box<dyn std::error::Error + Send + Sync>),
    /// The sink cannot accept THIS event as it is: a retry gives the same result.
    #[error("permanent publish error")]
    Permanent(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Persistence port for invitations by email (SMA-930, spec sections 6, 7 and 8.2). The match
/// key is the email in ASCII lower case (`Email::match_key`).
///
/// A `_in` method runs on the caller's transaction. No expected case makes a `_in` statement
/// fail, except `insert_in`, because a failed statement aborts a Postgres transaction and the
/// callers use no savepoint.
///
/// **Order of a create.** The caller takes `lock_node_in`, then runs `delete_dead_in`, then
/// `purge_in`. Never the other way. See `delete_dead_in` and `purge_in`.
#[async_trait]
pub trait InvitationStore: Send + Sync {
    async fn find(&self, id: Uuid) -> Result<Option<Invitation>, RepositoryError>;
    /// Every state, exactly this node, `(created_at, id)` order, without rows past the retention.
    async fn list(&self, node: &TenancyNodeRef, now: DateTime<Utc>, limit: u64, offset: u64) -> Result<Vec<Invitation>, RepositoryError>;
    /// Locks the node and its parents FOR SHARE, parent first. `None` when the node is gone. Else the effective status.
    async fn lock_node_in(&self, tx: &dyn Transaction, node: &TenancyNodeRef) -> Result<Option<NodeStatus>, RepositoryError>;
    /// On `Conflict(InvitationExists)` the transaction is aborted. The caller must roll back and
    /// write nothing more on it.
    async fn insert_in(&self, tx: &dyn Transaction, invitation: &Invitation) -> Result<(), RepositoryError>;
    /// Deletes the row of this email and node when it is expired. It waits for a row
    /// that another transaction locks, and it also matches rows past the retention. The caller
    /// MUST run it BEFORE `purge_in`. If `purge_in` ran first, two creates could each hold a
    /// row that the other needs here, and Postgres would abort one of them.
    async fn delete_dead_in(&self, tx: &dyn Transaction, email_key: &str, node: &TenancyNodeRef, now: DateTime<Utc>) -> Result<(), RepositoryError>;
    /// Deletes rows past the retention. Skips rows that another transaction locks, so it never
    /// waits. The caller MUST run it AFTER `delete_dead_in`. Then a create waits for no
    /// invitation row after this call.
    async fn purge_in(&self, tx: &dyn Transaction, now: DateTime<Utc>) -> Result<(), RepositoryError>;
    /// Whether a row was deleted.
    async fn delete_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError>;
    /// The invitation whose current link has this hash. A replaced link finds nothing. Reads the pool.
    async fn find_by_link_hash(&self, hash: &LinkHash) -> Result<Option<Invitation>, RepositoryError>;
    /// The row with FOR UPDATE. `None` when it is gone.
    async fn lock_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<Invitation>, RepositoryError>;
    /// Writes the link, `expires_at`, `invited_by` and `failure = NULL`. `false` when no row has the id.
    /// A renew passes the renewing admin as `invited_by`.
    async fn set_link_in(&self, tx: &dyn Transaction, id: Uuid, link: &InvitationLink, expires_at: DateTime<Utc>, invited_by: &PrincipalId) -> Result<bool, RepositoryError>;
    /// Whether the principal has a membership of exactly this node. Reads the pool.
    async fn is_member(&self, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;
    /// `is_member` on the caller's transaction.
    async fn is_member_in(&self, tx: &dyn Transaction, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;
    /// Whether the principal has a grant of this role at exactly this node.
    async fn has_grant_in(&self, tx: &dyn Transaction, principal: &PrincipalId, role_key: &str, node: &TenancyNodeRef) -> Result<bool, RepositoryError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time proof the repository ports are object-safe (injected as trait objects).
    #[allow(dead_code)]
    fn assert_object_safe(
        _: &dyn PrincipalRepository,
        _: &dyn OrganizationRepository,
        _: &dyn TeamRepository,
        _: &dyn ProjectRepository,
        _: &dyn MembershipRepository,
        _: &dyn ExternalIdentityRepository,
        _: &dyn Authenticator,
    ) {
    }

    // Compile-time proof the SMA-700 ports are object-safe (`AppState` holds them as `Arc<dyn …>`).
    #[allow(dead_code)]
    fn dpop_ports_are_object_safe(_: &dyn DpopProofChecker, _: &dyn ReplayStore) {}

    #[test]
    fn new_repos_are_object_safe() {
        #[allow(dead_code)]
        fn _assert(_: &dyn ServiceAccountRepository, _: &dyn ApiKeyRepository, _: &dyn SecretHasher, _: &dyn KeyEntropy) {}
    }

    #[test]
    fn repository_error_wraps_a_source_error() {
        let e: RepositoryError = Box::<dyn std::error::Error + Send + Sync>::from("boom").into();
        assert!(matches!(e, RepositoryError::Backend(_)));
    }

    // Compile-time proof the audit port is object-safe (injected as a trait object).
    #[allow(dead_code)]
    fn audit_log_is_object_safe(_: &dyn AuditLog) {}

    // Compile-time proof the SMA-712 identity-link port is object-safe (injected as a trait
    // object into `UserIdentityService`).
    #[allow(dead_code)]
    fn identity_link_store_is_object_safe(_: &dyn IdentityLinkStore) {}

    #[allow(dead_code)]
    fn user_directory_is_object_safe(_: &dyn UserDirectory) {}

    // Compile-time proof the new UoW/outbox/event-publisher/gen-bumper ports are object-safe
    // (SMA-446, Slice B).
    #[allow(dead_code)]
    fn unit_of_work_ports_are_object_safe(_: &dyn UnitOfWork, _: &dyn Outbox, _: &dyn EventPublisher, _: &dyn PolicyGenBumper) {}

    // `Transaction`/`Savepoint` are only ever held as `Box<dyn ...>` (their `commit`/
    // `rollback` methods consume `self: Box<Self>`), so prove object-safety via that receiver
    // rather than `&dyn`.
    #[allow(dead_code)]
    fn transaction_and_savepoint_are_object_safe(_: Box<dyn Transaction>, _: Box<dyn Savepoint<'_>>) {}
}

#[cfg(test)]
mod publish_error_tests {
    use super::PublishError;
    use std::error::Error;

    #[test]
    fn permanent_keeps_its_source() {
        let e = PublishError::Permanent(Box::new(std::io::Error::other("too big")));
        assert_eq!(e.source().unwrap().to_string(), "too big");
        assert_eq!(e.to_string(), "permanent publish error");
    }

    #[test]
    fn a_boxed_error_converts_to_backend() {
        let e = PublishError::from(Box::new(std::io::Error::other("x")) as Box<dyn Error + Send + Sync>);
        assert!(matches!(e, PublishError::Backend(_)));
    }
}
