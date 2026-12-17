// SPDX-License-Identifier: Apache-2.0

//! The metrics of deferred tool call approvals (spec 6.15).
//!
//! Every counter of a resolution is incremented after the commit that wrote the resolution. A
//! commit that rolls back counts nothing. No label holds a token, an approval URL path, a tool
//! name or an argument.

use paigasus_agent_host_core::deferral::ResolutionOutcome;
use paigasus_observability::names;

/// The result label of the replies counter: how the reply endpoint answered a decision request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyResult {
    /// The decision is new and the store wrote it.
    Recorded,
    /// The same approver sent the same decision again.
    Repeated,
    /// The approval has another decision, or it ended.
    Closed,
    /// The approval expired before the decision.
    Expired,
    /// The caller is not the approver.
    Forbidden,
    /// The token does not name an approval.
    NotFound,
}

impl ReplyResult {
    /// Every result. The boot priming sets each one to 0.
    pub const ALL: [Self; 6] = [Self::Recorded, Self::Repeated, Self::Closed, Self::Expired, Self::Forbidden, Self::NotFound];

    /// The value of the `result` label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::Repeated => "repeated",
            Self::Closed => "closed",
            Self::Expired => "expired",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
        }
    }
}

/// The reason label of the refusals counter: why a read or decision was refused before the token
/// check (SMA-954).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusalReason {
    /// The token was not issued to an approver client.
    Client,
    /// The request carried the agent marker: it came through the egress sidecar.
    AgentMarker,
}

impl RefusalReason {
    /// Every reason. The boot priming sets each one to 0.
    pub const ALL: [Self; 2] = [Self::Client, Self::AgentMarker];

    /// The value of the `reason` label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::AgentMarker => "agent_marker",
        }
    }
}

/// Every resolution outcome (the seven words of spec 6.2). The boot priming sets each one to 0.
pub const OUTCOMES: [ResolutionOutcome; 7] = [
    ResolutionOutcome::Executed,
    ResolutionOutcome::Denied,
    ResolutionOutcome::Expired,
    ResolutionOutcome::Superseded,
    ResolutionOutcome::OutcomeUnknown,
    ResolutionOutcome::Refused,
    ResolutionOutcome::Abandoned,
];

/// The values of the `kind` label of the outbox messages counter.
const OUTBOX_KINDS: [&str; 2] = ["message", "approval_request"];

/// Sets every series of the approval counters to 0, so that the first sample of each series is
/// visible to `increase()`. It also sets both `kind` values of the outbox messages counter.
pub fn prime_approval_metrics() {
    metrics::counter!(names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL).increment(0);
    for result in ReplyResult::ALL {
        metrics::counter!(names::AGENT_HOST_APPROVAL_REPLIES_TOTAL, "result" => result.as_str()).increment(0);
    }
    for outcome in OUTCOMES {
        metrics::counter!(names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, "outcome" => outcome.as_str()).increment(0);
    }
    for reason in RefusalReason::ALL {
        metrics::counter!(names::AGENT_HOST_APPROVAL_REFUSALS_TOTAL, "reason" => reason.as_str()).increment(0);
    }
    for kind in OUTBOX_KINDS {
        metrics::counter!(names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL, "kind" => kind).increment(0);
    }
}

/// Count `n` approval requests that a run commit wrote. Call it after the commit.
pub(crate) fn count_requests(n: u64) {
    metrics::counter!(names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL).increment(n);
}

/// Count one reply of the reply endpoint.
pub(crate) fn count_reply(result: ReplyResult) {
    metrics::counter!(names::AGENT_HOST_APPROVAL_REPLIES_TOTAL, "result" => result.as_str()).increment(1);
}

/// Count one refusal before the token check.
pub(crate) fn count_refusal(reason: RefusalReason) {
    metrics::counter!(names::AGENT_HOST_APPROVAL_REFUSALS_TOTAL, "reason" => reason.as_str()).increment(1);
}

/// Count `n` rows that reached `resolved` with `outcome`. Call it after the commit that resolved
/// them, and only once for each row.
pub(crate) fn count_resolutions(outcome: ResolutionOutcome, n: u64) {
    if n > 0 {
        metrics::counter!(names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, "outcome" => outcome.as_str()).increment(n);
    }
}

/// Record the wait of an approval that a person decided, in seconds.
pub(crate) fn record_wait(seconds: f64) {
    metrics::histogram!(names::AGENT_HOST_APPROVAL_WAIT_SECONDS).record(seconds.max(0.0));
}

/// Set the two gauges of the open approval rows.
#[allow(clippy::cast_precision_loss, reason = "a count of rows far below 2^52")]
pub(crate) fn set_open_gauges(open: u64, oldest_secs: f64) {
    metrics::gauge!(names::AGENT_HOST_APPROVALS_OPEN).set(open as f64);
    metrics::gauge!(names::AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS).set(oldest_secs);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    type Snapshot = Vec<(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, DebugValue)>;

    /// The value of the sample of `name` whose labels are exactly `labels`.
    fn sample<'a>(snapshot: &'a Snapshot, name: &str, labels: &[(&str, &str)]) -> Option<&'a DebugValue> {
        snapshot
            .iter()
            .find(|(key, _, _, _)| {
                let have: Vec<(&str, &str)> = key.key().labels().map(|l| (l.key(), l.value())).collect();
                key.key().name() == name && have.len() == labels.len() && labels.iter().all(|want| have.contains(want))
            })
            .map(|entry| &entry.3)
    }

    /// Every series that the boot priming must set, with its labels: the requests counter, each
    /// `result` of the replies counter, each `outcome` of the resolutions counter and both `kind`
    /// values of the outbox messages counter.
    fn expected_series() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
        let mut series = vec![(names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL, vec![])];
        for result in ["recorded", "repeated", "closed", "expired", "forbidden", "not_found"] {
            series.push((names::AGENT_HOST_APPROVAL_REPLIES_TOTAL, vec![("result", result)]));
        }
        for outcome in ["executed", "denied", "expired", "superseded", "outcome_unknown", "refused", "abandoned"] {
            series.push((names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, vec![("outcome", outcome)]));
        }
        series.push((names::AGENT_HOST_APPROVAL_REFUSALS_TOTAL, vec![("reason", "client")]));
        series.push((names::AGENT_HOST_APPROVAL_REFUSALS_TOTAL, vec![("reason", "agent_marker")]));
        for kind in ["message", "approval_request"] {
            series.push((names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL, vec![("kind", kind)]));
        }
        series
    }

    #[test]
    fn every_new_series_is_primed_at_zero() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        prime_approval_metrics();
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        let expected = expected_series();
        for (name, labels) in &expected {
            assert_eq!(sample(&snapshot, name, labels), Some(&DebugValue::Counter(0)), "{name} {labels:?}");
        }
        assert_eq!(snapshot.len(), expected.len(), "the priming sets these series and no other");
    }

    #[test]
    fn a_primed_series_counts_from_zero() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        prime_approval_metrics();
        count_resolutions(ResolutionOutcome::Refused, 2);
        count_reply(ReplyResult::NotFound);
        count_requests(3);
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, &[("outcome", "refused")]),
            Some(&DebugValue::Counter(2))
        );
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL, &[("outcome", "executed")]),
            Some(&DebugValue::Counter(0))
        );
        assert_eq!(sample(&snapshot, names::AGENT_HOST_APPROVAL_REPLIES_TOTAL, &[("result", "not_found")]), Some(&DebugValue::Counter(1)));
        assert_eq!(sample(&snapshot, names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL, &[]), Some(&DebugValue::Counter(3)));
    }

    /// A new outcome must be primed. The match has no wildcard arm, so a new variant does not
    /// compile until this test and `OUTCOMES` name it.
    #[test]
    fn the_outcome_list_names_every_outcome() {
        fn index(o: ResolutionOutcome) -> usize {
            match o {
                ResolutionOutcome::Executed => 0,
                ResolutionOutcome::Denied => 1,
                ResolutionOutcome::Expired => 2,
                ResolutionOutcome::Superseded => 3,
                ResolutionOutcome::OutcomeUnknown => 4,
                ResolutionOutcome::Refused => 5,
                ResolutionOutcome::Abandoned => 6,
            }
        }
        let mut seen = [false; 7];
        for o in OUTCOMES {
            seen[index(o)] = true;
            assert_eq!(ResolutionOutcome::parse(o.as_str()), Some(o));
        }
        assert!(seen.iter().all(|s| *s), "every outcome is in OUTCOMES");
    }

    #[test]
    fn the_gauges_hold_the_values_that_were_set() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        set_open_gauges(2, 90.0);
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        let gauge = |name| match sample(&snapshot, name, &[]) {
            Some(DebugValue::Gauge(v)) => v.into_inner(),
            other => panic!("{name}: {other:?}"),
        };
        assert!((gauge(names::AGENT_HOST_APPROVALS_OPEN) - 2.0).abs() < f64::EPSILON);
        assert!((gauge(names::AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS) - 90.0).abs() < f64::EPSILON);
    }
}
