// SPDX-License-Identifier: Apache-2.0

//! The caps on open MCP streams (SMA-756 § 5.10): at most `max_streams_per_org` for each org and
//! at most `max_streams_per_principal` for each principal. A stream holds its slot through a
//! [`StreamGuard`]; dropping the guard frees the slot. `gateway_mcp_streams_open` counts the open
//! streams over every org and principal, with no label. The agent route has a counter of its own with
//! its own gauge (SMA-1043).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use metrics::{counter, gauge};
use paigasus_observability::names;
use uuid::Uuid;

use crate::domain::limits::RefusalReason;

#[derive(Default)]
struct Open {
    orgs: HashMap<Uuid, u32>,
    principals: HashMap<String, u32>,
}

struct Inner {
    max_org: u32,
    max_principal: u32,
    /// The name of the gauge.
    gauge: &'static str,
    open: Mutex<Open>,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The open-stream counts. Cheap to share: the counts are behind one `Arc`.
pub struct StreamCounter {
    inner: Arc<Inner>,
}

impl StreamCounter {
    /// A counter with the two caps of `[mcp]`.
    #[must_use]
    pub fn new(max_streams_per_org: u32, max_streams_per_principal: u32) -> Self {
        Self::with_gauge(names::GATEWAY_MCP_STREAMS_OPEN, max_streams_per_org, max_streams_per_principal)
    }

    /// A counter that reports its open streams in `gauge`.
    #[must_use]
    pub fn with_gauge(gauge: &'static str, max_streams_per_org: u32, max_streams_per_principal: u32) -> Self {
        StreamCounter {
            inner: Arc::new(Inner {
                max_org: max_streams_per_org,
                max_principal: max_streams_per_principal,
                gauge,
                open: Mutex::new(Open::default()),
            }),
        }
    }

    /// Take one stream slot for `principal` of `org`, or `None` when either cap is full. The
    /// caller refuses the request with 429 and `Retry-After: 1` (plan decision P-8).
    #[must_use]
    pub fn try_open(&self, org: Uuid, principal: &str) -> Option<StreamGuard> {
        let mut open = self.inner.lock();
        let by_org = open.orgs.get(&org).copied().unwrap_or(0);
        let by_principal = open.principals.get(principal).copied().unwrap_or(0);
        if by_org >= self.inner.max_org || by_principal >= self.inner.max_principal {
            // P-8: the same refusal as the request rate, in the metric too. The principal cap
            // counts as `principal_rate`, the org cap as `org_rate`.
            let reason = if by_principal >= self.inner.max_principal {
                RefusalReason::PrincipalRate
            } else {
                RefusalReason::OrgRate
            };
            drop(open);
            counter!(names::GATEWAY_LIMIT_REFUSALS_TOTAL, "reason" => reason.as_label()).increment(1);
            return None;
        }
        *open.orgs.entry(org).or_insert(0) += 1;
        *open.principals.entry(principal.to_owned()).or_insert(0) += 1;
        drop(open);
        gauge!(self.inner.gauge).increment(1.0);
        Some(StreamGuard {
            inner: Arc::clone(&self.inner),
            org,
            principal: principal.to_owned(),
        })
    }
}

/// One open stream. Dropping it frees the slot.
pub struct StreamGuard {
    inner: Arc<Inner>,
    org: Uuid,
    principal: String,
}

impl std::fmt::Debug for StreamGuard {
    // Manual: the principal is not printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamGuard").finish_non_exhaustive()
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut open = self.inner.lock();
        if let Some(n) = open.orgs.get_mut(&self.org) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.orgs.remove(&self.org);
            }
        }
        if let Some(n) = open.principals.get_mut(&self.principal) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.principals.remove(&self.principal);
            }
        }
        drop(open);
        gauge!(self.inner.gauge).decrement(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG_A: Uuid = Uuid::from_u128(0xa1);
    const ORG_B: Uuid = Uuid::from_u128(0xb2);

    #[test]
    fn the_principal_cap_refuses_the_next_stream() {
        let counter = StreamCounter::new(100, 2);
        let a = counter.try_open(ORG_A, "p1").expect("first");
        let _b = counter.try_open(ORG_A, "p1").expect("second");
        assert!(counter.try_open(ORG_A, "p1").is_none(), "the third stream of p1 is refused");
        assert!(counter.try_open(ORG_A, "p2").is_some(), "another principal has its own cap");
        drop(a);
        assert!(counter.try_open(ORG_A, "p1").is_some(), "a dropped guard frees its slot");
    }

    #[test]
    fn the_org_cap_counts_every_principal_of_the_org() {
        let counter = StreamCounter::new(2, 10);
        let _a = counter.try_open(ORG_A, "p1").expect("first");
        let _b = counter.try_open(ORG_A, "p2").expect("second");
        assert!(counter.try_open(ORG_A, "p3").is_none(), "the org cap is full");
        assert!(counter.try_open(ORG_B, "p3").is_some(), "another org has its own cap");
    }

    #[test]
    fn a_refused_open_takes_no_slot() {
        let counter = StreamCounter::new(1, 1);
        let a = counter.try_open(ORG_A, "p1").expect("first");
        assert!(counter.try_open(ORG_A, "p2").is_none());
        drop(a);
        assert!(counter.try_open(ORG_A, "p2").is_some(), "the refusal did not count p2");
        assert!(!counter.inner.lock().principals.contains_key("p1"), "a released entry is removed");
    }

    #[test]
    fn a_full_cap_counts_a_limit_refusal() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let principal_cap = StreamCounter::new(10, 1);
            let _a = principal_cap.try_open(ORG_A, "p1");
            assert!(principal_cap.try_open(ORG_A, "p1").is_none());
            let org_cap = StreamCounter::new(1, 10);
            let _b = org_cap.try_open(ORG_B, "p1");
            assert!(org_cap.try_open(ORG_B, "p2").is_none());
        });
        // One snapshot: the debugging recorder resets a value when it is read.
        let snapshot = snapshotter.snapshot().into_vec();
        let refusals = |reason: &str| {
            snapshot.iter().find_map(|(key, _, _, v)| match v {
                metrics_util::debugging::DebugValue::Counter(n)
                    if key.key().name() == names::GATEWAY_LIMIT_REFUSALS_TOTAL && key.key().labels().any(|l| l.key() == "reason" && l.value() == reason) =>
                {
                    Some(*n)
                }
                _ => None,
            })
        };
        assert_eq!(refusals("principal_rate"), Some(1));
        assert_eq!(refusals("org_rate"), Some(1));
    }

    #[test]
    fn the_gauge_follows_the_open_streams() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let value = || {
            snapshotter.snapshot().into_vec().into_iter().find_map(|(key, _, _, v)| match v {
                metrics_util::debugging::DebugValue::Gauge(g) if key.key().name() == names::GATEWAY_MCP_STREAMS_OPEN => Some(g.into_inner()),
                _ => None,
            })
        };
        metrics::with_local_recorder(&recorder, || {
            let counter = StreamCounter::new(10, 10);
            let a = counter.try_open(ORG_A, "p1");
            let _b = counter.try_open(ORG_A, "p2");
            drop(a);
            // One snapshot: the debugging recorder resets a gauge when it is read.
            assert_eq!(value(), Some(1.0), "two opened, one dropped");
        });
    }
}
