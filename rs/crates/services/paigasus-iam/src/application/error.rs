// SPDX-License-Identifier: Apache-2.0

//! Service-layer error taxonomy, mapping domain/repository errors into a stable API.

use paigasus_iam_core::{AuthzError, ConflictKind, DomainError, PreconditionKind, RepositoryError};

/// Classification of errors for routing to client handlers (HTTP status, gRPC code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    Validation,
    NotFound,
    Conflict,
    Precondition,
    Forbidden,
    /// The caller's expected value is not current; it must read again (gRPC `Aborted`, 409).
    Aborted,
    /// A dependency of the request is not available (gRPC `Unavailable`, 503).
    Unavailable,
    /// A limited resource is in use; the same request can pass later (gRPC
    /// `ResourceExhausted`, 429).
    Exhausted,
    /// The resource existed and is gone for good, such as an expired invite (gRPC
    /// `FailedPrecondition`, 410).
    Gone,
    Internal,
}

/// Service-layer error taxonomy, combining domain and repository failures.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(strum::EnumIter))]
pub enum TenancyError {
    #[error("slug is already taken in this scope")]
    SlugConflict,
    #[error("principal is already a member of this scope")]
    DuplicateMembership,
    #[error("email address is already taken")]
    EmailConflict,
    /// A `ServiceAccountService::create` targeted a name already taken by another service
    /// account under the SAME owner node (`ConflictKind::ServiceAccountNameTaken`,
    /// `uq_service_account_org_name`/`_team_name`/`_project_name`, SMA-445 D7) — a genuine
    /// user-facing 409, not an `Internal` placeholder (Task 5 deferred this mapping; Task 16
    /// fixes it).
    #[error("service account name is already taken for this owner")]
    ServiceAccountNameConflict,
    #[error("invalid email address")]
    InvalidEmail(String),
    #[error("invalid slug")]
    InvalidSlug(String),
    #[error("invalid name")]
    InvalidName(String),
    #[error("invalid resource prn")]
    InvalidPrn(String),
    /// SMA-586. The six variants below replace `InvalidPrn`'s former use as a catch-all
    /// sentinel for any validation failure without a dedicated code. Each carries a
    /// `&'static str` naming the offending field, interpolated into `Display` and emitted as
    /// `ErrorInfo.metadata["field"]` on gRPC. That name is usually the literal wire field but
    /// is deliberately descriptive where the wire name would be ambiguous — see
    /// [`TenancyError::field`].
    ///
    /// The payload type is load-bearing: a `&'static str` cannot hold caller-supplied input,
    /// so "never reflect untrusted input into an error body" is enforced by the type rather
    /// than remembered by each call site. The pre-SMA-586 sites passed a `format!` carrying
    /// the caller's raw value; that is now unrepresentable. `Box::leak`/`String::leak` would
    /// defeat exactly that invariant — they mint a `&'static str` from runtime input, and
    /// leak memory per request while doing it — so they must never be used to reach these
    /// constructors.
    #[error("invalid timestamp for {0}")]
    InvalidTimestamp(&'static str),
    #[error("{0} must be a uuid")]
    InvalidUuid(&'static str),
    /// Distinct from [`TenancyError::InvalidUuid`] on purpose: a cursor is an opaque,
    /// server-issued token, so a client can recover by restarting pagination without
    /// involving the user. Collapsing the two would make that indistinguishable from
    /// "your input is wrong".
    #[error("{0} is not a valid pagination cursor")]
    InvalidCursor(&'static str),
    /// A list request named an unknown sort, or only one of the two sort fields.
    #[error("{0} is not a valid sort")]
    InvalidSort(&'static str),
    #[error("{0} is not a known audit outcome")]
    InvalidAuditOutcome(&'static str),
    /// SMA-676 D7: a `principal_kind` filter named no known kind. Refused, never read as "any".
    #[error("{0} is not a known principal kind")]
    InvalidPrincipalKind(&'static str),
    #[error("{0} is required")]
    MissingRequiredField(&'static str),
    /// HTTP-only, structurally — see the registry comment on
    /// `ERROR_REASON_MUTUALLY_EXCLUSIVE_FIELDS`: the gRPC surface models the same choice as a
    /// proto3 `oneof`, which cannot carry two values.
    #[error("provide exactly one of {0}")]
    MutuallyExclusiveFields(&'static str),
    /// SMA-588. A query-string parameter axum refused: a value that would not parse into its
    /// target type, or a key supplied twice. Raised by `http::query::EnvelopeQuery` before any
    /// handler runs.
    ///
    /// A UNIT variant, deliberately. axum's rejection does name the key (it wraps the
    /// deserializer in `serde_path_to_error`), but this enum's field payload is `&'static str`
    /// so that "never reflect untrusted input into an error body" is enforced by the type — and
    /// a key read at runtime cannot become a `&'static str` without the `Box::leak` this file's
    /// own docs forbid. HTTP-only: gRPC has no query string (`grpc/convert.rs`'s divergence 5).
    #[error("invalid query parameter")]
    InvalidQueryParameter,
    /// SMA-588. A non-uuid path segment whose percent-decoding is not valid UTF-8, raised by
    /// `http::path::StringPath`. Distinct from [`TenancyError::InvalidUuid`]: that one means
    /// "this segment should have been a uuid and was not", this one means "this segment is not
    /// decodable text at all". HTTP-only (`grpc/convert.rs`'s divergence 6).
    #[error("{0} is not a valid path segment")]
    InvalidPathSegment(&'static str),
    #[error("prn does not match stored resource")]
    PrnMismatch,
    #[error("invalid pagination parameters")]
    InvalidPagination,
    #[error("nothing to rename")]
    NothingToRename,
    #[error("resource not found")]
    NotFound,
    #[error("parent resource is archived")]
    ParentArchived,
    #[error("resource is archived")]
    NodeArchived,
    #[error("principal is not a member of the organization")]
    MissingOrgMembership,
    /// Cedar denied the request (or the caller lacks a matching grant). The message is
    /// deliberately STATIC — never interpolated with the denying policy id or resource
    /// detail; that detail belongs in the audit log / `IsAuthorized` response for
    /// authorized callers, never in a 403 wire body (SMA-444 task-16 brief).
    #[error("access denied")]
    Forbidden,
    /// `RoleService::grant` was asked to grant a role key `authz::roles::role` doesn't
    /// recognize (SMA-444 Task 17).
    #[error("unknown role: {0}")]
    UnknownRole(String),
    /// `RoleService::grant`'s scope PRN parsed fine, but its `NodeKind` isn't in the role's
    /// `scope_kinds` allow-list (e.g. granting an `Organization`-scoped role at a `Team`) —
    /// SMA-444 Task 17.
    #[error("invalid grant scope: {0}")]
    InvalidScope(String),
    /// `PolicyService::put`/`delete` targeted an already-persisted `system = true` policy
    /// row — immutable via the CRUD API (`AuthzError::SystemImmutable`, SMA-444 Task 17).
    #[error("system-owned resource is immutable: {0}")]
    SystemImmutable(String),
    /// `PolicyService::put`'s document failed Cedar parse/schema/template-link validation
    /// (`AuthzError::PolicyParse`/`SchemaValidation`/`TemplateLink`, SMA-444 Task 17).
    #[error("invalid policy: {0}")]
    PolicyInvalid(String),
    /// `PolicyService::put` lost a concurrent-create race against a DIFFERENT document for
    /// the same `policy_id` (`AuthzError::Conflict`, SMA-444 review fix): the stored row
    /// belongs to the race's winner, not this caller's write — a 409, not a silent success.
    #[error("policy conflict: {0}")]
    PolicyConflict(String),
    /// `POST /v1/authz/is-authorized`'s `action` field didn't name a known `Action` variant
    /// (`Action::parse` returned `None`, SMA-444 Task 18) — a client error, not an authz
    /// decision, so it's a 400 rather than a `Deny`.
    #[error("unknown action: {0}")]
    InvalidAction(String),
    /// A bulk dead-letter replay arrived without an explicit, non-zero `max_rows`
    /// (SMA-469). The required row budget IS the guard on blast radius — an "at least one
    /// filter must be present" check was rejected because `parked_from = 1970-01-01`
    /// satisfies it while matching everything, which is how an operator naturally writes
    /// "replay everything".
    #[error("bulk replay requires an explicit non-zero max_rows")]
    InvalidBulkReplay,
    /// The row at this id exists but is not system-owned, so `RetireSystemPolicy` refuses it
    /// (SMA-481 D7). Retirement must not become a second, differently-audited delete path for
    /// operator-authored policies — `DeletePolicy` already serves those and applies its own
    /// authorization. Raised for a non-system `policy` row AND for a non-system `role` row at
    /// the same id.
    #[error("not a system-owned row: {0}")]
    NotSystemOwned(String),
    /// At least one remaining STARTER POLICY row — one whose id the code catalog still defines
    /// — was last written by a binary older than this one (or carries no revision at all), so
    /// the fleet has not converged past the release that dropped the retiring id (SMA-481 D11).
    /// Deliberately measured over the code-defined set rather than every system-owned row: the
    /// orphan under retirement is itself system-owned and always carries an older revision, so
    /// counting it would refuse every genuine orphan. Retiring now would be silently undone:
    /// `classify_starter_policy`
    /// classifies an absent row as `Absent` BEFORE the revision guard runs, so any replica
    /// whose catalog still defines the id re-seeds it unconditionally.
    #[error("the fleet has not converged past this binary's starter policy revision")]
    FleetNotConverged,
    /// SMA-712. The audit `reason` of an identity-link write is empty after trim, it is longer
    /// than [`paigasus_iam_core::AUDIT_REASON_MAX_CHARS`] characters, or it holds a NUL. A unit
    /// variant, so the caller's text never reaches a body.
    #[error("reason must have 1 to {max} characters after trim", max = paigasus_iam_core::AUDIT_REASON_MAX_CHARS)]
    InvalidReason,
    /// SMA-712. The `issuer` of a link call is not one of the configured `authn.issuers`.
    #[error("issuer is not a configured issuer")]
    UnknownIssuer,
    /// SMA-712. The `subject` of a link call is empty, is longer than
    /// [`paigasus_iam_core::EXTERNAL_SUBJECT_MAX_CHARS`] characters, starts or ends with
    /// whitespace, or holds a NUL.
    #[error("subject must have 1 to {max} characters and no leading or trailing whitespace", max = paigasus_iam_core::EXTERNAL_SUBJECT_MAX_CHARS)]
    InvalidSubject,
    /// SMA-712. The unlink would remove the identity that authenticated this request.
    #[error("cannot unlink the identity that authenticated this request")]
    CannotUnlinkOwnIdentity,
    /// SMA-712. Another user already holds this `(issuer, subject)` pair
    /// (`ConflictKind::ExternalIdentityExists`, `uq_external_identity_issuer_subject`).
    #[error("this external identity is linked to another user")]
    ExternalIdentityConflict,
    /// SMA-928. The audit record of a `LookupUserForMembership` call could not be written. The
    /// call returns no user (spec 5.3).
    #[error("the audit record could not be written")]
    AuditStoreUnavailable,
    /// SMA-774. Two tool names have the same match key (spec section 7).
    #[error("a tool with the same match key already exists")]
    ToolCatalogConflict,
    /// SMA-774. The expected version or catalog revision is not current (spec section 4.5).
    #[error("the tool policy set or the tool catalog changed; read it again")]
    ToolPolicyVersionConflict,
    /// SMA-774. The live tool policy set is from an older compiler or schema (spec section 4.6).
    #[error("the live tool policy set must be saved again before the catalog can change")]
    ToolPolicyRecompilePending,
    /// SMA-774. The policy compiler crashed, timed out or broke the protocol.
    #[error("the policy compiler is unavailable")]
    ToolPolicyCompilerUnavailable,
    /// SMA-774. Every compiler slot is in use. Retryable.
    #[error("the policy compiler is busy")]
    ToolPolicyCompilerBusy,
    /// SMA-774. The requested version does not exist, or it is not live or superseded.
    #[error("the tool policy set version does not exist")]
    ToolPolicyVersionNotFound,
    /// SMA-775. A change to `enforce` that spec section 9.2 refuses: the organization never left
    /// `off` (the first change away from `off` must be to `log_only`), or it has no tool policy set.
    #[error("the tool policy mode cannot change this way: change the mode to log_only first; enforce also needs a saved tool policy set")]
    ToolPolicyModeTransitionInvalid,
    /// SMA-781. The held tool policy version has no compile output, so an admin cannot accept it.
    #[error("the held tool policy version has no compile output and cannot be accepted")]
    ToolPolicyHeldNotAcceptable,
    /// The tool grant set of a subject is larger than `tool_policies.max_grant_bytes`. This
    /// variant is for CreateProject and catalog writes; a grant save reports
    /// `RejectionReason::GrantSetTooLarge` instead. The catalog size cap is `tool_policies.max_tools`.
    #[error("the tool grant set is too large")]
    ToolGrantSetTooLarge,
    /// SMA-856. The webhook opt-in list holds more than 16 distinct names, or a name does not
    /// match `[a-z0-9_]{1,64}`.
    #[error("webhooks must hold at most 16 distinct names, and each name must match [a-z0-9_]{{1,64}}")]
    InvalidWebhookOptIn,
    /// The label of an MCP server does not match `[A-Za-z0-9_-]{1,64}`.
    #[error("the MCP server label must match [A-Za-z0-9_-]{{1,64}}")]
    McpServerLabelInvalid,
    /// The URL of an MCP server breaks the URL rules: scheme `https` or `http`, a host, no user
    /// info, no query, no fragment, at most 2048 bytes. `reason` is a fixed text. The message
    /// never holds the URL, because a refused URL can hold a secret.
    #[error("the MCP server URL is not valid: {reason}")]
    McpServerUrlInvalid { reason: &'static str },
    /// The organization already holds `tool_policies.max_mcp_servers` MCP servers.
    #[error("the organization already holds the maximum number of MCP servers")]
    McpServerLimitExceeded,
    /// An MCP server with the same label key (the label in lower case) exists in the organization,
    /// with another spelling of the label.
    #[error("an MCP server with this label exists in the organization")]
    McpServerDuplicateLabel,
    /// SMA-986. The name of a model or a vendor key breaks its name rule, or is the reserved name
    /// `scripted`.
    #[error("the name breaks the name rules or is reserved")]
    ModelNameInvalid,
    /// SMA-986. The owner scope already holds `models.max_models` models.
    #[error("the owner scope already holds the maximum number of models")]
    ModelLimitExceeded,
    /// SMA-986. The owner scope already holds `models.max_model_credentials` vendor keys.
    #[error("the owner scope already holds the maximum number of vendor keys")]
    ModelCredentialLimitExceeded,
    /// SMA-986. A name that differs only in letter case from an existing name in the owner scope.
    #[error("a record with this name exists in the owner scope")]
    ModelDuplicateName,
    /// SMA-986. A model still uses the vendor key. `models` holds the names of those models for
    /// the error metadata. The message never holds them.
    #[error("a model uses the vendor key; delete or change the models first")]
    ModelCredentialInUse { models: Vec<String> },
    /// SMA-986. The vendor key does not exist in the owner scope.
    #[error("the vendor key does not exist in the owner scope")]
    ModelCredentialNotFound,
    /// SMA-986. The base URL of a vendor key breaks the URL rules, or a write tries to change it
    /// without a new secret. `reason` is a fixed text. The message never holds the URL.
    #[error("the base URL of the vendor key is not valid: {reason}")]
    ModelBaseUrlInvalid { reason: &'static str },
    /// SMA-986. The secret source is not in `model_credentials.allowed_source_kinds`, or IAM has
    /// no field for it.
    #[error("the secret source of the vendor key is not supported")]
    ModelCredentialSourceUnsupported,
    /// SMA-986. The secret is longer than 8192 bytes.
    #[error("the secret is longer than 8192 bytes")]
    ModelSecretTooLarge,
    /// SMA-986. The grantee of a model grant is not below the owner of the model, or the model is
    /// a project model.
    #[error("the grantee is not valid for this model")]
    ModelGrantInvalid,
    /// SMA-986. The organization already holds `models.max_model_grants` model grants.
    #[error("the organization already holds the maximum number of model grants")]
    ModelGrantLimitExceeded,
    /// SMA-986 C21. The vendor key of a model is not in the owner scope of the model.
    #[error("the vendor key is not in the owner scope of the model")]
    ModelCredentialScopeMismatch,
    /// SMA-986. A field of a model or a vendor key is not valid. `field` names it, for
    /// `ErrorInfo.metadata["field"]`. The message never holds the value.
    #[error("the field {field} is not valid")]
    ModelFieldInvalid { field: &'static str },
    /// SMA-994. A compare-and-swap of a vendor key failed: another write changed it.
    #[error("the vendor key changed after it was read")]
    ModelCredentialChanged,
    /// SMA-1178. The endpoint of a usage export target is not valid. `reason` is a fixed text,
    /// never a value of the request.
    #[error("the usage export endpoint is not valid: {reason}")]
    UsageExportEndpointInvalid { reason: &'static str },
    /// SMA-1178. A field of a usage export target is not valid. `field` names it, for
    /// `ErrorInfo.metadata["field"]`. The message never holds the value.
    #[error("the field {field} is not valid")]
    UsageExportFieldInvalid { field: &'static str },
    /// SMA-1178. A new target, or another kind, endpoint or public key, needs the secret.
    #[error("this change needs the secret of the usage export target")]
    UsageExportSecretRequired,
    /// SMA-1178. A compare-and-swap of a reseal failed: another write changed the target.
    #[error("the usage export target changed after it was read")]
    UsageExportTargetChanged,
    /// SMA-1178. A reseal of a target that does not exist.
    #[error("the organization has no usage export target")]
    UsageExportTargetNotFound,
    /// SMA-1073. A grant at one agent, while `authz.agent_grants_enabled` is off.
    #[error("role grants at one agent are turned off (authz.agent_grants_enabled); grant the role at the organization, or ask the platform operator")]
    AgentGrantsDisabled,
    /// SMA-932. The revoke would remove the last active admin of a node.
    #[error("this grant is the last admin of the node; grant the role to another principal first")]
    LastAdmin,
    /// SMA-1120. The same for `platform_admin` at Root. It has the code of `LastAdmin`, because a client
    /// acts on it in the same way, and its own text, because at Root not every holder counts.
    #[error("no other active user with a linked identity holds platform_admin; grant it to one first")]
    LastPlatformAdmin,
    /// SMA-1120. The policy change takes away `PutPolicy` or `DeletePolicy` at Root from its caller.
    #[error("this change takes away your own right to put or delete policies; change it, or ask another platform administrator")]
    PolicySelfLockout,
    /// SMA-1120. A policy change, or the revoke of `platform_admin` at Root, waited too long for a lock.
    /// The retirement of a system row can give it too, when its event or its audit entry waits too long.
    /// The same applies to a COMMIT that waits too long, for example for the notification queue.
    /// It changed nothing.
    #[error("a different change holds the lock; nothing changed, try again later")]
    PlatformAccessBusy,
    /// SMA-930. An invite names an email that a user already holds.
    #[error("a user with this email already exists")]
    UserAlreadyExists,
    /// SMA-930. A live invite for the same email and node exists.
    #[error("a live invitation for this email and node exists")]
    InvitationAlreadyExists,
    /// SMA-930. No configured issuer can accept invites. The condition is global, not about the
    /// caller.
    #[error("invitations are not available: no configured issuer can accept them")]
    InvitationsUnavailable,
    /// SMA-974. The link token does not name a live invite. One answer for every unknown, wrong or
    /// cancelled token, so a caller cannot probe which tokens exist.
    #[error("the invitation link is not valid")]
    InvitationInvalid,
    /// SMA-974. The invite exists, and its time to live has passed.
    #[error("the invitation has expired")]
    InvitationExpired,
    /// SMA-974. The email of the signed-in user is not the email of the invite.
    #[error("the invitation was sent to a different email address")]
    InvitationEmailMismatch,
    /// SMA-974. The provider does not say that the email of the signed-in user is verified.
    #[error("the email address is not verified")]
    InvitationEmailNotVerified,
    /// SMA-974. The node of the invite, or a parent of it, is archived.
    #[error("the node of the invitation is archived")]
    InvitationNodeArchived,
    /// SMA-974. The inviter no longer has the permissions to invite.
    #[error("the inviter is no longer permitted to invite")]
    InvitationInviterNotPermitted,
    /// SMA-974. A team or project invite needs an organization membership first.
    #[error("an organization membership is required to accept this invitation")]
    InvitationOrgMembershipRequired,
    #[error("internal server error")]
    Internal,
}

impl TenancyError {
    /// Returns a stable, kebab-case error code (load-bearing for API contracts).
    pub fn code(&self) -> &'static str {
        match self {
            Self::SlugConflict => "slug-conflict",
            Self::DuplicateMembership => "duplicate-membership",
            Self::EmailConflict => "email-conflict",
            Self::ServiceAccountNameConflict => "service-account-name-conflict",
            Self::InvalidEmail(_) => "invalid-email",
            Self::InvalidSlug(_) => "invalid-slug",
            Self::InvalidName(_) => "invalid-name",
            Self::InvalidPrn(_) => "invalid-prn",
            Self::InvalidTimestamp(_) => "invalid-timestamp",
            Self::InvalidUuid(_) => "invalid-uuid",
            Self::InvalidCursor(_) => "invalid-cursor",
            Self::InvalidSort(_) => "invalid-sort",
            Self::InvalidAuditOutcome(_) => "invalid-audit-outcome",
            Self::InvalidPrincipalKind(_) => "invalid-principal-kind",
            Self::MissingRequiredField(_) => "missing-required-field",
            Self::MutuallyExclusiveFields(_) => "mutually-exclusive-fields",
            Self::InvalidQueryParameter => "invalid-query-parameter",
            Self::InvalidPathSegment(_) => "invalid-path-segment",
            Self::PrnMismatch => "prn-mismatch",
            Self::InvalidPagination => "invalid-pagination",
            Self::NothingToRename => "nothing-to-rename",
            Self::NotFound => "not-found",
            Self::AuditStoreUnavailable | Self::PlatformAccessBusy => "store-unavailable",
            Self::ParentArchived => "parent-archived",
            Self::NodeArchived => "node-archived",
            Self::MissingOrgMembership => "missing-org-membership",
            Self::Forbidden => "forbidden",
            Self::UnknownRole(_) => "unknown-role",
            Self::InvalidScope(_) => "invalid-scope",
            Self::SystemImmutable(_) => "system-immutable",
            Self::PolicyInvalid(_) => "policy-invalid",
            Self::PolicyConflict(_) => "policy-conflict",
            Self::InvalidAction(_) => "invalid-action",
            Self::InvalidBulkReplay => "invalid-bulk-replay",
            Self::NotSystemOwned(_) => "not-system-owned",
            Self::FleetNotConverged => "fleet-not-converged",
            Self::InvalidReason => "invalid-reason",
            Self::UnknownIssuer => "unknown-issuer",
            Self::InvalidSubject => "invalid-subject",
            Self::CannotUnlinkOwnIdentity => "cannot-unlink-own-identity",
            Self::ExternalIdentityConflict => "external-identity-exists",
            Self::ToolCatalogConflict => "tool-catalog-conflict",
            Self::ToolPolicyVersionConflict => "tool-policy-version-conflict",
            Self::ToolPolicyRecompilePending => "tool-policy-recompile-pending",
            Self::ToolPolicyCompilerUnavailable => "tool-policy-compiler-unavailable",
            Self::ToolPolicyCompilerBusy => "tool-policy-compiler-busy",
            Self::ToolPolicyVersionNotFound => "tool-policy-version-not-found",
            Self::ToolPolicyModeTransitionInvalid => "tool-policy-mode-transition-invalid",
            Self::ToolPolicyHeldNotAcceptable => "tool-policy-held-not-acceptable",
            Self::ToolGrantSetTooLarge => "tool-grant-set-too-large",
            Self::InvalidWebhookOptIn => "invalid-webhook-opt-in",
            Self::McpServerLabelInvalid => "mcp-server-label-invalid",
            Self::McpServerUrlInvalid { .. } => "mcp-server-url-invalid",
            Self::McpServerLimitExceeded => "mcp-server-limit-exceeded",
            Self::McpServerDuplicateLabel => "mcp-server-duplicate-label",
            Self::ModelNameInvalid => "model-name-invalid",
            Self::ModelLimitExceeded => "model-limit-exceeded",
            Self::ModelCredentialLimitExceeded => "model-credential-limit-exceeded",
            Self::ModelDuplicateName => "model-duplicate-name",
            Self::ModelCredentialInUse { .. } => "model-credential-in-use",
            Self::ModelCredentialNotFound => "model-credential-not-found",
            Self::ModelBaseUrlInvalid { .. } => "model-base-url-invalid",
            Self::ModelCredentialSourceUnsupported => "model-credential-source-unsupported",
            Self::ModelSecretTooLarge => "model-secret-too-large",
            Self::ModelGrantInvalid => "model-grant-invalid",
            Self::ModelGrantLimitExceeded => "model-grant-limit-exceeded",
            Self::ModelCredentialScopeMismatch => "model-credential-scope-mismatch",
            Self::ModelFieldInvalid { .. } => "model-field-invalid",
            Self::ModelCredentialChanged => "model-credential-changed",
            Self::UsageExportEndpointInvalid { .. } => "usage-export-endpoint-invalid",
            Self::UsageExportFieldInvalid { .. } => "usage-export-field-invalid",
            Self::UsageExportSecretRequired => "usage-export-secret-required",
            Self::UsageExportTargetChanged => "usage-export-target-changed",
            Self::UsageExportTargetNotFound => "usage-export-target-not-found",
            Self::AgentGrantsDisabled => "agent-grants-disabled",
            Self::LastAdmin | Self::LastPlatformAdmin => "last-admin",
            Self::PolicySelfLockout => "policy-self-lockout",
            Self::UserAlreadyExists => "user-already-exists",
            Self::InvitationAlreadyExists => "invitation-already-exists",
            Self::InvitationsUnavailable => "invitations-unavailable",
            Self::InvitationInvalid => "invitation-invalid",
            Self::InvitationExpired => "invitation-expired",
            Self::InvitationEmailMismatch => "invitation-email-mismatch",
            Self::InvitationEmailNotVerified => "invitation-email-not-verified",
            Self::InvitationNodeArchived => "invitation-node-archived",
            Self::InvitationInviterNotPermitted => "invitation-inviter-not-permitted",
            Self::InvitationOrgMembershipRequired => "invitation-org-membership-required",
            Self::Internal => "internal",
        }
    }

    /// Returns the error's classification for routing to client handlers.
    pub fn class(&self) -> ErrorClass {
        match self {
            Self::InvalidEmail(_)
            | Self::InvalidSlug(_)
            | Self::InvalidName(_)
            | Self::InvalidPrn(_)
            | Self::InvalidTimestamp(_)
            | Self::InvalidUuid(_)
            | Self::InvalidCursor(_)
            | Self::InvalidSort(_)
            | Self::InvalidAuditOutcome(_)
            | Self::InvalidPrincipalKind(_)
            | Self::MissingRequiredField(_)
            | Self::MutuallyExclusiveFields(_)
            | Self::InvalidQueryParameter
            | Self::InvalidPathSegment(_)
            | Self::PrnMismatch
            | Self::InvalidPagination
            | Self::NothingToRename
            | Self::UnknownRole(_)
            | Self::InvalidScope(_)
            | Self::PolicyInvalid(_)
            | Self::InvalidAction(_)
            | Self::InvalidBulkReplay
            | Self::InvalidReason
            | Self::UnknownIssuer
            | Self::InvalidSubject
            | Self::InvalidWebhookOptIn
            | Self::McpServerLabelInvalid
            | Self::McpServerUrlInvalid { .. }
            | Self::ModelNameInvalid
            | Self::ModelBaseUrlInvalid { .. }
            | Self::ModelCredentialSourceUnsupported
            | Self::ModelSecretTooLarge
            | Self::ModelGrantInvalid
            | Self::ModelCredentialScopeMismatch
            | Self::ModelFieldInvalid { .. }
            | Self::UsageExportEndpointInvalid { .. }
            | Self::UsageExportFieldInvalid { .. } => ErrorClass::Validation,
            Self::NotFound | Self::ToolPolicyVersionNotFound | Self::ModelCredentialNotFound | Self::UsageExportTargetNotFound => ErrorClass::NotFound,
            Self::SlugConflict
            | Self::DuplicateMembership
            | Self::EmailConflict
            | Self::ServiceAccountNameConflict
            | Self::PolicyConflict(_)
            | Self::ExternalIdentityConflict
            | Self::ToolCatalogConflict
            | Self::McpServerDuplicateLabel
            | Self::ModelDuplicateName
            | Self::UserAlreadyExists
            | Self::InvitationAlreadyExists => ErrorClass::Conflict,
            Self::ParentArchived
            | Self::NodeArchived
            | Self::MissingOrgMembership
            | Self::SystemImmutable(_)
            | Self::NotSystemOwned(_)
            | Self::FleetNotConverged
            | Self::CannotUnlinkOwnIdentity
            | Self::ToolPolicyRecompilePending
            | Self::ToolPolicyHeldNotAcceptable
            | Self::ToolPolicyModeTransitionInvalid
            | Self::ToolGrantSetTooLarge
            | Self::McpServerLimitExceeded
            | Self::ModelLimitExceeded
            | Self::ModelCredentialLimitExceeded
            | Self::ModelCredentialInUse { .. }
            | Self::ModelGrantLimitExceeded
            | Self::AgentGrantsDisabled
            | Self::LastAdmin
            | Self::LastPlatformAdmin
            | Self::PolicySelfLockout
            | Self::InvitationsUnavailable
            | Self::InvitationNodeArchived
            | Self::UsageExportSecretRequired => ErrorClass::Precondition,
            Self::InvitationInvalid => ErrorClass::NotFound,
            Self::InvitationExpired => ErrorClass::Gone,
            Self::InvitationEmailMismatch | Self::InvitationEmailNotVerified | Self::InvitationInviterNotPermitted | Self::InvitationOrgMembershipRequired => ErrorClass::Forbidden,
            Self::ToolPolicyVersionConflict | Self::ModelCredentialChanged | Self::UsageExportTargetChanged => ErrorClass::Aborted,
            Self::ToolPolicyCompilerUnavailable | Self::AuditStoreUnavailable | Self::PlatformAccessBusy => ErrorClass::Unavailable,
            Self::ToolPolicyCompilerBusy => ErrorClass::Exhausted,
            Self::Forbidden => ErrorClass::Forbidden,
            Self::Internal => ErrorClass::Internal,
        }
    }

    /// The field name this error names, for `ErrorInfo.metadata["field"]` (SMA-586).
    ///
    /// Usually the literal wire field, but deliberately not always: where the wire name would
    /// be ambiguous out of context the DESCRIPTIVE name wins, because this value is what a
    /// client reads to decide which input to blame. `RevokeApiKeyRequest.id` reports
    /// `"api_key_id"`, not `"id"`; all 26 HTTP path segments report the resource they identify
    /// (`{sa}` -> `"service_account_id"`) rather than the URL's placeholder name. Four gRPC
    /// sites do the same.
    ///
    /// `None` for every variant that does not carry one — including `InvalidPrn`, whose
    /// `String` payload is a PRN error-kind token or a canonical PRN, not a field name.
    /// Returning it here rather than matching on variants inside `status_to_grpc` keeps the
    /// transport layer free of variant knowledge.
    ///
    /// EXHAUSTIVE, with no catch-all — matching `code()` and `class()` above. A future
    /// field-carrying variant must choose here rather than silently losing its
    /// `metadata["field"]` to a `_ => None` arm (SMA-586 fix round 2).
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Self::InvalidTimestamp(f)
            | Self::InvalidUuid(f)
            | Self::InvalidCursor(f)
            | Self::InvalidSort(f)
            | Self::InvalidAuditOutcome(f)
            | Self::InvalidPrincipalKind(f)
            | Self::MissingRequiredField(f)
            | Self::MutuallyExclusiveFields(f)
            | Self::InvalidPathSegment(f) => Some(f),
            Self::InvalidReason => Some("reason"),
            Self::UnknownIssuer => Some("issuer"),
            Self::InvalidSubject => Some("subject"),
            Self::InvalidWebhookOptIn => Some("webhooks"),
            Self::McpServerLabelInvalid => Some("label"),
            Self::McpServerUrlInvalid { .. } => Some("url"),
            Self::ModelNameInvalid => Some("name"),
            Self::ModelBaseUrlInvalid { .. } => Some("base_url"),
            Self::ModelCredentialSourceUnsupported | Self::ModelSecretTooLarge => Some("secret"),
            Self::ModelFieldInvalid { field } | Self::UsageExportFieldInvalid { field } => Some(field),
            Self::SlugConflict
            | Self::DuplicateMembership
            | Self::EmailConflict
            | Self::ServiceAccountNameConflict
            | Self::InvalidEmail(_)
            | Self::InvalidSlug(_)
            | Self::InvalidName(_)
            | Self::InvalidPrn(_)
            | Self::InvalidQueryParameter
            | Self::PrnMismatch
            | Self::InvalidPagination
            | Self::NothingToRename
            | Self::NotFound
            | Self::ParentArchived
            | Self::NodeArchived
            | Self::MissingOrgMembership
            | Self::Forbidden
            | Self::UnknownRole(_)
            | Self::InvalidScope(_)
            | Self::SystemImmutable(_)
            | Self::PolicyInvalid(_)
            | Self::PolicyConflict(_)
            | Self::InvalidAction(_)
            | Self::InvalidBulkReplay
            | Self::NotSystemOwned(_)
            | Self::FleetNotConverged
            | Self::CannotUnlinkOwnIdentity
            | Self::ExternalIdentityConflict
            | Self::ToolCatalogConflict
            | Self::ToolPolicyVersionConflict
            | Self::ToolPolicyRecompilePending
            | Self::ToolPolicyCompilerUnavailable
            | Self::AuditStoreUnavailable
            | Self::ToolPolicyCompilerBusy
            | Self::ToolPolicyVersionNotFound
            | Self::ToolPolicyModeTransitionInvalid
            | Self::ToolPolicyHeldNotAcceptable
            | Self::ToolGrantSetTooLarge
            | Self::McpServerLimitExceeded
            | Self::McpServerDuplicateLabel
            | Self::ModelLimitExceeded
            | Self::ModelCredentialLimitExceeded
            | Self::ModelDuplicateName
            | Self::ModelCredentialInUse { .. }
            | Self::ModelCredentialNotFound
            | Self::ModelGrantInvalid
            | Self::ModelGrantLimitExceeded
            | Self::ModelCredentialScopeMismatch
            | Self::ModelCredentialChanged
            | Self::UsageExportEndpointInvalid { .. }
            | Self::UsageExportSecretRequired
            | Self::UsageExportTargetChanged
            | Self::UsageExportTargetNotFound
            | Self::AgentGrantsDisabled
            | Self::LastAdmin
            | Self::LastPlatformAdmin
            | Self::PolicySelfLockout
            | Self::PlatformAccessBusy
            | Self::UserAlreadyExists
            | Self::InvitationAlreadyExists
            | Self::InvitationsUnavailable
            | Self::InvitationInvalid
            | Self::InvitationExpired
            | Self::InvitationEmailMismatch
            | Self::InvitationEmailNotVerified
            | Self::InvitationNodeArchived
            | Self::InvitationInviterNotPermitted
            | Self::InvitationOrgMembershipRequired
            | Self::Internal => None,
        }
    }

    /// How long the client must wait before it sends the same request again. `Some` only for an error
    /// that is known to pass later (SMA-1120).
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        matches!(self, Self::PlatformAccessBusy).then_some(crate::application::policies::PLATFORM_ACCESS_LOCK_TIMEOUT)
    }
}

impl From<RepositoryError> for TenancyError {
    fn from(err: RepositoryError) -> Self {
        match err {
            RepositoryError::Conflict(kind) => match kind {
                ConflictKind::SlugTaken => Self::SlugConflict,
                ConflictKind::DuplicateMembership => Self::DuplicateMembership,
                ConflictKind::EmailTaken => Self::EmailConflict,
                // SMA-712: `UserIdentityService::link` produces it (another user holds the
                // `(issuer, subject)` pair, or a JIT login inserted it first). JIT itself
                // handles its own conflict in `authenticate_token.rs` before any conversion.
                ConflictKind::ExternalIdentityExists => Self::ExternalIdentityConflict,
                // M4 (SMA-445) variant: `ServiceAccountService::create` is the one caller
                // that can actually hit this (Task 16) — a genuine 409, not a placeholder.
                ConflictKind::ServiceAccountNameTaken => Self::ServiceAccountNameConflict,
                // `ApiKeyRepository::issue`'s hash collision is a genuine internal
                // shouldn't-happen event (an HMAC collision), not a user-facing conflict —
                // stays `Internal` (Task 16 brief).
                ConflictKind::ApiKeyHashCollision => Self::Internal,
                ConflictKind::Other => Self::Internal,
                // SMA-774: the compare-and-set of `insert_live_version_in` found that another
                // writer stored a version first (spec section 4.5).
                ConflictKind::ToolPolicyVersion => Self::ToolPolicyVersionConflict,
                // SMA-930: `CreateInvitation` found a row for the email and the node.
                ConflictKind::InvitationExists => Self::InvitationAlreadyExists,
            },
            RepositoryError::NotFound => Self::NotFound,
            RepositoryError::PrnMismatch => Self::PrnMismatch,
            RepositoryError::Precondition(kind) => match kind {
                PreconditionKind::ParentArchived => Self::ParentArchived,
                PreconditionKind::NodeArchived => Self::NodeArchived,
                PreconditionKind::MissingOrgMembership => Self::MissingOrgMembership,
            },
            RepositoryError::LockTimeout => Self::PlatformAccessBusy,
            RepositoryError::Backend(_) => Self::Internal,
        }
    }
}

impl From<DomainError> for TenancyError {
    fn from(err: DomainError) -> Self {
        match err {
            DomainError::InvalidEmail(s) => Self::InvalidEmail(s),
            DomainError::InvalidSlug(s) => Self::InvalidSlug(s),
            DomainError::InvalidName(s) => Self::InvalidName(s),
            DomainError::InvalidNodePrn(s) => Self::InvalidPrn(s),
            // Authn-only variant (SMA-443): tenancy operations never produce it, but the
            // match must stay exhaustive as `DomainError` grows across milestones.
            DomainError::InvalidIssuer(_) => Self::Internal,
            // API-key-only variant (SMA-445): tenancy operations never produce it, but the
            // match must stay exhaustive as `DomainError` grows across milestones.
            DomainError::InvalidApiKeyToken(_) => Self::Internal,
            // SMA-712: the identity-link value types.
            DomainError::InvalidReason => Self::InvalidReason,
            DomainError::InvalidSubject => Self::InvalidSubject,
        }
    }
}

/// Maps the authz core's error taxonomy onto `TenancyError` (SMA-444 Task 17) — used by
/// `Authorize::check`/`RoleService`/`PolicyService` via `?`. `Evaluation`/`Backend` are
/// genuine engine/storage failures, never a denial — they surface as `Internal`, NOT
/// `Forbidden` (a deny is `Authorize::check`'s own `Effect::Deny` branch, not this impl).
/// `Conflict` (a lost concurrent-create race, e.g. `PolicyStore::put`) maps to
/// `PolicyConflict`, a 409. `ResourceNotFound` is caught and turned into a fail-closed `Deny`
/// by `CedarAuthorizer::is_authorized` before it ever reaches this funnel (SMA-444 review
/// fix); if it somehow leaked past that — a future `AuthzError`-returning call site that
/// doesn't handle it — that is a bug, not an expected client-facing case, so it maps to
/// `Internal` rather than `NotFound`: an authz-layer error must never double as a
/// resource-existence oracle.
impl From<AuthzError> for TenancyError {
    fn from(err: AuthzError) -> Self {
        match err {
            AuthzError::UnknownRole(s) => Self::UnknownRole(s),
            AuthzError::InvalidScope(s) => Self::InvalidScope(s),
            AuthzError::SystemImmutable(s) => Self::SystemImmutable(s),
            AuthzError::PolicyParse(s) | AuthzError::SchemaValidation(s) | AuthzError::TemplateLink(s) => Self::PolicyInvalid(s),
            AuthzError::Conflict(s) => Self::PolicyConflict(s),
            AuthzError::LockTimeout => Self::PlatformAccessBusy,
            // SMA-676 D9: `RoleService::grant` consumes `DuplicateGrant`. Reaching this funnel
            // means another path let it through — a defect, so `Internal`, not a 409.
            // `StarterPolicyIdCollision` is a boot-only error (`reconcile_policies`). No request
            // path raises it, so reaching this funnel is a defect, and it maps to `Internal`.
            AuthzError::Evaluation(_) | AuthzError::Backend(_) | AuthzError::ResourceNotFound(_) | AuthzError::DuplicateGrant | AuthzError::StarterPolicyIdCollision(_) => Self::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_kebab_and_stable() {
        assert_eq!(TenancyError::SlugConflict.code(), "slug-conflict");
        assert_eq!(TenancyError::MissingOrgMembership.code(), "missing-org-membership");
        assert_eq!(TenancyError::Forbidden.code(), "forbidden");
        assert_eq!(TenancyError::from(RepositoryError::Conflict(ConflictKind::Other)).code(), "internal");
    }

    #[test]
    fn error_classes_are_correct() {
        assert_eq!(TenancyError::SlugConflict.class(), ErrorClass::Conflict);
        assert_eq!(TenancyError::NotFound.class(), ErrorClass::NotFound);
        assert_eq!(TenancyError::InvalidEmail("test".to_string()).class(), ErrorClass::Validation);
        assert_eq!(TenancyError::ParentArchived.class(), ErrorClass::Precondition);
        assert_eq!(TenancyError::Forbidden.class(), ErrorClass::Forbidden);
        assert_eq!(TenancyError::Internal.class(), ErrorClass::Internal);
        assert_eq!(TenancyError::UnknownRole("x".to_string()).class(), ErrorClass::Validation);
        assert_eq!(TenancyError::InvalidScope("x".to_string()).class(), ErrorClass::Validation);
        assert_eq!(TenancyError::PolicyInvalid("x".to_string()).class(), ErrorClass::Validation);
        assert_eq!(TenancyError::SystemImmutable("x".to_string()).class(), ErrorClass::Precondition);
        assert_eq!(TenancyError::InvalidAction("x".to_string()).class(), ErrorClass::Validation);
        assert_eq!(TenancyError::PolicyConflict("x".to_string()).class(), ErrorClass::Conflict);
    }

    /// SMA-774: the six tool policy errors, their classes, and no field.
    #[test]
    fn the_tool_policy_errors_have_their_codes_and_classes() {
        for (err, code, class) in [
            (TenancyError::ToolCatalogConflict, "tool-catalog-conflict", ErrorClass::Conflict),
            (TenancyError::ToolPolicyVersionConflict, "tool-policy-version-conflict", ErrorClass::Aborted),
            (TenancyError::ToolPolicyRecompilePending, "tool-policy-recompile-pending", ErrorClass::Precondition),
            (TenancyError::ToolPolicyCompilerUnavailable, "tool-policy-compiler-unavailable", ErrorClass::Unavailable),
            (TenancyError::AuditStoreUnavailable, "store-unavailable", ErrorClass::Unavailable),
            (TenancyError::PlatformAccessBusy, "store-unavailable", ErrorClass::Unavailable),
            (TenancyError::ToolPolicyCompilerBusy, "tool-policy-compiler-busy", ErrorClass::Exhausted),
            (TenancyError::ToolPolicyVersionNotFound, "tool-policy-version-not-found", ErrorClass::NotFound),
            (TenancyError::ToolPolicyModeTransitionInvalid, "tool-policy-mode-transition-invalid", ErrorClass::Precondition),
            (TenancyError::ToolPolicyHeldNotAcceptable, "tool-policy-held-not-acceptable", ErrorClass::Precondition),
            (TenancyError::ToolGrantSetTooLarge, "tool-grant-set-too-large", ErrorClass::Precondition),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), None, "{code}");
        }
    }

    /// SMA-856: the opt-in list error names its field.
    #[test]
    fn the_webhook_opt_in_error_has_its_code_class_and_field() {
        let err = TenancyError::InvalidWebhookOptIn;
        assert_eq!(err.code(), "invalid-webhook-opt-in");
        assert_eq!(err.class(), ErrorClass::Validation);
        assert_eq!(err.field(), Some("webhooks"));
    }

    /// The four MCP server registry errors: their codes, their classes (P-9: 400, 400, 409 as a
    /// failed precondition, 409 as a conflict) and their fields.
    #[test]
    fn the_mcp_server_errors_have_their_codes_classes_and_fields() {
        for (err, code, class, field) in [
            (TenancyError::McpServerLabelInvalid, "mcp-server-label-invalid", ErrorClass::Validation, Some("label")),
            (TenancyError::McpServerUrlInvalid { reason: "x" }, "mcp-server-url-invalid", ErrorClass::Validation, Some("url")),
            (TenancyError::McpServerLimitExceeded, "mcp-server-limit-exceeded", ErrorClass::Precondition, None),
            (TenancyError::McpServerDuplicateLabel, "mcp-server-duplicate-label", ErrorClass::Conflict, None),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), field, "{code}");
        }
    }

    /// SMA-986: the thirteen model registry errors: their codes, their classes and their fields.
    /// The in-use error keeps the model names out of its message.
    #[test]
    fn the_model_registry_errors_have_their_codes_classes_and_fields() {
        for (err, code, class, field) in [
            (TenancyError::ModelNameInvalid, "model-name-invalid", ErrorClass::Validation, Some("name")),
            (TenancyError::ModelLimitExceeded, "model-limit-exceeded", ErrorClass::Precondition, None),
            (TenancyError::ModelCredentialLimitExceeded, "model-credential-limit-exceeded", ErrorClass::Precondition, None),
            (TenancyError::ModelDuplicateName, "model-duplicate-name", ErrorClass::Conflict, None),
            (
                TenancyError::ModelCredentialInUse { models: vec!["gpt-4o".to_owned()] },
                "model-credential-in-use",
                ErrorClass::Precondition,
                None,
            ),
            (TenancyError::ModelCredentialNotFound, "model-credential-not-found", ErrorClass::NotFound, None),
            (TenancyError::ModelBaseUrlInvalid { reason: "x" }, "model-base-url-invalid", ErrorClass::Validation, Some("base_url")),
            (
                TenancyError::ModelCredentialSourceUnsupported,
                "model-credential-source-unsupported",
                ErrorClass::Validation,
                Some("secret"),
            ),
            (TenancyError::ModelSecretTooLarge, "model-secret-too-large", ErrorClass::Validation, Some("secret")),
            (TenancyError::ModelGrantInvalid, "model-grant-invalid", ErrorClass::Validation, None),
            (TenancyError::ModelGrantLimitExceeded, "model-grant-limit-exceeded", ErrorClass::Precondition, None),
            (TenancyError::ModelCredentialScopeMismatch, "model-credential-scope-mismatch", ErrorClass::Validation, None),
            (
                TenancyError::ModelFieldInvalid { field: "vendor_model" },
                "model-field-invalid",
                ErrorClass::Validation,
                Some("vendor_model"),
            ),
            (TenancyError::ModelCredentialChanged, "model-credential-changed", ErrorClass::Aborted, None),
            (TenancyError::AgentGrantsDisabled, "agent-grants-disabled", ErrorClass::Precondition, None),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), field, "{code}");
        }
        let in_use = TenancyError::ModelCredentialInUse {
            models: vec!["secret-model-name".to_owned()],
        };
        assert!(!in_use.to_string().contains("secret-model-name"), "the names go into the metadata, not into the message");
    }

    /// SMA-1178: the five usage export errors: their codes, their classes and their fields.
    #[test]
    fn the_usage_export_errors_have_their_codes_classes_and_fields() {
        for (err, code, class, field) in [
            (TenancyError::UsageExportEndpointInvalid { reason: "x" }, "usage-export-endpoint-invalid", ErrorClass::Validation, None),
            (
                TenancyError::UsageExportFieldInvalid { field: "secret" },
                "usage-export-field-invalid",
                ErrorClass::Validation,
                Some("secret"),
            ),
            (TenancyError::UsageExportSecretRequired, "usage-export-secret-required", ErrorClass::Precondition, None),
            (TenancyError::UsageExportTargetChanged, "usage-export-target-changed", ErrorClass::Aborted, None),
            (TenancyError::UsageExportTargetNotFound, "usage-export-target-not-found", ErrorClass::NotFound, None),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), field, "{code}");
        }
    }

    /// SMA-930: the three invitation errors.
    #[test]
    fn the_invitation_errors_have_their_codes_and_classes() {
        for (err, code, class) in [
            (TenancyError::UserAlreadyExists, "user-already-exists", ErrorClass::Conflict),
            (TenancyError::InvitationAlreadyExists, "invitation-already-exists", ErrorClass::Conflict),
            (TenancyError::InvitationsUnavailable, "invitations-unavailable", ErrorClass::Precondition),
            (TenancyError::InvitationInvalid, "invitation-invalid", ErrorClass::NotFound),
            (TenancyError::InvitationExpired, "invitation-expired", ErrorClass::Gone),
            (TenancyError::InvitationEmailMismatch, "invitation-email-mismatch", ErrorClass::Forbidden),
            (TenancyError::InvitationEmailNotVerified, "invitation-email-not-verified", ErrorClass::Forbidden),
            (TenancyError::InvitationNodeArchived, "invitation-node-archived", ErrorClass::Precondition),
            (TenancyError::InvitationInviterNotPermitted, "invitation-inviter-not-permitted", ErrorClass::Forbidden),
            (TenancyError::InvitationOrgMembershipRequired, "invitation-org-membership-required", ErrorClass::Forbidden),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), None, "{code}");
        }
    }

    #[test]
    fn the_last_admin_error_is_a_precondition_with_its_own_code() {
        let err = TenancyError::LastAdmin;
        assert_eq!(err.code(), "last-admin");
        assert_eq!(err.class(), ErrorClass::Precondition);
        assert_eq!(err.field(), None);
        assert_eq!(err.to_string(), "this grant is the last admin of the node; grant the role to another principal first");
    }

    /// SMA-1120: one code for a node and for Root, because a client acts on it in the same way. The text
    /// says who counts at Root.
    #[test]
    fn the_last_platform_admin_error_has_the_code_of_last_admin_and_its_own_text() {
        let err = TenancyError::LastPlatformAdmin;
        assert_eq!(err.code(), TenancyError::LastAdmin.code());
        assert_eq!(err.class(), ErrorClass::Precondition);
        assert_eq!(err.field(), None);
        assert_eq!(err.to_string(), "no other active user with a linked identity holds platform_admin; grant it to one first");
    }

    #[test]
    fn the_self_lockout_error_is_a_precondition_with_its_own_code() {
        let err = TenancyError::PolicySelfLockout;
        assert_eq!(err.code(), "policy-self-lockout");
        assert_eq!(err.class(), ErrorClass::Precondition);
        assert_eq!(err.field(), None);
        assert_eq!(
            err.to_string(),
            "this change takes away your own right to put or delete policies; change it, or ask another platform administrator"
        );
    }

    /// SMA-774: the compare-and-set conflict of the version write is the version conflict, not
    /// `Internal`.
    #[test]
    fn a_tool_policy_version_conflict_from_the_store_is_the_version_conflict() {
        assert_eq!(TenancyError::from(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)), TenancyError::ToolPolicyVersionConflict);
        assert_eq!(TenancyError::from(RepositoryError::Conflict(ConflictKind::InvitationExists)), TenancyError::InvitationAlreadyExists);
    }

    #[test]
    fn invalid_action_code_is_stable() {
        assert_eq!(TenancyError::InvalidAction("Bogus".to_string()).code(), "invalid-action");
    }

    #[test]
    fn from_authz_error_maps_correctly() {
        assert_eq!(TenancyError::from(AuthzError::UnknownRole("r".to_string())), TenancyError::UnknownRole("r".to_string()));
        assert_eq!(TenancyError::from(AuthzError::InvalidScope("s".to_string())), TenancyError::InvalidScope("s".to_string()));
        assert_eq!(TenancyError::from(AuthzError::SystemImmutable("p".to_string())), TenancyError::SystemImmutable("p".to_string()));
        assert_eq!(TenancyError::from(AuthzError::PolicyParse("bad".to_string())), TenancyError::PolicyInvalid("bad".to_string()));
        assert_eq!(TenancyError::from(AuthzError::SchemaValidation("bad".to_string())), TenancyError::PolicyInvalid("bad".to_string()));
        assert_eq!(TenancyError::from(AuthzError::TemplateLink("bad".to_string())), TenancyError::PolicyInvalid("bad".to_string()));
        assert_eq!(TenancyError::from(AuthzError::Evaluation("boom".to_string())), TenancyError::Internal);
        let backend: Box<dyn std::error::Error + Send + Sync> = "boom".into();
        assert_eq!(TenancyError::from(AuthzError::Backend(backend)), TenancyError::Internal);
        assert_eq!(TenancyError::from(AuthzError::Conflict("p1".to_string())), TenancyError::PolicyConflict("p1".to_string()));
        assert_eq!(TenancyError::from(AuthzError::ResourceNotFound("org 1".to_string())), TenancyError::Internal);
    }

    /// SMA-676 D9: only `RoleService::grant` handles `DuplicateGrant`. Any other path that lets
    /// it reach this funnel is a defect, so it is an `Internal`, never a 409.
    #[test]
    fn a_duplicate_grant_that_escapes_the_grant_path_is_internal() {
        assert_eq!(TenancyError::from(AuthzError::DuplicateGrant), TenancyError::Internal);
        assert_eq!(TenancyError::from(AuthzError::LockTimeout), TenancyError::PlatformAccessBusy);
        assert_eq!(TenancyError::from(RepositoryError::LockTimeout), TenancyError::PlatformAccessBusy);
        assert_eq!(TenancyError::from(AuthzError::StarterPolicyIdCollision(vec!["agent_event_writer".to_string()])), TenancyError::Internal);
    }

    #[test]
    fn forbidden_message_is_static_and_generic() {
        // The Display never carries interpolated data (mirrors `Internal`, D7-style
        // contract) — the denying policy id belongs in the audit log, not the wire body.
        assert_eq!(TenancyError::Forbidden.to_string(), "access denied");
    }

    #[test]
    fn from_repository_error_maps_correctly() {
        let err = TenancyError::from(RepositoryError::Conflict(ConflictKind::SlugTaken));
        assert_eq!(err, TenancyError::SlugConflict);

        let err = TenancyError::from(RepositoryError::NotFound);
        assert_eq!(err, TenancyError::NotFound);

        let err = TenancyError::from(RepositoryError::PrnMismatch);
        assert_eq!(err, TenancyError::PrnMismatch);

        let err = TenancyError::from(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        assert_eq!(err, TenancyError::NodeArchived);
    }

    /// SMA-445 Task 16 fix: `ServiceAccountNameTaken` is a genuine user-facing 409 (the
    /// per-owner unique-name conflict), not the `Internal` placeholder Task 5 left it as —
    /// `ApiKeyHashCollision` stays `Internal` (an HMAC collision, a shouldn't-happen event,
    /// not a client-facing conflict).
    #[test]
    fn service_account_name_taken_is_a_conflict_not_internal() {
        let err = TenancyError::from(RepositoryError::Conflict(ConflictKind::ServiceAccountNameTaken));
        assert_eq!(err, TenancyError::ServiceAccountNameConflict);
        assert_eq!(err.class(), ErrorClass::Conflict);
        assert_eq!(err.code(), "service-account-name-conflict");

        let hash_collision = TenancyError::from(RepositoryError::Conflict(ConflictKind::ApiKeyHashCollision));
        assert_eq!(hash_collision, TenancyError::Internal);
    }

    #[test]
    fn from_domain_error_maps_correctly() {
        let err = TenancyError::from(DomainError::InvalidEmail("bad@".to_string()));
        assert!(matches!(err, TenancyError::InvalidEmail(_)));

        let err = TenancyError::from(DomainError::InvalidSlug("bad-".to_string()));
        assert!(matches!(err, TenancyError::InvalidSlug(_)));

        let err = TenancyError::from(DomainError::InvalidName("".to_string()));
        assert!(matches!(err, TenancyError::InvalidName(_)));

        let err = TenancyError::from(DomainError::InvalidNodePrn("bad-prn".to_string()));
        assert!(matches!(err, TenancyError::InvalidPrn(_)));
    }

    /// Both retirement refusals are Preconditions, not Conflicts. They render 409 either way
    /// today, but ErrorClass is what a future gRPC mirror translates — and SystemImmutable, the
    /// third refusal this same endpoint can return, is already Precondition (see the assertion
    /// above). Two sibling refusals on one endpoint must not diverge in class.
    #[test]
    fn the_retirement_refusals_share_system_immutable_s_class_and_have_stable_codes() {
        assert_eq!(TenancyError::NotSystemOwned("p1".to_string()).class(), ErrorClass::Precondition);
        assert_eq!(TenancyError::FleetNotConverged.class(), ErrorClass::Precondition);
        assert_eq!(TenancyError::SystemImmutable("p1".to_string()).class(), ErrorClass::Precondition);

        assert_eq!(TenancyError::NotSystemOwned("p1".to_string()).code(), "not-system-owned");
        assert_eq!(TenancyError::FleetNotConverged.code(), "fleet-not-converged");
    }

    /// SMA-586: the six reasons that replace `invalid-prn`'s catch-all duty. All are
    /// `Validation` — the sites they migrate are 400/InvalidArgument today and must stay so.
    #[test]
    fn the_request_validation_codes_are_stable_and_all_validation() {
        for (err, code) in [
            (TenancyError::InvalidTimestamp("from"), "invalid-timestamp"),
            (TenancyError::InvalidUuid("membership_id"), "invalid-uuid"),
            (TenancyError::InvalidCursor("cursor"), "invalid-cursor"),
            (TenancyError::InvalidSort("order_by"), "invalid-sort"),
            (TenancyError::InvalidAuditOutcome("outcome"), "invalid-audit-outcome"),
            (TenancyError::MissingRequiredField("owner_prn"), "missing-required-field"),
            (TenancyError::MutuallyExclusiveFields("principal|node"), "mutually-exclusive-fields"),
            (TenancyError::InvalidPrincipalKind("principal_kind"), "invalid-principal-kind"),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), ErrorClass::Validation, "{code} must stay a 400");
        }
    }

    /// The field name reaches `Display` — the inverse of the pre-SMA-586 behaviour, where every
    /// call site passed a detail and `InvalidPrn`'s static Display threw it away.
    #[test]
    fn the_request_validation_displays_carry_their_field_name() {
        assert_eq!(TenancyError::InvalidTimestamp("parked_to").to_string(), "invalid timestamp for parked_to");
        assert_eq!(TenancyError::InvalidUuid("api_key_id").to_string(), "api_key_id must be a uuid");
        assert_eq!(TenancyError::InvalidCursor("cursor").to_string(), "cursor is not a valid pagination cursor");
        assert_eq!(TenancyError::InvalidSort("order_by").to_string(), "order_by is not a valid sort");
        assert_eq!(TenancyError::InvalidAuditOutcome("outcome").to_string(), "outcome is not a known audit outcome");
        assert_eq!(TenancyError::MissingRequiredField("scope_prn").to_string(), "scope_prn is required");
        assert_eq!(TenancyError::MutuallyExclusiveFields("principal|node").to_string(), "provide exactly one of principal|node");
    }

    /// `field()` is what `status_to_grpc` uses to populate `ErrorInfo.metadata["field"]` without
    /// matching on variants at the transport layer. It is `None` for everything else — including
    /// `InvalidPrn`, whose `String` payload is deliberately NOT a field name.
    #[test]
    fn field_is_some_only_for_the_request_validation_variants() {
        assert_eq!(TenancyError::InvalidTimestamp("from").field(), Some("from"));
        assert_eq!(TenancyError::MutuallyExclusiveFields("a|b").field(), Some("a|b"));
        assert_eq!(TenancyError::InvalidSort("order_by").field(), Some("order_by"));
        assert_eq!(TenancyError::InvalidPrn("iam:bad".to_string()).field(), None);
        assert_eq!(TenancyError::NotFound.field(), None);
        assert_eq!(TenancyError::Internal.field(), None);
    }

    /// SMA-588. The two extractor reasons: `InvalidPathSegment` carries the field name so
    /// `field()` can surface it as `metadata["field"]`, and `InvalidQueryParameter` carries
    /// none — axum's rejection does expose the key (`serde_path_to_error`), but the payload is
    /// `&'static str` by design and a runtime name cannot reach this constructor without the
    /// `Box::leak` the type invariant forbids.
    #[test]
    fn the_extractor_reasons_classify_and_name_their_field() {
        let q = TenancyError::InvalidQueryParameter;
        assert_eq!(q.code(), "invalid-query-parameter");
        assert_eq!(q.class(), ErrorClass::Validation);
        assert_eq!(q.field(), None);
        assert_eq!(q.to_string(), "invalid query parameter");

        let p = TenancyError::InvalidPathSegment("policy_id");
        assert_eq!(p.code(), "invalid-path-segment");
        assert_eq!(p.class(), ErrorClass::Validation);
        assert_eq!(p.field(), Some("policy_id"));
        assert_eq!(p.to_string(), "policy_id is not a valid path segment");
    }

    /// SMA-676 D7. An unknown principal kind is a 400 that names its field, so a client can see
    /// which filter it got wrong. It never widens the filter to "any kind".
    #[test]
    fn an_unknown_principal_kind_is_a_named_validation_error() {
        let err = TenancyError::InvalidPrincipalKind("principal_kind");
        assert_eq!(err.class(), ErrorClass::Validation);
        assert_eq!(err.field(), Some("principal_kind"));
        assert_eq!(err.to_string(), "principal_kind is not a known principal kind");
    }

    /// SMA-712: the five identity-link codes. Each is a unit variant, so no caller input can
    /// reach an error body. The three validation codes name their field for `ErrorInfo`.
    #[test]
    fn the_identity_link_codes_classify_and_name_their_field() {
        for (err, code, class, field) in [
            (TenancyError::InvalidReason, "invalid-reason", ErrorClass::Validation, Some("reason")),
            (TenancyError::UnknownIssuer, "unknown-issuer", ErrorClass::Validation, Some("issuer")),
            (TenancyError::InvalidSubject, "invalid-subject", ErrorClass::Validation, Some("subject")),
            (TenancyError::CannotUnlinkOwnIdentity, "cannot-unlink-own-identity", ErrorClass::Precondition, None),
            (TenancyError::ExternalIdentityConflict, "external-identity-exists", ErrorClass::Conflict, None),
        ] {
            assert_eq!(err.code(), code);
            assert_eq!(err.class(), class, "{code}");
            assert_eq!(err.field(), field, "{code}");
        }
    }

    /// SMA-712 spec 5.7: the link call is the first tenancy call that produces this conflict, so
    /// it is a 409, not the `Internal` placeholder it was while only JIT produced it.
    #[test]
    fn an_external_identity_conflict_from_the_store_is_a_409() {
        let err = TenancyError::from(RepositoryError::Conflict(ConflictKind::ExternalIdentityExists));
        assert_eq!(err, TenancyError::ExternalIdentityConflict);
        assert_eq!(err.class(), ErrorClass::Conflict);
    }

    /// SMA-712: the two identity-link value types keep their own codes through the funnel.
    #[test]
    fn the_identity_link_domain_errors_map_to_their_own_codes() {
        assert_eq!(TenancyError::from(DomainError::InvalidReason), TenancyError::InvalidReason);
        assert_eq!(TenancyError::from(DomainError::InvalidSubject), TenancyError::InvalidSubject);
    }

    /// SMA-712 code review F11: the two limits in the messages come from the core constants, so a
    /// change of a limit cannot leave a stale number in the error body.
    #[test]
    fn the_identity_link_messages_name_the_core_limits() {
        assert_eq!(
            TenancyError::InvalidReason.to_string(),
            format!("reason must have 1 to {} characters after trim", paigasus_iam_core::AUDIT_REASON_MAX_CHARS)
        );
        assert_eq!(
            TenancyError::InvalidSubject.to_string(),
            format!(
                "subject must have 1 to {} characters and no leading or trailing whitespace",
                paigasus_iam_core::EXTERNAL_SUBJECT_MAX_CHARS
            )
        );
    }
}
