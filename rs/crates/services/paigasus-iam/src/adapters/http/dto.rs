// SPDX-License-Identifier: Apache-2.0

//! Wire DTOs for the `/v1` tenancy + authn HTTP API. Plain serde structs; the
//! `From<NodeView<_>>`/`From<PrincipalContext>` impls do the only real work — projecting a
//! domain value into the stable JSON shape (status fields as strings via `as_str`,
//! timestamps as RFC3339 via chrono's serde feature, PRNs as canonical strings).

use crate::application::invitation_accept::InvitationPreview;
use crate::application::invitations::IssuedLink;
use chrono::{DateTime, Utc};
use paigasus_iam_core::authz::model::PolicyKind;
use paigasus_iam_core::{
    ApiKey, AuditEntry, Credential, DeadLetterEntry, MembershipRecord, NewApiKey, NodeStatus, NodeView, Organization, OrganizationId, PolicyDocument, PrincipalContext, PrincipalId, Project,
    RoleGrant, RoleGrantRef, ServiceAccountRecord, Team,
};
use paigasus_iam_core::{ExternalIdentity, UserSummary, UserWithIdentities};
use paigasus_iam_core::{Invitation, InvitationState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::application::organizations::CreateOrgOutput;

/// Query params for the `GET .../{collection}` list endpoints.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PageQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Body for every `POST .../{collection}` create endpoint (organizations, teams, projects
/// all share the same slug+name shape).
#[derive(Debug, Clone, Deserialize)]
pub struct CreateNodeBody {
    pub slug: String,
    pub name: String,
}

/// Body for every `PATCH /v1/{organizations,teams,projects}/{id}` rename endpoint. Both
/// `None` maps to `TenancyError::NothingToRename` (400) in the application layer.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RenameBody {
    pub slug: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OrgDto {
    pub prn: String,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub effective_status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: Option<String>,
    pub modified_by: Option<String>,
}

impl From<NodeView<Organization>> for OrgDto {
    fn from(view: NodeView<Organization>) -> Self {
        OrgDto {
            prn: view.node.id.canonical(),
            slug: view.node.slug.as_str().to_string(),
            name: view.node.name,
            status: view.node.status.as_str().to_string(),
            effective_status: view.effective_status.as_str().to_string(),
            created_at: view.node.created_at,
            updated_at: view.node.updated_at,
            created_by: view.node.created_by.as_ref().map(PrincipalId::canonical),
            modified_by: view.node.modified_by.as_ref().map(PrincipalId::canonical),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamDto {
    pub prn: String,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub effective_status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub org_prn: String,
    pub created_by: Option<String>,
    pub modified_by: Option<String>,
}

impl From<NodeView<Team>> for TeamDto {
    fn from(view: NodeView<Team>) -> Self {
        TeamDto {
            org_prn: OrganizationId::from_uuid(view.node.id.org_uuid()).canonical(),
            prn: view.node.id.canonical(),
            slug: view.node.slug.as_str().to_string(),
            name: view.node.name,
            status: view.node.status.as_str().to_string(),
            effective_status: view.effective_status.as_str().to_string(),
            created_at: view.node.created_at,
            updated_at: view.node.updated_at,
            created_by: view.node.created_by.as_ref().map(PrincipalId::canonical),
            modified_by: view.node.modified_by.as_ref().map(PrincipalId::canonical),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectDto {
    pub prn: String,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub effective_status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub team_prn: String,
    pub org_prn: String,
    pub created_by: Option<String>,
    pub modified_by: Option<String>,
}

impl From<NodeView<Project>> for ProjectDto {
    fn from(view: NodeView<Project>) -> Self {
        ProjectDto {
            team_prn: view.node.team_id.canonical(),
            org_prn: OrganizationId::from_uuid(view.node.id.org_uuid()).canonical(),
            prn: view.node.id.canonical(),
            slug: view.node.slug.as_str().to_string(),
            name: view.node.name,
            status: view.node.status.as_str().to_string(),
            effective_status: view.effective_status.as_str().to_string(),
            created_at: view.node.created_at,
            updated_at: view.node.updated_at,
            created_by: view.node.created_by.as_ref().map(PrincipalId::canonical),
            modified_by: view.node.modified_by.as_ref().map(PrincipalId::canonical),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateOrgResponse {
    pub organization: OrgDto,
    pub default_team: TeamDto,
}

/// `OrganizationService::create` returns the plain (non-`NodeView`) domain values — both are
/// freshly minted `Active` (`Organization::new`/`Team::new`), and an org has no ancestors
/// (D1/D10), so folding the org's own status through as the team's one ancestor computes the
/// correct effective status for both without needing a repo round-trip.
impl From<CreateOrgOutput> for CreateOrgResponse {
    fn from(out: CreateOrgOutput) -> Self {
        let org_status = out.organization.status;
        let team_status = out.default_team.status;
        CreateOrgResponse {
            organization: NodeView {
                node: out.organization,
                effective_status: NodeStatus::effective(org_status, &[]),
            }
            .into(),
            default_team: NodeView {
                node: out.default_team,
                effective_status: NodeStatus::effective(team_status, &[org_status]),
            }
            .into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MembershipDto {
    pub id: Uuid,
    pub principal_prn: String,
    pub node_prn: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<String>,
}

impl From<MembershipRecord> for MembershipDto {
    fn from(record: MembershipRecord) -> Self {
        MembershipDto {
            id: record.id,
            principal_prn: record.principal_prn,
            node_prn: record.node_prn,
            created_at: record.created_at,
            created_by: record.created_by.as_ref().map(PrincipalId::canonical),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateMembershipBody {
    pub principal_prn: String,
    pub node_prn: String,
}

/// Query params for `GET /v1/memberships`: exactly one of `principal`/`node` must be set —
/// neither set yields `TenancyError::MissingRequiredField`, both set yields
/// `TenancyError::MutuallyExclusiveFields` (mirrors the proto oneof rule).
/// `principal_kind` (SMA-676 D8) is `user` or `service_account`; any other value is refused.
#[derive(Debug, Clone, Deserialize)]
pub struct MembershipQuery {
    pub principal: Option<String>,
    pub node: Option<String>,
    pub principal_kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `POST /v1/invitations` (SMA-930).
#[derive(Debug, Clone, Deserialize)]
pub struct CreateInvitationBody {
    pub node_prn: String,
    pub email: String,
    pub role_key: String,
}

/// Query params of `GET /v1/invitations` (SMA-930). Both transports bound the page the same way.
#[derive(Debug, Clone, Deserialize)]
pub struct InvitationQuery {
    pub node_prn: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// An invitation on the HTTP wire (SMA-930, SMA-974). `state` is `pending` or `expired`.
/// `link_created_at` is absent when the invitation has no link (a row of version 0.7.0).
#[derive(Debug, Clone, Serialize)]
pub struct InvitationDto {
    pub id: Uuid,
    pub email: String,
    pub node_prn: String,
    pub role_key: String,
    pub invited_by_prn: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub state: &'static str,
    pub has_link: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_created_at: Option<DateTime<Utc>>,
}

impl InvitationDto {
    /// One `now` for the whole response, so the states of a list agree.
    pub fn from_invitation(inv: &Invitation, now: DateTime<Utc>) -> Self {
        let state = match inv.state(now) {
            InvitationState::Pending => "pending",
            InvitationState::Expired => "expired",
        };
        InvitationDto {
            id: inv.id,
            email: inv.email.as_str().to_string(),
            node_prn: inv.node.canonical(),
            role_key: inv.role_key.clone(),
            invited_by_prn: inv.invited_by.canonical(),
            created_at: inv.created_at,
            expires_at: inv.expires_at,
            state,
            has_link: inv.link.is_some(),
            link_created_at: inv.link.as_ref().map(|l| l.created_at),
        }
    }
}

/// The answer of a create and of a renew (D6): the invitation, and the token of its new link.
/// The token is in the body once. Nothing else holds it.
#[derive(Serialize)]
pub struct IssuedLinkDto {
    #[serde(flatten)]
    pub invitation: InvitationDto,
    pub link_token: String,
}

impl IssuedLinkDto {
    pub fn from_issued(issued: &IssuedLink, now: DateTime<Utc>) -> Self {
        IssuedLinkDto {
            invitation: InvitationDto::from_invitation(&issued.invitation, now),
            link_token: issued.token.as_str().to_string(),
        }
    }
}

/// The body of `POST /v1/invitations/preview` and `POST /v1/invitations/accept` (SMA-974). The
/// field is the only place of the token on the request side. `Debug` is not derived, so no log
/// line of a body can print it.
#[derive(Clone, Deserialize)]
pub struct LinkTokenBody {
    pub link_token: String,
}

/// The answer of a preview (SMA-974). `org_name` and `inviter_name` are absent when they are not
/// known.
#[derive(Debug, Clone, Serialize)]
pub struct PreviewDto {
    pub node_prn: String,
    pub node_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    pub role_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter_name: Option<String>,
    pub email: String,
    pub expires_at: DateTime<Utc>,
    pub email_matches: bool,
}

impl PreviewDto {
    pub fn from_preview(preview: InvitationPreview) -> Self {
        PreviewDto {
            node_prn: preview.node.canonical(),
            node_name: preview.node_name,
            org_name: preview.org_name,
            role_key: preview.role_key,
            inviter_name: preview.inviter_name,
            email: preview.email.as_str().to_string(),
            expires_at: preview.expires_at,
            email_matches: preview.email_matches,
        }
    }
}

/// The answer of an accept (SMA-974): the node of the invite.
#[derive(Debug, Clone, Serialize)]
pub struct AcceptedDto {
    pub node_prn: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateUserBody {
    pub email: String,
    pub display_name: String,
    pub locale: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreateUserResponse {
    pub principal_prn: String,
}

// --- SMA-712: the operator identity routes -----------------------------------------------------
//
// Every body field is `Option<String>`. serde reads a missing `Option` field as `None` with no
// attribute, and the handler turns `None` into an empty value. So a missing field reaches the
// service as an empty value, and both transports answer with the same code (for example
// `invalid-reason`). A body of the wrong type still gets the extractor's 422.

/// Body of `POST /v1/users/find-by-email`. The email is in the body, not the URL, so no request
/// line or access log records it.
#[derive(Debug, Clone, Deserialize)]
pub struct FindUserByEmailBody {
    pub email: Option<String>,
}

/// Body of `POST /v1/users/search` (SMA-928). The query and the cursor are in the body, not the
/// URL, so no request line or access log records them. An absent field is the same as an empty one.
#[derive(Debug, Clone, Deserialize)]
pub struct SearchUsersBody {
    pub query: Option<String>,
    pub scope_prn: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

/// Body of `POST /v1/users/lookup-for-membership` (SMA-928). The email is in the body for the same
/// reason as `FindUserByEmailBody`.
#[derive(Debug, Clone, Deserialize)]
pub struct LookupUserForMembershipBody {
    pub node_prn: Option<String>,
    pub email: Option<String>,
}

/// One user in a search page or a lookup answer: the four summary fields, the twin of proto
/// `UserSummary`. `status` is the principal status string.
#[derive(Debug, Clone, Serialize)]
pub struct UserSummaryDto {
    pub prn: String,
    pub email: String,
    pub display_name: String,
    pub status: String,
}

impl From<UserSummary> for UserSummaryDto {
    fn from(u: UserSummary) -> Self {
        UserSummaryDto {
            prn: u.principal_id.canonical(),
            email: u.email,
            display_name: u.display_name,
            status: u.status.as_str().to_string(),
        }
    }
}

/// `next_cursor` is present only when the page came back FULL, mirroring `AuditListResponseDto`.
#[derive(Debug, Clone, Serialize)]
pub struct UserSearchPageDto {
    pub users: Vec<UserSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Body of `POST /v1/users/batch-get` (SMA-933). An absent field is the same as an empty one.
#[derive(Debug, Clone, Deserialize)]
pub struct BatchGetUsersBody {
    pub scope_prn: Option<String>,
    pub principal_prns: Option<Vec<String>>,
}

/// `{ "users": [UserSummaryDto] }`. The order is not defined.
#[derive(Debug, Clone, Serialize)]
pub struct UserBatchDto {
    pub users: Vec<UserSummaryDto>,
}

/// Body of `POST /v1/users/{id}/external-identities`.
#[derive(Debug, Clone, Deserialize)]
pub struct LinkExternalIdentityBody {
    pub issuer: Option<String>,
    pub subject: Option<String>,
    pub reason: Option<String>,
}

/// Body of `POST /v1/users/{id}/external-identities/{identity_id}/unlink`.
#[derive(Debug, Clone, Deserialize)]
pub struct UnlinkExternalIdentityBody {
    pub reason: Option<String>,
}

/// Body of `POST /v1/users/{id}/email`.
#[derive(Debug, Clone, Deserialize)]
pub struct ChangeUserEmailBody {
    pub email: Option<String>,
    pub reason: Option<String>,
}

/// An external identity over HTTP, the twin of proto `ExternalIdentity`. It flattens the audit
/// times like every other HTTP DTO (SMA-440 D7). An identity is immutable, so it has no
/// `updated_at`.
#[derive(Debug, Clone, Serialize)]
pub struct ExternalIdentityDto {
    pub id: Uuid,
    pub issuer: String,
    pub subject: String,
    pub created_at: DateTime<Utc>,
}

impl From<ExternalIdentity> for ExternalIdentityDto {
    fn from(identity: ExternalIdentity) -> Self {
        ExternalIdentityDto {
            id: identity.id,
            issuer: identity.issuer.as_str().to_string(),
            subject: identity.subject,
            created_at: identity.created_at,
        }
    }
}

/// A user over HTTP, the twin of proto `User`. `status` is the principal status string.
#[derive(Debug, Clone, Serialize)]
pub struct UserDto {
    pub prn: String,
    pub email: String,
    pub display_name: String,
    pub status: String,
    pub external_identities: Vec<ExternalIdentityDto>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<UserWithIdentities> for UserDto {
    fn from(view: UserWithIdentities) -> Self {
        UserDto {
            prn: view.user.principal_id.canonical(),
            email: view.user.email.as_str().to_string(),
            display_name: view.user.display_name,
            status: view.status.as_str().to_string(),
            external_identities: view.identities.into_iter().map(ExternalIdentityDto::from).collect(),
            created_at: view.user.created_at,
            updated_at: view.user.updated_at,
        }
    }
}

/// Body for `POST /v1/authn/introspect` — mirrors proto `IntrospectRequest` (spec §7.2).
/// The token IS the credential: this body must never be logged (see the handler doc).
#[derive(Clone, Deserialize)]
pub struct IntrospectBody {
    pub token: String,
}

/// A [`RoleGrantRef`]-shaped JSON entry: mirrors the proto `RoleGrantRef` message field-for-
/// field (`scope_prn`, `role_key`).
#[derive(Debug, Clone, Serialize)]
pub struct RoleGrantRefDto {
    pub scope_prn: String,
    pub role_key: String,
}

impl From<RoleGrantRef> for RoleGrantRefDto {
    fn from(r: RoleGrantRef) -> Self {
        RoleGrantRefDto {
            scope_prn: r.scope_prn,
            role_key: r.role_key,
        }
    }
}

/// `IntrospectResponse`-shaped JSON (spec §7.2): mirrors proto
/// `paigasus.iam.v1.IntrospectResponse` field-for-field — snake_case, PRN strings,
/// `expires_at` as RFC3339. `role_grants` is whatever the application layer assembled:
/// populated for the OIDC `Introspect` path, empty for `IntrospectApiKey` (SMA-633 D2).
#[derive(Debug, Clone, Serialize)]
pub struct IntrospectResponseDto {
    pub principal_prn: String,
    pub status: String,
    pub issuer: String,
    pub subject: String,
    pub expires_at: DateTime<Utc>,
    pub memberships: Vec<MembershipDto>,
    pub role_grants: Vec<RoleGrantRefDto>,
    /// The OAuth client of the token (SMA-954). Absent when IAM could not prove one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authorized_party: Option<String>,
}

impl From<PrincipalContext> for IntrospectResponseDto {
    fn from(ctx: PrincipalContext) -> Self {
        let principal = ctx.principal;
        // Token introspection only ever validates a JWT (`AuthenticateToken::introspect`
        // always resolves via the OIDC authenticator), so `ApiKey` is unreachable here —
        // Task 19 adds a dedicated api-key introspection path rather than extending this one.
        let (issuer, subject, expires_at, authorized_party) = match principal.credential {
            Credential::Oidc {
                issuer,
                subject,
                expires_at,
                authorized_party,
                ..
            } => (issuer.as_str().to_string(), subject, expires_at, authorized_party.filter(|party| !party.is_empty())),
            Credential::ApiKey { .. } => {
                debug_assert!(false, "token introspection resolved an ApiKey credential; only Oidc is reachable here");
                (String::new(), String::new(), Utc::now(), None)
            }
        };
        IntrospectResponseDto {
            principal_prn: principal.principal_id.canonical(),
            status: principal.status.as_str().to_string(),
            issuer,
            subject,
            expires_at,
            memberships: ctx.memberships.into_iter().map(MembershipDto::from).collect(),
            role_grants: ctx.role_grants.into_iter().map(RoleGrantRefDto::from).collect(),
            authorized_party,
        }
    }
}

/// `WhoAmIResponse`-shaped JSON: mirrors proto `paigasus.iam.v1.WhoAmIResponse` field-for-field.
///
/// Separate from [`IntrospectResponseDto`] for the same reason the proto messages are separate:
/// this one must express an API-key caller, whose `issuer`/`subject` are empty and whose expiry
/// may be absent. `IntrospectResponseDto` keeps its non-optional `expires_at`, so
/// `POST /v1/authn/introspect`'s response shape is unchanged.
#[derive(Debug, Clone, Serialize)]
pub struct WhoAmIResponseDto {
    pub principal_prn: String,
    pub status: String,
    pub issuer: String,
    pub subject: String,
    /// Absent, not null: a key minted without an expiry has none to report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub memberships: Vec<MembershipDto>,
    pub role_grants: Vec<RoleGrantRefDto>,
    /// The email of the caller's user; empty for a service account. `From` leaves it empty: the
    /// handler sets it with [`WhoAmIResponseDto::with_email`].
    pub email: String,
}

impl WhoAmIResponseDto {
    /// The response with the caller's email. `None` (a service account) is the empty string, as
    /// on gRPC.
    #[must_use]
    pub fn with_email(mut self, email: Option<String>) -> Self {
        self.email = email.unwrap_or_default();
        self
    }
}

impl From<PrincipalContext> for WhoAmIResponseDto {
    fn from(ctx: PrincipalContext) -> Self {
        let expires_at = ctx.principal.expires_at();
        let principal = ctx.principal;
        let (issuer, subject) = match principal.credential {
            Credential::Oidc { issuer, subject, .. } => (issuer.as_str().to_string(), subject),
            // A service account has no (issuer, subject) pair. No debug_assert here: unlike
            // Introspect's, this arm IS reachable — AuthEnforce accepts an API-key bearer.
            Credential::ApiKey { .. } => (String::new(), String::new()),
        };
        WhoAmIResponseDto {
            principal_prn: principal.principal_id.canonical(),
            status: principal.status.as_str().to_string(),
            issuer,
            subject,
            expires_at,
            memberships: ctx.memberships.into_iter().map(MembershipDto::from).collect(),
            role_grants: ctx.role_grants.into_iter().map(RoleGrantRefDto::from).collect(),
            email: String::new(),
        }
    }
}

/// Body for `POST /v1/authz/is-authorized` (spec §9.1's `IsAuthorizedRequest` field-for-
/// field). `context` defaults to empty when the key is omitted entirely, matching proto3's
/// default-empty-map semantics for `map<string,string> context = 4`.
#[derive(Debug, Clone, Deserialize)]
pub struct IsAuthorizedBody {
    pub principal_prn: String,
    pub action: String,
    pub resource_prn: String,
    #[serde(default)]
    pub context: BTreeMap<String, String>,
}

/// Response for `POST /v1/authz/is-authorized` (spec §9.1's `IsAuthorizedResponse` field-
/// for-field). Only ever populated for a self/admin caller — see `http/authz.rs`'s module
/// docs for the exposure rule; a non-self, non-admin caller never reaches a successful
/// response at all (403 Forbidden, nothing returned).
#[derive(Debug, Clone, Serialize)]
pub struct IsAuthorizedResponseDto {
    pub allowed: bool,
    pub determining_policies: Vec<String>,
    pub reason: String,
}

/// Body for `POST /v1/authz/policies` (spec §9.1's `Policy` message minus the server-
/// computed `system` flag — a client-authored PUT can never mark a policy `system = true`;
/// `http/authz.rs`'s handler always sets `system = false` on the `PolicyDocument` it builds,
/// and the store separately rejects mutating an already-persisted system row).
#[derive(Debug, Clone, Deserialize)]
pub struct PutPolicyBody {
    pub policy_id: String,
    pub kind: String,
    pub source: String,
    pub description: String,
}

/// A `Policy`-shaped JSON entry (spec §9.1's proto `Policy` message field-for-field): both
/// `POST .../policies`'s response and each entry of `GET .../policies`'s list.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyDto {
    pub policy_id: String,
    pub kind: String,
    pub source: String,
    pub description: String,
    pub system: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<PolicyDocument> for PolicyDto {
    fn from(doc: PolicyDocument) -> Self {
        PolicyDto {
            policy_id: doc.policy_id,
            kind: match doc.kind {
                PolicyKind::Static => "static".to_string(),
                PolicyKind::Template => "template".to_string(),
            },
            source: doc.source,
            description: doc.description,
            system: doc.system,
            created_at: doc.created_at,
            updated_at: doc.updated_at,
        }
    }
}

/// Body for `POST /v1/authz/role-grants` (spec §9.1's `GrantRoleRequest` field-for-field).
#[derive(Debug, Clone, Deserialize)]
pub struct GrantRoleBody {
    pub principal_prn: String,
    pub role_key: String,
    pub scope_prn: String,
}

/// A `RoleGrant`-shaped JSON entry (spec §9.1's proto `RoleGrant` message field-for-field,
/// plus `created_at` — audit-useful context the proto message omits but the domain type
/// carries). `linked_policy_id` stays internal Cedar-wiring detail, never on the wire.
#[derive(Debug, Clone, Serialize)]
pub struct RoleGrantDto {
    pub id: Uuid,
    pub principal_prn: String,
    pub role_key: String,
    pub scope_prn: String,
    pub created_at: DateTime<Utc>,
}

impl From<RoleGrant> for RoleGrantDto {
    fn from(g: RoleGrant) -> Self {
        RoleGrantDto {
            id: g.id,
            principal_prn: g.principal.canonical(),
            role_key: g.role_key,
            scope_prn: g.scope.canonical_prn(),
            created_at: g.created_at,
        }
    }
}

/// Query params for `GET /v1/authz/role-grants` (SMA-676 D10). Every field is optional here:
/// `RoleService::list` refuses a request with neither `principal_prn` nor `scope_prn`
/// (`missing-required-field`, D3), refuses an unknown `principal_kind` (D7), and applies
/// `limit`/`offset` only when a filter beyond the bare principal is set (D6). `Option`, not a
/// bare `String`, so a missing parameter reaches that SPECIFIC reason rather than
/// `EnvelopeQuery`'s general `invalid-query-parameter` (SMA-588). On the principal-only path a
/// numeric `limit`/`offset` value is now type-checked too: a NON-numeric one is a 400
/// `invalid-query-parameter` (before SMA-676: an ignored unknown key), while a numeric one
/// still parses and is simply ignored by the service (D6) — no special-cased parsing either way.
#[derive(Debug, Clone, Deserialize)]
pub struct RoleGrantQuery {
    pub principal_prn: Option<String>,
    pub scope_prn: Option<String>,
    pub agent_org_prn: Option<String>,
    pub role_key: Option<String>,
    pub principal_kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// --- SMA-445 Task 20: service-account + api-key DTOs ---------------------------------------

/// A `ServiceAccount`-shaped JSON entry (spec §10.2's proto `ServiceAccount` message,
/// field-for-field): `status` is the underlying `Principal`'s lifecycle status (D16: it lives
/// there, never on the `ServiceAccount` row itself) — `"active"`/`"disabled"` via
/// `PrincipalStatus::as_str`, built from the `ServiceAccountRecord` every read path
/// (`ServiceAccountService::create`/`get`/`list`) now hands back rather than a bare
/// `ServiceAccount`.
#[derive(Debug, Clone, Serialize)]
pub struct ServiceAccountDto {
    pub prn: String,
    pub owner_prn: String,
    pub name: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<ServiceAccountRecord> for ServiceAccountDto {
    fn from(record: ServiceAccountRecord) -> Self {
        let sa = record.account;
        ServiceAccountDto {
            prn: sa.principal_id.canonical(),
            owner_prn: sa.owner.canonical(),
            name: sa.name,
            status: record.status.as_str().to_string(),
            created_at: sa.created_at,
            updated_at: sa.updated_at,
        }
    }
}

/// Body for `POST /v1/service-accounts` (spec §10.2's `CreateServiceAccountRequest`
/// field-for-field).
#[derive(Debug, Clone, Deserialize)]
pub struct CreateServiceAccountBody {
    pub owner_prn: String,
    pub name: String,
}

/// Query params for `GET /v1/service-accounts`: `owner_prn` is REQUIRED (mirrors
/// `RoleGrantQuery::principal_prn` — kept `Option` so a missing param funnels through the
/// `TenancyError::MissingRequiredField` funnel — a SPECIFIC reason naming the field, rather
/// than `EnvelopeQuery`'s general `invalid-query-parameter` (SMA-588), which is what a bare
/// `String` would produce).
#[derive(Debug, Clone, Deserialize)]
pub struct ServiceAccountQuery {
    pub owner_prn: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// An `ApiKey`-shaped JSON entry (spec §10.2's proto `ApiKey` message field-for-field) — NEVER
/// carries a secret or hash: the domain `ApiKey` type structurally has neither field at all
/// (`application/api_keys.rs`'s module docs), so there is nothing for this projection to leak.
#[derive(Debug, Clone, Serialize)]
pub struct ApiKeyDto {
    pub id: Uuid,
    pub service_account_prn: String,
    pub scope_prn: String,
    pub prefix: String,
    pub status: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub scope_actions: Vec<String>,
    pub scope_roles: Vec<String>,
}

impl From<ApiKey> for ApiKeyDto {
    fn from(key: ApiKey) -> Self {
        ApiKeyDto {
            id: key.id.uuid(),
            service_account_prn: key.service_account_id.canonical(),
            scope_prn: key.scope.canonical(),
            prefix: key.prefix,
            status: key.status.as_str().to_string(),
            expires_at: key.expires_at,
            last_used_at: key.last_used_at,
            scope_actions: key.scope_actions.iter().map(|a| a.as_wire().to_string()).collect(),
            scope_roles: key.scope_roles,
        }
    }
}

/// Body for `POST /v1/service-accounts/{sa}/api-keys` (spec §10.2's `IssueApiKeyRequest`,
/// minus the path-carried `service_account_prn`). `scope_prn` is `Option` only so a missing
/// value funnels through `TenancyError::MissingRequiredField` (mirrors
/// `ServiceAccountQuery::owner_prn`) rather than axum's default JSON-rejection body — it is
/// semantically REQUIRED, exactly like
/// the proto's plain (non-`optional`) `string scope_prn` field. `expires_at` unset means
/// non-expiring (or the configured `default_expiry_days` fallback, `ApiKeyService::issue`).
#[derive(Debug, Clone, Deserialize)]
pub struct IssueApiKeyBody {
    pub scope_prn: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub scope_actions: Vec<String>,
    #[serde(default)]
    pub scope_roles: Vec<String>,
}

/// Response for `POST /v1/service-accounts/{sa}/api-keys` (spec §10.2's `IssueApiKeyResponse`
/// field-for-field): the plaintext `token` is returned ONLY here, exactly once — never again
/// re-derivable, and never present on `ApiKeyDto`/any list entry (shown-once, spec D2).
#[derive(Debug, Clone, Serialize)]
pub struct IssueApiKeyResponseDto {
    pub api_key: ApiKeyDto,
    pub token: String,
}

impl From<NewApiKey> for IssueApiKeyResponseDto {
    fn from(new_key: NewApiKey) -> Self {
        IssueApiKeyResponseDto {
            api_key: new_key.key.into(),
            token: new_key.plaintext,
        }
    }
}

/// Body for `POST /v1/authn/api-keys/introspect` (spec §10.2's `IntrospectApiKeyRequest`) —
/// mirrors `IntrospectBody`; the token IS the credential and must never be logged (mirrors the
/// module docs on `http/authn.rs`'s `introspect`).
#[derive(Clone, Deserialize)]
pub struct IntrospectApiKeyRequestBody {
    pub token: String,
}

/// `IntrospectApiKeyResponse`-shaped JSON (spec §10.2's proto message field-for-field):
/// unlike `IntrospectResponseDto` (OIDC-only: `issuer`/`subject`), an API-key-authenticated
/// principal has no issuer/subject — `key_id` takes their place, mirroring the proto shape
/// exactly (`IntrospectApiKeyResponse.key_id`). `scope_prn` (SMA-446) carries the key's tenancy
/// scope for the gateway to authorize against — threaded off the credential, so a cache HIT
/// supplies it with NO extra DB read (D11).
#[derive(Clone, Serialize)]
pub struct IntrospectApiKeyResponseDto {
    pub principal_prn: String,
    pub status: String,
    pub key_id: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub memberships: Vec<MembershipDto>,
    pub role_grants: Vec<RoleGrantRefDto>,
    pub scope_prn: String,
    /// The name of the service account. Empty when IAM cannot read it (SMA-1121).
    pub principal_name: String,
    /// The display prefix of the key, never the token (SMA-1121).
    pub key_prefix: String,
}

/// Manual, so that no `{:?}` prints the name of the service account (SMA-1121).
impl std::fmt::Debug for IntrospectApiKeyResponseDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let IntrospectApiKeyResponseDto {
            principal_prn,
            status,
            key_id,
            expires_at,
            memberships,
            role_grants,
            scope_prn,
            principal_name,
            key_prefix,
        } = self;
        f.debug_struct("IntrospectApiKeyResponseDto")
            .field("principal_prn", principal_prn)
            .field("status", status)
            .field("key_id", key_id)
            .field("expires_at", expires_at)
            .field("memberships", memberships)
            .field("role_grants", role_grants)
            .field("scope_prn", scope_prn)
            .field("principal_name", &paigasus_iam_core::authn::redacted_name(principal_name))
            .field("key_prefix", key_prefix)
            .finish()
    }
}

impl From<PrincipalContext> for IntrospectApiKeyResponseDto {
    fn from(ctx: PrincipalContext) -> Self {
        let principal = ctx.principal;
        // API-key introspection always resolves via `AuthenticateApiKey::introspect`, which
        // only ever produces a `Credential::ApiKey` — mirrors `IntrospectResponseDto`'s own
        // debug_assert for its (opposite) unreachable arm.
        let (key_id, expires_at, scope_prn, key_prefix, principal_name) = match principal.credential {
            Credential::ApiKey {
                key_id,
                expires_at,
                scope_prn,
                key_prefix,
                principal_name,
            } => (key_id.to_string(), expires_at, scope_prn, key_prefix, principal_name),
            Credential::Oidc { .. } => {
                debug_assert!(false, "api-key introspection resolved an Oidc credential; only ApiKey is reachable here");
                (String::new(), None, String::new(), String::new(), String::new())
            }
        };
        IntrospectApiKeyResponseDto {
            principal_prn: principal.principal_id.canonical(),
            status: principal.status.as_str().to_string(),
            key_id,
            expires_at,
            memberships: ctx.memberships.into_iter().map(MembershipDto::from).collect(),
            role_grants: ctx.role_grants.into_iter().map(RoleGrantRefDto::from).collect(),
            scope_prn,
            principal_name,
            key_prefix,
        }
    }
}

// --- SMA-446 Task A11: `GET /v1/audit` DTOs -------------------------------------------------

/// A domain [`AuditEntry`] projected into its HTTP wire shape (mirrors
/// `grpc::audit::to_proto_entry`'s field-for-field mapping): unlike the gRPC wire's
/// `detail_json` (a stringified blob — proto has no native JSON type), `detail` here stays a
/// real `serde_json::Value` — JSON has no such limitation, so there is no reason to add the
/// string-encoding indirection on this transport.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntryDto {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub actor_prn: Option<String>,
    pub action: String,
    pub resource_prn: Option<String>,
    pub outcome: String,
    pub determining_policies: Vec<String>,
    pub detail: serde_json::Value,
    pub correlation_id: Option<Uuid>,
}

impl From<AuditEntry> for AuditEntryDto {
    fn from(e: AuditEntry) -> Self {
        AuditEntryDto {
            id: e.id,
            occurred_at: e.occurred_at,
            actor_prn: e.actor_prn,
            action: e.action,
            resource_prn: e.resource_prn,
            outcome: e.outcome.as_str().to_string(),
            determining_policies: e.determining_policies,
            detail: e.detail,
            correlation_id: e.correlation_id,
        }
    }
}

/// Response for `GET /v1/audit` (spec-equivalent of the gRPC `ListAuditEntriesResponse`):
/// `next_cursor` is present only when the page came back FULL (`http::audit::list`'s own doc)
/// — HTTP's native `Option`/absent-key sentinel standing in for the gRPC wire's empty-string
/// one.
#[derive(Debug, Clone, Serialize)]
pub struct AuditListResponseDto {
    pub entries: Vec<AuditEntryDto>,
    pub next_cursor: Option<String>,
}

/// Query params for `GET /v1/audit` (SMA-446 Task A11): every field optional. `from`/`to` are
/// RFC3339 timestamp strings. Kept as raw `Option<String>` (rather than e.g. `Option<DateTime
/// <Utc>>`/a typed enum) so a parse failure funnels through `http::audit::to_filter`'s
/// `TenancyError::InvalidTimestamp`/`InvalidCursor`/`InvalidAuditOutcome` `{"error":
/// {code,message}}` envelope — mirrors `RoleGrantQuery`/`ServiceAccountQuery`'s identical "keep
/// it a string, let the handler validate" posture for their own required fields.
#[derive(Debug, Clone, Deserialize)]
pub struct AuditQuery {
    pub actor: Option<String>,
    pub resource: Option<String>,
    pub action: Option<String>,
    pub outcome: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u64>,
}

// --- SMA-469: `/v1/outbox/dead-letters` DTOs --------------------------------------------------

/// A parked outbox row over HTTP (SMA-469). `payload` is emitted as a JSON **string** — it is
/// the raw serialized TEXT exactly as stored, deliberately NOT re-parsed into a
/// `serde_json::Value`: invalid payload JSON is one of the reasons a row parks, so a surface
/// that could only render valid JSON could not display the rows it exists to explain.
#[derive(Debug, Clone, Serialize)]
pub struct DeadLetterEntryDto {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,
    pub event_type: String,
    pub schema_version: i32,
    pub aggregate_prn: String,
    pub actor_prn: Option<String>,
    pub payload: String,
    pub correlation_id: Option<Uuid>,
    pub attempts: u32,
    pub parked_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

impl From<DeadLetterEntry> for DeadLetterEntryDto {
    fn from(e: DeadLetterEntry) -> Self {
        DeadLetterEntryDto {
            id: e.id,
            occurred_at: e.occurred_at,
            event_type: e.event_type,
            schema_version: e.schema_version,
            aggregate_prn: e.aggregate_prn,
            actor_prn: e.actor_prn,
            payload: e.payload,
            correlation_id: e.correlation_id,
            attempts: e.attempts,
            parked_at: e.parked_at,
            last_error: e.last_error,
        }
    }
}

/// `next_cursor` is present only when the page came back FULL, mirroring `AuditListResponseDto`.
#[derive(Debug, Clone, Serialize)]
pub struct DeadLetterListResponseDto {
    pub entries: Vec<DeadLetterEntryDto>,
    pub next_cursor: Option<String>,
}

/// Query params for `GET /v1/outbox/dead-letters`. Timestamps stay raw `Option<String>` so a
/// parse failure funnels through the handler's `{"error":{code,message}}` envelope, mirroring
/// `AuditQuery`'s identical posture.
#[derive(Debug, Clone, Deserialize)]
pub struct DeadLetterQuery {
    pub event_type: Option<String>,
    pub parked_from: Option<String>,
    pub parked_to: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u64>,
}

/// Body for the bulk `POST /v1/outbox/dead-letters/replay`. `max_rows` is `Option` on the wire
/// so an omitted field is distinguishable from an explicit `0` — both are rejected, but the
/// type must be able to represent "absent" to reject it deliberately rather than defaulting.
#[derive(Debug, Clone, Deserialize)]
pub struct BulkReplayBody {
    pub event_type: Option<String>,
    pub parked_from: Option<String>,
    pub parked_to: Option<String>,
    pub max_rows: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkReplayResponseDto {
    pub replayed: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use paigasus_iam_core::{ApiKeyId, AuthnPrincipal, Issuer, PrincipalKind, PrincipalStatus, ProjectId, Slug, TeamId};
    use paigasus_kernel::Prn;

    /// SMA-1124: a body without the key keeps the stored value. A text is not a boolean.
    #[test]
    fn a_put_model_body_reads_ask_stream_usage_as_an_optional_boolean() {
        let body = |extra: serde_json::Value| {
            let mut json = serde_json::json!({
                "credential_id": "00000000-0000-0000-0000-000000000001",
                "vendor_model": "gpt-4o",
                "state": "active",
                "max_output_tokens": 16,
                "context_window_tokens": 64,
            });
            json.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<PutModelBody>(json).map(|b| b.ask_stream_usage)
        };
        assert_eq!(body(serde_json::json!({})).unwrap(), None);
        assert_eq!(body(serde_json::json!({"ask_stream_usage": null})).unwrap(), None);
        assert_eq!(body(serde_json::json!({"ask_stream_usage": true})).unwrap(), Some(true));
        assert_eq!(body(serde_json::json!({"ask_stream_usage": false})).unwrap(), Some(false));
        assert!(body(serde_json::json!({"ask_stream_usage": "true"})).is_err());
    }

    #[test]
    fn debug_of_a_reseal_body_hides_the_blob() {
        let body = ResealModelCredentialBody {
            scope_prn: "prn:pgs:iam:::organization/00000000-0000-0000-0000-000000000001".to_owned(),
            expected_generation: 3,
            expected_key_id: "300c9c9603b92a4b".to_owned(),
            sealed_blob: "Y2FuYXJ5LWJsb2I=".to_owned(),
        };
        let text = format!("{body:?}");
        assert!(text.contains("<redacted>") && text.contains("300c9c9603b92a4b"), "{text}");
        assert!(!text.contains("Y2FuYXJ5"), "{text}");
    }

    /// A deterministic `PrincipalId` for audit-actor test fields — mirrors the `principal`
    /// helper in `grpc::convert`'s own test module.
    fn principal(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// SMA-440 D7: the HTTP surface flattens rather than embedding `AuditMetadata`, so it
    /// carries `created_by`/`modified_by` as optional PRN strings. Leaving HTTP out would make
    /// the two surfaces disagree about the same row.
    #[test]
    fn org_dto_carries_both_actors_as_prn_strings() {
        let t = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let creator = principal(1);
        let modifier = principal(2);
        let dto = OrgDto::from(NodeView {
            node: Organization {
                id: OrganizationId::from_uuid(Uuid::from_u128(10)),
                slug: Slug::parse("acme").unwrap(),
                name: "Acme".to_string(),
                status: NodeStatus::Active,
                created_at: t,
                updated_at: t,
                created_by: Some(creator.clone()),
                modified_by: Some(modifier.clone()),
            },
            effective_status: NodeStatus::Active,
        });
        assert_eq!(dto.created_by, Some(creator.canonical()));
        assert_eq!(dto.modified_by, Some(modifier.canonical()));
    }

    /// SMA-440 FINDING 3 (final review): the same actor-projection contract as
    /// `org_dto_carries_both_actors_as_prn_strings`, but for `TeamDto`. Before this test,
    /// swapping `created_by`/`modified_by` in `From<NodeView<Team>> for TeamDto` compiled and
    /// passed the whole suite — the gRPC side already carried this coverage for all four
    /// projectors, but the HTTP side had it for `OrgDto` alone.
    #[test]
    fn team_dto_carries_both_actors_as_prn_strings() {
        let t = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let creator = principal(1);
        let modifier = principal(2);
        let org_id = Uuid::from_u128(10);
        let dto = TeamDto::from(NodeView {
            node: Team {
                id: TeamId::from_parts(org_id, Uuid::from_u128(11)),
                slug: Slug::parse("eng").unwrap(),
                name: "Engineering".to_string(),
                status: NodeStatus::Active,
                created_at: t,
                updated_at: t,
                created_by: Some(creator.clone()),
                modified_by: Some(modifier.clone()),
            },
            effective_status: NodeStatus::Active,
        });
        assert_eq!(dto.created_by, Some(creator.canonical()));
        assert_eq!(dto.modified_by, Some(modifier.canonical()));
    }

    /// SMA-440 FINDING 3 (final review): the same actor-projection contract as
    /// `org_dto_carries_both_actors_as_prn_strings`, but for `ProjectDto`. Before this test,
    /// swapping `created_by`/`modified_by` in `From<NodeView<Project>> for ProjectDto` compiled
    /// and passed the whole suite.
    #[test]
    fn project_dto_carries_both_actors_as_prn_strings() {
        let t = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let creator = principal(1);
        let modifier = principal(2);
        let org_id = Uuid::from_u128(10);
        let team_id = TeamId::from_parts(org_id, Uuid::from_u128(11));
        let dto = ProjectDto::from(NodeView {
            node: Project {
                id: ProjectId::from_parts(org_id, Uuid::from_u128(12)),
                team_id,
                slug: Slug::parse("web").unwrap(),
                name: "Web".to_string(),
                status: NodeStatus::Active,
                created_at: t,
                updated_at: t,
                created_by: Some(creator.clone()),
                modified_by: Some(modifier.clone()),
            },
            effective_status: NodeStatus::Active,
        });
        assert_eq!(dto.created_by, Some(creator.canonical()));
        assert_eq!(dto.modified_by, Some(modifier.canonical()));
    }

    /// SMA-446: the HTTP `IntrospectApiKeyResponseDto` surfaces the credential's `scope_prn`
    /// (D11), and — paired with `convert.rs`'s twin gRPC test — deterministically guarantees the
    /// two wire shapes agree without PG/Redis. Builds a `PrincipalContext` carrying a known scope
    /// and asserts the `From` projection echoes it.
    #[test]
    fn introspect_api_key_dto_carries_scope_prn() {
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

        let dto = IntrospectApiKeyResponseDto::from(ctx);
        assert_eq!((dto.principal_name.as_str(), dto.key_prefix.as_str()), ("ci-runner", "pgs_sk_0190a1b2"));
        assert_eq!(dto.scope_prn, scope_prn, "the HTTP introspect DTO must carry the key's scope_prn (SMA-446, D11)");
    }

    /// `PrincipalContext` fixture for an API-key-authenticated caller — mirrors
    /// `introspect_api_key_dto_carries_scope_prn`'s construction and `grpc::convert`'s own
    /// `api_key_context` test fixture. `expires_at` is a parameter because
    /// `Credential::ApiKey.expires_at` is an `Option`: a key may have been minted with no
    /// expiry, and `who_am_i_response_dto_omits_an_absent_expiry` exercises that.
    fn api_key_context(expires_at: Option<DateTime<Utc>>) -> PrincipalContext {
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

    /// An API key minted with no expiry must produce NO `expires_at` key — not `null`, and not
    /// a fabricated timestamp. `IntrospectResponseDto` cannot express this, which is why
    /// WhoAmI has its own DTO.
    #[test]
    fn who_am_i_response_dto_omits_an_absent_expiry() {
        let dto = WhoAmIResponseDto::from(api_key_context(None));
        let json = serde_json::to_value(&dto).unwrap();
        assert!(json.get("expires_at").is_none(), "expected no expires_at key, got {json}");
    }

    #[test]
    fn who_am_i_response_dto_reports_an_api_key_expiry_when_there_is_one() {
        let expiry = Utc::now() + chrono::Duration::hours(1);
        let dto = WhoAmIResponseDto::from(api_key_context(Some(expiry)));
        assert_eq!(dto.expires_at, Some(expiry));
        assert_eq!(dto.issuer, "");
        assert_eq!(dto.subject, "");
    }

    /// SMA-633 whole-branch review finding 2: nothing previously asserted that `WhoAmI` reports
    /// role grants over HTTP either — deleting the `role_grants:` line from `WhoAmIResponseDto`'s
    /// `From` impl left the suite green. A `PrincipalContext` carrying one grant must produce a
    /// DTO carrying the same `scope_prn` and `role_key`.
    #[test]
    fn who_am_i_response_dto_reports_the_callers_role_grants() {
        let mut ctx = api_key_context(Some(Utc::now() + chrono::Duration::hours(1)));
        ctx.role_grants = vec![RoleGrantRef {
            scope_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-0000000000bb".to_string(),
            role_key: "billing-admin".to_string(),
        }];
        let dto = WhoAmIResponseDto::from(ctx);
        assert_eq!(dto.role_grants.len(), 1);
        assert_eq!(dto.role_grants[0].scope_prn, "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-0000000000bb");
        assert_eq!(dto.role_grants[0].role_key, "billing-admin");
    }

    /// `PrincipalContext` fixture for an OIDC-authenticated caller. It uses the same literals as
    /// `grpc::convert`'s own `oidc_context` test fixture. `expires_at` is a parameter so that a
    /// test can assert the exact expiry.
    fn oidc_context(expires_at: DateTime<Utc>) -> PrincipalContext {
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
    fn the_introspect_dto_carries_the_authorized_party() {
        let mut ctx = oidc_context(Utc::now());
        if let Credential::Oidc { authorized_party, .. } = &mut ctx.principal.credential {
            *authorized_party = Some("paigasus-console".to_string());
        }
        let json = serde_json::to_value(IntrospectResponseDto::from(ctx)).unwrap();
        assert_eq!(json["authorized_party"], "paigasus-console");
        let json = serde_json::to_value(IntrospectResponseDto::from(oidc_context(Utc::now()))).unwrap();
        assert!(json.get("authorized_party").is_none(), "an absent party is omitted: {json}");
    }

    /// SMA-666: before this test, no test covered the `Credential::Oidc` arm of
    /// `WhoAmIResponseDto::from`. Literal values catch an issuer/subject transposition, which a
    /// "not empty" check does not. The exact expiry catches a fabricated timestamp.
    #[test]
    fn who_am_i_response_dto_reports_an_oidc_caller_in_full() {
        let expiry = Utc::now() + chrono::Duration::hours(1);
        let dto = WhoAmIResponseDto::from(oidc_context(expiry));
        assert_eq!(dto.issuer, "https://idp.example.com");
        assert_eq!(dto.subject, "subject-51");
        assert_eq!(dto.expires_at, Some(expiry));
    }

    /// SMA-712 code review F12: the four identity bodies carry no `#[serde(default)]`. serde still
    /// reads a missing `Option` field as `None`, so an empty body gives four all-`None` values.
    #[test]
    fn a_missing_identity_body_field_deserializes_as_none() {
        let find: FindUserByEmailBody = serde_json::from_str("{}").unwrap();
        assert_eq!(find.email, None);
        let link: LinkExternalIdentityBody = serde_json::from_str("{}").unwrap();
        assert_eq!((link.issuer, link.subject, link.reason), (None, None, None));
        let unlink: UnlinkExternalIdentityBody = serde_json::from_str("{}").unwrap();
        assert_eq!(unlink.reason, None);
        let change: ChangeUserEmailBody = serde_json::from_str("{}").unwrap();
        assert_eq!((change.email, change.reason), (None, None));
    }

    /// SMA-1121: a `{:?}` of the introspect answer has no service account name.
    #[test]
    fn introspect_api_key_dto_debug_never_prints_the_name() {
        let mut dto = IntrospectApiKeyResponseDto::from(api_key_context(None));
        dto.principal_name = "MARKER-name".to_string();
        let text = format!("{dto:?}");
        assert!(!text.contains("MARKER"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
    }
}

// --- SMA-774 Task 13: tool catalog and tool policy set DTOs ---------------------------------

/// The `kind` of a tool on the wire.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKindDto {
    Function,
    Custom,
}

/// The `format` of an import on the wire.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormatDto {
    OpenaiChatCompletions,
    OpenaiResponses,
    McpToolsList,
}

/// Body of `POST /v1/organizations/{id}/tools`.
#[derive(Debug, Clone, Deserialize)]
pub struct PutToolBody {
    pub name: String,
    pub kind: ToolKindDto,
    #[serde(default)]
    pub input_schema: Option<serde_json::Value>,
    pub expected_catalog_revision: u64,
}

/// Query of `DELETE /v1/organizations/{id}/tools/{name}`.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct DeleteToolQuery {
    pub expected_catalog_revision: u64,
}

/// Body of `PUT /v1/organizations/{id}/mcp-servers/{label}` (the MCP gateway). Both fields are
/// required.
#[derive(Debug, Clone, Deserialize)]
pub struct PutMcpServerBody {
    pub url: String,
    pub enabled: bool,
}

/// Body of `POST /v1/organizations/{id}/tool-imports`.
#[derive(Debug, Clone, Deserialize)]
pub struct ImportToolsBody {
    pub format: ImportFormatDto,
    pub document: serde_json::Value,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub replace: bool,
    pub expected_catalog_revision: u64,
}

/// Body of `PUT .../tool-policy-set` and `PUT /v1/tool-policy-floor`.
#[derive(Debug, Clone, Deserialize)]
pub struct PutPolicySetBody {
    pub source: String,
    pub expected_version: u64,
}

/// The `mode` of the tool policy settings on the wire.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPolicyModeDto {
    Off,
    LogOnly,
    Enforce,
}

/// The `fail_mode` of the tool policy settings on the wire.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailModeDto {
    Open,
    Closed,
}

/// Body of `PUT .../tool-policy-settings`.
#[derive(Debug, Clone, Deserialize)]
pub struct PutToolPolicySettingsBody {
    pub mode: ToolPolicyModeDto,
    pub fail_mode: FailModeDto,
    /// The webhook opt-in list (SMA-856). Absent and `null` keep the stored list. A list
    /// replaces it, and `[]` clears it.
    #[serde(default)]
    pub webhooks: Option<Vec<String>>,
    /// The judge opt-in (SMA-857). Absent and `null` keep the stored flag. A boolean replaces it.
    #[serde(default)]
    pub judge: Option<bool>,
}

/// Query of the two `GET` set routes.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct PolicySetVersionQuery {
    pub version: Option<u64>,
}

// --- the model registry (SMA-986 Task 13) ---------------------------------------------------------

/// Body of `PUT /v1/{level}/{id}/model-credentials/{name}`. `secret` is the clear vendor key of a
/// NEW credential. `Debug` is written by hand and never prints it (A1).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutModelCredentialBody {
    /// Rename: the id of the credential that this name now belongs to.
    #[serde(default)]
    pub id: Option<String>,
    pub provider: String,
    #[serde(default)]
    pub base_url: Option<String>,
    pub state: String,
    #[serde(default)]
    pub secret: Option<String>,
}

impl std::fmt::Debug for PutModelCredentialBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PutModelCredentialBody")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("state", &self.state)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Body of `PUT /v1/{level}/{id}/model-credentials/{name}/secret`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceModelCredentialSecretBody {
    pub secret: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub clear_base_url: bool,
}

impl std::fmt::Debug for ReplaceModelCredentialSecretBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaceModelCredentialSecretBody")
            .field("secret", &"<redacted>")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("clear_base_url", &self.clear_base_url)
            .finish()
    }
}

/// Query of `GET /v1/model-credentials/reseal-candidates`.
#[derive(Debug, Clone, Deserialize)]
pub struct ResealCandidatesQuery {
    /// The `next_cursor` of the last page.
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

/// Body of `PUT /v1/model-credentials/{credential_id}/sealed-secret`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResealModelCredentialBody {
    pub scope_prn: String,
    pub expected_generation: i64,
    /// 16 hex characters.
    pub expected_key_id: String,
    /// Base64 (the standard alphabet, with padding).
    pub sealed_blob: String,
}

impl std::fmt::Debug for ResealModelCredentialBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResealModelCredentialBody")
            .field("scope_prn", &self.scope_prn)
            .field("expected_generation", &self.expected_generation)
            .field("expected_key_id", &self.expected_key_id)
            .field("sealed_blob", &"<redacted>")
            .finish()
    }
}

/// The prices of a model: decimal text in USD for each million tokens, or absent.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPricesBody {
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub cache_read: Option<String>,
    #[serde(default)]
    pub cache_write: Option<String>,
}

/// Body of `PUT /v1/{level}/{id}/models/{name}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutModelBody {
    pub credential_id: String,
    pub vendor_model: String,
    pub state: String,
    pub max_output_tokens: u32,
    pub context_window_tokens: u32,
    #[serde(default)]
    pub prices: Option<ModelPricesBody>,
    /// `chat_completions`, `responses` or `both`. Absent or `null` keeps the stored value.
    #[serde(default)]
    pub api_support: Option<String>,
    /// Ask for usage in chat streams (SMA-1124). Absent or `null` keeps the stored value.
    #[serde(default)]
    pub ask_stream_usage: Option<bool>,
}
