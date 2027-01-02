// SPDX-License-Identifier: Apache-2.0

//! Pure IAM domain (M0 walking skeleton): entities, value objects, and port traits.
//! No I/O, no SeaORM, no axum/tonic — the service crate provides adapters (ADR-0005,
//! hexagonal). IDs/PRNs come from `paigasus-kernel`; time/entropy are injected via ports.

pub mod agent_policy;
pub mod api_key;
pub mod audit;
pub mod authn;
pub mod authz;
pub mod dead_letter;
pub mod domain_event;
pub mod invitation;
pub mod list_sort;
pub mod model_registry;
pub mod ports;
pub mod principal;
pub mod service_account;
pub mod tenancy;
pub mod tool_grant;
pub mod tool_policy;
pub mod usage_export;
pub mod user;
pub mod value;

pub use api_key::{ApiKey, ApiKeyDefect, ApiKeyId, ApiKeyStatus, NewApiKey, ParsedToken, display_prefix, format_token, parse_token};
pub use audit::{AuditEntry, AuditFilter, AuditOutcome, AuditPage};
pub use authn::{
    AuthnError, AuthnPrincipal, Credential, EmailVerification, ExternalIdentity, Issuer, Jkt, MAX_PROOF_BYTES, PrincipalContext, ProofDefect, ProvisioningDefect, TokenDefect, TokenEmail, TokenScheme,
    ValidatedClaims,
};
pub use authz::retirement::{GrantRef, RetireOutcome, StoredPolicy, StoredRole, SurvivingGrants, SystemRowRetirer};
pub use authz::{
    AccessRequest, Action, AgentGrantRemover, AuditSink, Authorizer, AuthzError, Decision, DecisionCache, Effect, EntitySliceLoader, GrantScope, LastAdminGuard, LockoutCheck, LockoutVerdict,
    PlatformAccess, PlatformAccessGuard, PolicyChange, PolicyDocument, PolicyStore, PutOutcome, RequestContext, Role, RoleGrant, RoleGrantFilter, RoleGrantQuery, RoleGrantRef, RoleGrantStore,
    SystemPolicyReconciler, SystemRoleReconciler, check_self_lockout,
};
pub use dead_letter::{BulkReplayRequest, DeadLetterEntry, DeadLetterFilter, DeadLetterPosition, DeadLetters};
pub use domain_event::{DomainEvent, EventType};
pub use invitation::{INVITATION_LINK_HASH_PREFIX, INVITATION_RETENTION_DAYS, INVITATION_TTL_DAYS, Invitation, InvitationLink, InvitationState, LinkHash, LinkToken};
pub use list_sort::{ApiKeySortField, DeadLetterSortField, ListQuery, NodeSortField, ServiceAccountSortField, Sort, SortDirection, SortField, UserSortField};
pub use ports::{
    ApiKeyRepository, AuditLog, Authenticator, Clock, ConflictKind, DpopProofChecker, EmailChange, EntityGenBumper, EventPublisher, ExternalIdentityRepository, FollowUpClaims, IdGenerator,
    IdentityLinkStore, InvitationStore, KeyEntropy, MembershipAxis, MembershipListQuery, MembershipRecord, MembershipRepository, Mutated, NewProof, NodeView, OrganizationRepository, Outbox,
    PolicyGenBumper, PreconditionKind, PrincipalRepository, ProjectRepository, ProofClaims, ProofKey, PublishError, RecordOutcome, RedeemOutcome, ReplayStore, RepositoryError, Savepoint,
    SecretHasher, ServiceAccountRepository, TeamRepository, Transaction, UnitOfWork, UserBatchQuery, UserDirectory, UserSearchHit, UserSearchQuery, UserSortKey, UserSummary, UserWithIdentities,
};
pub use principal::{Principal, PrincipalKind, PrincipalStatus};
pub use service_account::{ServiceAccount, ServiceAccountRecord};
pub use tenancy::{AgentId, Membership, NAME_MAX_CHARS, NodeStatus, Organization, OrganizationId, Project, ProjectId, Slug, Team, TeamId, TenancyNodeRef, validate_name};
pub use usage_export::{ExportBackend, UsageExportRepository, UsageExportRow};
pub use user::User;
pub use value::{AUDIT_REASON_MAX_CHARS, AuditReason, DomainError, EXTERNAL_SUBJECT_MAX_CHARS, Email, ExternalSubject, PrincipalId, Stamp};
