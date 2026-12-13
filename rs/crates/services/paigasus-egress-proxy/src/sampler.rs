// SPDX-License-Identifier: Apache-2.0

//! The credentials gauge (spec §8.10). Every `interval` the sampler counts the credential rows
//! in each state and sets `agent_host_egress_credentials{state}`. It sets all four states, so a
//! state with no row reads 0 and a state that cleared does not keep its old value. A failed read
//! changes nothing: the gauge keeps the last good values. The alert
//! `AgentHostEgressCredentialsNeedAttention` reads them.

use std::sync::Arc;
use std::time::Duration;

use paigasus_egress_core::CredentialState;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use crate::metrics;
use crate::store::EgressStore;

/// The four states, so that each one gets a value after every good read.
const STATES: [CredentialState; 4] = [CredentialState::Active, CredentialState::Disabled, CredentialState::NeedsReauthorization, CredentialState::Unreadable];

/// Read the counts once and set the gauge. `true` when the read worked. A failed read sets
/// nothing, and the store has logged its own error.
async fn sample_once(store: &dyn EgressStore) -> bool {
    let Ok(counts) = store.count_by_state().await else {
        return false;
    };
    for state in STATES {
        let n = counts.iter().filter(|(s, _)| *s == state).map(|(_, n)| *n).sum::<i64>();
        metrics::credentials(state, n);
    }
    true
}

/// Sample at once, then every `interval`, until `cancel`. A slow read does not cause a burst of
/// reads (`MissedTickBehavior::Delay`).
pub async fn sample_credentials(store: Arc<dyn EgressStore>, interval: Duration, cancel: CancellationToken) {
    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticks.tick() => {}
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            ok = sample_once(store.as_ref()) => {
                if !ok {
                    tracing::warn!("the credentials gauge keeps its last values: the count failed");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_observability::names::AGENT_HOST_EGRESS_CREDENTIALS;
    use uuid::Uuid;

    use super::*;
    use crate::store::{CredentialRow, CredentialVersion, RunContext, RunQuery, StoreError};

    type Counts = Result<Vec<(CredentialState, i64)>, StoreError>;

    /// A store whose `count_by_state` answers the scripted results in order, then repeats the last.
    struct FakeStore {
        script: Mutex<Vec<Counts>>,
    }

    #[async_trait]
    impl EgressStore for FakeStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            Ok(None)
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            Ok(Vec::new())
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            Ok(Vec::new())
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            let mut script = self.script.lock().unwrap();
            if script.len() > 1 { script.remove(0) } else { script[0].clone() }
        }
    }

    fn store(script: Vec<Counts>) -> FakeStore {
        FakeStore { script: Mutex::new(script) }
    }

    /// One snapshot of `agent_host_egress_credentials`, by `state`. A snapshot of the debugging
    /// recorder resets what it reads, so a test takes one snapshot for each check.
    fn gauges(snapshotter: &Snapshotter) -> std::collections::HashMap<String, f64> {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(k, _, _, v)| {
                let key = k.key();
                let state = key.labels().find(|l| l.key() == "state")?.value().to_owned();
                match v {
                    DebugValue::Gauge(g) if key.name() == AGENT_HOST_EGRESS_CREDENTIALS => Some((state, g.into_inner())),
                    _ => None,
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn every_state_gets_a_value() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let fake = store(vec![Ok(vec![(CredentialState::Active, 3), (CredentialState::Unreadable, 2)])]);
        assert!(sample_once(&fake).await);
        let seen = gauges(&snapshotter);
        assert_eq!(seen.get("active"), Some(&3.0));
        assert_eq!(seen.get("unreadable"), Some(&2.0));
        assert_eq!(seen.get("disabled"), Some(&0.0), "an absent state reads 0");
        assert_eq!(seen.get("needs_reauthorization"), Some(&0.0), "an absent state reads 0");
    }

    #[tokio::test]
    async fn a_state_that_clears_drops_to_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let fake = store(vec![Ok(vec![(CredentialState::NeedsReauthorization, 1)]), Ok(vec![(CredentialState::Active, 1)])]);
        assert!(sample_once(&fake).await);
        let seen = gauges(&snapshotter);
        assert_eq!(seen.get("needs_reauthorization"), Some(&1.0));
        assert!(sample_once(&fake).await);
        let seen = gauges(&snapshotter);
        assert_eq!(seen.get("needs_reauthorization"), Some(&0.0), "the old value does not stay");
    }

    #[tokio::test]
    async fn a_failed_read_keeps_the_last_values() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let fake = store(vec![Ok(vec![(CredentialState::Unreadable, 4)]), Err(StoreError::Unavailable)]);
        assert!(sample_once(&fake).await);
        assert!(!sample_once(&fake).await, "the second read fails");
        let seen = gauges(&snapshotter);
        assert_eq!(seen.get("unreadable"), Some(&4.0), "the failed read keeps the last value");
        assert_eq!(seen.get("active"), Some(&0.0));
    }

    #[tokio::test(start_paused = true)]
    async fn the_loop_samples_at_once_and_stops_on_cancel() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let fake: Arc<dyn EgressStore> = Arc::new(store(vec![Ok(vec![(CredentialState::Unreadable, 5)])]));
        let cancel = CancellationToken::new();
        let task = sample_credentials(fake, Duration::from_secs(60), cancel.clone());
        tokio::pin!(task);
        // The first tick is immediate: wait one second, then the first sample is in.
        tokio::select! {
            () = &mut task => panic!("the loop ended before the cancel"),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let seen = gauges(&snapshotter);
        assert_eq!(seen.get("unreadable"), Some(&5.0), "the first sample is not delayed by the interval");
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), task).await.expect("the loop ends on cancel");
    }
}
