// SPDX-License-Identifier: Apache-2.0

//! axum HTTP surface: `/healthz` (liveness), `/readyz` (DB-backed readiness), the
//! `/v1` tenancy API (organizations/teams/projects/memberships/users, ADR-0014), the
//! authn introspection endpoint (`/v1/authn/introspect`, SMA-443), the `/v1/authz`
//! authorization API (`is-authorized`/policies/role-grants, SMA-444 Task 18), the
//! `/v1/audit` audit-log read endpoint (SMA-446 Task A11), the operator-only
//! `/v1/outbox/dead-letters` surface (SMA-469), and the operator-only
//! `/v1/authz/system-policies/{id}/retire` surface (SMA-481).
//!
//! Three of these now have a gRPC mirror too (SMA-501), each an independently hand-written
//! adapter over the same application service rather than one transport wrapping the other:
//! `POST /v1/users` mirrors `UserService.CreateUser`, `/v1/outbox/dead-letters/*` mirrors
//! `OutboxService`'s four RPCs, and `/v1/authz/system-policies/{id}/retire` mirrors
//! `AuthorizationService.RetireSystemPolicy` — see `adapters::grpc` for the full gRPC surface
//! list.

mod api_keys;
// `pub(crate)` rather than private so `grpc::convert`'s transport parity guard can drive these
// modules' request-conversion helpers directly (SMA-586 AC-3). `dto` is already `pub` for the
// same reason — the existing dead-letter projection drift guard.
pub(crate) mod audit;
pub mod auth_middleware;
pub mod authn;
mod authz;
pub mod authz_middleware;
pub(crate) mod dead_letters;
pub mod dto;
pub mod error;
mod invitations;
/// `pub(crate)` for the same reason `path` is: the extractor is used by handler modules across
/// this adapter, and `grpc::convert`'s transport parity guard drives it directly (SMA-587 D6).
pub(crate) mod json;
pub(crate) mod memberships;
mod models;
mod organizations;
// `pub(crate)` for the same reason as `audit`/`dead_letters`/`memberships` above: `grpc::convert`'s
// transport parity guard drives `UuidPath<DeadLetterId>` directly (SMA-586 fix round 1, Finding 1).
pub(crate) mod path;
mod projects;
pub(crate) mod query;
mod service_accounts;
mod service_info;
mod system_retirement;
mod teams;
mod tool_policies;
mod users;

use async_trait::async_trait;
use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::get};
use paigasus_iam_core::{Authenticator, AuthnError, Authorizer, Issuer, TokenScheme, ValidatedClaims};
use sea_orm::DatabaseConnection;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::adapters::api_keys::{ApiKeyValidationCache, HmacSecretHasher, MemoryApiKeyCache, OsRngKeyEntropy, RedisApiKeyCache};
use crate::adapters::authz::{
    BufferedDenialAuditSink, CedarAuthorizer, DenialAuditBuffer, DenialAuditDrain, FanOutAuditSink, Generations, GenerationsEntityGenBumper, GenerationsPolicyGenBumper, GenerationsReader,
    MemoryDecisionCache, PolicySnapshot, RedisDecisionCache, SliceCache, TracingAuditSink,
};
use crate::adapters::clock::SystemClock;
use crate::adapters::dpop_replay::InMemoryReplayStore;
use crate::adapters::id::KernelIdGenerator;
use crate::adapters::oidc::dpop::JoseDpopProofChecker;
use crate::adapters::oidc::jwks::{HttpJwksFetcher, IdpTls, InMemoryJwksCache, JwksProvider};
use crate::adapters::oidc::redis_cache::RedisJwksCache;
use crate::adapters::oidc::validator::OidcAuthenticator;
use crate::adapters::persistence::PgModelRegistryRepository;
use crate::adapters::persistence::{
    PgAgentPolicyRepository, PgApiKeyRepository, PgAuditLog, PgDeadLetters, PgEntitySliceLoader, PgExternalIdentityRepository, PgIdentityLinkStore, PgInvitationStore, PgMcpServerRepository,
    PgMembershipRepository, PgOrganizationRepository, PgOutbox, PgPlatformAccessGuard, PgPolicyStore, PgPrincipalRepository, PgProjectRepository, PgRecompileLock, PgRoleGrantStore,
    PgServiceAccountRepository, PgSystemRoleReconciler, PgSystemRowRetirer, PgTeamRepository, PgToolGrants, PgToolPolicies, PgUsageExportRepository, PgUserDirectory, SeaOrmUnitOfWork,
};
use crate::adapters::redis_role::RedisRole;
use crate::application::agent_principals::{AgentPrincipalService, AgentPrincipalServiceDeps};
use crate::application::api_keys::{ApiKeyService, ApiKeyServiceDeps};
use crate::application::audit::AuditQueryService;
use crate::application::authenticate_api_key::AuthenticateApiKey;
use crate::application::authenticate_token::{AuthenticateToken, JitPolicy};
use crate::application::authorize::Authorize;
use crate::application::bootstrap;
use crate::application::bootstrap_admin::{BootstrapAdminSeeder, BootstrapAdminSeederDeps};
use crate::application::create_user::{CreateUser, CreateUserDeps};
use crate::application::dead_letters::{DeadLetterDeps, DeadLetterService};
use crate::application::dpop::DpopProofVerifier;
use crate::application::invitation_accept::{InvitationAcceptDeps, InvitationAcceptService};
use crate::application::invitation_links::LinkIssuer;
use crate::application::invitations::{InvitationDeps, InvitationService};
use crate::application::memberships::{MembershipService, MembershipServiceDeps};
use crate::application::models::{CredentialSealer, FileSealer, ModelLimits, ModelRegistryDeps, ModelRegistryService, UnconfiguredSealer};
use crate::application::organizations::{OrganizationService, OrganizationServiceDeps};
use crate::application::policies::{PolicyService, PolicyServiceDeps};
use crate::application::projects::{ProjectService, ProjectServiceDeps};
use crate::application::roles::{RoleService, RoleServiceDeps};
use crate::application::service_accounts::{ServiceAccountService, ServiceAccountServiceDeps};
use crate::application::system_retirement::{SystemRetirementDeps, SystemRetirementService};
use crate::application::teams::{TeamService, TeamServiceDeps};
use crate::application::tenancy_nodes::TenancyNodes;
use crate::application::tool_policies::grants::{GrantLimits, GrantRegenerator};
use crate::application::tool_policies::{ToolPolicyLimits, ToolPolicyService, ToolPolicyServiceDeps};
use crate::application::usage_export::{UsageExportDeps, UsageExportService};
use crate::application::user_directory::{UserDirectoryDeps, UserDirectoryService};
use crate::application::user_identities::{UserIdentityDeps, UserIdentityService};
use crate::config::{ApiKeyCacheBackend, AuthnConfig, AuthzCacheBackend, IamConfig, JwksCacheBackend, ModelCredentialsConfig, ModelsConfig, RedactedUrl, ToolPoliciesConfig};
use paigasus_iam_core::tool_policy::{CatalogLimits, PolicyCompiler};
use paigasus_iam_core::{
    ApiKeyRepository, AuditLog, AuditSink, DecisionCache, EntityGenBumper, EntitySliceLoader, InvitationStore, OrganizationRepository, Outbox, PolicyGenBumper, PolicyStore, ProjectRepository,
    RoleGrantStore, SystemPolicyReconciler, SystemRoleReconciler, TeamRepository, UnitOfWork,
};
use paigasus_redis::RedisHandle;

/// The tool catalog and tool policy set use cases (SMA-774). Present on `AppState` only when the
/// feature is on and the boot probe found a working compiler.
pub type ToolPolicySvc = ToolPolicyService<KernelIdGenerator, SystemClock>;
pub type ModelRegistrySvc = ModelRegistryService<KernelIdGenerator, SystemClock>;
/// The usage export targets (SMA-1178).
pub type UsageExportSvc = UsageExportService<KernelIdGenerator, SystemClock>;
pub type OrgSvc = OrganizationService<PgOrganizationRepository, KernelIdGenerator, SystemClock>;
pub type TeamSvc = TeamService<PgTeamRepository, KernelIdGenerator, SystemClock>;
pub type ProjectSvc = ProjectService<PgProjectRepository, PgTeamRepository, KernelIdGenerator, SystemClock>;
pub type MembershipSvc = MembershipService<PgMembershipRepository, KernelIdGenerator, SystemClock>;
pub type UserSvc = CreateUser<PgPrincipalRepository, KernelIdGenerator, SystemClock>;
/// The `RoleGrant` CRUD use case (SMA-444 Task 18), wired over the same `Arc<dyn
/// RoleGrantStore>` `AppState.role_grant_store` holds — mirrors every other `*Svc` alias's
/// `KernelIdGenerator`/`SystemClock` DI posture.
pub type RoleSvc = RoleService<KernelIdGenerator, SystemClock>;
/// The policy/template CRUD use case (SMA-444 Task 17; SMA-446 Slice B Task B5 — `put`/
/// `delete` now drive the same UoW reference pattern `RoleSvc` does), wired over the same
/// `Arc<dyn PolicyStore>` `AppState`'s `PolicySnapshot` reads from — mirrors `RoleSvc`'s DI
/// posture.
pub type PolicySvc = PolicyService<KernelIdGenerator, SystemClock>;
/// The cold-start bootstrap-admin seeder (SMA-444 Task 21b), wired over the same `Arc<dyn
/// RoleGrantStore>` `AppState.role_grant_store` holds — mirrors `RoleSvc`'s DI posture.
pub type BootstrapAdminSvc = BootstrapAdminSeeder<KernelIdGenerator, SystemClock>;
/// The system-row retirement use case (SMA-481) — `SystemRetirementService` is already
/// concrete (no generic DI parameters, unlike `RoleSvc`/`PolicySvc` above), so this alias
/// exists purely so `AppState`'s field reads like every other `*Svc`-suffixed one rather than
/// naming the application-layer type directly.
pub type SystemRetirementSvc = SystemRetirementService;

/// The wired API-key bearer authenticator (SMA-445 Task 19) — consumed by BOTH enforcement
/// seams (`auth_middleware::require_bearer`, `grpc::authn::AuthEnforce::call`): a presented
/// bearer token whose prefix matches `AppState.api_key_prefix` routes here instead of to
/// `AuthnSvc::resolve`. Shares the SAME `Arc<dyn ApiKeyValidationCache>` `api_keys`'s
/// issue/revoke evicts through (module docs on `application::authenticate_api_key`).
pub type ApiKeyAuthSvc = AuthenticateApiKey<PgApiKeyRepository, PgPrincipalRepository, HmacSecretHasher, SystemClock, PgMembershipRepository>;
/// The API-key lifecycle use case (issue/revoke/list, SMA-445 Task 17) — the future
/// `/v1/service-accounts/*/api-keys` HTTP routes (Task 20) call through this.
pub type ApiKeySvc = ApiKeyService<PgApiKeyRepository, PgServiceAccountRepository, KernelIdGenerator, SystemClock, HmacSecretHasher, OsRngKeyEntropy>;
/// The service-account lifecycle use case (create/get/list/archive, SMA-445 Task 16) — the
/// future `/v1/service-accounts` HTTP routes (Task 20) call through this.
pub type ServiceAccountSvc = ServiceAccountService<PgServiceAccountRepository, KernelIdGenerator, SystemClock>;

/// The OIDC authenticator over the in-process JWKS cache (the `memory` backend, D2).
pub type Oidc = OidcAuthenticator<HttpJwksFetcher, InMemoryJwksCache, SystemClock>;
/// The OIDC authenticator over the external Redis JWKS cache (the `redis` backend, D15).
pub type OidcRedis = OidcAuthenticator<HttpJwksFetcher, RedisJwksCache, SystemClock>;

/// The one concrete `Authenticator` the composition root wires, chosen by
/// `authn.jwks_cache.backend`. The payloads are `Arc`ed because `AppState` (and therefore
/// `AuthnSvc`) must be `Clone`, while `OidcAuthenticator` deliberately is not — its JWKS
/// provider owns per-issuer single-flight/cooldown state that every `AppState` clone must
/// SHARE, not duplicate (a cloned cache would defeat both the cache and the rate limits).
#[derive(Clone)]
pub enum WiredAuthenticator {
    Memory(Arc<Oidc>),
    Redis(Arc<OidcRedis>),
}

#[async_trait]
impl Authenticator for WiredAuthenticator {
    async fn authenticate(&self, token: &str, scheme: TokenScheme) -> Result<ValidatedClaims, AuthnError> {
        match self {
            WiredAuthenticator::Memory(inner) => inner.authenticate(token, scheme).await,
            WiredAuthenticator::Redis(inner) => inner.authenticate(token, scheme).await,
        }
    }
}

/// The fully wired `AuthenticateToken` use case (Tasks 11–12 consume this via
/// `AppState.authn` for the middleware `resolve` path and the gRPC `Introspect`).
pub type AuthnSvc = AuthenticateToken<WiredAuthenticator, PgExternalIdentityRepository, PgPrincipalRepository, PgMembershipRepository, KernelIdGenerator, SystemClock>;

/// Headroom over `max_token_bytes` for the introspect JSON envelope (`{"token":"…"}` —
/// braces, quotes, key, and any insignificant whitespace): a request larger than
/// `max_token_bytes` + this can never carry a valid token, so the route body limit
/// rejects it before JSON parsing (spec H1).
const INTROSPECT_BODY_OVERHEAD_BYTES: usize = 1024;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub orgs: OrgSvc,
    pub teams: TeamSvc,
    pub projects: ProjectSvc,
    pub memberships: MembershipSvc,
    pub users: UserSvc,
    pub authn: AuthnSvc,
    /// The `Authorizer` port's implementation (ADR-0013, SMA-444 Task 15) — `Arc`-shared
    /// across every `AppState` clone (mirroring `WiredAuthenticator`'s posture) so every
    /// HTTP/gRPC worker decides against the SAME in-process policy snapshot, decision cache,
    /// and background reload task rather than a per-clone duplicate.
    pub authz: Arc<CedarAuthorizer>,
    /// The compiled-policy snapshot `authz` itself evaluates against — kept as its own field
    /// (rather than only reachable through `authz`) so `main.rs` can spawn its background
    /// reload task ([`PolicySnapshot::spawn_reload`]) without `CedarAuthorizer` needing to
    /// expose its private internals.
    snapshot: Arc<PolicySnapshot>,
    /// Route-level body cap for `POST /v1/authn/introspect` (H1): `max_token_bytes` +
    /// [`INTROSPECT_BODY_OVERHEAD_BYTES`], computed once at wiring time.
    pub introspect_body_limit: usize,
    /// `authn.max_token_bytes`, for the gRPC header-list limit of the test router (SMA-700);
    /// `main.rs` reads the config directly.
    pub grpc_max_token_bytes: usize,
    /// Role-grant CRUD use case (SMA-444 Task 18) — the `/v1/authz/role-grants` HTTP routes
    /// call through this, mirroring `orgs`/`teams`/etc.'s posture.
    pub roles: RoleSvc,
    /// Policy/template CRUD use case — the `/v1/authz/policies` HTTP routes call through
    /// this.
    pub policies: PolicySvc,
    /// The same `Authorize` wrapper `roles`/`policies` embed internally, exposed directly for
    /// the `POST /v1/authz/is-authorized` handler: it needs `Authorize::check` for the
    /// self/admin exposure rule's authorization side-check AND `Authorize::decide` for the
    /// raw `Decision` (`roles`/`policies` only ever need the collapsed `check`).
    pub authorize: Authorize,
    /// The same `Arc<dyn RoleGrantStore>` `roles` wraps internally, exposed directly so a
    /// caller can seed a grant bypassing `RoleService::grant`'s anti-escalation check — there
    /// is necessarily no prior authority to authorize the very first grant against (mirrors
    /// `tests/authz_bootstrap.rs`'s bootstrap-grant pattern). Sharing THIS exact store (not a
    /// freshly constructed one) matters: `PgRoleGrantStore::grant` bumps `policy_gen` via the
    /// `Generations` handle embedded in `AppState::new`'s `gens` — a grant seeded through a
    /// different store instance would bump a different, unobserved counter and never become
    /// visible to `authz`'s `PolicySnapshot::reload_if_stale` (AC1). Production HTTP/gRPC
    /// code should go through `roles`, never this; today it exists for integration-test
    /// seeding ahead of SMA-444 Task 21's config-driven bootstrap-admin seeding.
    pub role_grant_store: Arc<dyn RoleGrantStore>,
    /// The SMA-444 Task 20 tenancy-retrofit enforcement toggle, config-driven from
    /// `authz.enforce_tenancy` (Task 21 — replaces the old hardcoded `ENFORCE_TENANCY`
    /// const): every tenancy handler (`organizations.rs`/`teams.rs`/`projects.rs`/
    /// `memberships.rs`, and their gRPC mirrors in `adapters::grpc::tenancy`) reads this
    /// field before deciding whether to call `AppState.authorize.check`.
    pub enforce_tenancy: bool,
    /// Cold-start bootstrap-admin seeding (SMA-444 Task 21b, spec D9/challenge M4):
    /// `adapters::http::auth_middleware::require_bearer` and
    /// `adapters::grpc::authn::AuthEnforce` both call
    /// `ensure_platform_admin` right after a successful `authn.resolve(.., Enabled)`, so a
    /// configured `authz.bootstrap_admins` identity is JIT-granted `platform_admin`@`Root`
    /// on its first authentication. Built from `cfg.authz.bootstrap_admins` — empty by
    /// default, in which case every call is a no-op `HashSet` lookup. Deliberately NOT
    /// consulted by the read-only `introspect` path (D10).
    pub bootstrap_seeder: BootstrapAdminSvc,
    /// The wired API-key bearer authenticator (SMA-445 Task 19) — the credential-router branch
    /// in `auth_middleware::require_bearer`/`grpc::authn::AuthEnforce::call` calls
    /// `api_key_auth.resolve` instead of `authn.resolve` when a presented bearer token starts
    /// with `api_key_prefix`.
    pub api_key_auth: ApiKeyAuthSvc,
    /// The service-account lifecycle use case (SMA-445 Task 16) — no HTTP route calls this yet
    /// (the `/v1/service-accounts` routes land in Task 20); wired here so that task only has to
    /// add handlers, not composition-root plumbing.
    pub service_accounts: ServiceAccountSvc,
    /// The API-key lifecycle use case (SMA-445 Task 17) — same "wired ahead of its routes"
    /// posture as `service_accounts` above.
    pub api_keys: ApiKeySvc,
    /// The principal checks of an agent run (SMA-793, spec §5.10 and §5.11): the gRPC
    /// `CheckAgentPrincipal` and `CheckPrincipalBind` call through this.
    pub agent_principals: AgentPrincipalService,
    /// The configured API-key bearer prefix (`cfg.api_keys.key_prefix`, e.g. `pgs_sk_`) — both
    /// enforcement seams need it to decide `api_key_auth.resolve` vs. `authn.resolve` for a
    /// presented bearer token (SMA-445 Task 19); cached here rather than re-read from `cfg` at
    /// request time, mirroring `introspect_body_limit`'s identical rationale.
    pub api_key_prefix: String,
    /// Route-level body cap for `POST /v1/authn/api-keys/introspect` (SMA-445 Task 20, spec
    /// H1) — `cfg.api_keys.max_token_bytes` + [`INTROSPECT_BODY_OVERHEAD_BYTES`], mirroring
    /// `introspect_body_limit`'s identical rationale for the OIDC token-introspect route.
    pub api_key_introspect_body_limit: usize,
    /// The audit-log read-side use case (SMA-446 Task A10) — the gRPC
    /// `AuditService.ListAuditEntries` (`adapters::grpc::audit`) and the HTTP `GET /v1/audit`
    /// handler (`adapters::http::audit`, Task A11) both read through this. Wraps the SAME
    /// `authorize` this state also exposes directly (mirrors `roles`/`policies`'s posture);
    /// the Root-only restriction on `list` lives in `AuditQueryService` itself, not the Cedar
    /// schema (see its module doc).
    pub audit_query: AuditQueryService,
    /// The dead-letter operator use case (SMA-469) — `GET/POST /v1/outbox/dead-letters*`
    /// read through this. Root-only, enforced inside the service itself.
    pub dead_letters: DeadLetterService,
    /// The operator identity-link use case (SMA-712) — `/v1/users/find-by-email`,
    /// `/v1/users/{id}/external-identities*`, `/v1/users/{id}/email` and the four matching
    /// `UserService` RPCs call through this. It authorizes each call itself, at Root, with no
    /// `enforce_tenancy` gate.
    pub user_identities: UserIdentityService,
    /// The user search, the audited member-picker lookup (SMA-928) and the batch read (SMA-933) —
    /// `POST /v1/users/search`, `POST /v1/users/lookup-for-membership`, `POST /v1/users/batch-get`
    /// (three routes) and the three matching `UserService` RPCs call through this. It authorizes each call itself, with no `enforce_tenancy` gate.
    pub user_directory: UserDirectoryService,
    /// The invite of a person by email before the first login (SMA-930) — `POST/GET /v1/invitations`,
    /// `DELETE /v1/invitations/{id}` and the three `InvitationService` RPCs call through this. It
    /// authorizes each call itself, with no `enforce_tenancy` gate.
    pub invitations: InvitationService,
    /// The preview and the accept of an invite link (SMA-974). It authorizes the caller itself:
    /// only a human user with an OIDC token may call, and the token of the link is the permission.
    pub invitation_accept: InvitationAcceptService,
    /// Retirement of orphaned system-owned rows (SMA-481) — the `/v1/authz/system-policies/
    /// {id}/retire` route calls through this. Deliberately its own service rather than a
    /// `PolicySvc` method: it drives the privileged `SystemRowRetirer` port, which bypasses
    /// `PolicyStore::delete_in`'s `SystemImmutable` guard and must stay unreachable from
    /// ordinary policy CRUD.
    pub retirement: SystemRetirementSvc,
    /// The capability toggles this build was configured with (SMA-505), projected once in
    /// `AppState::new`. Read by `app_routes` to decide which sub-routers to merge, by the gRPC
    /// guards, and by both descriptor handlers — one source of truth, derived on demand rather
    /// than cached as a pre-computed key list.
    pub capabilities: crate::service_info::Capabilities,
    /// The tool catalog and tool policy set use case (SMA-774). `Some` exactly when
    /// `capabilities.tool_policies` is true. The transports check the capability first, so a
    /// `None` here never reaches a handler.
    pub tool_policies: Option<ToolPolicySvc>,
    /// The model registry use case (SMA-986). `Some` after `with_models`. The transports also
    /// check `capabilities.models`, which is on only when a recipient public key file is set.
    pub models: Option<Arc<ModelRegistrySvc>>,
    /// The usage export targets (SMA-1178). `with_models` builds it with the sealer of `models`.
    pub usage_exports: Option<Arc<UsageExportSvc>>,
    /// The tenancy node reads that `with_models` gives the model registry.
    tenancy_nodes: TenancyNodes,
    /// The outbox that `with_tool_policies` gives the tool policy service, so that a new live
    /// version and its event commit together.
    tool_policy_outbox: Arc<dyn Outbox>,
    /// The grant rule generator (SMA-917). It exists also when the tool policy feature is off,
    /// because `CreateProject` runs it through the `ToolGrantsHook`.
    grant_regenerator: Arc<GrantRegenerator<KernelIdGenerator, SystemClock>>,
    /// The `Generations` handle of `AppState::new`, kept for services built after it.
    gens: Generations,
    /// The persistent audit-log sink (`PgAuditLog`) the denial-audit [`DenialAuditDrain`]
    /// drains buffered denials into (SMA-446 Task A12) — the SAME `Arc<dyn AuditLog>` handle
    /// `audit_query` reads through. Exposed via [`AppState::audit_sink`] so `main.rs` (or a
    /// test harness) can hand it to `drain.run(sink, shutdown)`.
    audit_log: Arc<dyn AuditLog>,
    /// The denial-audit drain, in a take-once slot: `AppState` is `Clone` (every HTTP/gRPC
    /// worker holds a clone) but [`DenialAuditDrain`] is NOT — it must be spawned exactly once.
    /// `main.rs` calls [`AppState::take_denial_drain`] to move it out and `servers.spawn`s
    /// `drain.run(..)` (mirroring `snapshot().spawn_reload`); every later call — and every
    /// clone whose sibling already took it — gets `None`, so a double-spawn is impossible.
    denial_drain: Arc<Mutex<Option<DenialAuditDrain>>>,
}

impl AppState {
    /// The compiled-policy snapshot `self.authz` decides against — `main.rs` spawns its
    /// background reload task (`PolicySnapshot::spawn_reload`) off this handle, exactly once
    /// per process (every `AppState` clone shares the same underlying `Arc`).
    #[must_use]
    pub fn snapshot(&self) -> Arc<PolicySnapshot> {
        self.snapshot.clone()
    }

    /// The persistent audit-log sink (`PgAuditLog`) the denial-audit drain writes buffered
    /// denials into — `main.rs` passes it to `drain.run(sink, shutdown)` after taking the
    /// drain with [`Self::take_denial_drain`] (SMA-446 Task A12).
    #[must_use]
    pub fn audit_sink(&self) -> Arc<dyn AuditLog> {
        self.audit_log.clone()
    }

    /// Moves the denial-audit drain out of the shared take-once slot — `main.rs` calls this
    /// exactly once, then `servers.spawn`s `drain.run(self.audit_sink(), shutdown)` (mirroring
    /// `spawn_reload`). Returns `None` on every subsequent call (and for any `AppState` clone
    /// whose sibling already took it), so the drain can never be spawned twice (SMA-446 Task
    /// A12). The lock is a `std::sync::Mutex` held only for the `Option::take` — never across
    /// an `.await`.
    #[must_use]
    pub fn take_denial_drain(&self) -> Option<DenialAuditDrain> {
        self.denial_drain.lock().expect("denial-drain slot mutex not poisoned").take()
    }

    /// The grant rule generator (SMA-917). The `CreateProject` hook and the tool policy service
    /// share it.
    #[must_use]
    pub fn grant_regenerator(&self) -> Arc<GrantRegenerator<KernelIdGenerator, SystemClock>> {
        self.grant_regenerator.clone()
    }

    /// Turns the tool policy feature on or leaves it off (SMA-774, spec section 6.2). `compiler`
    /// is the result of the boot probe, and `main` calls the probe only when the toggle is on. The
    /// feature is on only when `cfg.enabled` AND `compiler` is `Some`. Then `ToolPolicyService`
    /// is built and `capabilities.tool_policies` is true. Otherwise the service is absent, the
    /// capability is not advertised, and each tool policy RPC answers `capability-disabled`
    /// on gRPC and 404 on HTTP.
    #[must_use]
    pub fn with_tool_policies(mut self, compiler: Option<Arc<dyn PolicyCompiler>>, cfg: &ToolPoliciesConfig) -> Self {
        let Some(compiler) = compiler.filter(|_| cfg.enabled) else {
            self.tool_policies = None;
            self.capabilities.tool_policies = false;
            return self;
        };
        self.tool_policies = Some(ToolPolicyService::new(ToolPolicyServiceDeps {
            repo: Arc::new(PgToolPolicies::new(self.db.clone())),
            agent_repo: Arc::new(PgAgentPolicyRepository::new(self.db.clone())),
            mcp: Arc::new(PgMcpServerRepository::new(self.db.clone())),
            orgs: Arc::new(PgOrganizationRepository::new(self.db.clone(), self.gens.clone())),
            compiler,
            authorize: self.authorize.clone(),
            uow: Arc::new(SeaOrmUnitOfWork::new(self.db.clone())),
            audit: self.audit_log.clone(),
            outbox: self.tool_policy_outbox.clone(),
            recompile_lock: Arc::new(PgRecompileLock::new(self.db.clone())),
            grants: self.grant_regenerator.clone(),
            limits: ToolPolicyLimits {
                catalog: CatalogLimits {
                    max_tools: cfg.max_tools,
                    max_input_schema_bytes: cfg.max_input_schema_bytes,
                    max_depth: cfg.max_schema_depth,
                },
                max_source_bytes: cfg.max_source_bytes,
                max_window_ms: cfg.max_window_secs.saturating_mul(1000),
                max_catalog_response_bytes: cfg.max_catalog_response_bytes,
                history_conditions: cfg.history_conditions,
                max_mcp_servers: cfg.max_mcp_servers,
            },
            ids: KernelIdGenerator,
            clock: SystemClock,
        }));
        self.capabilities.tool_policies = true;
        self
    }

    /// Builds the model registry (SMA-986). The service always exists after this call. The
    /// capability `iam.models` is on only when `model_credentials.recipient_public_key_file` is
    /// set. Without the file the sealer fails on each seal, so a write of a secret fails closed
    /// and IAM never stores an unsealed or an empty blob.
    #[must_use]
    pub fn with_models(mut self, creds: &ModelCredentialsConfig, cfg: &ModelsConfig) -> Self {
        let sealer: Arc<dyn CredentialSealer> = match &creds.recipient_public_key_file {
            Some(path) => Arc::new(FileSealer::new(path.clone())),
            None => Arc::new(UnconfiguredSealer),
        };
        self.usage_exports = Some(Arc::new(UsageExportService::new(UsageExportDeps {
            repo: Arc::new(PgUsageExportRepository::new(self.db.clone())),
            scopes: self.tenancy_nodes.clone(),
            authorize: self.authorize.clone(),
            uow: Arc::new(SeaOrmUnitOfWork::new(self.db.clone())),
            audit: self.audit_log.clone(),
            outbox: self.tool_policy_outbox.clone(),
            sealer: sealer.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        })));
        self.models = Some(Arc::new(ModelRegistryService::new(ModelRegistryDeps {
            repo: Arc::new(PgModelRegistryRepository::new(self.db.clone())),
            usage_exports: Arc::new(PgUsageExportRepository::new(self.db.clone())),
            scopes: self.tenancy_nodes.clone(),
            authorize: self.authorize.clone(),
            uow: Arc::new(SeaOrmUnitOfWork::new(self.db.clone())),
            audit: self.audit_log.clone(),
            outbox: self.tool_policy_outbox.clone(),
            sealer,
            limits: ModelLimits {
                max_model_credentials: cfg.max_model_credentials,
                max_models: cfg.max_models,
                max_model_grants: cfg.max_model_grants,
            },
            allowed_kinds: creds.allowed_source_kinds.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        })));
        self.capabilities.models = creds.recipient_public_key_file.is_some();
        self
    }

    /// Builds every tenancy service from `db` (each wired to its own Postgres repository —
    /// a cheap clone of the same connection pool handle — `KernelIdGenerator`, and
    /// `SystemClock`) plus the wired `AuthnSvc` from `cfg.authn`: the OIDC authenticator
    /// over the configured JWKS cache backend, the Pg authn repositories, and the
    /// per-issuer `JitPolicy`. Fails when the Redis JWKS cache is configured but
    /// unreachable (`RedisJwksCache::connect` is the async part) — `IamConfig::validate`
    /// has already guaranteed `redis_url` is present and every issuer parses.
    ///
    /// **Authorizer wiring (SMA-444 Task 15/21):** ONE shared [`Generations`] handle — the
    /// `memory` backend, or a `redis` `RedisHandle` selected by `authz.cache.backend`
    /// (Task 21) — feeds the authz Postgres stores (`PgPolicyStore`, `PgRoleGrantStore`,
    /// `PgEntitySliceLoader`) AND the three tenancy repositories below, so a policy/grant
    /// change bumps `policy_gen` and a tenancy structure/status change bumps `entity_gen` —
    /// both observed by the SAME counters `CedarAuthorizer`'s decision cache keys off. When
    /// `redis` is configured, the SAME `RedisHandle` (`redis_conn` below) also backs
    /// the decision cache (`RedisDecisionCache`) and the entity-slice cache (`SliceCache`) —
    /// one shared connection, not three independent ones. Fails fast (mirroring the JWKS
    /// redis cache below) when redis is configured but unreachable — `IamConfig::validate`
    /// has already guaranteed `redis_url` is present. The initial [`PolicySnapshot`] build
    /// reads whatever the policy store currently holds — [`bootstrap::reconcile_starter`]
    /// (SMA-444 Task 17; converge-to-code since SMA-477) runs first and CONVERGES the starter
    /// Cedar policy set + the system role catalog to the code-defined content on every boot
    /// (seeding it on a fresh/unseeded database), so the initial snapshot always compiles at
    /// least that starter set, never an empty or drifted one.
    pub async fn new(db: DatabaseConnection, cfg: &IamConfig) -> Result<AppState, AuthnError> {
        let authz_cfg = &cfg.authz;
        // SMA-485 D5: the handle is paired with the URL it was OPENED with, not left for a
        // later, independent re-read of `authz_cfg.cache.redis_url` to guess at. The API-key
        // cache below decides whether to reuse this connection by comparing against that URL, so
        // pairing them makes the comparison structurally be against this handle's own origin —
        // and deletes the `(Some(handle), None)` state that a second read would have to handle.
        let (gens, redis_conn): (Generations, Option<(RedisHandle, &str)>) = match authz_cfg.cache.backend {
            AuthzCacheBackend::Memory => (Generations::memory(), None),
            AuthzCacheBackend::Redis => {
                // `IamConfig::validate` rejects a redis backend without a URL at boot; a
                // `None` here is a wiring defect, not an operator error.
                let redis_url = authz_cfg
                    .cache
                    .redis_url
                    .as_ref()
                    .map(RedactedUrl::as_str)
                    .ok_or_else(|| AuthnError::Backend("authz.cache.backend = \"redis\" without redis_url (IamConfig::validate must run first)".into()))?;
                let conn = connect_redis(redis_url, RedisRole::Authz).await?;
                (Generations::from_connection(conn.clone()), Some((conn, redis_url)))
            }
        };

        // SMA-446 Task B7 (copies Task B4-B6's `roles`/`policies`/`api_keys` wiring below):
        // `users` drives its principal+user insert + outbox event through its OWN
        // `SeaOrmUnitOfWork` transaction (`user_uow` — a fresh instance is fine, `db.clone()` is
        // a cheap `Arc`-backed pool handle). OUTBOX-ONLY: no audit entry, no generation bump —
        // principal creation is not in the AC audit set.
        let user_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let user_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let users = CreateUser::new(CreateUserDeps {
            repo: PgPrincipalRepository::new(db.clone()),
            uow: user_uow,
            outbox: user_outbox,
            id_gen: KernelIdGenerator,
            clock: SystemClock,
        });

        let policy_store: Arc<dyn PolicyStore> = Arc::new(PgPolicyStore::new(db.clone(), gens.clone()));
        let role_grant_store: Arc<dyn RoleGrantStore> = Arc::new(PgRoleGrantStore::new(db.clone(), gens.clone()));

        // SMA-446 Task A10/A12 (built here, ahead of `reconcile_starter` just below and
        // `roles` further down, since both need it too): the audit-log read+write handle.
        // `audit_log` is a single shared `Arc<dyn AuditLog>` (`PgAuditLog` over `db`) that the
        // read-side `audit_query` (A10) reads through, the denial-audit drain (A12, spawned by
        // `main.rs`) writes buffered denials into, `RoleService`'s in-txn `AuditLog::record`
        // writes through (B4), AND boot reconciliation's out-of-band audit entries write
        // through (SMA-477) — one store instance, not several (mirrors `role_grant_store`'s
        // single-shared-`Arc` posture). It is stashed on the returned state (`audit_log`
        // field, reachable via `audit_sink()`) so `main.rs` can hand it to `drain.run(sink,
        // shutdown)`. Built ABOVE the reconcile call so reconcile shares this SAME instance
        // rather than a second, windowless one — `with_query_window` takes `mut self` and
        // returns `Self`, so there is no way to build it twice and still share one `Arc`.
        let audit_log: Arc<dyn AuditLog> = Arc::new(PgAuditLog::new(db.clone()).with_query_window(cfg.audit.query_default_window_days, cfg.audit.query_max_window_days));

        // SMA-606 D2/D7: the tenancy services now drive mutation + outbox + audit on one
        // transaction and bump post-commit, so they need `audit_log` and must be constructed
        // after it. `tenancy_gen_bumper` is over the SAME `gens` handle every other authz
        // invalidation uses — the services never import `Generations` (ADR-0005).
        let tenancy_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let tenancy_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let tenancy_gen_bumper: Arc<dyn EntityGenBumper> = Arc::new(GenerationsEntityGenBumper::new(gens.clone()));
        // SMA-606 Task 6: `orgs` is the first tenancy service converted to the deps-struct +
        // UoW-reference-pattern shape; Task 7 converts `teams`/`projects` the same way below,
        // and Task 8 converts `memberships` the same way further down. `policy_gen_bumper`
        // reuses `role_gen_bumper`'s pattern (a fresh `GenerationsPolicyGenBumper` over the same
        // `gens` handle) since `create` writes a policy-changing owner grant.
        let orgs = OrganizationService::new(OrganizationServiceDeps {
            repo: PgOrganizationRepository::new(db.clone(), gens.clone()),
            uow: tenancy_uow.clone(),
            outbox: tenancy_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: tenancy_gen_bumper.clone(),
            policy_gen_bumper: Arc::new(GenerationsPolicyGenBumper::new(gens.clone())),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });
        // SMA-606 Task 7: `teams`/`projects` converted to the same deps-struct +
        // UoW-reference-pattern shape as `orgs` above, sharing the SAME `tenancy_uow`/
        // `tenancy_outbox`/`audit_log`/`tenancy_gen_bumper` instances — neither writes a
        // policy-changing row, so neither carries a `policy_gen_bumper`.
        let teams = TeamService::new(TeamServiceDeps {
            repo: PgTeamRepository::new(db.clone(), gens.clone()),
            uow: tenancy_uow.clone(),
            outbox: tenancy_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: tenancy_gen_bumper.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });
        let tool_policy_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let grant_regenerator = Arc::new(GrantRegenerator::new(
            Arc::new(PgToolGrants::new(db.clone())),
            tool_policy_outbox.clone(),
            GrantLimits {
                max_grant_bytes: cfg.tool_policies.max_grant_bytes,
                max_names: cfg.tool_policies.max_tools,
            },
            KernelIdGenerator,
            SystemClock,
        ));
        let projects = ProjectService::new(ProjectServiceDeps {
            projects: PgProjectRepository::new(db.clone(), gens.clone()),
            teams: PgTeamRepository::new(db.clone(), gens.clone()),
            uow: tenancy_uow.clone(),
            outbox: tenancy_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: tenancy_gen_bumper.clone(),
            grants_hook: grant_regenerator.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });
        // SMA-606 Task 8: `memberships` is the last tenancy service converted to the
        // deps-struct + UoW-reference-pattern shape — sharing the SAME `tenancy_uow`/
        // `tenancy_outbox`/`audit_log` instances `orgs`/`teams`/`projects` above do. Unlike
        // those three, there is deliberately no `EntityGenBumper`: memberships never feed the
        // entity slice (D7). `policy_gen` bumps the counter of `gens` that the snapshot reads, for
        // the agent grants that a detach deletes (SMA-1073).
        let memberships = MembershipService::new(MembershipServiceDeps {
            repo: PgMembershipRepository::new(db.clone()),
            listing: Arc::new(PgMembershipRepository::new(db.clone())),
            uow: tenancy_uow.clone(),
            outbox: tenancy_outbox.clone(),
            audit: audit_log.clone(),
            agent_grants: Arc::new(PgRoleGrantStore::new(db.clone(), gens.clone())),
            policy_gen: Arc::new(GenerationsPolicyGenBumper::new(gens.clone())),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });

        // SMA-477: a SECOND `PgPolicyStore` value, deliberately — the reconciler needs
        // `SystemPolicyReconciler` and `policy_store` above is typed as `Arc<dyn PolicyStore>`,
        // which cannot be downcast to it. That costs nothing and changes nothing, because what
        // has to be shared is not the struct: it is the `db` pool handle and the `Generations`
        // handle, both cloned from the same values `policy_store` holds (each an `Arc` inside).
        // So a converged policy's `policy_gen` bump lands on the very counter this replica's own
        // snapshot reads, and on the shared redis counter every other replica polls.
        let policy_reconciler: Arc<dyn SystemPolicyReconciler> = Arc::new(PgPolicyStore::new(db.clone(), gens.clone()));
        let role_reconciler: Arc<dyn SystemRoleReconciler> = Arc::new(PgSystemRoleReconciler::new(db.clone()));
        let reconcile_deps = bootstrap::ReconcileStarterDeps {
            policies: policy_reconciler,
            roles: role_reconciler,
            audit: audit_log.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        };
        bootstrap::reconcile_starter(&reconcile_deps).await.map_err(|e| AuthnError::Backend(Box::new(e)))?;

        let snapshot = Arc::new(
            PolicySnapshot::new(policy_store.clone(), role_grant_store.clone())
                .await
                .map_err(|e| AuthnError::Backend(Box::new(e)))?,
        );
        // `slices`/`decisions` backend selection mirrors `gens` above: `memory` when no redis
        // connection was opened, `redis` sharing `redis_conn` when one was (never a second,
        // independent connection).
        let slices: Arc<dyn EntitySliceLoader> = {
            let pg_loader: Arc<dyn EntitySliceLoader> = Arc::new(PgEntitySliceLoader::new(db.clone(), gens.clone()));
            match &redis_conn {
                Some((conn, _)) => Arc::new(SliceCache::from_connection(pg_loader, conn.clone(), authz_cfg.slice_cache_ttl_secs)) as Arc<dyn EntitySliceLoader>,
                None => pg_loader,
            }
        };
        let decisions: Arc<dyn DecisionCache> = match &redis_conn {
            Some((conn, _)) => Arc::new(RedisDecisionCache::from_connection(conn.clone(), authz_cfg.decision_cache_ttl_secs)),
            None => Arc::new(MemoryDecisionCache::new()),
        };

        // SMA-446 Task A12: the persistent denial-audit path. `DenialAuditBuffer::new` builds
        // the bounded ring buffer + its paired drain together (the buffer can never exist
        // without something able to drain it). The `CedarAuthorizer`'s `AuditSink` is a
        // fan-out of the log-only `TracingAuditSink` AND a `BufferedDenialAuditSink` over the
        // buffer — so every decision is still logged, and every DENIAL is additionally queued
        // for out-of-band persistence. `denial_drain` is stashed in a take-once slot on the
        // returned state; `main.rs` spawns it against the `PgAuditLog` sink (`audit_log`, built
        // above). The buffer itself is NOT retained on `AppState` (SMA-446 Task A10 removed the
        // `main.rs` overflow-observability ticker that was its only reader — overflow is now
        // observable via the real `iam_denial_audits_dropped_total` metric emitted at the push
        // site, `adapters::authz::denial_audit::DenialAuditBuffer::push`), so `denial_buf` moves
        // straight into `BufferedDenialAuditSink` rather than being cloned first.
        let (denial_buf, denial_drain) = DenialAuditBuffer::new(cfg.audit.denial_buffer_capacity);
        let buffered_denials = BufferedDenialAuditSink::new(denial_buf, Arc::new(KernelIdGenerator));
        let audit_sink: Arc<dyn AuditSink> = Arc::new(FanOutAuditSink::new(vec![
            Arc::new(TracingAuditSink) as Arc<dyn AuditSink>,
            Arc::new(buffered_denials) as Arc<dyn AuditSink>,
        ]));

        let authz = Arc::new(CedarAuthorizer::new(
            snapshot.clone(),
            slices,
            decisions,
            Arc::new(gens.clone()) as Arc<dyn GenerationsReader>,
            audit_sink.clone(),
        ));

        // Application-layer authz use cases (SMA-444 Task 18): all three share the ONE
        // `Arc<CedarAuthorizer>` built above (via `Authorize`), and `roles`/`policies` share
        // the exact `policy_store`/`role_grant_store` handles the snapshot itself reads from
        // — so a grant/policy change made through these use cases bumps the same `gens`
        // counter `authz`'s `PolicySnapshot::reload_if_stale` polls (AC1).
        // SMA-954 §6.9: `check` refuses a policy write that carries the agent marker, and
        // records the refusal in the same sink as every other authz decision.
        let authorize = Authorize::new(authz.clone() as Arc<dyn Authorizer>).with_egress_audit(audit_sink);

        // Read access to the tenancy repos, independent of `orgs`/`teams`/`projects` above
        // (those are wrapped in `OrganizationService`/etc., not exposed as bare repos) — cheap
        // fresh instances, `DatabaseConnection` clones an `Arc`-backed pool handle. Three users:
        // `RoleService::resolve_scope` (SMA-444 FIX 2), and, through ONE shared `TenancyNodes`,
        // the stored-PRN check of `ServiceAccountService::create`/`list` and
        // `ApiKeyService::issue` (SMA-646).
        let tenancy_orgs: Arc<dyn OrganizationRepository> = Arc::new(PgOrganizationRepository::new(db.clone(), gens.clone()));
        let tenancy_teams: Arc<dyn TeamRepository> = Arc::new(PgTeamRepository::new(db.clone(), gens.clone()));
        let tenancy_projects: Arc<dyn ProjectRepository> = Arc::new(PgProjectRepository::new(db.clone(), gens.clone()));
        let tenancy_nodes = TenancyNodes {
            orgs: tenancy_orgs.clone(),
            teams: tenancy_teams.clone(),
            projects: tenancy_projects.clone(),
        };
        // SMA-446 Task B4 (the UoW reference pattern B5-B7 copy): `roles` drives its
        // grant/revoke mutation + outbox event + audit entry through ONE `SeaOrmUnitOfWork`
        // transaction (`role_uow`), then an awaited, best-effort `GenerationsPolicyGenBumper`
        // post-commit bump (`role_gen_bumper`) over the SAME `gens` handle every other authz
        // mutation in this composition root bumps — `RoleService` itself never imports
        // `Generations` directly (ADR-0005), only through the `PolicyGenBumper` port.
        let role_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let role_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let role_gen_bumper: Arc<dyn PolicyGenBumper> = Arc::new(GenerationsPolicyGenBumper::new(gens.clone()));
        let roles = RoleService::new(RoleServiceDeps {
            grants: role_grant_store.clone(),
            // SMA-676: the read port for `list`'s query path and `grant`'s idempotency
            // pre-check. A second `PgRoleGrantStore` value over the same `db` and `gens`
            // handles — the struct is not what must be shared (the SMA-477 policy-store note).
            query: Arc::new(PgRoleGrantStore::new(db.clone(), gens.clone())),
            orgs: tenancy_orgs,
            teams: tenancy_teams,
            projects: tenancy_projects,
            // SMA-649: `RoleService::resolve_principal` confirms a grant's target principal PRN
            // against the stored row. A fresh handle over the same `db` (a cheap pool clone).
            principals: Arc::new(PgPrincipalRepository::new(db.clone())),
            authorize: authorize.clone(),
            uow: role_uow.clone(),
            outbox: role_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: role_gen_bumper.clone(),
            // SMA-932: the guard works on the transaction of `revoke`, so a separate store value
            // over the same `db` and `gens` is enough (see `query` above).
            last_admin: Arc::new(PgRoleGrantStore::new(db.clone(), gens.clone())),
            agent_grants_enabled: authz_cfg.agent_grants_enabled,
            ids: KernelIdGenerator,
            clock: SystemClock,
        });
        // SMA-446 Task B5 (copies Task B4's `roles` wiring immediately above): `policies`
        // drives its put/delete mutation + outbox event + audit entry through its OWN
        // `SeaOrmUnitOfWork` transaction (`policy_uow` — a fresh instance is fine, `db.clone()`
        // is a cheap `Arc`-backed pool handle, mirrors `role_uow`), then an awaited,
        // best-effort `GenerationsPolicyGenBumper` post-commit bump over the SAME `gens`
        // handle every other authz mutation in this composition root bumps.
        let policy_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let policy_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let policy_gen_bumper: Arc<dyn PolicyGenBumper> = Arc::new(GenerationsPolicyGenBumper::new(gens.clone()));
        let policies = PolicyService::new(PolicyServiceDeps {
            policies: policy_store.clone(),
            authorize: authorize.clone(),
            uow: policy_uow,
            outbox: policy_outbox,
            audit: audit_log.clone(),
            gen_bumper: policy_gen_bumper,
            access: Arc::new(PgPlatformAccessGuard),
            // SMA-1120: not the `slices` handle of the authorizer. That one can be a Redis cache, and the
            // lockout check must not decide on an old principal.
            slices: Arc::new(PgEntitySliceLoader::new(db.clone(), gens.clone())),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });

        // SMA-446 Task A10: the read-side audit query service, over the SAME `audit_log`
        // handle built above.
        let audit_query = AuditQueryService::new(audit_log.clone(), authorize.clone());

        // SMA-469: the dead-letter surface over parked `event_outbox` rows. Its own
        // `SeaOrmUnitOfWork` (a fresh instance is fine — `db.clone()` is a cheap
        // `Arc`-backed pool handle, mirroring `role_uow`/`policy_uow`), so replay/discard
        // and their audit entry commit atomically on one transaction.
        let dead_letter_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let dead_letters = DeadLetterService::new(DeadLetterDeps {
            dead: Arc::new(PgDeadLetters::new(db.clone())),
            uow: dead_letter_uow,
            audit: audit_log.clone(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
            authorize: authorize.clone(),
        });

        // SMA-481: retirement of orphaned system-owned rows. `retirer` is the one instance
        // this composition root ever builds (a brand-new, narrow port with a single call
        // site, unlike the shared stores below) — but `outbox`/`gen_bumper`/`audit`/`ids`/
        // `clock`/`authorize` are the SAME `role_outbox`/`role_gen_bumper`/`audit_log`/
        // `KernelIdGenerator`/`SystemClock`/`authorize` handles `roles`/`bootstrap_seeder`
        // already share above (not fresh instances): `PgOutbox` is a stateless marker and
        // `GenerationsPolicyGenBumper` only matters via the `gens` handle it wraps, so reusing
        // these Arcs costs nothing and keeps a retirement's event/audit/policy_gen bump on the
        // identical shared handles every other authz mutation in this file bumps (mirrors the
        // `role_grant_store` field doc's rationale for why THIS exact instance matters).
        let retirement = SystemRetirementService::new(SystemRetirementDeps {
            retirer: Arc::new(PgSystemRowRetirer::new(db.clone())),
            outbox: role_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: role_gen_bumper.clone(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
            authorize: authorize.clone(),
        });

        // Shares the SAME `role_grant_store` handle `roles`/`snapshot` do (Task 21b): a
        // bootstrap-admin seed bumps the identical `policy_gen` counter `CedarAuthorizer`
        // polls, exactly like every other role-grant mutation in this composition root.
        let bootstrap_seeder = BootstrapAdminSeeder::new(BootstrapAdminSeederDeps {
            admins_config: authz_cfg.bootstrap_admins.clone(),
            grants: role_grant_store.clone(),
            // SMA-468: the SAME uow/outbox/audit/gen_bumper instances `roles` uses, so a
            // seeded grant is written and audited exactly like an operator-issued one.
            uow: role_uow.clone(),
            outbox: role_outbox.clone(),
            audit: audit_log.clone(),
            gen_bumper: role_gen_bumper.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
        });

        // --- SMA-445 Task 19: API-key auth router + service-account/api-key services -------
        // `api_key_hasher`/`api_key_cache` are the SAME shared instances `api_key_auth`
        // verifies/reads through and `api_keys`/`service_accounts` mint/evict through — a
        // revoke/archive's `cache.evict` must be visible to `api_key_auth.resolve`'s
        // `cache.get` without a second cache instance to keep in sync (mirrors
        // `role_grant_store`'s single-shared-`Arc` posture above). `pepper()` surfaces
        // `ApiKeyConfig`'s own decode/length validation — `IamConfig::validate` already
        // guarantees this succeeds for a boot-time config that went through it, but `AppState::
        // new` takes a bare `&IamConfig` (main.rs calls `validate()` separately), so this is a
        // real fallible step here, not a redundant belt-and-braces check.
        let api_key_pepper = cfg.api_keys.pepper().map_err(|e| AuthnError::Backend(Box::new(e)))?;
        let api_key_hasher = HmacSecretHasher::new(api_key_pepper);
        let api_key_cache: Arc<dyn ApiKeyValidationCache> = match cfg.api_keys.introspect_cache.backend {
            ApiKeyCacheBackend::Memory => Arc::new(MemoryApiKeyCache::new(cfg.api_keys.introspect_cache.ttl_secs)),
            ApiKeyCacheBackend::Redis => {
                // SMA-485: reuse the SHARED `redis_conn` opened above ONLY when the two
                // configured URLs match textually after trimming (`shares_one_connection`, D1) —
                // that is SMA-444 Task 21's one-connection-per-deployment optimisation, and it is
                // sound precisely when both URLs name the same endpoint. Before SMA-485 the reuse
                // was unconditional, so an operator who pointed `api_keys.introspect_cache` at a
                // second Redis got the authz one anyway: the URL `IamConfig::validate` REQUIRES
                // was then discarded, and SMA-476 D1's per-connection breaker isolation silently
                // did not hold (one connection, one breaker, so an authz outage short-circuited
                // API-key introspection against a healthy backend).
                //
                // The URL is read BEFORE the match, so a missing one is a loud wiring defect
                // rather than a silent fallback to the authz connection (D2) — matching the
                // authz arm above and the JWKS arm below. `IamConfig::validate` rejects that
                // config at boot; `AppState::new` takes a bare `&IamConfig`, so this stays a
                // real fallible step here.
                let api_key_url = cfg
                    .api_keys
                    .introspect_cache
                    .redis_url
                    .as_ref()
                    .map(RedactedUrl::as_str)
                    .ok_or_else(|| AuthnError::Backend("api_keys.introspect_cache.backend = \"redis\" without redis_url (IamConfig::validate must run first)".into()))?;
                //
                // The dial failure is re-wrapped with the config key that caused it. Before
                // SMA-485 there was at most ONE Redis dial in this function, so a bare
                // "Connection refused" was unambiguous; now there can be two, and this is the one
                // whose URL was previously ignored — i.e. the one most likely to hold a stale or
                // placeholder value that has never been dialled before. The message names the KEY,
                // never the URL: a `redis::RedisError` does not echo the URL it failed on, and
                // that posture (SMA-476 D4) is deliberate, since this string reaches the logs.
                let conn = match &redis_conn {
                    Some((conn, authz_url)) if shares_one_connection(authz_url, api_key_url) => conn.clone(),
                    _ => connect_redis(api_key_url, RedisRole::ApiKeys)
                        .await
                        .map_err(|e| AuthnError::Backend(format!("api_keys.introspect_cache.redis_url is unreachable ({e}) — since SMA-485 it is dialled rather than ignored").into()))?,
                };
                Arc::new(RedisApiKeyCache::from_connection(conn, cfg.api_keys.introspect_cache.ttl_secs))
            }
        };

        let api_key_auth = AuthenticateApiKey::new(
            PgApiKeyRepository::new(db.clone()),
            PgPrincipalRepository::new(db.clone()),
            api_key_hasher.clone(),
            SystemClock,
            api_key_cache.clone(),
            PgMembershipRepository::new(db.clone()),
            cfg.api_keys.clone(),
            Arc::new(PgServiceAccountRepository::new(db.clone())),
        );
        // SMA-446 Task B7 (copies Task B4-B6's UoW-wiring pattern above): `service_accounts`
        // drives its create/archive mutation + outbox event through its OWN `SeaOrmUnitOfWork`
        // transaction (`service_account_uow` — a fresh instance is fine, `db.clone()` is a
        // cheap `Arc`-backed pool handle). OUTBOX-ONLY, like `users` above: no audit entry, no
        // generation bump. `archive`'s post-commit cache-evict runs over the SAME
        // `api_key_cache` handle `api_key_auth`/`api_keys` read/evict through.
        let service_account_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let service_account_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let service_accounts = ServiceAccountService::new(ServiceAccountServiceDeps {
            repo: PgServiceAccountRepository::new(db.clone()),
            keys: Arc::new(PgApiKeyRepository::new(db.clone())) as Arc<dyn ApiKeyRepository>,
            cache: api_key_cache.clone(),
            authorize: authorize.clone(),
            nodes: tenancy_nodes.clone(),
            uow: service_account_uow,
            outbox: service_account_outbox,
            ids: KernelIdGenerator,
            clock: SystemClock,
        });
        // SMA-446 Task B6 (copies Task B4/B5's `roles`/`policies` wiring above): `api_keys`
        // drives its issue/revoke mutation + outbox event + audit entry through its OWN
        // `SeaOrmUnitOfWork` transaction (`api_key_uow` — a fresh instance is fine, `db.clone()`
        // is a cheap `Arc`-backed pool handle, mirrors `role_uow`/`policy_uow`). Unlike
        // `roles`/`policies`, there is NO post-commit generation bump here — API-key
        // issue/revoke never touch `policy_gen`/`entity_gen` (`ApiKeyServiceDeps`'s own doc);
        // the post-commit step this service DOES run (`revoke`'s cache-evict) is over the SAME
        // `api_key_cache` handle `api_key_auth` reads through, already threaded below.
        let api_key_uow: Arc<dyn UnitOfWork> = Arc::new(SeaOrmUnitOfWork::new(db.clone()));
        let api_key_outbox: Arc<dyn Outbox> = Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit));
        let api_keys = ApiKeyService::new(ApiKeyServiceDeps {
            keys: PgApiKeyRepository::new(db.clone()),
            service_accounts: PgServiceAccountRepository::new(db.clone()),
            grants: role_grant_store.clone(),
            authorize: authorize.clone(),
            nodes: tenancy_nodes.clone(),
            hasher: api_key_hasher.clone(),
            entropy: OsRngKeyEntropy,
            cache: api_key_cache,
            uow: api_key_uow,
            outbox: api_key_outbox,
            audit: audit_log.clone(),
            ids: KernelIdGenerator,
            clock: SystemClock,
            config: cfg.api_keys.clone(),
        });
        // SMA-793: the two principal checks of an agent run. The bind check takes the D15 guard
        // of `api_keys` itself, so a bind and a key issue run the same checks (spec §5.11).
        let agent_principals = AgentPrincipalService::new(AgentPrincipalServiceDeps {
            nodes: tenancy_nodes.clone(),
            principals: Arc::new(PgPrincipalRepository::new(db.clone())),
            service_accounts: Arc::new(PgServiceAccountRepository::new(db.clone())),
            memberships: Arc::new(PgMembershipRepository::new(db.clone())),
            grants: role_grant_store.clone(),
            authorize: authorize.clone(),
            guard: api_keys.issue_guard(),
        });

        let authn_cfg = &cfg.authn;
        if authn_cfg.accept_invalid_tls {
            tracing::warn!("accept_invalid_tls is enabled: TLS certificate verification for IdP discovery/JWKS fetches is DISABLED — test-only configuration, never use in production");
        }
        // The collapse itself, and why `AcceptInvalid` wins if both somehow arrive, live on
        // `idp_tls_for` — extracted so the config→adapter hop is unit-testable without a database.
        let idp_tls = idp_tls_for(authn_cfg);
        let fetcher = HttpJwksFetcher::new(Duration::from_secs(authn_cfg.http_timeout_secs), idp_tls)?;
        let ttl = Duration::from_secs(authn_cfg.jwks_ttl_secs);
        let cooldown = Duration::from_secs(authn_cfg.jwks_refresh_cooldown_secs);
        let authenticator = match authn_cfg.jwks_cache.backend {
            JwksCacheBackend::Memory => WiredAuthenticator::Memory(Arc::new(OidcAuthenticator::new(
                authn_cfg.issuers.clone(),
                JwksProvider::new(fetcher, InMemoryJwksCache::new(), SystemClock, ttl, cooldown),
                authn_cfg.leeway_secs,
                authn_cfg.max_token_bytes,
            )?)),
            JwksCacheBackend::Redis => {
                // `IamConfig::validate` rejects a redis backend without a URL at boot; a
                // `None` here is a wiring defect, not an operator error.
                let redis_url = authn_cfg
                    .jwks_cache
                    .redis_url
                    .as_ref()
                    .map(RedactedUrl::as_str)
                    .ok_or_else(|| AuthnError::Backend("jwks_cache.backend = \"redis\" without redis_url (IamConfig::validate must run first)".into()))?;
                let cache = RedisJwksCache::connect(redis_url, authn_cfg.jwks_ttl_secs).await?;
                WiredAuthenticator::Redis(Arc::new(OidcAuthenticator::new(
                    authn_cfg.issuers.clone(),
                    JwksProvider::new(fetcher, cache, SystemClock, ttl, cooldown),
                    authn_cfg.leeway_secs,
                    authn_cfg.max_token_bytes,
                )?))
            }
        };

        let jit_flags = authn_cfg
            .issuers
            .iter()
            .map(|issuer_cfg| Issuer::parse(&issuer_cfg.issuer).map(|issuer| (issuer, issuer_cfg.jit_provisioning)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AuthnError::Backend(e.to_string().into()))?;
        let authn = AuthenticateToken::new(
            authenticator,
            PgExternalIdentityRepository::new(db.clone()),
            PgPrincipalRepository::new(db.clone()),
            PgMembershipRepository::new(db.clone()),
            role_grant_store.clone(),
            KernelIdGenerator,
            SystemClock,
            JitPolicy::from_issuers(&jit_flags),
        );
        let invitation_store: Arc<dyn InvitationStore> = Arc::new(PgInvitationStore::new(db.clone()));
        // SMA-974: both issuer settings are deprecated and have no effect. One `warn` per set value.
        for (issuer, setting) in authn_cfg.deprecated_invitation_settings() {
            tracing::warn!(issuer, setting, "this issuer setting has no effect since IAM 0.8.0 and a later release removes it");
        }
        // SMA-700: ONE replay store for the whole process, shared by every `AppState` clone through
        // the verifier's `Arc` (D3). Correct only with one IAM replica (R2).
        let authn = if authn_cfg.dpop.enabled {
            let dpop = &authn_cfg.dpop;
            let verifier = DpopProofVerifier::new(
                Arc::new(JoseDpopProofChecker),
                Arc::new(InMemoryReplayStore::new(dpop.replay_capacity, dpop.per_key_quota, dpop.per_subject_quota)),
                Arc::new(SystemClock),
                &dpop.forwarded_base_urls,
                dpop.iat_window_secs,
            )
            .map_err(|e| AuthnError::Backend(e.into()))?;
            tracing::info!(
                forwarded_base_urls = dpop.forwarded_base_urls.len(),
                iat_window_secs = dpop.iat_window_secs,
                replay_capacity = dpop.replay_capacity,
                "DPoP is on: Introspect checks a forwarded DPoP proof, and IsAuthorized accepts the one follow-up"
            );
            authn.with_dpop(Arc::new(verifier))
        } else {
            authn
        };

        // SMA-712: the operator identity-link calls. The issuer set is the one `jit_flags`
        // parsed from `authn.issuers` above, so a link can only name an issuer that IAM accepts
        // a token from. Its own `SeaOrmUnitOfWork`, like `dead_letter_uow`: each write and its
        // audit entry commit on one transaction, on the shared `audit_log` handle.
        let user_identities = UserIdentityService::new(UserIdentityDeps {
            authorize: authorize.clone(),
            links: Arc::new(PgIdentityLinkStore::new(db.clone())),
            uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
            audit: audit_log.clone(),
            issuers: jit_flags.iter().map(|(issuer, _)| issuer.clone()).collect(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
        });

        // SMA-928: the user search and the member-picker lookup. It shares the one `TenancyNodes`,
        // so its stored-PRN check is the same as the other services'. Its own `SeaOrmUnitOfWork`
        // writes the lookup audit record on the shared `audit_log` handle.
        let user_directory = UserDirectoryService::new(UserDirectoryDeps {
            authorize: authorize.clone(),
            nodes: tenancy_nodes.clone(),
            directory: Arc::new(PgUserDirectory::new(db.clone())),
            uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
            audit: audit_log.clone(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
        });

        // SMA-930: the invite calls. Its own `SeaOrmUnitOfWork` writes the create, the renew and
        // the cancel with their audit record on the shared `audit_log` handle. SMA-974: the link
        // token uses the entropy and the keyed hasher of the API keys, with its own hash prefix.
        let links = LinkIssuer::new(Arc::new(OsRngKeyEntropy), Arc::new(api_key_hasher.clone()));
        // SMA-974: the accept writes the membership, the role, their events and their audit
        // records, and bumps the policy generation after the commit, as `RoleService` does.
        let invitation_accept = InvitationAcceptService::new(InvitationAcceptDeps {
            authorize: authorize.clone(),
            nodes: tenancy_nodes.clone(),
            invitations: invitation_store.clone(),
            principals: Arc::new(PgPrincipalRepository::new(db.clone())),
            service_accounts: Arc::new(PgServiceAccountRepository::new(db.clone())),
            memberships: Arc::new(PgMembershipRepository::new(db.clone())),
            grants: role_grant_store.clone(),
            links: links.clone(),
            uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
            outbox: Arc::new(PgOutbox::new(cfg.outbox.wake_on_commit)),
            audit: audit_log.clone(),
            gen_bumper: role_gen_bumper.clone(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
        });
        let invitations = InvitationService::new(InvitationDeps {
            authorize: authorize.clone(),
            nodes: tenancy_nodes.clone(),
            invitations: invitation_store,
            uow: Arc::new(SeaOrmUnitOfWork::new(db.clone())),
            audit: audit_log.clone(),
            ids: Arc::new(KernelIdGenerator),
            clock: Arc::new(SystemClock),
            links,
        });

        if !authz_cfg.enforce_tenancy {
            tracing::warn!(
                "enforce_tenancy is disabled: the tenancy-adapter authorization guards are bypassed — org/team/project/membership CRUD, and Action::CreateUser on POST /v1/users and UserService.CreateUser. Application-layer authorization (policies, role grants, service accounts, API keys, audit, outbox dead letters, system retirement, user identity links, invitations) still applies. Test-only configuration, never use in production"
            );
        }

        Ok(AppState {
            db,
            orgs,
            teams,
            projects,
            memberships,
            users,
            authn,
            authz,
            snapshot,
            introspect_body_limit: cfg.authn.max_token_bytes + INTROSPECT_BODY_OVERHEAD_BYTES,
            grpc_max_token_bytes: cfg.authn.max_token_bytes,
            roles,
            policies,
            authorize,
            role_grant_store,
            enforce_tenancy: authz_cfg.enforce_tenancy,
            bootstrap_seeder,
            api_key_auth,
            service_accounts,
            api_keys,
            agent_principals,
            api_key_prefix: cfg.api_keys.key_prefix.clone(),
            api_key_introspect_body_limit: cfg.api_keys.max_token_bytes + INTROSPECT_BODY_OVERHEAD_BYTES,
            audit_query,
            dead_letters,
            user_identities,
            user_directory,
            invitations,
            invitation_accept,
            retirement,
            capabilities: crate::service_info::Capabilities::from_config(cfg),
            tool_policies: None,
            models: None,
            usage_exports: None,
            tenancy_nodes: tenancy_nodes.clone(),
            tool_policy_outbox,
            grant_regenerator,
            gens: gens.clone(),
            audit_log,
            denial_drain: Arc::new(Mutex::new(Some(denial_drain))),
        })
    }
}

/// Opens `redis_url` and wraps it in a breaker-guarded [`RedisHandle`] — shared by every
/// redis-backed cache `AppState::new` wires (the authz `Generations`/`RedisDecisionCache`/
/// `SliceCache` trio, SMA-444 Task 21; the API-key `RedisApiKeyCache`, SMA-445 Task 19, when
/// [`shares_one_connection`] says its configured URL matches the authz one — otherwise that cache
/// gets its OWN handle from this same function, SMA-485). The `redis_conn` LOCAL BINDING in
/// `AppState::new` is not to be confused with the `paigasus-redis` CRATE this delegates to
/// (SMA-726). Mirrors `RedisJwksCache::connect`'s connect pattern.
///
/// Delegates to [`paigasus_redis::connect`] for the tuned reconnect retry budget
/// (SMA-473) and the per-connection circuit breaker (SMA-476) — this function owns only the
/// `AuthnError` mapping. `role` labels this connection's breaker metrics; a SHARED connection
/// reports every command as `authz`, including the API-key cache's (SMA-476 D10, as amended by
/// SMA-485 D1: sharing now requires the two URLs to match).
async fn connect_redis(redis_url: &str, role: RedisRole) -> Result<RedisHandle, AuthnError> {
    paigasus_redis::connect(redis_url, role).await.map_err(|e| AuthnError::Backend(Box::new(e)))
}

/// Whether the API-key introspect cache may reuse the authz connection: textual equality of the
/// two configured URLs after trimming, **not** endpoint identity (SMA-485 D1).
///
/// `redis://cache:6379` and `redis://cache:6379/0` name one backend spelled two ways and
/// deliberately get two connections — erring toward a second connection is wasteful, never wrong
/// (the key namespaces are disjoint: `iam:apikey:` vs `iam:authz:*` vs `iam:jwks:`), whereas
/// erring the other way is what SMA-485 exists to fix. Normalising through redis-rs was declined
/// because it would not resolve the motivating case either — `redis://localhost:6379` vs
/// `redis://127.0.0.1:6379` differs by HOST, which no parser resolves at config-read time — while
/// putting credential comparison (`ConnectionInfo` carries `password`) into the composition root.
///
/// The trim is load-bearing, not cosmetic. `IamConfig::validate` trims `authn.issuers` but no
/// `redis_url`, and URL parsing strips surrounding C0 controls and spaces — so a trailing newline
/// from an env-var override dials perfectly well and would differ only textually, silently
/// splitting a deployment the operator believes is unified.
pub(crate) fn shares_one_connection(authz_url: &str, api_key_url: &str) -> bool {
    authz_url.trim() == api_key_url.trim()
}

/// Collapses the two `AuthnConfig` TLS fields into the single [`IdpTls`] the JWKS fetcher takes
/// (SMA-558).
///
/// `validate()` rejects accept_invalid_tls + a bundle, so this collapse is not lossy: at most one
/// arm's data is ever meaningful. `AcceptInvalid` wins if both somehow arrive (an embedder that
/// skipped validate()), which is the safe direction — it cannot silently pretend a bundle is in
/// force.
///
/// Extracted from `AppState::new` purely so it can be tested. Inline, this was the ONLY site that
/// reads `authn.extra_ca_bundle_path`, and it sat behind a `DatabaseConnection` — so the whole
/// config→adapter hop was Docker-gated and uncovered. `tests/authn_private_ca.rs` enters at
/// `IdpTls` and could not see it: hard-wiring `extra_bundle: None` here, or inverting the
/// `accept_invalid_tls` branch, left every test in the tree green while the shipped feature did
/// nothing at all.
pub(crate) fn idp_tls_for(authn_cfg: &AuthnConfig) -> IdpTls<'_> {
    if authn_cfg.accept_invalid_tls {
        IdpTls::AcceptInvalid
    } else {
        IdpTls::Verify {
            extra_bundle: authn_cfg.extra_ca_bundle_path.as_deref(),
        }
    }
}

/// Liveness only — stateless, so it is testable without a database.
pub fn health_router() -> Router {
    Router::new().route("/healthz", get(healthz))
}

/// DB-backed readiness alone, on its own `Router<AppState>`-turned-`Router` (mirrors
/// [`health_router`]'s standalone posture) — split out of the old inline `router()` body so
/// [`router`] can merge it in at the top level, OUTSIDE both [`app_routes`]'s
/// `http_metrics_layer` and `TraceLayer`/`TimeoutLayer` (SMA-446 Unit 3): a 15s Prometheus scrape
/// hitting `/metrics`, or a liveness/readiness poller hitting `/healthz`/`/readyz`, must not spam
/// a request-span trace log every tick nor inflate the RED (rate/errors/duration) metrics with
/// health-check traffic. Since SMA-571, production composes its own `/readyz` differently —
/// `adapters::boot::boot_http_router`'s `readyz` handler reads the boot slot directly rather
/// than merging this router — so `serve_http` no longer merges this at all; only `router` (the
/// test harness) does.
fn readyz_router(state: AppState) -> Router {
    Router::new().route("/readyz", get(readyz)).with_state(state)
}

/// The `/v1` tenancy API + authn/api-key introspection — every route EXCEPT `/healthz`/
/// `/readyz` (see [`readyz_router`]/[`health_router`], deliberately excluded). The tenancy
/// routes (organizations/teams/projects/memberships/users) sit on their own sub-router
/// carrying the bearer-enforcement `route_layer` (D14 — attached HERE, inside `app_routes`,
/// not in `serve_http`, so the `oneshot` test harness exercises it); `POST
/// /v1/authn/introspect` and `POST /v1/authn/api-keys/introspect` are merged OUTSIDE that
/// layer and stay unauthenticated (spec §7.4). [`paigasus_observability::http_metrics_layer`]
/// is applied LAST, over this entire (merged) subtree — so every app route, matched or not,
/// including a 401 from the bearer-enforcement middleware, is recorded — but NEITHER
/// `/healthz` NOR `/readyz` NOR `/metrics` is, since none of them are part of this `Router`
/// instance (SMA-446 Unit 3, mirrors the gateway's identical `http_metrics_layer` placement,
/// `paigasus-gateway::adapters::http::router`, minus the health-route inclusion that router
/// deliberately keeps and this one deliberately excludes).
fn app_routes(state: AppState) -> Router {
    let caps = state.capabilities;
    let mut protected = Router::new()
        .merge(organizations::router())
        .merge(teams::router())
        .merge(projects::router())
        .merge(memberships::router())
        .merge(invitations::router())
        .merge(users::router())
        .merge(service_accounts::router())
        .merge(dead_letters::router())
        // The descriptor itself is always mounted and always inside the bearer layer (SMA-505).
        .merge(service_info::router())
        // WhoAmI is always mounted too, and for the same reason it is bearer-enforced: being
        // inside this layer is what provisions the caller (SMA-632 D11 — no capability gate).
        .merge(authn::whoami_router());
    // SMA-505: a disabled capability's routes are NOT REGISTERED, so they 404 exactly as they
    // would on a build predating the feature. `is-authorized` is deliberately outside this
    // branch — it is the gateway's per-request primitive, not policy administration.
    if caps.authz_admin {
        protected = protected.merge(authz::admin_router()).merge(system_retirement::router());
    }
    protected = protected.merge(authz::decision_router());
    if caps.apikeys_management {
        protected = protected.merge(api_keys::router());
    }
    if caps.audit_query {
        protected = protected.merge(audit::router());
    }
    if caps.tool_policies {
        protected = protected.merge(tool_policies::router());
    }
    // SMA-986: ALWAYS mounted, like the gRPC `ModelService`. Each handler answers
    // `capability-disabled("iam.models")` when the capability is off.
    protected = protected.merge(models::router());
    let protected = protected
        // `route_layer` (not `layer`): the enforcement covers exactly the routes defined
        // above and never the merged-in `/healthz`/`/readyz`/introspect or the 404 fallback.
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), auth_middleware::require_bearer))
        .with_state(state.clone());
    let authn_api = authn::router(state.introspect_body_limit).with_state(state.clone());
    // `POST /v1/authn/api-keys/introspect` (SMA-445 Task 20): unauthenticated like `authn_api`
    // above — merged OUTSIDE `protected`, so the bearer-enforcement `route_layer` never covers
    // it (spec §10.2, mirrors `authn::router`'s own posture exactly).
    let api_key_introspect_api = api_keys::introspect_router(state.api_key_introspect_body_limit).with_state(state);
    Router::new()
        .merge(protected)
        .merge(authn_api)
        .merge(api_key_introspect_api)
        .layer(paigasus_observability::http_metrics_layer("iam"))
        // SMA-504 D10: outside the metrics layer and therefore outside the bearer middleware, so
        // a 401 is still attributable. Attached HERE rather than in `serve_http` for the same
        // reason the bearer layer is: `router()` is what the `oneshot` test harness builds, and a
        // layer added in `serve_http` would be invisible to every existing integration test.
        // `/healthz`, `/readyz` and `/metrics` are merged ABOVE this router and stay outside.
        .layer(paigasus_observability::CorrelationLayer)
}

/// Full HTTP surface for the `oneshot`-based test harness: liveness + DB-backed readiness
/// (outside any layer) merged with [`app_routes`] (the `http_metrics_layer`-wrapped tenancy/
/// authn API). Deliberately carries no `TraceLayer`/`TimeoutLayer` and no `/metrics` route —
/// since SMA-571, `TraceLayer`/`TimeoutLayer` are [`traced_app_routes`]-only concerns and the
/// `/metrics` merge is [`crate::adapters::boot::boot_http_router`]-only, both production wiring
/// relocated out of `serve_http` (which no longer composes a router at all — see its doc).
pub fn router(state: AppState) -> Router {
    health_router().merge(readyz_router(state.clone())).merge(app_routes(state))
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

async fn readyz(State(state): State<AppState>) -> impl IntoResponse {
    ping_readiness(&state).await
}

/// `app_routes` under the production `TraceLayer`/`TimeoutLayer` — extracted verbatim from
/// `serve_http`'s body so `adapters::boot::Serving` builds the SAME value the listener used to
/// build inline (SMA-571). `/healthz`, `/readyz` and `/metrics` stay outside it, as always.
pub fn traced_app_routes(state: AppState, request_timeout: Duration) -> Router {
    // `TimeoutLayer::new` is deprecated since tower-http 0.6.7 in favor of
    // `with_status_code`; `REQUEST_TIMEOUT` (408) reproduces `new`'s prior default.
    app_routes(state)
        .layer(TraceLayer::new_for_http())
        .layer(TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, request_timeout))
}

/// The database-ping half of readiness, split out of [`readyz`] so `adapters::boot`'s
/// slot-aware handler can reuse it rather than duplicate the ping and its logging (SMA-571).
pub async fn ping_readiness(state: &AppState) -> (StatusCode, Json<serde_json::Value>) {
    match crate::adapters::persistence::ping_database(&state.db).await {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ready" }))),
        Err(e) => {
            tracing::warn!(error = %e, "readiness check failed: database ping error");
            (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "status": "unready" })))
        }
    }
}

/// Serve `app` on an ALREADY-BOUND `listener` until `shutdown` resolves.
///
/// The bind moved out to `main.rs` (SMA-571 §3.3): binding inside this function meant binding
/// inside a spawned task, which gave no ordering guarantee that the socket was listening before
/// the migration started — and deferred a bind failure (`EADDRINUSE`) until after the whole
/// migration window, reporting the migration's error rather than the bind's.
///
/// Router composition also moved out: `main.rs` now builds
/// [`boot_http_router`](crate::adapters::boot::boot_http_router), which owns `/healthz`,
/// `/readyz` and `/metrics` permanently and falls through to the deferred slot — the slot's
/// delegated arm serving [`traced_app_routes`], which is what this function used to compose
/// inline together with [`health_router`]/[`readyz_router`] and the same-port `/metrics` merge.
pub async fn serve_http(listener: tokio::net::TcpListener, app: Router, shutdown: impl std::future::Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::JwksCacheConfig;

    /// SMA-469 + SMA-505: axum panics AT REGISTRATION time (inside `.route`/`.merge`, not
    /// later at request time) when two patterns conflict — never a compile error. This
    /// reproduces `app_routes`'s exact `protected` merge chain (sans `route_layer`/
    /// `with_state`, which attach a `Service` layer / a state value and never touch routing)
    /// for all EIGHT capability combinations, so a conflict panics THIS test rather than
    /// surfacing only when `AppState::new` first runs against a real database — whether it is
    /// reachable unconditionally (the specific risk SMA-469 guards: the literal
    /// `/v1/outbox/dead-letters/replay` vs. the parameterized `/v1/outbox/dead-letters/{id}/
    /// replay` differ in segment count, so axum's `matchit` router has no ambiguity between
    /// them) or only under one particular flag combination.
    #[test]
    fn protected_router_merge_has_no_path_conflicts_in_any_capability_combination() {
        for authz_admin in [false, true] {
            for apikeys_management in [false, true] {
                for audit_query in [false, true] {
                    let mut r: Router<AppState> = Router::new()
                        .merge(organizations::router())
                        .merge(teams::router())
                        .merge(projects::router())
                        .merge(memberships::router())
                        .merge(invitations::router())
                        .merge(users::router())
                        .merge(service_accounts::router())
                        .merge(dead_letters::router())
                        .merge(service_info::router())
                        .merge(authn::whoami_router())
                        .merge(authz::decision_router());
                    if authz_admin {
                        r = r.merge(authz::admin_router()).merge(system_retirement::router());
                    }
                    if apikeys_management {
                        r = r.merge(api_keys::router());
                    }
                    if audit_query {
                        r = r.merge(audit::router());
                    }
                    r = r.merge(tool_policies::router());
                    let _ = r;
                }
            }
        }
    }

    /// SMA-632 put `/v1/authn/whoami` INSIDE `protected` while `/v1/authn/introspect` stays
    /// OUTSIDE it. axum panics at REGISTRATION time on a pattern conflict, so this proves that
    /// `/v1/authn/whoami` does not collide with `authn::router`'s or `api_keys::introspect_router`'s
    /// paths across the outer merge, and fails here rather than at the first request in
    /// production. This is a stand-in for `app_routes`'s outer merge, not a full reproduction:
    /// `app_routes` merges about ten routers, and this test's stand-in holds only a few of them.
    /// A collision involving a router absent from this stand-in would not be caught here.
    #[test]
    fn outer_router_merge_has_no_path_conflicts() {
        let protected: Router<AppState> = Router::new().merge(service_info::router()).merge(authn::whoami_router());
        let authn_api: Router<AppState> = authn::router(4096);
        let api_key_introspect_api: Router<AppState> = api_keys::introspect_router(4096);
        // The merge itself is the assertion: a conflicting pair panics here.
        let _merged: Router<AppState> = Router::new().merge(protected).merge(authn_api).merge(api_key_introspect_api);
    }

    /// SMA-485 D1: the API-key introspect cache reuses the authz connection on TEXTUAL equality
    /// after trimming — deliberately not endpoint identity. Every row here is a spelling D1
    /// names explicitly, so the accepted costs are executable rather than prose.
    ///
    /// Trimming is not cosmetic: URL parsing strips leading/trailing C0 controls and spaces, so
    /// `redis://a:6379\n` (an env-var override or a heredoc'd secret) DIALS FINE and would
    /// otherwise split a deployment the operator believes is unified — silently, since the only
    /// symptom is an `iam_redis_breaker_state{role="api_keys"}` series that reads as deliberate.
    #[test]
    fn shares_one_connection_is_trimmed_textual_equality() {
        for (authz, api_key, expected, why) in [
            ("redis://a:6379", "redis://a:6379", true, "identical: SMA-444 Task 21's optimisation"),
            ("redis://a:6379", "redis://a:6379\n", true, "trailing newline is trimmed"),
            (" redis://a:6379 ", "redis://a:6379", true, "surrounding spaces are trimmed"),
            ("redis://a:6379", "redis://a:6379/0", false, "accepted cost: explicit default db"),
            ("redis://localhost:6379", "redis://127.0.0.1:6379", false, "accepted cost: host alias"),
            ("redis://:pw1@a:6379", "redis://:pw2@a:6379", false, "credentials differ"),
            ("redis://a:6379", "redis://b:6379", false, "the genuine split this issue is about"),
        ] {
            assert_eq!(shares_one_connection(authz, api_key), expected, "{why}: ({authz:?}, {api_key:?})");
        }
    }

    /// An `AuthnConfig` carrying only the two fields [`idp_tls_for`] reads; everything else is an
    /// arbitrary valid value.
    fn authn_cfg(accept_invalid_tls: bool, extra_ca_bundle_path: Option<&str>) -> AuthnConfig {
        AuthnConfig {
            leeway_secs: 60,
            http_timeout_secs: 5,
            jwks_ttl_secs: 3600,
            jwks_refresh_cooldown_secs: 30,
            max_token_bytes: 16384,
            accept_invalid_tls,
            extra_ca_bundle_path: extra_ca_bundle_path.map(str::to_string),
            dpop: crate::config::DpopConfig::default(),
            jwks_cache: JwksCacheConfig {
                backend: JwksCacheBackend::Memory,
                redis_url: None,
            },
            issuers: Vec::new(),
        }
    }

    /// SMA-558: the config→adapter hop, which `tests/authn_private_ca.rs` structurally CANNOT
    /// cover — that suite enters at `IdpTls` because the real call site sits inside
    /// `AppState::new`, behind a `DatabaseConnection`.
    ///
    /// This is the regression it catches: hard-wire `extra_bundle: None` in [`idp_tls_for`], or
    /// invert the `accept_invalid_tls` branch, and `authn.extra_ca_bundle_path` becomes a config
    /// key the process reads and then discards — with every integration test still green, because
    /// none of them reach this line.
    #[test]
    fn idp_tls_for_collapses_the_two_authn_tls_fields() {
        assert!(matches!(idp_tls_for(&authn_cfg(false, None)), IdpTls::Verify { extra_bundle: None }), "verification on, no bundle");
        assert!(
            matches!(
                idp_tls_for(&authn_cfg(false, Some("/etc/paigasus/ca.pem"))),
                IdpTls::Verify {
                    extra_bundle: Some("/etc/paigasus/ca.pem")
                }
            ),
            "the bundle path must reach the fetcher verbatim, with verification still ON"
        );
        assert!(matches!(idp_tls_for(&authn_cfg(true, None)), IdpTls::AcceptInvalid), "the test-only escape hatch");
    }

    /// `validate()` rejects this pair, so it is only reachable by an embedder that skipped it.
    /// `AcceptInvalid` winning is the safe direction — the alternative would silently claim a
    /// bundle is in force while the verifier that would consult it is switched off.
    #[test]
    fn idp_tls_for_lets_accept_invalid_win_over_a_bundle() {
        assert!(matches!(idp_tls_for(&authn_cfg(true, Some("/etc/paigasus/ca.pem"))), IdpTls::AcceptInvalid));
    }
}
