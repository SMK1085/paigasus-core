// SPDX-License-Identifier: Apache-2.0

//! The invitation of a person by email, before the first login (SMA-930).
//!
//! An invitation holds an email, a tenancy node and a role. It works only at the first login of
//! a person whose email matches. The state of an invitation is not stored: [`Invitation::state`]
//! computes it at read time. Only a failure reason is stored.

use crate::tenancy::TenancyNodeRef;
use crate::value::{Email, PrincipalId};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use std::fmt;
use uuid::Uuid;

/// An invitation is valid for this number of days after `created_at`.
pub const INVITATION_TTL_DAYS: i64 = 14;

/// A row stays in the list for this number of days after it expired. Then it is deleted.
pub const INVITATION_RETENTION_DAYS: i64 = 30;

/// Why the first login did not apply an invitation (spec 8.3). `UserExists` is never stored: it
/// is computed when a user has the email (spec 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationFailure {
    EmailNotVerified,
    EmailVerificationUnknown,
    NodeArchived,
    InviterNotPermitted,
    Internal,
    UserExists,
}

impl InvitationFailure {
    /// The snake_case key that the `failure` column stores.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EmailNotVerified => "email_not_verified",
            Self::EmailVerificationUnknown => "email_verification_unknown",
            Self::NodeArchived => "node_archived",
            Self::InviterNotPermitted => "inviter_not_permitted",
            Self::Internal => "internal",
            Self::UserExists => "user_exists",
        }
    }

    /// The inverse of [`InvitationFailure::as_str`]. An unknown key gives `None`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "email_not_verified" => Self::EmailNotVerified,
            "email_verification_unknown" => Self::EmailVerificationUnknown,
            "node_archived" => Self::NodeArchived,
            "inviter_not_permitted" => Self::InviterNotPermitted,
            "internal" => Self::Internal,
            "user_exists" => Self::UserExists,
            _ => return None,
        })
    }
}

/// The state of an invitation at one time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationState {
    Pending,
    Expired,
    Failed(InvitationFailure),
}

/// The domain prefix of the link hash. The link hash never equals the API key hash of the same
/// bytes, because the HMAC input starts with this prefix.
pub const INVITATION_LINK_HASH_PREFIX: &[u8] = b"invitation-link:";

/// The number of base64url characters of a link token (32 bytes without padding).
const LINK_TOKEN_CHARS: usize = 43;

/// The secret of an invite link: 32 random bytes as 43 base64url characters. `Debug` prints
/// `<redacted>`. It has no `Display` and no `Serialize`, so it cannot get into a log by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkToken(String);

impl LinkToken {
    /// Encodes the secret as URL-safe base64 without padding.
    #[must_use]
    pub fn from_secret(secret: [u8; 32]) -> Self {
        LinkToken(URL_SAFE_NO_PAD.encode(secret))
    }

    /// Accepts exactly the output of [`LinkToken::from_secret`]: 43 characters that decode to 32
    /// bytes. It does not trim and it does not accept another alphabet or padding.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() != LINK_TOKEN_CHARS {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(raw).ok()?;
        (bytes.len() == 32).then(|| LinkToken(raw.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The bytes that the hasher signs: [`INVITATION_LINK_HASH_PREFIX`] and the token text.
    #[must_use]
    pub fn hash_input(&self) -> Vec<u8> {
        let mut input = INVITATION_LINK_HASH_PREFIX.to_vec();
        input.extend_from_slice(self.0.as_bytes());
        input
    }
}

impl fmt::Debug for LinkToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LinkToken(<redacted>)")
    }
}

/// The stored hash of a link token. `Debug` prints `<redacted>`.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkHash(Vec<u8>);

impl LinkHash {
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        LinkHash(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for LinkHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LinkHash(<redacted>)")
    }
}

/// The current link of an invitation: its hash and the time that it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationLink {
    pub hash: LinkHash,
    pub created_at: DateTime<Utc>,
}

/// A stored invitation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub id: Uuid,
    pub email: Email,
    pub node: TenancyNodeRef,
    pub role_key: String,
    pub invited_by: PrincipalId,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub failure: Option<InvitationFailure>,
    pub link: Option<InvitationLink>,
}

impl Invitation {
    /// The state, in this order: a stored failure, then `UserExists` when a user has the email,
    /// then expired, then pending. An invitation expires at `expires_at` exactly.
    #[must_use]
    pub fn state(&self, user_exists: bool, now: DateTime<Utc>) -> InvitationState {
        if let Some(failure) = self.failure {
            InvitationState::Failed(failure)
        } else if user_exists {
            InvitationState::Failed(InvitationFailure::UserExists)
        } else if self.expires_at <= now {
            InvitationState::Expired
        } else {
            InvitationState::Pending
        }
    }
}

/// An invitation with the facts that the list needs to compute its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationView {
    pub invitation: Invitation,
    pub user_exists: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, TimeZone};
    use paigasus_kernel::Prn;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).unwrap()
    }

    fn invitation(failure: Option<InvitationFailure>) -> Invitation {
        let created_at = at(1_700_000_000);
        Invitation {
            id: Uuid::from_u128(1),
            email: Email::parse("anna@x.io").unwrap(),
            node: TenancyNodeRef::from_prn(Prn::build("iam", "", None, "organization", Uuid::from_u128(2)).unwrap()).unwrap(),
            role_key: "org_member".to_string(),
            invited_by: PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(3)).unwrap()),
            created_at,
            expires_at: created_at + TimeDelta::days(INVITATION_TTL_DAYS),
            failure,
            link: None,
        }
    }

    #[test]
    fn a_token_is_43_url_safe_characters() {
        let t = LinkToken::from_secret([0xff; 32]);
        assert_eq!(t.as_str().len(), 43);
        assert!(!t.as_str().contains(['+', '/', '=']));
    }

    #[test]
    fn parse_accepts_its_own_output_and_nothing_else() {
        let t = LinkToken::from_secret([7; 32]);
        assert_eq!(LinkToken::parse(t.as_str()), Some(t.clone()));
        let s = t.as_str();
        assert!(LinkToken::parse(&s[..42]).is_none());
        assert!(LinkToken::parse(&format!("{s}A")).is_none());
        assert!(LinkToken::parse(&format!("{s}.")).is_none());
        assert!(LinkToken::parse(&format!(" {s}")).is_none());
        assert!(LinkToken::parse(&format!("{s} ")).is_none());
        assert!(LinkToken::parse(&format!("+{}", &s[1..])).is_none());
        assert!(LinkToken::parse("").is_none());
    }

    #[test]
    fn the_hash_input_has_the_domain_prefix() {
        let t = LinkToken::from_secret([1; 32]);
        let input = t.hash_input();
        assert!(input.starts_with(b"invitation-link:"));
        assert!(input.ends_with(t.as_str().as_bytes()));
        assert_eq!(input.len(), 16 + 43);
    }

    #[test]
    fn the_debug_of_a_token_and_a_hash_holds_no_secret() {
        let t = LinkToken::from_secret([9; 32]);
        assert!(!format!("{t:?}").contains(t.as_str()));
        let h = LinkHash::new(vec![0xab, 0xcd, 0xef]);
        let text = format!("{h:?} {:?}", InvitationLink { hash: h.clone(), created_at: at(0) });
        assert!(!text.contains("abcdef") && !text.to_lowercase().contains("171, 205"));
        assert!(text.contains("<redacted>"));
    }

    #[test]
    fn an_invitation_expires_at_the_exact_time() {
        let inv = invitation(None);
        assert_eq!(inv.state(false, inv.expires_at), InvitationState::Expired);
        assert_eq!(inv.state(false, inv.expires_at - TimeDelta::microseconds(1)), InvitationState::Pending);
    }

    #[test]
    fn user_exists_comes_before_expired() {
        let expired = invitation(None);
        let now = expired.expires_at + TimeDelta::days(1);
        assert_eq!(expired.state(true, now), InvitationState::Failed(InvitationFailure::UserExists));
    }

    #[test]
    fn a_stored_failure_comes_first() {
        let failed = invitation(Some(InvitationFailure::EmailNotVerified));
        assert_eq!(failed.state(true, failed.created_at), InvitationState::Failed(InvitationFailure::EmailNotVerified));
        assert_eq!(
            failed.state(false, failed.expires_at + TimeDelta::days(1)),
            InvitationState::Failed(InvitationFailure::EmailNotVerified)
        );
    }

    #[test]
    fn failure_keys_round_trip_and_unknown_keys_give_none() {
        for f in [
            InvitationFailure::EmailNotVerified,
            InvitationFailure::EmailVerificationUnknown,
            InvitationFailure::NodeArchived,
            InvitationFailure::InviterNotPermitted,
            InvitationFailure::Internal,
            InvitationFailure::UserExists,
        ] {
            assert_eq!(InvitationFailure::parse(f.as_str()), Some(f));
        }
        assert_eq!(InvitationFailure::parse("Internal"), None);
        assert_eq!(InvitationFailure::parse(""), None);
    }
}
