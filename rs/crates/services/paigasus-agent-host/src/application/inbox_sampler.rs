// SPDX-License-Identifier: Apache-2.0

//! The inbox sampler (SMA-910 spec §5.3). A task of its own reads the inbox lag, the pending
//! count and the archived-pending count at a fixed interval. The worker pool does not read them, so
//! the gauges stay fresh when every worker is busy.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_observability::names;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

/// The pending count stops at this value. A gauge at the cap means "at least 100000".
pub const PENDING_CAP: u64 = 100_001;

/// The time that an adapter gets after its own deadline to roll back. The loop cuts a sample at
/// `SamplerSettings::timeout` plus this margin, so the explicit rollback of an adapter that keeps
/// its deadline is normally not cut.
pub const ROLLBACK_MARGIN: Duration = Duration::from_secs(1);

/// One read of the inbox gauges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InboxSample {
    /// The age in seconds of the oldest due pending event of a served inbox, or 0.
    pub lag_secs: f64,
    /// The pending events of the served inboxes, due or not, at most `PENDING_CAP`.
    pub pending: u64,
    /// The pending events of the inboxes whose agent is archived.
    pub archived_pending: u64,
}

/// The port of the read.
#[async_trait]
pub trait InboxSampler: Send + Sync {
    /// One read of the three values.
    ///
    /// # Errors
    ///
    /// A store error or a timeout.
    async fn sample(&self) -> Result<InboxSample, RepositoryError>;
}

/// The settings of the sampler. `InboxSamplerConfig::settings` makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplerSettings {
    /// The time between two reads.
    pub interval: Duration,
    /// The client deadline of one read.
    pub timeout: Duration,
}

/// Set the gauges from one read. An `Ok` sets the lag, the pending count, the archived-pending
/// count, and then the success timestamp to `now_unix_secs`. An `Err` sets nothing, so the old
/// values and the old timestamp stay, and the timestamp shows how old they are.
pub fn record_sample(result: &Result<InboxSample, RepositoryError>, now_unix_secs: f64) {
    let Ok(sample) = result else { return };
    metrics::gauge!(names::AGENT_HOST_INBOX_LAG_SECONDS).set(sample.lag_secs);
    #[allow(clippy::cast_precision_loss, reason = "a count of events; a gauge is an f64")]
    metrics::gauge!(names::AGENT_HOST_INBOX_PENDING_EVENTS).set(sample.pending as f64);
    #[allow(clippy::cast_precision_loss, reason = "a count of events; a gauge is an f64")]
    metrics::gauge!(names::AGENT_HOST_ARCHIVED_PENDING_EVENTS).set(sample.archived_pending as f64);
    metrics::gauge!(names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS).set(now_unix_secs);
}

fn now_unix_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Reads the inbox gauges at each tick until the shutdown watch changes. It sets the success
/// timestamp at its start, so the series exists before the first read. A read that takes longer
/// than `settings.timeout` plus `ROLLBACK_MARGIN` is cut and counts as a failure. A failure is
/// logged and changes no gauge. The interval is absolute (`MissedTickBehavior::Delay`), so a slow
/// read does not move the later ticks forward, and the shutdown arm does not restart it.
///
/// # Errors
///
/// None. The task must not end on an error, because `main` treats an ended task as fatal. It
/// returns `Ok(())` only on shutdown.
pub async fn run_inbox_sampler(sampler: Arc<dyn InboxSampler>, settings: SamplerSettings, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
    metrics::gauge!(names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS).set(now_unix_secs());
    let mut interval = tokio::time::interval(settings.interval);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let limit = settings.timeout + ROLLBACK_MARGIN;
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = shutdown.changed() => return Ok(()),
        }
        // The read is a read-only transaction. A shutdown may drop it: the drop rolls it back.
        let result = tokio::select! {
            r = tokio::time::timeout(limit, sampler.sample()) => {
                r.unwrap_or_else(|_| Err(RepositoryError::Store(format!("the inbox sample took longer than {} ms", limit.as_millis()))))
            }
            _ = shutdown.changed() => return Ok(()),
        };
        if let Err(error) = &result {
            tracing::warn!(%error, "the inbox sampler could not read the inbox; the gauges keep their old values");
        }
        record_sample(&result, now_unix_secs());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_agent_host_core::ports::RepositoryError;
    use paigasus_observability::names;
    use tokio::sync::watch;

    use super::{InboxSample, InboxSampler, SamplerSettings, record_sample, run_inbox_sampler};

    /// The gauges of one snapshot. A snapshot of a `DebuggingRecorder` sets each gauge to 0, so a
    /// test takes one snapshot and reads every gauge from it.
    fn gauges(snapshotter: &Snapshotter) -> HashMap<String, f64> {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(k, _, _, v)| match v {
                DebugValue::Gauge(g) => Some((k.key().name().to_owned(), g.into_inner())),
                _ => None,
            })
            .collect()
    }

    fn good() -> InboxSample {
        InboxSample {
            lag_secs: 42.0,
            pending: 3,
            archived_pending: 1,
        }
    }

    #[test]
    fn a_good_sample_sets_the_three_gauges_and_the_timestamp() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || record_sample(&Ok(good()), 1000.0));
        let g = gauges(&snapshotter);
        assert_eq!(g.get(names::AGENT_HOST_INBOX_LAG_SECONDS), Some(&42.0));
        assert_eq!(g.get(names::AGENT_HOST_INBOX_PENDING_EVENTS), Some(&3.0));
        assert_eq!(g.get(names::AGENT_HOST_ARCHIVED_PENDING_EVENTS), Some(&1.0));
        assert_eq!(g.get(names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS), Some(&1000.0));
    }

    #[test]
    fn a_failed_sample_keeps_the_old_values() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            record_sample(&Ok(good()), 1000.0);
            record_sample(&Err(RepositoryError::Store("down".into())), 2000.0);
        });
        let g = gauges(&snapshotter);
        assert_eq!(g.get(names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS), Some(&1000.0));
        assert_eq!(g.get(names::AGENT_HOST_INBOX_LAG_SECONDS), Some(&42.0));
        assert_eq!(g.get(names::AGENT_HOST_INBOX_PENDING_EVENTS), Some(&3.0));
        assert_eq!(g.get(names::AGENT_HOST_ARCHIVED_PENDING_EVENTS), Some(&1.0));
    }

    /// A sampler that hangs in the calls whose index (1-based) is in `hang`, and answers `answer`
    /// in the other calls. It records the time of each call.
    struct Fake {
        hang: Vec<usize>,
        answer: fn() -> Result<InboxSample, RepositoryError>,
        calls: Mutex<Vec<tokio::time::Instant>>,
    }

    impl Fake {
        fn new(hang: Vec<usize>, answer: fn() -> Result<InboxSample, RepositoryError>) -> Arc<Self> {
            Arc::new(Self {
                hang,
                answer,
                calls: Mutex::new(Vec::new()),
            })
        }
        fn calls(&self) -> Vec<tokio::time::Instant> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl InboxSampler for Fake {
        async fn sample(&self) -> Result<InboxSample, RepositoryError> {
            let index = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(tokio::time::Instant::now());
                calls.len()
            };
            if self.hang.contains(&index) {
                std::future::pending::<()>().await;
            }
            (self.answer)()
        }
    }

    fn settings() -> SamplerSettings {
        SamplerSettings {
            interval: Duration::from_secs(15),
            timeout: Duration::from_secs(5),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_loop_primes_the_timestamp_at_start_and_ends_on_shutdown() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let fake = Fake::new(Vec::new(), || Err(RepositoryError::Store("down".into())));
        let task = tokio::spawn(run_inbox_sampler(fake.clone(), settings(), rx));
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert_eq!(fake.calls().len(), 3, "one sample at each tick: 0, 15 and 30 s");
        let g = gauges(&snapshotter);
        let primed = *g.get(names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS).expect("the timestamp is primed");
        assert!(primed > 1_700_000_000.0, "a Unix time in seconds, got {primed}");
        assert_eq!(g.get(names::AGENT_HOST_INBOX_LAG_SECONDS), None, "a failed sample sets no lag");
        assert!(!task.is_finished(), "a failed sample must not end the loop");
        tx.send(()).unwrap();
        assert!(task.await.unwrap().is_ok(), "the loop returns Ok on shutdown");
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_sample_ends_at_its_timeout() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let fake = Fake::new(vec![1], || Ok(good()));
        let start = tokio::time::Instant::now();
        let task = tokio::spawn(run_inbox_sampler(fake.clone(), settings(), rx));
        tokio::time::sleep(Duration::from_secs(16)).await;
        let calls = fake.calls();
        assert_eq!(calls.len(), 2, "the hanging sample ended, and the loop took the next tick");
        assert_eq!(calls[1] - start, Duration::from_secs(15), "the next sample runs at the next tick");
        assert_eq!(gauges(&snapshotter).get(names::AGENT_HOST_INBOX_LAG_SECONDS), Some(&42.0), "the second sample is recorded");
        tx.send(()).unwrap();
        assert!(task.await.unwrap().is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_shutdown_ends_a_hanging_sample() {
        let (tx, rx) = watch::channel(());
        let fake = Fake::new(vec![1], || Ok(good()));
        let task = tokio::spawn(run_inbox_sampler(fake.clone(), settings(), rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(fake.calls().len(), 1, "the first sample hangs");
        let sent = tokio::time::Instant::now();
        tx.send(()).unwrap();
        assert!(task.await.unwrap().is_ok());
        assert_eq!(tokio::time::Instant::now(), sent, "the shutdown does not wait for the sample deadline");
    }
}
