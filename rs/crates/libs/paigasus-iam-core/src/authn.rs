// SPDX-License-Identifier: Apache-2.0

//! Core authentication domain types for OIDC BYO-IdP login (SMA-443, M2). Pure data +
//! parsing — no I/O, no JWT/JWKS handling (that lives in the service's adapters, ADR-0005).

use crate::api_key::ApiKeyId;
use crate::authz::model::RoleGrantRef;
use crate::ports::MembershipRecord;
use crate::principal::{PrincipalKind, PrincipalStatus};
use crate::value::{DomainError, PrincipalId};
use chrono::{DateTime, Utc};
use std::fmt;
use uuid::Uuid;

/// A validated OIDC issuer URL. Compared byte-for-byte against the value configured for the
/// tenant — no normalization, since IdPs are inconsistent about trailing slashes and a
/// mismatch there is exactly the kind of ambiguity we want callers to catch (spec §3.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Issuer(String);

impl Issuer {
    /// Parses and validates an issuer string: trims surrounding whitespace, then requires an
    /// `https://` scheme, a non-empty host, no fragment (`#`), and no interior whitespace. This
    /// is deliberately a "parse-lite" check (no URL crate) — full URL semantics aren't needed
    /// for an exact-match comparison key.
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        let bad = || DomainError::InvalidIssuer(raw.to_string());
        let trimmed = raw.trim();
        let rest = trimmed.strip_prefix("https://").ok_or_else(bad)?;
        if rest.contains('#') || trimmed.contains(char::is_whitespace) {
            return Err(bad());
        }
        let host = rest.split_once('/').map_or(rest, |(host, _)| host);
        if host.is_empty() {
            return Err(bad());
        }
        Ok(Issuer(trimmed.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Issuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which `Authorization` scheme presented an access token (SMA-700). The validator's key-binding
/// rule depends on it (spec § 4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenScheme {
    /// `Authorization: Bearer`. A token bound to a key is refused (SMA-690 D9, SMA-700 D7).
    Bearer,
    /// The DPoP scheme (RFC 9449). The token must carry `cnf.jkt` and no certificate binding.
    Dpop,
}

/// The RFC 7638 thumbprint of the key that a token is bound to: the token's `cnf.jkt` claim
/// (RFC 9449 § 6.1), as the base64url string the token carries. `Debug` does not print the value,
/// so a log line that prints a `ValidatedClaims` cannot carry it (SMA-700 § 4.8).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Jkt(String);

impl Jkt {
    #[must_use]
    pub fn new(thumbprint: impl Into<String>) -> Self {
        Jkt(thumbprint.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Jkt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Jkt(..)")
    }
}

/// Whether the IdP vouches for the email of a token (SMA-930 § 8.1). No issuer setting changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailVerification {
    /// The token says `email_verified` is true.
    Verified,
    /// The claim is present with any other value, `null` included.
    NotVerified,
    /// The claim is absent.
    Unknown,
}

/// The email claim of the access token that authenticated a request, and whether the IdP vouches
/// for it (SMA-974). Accept of an invite link reads it from the credential. `Debug` does not
/// print the email, so a log line that prints a credential cannot carry it.
#[derive(Clone, PartialEq)]
pub struct TokenEmail {
    pub email: Option<String>,
    pub verification: EmailVerification,
}

impl TokenEmail {
    /// No email claim and no statement about it.
    #[must_use]
    pub fn absent() -> Self {
        TokenEmail {
            email: None,
            verification: EmailVerification::Unknown,
        }
    }
}

impl fmt::Debug for TokenEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenEmail")
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("verification", &self.verification)
            .finish()
    }
}

/// The claims extracted from a verified access token, after signature/expiry/audience checks
/// have already passed (spec §3.2). Optional profile fields are best-effort — the IdP may
/// omit any of them.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedClaims {
    pub issuer: Issuer,
    pub subject: String,
    pub audiences: Vec<String>,
    pub expires_at: DateTime<Utc>,
    pub email: Option<String>,
    /// Whether the IdP vouches for `email` (SMA-930 § 8.1). The validator computes it.
    pub email_verification: EmailVerification,
    pub name: Option<String>,
    pub locale: Option<String>,
    pub zoneinfo: Option<String>,
    /// The `cnf.jkt` of the token. `Some` only on the `Dpop` scheme (SMA-700 § 4.3); always
    /// `None` on the `Bearer` scheme, which refuses a bound token.
    pub key_binding: Option<Jkt>,
    /// The OAuth client (authorized party) of a proved access token (SMA-954), or `None` when the
    /// token does not prove one. The validator computes it; the value is not a secret.
    pub authorized_party: Option<String>,
}

/// The credential that authenticated a request: either a validated OIDC token (M2) or an
/// API key (M4, Task 19 wires the producer — every principal this crate's consumers build
/// today is still `Oidc`). Modeled as an enum rather than optional flat fields because the
/// two credential kinds carry genuinely different data (an OIDC subject has no equivalent
/// for an API key, and vice versa) — a shared flat shape would let callers read a
/// `subject`/`issuer` that never meaningfully applied to an `ApiKey`-authenticated request.
#[derive(Clone, PartialEq)]
pub enum Credential {
    Oidc {
        issuer: Issuer,
        subject: String,
        expires_at: DateTime<Utc>,
        /// The OAuth client of the token (SMA-954). `None` when the token does not prove one.
        authorized_party: Option<String>,
        /// The email claim of the token and its verification (SMA-974).
        email: TokenEmail,
    },
    ApiKey {
        key_id: ApiKeyId,
        expires_at: Option<DateTime<Utc>>,
        /// The PRN of the key's tenancy scope node — authz scopes the key's actions to this
        /// subtree. Carried through introspection so the gateway can authorize against it; a
        /// non-secret string (safe to serialize/log), unlike the key's secret/hash.
        scope_prn: String,
        /// The display prefix of the key, never the token (SMA-1121). Empty for a cached entry
        /// that an older version wrote.
        key_prefix: String,
        /// The name of the service account (SMA-1121). Empty when IAM could not read it. Do not
        /// write it to a log or an audit row.
        principal_name: String,
    },
}

/// What a manual `Debug` prints for a display name (SMA-1121): only whether there is one.
#[must_use]
pub fn redacted_name(name: &str) -> &'static str {
    if name.is_empty() { "" } else { "<redacted>" }
}

/// Manual, so that no `{:?}` of a credential, or of a value that holds one, prints the name of a
/// service account. Each field is named here, so a new field does not compile until it has a line.
impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Credential::Oidc {
                issuer,
                subject,
                expires_at,
                authorized_party,
                email,
            } => f
                .debug_struct("Oidc")
                .field("issuer", issuer)
                .field("subject", subject)
                .field("expires_at", expires_at)
                .field("authorized_party", authorized_party)
                .field("email", email)
                .finish(),
            Credential::ApiKey {
                key_id,
                expires_at,
                scope_prn,
                key_prefix,
                principal_name,
            } => f
                .debug_struct("ApiKey")
                .field("key_id", key_id)
                .field("expires_at", expires_at)
                .field("scope_prn", scope_prn)
                .field("key_prefix", key_prefix)
                .field("principal_name", &redacted_name(principal_name))
                .finish(),
        }
    }
}

/// A principal resolved from a validated credential: the local identity plus the
/// credential that authenticated this request.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthnPrincipal {
    pub principal_id: PrincipalId,
    pub kind: PrincipalKind,
    pub status: PrincipalStatus,
    pub credential: Credential,
}

impl AuthnPrincipal {
    /// The credential's expiry, when it has one — `Oidc` always does (the token's `exp`
    /// claim); `ApiKey` only if the key itself was minted with an expiry.
    #[must_use]
    pub fn expires_at(&self) -> Option<DateTime<Utc>> {
        match &self.credential {
            Credential::Oidc { expires_at, .. } => Some(*expires_at),
            Credential::ApiKey { expires_at, .. } => *expires_at,
        }
    }

    /// The OIDC issuer that authenticated this request — `None` for an `ApiKey` credential
    /// (API keys have no issuer).
    #[must_use]
    pub fn issuer(&self) -> Option<&Issuer> {
        match &self.credential {
            Credential::Oidc { issuer, .. } => Some(issuer),
            Credential::ApiKey { .. } => None,
        }
    }

    /// The OIDC subject that authenticated this request — `None` for an `ApiKey` credential
    /// (API keys have no subject).
    #[must_use]
    pub fn subject(&self) -> Option<&str> {
        match &self.credential {
            Credential::Oidc { subject, .. } => Some(subject.as_str()),
            Credential::ApiKey { .. } => None,
        }
    }
}

/// The full authorization context for a request: the authenticated principal plus the
/// tenancy memberships and role grants it carries.
///
/// `role_grants` carries the principal's own role grants, sorted by `(scope_prn, role_key)`
/// (SMA-633). The OIDC `Introspect` path populates it; `IntrospectApiKey` leaves it empty by
/// decision (SMA-633 D2), so a reader must not treat an empty list from an API-key
/// introspection as "this service account holds no grants".
#[derive(Debug, Clone, PartialEq)]
pub struct PrincipalContext {
    pub principal: AuthnPrincipal,
    pub memberships: Vec<MembershipRecord>,
    pub role_grants: Vec<RoleGrantRef>,
}

/// A persisted link between a principal and one external IdP identity (issuer, subject).
/// A principal may accumulate one per IdP it has authenticated through.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalIdentity {
    pub id: Uuid,
    pub principal_id: PrincipalId,
    pub issuer: Issuer,
    pub subject: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Why a presented token was rejected. Detail only — never surfaced in `AuthnError`'s
/// `Display` (no token/claim material in logs); useful for tests and internal diagnostics
/// via `Debug` (spec §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenDefect {
    Malformed,
    UnsupportedAlg,
    UnknownKid,
    BadSignature,
    Expired,
    NotYetValid,
    IssuerNotConfigured,
    AudienceMismatch,
    Oversized,
    /// The verified token is not an access token, or it does not carry a claim that the issuer
    /// configuration requires of an access token. Three checks give this defect: a payload `typ`
    /// of a Keycloak ID token or logout token, or a back-channel logout marker (SMA-686); a claim
    /// named in the issuer's `id_token_marker_claims` (SMA-703); a missing claim named in the
    /// issuer's `access_token_required_claims` (SMA-731).
    NotAnAccessToken,
    /// The token is bound to a key: it has a `cnf` claim (RFC 7800), or a Keycloak payload
    /// `typ` of `DPoP`. IAM cannot check the binding, so it does not accept the token as a
    /// bearer token (SMA-690).
    SenderConstrained,
    /// The `Dpop` scheme with a token that has no `cnf.jkt`, or that is also bound to a
    /// certificate (`cnf.x5t#S256`, RFC 8705). SMA-700 § 4.3.
    NotKeyBound,
}

/// Why just-in-time provisioning of a new identity failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisioningDefect {
    MissingEmail,
    EmailConflict,
}

/// The largest DPoP proof, in bytes, that IAM accepts (SMA-700 § 4.1, § 4.4). A larger proof is
/// `ProofDefect::Malformed`. Only IAM uses this value. The gateway does not depend on this crate
/// and does not limit the size of the proof. It forwards a proof of any size, and IAM refuses a
/// proof over the limit as `Malformed`.
pub const MAX_PROOF_BYTES: usize = 8192;

/// Why a DPoP proof was refused (SMA-700 § 4.4, § 4.8): one variant for each check. Every defect
/// has the one wire reason `invalid-dpop-proof` (D9). `as_str` is the static name that a refusal
/// log line carries; the line never carries the proof, the token, the `jti` or the `jkt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProofDefect {
    /// No proof (an empty `proof`, or no `dpop` metadata on the follow-up).
    Missing,
    /// Too large, not three base64url parts, not a JSON object, a repeated member, or a missing or
    /// wrong-typed claim (checks 1, 2 and 7), or a bad forwarded request (§ 4.8).
    Malformed,
    Typ,
    Alg,
    Jwk,
    Signature,
    Htm,
    Htu,
    Iat,
    Ath,
    Thumbprint,
    Replayed,
    /// The `IsAuthorized` follow-up ticket is unknown, used, expired, for other proof bytes, or the
    /// follow-up is not a self-query (§ 4.8).
    FollowUp,
}

impl ProofDefect {
    /// Every variant, for exhaustive tests and the log-name check.
    pub const ALL: [ProofDefect; 13] = [
        ProofDefect::Missing,
        ProofDefect::Malformed,
        ProofDefect::Typ,
        ProofDefect::Alg,
        ProofDefect::Jwk,
        ProofDefect::Signature,
        ProofDefect::Htm,
        ProofDefect::Htu,
        ProofDefect::Iat,
        ProofDefect::Ath,
        ProofDefect::Thumbprint,
        ProofDefect::Replayed,
        ProofDefect::FollowUp,
    ];

    /// The static defect name of a refusal log line.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ProofDefect::Missing => "missing",
            ProofDefect::Malformed => "malformed",
            ProofDefect::Typ => "typ",
            ProofDefect::Alg => "alg",
            ProofDefect::Jwk => "jwk",
            ProofDefect::Signature => "signature",
            ProofDefect::Htm => "htm",
            ProofDefect::Htu => "htu",
            ProofDefect::Iat => "iat",
            ProofDefect::Ath => "ath",
            ProofDefect::Thumbprint => "thumbprint",
            ProofDefect::Replayed => "replayed",
            ProofDefect::FollowUp => "follow_up",
        }
    }
}

/// Authentication use-case errors. `Display` never includes token or claim values —
/// `TokenDefect`/`ProvisioningDefect` detail is exposed only through `{:?}` for logs/tests.
#[derive(Debug, thiserror::Error)]
pub enum AuthnError {
    #[error("invalid token: {0:?}")]
    InvalidToken(TokenDefect),
    #[error("identity not provisioned")]
    IdentityNotProvisioned,
    #[error("provisioning failed: {0:?}")]
    ProvisioningFailed(ProvisioningDefect),
    #[error("principal inactive")]
    PrincipalInactive,
    #[error("authentication backend unavailable")]
    Unavailable,
    /// A DPoP proof failed a check (SMA-700). gRPC `Unauthenticated`, reason `invalid-dpop-proof`.
    #[error("invalid DPoP proof: {0:?}")]
    InvalidDpopProof(ProofDefect),
    /// The replay store refused the proof because a key or subject quota is full (SMA-700 D10).
    /// gRPC `ResourceExhausted`, reason `dpop-quota-exceeded`, with `RetryInfo`.
    #[error("DPoP proof quota exceeded")]
    DpopQuotaExceeded { retry_after_secs: u32 },
    #[error("backend error")]
    Backend(#[from] Box<dyn std::error::Error + Send + Sync>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid() -> PrincipalId {
        let uuid = Uuid::parse_str("0192f1c0-0000-7000-8000-000000000009").unwrap();
        PrincipalId::from_prn(paigasus_kernel::Prn::build("iam", "", None, "principal", uuid).unwrap())
    }

    #[test]
    fn api_key_principal_has_no_issuer() {
        let p = AuthnPrincipal {
            principal_id: pid(),
            kind: PrincipalKind::ServiceAccount,
            status: PrincipalStatus::Active,
            credential: Credential::ApiKey {
                key_id: ApiKeyId::from_uuid(Uuid::from_u128(1)),
                expires_at: None,
                scope_prn: "prn:pgs:iam:::organization/0192f1c0-0000-7000-8000-000000000500".to_string(),
                key_prefix: "pgs_sk_0190a1b2".to_string(),
                principal_name: "ci-runner".to_string(),
            },
        };
        assert!(p.issuer().is_none());
        assert!(p.subject().is_none());
        assert_eq!(p.expires_at(), None);
    }

    #[test]
    fn oidc_principal_exposes_issuer_subject_and_expiry() {
        let issuer = Issuer::parse("https://idp.example.com").unwrap();
        let expires_at = Utc::now();
        let p = AuthnPrincipal {
            principal_id: pid(),
            kind: PrincipalKind::User,
            status: PrincipalStatus::Active,
            credential: Credential::Oidc {
                issuer: issuer.clone(),
                subject: "sub-1".to_string(),
                expires_at,
                authorized_party: None,
                email: TokenEmail::absent(),
            },
        };
        assert_eq!(p.issuer(), Some(&issuer));
        assert_eq!(p.subject(), Some("sub-1"));
        assert_eq!(p.expires_at(), Some(expires_at));
    }

    #[test]
    fn issuer_accepts_https_urls_verbatim() {
        let i = Issuer::parse("https://idp.example.com/realms/acme").unwrap();
        assert_eq!(i.as_str(), "https://idp.example.com/realms/acme");
        // No normalization: trailing slash is a DIFFERENT issuer (exact-match rule, spec §3.1).
        let j = Issuer::parse("https://idp.example.com/realms/acme/").unwrap();
        assert_ne!(i, j);
    }

    #[test]
    fn issuer_rejects_non_https_fragments_and_garbage() {
        for bad in ["", "http://idp.example.com", "idp.example.com", "https://", "https://idp.example.com/#frag", "not a url"] {
            assert!(Issuer::parse(bad).is_err(), "expected {bad:?} rejected");
        }
    }

    #[test]
    fn issuer_rejects_interior_whitespace() {
        // The whitespace check must catch spaces/tabs INSIDE the trimmed string — both in
        // the host and in the path — not just the surrounding padding `parse` trims away.
        for bad in ["https://idp.example .com", "https://idp.example.com/realms acme", "https://idp.example.com/realms\tacme"] {
            assert!(Issuer::parse(bad).is_err(), "expected {bad:?} rejected");
        }
    }

    #[test]
    fn jkt_debug_never_prints_the_thumbprint() {
        // SMA-700 § 4.8: logs never contain the jkt. A `{:?}` of a `ValidatedClaims` must not leak it.
        let jkt = Jkt::new("0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I");
        assert_eq!(format!("{jkt:?}"), "Jkt(..)");
        assert_eq!(jkt.as_str(), "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I");
    }

    #[test]
    fn every_proof_defect_has_one_distinct_static_name() {
        let names: std::collections::HashSet<&str> = ProofDefect::ALL.iter().map(|d| d.as_str()).collect();
        assert_eq!(names.len(), ProofDefect::ALL.len(), "two defects share a log name");
        // Exhaustiveness guard: no wildcard arm, so a new variant must be added to ALL by hand.
        for defect in ProofDefect::ALL {
            match defect {
                ProofDefect::Missing
                | ProofDefect::Malformed
                | ProofDefect::Typ
                | ProofDefect::Alg
                | ProofDefect::Jwk
                | ProofDefect::Signature
                | ProofDefect::Htm
                | ProofDefect::Htu
                | ProofDefect::Iat
                | ProofDefect::Ath
                | ProofDefect::Thumbprint
                | ProofDefect::Replayed
                | ProofDefect::FollowUp => {}
            }
        }
    }

    #[test]
    fn the_new_authn_errors_display_no_detail() {
        assert_eq!(AuthnError::DpopQuotaExceeded { retry_after_secs: 7 }.to_string(), "DPoP proof quota exceeded");
        assert_eq!(AuthnError::InvalidDpopProof(ProofDefect::Htu).to_string(), "invalid DPoP proof: Htu");
    }

    /// SMA-1121: a `{:?}` of a resolved credential, or of a value that holds one, has no name.
    #[test]
    fn debug_never_prints_the_service_account_name() {
        let credential = Credential::ApiKey {
            key_id: ApiKeyId::from_uuid(Uuid::from_u128(1)),
            expires_at: None,
            scope_prn: "scope".to_string(),
            key_prefix: "pgs_sk_0190a1b2".to_string(),
            principal_name: "MARKER-name".to_string(),
        };
        let principal = AuthnPrincipal {
            principal_id: pid(),
            kind: PrincipalKind::ServiceAccount,
            status: PrincipalStatus::Active,
            credential: credential.clone(),
        };
        let context = PrincipalContext {
            principal: principal.clone(),
            memberships: Vec::new(),
            role_grants: Vec::new(),
        };
        for text in [format!("{credential:?}"), format!("{principal:?}"), format!("{context:#?}")] {
            assert!(!text.contains("MARKER"), "{text}");
            assert!(text.contains("<redacted>") && text.contains("pgs_sk_0190a1b2"), "{text}");
        }
    }
}
