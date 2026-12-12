// SPDX-License-Identifier: Apache-2.0

//! The re-check timer (spec §7.3): every [`RECHECK_INTERVAL`] the registry checks each run again.
//! The work is [`RunRegistry::recheck_all`]; this module only times it.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::registry::RunRegistry;

/// The time between two re-checks.
pub const RECHECK_INTERVAL: Duration = Duration::from_secs(30);

/// Re-check every run each `interval` until `cancel`. The first check is one `interval` after the
/// start. The ticks are absolute deadlines, so the `select!` does not restart the timer. A check
/// shorter than the interval does not move the next one; after a longer check the next one comes
/// one interval later, with no burst (`MissedTickBehavior::Delay`).
pub async fn recheck_loop(registry: Arc<RunRegistry>, interval: Duration, cancel: CancellationToken) {
    let mut ticks = tokio::time::interval_at(Instant::now() + interval, interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let report = tokio::select! {
            () = cancel.cancelled() => return,
            report = registry.recheck_all() => report,
        };
        tracing::debug!(removed = report.removed, reloaded = report.reloaded, store_failed = report.store_failed, "egress re-check done");
    }
}

/// Run [`recheck_loop`] in its own task and wait for it. When the task ends before `cancel` (a
/// panic, for example in a generation hook), no run is checked any more. That would fail open, so
/// this sets the shared `suspended` flag: every run then answers 503 until the process restarts.
pub async fn supervise_recheck(registry: Arc<RunRegistry>, interval: Duration, cancel: CancellationToken) {
    let result = tokio::spawn(recheck_loop(Arc::clone(&registry), interval, cancel.clone())).await;
    if cancel.is_cancelled() {
        return;
    }
    registry.deps().suspended.store(true, Ordering::Release);
    crate::metrics::suspended(true);
    // The panic message is not logged: it could hold any value of the failing code.
    let panicked = result.as_ref().err().is_some_and(tokio::task::JoinError::is_panic);
    tracing::error!(panicked, "the egress re-check stopped; every run is suspended");
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use async_trait::async_trait;
    use chrono::Utc;
    use paigasus_egress_core::{CredentialState, KeyId, KeyRing};
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::*;
    use crate::config::EgressLimits;
    use crate::registry::{RegisterRunArgs, RegistryDeps};
    use crate::store::{CredentialRow, CredentialVersion, EgressStore, RunContext, RunQuery, StoreError};

    /// A store that passes every run, has no credential and counts `check_run`. While `panic` is
    /// set, `check_run` panics.
    #[derive(Default)]
    struct CountingStore {
        checks: AtomicUsize,
        panic: AtomicBool,
    }

    #[async_trait]
    impl EgressStore for CountingStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            assert!(!self.panic.load(Ordering::SeqCst), "a scripted panic in the re-check");
            Ok(Some(RunContext {
                org: Uuid::from_u128(1),
                principal: Uuid::from_u128(2),
                agent: Uuid::from_u128(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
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
            Ok(Vec::new())
        }
    }

    async fn registry_with_one_run(store: Arc<CountingStore>, dir: &Path) -> Arc<RunRegistry> {
        let key = [9u8; 32];
        let registry = RunRegistry::new(RegistryDeps {
            store,
            ring: Arc::new(KeyRing::new(vec![Zeroizing::new(key)], &KeyId::of(&key).to_hex()).unwrap()),
            limits: Arc::new(EgressLimits {
                allow_domains: Vec::new(),
                allowed_ports: vec![443],
                allow_private_cidrs: Vec::new(),
                deny_cidrs: Vec::new(),
                strip_headers: Vec::new(),
                max_runs: 1,
                max_connections_per_run: 1,
            }),
            runs_dir: dir.to_path_buf(),
            worker_uid: 1,
            holder_prefix: "podA/".to_owned(),
            suspended: Arc::new(AtomicBool::new(false)),
            on_generation_change: Vec::new(),
            proxy: crate::proxy::test_proxy(),
        });
        registry
            .register(RegisterRunArgs {
                run_id: Uuid::from_u128(6),
                inbox_id: Uuid::from_u128(4),
                lease_token: 7,
                deadline: Utc::now() + chrono::Duration::minutes(5),
            })
            .await
            .expect("registered");
        registry
    }

    #[tokio::test(start_paused = true)]
    async fn the_loop_checks_once_per_interval_until_cancelled() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let store = Arc::new(CountingStore::default());
        let registry = registry_with_one_run(Arc::clone(&store), dir.path()).await;
        assert_eq!(store.checks.load(Ordering::SeqCst), 1, "the registration checked once");
        let cancel = CancellationToken::new();
        let task = tokio::spawn(recheck_loop(registry, RECHECK_INTERVAL, cancel.clone()));
        tokio::time::sleep(Duration::from_secs(29)).await;
        assert_eq!(store.checks.load(Ordering::SeqCst), 1, "no check before the first interval");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(store.checks.load(Ordering::SeqCst), 2, "one check at 30 s");
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert_eq!(store.checks.load(Ordering::SeqCst), 3, "one more at 60 s");
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), task).await.expect("the loop ends on cancel").unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(store.checks.load(Ordering::SeqCst), 3, "no check after the cancel");
    }

    #[tokio::test(start_paused = true)]
    async fn a_re_check_that_stops_early_suspends_every_run() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let store = Arc::new(CountingStore::default());
        let registry = registry_with_one_run(Arc::clone(&store), dir.path()).await;
        store.panic.store(true, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(supervise_recheck(Arc::clone(&registry), RECHECK_INTERVAL, cancel.clone()));
        tokio::time::timeout(Duration::from_secs(31), task).await.expect("the supervisor ends after the panic").unwrap();
        assert!(registry.is_suspended(), "a dead re-check fails closed");
        let gauge = snapshotter.snapshot().into_vec().into_iter().find_map(|(k, _, _, v)| match v {
            metrics_util::debugging::DebugValue::Gauge(g) if k.key().name() == paigasus_observability::names::AGENT_HOST_EGRESS_SUSPENDED => Some(g.into_inner()),
            _ => None,
        });
        assert_eq!(gauge, Some(1.0), "the gauge says suspended");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_re_check_does_not_suspend() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let store = Arc::new(CountingStore::default());
        let registry = registry_with_one_run(Arc::clone(&store), dir.path()).await;
        let cancel = CancellationToken::new();
        let task = tokio::spawn(supervise_recheck(Arc::clone(&registry), RECHECK_INTERVAL, cancel.clone()));
        tokio::time::sleep(Duration::from_secs(31)).await;
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), task).await.expect("the supervisor ends on cancel").unwrap();
        assert_eq!(store.checks.load(Ordering::SeqCst), 2, "one check ran");
        assert!(!registry.is_suspended(), "a shutdown is not an outage");
    }
}
