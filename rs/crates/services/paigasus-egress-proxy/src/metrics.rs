// SPDX-License-Identifier: Apache-2.0

//! The metrics of the sidecar (spec §8.10). The names live in `paigasus_observability::names`.
//! No label holds an org, a principal, a host or a credential id.

use paigasus_egress_core::{CredentialState, Outcome};
use paigasus_observability::names::{
    AGENT_HOST_EGRESS_CREDENTIALS, AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL, AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL, AGENT_HOST_EGRESS_REFRESHES_TOTAL,
    AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL, AGENT_HOST_EGRESS_REQUESTS_TOTAL, AGENT_HOST_EGRESS_RUNS_REGISTERED,
};

use crate::bindings::Skip;

/// The `outcome` label values of `AGENT_HOST_EGRESS_REFRESHES_TOTAL` (spec delta 2).
pub const REFRESH_OUTCOMES: [&str; 5] = ["ok", "reused", "invalid_grant", "error", "commit_failed"];

/// The `reason` label of `AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationFailure {
    Refused,
    Capacity,
    StoreUnavailable,
    BadRequest,
    Internal,
}

impl RegistrationFailure {
    pub const ALL: [RegistrationFailure; 5] = [Self::Refused, Self::Capacity, Self::StoreUnavailable, Self::BadRequest, Self::Internal];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Capacity => "capacity",
            Self::StoreUnavailable => "store_unavailable",
            Self::BadRequest => "bad_request",
            Self::Internal => "internal",
        }
    }
}

/// Set every counter series to 0, so that `increase()` sees the first event.
pub fn prime_all() {
    for outcome in Outcome::ALL {
        metrics::counter!(AGENT_HOST_EGRESS_REQUESTS_TOTAL, "outcome" => outcome.as_str()).increment(0);
    }
    for skip in Skip::ALL {
        metrics::counter!(AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL, "reason" => skip.as_str()).increment(0);
    }
    for outcome in REFRESH_OUTCOMES {
        metrics::counter!(AGENT_HOST_EGRESS_REFRESHES_TOTAL, "outcome" => outcome).increment(0);
    }
    for reason in RegistrationFailure::ALL {
        metrics::counter!(AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL, "reason" => reason.as_str()).increment(0);
    }
    metrics::counter!(AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL).increment(0);
}

pub fn request(outcome: Outcome) {
    metrics::counter!(AGENT_HOST_EGRESS_REQUESTS_TOTAL, "outcome" => outcome.as_str()).increment(1);
}

pub fn credential_skipped(skip: Skip) {
    metrics::counter!(AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL, "reason" => skip.as_str()).increment(1);
}

/// `outcome` is one of [`REFRESH_OUTCOMES`].
pub fn refresh(outcome: &'static str) {
    debug_assert!(REFRESH_OUTCOMES.contains(&outcome), "an unknown refresh outcome");
    metrics::counter!(AGENT_HOST_EGRESS_REFRESHES_TOTAL, "outcome" => outcome).increment(1);
}

pub fn runs_registered(count: usize) {
    metrics::gauge!(AGENT_HOST_EGRESS_RUNS_REGISTERED).set(count as f64);
}

pub fn registration_failure(reason: RegistrationFailure) {
    metrics::counter!(AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL, "reason" => reason.as_str()).increment(1);
}

pub fn credentials(state: CredentialState, count: i64) {
    metrics::gauge!(AGENT_HOST_EGRESS_CREDENTIALS, "state" => state.as_str()).set(count as f64);
}

pub fn log_lines_dropped(count: u64) {
    metrics::counter!(AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL).increment(count);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn prime_all_sets_every_counter_series_to_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_all);
        let snap = snapshotter.snapshot().into_vec();
        let count = |name: &str| snap.iter().filter(|(k, _, _, v)| k.key().name() == name && matches!(v, DebugValue::Counter(0))).count();
        assert_eq!(count(AGENT_HOST_EGRESS_REQUESTS_TOTAL), Outcome::ALL.len());
        assert_eq!(count(AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL), 3);
        assert_eq!(count(AGENT_HOST_EGRESS_REFRESHES_TOTAL), 5);
        assert_eq!(count(AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL), 5);
        assert_eq!(count(AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL), 1);
        assert_eq!(snap.len(), Outcome::ALL.len() + 14, "priming sets no gauge");
    }
}
