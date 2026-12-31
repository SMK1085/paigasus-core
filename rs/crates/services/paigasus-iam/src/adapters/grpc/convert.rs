// SPDX-License-Identifier: Apache-2.0

//! Domain <-> proto conversions and the shared gRPC helpers (`status_to_grpc`, `node_uuid`,
//! `to_page`) every `TenancyGrpc` method uses: parse -> service call -> convert, no business
//! logic in this layer (task-16 brief).
//!
//! `iam_status_with_retry` (SMA-504, SMA-700) is the single construction point every IAM gRPC
//! error goes through: it is the only place that builds `ErrorDetails`, so no call site can
//! forget the machine-readable `(domain, reason, metadata)` triple. `iam_status`,
//! `status_to_grpc` and `authn_status` are thin callers of it, not independent constructors.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use paigasus_iam_core::authz::model::PolicyKind;
use paigasus_iam_core::authz::reconcile::policy_kind_str;
use paigasus_iam_core::{
    ApiKey, ApiKeyStatus, AuthnError, Credential, ExternalIdentity, Invitation, InvitationState, MembershipRecord, NewApiKey, NodeStatus, NodeView, Organization, OrganizationId, PolicyDocument,
    PrincipalContext, PrincipalId, Project, RetireOutcome, RoleGrant, RoleGrantRef, ServiceAccountRecord, Team, UserSummary, UserWithIdentities,
};
use paigasus_kernel::Prn;
use paigasus_observability::{Retryable, current_ids};
use paigasus_proto::error::IAM_DOMAIN;
use paigasus_proto::paigasus::common::v1::{Actor, AuditMetadata, ErrorReason};
use paigasus_proto::paigasus::iam::v1::{
    ApiKey as ProtoApiKey, ApiKeyStatus as ProtoApiKeyStatus, DeadLetterEntry as ProtoDeadLetterEntry, ExternalIdentity as ProtoExternalIdentity, IntrospectApiKeyResponse, IntrospectResponse,
    Invitation as ProtoInvitation, InvitationFailure as ProtoInvitationFailure, InvitationState as ProtoInvitationState, IssueApiKeyResponse, Membership, NodeStatus as ProtoNodeStatus,
    Organization as ProtoOrganization, Policy as ProtoPolicy, Project as ProtoProject, RetireSystemPolicyResponse, RetiredPolicy, RetirementBlocked, RetirementNeedsAcknowledgement,
    RoleGrant as ProtoRoleGrant, RoleGrantRef as ProtoRoleGrantRef, ServiceAccount as ProtoServiceAccount, SurvivingGrant, Team as ProtoTeam, User as ProtoUser, UserSummary as ProtoUserSummary,
    WhoAmIResponse,
};
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};
use uuid::Uuid;

use crate::adapters::retryable::{authn_retryable, tenancy_retryable};
use crate::application::error::{ErrorClass, TenancyError};
use crate::application::pagination::Page;

/// Derived from the registry, not written as a literal, and hoisted because `as_wire_reason`
/// allocates on every call (ADR-0019 D8).
static MISSING_AUTH_CONTEXT: LazyLock<String> = LazyLock::new(|| ErrorReason::MissingAuthContext.as_wire_reason().expect("a declared reason is never the sentinel"));
static CAPABILITY_DISABLED: LazyLock<String> = LazyLock::new(|| ErrorReason::CapabilityDisabled.as_wire_reason().expect("a declared reason is never the sentinel"));

/// SMA-802: the `AuthorizeAudited` refusals that have no `TenancyError` variant. Same
/// registry-derived pattern as the statics above.
static INVALID_AUDIT_DETAIL: LazyLock<String> = LazyLock::new(|| ErrorReason::InvalidAuditDetail.as_wire_reason().expect("a declared reason is never the sentinel"));
static STORE_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| ErrorReason::StoreUnavailable.as_wire_reason().expect("a declared reason is never the sentinel"));

/// `authn_status`'s reasons, same registry-derived pattern as the two statics above
/// (D8): every one of these already exists in the registry (spec §6.3), so — per the human's
/// ruling on review finding #2 — they are derived, not hardcoded, even though the brief handed
/// them to us as string literals.
static INVALID_TOKEN: LazyLock<String> = LazyLock::new(|| ErrorReason::InvalidToken.as_wire_reason().expect("a declared reason is never the sentinel"));
static IDENTITY_NOT_PROVISIONED: LazyLock<String> = LazyLock::new(|| ErrorReason::IdentityNotProvisioned.as_wire_reason().expect("a declared reason is never the sentinel"));
static PROVISIONING_FAILED: LazyLock<String> = LazyLock::new(|| ErrorReason::ProvisioningFailed.as_wire_reason().expect("a declared reason is never the sentinel"));
static PRINCIPAL_INACTIVE: LazyLock<String> = LazyLock::new(|| ErrorReason::PrincipalInactive.as_wire_reason().expect("a declared reason is never the sentinel"));
static AUTHN_UNAVAILABLE: LazyLock<String> = LazyLock::new(|| ErrorReason::AuthnUnavailable.as_wire_reason().expect("a declared reason is never the sentinel"));
static AUTHN_INTERNAL: LazyLock<String> = LazyLock::new(|| ErrorReason::Internal.as_wire_reason().expect("a declared reason is never the sentinel"));
static INVALID_DPOP_PROOF: LazyLock<String> = LazyLock::new(|| ErrorReason::InvalidDpopProof.as_wire_reason().expect("a declared reason is never the sentinel"));
static DPOP_QUOTA_EXCEEDED: LazyLock<String> = LazyLock::new(|| ErrorReason::DpopQuotaExceeded.as_wire_reason().expect("a declared reason is never the sentinel"));

/// The `ErrorInfo.metadata` every IAM gRPC error carries.
///
/// The id keys are OMITTED when there is no request scope (§4.3 — unit tests, background tasks
/// and response-body streaming) rather than filled with a nil UUID that would read as a real id.
fn error_metadata(retryable: Retryable, extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut metadata = HashMap::new();
    // `extra` inserts FIRST: the canonical keys below (`retryable`/`correlation_id`/
    // `request_id`) are authoritative and must win a collision, never be silently overwritten by
    // a future caller that happens to pass one of those names in `extra` (review finding #9 —
    // only `("capability", ...)` is passed today, so this ordering is free to fix now).
    for (k, v) in extra {
        metadata.insert((*k).to_owned(), (*v).to_owned());
    }
    metadata.insert("retryable".to_owned(), retryable.as_wire().to_owned());
    if let Some(ids) = current_ids() {
        metadata.insert("correlation_id".to_owned(), ids.correlation_id.to_string());
        metadata.insert("request_id".to_owned(), ids.request_id.to_string());
    }
    metadata
}

/// Builds a `Status` carrying `google.rpc.ErrorInfo` in the `grpc-status-details-bin` trailer.
/// Every IAM gRPC error goes through [`iam_status_with_retry`], so no site can forget the details.
pub fn iam_status(code: Code, reason: &str, message: impl Into<String>, retryable: Retryable, extra: &[(&str, &str)]) -> Status {
    iam_status_with_retry(code, reason, message, retryable, extra, None)
}

/// [`iam_status`], plus `google.rpc.RetryInfo` when `retry_after` is `Some` (SMA-700: the
/// `dpop-quota-exceeded` refusal). The single place that builds `ErrorDetails`.
fn iam_status_with_retry(code: Code, reason: &str, message: impl Into<String>, retryable: Retryable, extra: &[(&str, &str)], retry_after: Option<std::time::Duration>) -> Status {
    let mut details = ErrorDetails::with_error_info(reason, &*IAM_DOMAIN, error_metadata(retryable, extra));
    if let Some(delay) = retry_after {
        details.set_retry_info(Some(delay));
    }
    Status::with_error_details(code, message, details)
}

/// The enforcement layer admitted a request without attaching an authenticated context — an
/// internal invariant violation, surfaced as a distinct diagnostic rather than a bare
/// unauthenticated with no machine code at all. `Retryable::No`, not `Unknown` (review finding
/// #4): D4's `Unknown` is for a source ERASED at conversion (a Postgres blip and a logic bug
/// arriving as the same `Internal` variant, indistinguishable to the caller) — that reasoning
/// doesn't apply here. We know exactly what happened (the layer never attached a context), and
/// retrying the identical request cannot resolve it.
pub fn missing_auth_context() -> Status {
    iam_status(Code::Unauthenticated, &MISSING_AUTH_CONTEXT, "missing authentication context", Retryable::No, &[])
}

/// SMA-802: the `detail` map of an `AuthorizeAudited` call breaks the audit detail limits.
pub fn invalid_audit_detail(message: impl Into<String>) -> Status {
    iam_status(Code::InvalidArgument, &INVALID_AUDIT_DETAIL, message, Retryable::No, &[])
}

/// SMA-802: the audit row of an allow could not be written, so the allow is not returned.
/// Retryable: the caller may ask again.
pub fn audit_store_unavailable() -> Status {
    iam_status(Code::Unavailable, &STORE_UNAVAILABLE, "the audit record could not be written", Retryable::Yes, &[])
}

/// An RPC belonging to a capability this deployment has switched off. The capability NAME rides
/// in metadata rather than in the reason, so a new capability needs no new registry value.
pub fn capability_disabled(capability: &str) -> Status {
    iam_status(
        Code::Unimplemented,
        &CAPABILITY_DISABLED,
        format!("capability {capability} is not enabled on this service"),
        Retryable::No,
        &[("capability", capability)],
    )
}

/// Maps a `TenancyError` to a `tonic::Status`: the gRPC code follows `ErrorClass`, the message is
/// purely human-readable, and the machine-readable `(domain, reason)` rides in `ErrorInfo` in the
/// `grpc-status-details-bin` trailer (ADR-0019 decision 4). The old `"{code}: {display}"` prefix
/// is GONE — clients read `ErrorInfo.reason`, never the message. `Internal`'s `Display` never
/// carries interpolated data (D7), so this never leaks backend detail either.
pub fn status_to_grpc(e: TenancyError) -> Status {
    let code = match e.class() {
        ErrorClass::Validation => Code::InvalidArgument,
        ErrorClass::NotFound => Code::NotFound,
        ErrorClass::Conflict => Code::AlreadyExists,
        ErrorClass::Precondition => Code::FailedPrecondition,
        ErrorClass::Forbidden => Code::PermissionDenied,
        ErrorClass::Aborted => Code::Aborted,
        ErrorClass::Unavailable => Code::Unavailable,
        ErrorClass::Exhausted => Code::ResourceExhausted,
        // SMA-974: gRPC has no `Gone`. `ErrorInfo.reason` tells an expired invite apart.
        ErrorClass::Gone => Code::FailedPrecondition,
        ErrorClass::Internal => {
            tracing::error!(error = %e, code = e.code(), "internal error handling gRPC request");
            Code::Internal
        }
    };
    // `e.code()` IS the canonical wire string — the registry is the validation (see the
    // `every_tenancy_code_is_declared_in_the_canonical_registry` test), not the transform.
    // The field name (SMA-586) rides in metadata alongside it, so a client can act on WHICH
    // field failed without parsing the message — which SMA-508 AC2 forbids.
    // `Option::as_slice` borrows the `Some` in place — an empty slice or a one-element one,
    // with no allocation for what is at most a single borrowed pair.
    let field = e.field().map(|f| ("field", f));
    // SMA-986: a vendor key that models still use. The model names ride in metadata as one
    // comma-joined list, because `extra` has no list value. The message never holds them.
    let models = match &e {
        TenancyError::ModelCredentialInUse { models } => Some(models.join(",")),
        _ => None,
    };
    let mut extra: Vec<(&str, &str)> = field.into_iter().collect();
    if let Some(models) = &models {
        extra.push(("models", models));
    }
    iam_status_with_retry(code, e.code(), e.to_string(), tenancy_retryable(&e), &extra, e.retry_after())
}

/// Maps an `AuthnError` to a `tonic::Status` for the gRPC authn surface (spec §6.3, D12).
/// Deliberately SEPARATE from the tenancy `status_to_grpc`: authn needs `Unauthenticated`,
/// `PermissionDenied`, `Unavailable` and `Internal`, none of which `ErrorClass` expresses. Every
/// message is STATIC per code and unchanged by SMA-504 — no token, claim or upstream error text
/// ever reaches the wire. What IS new is the machine-readable reason: the gateway previously had
/// to accept a bare `PermissionDenied`, which collapsed three variants (ADR-0020 D4's tripwire).
pub fn authn_status(err: &AuthnError) -> Status {
    let mut retry_after = None;
    let (code, reason, message) = match err {
        AuthnError::InvalidToken(_) => (Code::Unauthenticated, INVALID_TOKEN.as_str(), "invalid bearer token"),
        AuthnError::IdentityNotProvisioned => (Code::PermissionDenied, IDENTITY_NOT_PROVISIONED.as_str(), "identity not provisioned"),
        AuthnError::ProvisioningFailed(_) => (Code::PermissionDenied, PROVISIONING_FAILED.as_str(), "provisioning failed"),
        AuthnError::PrincipalInactive => (Code::PermissionDenied, PRINCIPAL_INACTIVE.as_str(), "principal inactive"),
        AuthnError::Unavailable => (Code::Unavailable, AUTHN_UNAVAILABLE.as_str(), "authentication backend unavailable"),
        // SMA-700 D9: every proof defect is one reason. The defect is never on the wire.
        AuthnError::InvalidDpopProof(_) => (Code::Unauthenticated, INVALID_DPOP_PROOF.as_str(), "invalid DPoP proof"),
        // SMA-700 D10: a rate limit of one client, not an outage. Never a zero delay.
        AuthnError::DpopQuotaExceeded { retry_after_secs } => {
            retry_after = Some(std::time::Duration::from_secs(u64::from((*retry_after_secs).max(1))));
            (Code::ResourceExhausted, DPOP_QUOTA_EXCEEDED.as_str(), "too many DPoP proofs")
        }
        AuthnError::Backend(_) => {
            // `Debug` carries the boxed repository/infra source (never token or claim
            // material, by `AuthnError`'s own contract) — logged here, never surfaced.
            tracing::error!(error = ?err, "internal error handling a gRPC authn request");
            (Code::Internal, AUTHN_INTERNAL.as_str(), "internal error")
        }
    };
    iam_status_with_retry(code, reason, message, authn_retryable(err), &[], retry_after)
}

/// Parses a wire PRN, requiring the `"iam"` service and an `expect`ed resource type. Returns
/// the resource uuid and the PRN's own canonical string. A syntactically invalid PRN maps
/// through the kernel's stable error-kind token; a well-formed PRN of the wrong service/type
/// carries its canonical form instead (mirrors `application::memberships`'s PRN parsing).
///
/// The returned canonical is compared against the service's stored canonical PRN by every
/// Get/Rename/Archive/Restore handler — before the write for Rename/Archive/Restore, and after
/// the read for Get — and, since SMA-645, by the four Create/List handlers that take a PARENT
/// PRN, against the stored PARENT. That is the forged-org-slot defense (brief rule 8, mirroring
/// the HTTP layer's semantics via stored-PRN comparison).
///
/// Region and organization slot are validated in TWO stages, and this function is only the
/// first. `Prn::parse` here rejects a syntactically invalid region (`EU-WEST-1` fails
/// `is_valid_region`), so that answers `invalid-prn`. Beyond the service and the resource type
/// this function checks nothing else: it never builds an `OrganizationId`/`TeamId`/`ProjectId`,
/// so the domain's own org-slot rule does not run, and a syntactically VALID region
/// (`eu-west-1`) and any organization slot both pass through into the returned canonical. The
/// second stage is the caller's stored-PRN comparison, which is what rejects a well-formed but
/// non-matching region or slot — and why a forged slot answers `TenancyError::PrnMismatch`
/// rather than `invalid-prn`.
pub fn node_uuid(prn: &str, expect: &str) -> Result<(Uuid, String), Status> {
    let parsed = Prn::parse(prn).map_err(|e| status_to_grpc(TenancyError::InvalidPrn(e.kind().to_owned())))?;
    if parsed.service() != "iam" || parsed.resource_type() != expect {
        return Err(status_to_grpc(TenancyError::InvalidPrn(parsed.canonical())));
    }
    Ok((parsed.resource_id(), parsed.canonical()))
}

/// Builds a validated `Page` from the wire's `limit`/`offset`: `limit == 0` means "server
/// default" (proto comment: `limit 0 => server default 50`), so it maps to `None`; any other
/// value is an explicit request and is passed through for `Page::new` to bounds-check. Unlike
/// the HTTP query-param surface (where an *absent* limit is `None` and an explicit `0` is
/// rejected), the wire has no way to distinguish "absent" from "zero" — `uint32` — so `0` is
/// read as "unset" here (task-16 brief).
pub fn to_page(limit: u32, offset: u64) -> Result<Page, TenancyError> {
    let limit = if limit == 0 { None } else { Some(i64::from(limit)) };
    Page::new(limit, Some(offset as i64))
}

/// SMA-676 D7: the wire `PrincipalKind` into the service's filter. A proto3 enum is open, so
/// an unknown number (for example a newer client's kind) is `Unknown`, which the service
/// refuses — never `Any`, which would widen the listing.
pub fn principal_kind_filter(raw: i32) -> crate::application::principal_kind::PrincipalKindFilter {
    use crate::application::principal_kind::PrincipalKindFilter;
    use paigasus_proto::paigasus::iam::v1::PrincipalKind as ProtoPrincipalKind;
    match ProtoPrincipalKind::try_from(raw) {
        Ok(ProtoPrincipalKind::Unspecified) => PrincipalKindFilter::Any,
        Ok(ProtoPrincipalKind::User) => PrincipalKindFilter::Only(paigasus_iam_core::PrincipalKind::User),
        Ok(ProtoPrincipalKind::ServiceAccount) => PrincipalKindFilter::Only(paigasus_iam_core::PrincipalKind::ServiceAccount),
        Err(_) => PrincipalKindFilter::Unknown,
    }
}

/// Builds a `prost_types::Timestamp` from a `chrono::DateTime<Utc>`.
pub fn ts(dt: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: dt.timestamp(),
        nanos: dt.timestamp_subsec_nanos() as i32,
    }
}

/// Builds a `chrono::DateTime<Utc>` from a `prost_types::Timestamp` — the inverse of [`ts`],
/// needed by `IssueApiKeyRequest.expires_at` (SMA-445 Task 21, the first wire request carrying
/// a caller-supplied, rather than server-produced, timestamp). `None` for an out-of-range
/// value (a negative `nanos`, or a `seconds`/`nanos` pair `chrono` can't represent) rather than
/// panicking — callers map that to a client error themselves (mirrors `node_uuid`'s own
/// "caller decides how to surface a parse failure" posture).
///
/// **Module-private on purpose (SMA-583).** On a filter field `None` means UNFILTERED, so an
/// `and_then(from_ts)` call site silently widens the query instead of rejecting a malformed
/// bound. Callers outside this module must use [`parse_opt_ts`], which keeps the three cases
/// distinct. Note this closes *that shape* only — `parse_opt_ts(..).ok().flatten()` would
/// reintroduce the same bug, and no grep gate would catch that either.
fn from_ts(t: prost_types::Timestamp) -> Option<DateTime<Utc>> {
    let nanos = u32::try_from(t.nanos).ok()?;
    DateTime::<Utc>::from_timestamp(t.seconds, nanos)
}

/// Parses an optional wire timestamp with the three cases kept DISTINCT: absent means
/// unfiltered, a valid value converts, and a **present but unrepresentable** value is a client
/// error.
///
/// That third case is why this exists. `from_ts` returns `None` for a negative `nanos` or an
/// out-of-`chrono`-range `seconds`, and on a filter field `None` means UNFILTERED — so a
/// `req.field.and_then(from_ts)` shape silently DROPS a malformed bound instead of rejecting
/// it. On `BulkReplayDeadLetters` that turned a narrowly-scoped replay into "replay everything
/// up to `max_rows`"; on `ListAuditEntries` it widened the result set (SMA-583). Both surfaces
/// now use this helper, and `from_ts` is module-private so the shape cannot recur outside this
/// file. The HTTP twin rejects the equivalent with a 400 (`http::dead_letters::parse_ts`), so
/// this also restores parity.
///
/// `InvalidTimestamp` carries the field name, which reaches both the message and
/// `ErrorInfo.metadata["field"]` (SMA-586 — this used to be `InvalidPrn`-as-sentinel, whose
/// static Display threw the field name away).
pub(crate) fn parse_opt_ts(t: Option<prost_types::Timestamp>, field: &'static str) -> Result<Option<DateTime<Utc>>, TenancyError> {
    match t {
        None => Ok(None),
        Some(raw) => from_ts(raw).map(Some).ok_or(TenancyError::InvalidTimestamp(field)),
    }
}

/// Rejects an absent required wire field before it reaches a parser that would mis-describe
/// the failure (SMA-586 D5.2).
///
/// proto3 has no absence for a plain `string`, so an unset field arrives as `""` — which
/// `Prn::parse` would report as a malformed PRN rather than as a missing one, diverging from
/// the HTTP twin where the param is genuinely `Option`. Whitespace counts as empty: a
/// `?owner_prn=%20` is not a PRN anyone meant to send.
pub(crate) fn require_present<'a>(raw: &'a str, field: &'static str) -> Result<&'a str, TenancyError> {
    if raw.trim().is_empty() {
        return Err(TenancyError::MissingRequiredField(field));
    }
    Ok(raw)
}

/// The four inputs `audit` needs, named rather than positional: two `DateTime<Utc>` and two
/// `Option<&PrincipalId>` in a row would let a swapped pair compile silently, and two of the
/// six call sites pass `None` deliberately, so "it compiles" proves nothing there.
pub struct AuditFields<'a> {
    pub created: DateTime<Utc>,
    pub modified: DateTime<Utc>,
    pub creator: Option<&'a PrincipalId>,
    pub modifier: Option<&'a PrincipalId>,
}

/// Builds `AuditMetadata`. A present `PrincipalId` becomes `Some(Actor { prn })`; `None` stays
/// absent — the canonical "unknown/system" of `actor.proto`, which is what a row written
/// before SMA-440's `m0011` reads back as.
pub fn audit(f: AuditFields<'_>) -> AuditMetadata {
    AuditMetadata {
        created_at: Some(ts(f.created)),
        modified_at: Some(ts(f.modified)),
        creator: f.creator.map(|p| Actor { prn: p.canonical() }),
        modifier: f.modifier.map(|p| Actor { prn: p.canonical() }),
    }
}

fn to_proto_status(s: NodeStatus) -> i32 {
    match s {
        NodeStatus::Active => ProtoNodeStatus::Active as i32,
        NodeStatus::Archived => ProtoNodeStatus::Archived as i32,
    }
}

/// Projects an organization view into its wire message.
pub fn to_proto_org(v: &NodeView<Organization>) -> ProtoOrganization {
    ProtoOrganization {
        prn: v.node.id.canonical(),
        slug: v.node.slug.as_str().to_owned(),
        name: v.node.name.clone(),
        status: to_proto_status(v.node.status),
        effective_status: to_proto_status(v.effective_status),
        audit: Some(audit(AuditFields {
            created: v.node.created_at,
            modified: v.node.updated_at,
            creator: v.node.created_by.as_ref(),
            modifier: v.node.modified_by.as_ref(),
        })),
    }
}

/// Projects a team view into its wire message.
pub fn to_proto_team(v: &NodeView<Team>) -> ProtoTeam {
    ProtoTeam {
        prn: v.node.id.canonical(),
        org_prn: OrganizationId::from_uuid(v.node.id.org_uuid()).canonical(),
        slug: v.node.slug.as_str().to_owned(),
        name: v.node.name.clone(),
        status: to_proto_status(v.node.status),
        effective_status: to_proto_status(v.effective_status),
        audit: Some(audit(AuditFields {
            created: v.node.created_at,
            modified: v.node.updated_at,
            creator: v.node.created_by.as_ref(),
            modifier: v.node.modified_by.as_ref(),
        })),
    }
}

/// Projects a project view into its wire message.
pub fn to_proto_project(v: &NodeView<Project>) -> ProtoProject {
    ProtoProject {
        prn: v.node.id.canonical(),
        team_prn: v.node.team_id.canonical(),
        org_prn: OrganizationId::from_uuid(v.node.id.org_uuid()).canonical(),
        slug: v.node.slug.as_str().to_owned(),
        name: v.node.name.clone(),
        status: to_proto_status(v.node.status),
        effective_status: to_proto_status(v.effective_status),
        audit: Some(audit(AuditFields {
            created: v.node.created_at,
            modified: v.node.updated_at,
            creator: v.node.created_by.as_ref(),
            modifier: v.node.modified_by.as_ref(),
        })),
    }
}

/// Projects a membership record into its wire message. Memberships are immutable (D5), so
/// `modified_at` mirrors `created_at`, and its single `created_by` fills both audit slots.
pub fn to_proto_membership(r: &MembershipRecord) -> Membership {
    Membership {
        id: r.id.to_string(),
        principal_prn: r.principal_prn.clone(),
        node_prn: r.node_prn.clone(),
        audit: Some(audit(AuditFields {
            created: r.created_at,
            modified: r.created_at,
            creator: r.created_by.as_ref(),
            modifier: r.created_by.as_ref(),
        })),
    }
}

/// Projects an invitation into its wire message (SMA-930, SMA-974). The caller passes one `now`
/// for the whole response, so the states of a list agree. `failure` is always `UNSPECIFIED`: the
/// field stays on the wire for old readers, and no invitation fails any more.
pub fn to_proto_invitation(inv: &Invitation, now: DateTime<Utc>) -> ProtoInvitation {
    let state = match inv.state(now) {
        InvitationState::Pending => ProtoInvitationState::Pending,
        InvitationState::Expired => ProtoInvitationState::Expired,
    };
    ProtoInvitation {
        id: inv.id.to_string(),
        email: inv.email.as_str().to_string(),
        node_prn: inv.node.canonical(),
        role_key: inv.role_key.clone(),
        invited_by_prn: inv.invited_by.canonical(),
        created_at: Some(ts(inv.created_at)),
        expires_at: Some(ts(inv.expires_at)),
        state: state as i32,
        failure: ProtoInvitationFailure::Unspecified as i32,
        has_link: inv.link.is_some(),
        link_created_at: inv.link.as_ref().map(|l| ts(l.created_at)),
    }
}

/// Projects a core `RoleGrantRef` into its wire message: a direct field-for-field mapping
/// (both carry `scope_prn`/`role_key` already as plain strings — no PRN parsing needed here).
pub fn to_proto_role_grant_ref(r: &RoleGrantRef) -> ProtoRoleGrantRef {
    ProtoRoleGrantRef {
        scope_prn: r.scope_prn.clone(),
        role_key: r.role_key.clone(),
    }
}

/// Projects an authored `PolicyDocument` into its wire `Policy` message (SMA-444 Task 19):
/// `kind` as its stable lowercase string (mirrors `adapters::http::dto::PolicyDto`'s `From`
/// impl) — `created_at`/`updated_at` have no proto field (the `Policy` message carries none,
/// unlike `RoleGrantDto`'s HTTP-only `created_at`).
pub fn to_proto_policy(doc: &PolicyDocument) -> ProtoPolicy {
    ProtoPolicy {
        policy_id: doc.policy_id.clone(),
        kind: match doc.kind {
            PolicyKind::Static => "static".to_string(),
            PolicyKind::Template => "template".to_string(),
        },
        source: doc.source.clone(),
        description: doc.description.clone(),
        system: doc.system,
    }
}

/// Projects a core `RoleGrant` into its wire `RoleGrant` message (SMA-444 Task 19):
/// `principal_prn`/`scope_prn` as canonical PRN strings — mirrors
/// `adapters::http::dto::RoleGrantDto`'s `From` impl, minus its HTTP-only `created_at` (the
/// proto `RoleGrant` message carries no timestamp).
pub fn to_proto_role_grant(g: &RoleGrant) -> ProtoRoleGrant {
    ProtoRoleGrant {
        id: g.id.to_string(),
        principal_prn: g.principal.canonical(),
        role_key: g.role_key.clone(),
        scope_prn: g.scope.canonical_prn(),
    }
}

/// Projects a `PrincipalContext` into the wire `IntrospectResponse` (spec §7.2/§7.3): PRN
/// strings, principal status as its stable `as_str`, `expires_at` as a prost `Timestamp`,
/// memberships via the shared tenancy `Membership` mapping, and `role_grants` is whatever
/// the application layer assembled: populated for the OIDC `Introspect` path, empty for
/// `IntrospectApiKey` (SMA-633 D2).
pub fn to_introspect_response(ctx: &PrincipalContext) -> IntrospectResponse {
    // Token introspection only ever validates a JWT (`AuthenticateToken::introspect` always
    // resolves via the OIDC authenticator), so `ApiKey` is unreachable here — Task 19 adds a
    // dedicated api-key introspection path rather than extending this one.
    let (issuer, subject, expires_at, authorized_party) = match &ctx.principal.credential {
        Credential::Oidc {
            issuer,
            subject,
            expires_at,
            authorized_party,
            ..
        } => (issuer.as_str().to_string(), subject.clone(), *expires_at, authorized_party.clone().unwrap_or_default()),
        Credential::ApiKey { .. } => {
            debug_assert!(false, "token introspection resolved an ApiKey credential; only Oidc is reachable here");
            (String::new(), String::new(), Utc::now(), String::new())
        }
    };
    IntrospectResponse {
        principal_prn: ctx.principal.principal_id.canonical(),
        status: ctx.principal.status.as_str().to_string(),
        issuer,
        subject,
        expires_at: Some(ts(expires_at)),
        memberships: ctx.memberships.iter().map(to_proto_membership).collect(),
        authorized_party,
        role_grants: ctx.role_grants.iter().map(to_proto_role_grant_ref).collect(),
    }
}

/// `WhoAmIResponse` for an already-resolved caller.
///
/// Deliberately NOT `to_introspect_response`. That function asserts its `ApiKey` arm is
/// unreachable, which is true of `Introspect` (it resolves only through the OIDC authenticator)
/// and false of `WhoAmI` (`AuthEnforce` accepts an API-key bearer). Keeping two mappers lets
/// `Introspect` keep its guarantee instead of loosening it for a second caller's sake.
pub fn to_who_am_i_response(ctx: &PrincipalContext, email: Option<&str>) -> WhoAmIResponse {
    let (issuer, subject) = match &ctx.principal.credential {
        Credential::Oidc { issuer, subject, .. } => (issuer.as_str().to_string(), subject.clone()),
        // A service account has no (issuer, subject) pair, and this response carries no
        // key_id/scope_prn — those belong to IntrospectApiKeyResponse.
        Credential::ApiKey { .. } => (String::new(), String::new()),
    };
    WhoAmIResponse {
        principal_prn: ctx.principal.principal_id.canonical(),
        status: ctx.principal.status.as_str().to_string(),
        issuer,
        subject,
        // Option, not a fabricated `Utc::now()`: an API key may have been minted without an
        // expiry. `AuthnPrincipal::expires_at()` already answers for both credential kinds.
        expires_at: ctx.principal.expires_at().map(ts),
        memberships: ctx.memberships.iter().map(to_proto_membership).collect(),
        role_grants: ctx.role_grants.iter().map(to_proto_role_grant_ref).collect(),
        // Empty for a service account. The email is private data: do not log it.
        email: email.unwrap_or_default().to_owned(),
    }
}

fn to_proto_api_key_status(s: ApiKeyStatus) -> i32 {
    match s {
        ApiKeyStatus::Active => ProtoApiKeyStatus::Active as i32,
        ApiKeyStatus::Revoked => ProtoApiKeyStatus::Revoked as i32,
    }
}

/// Projects a service account into its wire message (SMA-445 Task 21). `status` is the
/// underlying `Principal`'s lifecycle status (D16: it lives there, never on the
/// `ServiceAccount` row itself — mirrors `http::dto::ServiceAccountDto`'s identical doc),
/// built from the `ServiceAccountRecord` every read path (`ServiceAccountService::create`/
/// `get`/`list`) now hands back rather than a bare `ServiceAccount`.
pub fn to_proto_service_account(record: &ServiceAccountRecord) -> ProtoServiceAccount {
    let sa = &record.account;
    ProtoServiceAccount {
        prn: sa.principal_id.canonical(),
        owner_prn: sa.owner.canonical(),
        name: sa.name.clone(),
        status: record.status.as_str().to_string(),
        // ServiceAccount/ApiKey stamping is out of SMA-440's scope; these literal `None`s
        // document the remaining gap rather than hiding it behind a default.
        audit: Some(audit(AuditFields {
            created: sa.created_at,
            modified: sa.updated_at,
            creator: None,
            modifier: None,
        })),
    }
}

/// Projects one external identity into its wire message (SMA-712). An identity is immutable, so
/// `audit.modified_at == created_at` (proto doc). The identity row has no actor columns.
pub fn to_proto_external_identity(identity: &ExternalIdentity) -> ProtoExternalIdentity {
    ProtoExternalIdentity {
        id: identity.id.to_string(),
        issuer: identity.issuer.as_str().to_string(),
        subject: identity.subject.clone(),
        audit: Some(audit(AuditFields {
            created: identity.created_at,
            modified: identity.created_at,
            creator: None,
            modifier: None,
        })),
    }
}

/// Projects a user search hit or a lookup answer into its wire message (SMA-928). `status` is the
/// principal status string.
pub fn to_proto_user_summary(u: &UserSummary) -> ProtoUserSummary {
    ProtoUserSummary {
        prn: u.principal_id.canonical(),
        email: u.email.clone(),
        display_name: u.display_name.clone(),
        status: u.status.as_str().to_string(),
    }
}

/// Projects a user with its identities into its wire message (SMA-712). `status` is the
/// principal status string (`active`/`disabled`), the house convention. `modified_at` is
/// `"user".updated_at`. The `"user"` row has no actor columns.
pub fn to_proto_user(view: &UserWithIdentities) -> ProtoUser {
    ProtoUser {
        prn: view.user.principal_id.canonical(),
        email: view.user.email.as_str().to_string(),
        display_name: view.user.display_name.clone(),
        status: view.status.as_str().to_string(),
        external_identities: view.identities.iter().map(to_proto_external_identity).collect(),
        audit: Some(audit(AuditFields {
            created: view.user.created_at,
            modified: view.user.updated_at,
            creator: None,
            modifier: None,
        })),
    }
}

/// Projects an API key into its wire message (SMA-445 Task 21). NEVER carries a secret/hash —
/// `ApiKey` structurally has neither field (mirrors `http::dto::ApiKeyDto`'s identical doc).
/// `audit.modified_at` is `revoked_at` when the key has been revoked, else `created_at` — an
/// API key has no generic `updated_at` of its own (unlike a tenancy node), so revocation is the
/// only state transition worth surfacing as "modified" (mirrors `to_proto_membership`'s
/// immutable-record posture, generalized to the one mutation this entity does have).
pub fn to_proto_api_key(key: &ApiKey) -> ProtoApiKey {
    ProtoApiKey {
        id: key.id.uuid().to_string(),
        service_account_prn: key.service_account_id.canonical(),
        scope_prn: key.scope.canonical(),
        prefix: key.prefix.clone(),
        status: to_proto_api_key_status(key.status),
        expires_at: key.expires_at.map(ts),
        last_used_at: key.last_used_at.map(ts),
        scope_actions: key.scope_actions.iter().map(|a| a.as_wire().to_string()).collect(),
        scope_roles: key.scope_roles.clone(),
        // ServiceAccount/ApiKey stamping is out of SMA-440's scope; these literal `None`s
        // document the remaining gap rather than hiding it behind a default.
        audit: Some(audit(AuditFields {
            created: key.created_at,
            modified: key.revoked_at.unwrap_or(key.created_at),
            creator: None,
            modifier: None,
        })),
    }
}

/// Projects a freshly minted `NewApiKey` into its wire `IssueApiKeyResponse` (SMA-445 Task 21,
/// spec §10.1): the plaintext `token` shown exactly once (D2), mirroring
/// `http::dto::IssueApiKeyResponseDto`'s identical `From` impl.
pub fn to_proto_issue_api_key_response(new_key: &NewApiKey) -> IssueApiKeyResponse {
    IssueApiKeyResponse {
        api_key: Some(to_proto_api_key(&new_key.key)),
        token: new_key.plaintext.clone(),
    }
}

/// Projects a `PrincipalContext` resolved via an API key into the wire
/// `IntrospectApiKeyResponse` (SMA-445 Task 21, spec §10.1) — the API-key peer of
/// [`to_introspect_response`]: `key_id` takes the place of `issuer`/`subject` (an
/// API-key-authenticated principal has neither), mirroring
/// `http::dto::IntrospectApiKeyResponseDto`'s identical `From` impl. `scope_prn` (SMA-446)
/// carries the key's tenancy scope straight off the credential — a cache HIT supplies it with
/// NO extra DB read (D11), so the gateway can authorize `InvokeModel` against it.
pub fn to_introspect_api_key_response(ctx: &PrincipalContext) -> IntrospectApiKeyResponse {
    // API-key introspection always resolves via `AuthenticateApiKey::introspect`, which only
    // ever produces a `Credential::ApiKey` — mirrors `to_introspect_response`'s own (opposite)
    // unreachable-arm debug_assert.
    let (key_id, expires_at, scope_prn, key_prefix, principal_name) = match &ctx.principal.credential {
        Credential::ApiKey {
            key_id,
            expires_at,
            scope_prn,
            key_prefix,
            principal_name,
        } => (key_id.to_string(), *expires_at, scope_prn.clone(), key_prefix.clone(), principal_name.clone()),
        Credential::Oidc { .. } => {
            debug_assert!(false, "api-key introspection resolved an Oidc credential; only ApiKey is reachable here");
            (String::new(), None, String::new(), String::new(), String::new())
        }
    };
    IntrospectApiKeyResponse {
        principal_prn: ctx.principal.principal_id.canonical(),
        status: ctx.principal.status.as_str().to_string(),
        key_id,
        expires_at: expires_at.map(ts),
        memberships: ctx.memberships.iter().map(to_proto_membership).collect(),
        role_grants: ctx.role_grants.iter().map(to_proto_role_grant_ref).collect(),
        scope_prn,
        principal_name,
        key_prefix,
    }
}

/// Projects a domain [`DeadLetterEntry`] into its wire message. `id`/`correlation_id` become
/// canonical uuid strings, `actor_prn`/`correlation_id`/`last_error` collapse `None` to the
/// empty-string sentinel the proto documents, and an unparked row carries an ABSENT
/// `parked_at` rather than an epoch timestamp. Mirrors `http::dto::DeadLetterEntryDto`'s
/// `From` impl field-for-field — the two are pinned together by
/// `dead_letter_entry_projects_identically_for_http_and_grpc`.
pub fn to_proto_dead_letter_entry(e: &paigasus_iam_core::DeadLetterEntry) -> ProtoDeadLetterEntry {
    ProtoDeadLetterEntry {
        id: e.id.to_string(),
        occurred_at: Some(ts(e.occurred_at)),
        event_type: e.event_type.clone(),
        schema_version: e.schema_version,
        aggregate_prn: e.aggregate_prn.clone(),
        actor_prn: e.actor_prn.clone().unwrap_or_default(),
        payload: e.payload.clone(),
        correlation_id: e.correlation_id.map(|id| id.to_string()).unwrap_or_default(),
        attempts: e.attempts,
        parked_at: e.parked_at.map(ts),
        last_error: e.last_error.clone().unwrap_or_default(),
    }
}

/// Maps a [`RetireOutcome`] onto its wire response. All three variants are gRPC `OK`: the two
/// refusals are outcomes that are not `Retired`, never server errors (design D3, and the same
/// argument `http::system_retirement`'s module doc makes for routing them around `ApiError`).
///
/// A free function over an OWNED outcome, deliberately — that is what lets every variant be
/// constructed in a test with no `AppState`, database, or request, which is exactly the gap
/// that let an earlier `200`->`204` regression in the HTTP twin pass a green suite.
pub fn to_proto_retire_response(outcome: RetireOutcome) -> RetireSystemPolicyResponse {
    use paigasus_proto::paigasus::iam::v1::retire_system_policy_response::Outcome;

    let variant = match outcome {
        RetireOutcome::Retired { policy_id, kind, role_deleted } => Outcome::Retired(RetiredPolicy {
            policy_id,
            kind: policy_kind_str(kind).to_string(),
            role_deleted,
        }),
        RetireOutcome::Blocked { role_key, grants, total, truncated } => Outcome::Blocked(RetirementBlocked {
            role_key,
            grants: grants
                .iter()
                .map(|g| SurvivingGrant {
                    id: g.id.clone(),
                    principal_prn: g.principal_prn.clone(),
                    scope_prn: g.scope_prn.clone(),
                })
                .collect(),
            total_surviving: total,
            truncated,
        }),
        RetireOutcome::NeedsAcknowledgement { policy_id, kind, source, description } => Outcome::NeedsAcknowledgement(RetirementNeedsAcknowledgement {
            policy_id,
            kind: policy_kind_str(kind).to_string(),
            source,
            description,
        }),
    };
    RetireSystemPolicyResponse { outcome: Some(variant) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_iam_core::{ProjectId, Slug, TeamId};

    /// The core numbers and the proto numbers must be equal. A keyset cursor and the request
    /// resolution both use the core numbers.
    #[test]
    fn the_core_sort_numbers_equal_the_proto_numbers() {
        use paigasus_iam_core::{ApiKeySortField, DeadLetterSortField, NodeSortField, ServiceAccountSortField, SortDirection, SortField, UserSortField};
        use paigasus_proto::paigasus::common::v1 as common;
        use paigasus_proto::paigasus::iam::v1 as iam;

        assert_eq!(SortDirection::Asc.number(), common::SortDirection::Asc as i32);
        assert_eq!(SortDirection::Desc.number(), common::SortDirection::Desc as i32);

        assert_eq!(NodeSortField::CreatedAt.number(), iam::OrganizationSortField::CreatedAt as i32);
        assert_eq!(NodeSortField::Name.number(), iam::OrganizationSortField::Name as i32);
        assert_eq!(NodeSortField::Slug.number(), iam::OrganizationSortField::Slug as i32);
        assert_eq!(NodeSortField::CreatedAt.number(), iam::TeamSortField::CreatedAt as i32);
        assert_eq!(NodeSortField::Name.number(), iam::TeamSortField::Name as i32);
        assert_eq!(NodeSortField::Slug.number(), iam::TeamSortField::Slug as i32);
        assert_eq!(NodeSortField::CreatedAt.number(), iam::ProjectSortField::CreatedAt as i32);
        assert_eq!(NodeSortField::Name.number(), iam::ProjectSortField::Name as i32);
        assert_eq!(NodeSortField::Slug.number(), iam::ProjectSortField::Slug as i32);
        assert_eq!(ServiceAccountSortField::CreatedAt.number(), iam::ServiceAccountSortField::CreatedAt as i32);
        assert_eq!(ServiceAccountSortField::Name.number(), iam::ServiceAccountSortField::Name as i32);
        assert_eq!(ApiKeySortField::CreatedAt.number(), iam::ApiKeySortField::CreatedAt as i32);
        assert_eq!(ApiKeySortField::ExpiresAt.number(), iam::ApiKeySortField::ExpiresAt as i32);
        assert_eq!(ApiKeySortField::LastUsedAt.number(), iam::ApiKeySortField::LastUsedAt as i32);
        assert_eq!(UserSortField::Name.number(), iam::UserSortField::Name as i32);
        assert_eq!(UserSortField::Email.number(), iam::UserSortField::Email as i32);
        assert_eq!(DeadLetterSortField::Recorded.number(), iam::DeadLetterSortField::Recorded as i32);
        assert_eq!(DeadLetterSortField::ParkedAt.number(), iam::DeadLetterSortField::ParkedAt as i32);
    }

    /// SMA-974: gRPC has no `Gone`. An expired invite is `FailedPrecondition`, and the reason says why.
    #[test]
    fn gone_is_failed_precondition() {
        let status = status_to_grpc(TenancyError::InvitationExpired);
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    }

    /// Membership test for `repo:error-code-single-site` (SMA-774). The guard for
    /// `paigasus-iam-core`'s `tool_policy/check.rs` lives here, not in that crate: this crate
    /// depends on `paigasus-proto`, and Moon selects this task when `error.proto` changes.
    #[test]
    fn every_tool_policy_check_reason_is_in_the_canonical_registry() {
        use paigasus_iam_core::tool_policy::{REASON_FLOOR_PERMIT, REASON_INVALID};
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        for code in [REASON_INVALID, REASON_FLOOR_PERMIT] {
            assert!(ErrorReason::from_wire_reason(code).is_some(), "{code} is not declared in common/v1/error.proto");
        }
    }

    /// A deterministic `PrincipalId` for audit-actor test fields — mirrors the `actor`/`principal`
    /// helpers used throughout `application::*`'s own test modules.
    fn principal(n: u128) -> PrincipalId {
        PrincipalId::from_prn(paigasus_kernel::Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// SMA-440 supersedes `audit_leaves_the_actor_unset`, which pinned the absence this issue
    /// removes. The `None` half still matters: `to_proto_service_account` and
    /// `to_proto_api_key` are out of scope and pass `None` deliberately.
    #[test]
    fn audit_maps_a_present_actor_and_preserves_absence() {
        let t = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let creator = principal(1);
        let modifier = principal(2);

        let meta = audit(AuditFields {
            created: t,
            modified: t,
            creator: Some(&creator),
            modifier: Some(&modifier),
        });
        assert_eq!(meta.creator.as_ref().map(|a| a.prn.as_str()), Some(creator.canonical().as_str()));
        assert_eq!(meta.modifier.as_ref().map(|a| a.prn.as_str()), Some(modifier.canonical().as_str()));
        assert_eq!(meta.created_at, Some(ts(t)));
        assert_eq!(meta.modified_at, Some(ts(t)));

        let unknown = audit(AuditFields {
            created: t,
            modified: t,
            creator: None,
            modifier: None,
        });
        assert!(unknown.creator.is_none(), "an absent actor stays absent — the out-of-scope call sites rely on it");
        assert!(unknown.modifier.is_none());
    }

    /// The swap catcher. Testing `audit` alone cannot see a projector that passes its creator
    /// into the modifier slot, so each in-scope projector gets a DISTINCT pair.
    #[test]
    fn each_projector_puts_the_creator_and_modifier_in_their_own_fields() {
        let t = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let creator = principal(1);
        let modifier = principal(2);

        let org = Organization {
            id: OrganizationId::from_uuid(Uuid::from_u128(10)),
            slug: Slug::parse("acme").unwrap(),
            name: "Acme".to_string(),
            status: NodeStatus::Active,
            created_at: t,
            updated_at: t,
            created_by: Some(creator.clone()),
            modified_by: Some(modifier.clone()),
        };
        let wire = to_proto_org(&NodeView {
            node: org,
            effective_status: NodeStatus::Active,
        });
        let a = wire.audit.expect("audit is always present");
        assert_eq!(a.creator.unwrap().prn, creator.canonical());
        assert_eq!(a.modifier.unwrap().prn, modifier.canonical());

        let org_uuid = Uuid::from_u128(10);
        let team = Team {
            id: TeamId::from_parts(org_uuid, Uuid::from_u128(11)),
            slug: Slug::parse("eng").unwrap(),
            name: "Engineering".to_string(),
            status: NodeStatus::Active,
            created_at: t,
            updated_at: t,
            created_by: Some(creator.clone()),
            modified_by: Some(modifier.clone()),
        };
        let wire = to_proto_team(&NodeView {
            node: team,
            effective_status: NodeStatus::Active,
        });
        let a = wire.audit.expect("audit is always present");
        assert_eq!(a.creator.unwrap().prn, creator.canonical());
        assert_eq!(a.modifier.unwrap().prn, modifier.canonical());

        let team_id = TeamId::from_parts(org_uuid, Uuid::from_u128(11));
        let project = Project {
            id: ProjectId::from_parts(org_uuid, Uuid::from_u128(12)),
            team_id,
            slug: Slug::parse("core").unwrap(),
            name: "Core".to_string(),
            status: NodeStatus::Active,
            created_at: t,
            updated_at: t,
            created_by: Some(creator.clone()),
            modified_by: Some(modifier.clone()),
        };
        let wire = to_proto_project(&NodeView {
            node: project,
            effective_status: NodeStatus::Active,
        });
        let a = wire.audit.expect("audit is always present");
        assert_eq!(a.creator.unwrap().prn, creator.canonical());
        assert_eq!(a.modifier.unwrap().prn, modifier.canonical());
    }

    /// Memberships are immutable and store no `modified_by` — the single `created_by` fills
    /// both audit slots (mirrors `to_proto_membership`'s existing `created_at` passed twice).
    #[test]
    fn to_proto_membership_uses_created_by_for_both_creator_and_modifier() {
        let t = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let creator = principal(1);

        let record = MembershipRecord {
            id: Uuid::from_u128(20),
            principal_prn: "prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000001".to_string(),
            node_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000002".to_string(),
            created_at: t,
            created_by: Some(creator.clone()),
        };
        let wire = to_proto_membership(&record);
        let a = wire.audit.expect("audit is always present");
        assert_eq!(a.creator.unwrap().prn, creator.canonical());
        assert_eq!(a.modifier.unwrap().prn, creator.canonical());
    }

    #[test]
    fn forbidden_maps_to_permission_denied_with_structured_detail() {
        use tonic_types::StatusExt;

        let status = status_to_grpc(TenancyError::Forbidden);
        assert_eq!(status.code(), Code::PermissionDenied);
        // The wire change itself: the message is PURELY human-readable now. `Forbidden`'s Display
        // is static (SMA-444 task-16 brief), so no denying-policy detail reaches the wire either.
        assert_eq!(status.message(), "access denied");
        assert!(!status.message().starts_with("forbidden:"), "the in-band code prefix is gone (ADR-0019 decision 4)");

        let details = status.get_error_details();
        let info = details.error_info().expect("every IAM status carries ErrorInfo");
        assert_eq!(info.domain, *paigasus_proto::error::IAM_DOMAIN);
        assert_eq!(info.reason, "forbidden");
        assert_eq!(info.metadata.get("retryable").map(String::as_str), Some("false"));
    }

    #[test]
    fn not_found_maps_to_grpc_not_found() {
        let status = status_to_grpc(TenancyError::NotFound);
        assert_eq!(status.code(), Code::NotFound);
    }

    /// §4.3: outside a request scope the id keys are OMITTED, never filled with a nil UUID that
    /// would read as a real id in a support ticket.
    #[test]
    fn the_id_metadata_keys_are_absent_outside_a_request_scope() {
        use tonic_types::StatusExt;

        let status = status_to_grpc(TenancyError::NotFound);
        let details = status.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert!(!info.metadata.contains_key("correlation_id"));
        assert!(!info.metadata.contains_key("request_id"));
    }

    /// The positive half of the contract the test above only pins the negative of (review
    /// finding #1): INSIDE a request scope, both id keys are present and equal exactly the
    /// scope's own ids — not just "present", which `contains_key` alone couldn't distinguish
    /// from a scope leaking someone else's ids. `scope_for_test` (Task 2/3) enters the same
    /// task-local `error_metadata`'s `current_ids()` reads.
    #[tokio::test]
    async fn the_id_metadata_keys_match_the_request_scope_when_present() {
        use paigasus_observability::correlation::{RequestIds, scope_for_test};
        use tonic_types::StatusExt;

        let ids = RequestIds {
            request_id: Uuid::parse_str("0198f2c1-7777-7000-8000-000000000042").unwrap(),
            correlation_id: Uuid::parse_str("0198f2c1-8888-7000-8000-000000000042").unwrap(),
        };
        let status = scope_for_test(ids, async { status_to_grpc(TenancyError::NotFound) }).await;
        let details = status.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert_eq!(info.metadata.get("correlation_id"), Some(&ids.correlation_id.to_string()));
        assert_eq!(info.metadata.get("request_id"), Some(&ids.request_id.to_string()));
    }

    /// AC 4: an internal error's gRPC message is the static generic one, and nothing in the
    /// metadata carries backend text.
    #[test]
    fn internal_carries_a_generic_message_and_an_unknown_retryable() {
        use tonic_types::StatusExt;

        let status = status_to_grpc(TenancyError::Internal);
        assert_eq!(status.code(), Code::Internal);
        assert_eq!(status.message(), "internal server error");
        let details = status.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert_eq!(info.reason, "internal");
        assert_eq!(info.metadata.get("retryable").map(String::as_str), Some("unknown"));
    }

    /// SMA-586: the field name is also machine-readable on gRPC. `Display` alone is not enough —
    /// SMA-508 AC2 forbids branching on message text, so a field reachable only through the
    /// message is reachable only by humans. Uses the same open metadata map as `capability`.
    #[test]
    fn status_to_grpc_puts_the_field_name_in_error_info_metadata() {
        use tonic_types::StatusExt;

        let status = status_to_grpc(TenancyError::InvalidTimestamp("parked_to"));
        let details = status.get_error_details();
        let info = details.error_info().expect("every IAM status carries ErrorInfo");
        assert_eq!(info.metadata.get("field").map(String::as_str), Some("parked_to"));
        assert_eq!(info.reason, "invalid-timestamp");
        // The canonical keys are untouched by the new one.
        assert_eq!(info.metadata.get("retryable").map(String::as_str), Some("false"));
    }

    /// A variant with no field name adds no key at all — an absent key, never an empty string,
    /// so a consumer can distinguish "no field" from "a field named nothing".
    #[test]
    fn status_to_grpc_omits_the_field_key_when_there_is_no_field() {
        use tonic_types::StatusExt;

        let status = status_to_grpc(TenancyError::NotFound);
        let details = status.get_error_details();
        let info = details.error_info().expect("every IAM status carries ErrorInfo");
        assert!(!info.metadata.contains_key("field"), "metadata: {:?}", info.metadata);
    }

    /// AC 6 for the authn funnel: the authn codes, all registry-resolvable, messages unchanged.
    #[test]
    fn every_authn_status_carries_a_registered_reason_and_its_original_message() {
        use paigasus_iam_core::{ProofDefect, ProvisioningDefect, TokenDefect};
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        use tonic_types::StatusExt;

        let cases = [
            (AuthnError::InvalidToken(TokenDefect::Malformed), Code::Unauthenticated, "invalid-token", "invalid bearer token"),
            (AuthnError::InvalidToken(TokenDefect::SenderConstrained), Code::Unauthenticated, "invalid-token", "invalid bearer token"),
            (AuthnError::IdentityNotProvisioned, Code::PermissionDenied, "identity-not-provisioned", "identity not provisioned"),
            (
                AuthnError::ProvisioningFailed(ProvisioningDefect::MissingEmail),
                Code::PermissionDenied,
                "provisioning-failed",
                "provisioning failed",
            ),
            (AuthnError::PrincipalInactive, Code::PermissionDenied, "principal-inactive", "principal inactive"),
            (AuthnError::Unavailable, Code::Unavailable, "authn-unavailable", "authentication backend unavailable"),
            (AuthnError::InvalidDpopProof(ProofDefect::Htu), Code::Unauthenticated, "invalid-dpop-proof", "invalid DPoP proof"),
            (
                AuthnError::DpopQuotaExceeded { retry_after_secs: 7 },
                Code::ResourceExhausted,
                "dpop-quota-exceeded",
                "too many DPoP proofs",
            ),
            (AuthnError::InvalidToken(TokenDefect::NotKeyBound), Code::Unauthenticated, "invalid-token", "invalid bearer token"),
            (AuthnError::Backend("secret db detail".into()), Code::Internal, "internal", "internal error"),
        ];
        for (err, code, reason, message) in cases {
            let status = authn_status(&err);
            assert_eq!(status.code(), code, "{reason}");
            assert_eq!(status.message(), message, "authn messages are static and unchanged (D12)");
            assert!(ErrorReason::from_wire_reason(reason).is_some(), "{reason} must be in the registry");
            let details = status.get_error_details();
            let info = details.error_info().expect("ErrorInfo");
            assert_eq!(info.reason, reason);
            assert!(!format!("{:?}", info.metadata).contains("secret db detail"), "metadata must never carry backend text");
        }
    }

    /// SMA-1120: the lock timeout is retryable, and only it carries `RetryInfo` among the tenancy errors.
    #[test]
    fn a_platform_access_lock_timeout_is_unavailable_with_retry_info() {
        use strum::IntoEnumIterator;
        let status = status_to_grpc(TenancyError::PlatformAccessBusy);
        assert_eq!(status.code(), Code::Unavailable);
        let details = status.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert_eq!(info.reason, "store-unavailable");
        assert_eq!(info.metadata["retryable"], "true");
        assert_eq!(details.retry_info().expect("RetryInfo").retry_delay, Some(std::time::Duration::from_secs(5)));

        for err in TenancyError::iter().filter(|e| *e != TenancyError::PlatformAccessBusy) {
            assert!(status_to_grpc(err.clone()).get_error_details().retry_info().is_none(), "{err:?}");
        }
    }

    /// SMA-700 D10: the quota refusal carries `google.rpc.RetryInfo`, so the gateway can send
    /// `Retry-After`. It is retryable, and no other authn status carries RetryInfo.
    #[test]
    fn the_dpop_quota_refusal_carries_retry_info_and_is_retryable() {
        use tonic_types::StatusExt;

        let status = authn_status(&AuthnError::DpopQuotaExceeded { retry_after_secs: 7 });
        let details = status.get_error_details();
        let retry = details.retry_info().expect("RetryInfo");
        assert_eq!(retry.retry_delay, Some(std::time::Duration::from_secs(7)));
        assert_eq!(details.error_info().expect("ErrorInfo").metadata.get("retryable").map(String::as_str), Some("true"));

        // A zero is never sent: a client would retry at once.
        let zero = authn_status(&AuthnError::DpopQuotaExceeded { retry_after_secs: 0 });
        assert_eq!(zero.get_error_details().retry_info().expect("RetryInfo").retry_delay, Some(std::time::Duration::from_secs(1)));

        let proof = authn_status(&AuthnError::InvalidDpopProof(paigasus_iam_core::ProofDefect::Replayed));
        assert!(proof.get_error_details().retry_info().is_none());
        assert_eq!(proof.get_error_details().error_info().expect("ErrorInfo").metadata.get("retryable").map(String::as_str), Some("false"));
    }

    /// AC 6 for the six sites that build a bare `Status` — the gap SMA-498's HTTP-only sweep
    /// missed. Both capability gates are here because they are exactly what an SDK branches on.
    #[test]
    fn the_bare_status_sites_carry_registered_reasons() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        use tonic_types::StatusExt;

        let missing = missing_auth_context();
        assert_eq!(missing.code(), Code::Unauthenticated);
        let details = missing.get_error_details();
        let missing_info = details.error_info().expect("ErrorInfo");
        assert_eq!(missing_info.reason, "missing-auth-context");
        // Review finding #4: `No`, not `Unknown` — the cause is known (the layer never attached
        // a context) and retrying the identical request cannot resolve it.
        assert_eq!(missing_info.metadata.get("retryable").map(String::as_str), Some("false"));
        assert!(ErrorReason::from_wire_reason("missing-auth-context").is_some());

        let disabled = capability_disabled("iam.apikeys");
        assert_eq!(disabled.code(), Code::Unimplemented);
        let details = disabled.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert_eq!(info.reason, "capability-disabled");
        assert_eq!(info.metadata.get("capability").map(String::as_str), Some("iam.apikeys"));
        assert!(ErrorReason::from_wire_reason("capability-disabled").is_some());
    }

    /// Review finding #9: `extra` is inserted BEFORE the canonical `retryable`/`correlation_id`/
    /// `request_id` keys, so a caller that (accidentally or otherwise) passes one of those names
    /// in `extra` can never silently overwrite the authoritative value.
    #[test]
    fn extra_metadata_can_never_override_the_canonical_retryable_key() {
        use tonic_types::StatusExt;

        let status = iam_status(Code::Internal, "internal", "internal error", Retryable::Unknown, &[("retryable", "true")]);
        let details = status.get_error_details();
        let info = details.error_info().expect("ErrorInfo");
        assert_eq!(
            info.metadata.get("retryable").map(String::as_str),
            Some("unknown"),
            "the canonical retryable value must win over a same-named extra entry"
        );
    }

    /// SMA-446: `to_introspect_api_key_response` surfaces the credential's `scope_prn` on the
    /// wire (D11 — the gateway authorizes `InvokeModel` against it). Deterministic, no PG/Redis:
    /// builds a `PrincipalContext` carrying a known scope and asserts the mapper echoes it —
    /// with `dto.rs`'s twin test, this guarantees the gRPC/HTTP wire shapes agree.
    #[test]
    fn introspect_api_key_response_carries_scope_prn() {
        use paigasus_iam_core::{ApiKeyId, AuthnPrincipal, PrincipalId, PrincipalKind, PrincipalStatus};

        let scope_prn = "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000042".to_string();
        let principal_id = PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(42)).unwrap());
        let ctx = PrincipalContext {
            principal: AuthnPrincipal {
                principal_id,
                kind: PrincipalKind::ServiceAccount,
                status: PrincipalStatus::Active,
                credential: Credential::ApiKey {
                    key_id: ApiKeyId::from_uuid(Uuid::from_u128(7)),
                    expires_at: None,
                    scope_prn: scope_prn.clone(),
                    key_prefix: "pgs_sk_0190a1b2".to_string(),
                    principal_name: "ci-runner".to_string(),
                },
            },
            memberships: Vec::new(),
            role_grants: Vec::new(),
        };

        let resp = to_introspect_api_key_response(&ctx);
        assert_eq!((resp.principal_name.as_str(), resp.key_prefix.as_str()), ("ci-runner", "pgs_sk_0190a1b2"));
        assert_eq!(resp.scope_prn, scope_prn, "the gRPC introspect response must carry the key's scope_prn (SMA-446, D11)");
    }

    /// AC2: every code `TenancyError::code()` can return is declared in the canonical registry
    /// (`contracts/proto/paigasus/common/v1/error.proto`, SMA-498).
    ///
    /// Coverage is checked by enumerating every `TenancyError` variant via `strum::EnumIter`
    /// (`#[cfg_attr(test, derive(strum::EnumIter))]` on the enum) rather than a hand-maintained
    /// list: `TenancyError::iter()` yields one instance per variant straight from the type
    /// itself, so a new variant is included automatically — there is no second list that can be
    /// left un-extended. Assertions run through `code()` rather than string literals, so an
    /// unregistered rename fails too.
    #[test]
    fn every_tenancy_code_is_declared_in_the_canonical_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        use strum::IntoEnumIterator;

        for err in TenancyError::iter() {
            let code = err.code();
            assert!(
                ErrorReason::from_wire_reason(code).is_some(),
                "TenancyError::{err:?} emits {code:?}, which is not declared in common/v1/error.proto"
            );
        }
    }

    /// SMA-774: the three new classes reach gRPC with their codes, and only the busy compiler is
    /// retryable.
    #[test]
    fn the_tool_policy_errors_map_to_their_grpc_codes() {
        for (err, code, retryable) in [
            (TenancyError::ToolCatalogConflict, Code::AlreadyExists, "false"),
            (TenancyError::ToolPolicyVersionConflict, Code::Aborted, "false"),
            (TenancyError::ModelCredentialChanged, Code::Aborted, "false"),
            (TenancyError::ToolPolicyRecompilePending, Code::FailedPrecondition, "false"),
            (TenancyError::ToolPolicyHeldNotAcceptable, Code::FailedPrecondition, "false"),
            (TenancyError::ToolPolicyCompilerUnavailable, Code::Unavailable, "unknown"),
            (TenancyError::ToolPolicyCompilerBusy, Code::ResourceExhausted, "true"),
            (TenancyError::ToolPolicyVersionNotFound, Code::NotFound, "false"),
            (TenancyError::ToolPolicyModeTransitionInvalid, Code::FailedPrecondition, "false"),
        ] {
            let wire = err.code();
            let status = status_to_grpc(err);
            assert_eq!(status.code(), code, "{wire}");
            let info = status.get_error_details().error_info().cloned().expect("every IAM status carries ErrorInfo");
            assert_eq!(info.reason, wire);
            assert_eq!(info.metadata.get("retryable").map(String::as_str), Some(retryable), "{wire}");
        }
    }

    /// SMA-712: the five identity-link reasons reach gRPC with the code of their class, and the
    /// three validation reasons carry their field in `ErrorInfo.metadata["field"]`.
    #[test]
    fn the_identity_link_reasons_map_to_their_grpc_codes() {
        for (err, code, field) in [
            (TenancyError::InvalidReason, Code::InvalidArgument, Some("reason")),
            (TenancyError::UnknownIssuer, Code::InvalidArgument, Some("issuer")),
            (TenancyError::InvalidSubject, Code::InvalidArgument, Some("subject")),
            (TenancyError::CannotUnlinkOwnIdentity, Code::FailedPrecondition, None),
            (TenancyError::ExternalIdentityConflict, Code::AlreadyExists, None),
        ] {
            let wire = err.code();
            let status = status_to_grpc(err);
            assert_eq!(status.code(), code, "{wire}");
            let info = status.get_error_details().error_info().cloned().expect("every IAM status carries ErrorInfo");
            assert_eq!(info.reason, wire);
            assert_eq!(info.metadata.get("field").map(String::as_str), field, "{wire}");
        }
    }

    #[test]
    fn parse_opt_ts_treats_an_absent_timestamp_as_unfiltered() {
        assert_eq!(parse_opt_ts(None, "parked_from").unwrap(), None);
    }

    #[test]
    fn parse_opt_ts_returns_the_exact_instant_for_a_valid_timestamp() {
        let expected = DateTime::parse_from_rfc3339("2026-08-01T00:00:00Z").unwrap().with_timezone(&Utc);
        let got = parse_opt_ts(
            Some(prost_types::Timestamp {
                seconds: expected.timestamp(),
                nanos: 0,
            }),
            "parked_from",
        )
        .unwrap();
        assert_eq!(got, Some(expected));
    }

    /// The whole reason this helper exists. `from_ts` alone returns `None` here, and `None` means
    /// UNFILTERED — so an `and_then(from_ts)` call site would silently drop the caller's time
    /// bound and widen a bulk replay to every parked row. A present field must never be
    /// reinterpreted as an absent one.
    #[test]
    fn parse_opt_ts_rejects_a_present_but_unrepresentable_timestamp_instead_of_unfiltering() {
        for (label, t) in [
            ("negative nanos", prost_types::Timestamp { seconds: 0, nanos: -1 }),
            ("out-of-range seconds", prost_types::Timestamp { seconds: i64::MAX, nanos: 0 }),
        ] {
            let err = parse_opt_ts(Some(t), "parked_from").expect_err(label);
            assert!(matches!(err, TenancyError::InvalidTimestamp(_)), "{label} must be a client error, not None");
        }
        // Sanity: the underlying primitive really does collapse these to None, which is what makes
        // this helper load-bearing rather than decorative.
        assert_eq!(from_ts(prost_types::Timestamp { seconds: 0, nanos: -1 }), None);
    }

    /// The inverse of the pre-SMA-586 behaviour this replaces. `parse_opt_ts` took a field name
    /// and then threw it away, because `InvalidPrn`'s Display is static — pinned by the test that
    /// used to live here. `InvalidTimestamp` interpolates it, so the caller learns WHICH bound
    /// failed, and `status_to_grpc` also puts it in `ErrorInfo.metadata["field"]`.
    #[test]
    fn parse_opt_ts_surfaces_the_field_name_in_its_display() {
        let err = parse_opt_ts(Some(prost_types::Timestamp { seconds: 0, nanos: -1 }), "parked_to").unwrap_err();
        assert_eq!(err, TenancyError::InvalidTimestamp("parked_to"));
        assert!(err.to_string().contains("parked_to"), "got {err}");
        assert_eq!(err.code(), "invalid-timestamp");
    }

    /// The HTTP/gRPC drift guard for the dead-letter surface (design D9.1), paired with
    /// `http::dto`'s own projection. Both transports project the SAME domain value, so feeding one
    /// `DeadLetterEntry` through both and comparing field-for-field is the only cheap, deterministic
    /// way to catch one of them drifting. Deliberately exercises the `None` half of every optional
    /// field, since the empty-string / absent-timestamp sentinel mapping is where the two shapes
    /// differ in TYPE and so is where they are most likely to diverge in MEANING.
    #[test]
    fn dead_letter_entry_projects_identically_for_http_and_grpc() {
        use crate::adapters::http::dto::DeadLetterEntryDto;

        let occurred = DateTime::parse_from_rfc3339("2026-08-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let parked = DateTime::parse_from_rfc3339("2026-08-01T11:00:00Z").unwrap().with_timezone(&Utc);
        let domain = paigasus_iam_core::DeadLetterEntry {
            id: Uuid::from_u128(7),
            occurred_at: occurred,
            event_type: "iam.principal.created".to_string(),
            schema_version: 3,
            aggregate_prn: "prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000042".to_string(),
            actor_prn: None,
            payload: r#"{"principal_id":"x"}"#.to_string(),
            correlation_id: None,
            attempts: 5,
            parked_at: Some(parked),
            last_error: None,
        };

        let http = DeadLetterEntryDto::from(domain.clone());
        let grpc = to_proto_dead_letter_entry(&domain);

        assert_eq!(grpc.id, http.id.to_string());
        assert_eq!(grpc.occurred_at, Some(ts(http.occurred_at)));
        assert_eq!(grpc.event_type, http.event_type);
        assert_eq!(grpc.schema_version, http.schema_version);
        assert_eq!(grpc.aggregate_prn, http.aggregate_prn);
        assert_eq!(grpc.attempts, http.attempts);
        assert_eq!(grpc.parked_at, http.parked_at.map(ts));
        // The sentinel half: HTTP keeps `None`, the wire uses "".
        assert_eq!(http.actor_prn, None);
        assert_eq!(grpc.actor_prn, "");
        assert_eq!(http.correlation_id, None);
        assert_eq!(grpc.correlation_id, "");
        assert_eq!(http.last_error, None);
        assert_eq!(grpc.last_error, "");
        assert_eq!(grpc.payload, http.payload);
    }

    /// The `Some` half, asserted separately so a projection that hardcoded the empty-string
    /// sentinel — passing the test above — still fails here.
    #[test]
    fn dead_letter_entry_forwards_present_optional_fields_verbatim() {
        let occurred = DateTime::parse_from_rfc3339("2026-08-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let correlation = Uuid::from_u128(99);
        let domain = paigasus_iam_core::DeadLetterEntry {
            id: Uuid::from_u128(7),
            occurred_at: occurred,
            event_type: "iam.principal.created".to_string(),
            schema_version: 3,
            aggregate_prn: "prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000042".to_string(),
            actor_prn: Some("prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000001".to_string()),
            payload: "{}".to_string(),
            correlation_id: Some(correlation),
            attempts: 1,
            parked_at: None,
            last_error: Some("connection refused".to_string()),
        };

        let grpc = to_proto_dead_letter_entry(&domain);
        assert_eq!(grpc.actor_prn, domain.actor_prn.clone().unwrap());
        assert_eq!(grpc.correlation_id, correlation.to_string());
        assert_eq!(grpc.last_error, "connection refused");
        assert_eq!(grpc.parked_at, None, "an unparked row must carry an ABSENT timestamp, not epoch");
    }

    /// Every variant constructed directly — no `AppState`, database, or request needed. That is the
    /// whole point of this being a free function over an owned `RetireOutcome` (design D8): an
    /// earlier revision of the HTTP twin changed `Retired`'s status code and the entire crate's
    /// suite stayed green, because nothing exercised the mapping against a real outcome value.
    #[test]
    fn retire_response_maps_each_outcome_to_its_own_variant() {
        use paigasus_iam_core::GrantRef;
        use paigasus_iam_core::authz::model::PolicyKind;
        use paigasus_proto::paigasus::iam::v1::retire_system_policy_response::Outcome;

        let retired = to_proto_retire_response(RetireOutcome::Retired {
            policy_id: "legacy_auditor".to_string(),
            kind: PolicyKind::Template,
            role_deleted: true,
        });
        match retired.outcome.expect("outcome must be set") {
            Outcome::Retired(r) => {
                assert_eq!(r.policy_id, "legacy_auditor");
                assert_eq!(r.kind, "template");
                assert!(r.role_deleted);
            }
            other => panic!("expected Retired, got {other:?}"),
        }

        let blocked = to_proto_retire_response(RetireOutcome::Blocked {
            role_key: "legacy_auditor".to_string(),
            grants: vec![GrantRef {
                id: "0192f1c0-0000-7000-8000-000000000001".to_string(),
                principal_prn: "prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000002".to_string(),
                scope_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000003".to_string(),
            }],
            total: 42,
            truncated: true,
        });
        match blocked.outcome.expect("outcome must be set") {
            Outcome::Blocked(b) => {
                assert_eq!(b.role_key, "legacy_auditor");
                assert_eq!(b.total_surviving, 42, "the TRUE total, not the truncated page length");
                assert!(b.truncated);
                assert_eq!(b.grants.len(), 1);
                assert_eq!(b.grants[0].id, "0192f1c0-0000-7000-8000-000000000001");
                assert_eq!(b.grants[0].principal_prn, "prn:pgs:iam:::principal/0192f1c0-0000-7000-8000-000000000002");
                assert_eq!(b.grants[0].scope_prn, "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000003");
            }
            other => panic!("expected Blocked, got {other:?}"),
        }

        let needs = to_proto_retire_response(RetireOutcome::NeedsAcknowledgement {
            policy_id: "legacy_forbid".to_string(),
            kind: PolicyKind::Static,
            source: "permit(principal, action, resource);".to_string(),
            description: "an orphaned starter policy".to_string(),
        });
        match needs.outcome.expect("outcome must be set") {
            Outcome::NeedsAcknowledgement(n) => {
                assert_eq!(n.policy_id, "legacy_forbid");
                assert_eq!(n.kind, "static");
                assert_eq!(n.source, "permit(principal, action, resource);");
                assert_eq!(n.description, "an orphaned starter policy");
            }
            other => panic!("expected NeedsAcknowledgement, got {other:?}"),
        }
    }

    /// AC-3: HTTP and gRPC agree on the reason for the same logical failure.
    ///
    /// Both transports derive `reason` from the SAME function (`TenancyError::code()`), so for a
    /// GIVEN variant they cannot disagree. Parity can only break where the two sides CONSTRUCT
    /// DIFFERENT VARIANTS — so this drives each transport's request-conversion entry point
    /// (`to_filter`) rather than comparing two calls to `code()`, which would be tautological.
    /// Driving `to_filter` also proves each helper is still WIRED IN, which is the failure SMA-583
    /// actually hit: a helper that exists and is correct but no longer reached.
    ///
    /// One row calls a helper directly, because that surface has no filter-shaped entry point:
    /// `membership_filter` on both transports. The dead-letter id row used to live here too, as
    /// a hardcoded `TenancyError::InvalidUuid("dead_letter_id")` on the HTTP side — but that
    /// construction never touches HTTP code at all, so it was tautologically equal to the
    /// expected reason (`InvalidUuid(_)::code()` is unconditionally `"invalid-uuid"`) and proved
    /// nothing about HTTP (SMA-586 fix round 1, Finding 1). It now lives in
    /// [`http_dead_letter_id_agrees_with_grpc_on_invalid_uuid`] below, which drives the real
    /// `UuidPath<DeadLetterId>` extractor through an actual request/response round trip instead.
    #[test]
    fn http_and_grpc_agree_on_the_reason_for_the_same_failure() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        use crate::adapters::grpc::{audit as gaudit, dead_letters as gdl, tenancy as gtenancy};
        use crate::adapters::http::dto::{AuditQuery, DeadLetterQuery};
        use crate::adapters::http::{audit as haudit, dead_letters as hdl, memberships as hmem};
        use paigasus_proto::paigasus::iam::v1::{ListAuditEntriesRequest, ListDeadLettersRequest, list_memberships_request};

        // A `nanos` of -1 is unrepresentable in chrono, which is how a gRPC timestamp fails — it
        // cannot fail to PARSE (it is already a struct), only to CONVERT.
        let bad_ts = prost_types::Timestamp { seconds: 0, nanos: -1 };

        fn audit_req() -> ListAuditEntriesRequest {
            ListAuditEntriesRequest {
                actor_prn: String::new(),
                resource_prn: String::new(),
                action: String::new(),
                outcome: String::new(),
                from: None,
                to: None,
                cursor: String::new(),
                limit: 0,
            }
        }
        fn audit_query() -> AuditQuery {
            AuditQuery {
                actor: None,
                resource: None,
                action: None,
                outcome: None,
                from: None,
                to: None,
                cursor: None,
                limit: None,
            }
        }
        fn dl_req() -> ListDeadLettersRequest {
            ListDeadLettersRequest {
                event_type: String::new(),
                parked_from: None,
                parked_to: None,
                cursor: String::new(),
                limit: 0,
                ..Default::default()
            }
        }
        fn dl_query() -> DeadLetterQuery {
            DeadLetterQuery {
                event_type: None,
                parked_from: None,
                parked_to: None,
                cursor: None,
                limit: None,
            }
        }

        let cases: Vec<(&str, TenancyError, TenancyError, ErrorReason)> = vec![
            (
                "audit from-bound",
                haudit::to_filter(AuditQuery {
                    from: Some("not-a-timestamp".into()),
                    ..audit_query()
                })
                .unwrap_err(),
                gaudit::to_filter(ListAuditEntriesRequest { from: Some(bad_ts), ..audit_req() }).unwrap_err(),
                ErrorReason::InvalidTimestamp,
            ),
            (
                "audit cursor",
                haudit::to_filter(AuditQuery {
                    cursor: Some("not-a-uuid".into()),
                    ..audit_query()
                })
                .unwrap_err(),
                gaudit::to_filter(ListAuditEntriesRequest {
                    cursor: "not-a-uuid".into(),
                    ..audit_req()
                })
                .unwrap_err(),
                ErrorReason::InvalidCursor,
            ),
            (
                "audit outcome",
                haudit::to_filter(AuditQuery {
                    outcome: Some("not-a-real-outcome".into()),
                    ..audit_query()
                })
                .unwrap_err(),
                gaudit::to_filter(ListAuditEntriesRequest {
                    outcome: "not-a-real-outcome".into(),
                    ..audit_req()
                })
                .unwrap_err(),
                ErrorReason::InvalidAuditOutcome,
            ),
            (
                "dead-letter parked_from bound",
                hdl::to_filter(DeadLetterQuery {
                    parked_from: Some("not-a-timestamp".into()),
                    ..dl_query()
                })
                .unwrap_err(),
                gdl::to_filter(ListDeadLettersRequest {
                    parked_from: Some(bad_ts),
                    ..dl_req()
                })
                .unwrap_err(),
                ErrorReason::InvalidTimestamp,
            ),
            (
                "dead-letter cursor",
                hdl::to_filter(DeadLetterQuery {
                    cursor: Some("not-a-uuid".into()),
                    ..dl_query()
                })
                .unwrap_err(),
                gdl::to_filter(ListDeadLettersRequest {
                    cursor: "not-a-uuid".into(),
                    ..dl_req()
                })
                .unwrap_err(),
                ErrorReason::InvalidCursor,
            ),
            (
                "membership filter, neither set",
                hmem::membership_filter(None, None).unwrap_err(),
                gtenancy::membership_filter(None).unwrap_err(),
                ErrorReason::MissingRequiredField,
            ),
            // Present-but-EMPTY, which the `neither set` row above cannot see: it drives
            // `(None, None)` / `None`, i.e. the ABSENT case, and both transports normalise
            // empty to absent only if they were written to. gRPC's oneof arm is explicitly
            // present here (`Some(PrincipalPrn(""))`), which is a state HTTP's `Option<String>`
            // expresses as `Some("")` — before SMA-586's fix round 2 the gRPC side let it
            // through to `application::memberships` and came back `invalid-prn` while HTTP said
            // `missing-required-field` (SMA-586 fix round 2, Fix 2).
            (
                "membership filter, present but empty",
                hmem::membership_filter(Some(String::new()), None).unwrap_err(),
                gtenancy::membership_filter(Some(list_memberships_request::Filter::PrincipalPrn(String::new()))).unwrap_err(),
                ErrorReason::MissingRequiredField,
            ),
            // The same, whitespace-only and on the OTHER arm — the trim is what makes `?node=%20`
            // and a whitespace-only `node_prn` agree too.
            (
                "membership filter, whitespace-only node",
                hmem::membership_filter(None, Some("   ".into())).unwrap_err(),
                gtenancy::membership_filter(Some(list_memberships_request::Filter::NodePrn("   ".into()))).unwrap_err(),
                ErrorReason::MissingRequiredField,
            ),
        ];

        for (label, http_err, grpc_err, expected) in cases {
            let wire = expected.as_wire_reason().expect("not the Unspecified sentinel");
            assert_eq!(http_err.code(), wire, "{label}: HTTP reason");
            assert_eq!(grpc_err.code(), wire, "{label}: gRPC reason");
        }
    }

    /// The dead-letter-id row of the agreement table above, lifted out into its own test because
    /// it needs an async request/response round trip rather than a plain function call (SMA-586
    /// fix round 1, Finding 1).
    ///
    /// The HTTP side used to be a hardcoded `TenancyError::InvalidUuid("dead_letter_id")`
    /// constructed inline in the test — never touching HTTP code, so it was tautologically equal
    /// to the expected reason (`InvalidUuid(_)::code()` is unconditionally `"invalid-uuid"`).
    /// This drives the REAL `UuidPath<DeadLetterId>` extractor `http::dead_letters`'s own
    /// `replay_one`/`discard_one` routes use, through an actual `Router`/`oneshot` round trip —
    /// the identical pattern `http::path`'s own tests use to prove the same extractor for
    /// `UuidPath<MembershipId>`. No `AppState` is needed: extractor rejection happens before the
    /// handler (and therefore before any state access), so a stateless one-route router reaches
    /// the same rejection a real state-carrying route would produce.
    #[tokio::test]
    async fn http_dead_letter_id_agrees_with_grpc_on_invalid_uuid() {
        use axum::Router;
        use axum::body::to_bytes;
        use axum::http::StatusCode;
        use axum::routing::get;
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        use tower::ServiceExt;

        use crate::adapters::grpc::dead_letters as gdl;
        use crate::adapters::http::path::{DeadLetterId, UuidPath};

        async fn ok(_path: UuidPath<DeadLetterId>) -> StatusCode {
            StatusCode::OK
        }

        let wire = ErrorReason::InvalidUuid.as_wire_reason().expect("not the Unspecified sentinel");

        let app = Router::new().route("/x/{id}", get(ok));
        let resp = app.oneshot(axum::http::Request::builder().uri("/x/not-a-uuid").body(axum::body::Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"]["code"], wire, "HTTP reason");

        assert_eq!(gdl::parse_id("not-a-uuid").unwrap_err().code(), wire, "gRPC reason");
    }

    /// The counterpart to the agreement table: the transport divergences this branch ACCEPTS.
    /// Rows 1-2 are each pinned as an assertion right here, so a change to either breaks this
    /// test rather than slipping through as an omission — the failure mode the SMA-586 spec
    /// review caught in its own first draft. Rows 3-4 are recorded below only as comments, not
    /// assertions in this test: row 3's HTTP half (`unsupported-content-type`) is pinned in
    /// `http/json.rs`'s own unit tests; row 4's HTTP half (`invalid-request-schema`) is pinned
    /// incidentally inside row 1's block below — the same `not-a-timestamp` body that exercises
    /// row 1 also happens to trigger row 4's code — and independently again in `http/json.rs`'s
    /// unit tests.
    ///
    /// The name says "recorded", not "exactly these four", because nothing here enumerates the
    /// transports' failure modes: this test asserts that the recorded divergences still hold,
    /// and CANNOT observe a new one appearing (SMA-586 fix round 2, Fix 7).
    ///
    /// Divergence 1 used to assert only its gRPC half, because the HTTP route ran through axum's
    /// plain `Json` and the failure never reached the IAM error envelope (SMA-586 fix round 1,
    /// Finding 2). SMA-587 swapped that route onto `EnvelopeJson`, so both halves are asserted
    /// below now — see the comment on that assertion for why the two codes legitimately differ.
    /// Divergences 3 and 4 are new in SMA-587: the two codes it added are HTTP-only
    /// structurally, the same way divergence 2 is.
    /// Divergences 5 and 6 are new in SMA-588 (`invalid-query-parameter`, `invalid-path-segment`).
    /// They are recorded here but asserted ELSEWHERE, in
    /// `the_http_only_extractor_reasons_are_never_constructed_on_the_grpc_surface` — because unlike
    /// every divergence above them, theirs is a property of this crate's own discipline rather than
    /// of the transport, so it needs a guard rather than a note.
    #[tokio::test]
    async fn the_recorded_transport_divergences_still_hold() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;

        // 1. `IssueApiKey.expires_at` diverges on WHY it fails, not just which transport asserts
        //    it — both halves are asserted below, and the divergence is the codes themselves.
        //
        //    gRPC half: `prost_types::Timestamp` fails to CONVERT — it's already a struct, so it
        //    cannot fail to *parse* — and gRPC classifies that itself via `parse_opt_ts`.
        let wire = |r: ErrorReason| r.as_wire_reason().expect("not the Unspecified sentinel");
        assert_eq!(
            parse_opt_ts(Some(prost_types::Timestamp { seconds: 0, nanos: -1 }), "expires_at").unwrap_err().code(),
            wire(ErrorReason::InvalidTimestamp),
        );

        //    HTTP half: `expires_at` is typed `Option<DateTime<Utc>>` (`http/dto.rs`), so a
        //    syntactically valid JSON string that isn't an RFC3339 timestamp fails inside serde
        //    DURING deserialization, before `IssueApiKeyBody` even exists as a value — a
        //    `JsonDataError`, which `http::json::envelope_rejection` maps to 422
        //    `invalid-request-schema`. This is no longer the impossible-to-assert case the SMA-586
        //    comment here used to describe: `issue`'s route (`http/api_keys.rs`) now takes
        //    `EnvelopeJson<IssueApiKeyBody>` (SMA-587), so the real extractor is drivable
        //    end-to-end exactly like the `EnvelopeJson` tests in `http/json.rs` do.
        //
        //    The two codes are NOT an inconsistency: they are different failures at different
        //    layers, on either side of the same string. gRPC's `Timestamp` is already a decoded
        //    struct — it fails to *convert* into a domain value. HTTP's `expires_at` is still a
        //    JSON string at the point of failure — it fails to *deserialize* into that struct in
        //    the first place.
        {
            use axum::extract::FromRequest;
            use axum::http::StatusCode;

            use crate::adapters::http::dto::IssueApiKeyBody;
            use crate::adapters::http::json::EnvelopeJson;

            let req = axum::extract::Request::builder()
                .method("POST")
                .uri("/")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"expires_at":"not-a-timestamp"}"#))
                .unwrap();
            let rejection = <EnvelopeJson<IssueApiKeyBody> as FromRequest<()>>::from_request(req, &())
                .await
                .expect_err("a body that fails to deserialize must be rejected");
            assert_eq!(rejection.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let bytes = axum::body::to_bytes(rejection.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"], serde_json::json!(wire(ErrorReason::InvalidRequestSchema)));
        }

        // 2. `mutually-exclusive-fields` is HTTP-only and STRUCTURALLY so: the gRPC surface models
        //    the same choice as a proto3 `oneof`, which cannot carry two values. Its only failure
        //    is "neither set", asserted as `missing-required-field` in the table above.
        use crate::adapters::http::memberships::membership_filter;
        assert_eq!(membership_filter(Some("a".into()), Some("b".into())).unwrap_err().code(), wire(ErrorReason::MutuallyExclusiveFields));
        // There is no gRPC expression of "both set" to compare against — that is the point.

        // 3. `unsupported-content-type` is HTTP-only and STRUCTURALLY so: tonic negotiates
        //    `application/grpc` (or `+proto`/`+json`) at the transport layer itself, before a
        //    request ever reaches a service method — a gRPC client has no way to present a wrong
        //    content type for a unary call to fail on. There is no gRPC expression of this case
        //    to compare against, the same shape as divergence 2.
        //
        // 4. `invalid-request-schema` is HTTP-only and STRUCTURALLY so: proto3 wire decoding has
        //    no "syntactically valid but schema-invalid" state to land in — unknown fields are
        //    skipped by design (proto3's forward-compatibility rule) and a field's wire type is
        //    checked at decode time, not layered on top of an already-succeeded parse the way
        //    `serde_json::from_slice` then `Deserialize::deserialize` are. There is nothing for a
        //    gRPC counterpart to assert here either.
    }

    /// SMA-588 divergences 5 and 6: `invalid-query-parameter` and `invalid-path-segment` are
    /// HTTP-only, and unlike 905/906 that is NOT enforced by the transport — both are
    /// `TenancyError` variants, which `status_to_grpc` maps unconditionally. This scan is what
    /// holds the property the registry comments assert.
    ///
    /// Three limits, stated. First, a source scan is defeated by an alias or a re-export, exactly
    /// as `ci/error-registry/check.py` documents for its own. Second, this scan SKIPS
    /// `convert.rs` itself, because its own test module names both variant strings and would
    /// otherwise trip the guard on itself — so a construction added inside `convert.rs` escapes
    /// this check entirely. `convert.rs` is a mapping layer that constructs no `TenancyError` of
    /// its own, so the realistic case — a gRPC handler reaching for a convenient existing
    /// variant — is still covered, but the hole is real and this is where it is recorded. Third,
    /// the scan matches on a bare SUBSTRING of the file's text, not on a construction site, so it
    /// can also FALSE-POSITIVE on a mere textual mention of either variant name — a doc comment
    /// or a string literal in another `adapters/grpc/*.rs` file trips it exactly like a real
    /// construction would. That failure direction is a noisy red, never a silent pass.
    #[test]
    fn the_http_only_extractor_reasons_are_never_constructed_on_the_grpc_surface() {
        let grpc_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/adapters/grpc");
        let mut offenders = Vec::new();
        let mut scanned = 0usize;

        for entry in std::fs::read_dir(&grpc_dir).expect("the grpc adapter directory must exist") {
            let path = entry.expect("readable dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("readable source file");
            scanned += 1;
            // This file's own test module names both variants; skip it, or the guard reds on itself.
            if path.file_name().and_then(|n| n.to_str()) == Some("convert.rs") {
                continue;
            }
            for needle in ["InvalidQueryParameter", "InvalidPathSegment"] {
                if text.contains(needle) {
                    offenders.push(format!("{}: {needle}", path.display()));
                }
            }
        }

        // A LIVENESS floor, not a completeness claim: proof the scan is still reading a real
        // directory (currently 9 files), not that every file was checked — `convert.rs` above is
        // deliberately skipped and still counts toward `scanned`.
        assert!(scanned >= 6, "scanned {scanned} file(s) — the grpc adapter tree moved and this guard is scanning nothing");
        assert!(
            offenders.is_empty(),
            "these reasons are declared HTTP-only in error.proto but are constructed on the gRPC surface: {offenders:?}"
        );
    }

    /// `PrincipalContext` fixture for an API-key-authenticated caller — mirrors
    /// `introspect_api_key_response_carries_scope_prn`'s construction. `expires_at` is a
    /// parameter because `Credential::ApiKey.expires_at` is an `Option`: a key may have been
    /// minted with no expiry, and `to_who_am_i_response_omits_an_absent_expiry` exercises that.
    fn api_key_context(expires_at: Option<DateTime<Utc>>) -> PrincipalContext {
        use paigasus_iam_core::{ApiKeyId, AuthnPrincipal, PrincipalKind, PrincipalStatus};

        PrincipalContext {
            principal: AuthnPrincipal {
                principal_id: principal(50),
                kind: PrincipalKind::ServiceAccount,
                status: PrincipalStatus::Active,
                credential: Credential::ApiKey {
                    key_id: ApiKeyId::from_uuid(Uuid::from_u128(50)),
                    expires_at,
                    scope_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000050".to_string(),
                    key_prefix: String::new(),
                    principal_name: String::new(),
                },
            },
            memberships: Vec::new(),
            role_grants: Vec::new(),
        }
    }

    /// `PrincipalContext` fixture for an OIDC-authenticated caller — `Issuer::parse` mirrors
    /// `application::authenticate_token`'s own test fixtures. `expires_at` is a parameter, as in
    /// `api_key_context`, so that a test can assert the exact expiry.
    fn oidc_context(expires_at: DateTime<Utc>) -> PrincipalContext {
        use paigasus_iam_core::{AuthnPrincipal, Issuer, PrincipalKind, PrincipalStatus};

        PrincipalContext {
            principal: AuthnPrincipal {
                principal_id: principal(51),
                kind: PrincipalKind::User,
                status: PrincipalStatus::Active,
                credential: Credential::Oidc {
                    issuer: Issuer::parse("https://idp.example.com").unwrap(),
                    subject: "subject-51".to_string(),
                    expires_at,
                    authorized_party: None,
                    email: paigasus_iam_core::TokenEmail::absent(),
                },
            },
            memberships: Vec::new(),
            role_grants: Vec::new(),
        }
    }

    #[test]
    fn to_introspect_response_carries_the_authorized_party() {
        let mut ctx = oidc_context(Utc::now());
        if let Credential::Oidc { authorized_party, .. } = &mut ctx.principal.credential {
            *authorized_party = Some("paigasus-console".to_string());
        }
        assert_eq!(to_introspect_response(&ctx).authorized_party, "paigasus-console");
        let none = oidc_context(Utc::now());
        assert_eq!(to_introspect_response(&none).authorized_party, "");
    }

    #[test]
    fn to_who_am_i_response_carries_the_email() {
        let ctx = api_key_context(None);
        assert_eq!(to_who_am_i_response(&ctx, Some("a@b.test")).email, "a@b.test");
        assert_eq!(to_who_am_i_response(&ctx, None).email, "");
    }

    /// An API-key bearer is reachable here — AuthEnforce accepts one — so unlike
    /// `to_introspect_response`, this mapper has no `debug_assert!` on the ApiKey arm.
    #[test]
    fn to_who_am_i_response_leaves_issuer_and_subject_empty_for_an_api_key() {
        let expiry = Utc::now() + chrono::Duration::hours(1);
        let ctx = api_key_context(Some(expiry));
        let response = to_who_am_i_response(&ctx, None);
        assert_eq!(response.issuer, "");
        assert_eq!(response.subject, "");
        assert_eq!(response.expires_at, Some(ts(expiry)));
    }

    /// An API key may be minted with no expiry (`Credential::ApiKey.expires_at` is an Option).
    /// The old shared mapper answered `Utc::now()` here, which is a fabricated value.
    #[test]
    fn to_who_am_i_response_omits_an_absent_expiry() {
        let ctx = api_key_context(None);
        assert_eq!(to_who_am_i_response(&ctx, None).expires_at, None);
    }

    /// SMA-666: literal values, not "not empty". Both fixture values are not empty, so the old
    /// assertions passed with the issuer and the subject transposed. The exact expiry catches a
    /// fabricated timestamp.
    #[test]
    fn to_who_am_i_response_reports_an_oidc_caller_in_full() {
        let expiry = Utc::now() + chrono::Duration::hours(1);
        let ctx = oidc_context(expiry);
        let response = to_who_am_i_response(&ctx, None);
        assert_eq!(response.issuer, "https://idp.example.com");
        assert_eq!(response.subject, "subject-51");
        assert_eq!(response.expires_at, Some(ts(expiry)));
    }

    /// SMA-633 whole-branch review finding 2: nothing previously asserted that `WhoAmI` reports
    /// role grants at all — deleting the `role_grants:` line from `to_who_am_i_response` left the
    /// suite green. A `PrincipalContext` carrying one grant must produce a response carrying the
    /// same `scope_prn` and `role_key`.
    #[test]
    fn to_who_am_i_response_reports_the_callers_role_grants() {
        let mut ctx = oidc_context(Utc::now() + chrono::Duration::hours(1));
        ctx.role_grants = vec![RoleGrantRef {
            scope_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-0000000000aa".to_string(),
            role_key: "billing-admin".to_string(),
        }];
        let response = to_who_am_i_response(&ctx, None);
        assert_eq!(response.role_grants.len(), 1);
        assert_eq!(response.role_grants[0].scope_prn, "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-0000000000aa");
        assert_eq!(response.role_grants[0].role_key, "billing-admin");
    }

    /// SMA-676 D7 and Review Focus 3: a proto3 enum is open, so an unknown number reaches the
    /// server. It maps to `Unknown` (refused by the service), never to `Any`.
    #[test]
    fn principal_kind_filter_maps_the_wire_and_refuses_unknown_values() {
        use crate::application::principal_kind::PrincipalKindFilter;
        assert_eq!(principal_kind_filter(0), PrincipalKindFilter::Any);
        assert_eq!(principal_kind_filter(1), PrincipalKindFilter::Only(paigasus_iam_core::PrincipalKind::User));
        assert_eq!(principal_kind_filter(2), PrincipalKindFilter::Only(paigasus_iam_core::PrincipalKind::ServiceAccount));
        assert_eq!(principal_kind_filter(3), PrincipalKindFilter::Unknown);
        assert_eq!(principal_kind_filter(-1), PrincipalKindFilter::Unknown);
    }

    /// SMA-712 spec 4.2: identities keep their `(created_at, id)` order, an identity is
    /// immutable (`modified_at == created_at`), and a user's `modified_at` is `updated_at`.
    #[test]
    fn a_user_projects_its_identities_in_order_and_each_identity_audit_is_immutable() {
        use paigasus_iam_core::{Email, Issuer, PrincipalStatus, User};
        let at = |secs: i64| DateTime::from_timestamp(secs, 0).unwrap();
        let pid = principal(5);
        let identity = |n: u128, subject: &str, secs: i64| ExternalIdentity {
            id: Uuid::from_u128(n),
            principal_id: pid.clone(),
            issuer: Issuer::parse("https://idp.example.com").unwrap(),
            subject: subject.to_string(),
            created_at: at(secs),
            updated_at: at(secs + 60),
        };
        let view = UserWithIdentities {
            user: User::new(pid.clone(), Email::parse("u@example.com").unwrap(), "U".to_string(), None, None, at(100), at(200)),
            status: PrincipalStatus::Active,
            identities: vec![identity(1, "first", 300), identity(2, "second", 400)],
        };
        let proto = to_proto_user(&view);
        assert_eq!(proto.prn, pid.canonical());
        assert_eq!(proto.email, "u@example.com");
        assert_eq!(proto.display_name, "U");
        assert_eq!(proto.status, "active");
        let subjects: Vec<&str> = proto.external_identities.iter().map(|i| i.subject.as_str()).collect();
        assert_eq!(subjects, vec!["first", "second"]);
        assert_eq!(proto.external_identities[0].id, Uuid::from_u128(1).to_string());
        let identity_audit = proto.external_identities[0].audit.as_ref().unwrap();
        assert_eq!(identity_audit.created_at, identity_audit.modified_at, "an identity is immutable");
        let user_audit = proto.audit.as_ref().unwrap();
        assert_eq!(user_audit.modified_at, Some(ts(at(200))));
    }
}
