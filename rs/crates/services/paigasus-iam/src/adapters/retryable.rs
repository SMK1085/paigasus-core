// SPDX-License-Identifier: Apache-2.0

//! IAM's error → [`Retryable`] mappings, in ONE place so the HTTP and gRPC surfaces cannot
//! disagree about whether the same error is worth retrying (spec D4).

use paigasus_iam_core::AuthnError;
use paigasus_observability::Retryable;

use crate::application::error::{ErrorClass, TenancyError};

/// Most `TenancyError` classes are client-actionable failures, so `No`. `Internal` absorbs
/// `RepositoryError::Backend` alongside genuine bugs with the source erased at conversion — so it
/// is honestly `Unknown`, not a confident `No`. SMA-774 adds three classes: `Exhausted` (a full
/// compiler semaphore) passes on a later try, so `Yes`; `Unavailable` (a compiler crash or
/// timeout) may or may not, so `Unknown`; `Aborted` (a stale expected value) fails again until
/// the caller reads the new value, so `No`.
///
/// An error with a `retry_after` changed nothing and can pass later, so it is `Yes` in each class
/// (SMA-1120).
pub(crate) fn tenancy_retryable(err: &TenancyError) -> Retryable {
    if err.retry_after().is_some() {
        return Retryable::Yes;
    }
    match err.class() {
        ErrorClass::Exhausted => Retryable::Yes,
        ErrorClass::Internal | ErrorClass::Unavailable => Retryable::Unknown,
        ErrorClass::Validation | ErrorClass::NotFound | ErrorClass::Conflict | ErrorClass::Precondition | ErrorClass::Forbidden | ErrorClass::Aborted | ErrorClass::Gone => Retryable::No,
    }
}

/// `Unavailable` names a transient dependency failure, and `DpopQuotaExceeded` a rate limit of one
/// client (SMA-700 D10). `Backend` is `Unknown` for the same reason `TenancyError::Internal` is.
pub(crate) fn authn_retryable(err: &AuthnError) -> Retryable {
    match err {
        AuthnError::Unavailable | AuthnError::DpopQuotaExceeded { .. } => Retryable::Yes,
        AuthnError::Backend(_) => Retryable::Unknown,
        AuthnError::InvalidToken(_) | AuthnError::IdentityNotProvisioned | AuthnError::ProvisioningFailed(_) | AuthnError::PrincipalInactive | AuthnError::InvalidDpopProof(_) => Retryable::No,
    }
}

/// Test-only fixtures shared across this crate's test modules — `pub(crate)` (rather than
/// private inside a single `mod tests`) so both this file's own tests AND
/// `adapters::http::authn`'s test module can drive the exhaustive `AuthnError` list off the
/// SAME function rather than each keeping its own copy that could silently drift apart.
#[cfg(test)]
pub(crate) mod tests_support {
    use paigasus_iam_core::AuthnError;

    /// `AuthnError` lives in `paigasus-iam-core`, so a `cfg(test)` `EnumIter` derive there would
    /// NOT be visible when THIS crate's tests compile. The exhaustive `match` below is NOT the
    /// dependency-free equivalent of `EnumIter` — it only guarantees a compile error when a new
    /// variant is added upstream (the wildcard-free match below forces every arm to be named
    /// here); nothing forces that new variant into the `all` vec itself, so a variant added and
    /// matched but never pushed onto `all` would compile clean and silently escape this list.
    pub(crate) fn all_authn_errors() -> Vec<AuthnError> {
        use paigasus_iam_core::{ProvisioningDefect, TokenDefect};
        let all = vec![
            AuthnError::InvalidToken(TokenDefect::Malformed),
            AuthnError::IdentityNotProvisioned,
            AuthnError::ProvisioningFailed(ProvisioningDefect::MissingEmail),
            AuthnError::PrincipalInactive,
            AuthnError::Unavailable,
            AuthnError::InvalidDpopProof(paigasus_iam_core::ProofDefect::Malformed),
            AuthnError::DpopQuotaExceeded { retry_after_secs: 1 },
            AuthnError::Backend("x".into()),
        ];
        // Exhaustiveness guard: no wildcard arm, so a new variant is a compile error here.
        for e in &all {
            match e {
                AuthnError::InvalidToken(_)
                | AuthnError::IdentityNotProvisioned
                | AuthnError::ProvisioningFailed(_)
                | AuthnError::PrincipalInactive
                | AuthnError::Unavailable
                | AuthnError::InvalidDpopProof(_)
                | AuthnError::DpopQuotaExceeded { .. }
                | AuthnError::Backend(_) => {}
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::all_authn_errors;
    use super::*;
    use crate::application::error::{ErrorClass, TenancyError};
    use paigasus_iam_core::AuthnError;
    use paigasus_observability::Retryable;
    use strum::IntoEnumIterator;

    /// D4: every `TenancyError` is a client-actionable failure except `Internal`, which erases
    /// whether its source was a Postgres blip or a bug. SMA-774: a busy compiler is retryable, and
    /// an unavailable compiler is `Unknown`, like `Internal`.
    #[test]
    fn every_tenancy_error_maps_to_no_except_internal_and_the_compiler() {
        for err in TenancyError::iter() {
            let want = match err.class() {
                _ if err == TenancyError::PlatformAccessBusy => Retryable::Yes,
                ErrorClass::Internal | ErrorClass::Unavailable => Retryable::Unknown,
                ErrorClass::Exhausted => Retryable::Yes,
                _ => Retryable::No,
            };
            assert_eq!(tenancy_retryable(&err), want, "{err:?}");
        }
        assert_eq!(tenancy_retryable(&TenancyError::ToolPolicyCompilerBusy), Retryable::Yes);
        assert_eq!(tenancy_retryable(&TenancyError::ToolPolicyVersionConflict), Retryable::No);
        assert_eq!(tenancy_retryable(&TenancyError::ToolPolicyModeTransitionInvalid), Retryable::No);
        assert_eq!(tenancy_retryable(&TenancyError::ToolPolicyHeldNotAcceptable), Retryable::No);
    }

    /// SMA-700 D10: a quota hit is a rate limit, so it is retryable like `Unavailable`. A bad proof
    /// is not: the same proof can never pass.
    #[test]
    fn only_unavailable_and_the_dpop_quota_are_retryable() {
        for err in all_authn_errors() {
            let want = match &err {
                AuthnError::Unavailable | AuthnError::DpopQuotaExceeded { .. } => Retryable::Yes,
                AuthnError::Backend(_) => Retryable::Unknown,
                _ => Retryable::No,
            };
            assert_eq!(authn_retryable(&err), want, "{err:?}");
        }
    }
}
