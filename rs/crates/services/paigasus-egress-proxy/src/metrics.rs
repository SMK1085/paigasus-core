// SPDX-License-Identifier: Apache-2.0

//! The metrics of the sidecar (spec §8.10). The names live in `paigasus_observability::names`.
//! No label holds an org, a principal, a host or a credential id.

use paigasus_egress_core::{ControlErrorCode, CredentialState, Outcome};
use paigasus_observability::names::{
    AGENT_HOST_EGRESS_CREDENTIALS, AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL, AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS,
    AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS, AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL, AGENT_HOST_EGRESS_REFRESHES_TOTAL, AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL,
    AGENT_HOST_EGRESS_REQUESTS_TOTAL, AGENT_HOST_EGRESS_RUNS_REGISTERED, AGENT_HOST_EGRESS_SUSPENDED,
};

use crate::bindings::Skip;

/// The `outcome` label values of `AGENT_HOST_EGRESS_REFRESHES_TOTAL` (spec delta 2).
pub const REFRESH_OUTCOMES: [&str; 5] = ["ok", "reused", "invalid_grant", "error", "commit_failed"];
/// The refresh outcomes that are failures: the alert `AgentHostEgressRefreshFailures` reads them,
/// and each one sets the last-failure timestamp.
pub const REFRESH_FAILURES: [&str; 3] = ["invalid_grant", "error", "commit_failed"];

/// The `reason` values of `AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL`: the codes that
/// `RegisterRun` can answer. `seal_failed` is counted as `internal`.
pub const REGISTRATION_FAILURES: [ControlErrorCode; 5] = [
    ControlErrorCode::Refused,
    ControlErrorCode::Capacity,
    ControlErrorCode::StoreUnavailable,
    ControlErrorCode::BadRequest,
    ControlErrorCode::Internal,
];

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
    for reason in REGISTRATION_FAILURES {
        metrics::counter!(AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL, "reason" => reason.as_str()).increment(0);
    }
    metrics::counter!(AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL).increment(0);
    // 0 means "no failure in this process". A failure before the first scrape sets the time, and
    // the alerts read that time, because `increase()` cannot see a first sample above 0.
    metrics::gauge!(AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS).set(0.0);
    metrics::gauge!(AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS).set(0.0);
    // The suspension gauge starts at 0, so a scrape before the first change reads "not suspended".
    suspended(false);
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
    if REFRESH_FAILURES.contains(&outcome) {
        metrics::gauge!(AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS).set(unix_now());
    }
}

/// The Unix time in seconds.
fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

pub fn runs_registered(count: usize) {
    metrics::gauge!(AGENT_HOST_EGRESS_RUNS_REGISTERED).set(count as f64);
}

pub fn registration_failure(code: ControlErrorCode) {
    let reason = match code {
        ControlErrorCode::SealFailed => ControlErrorCode::Internal,
        other => other,
    };
    metrics::counter!(AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL, "reason" => reason.as_str()).increment(1);
    metrics::gauge!(AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS).set(unix_now());
}

pub fn credentials(state: CredentialState, count: i64) {
    metrics::gauge!(AGENT_HOST_EGRESS_CREDENTIALS, "state" => state.as_str()).set(count as f64);
}

/// 1 while every run is suspended, else 0. Called where the shared flag changes.
pub fn suspended(is_suspended: bool) {
    metrics::gauge!(AGENT_HOST_EGRESS_SUSPENDED).set(if is_suspended { 1.0 } else { 0.0 });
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
        assert_eq!(snap.len(), Outcome::ALL.len() + 17, "priming sets the suspension gauge, the two last-failure gauges and no other");
        for name in [
            AGENT_HOST_EGRESS_SUSPENDED,
            AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS,
            AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS,
        ] {
            let gauge = snap.iter().find(|(k, _, _, _)| k.key().name() == name).unwrap_or_else(|| panic!("{name} is primed"));
            assert!(matches!(gauge.3, DebugValue::Gauge(v) if v.into_inner() == 0.0), "{name} starts at 0");
        }
    }

    /// The value of the gauge `name`, if the snapshot holds it.
    fn gauge_of(recorder: &DebuggingRecorder, name: &str, record: impl FnOnce()) -> Option<f64> {
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(recorder, record);
        snapshotter.snapshot().into_vec().into_iter().find_map(|(k, _, _, v)| match v {
            DebugValue::Gauge(g) if k.key().name() == name => Some(g.into_inner()),
            _ => None,
        })
    }

    #[test]
    fn a_failure_sets_its_last_failure_timestamp() {
        let before = unix_now();
        for outcome in REFRESH_FAILURES {
            let at = gauge_of(&DebuggingRecorder::new(), AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS, || refresh(outcome));
            assert!(at.is_some_and(|t| t >= before), "{outcome} sets the refresh timestamp");
        }
        for outcome in ["ok", "reused"] {
            let at = gauge_of(&DebuggingRecorder::new(), AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS, || refresh(outcome));
            assert_eq!(at, None, "the healthy outcome {outcome} does not set it");
        }
        let at = gauge_of(&DebuggingRecorder::new(), AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS, || {
            registration_failure(ControlErrorCode::Refused);
        });
        assert!(at.is_some_and(|t| t >= before), "a registration failure sets the registration timestamp");
        assert!(REFRESH_FAILURES.iter().all(|o| REFRESH_OUTCOMES.contains(o)));
    }
}
