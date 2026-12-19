// SPDX-License-Identifier: Apache-2.0

//! The invitation of a person by email, before the first login (SMA-930).
//!
//! An invitation holds an email, a tenancy node and a role. It works only at the first login of
//! a person whose email matches. The state of an invitation is not stored: [`Invitation::state`]
//! computes it at read time. Only a failure reason is stored.

use crate::tenancy::TenancyNodeRef;
use crate::value::{Email, PrincipalId};
use chrono::{DateTime, Utc};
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
        }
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
