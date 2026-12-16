// SPDX-License-Identifier: Apache-2.0

//! The database health monitor (SMA-937).
//!
//! The monitor pings the database on a fixed interval. It tells a [`HealthStatusSink`] when the
//! state changes, and only then. `tonic-health` 0.14.9 sends every `set_service_status` call to
//! every `Watch` client (`server.rs:103-111`), even when the status is the same. A call on each
//! ping would send a message to every watcher every interval.
//!
//! The first ping happens one interval after the start, not at once. The start state is
//! `Serving`, so a slow database does not make the service report `NOT_SERVING` at boot.
//!
//! The state changes to `NotServing` after `failure_threshold` failed pings in sequence. It
//! changes back to `Serving` after one good ping. A ping that takes longer than `ping_timeout`
//! counts as a failure. `stop` ends [`DbHealthMonitor::run`] also while a ping is in progress.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, MissedTickBehavior};

use crate::config::HealthConfig;

/// The health of the database as the monitor sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbHealth {
    Serving,
    NotServing,
}

/// Why one ping failed. The port returns only `Error`; the monitor makes `Timeout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingFailure {
    Timeout,
    Error(String),
}

impl PingFailure {
    fn kind(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Error(_) => "error",
        }
    }

    /// The error text. Empty for a timeout.
    fn text(&self) -> &str {
        match self {
            Self::Timeout => "",
            Self::Error(text) => text,
        }
    }
}

/// The port that checks the database.
#[async_trait::async_trait]
pub trait DatabasePing: Send + Sync {
    async fn ping(&self) -> Result<(), PingFailure>;
}

/// The port that receives a change of state.
#[async_trait::async_trait]
pub trait HealthStatusSink: Send + Sync {
    async fn set(&self, status: DbHealth);
}

/// The monitor settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbHealthSettings {
    pub interval: Duration,
    pub ping_timeout: Duration,
    pub failure_threshold: u32,
}

impl From<&HealthConfig> for DbHealthSettings {
    fn from(config: &HealthConfig) -> Self {
        Self {
            interval: config.db_ping_interval(),
            ping_timeout: config.db_ping_timeout(),
            failure_threshold: config.db_failure_threshold,
        }
    }
}

/// Pings the database and reports each change of state to the sink.
pub struct DbHealthMonitor {
    ping: Arc<dyn DatabasePing>,
    sink: Arc<dyn HealthStatusSink>,
    settings: DbHealthSettings,
}

impl DbHealthMonitor {
    pub fn new(ping: Arc<dyn DatabasePing>, sink: Arc<dyn HealthStatusSink>, settings: DbHealthSettings) -> Self {
        Self { ping, sink, settings }
    }

    /// Run the monitor until `stop` completes.
    pub async fn run(self, stop: impl std::future::Future<Output = ()> + Send) {
        let s = self.settings;
        let mut stop = std::pin::pin!(stop);
        let mut ticks = tokio::time::interval_at(Instant::now() + s.interval, s.interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let (mut state, mut failures) = (DbHealth::Serving, 0u32);
        loop {
            tokio::select! { biased; () = &mut stop => return, _ = ticks.tick() => {} }
            let outcome = tokio::select! {
                biased;
                () = &mut stop => return,
                r = tokio::time::timeout(s.ping_timeout, self.ping.ping()) => r.unwrap_or(Err(PingFailure::Timeout)),
            };
            match outcome {
                Ok(()) => {
                    failures = 0;
                    if state == DbHealth::NotServing {
                        state = DbHealth::Serving;
                        self.sink.set(DbHealth::Serving).await;
                        tracing::info!("gRPC health is SERVING again: the database ping succeeded");
                    }
                }
                Err(failure) => {
                    failures = failures.saturating_add(1);
                    if failures == 1 {
                        tracing::warn!(kind = failure.kind(), error = failure.text(), "database health ping failed");
                    } else {
                        tracing::debug!(kind = failure.kind(), error = failure.text(), failures, "database health ping failed again");
                    }
                    if failures >= s.failure_threshold && state == DbHealth::Serving {
                        state = DbHealth::NotServing;
                        self.sink.set(DbHealth::NotServing).await;
                        tracing::warn!(failures, kind = failure.kind(), error = failure.text(), "gRPC health is NOT_SERVING: the database ping failed");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    enum Step {
        Ok,
        Err(&'static str),
        Hang,
    }

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct ScriptedPing {
        script: Mutex<VecDeque<Step>>,
        calls: AtomicUsize,
        hang_dropped: Arc<AtomicBool>,
    }

    impl ScriptedPing {
        fn new(script: Vec<Step>) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(script.into()),
                calls: AtomicUsize::new(0),
                hang_dropped: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    #[async_trait::async_trait]
    impl DatabasePing for ScriptedPing {
        async fn ping(&self) -> Result<(), PingFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let step = self.script.lock().unwrap().pop_front().unwrap_or(Step::Ok);
            match step {
                Step::Ok => Ok(()),
                Step::Err(text) => Err(PingFailure::Error(text.to_string())),
                Step::Hang => {
                    let _guard = DropFlag(self.hang_dropped.clone());
                    std::future::pending::<()>().await;
                    Ok(())
                }
            }
        }
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<DbHealth>>);

    #[async_trait::async_trait]
    impl HealthStatusSink for RecordingSink {
        async fn set(&self, status: DbHealth) {
            self.0.lock().unwrap().push(status);
        }
    }

    impl RecordingSink {
        fn seen(&self) -> Vec<DbHealth> {
            self.0.lock().unwrap().clone()
        }
    }

    fn settings(threshold: u32) -> DbHealthSettings {
        DbHealthSettings {
            interval: Duration::from_secs(5),
            ping_timeout: Duration::from_secs(2),
            failure_threshold: threshold,
        }
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn advance(d: Duration) {
        tokio::time::advance(d).await;
        settle().await;
    }

    async fn ticks(n: u32) {
        for _ in 0..n {
            advance(Duration::from_secs(5)).await;
        }
    }

    struct Rig {
        ping: Arc<ScriptedPing>,
        sink: Arc<RecordingSink>,
        stop: tokio::sync::oneshot::Sender<()>,
        handle: tokio::task::JoinHandle<()>,
    }

    fn start(script: Vec<Step>, threshold: u32) -> Rig {
        let ping = ScriptedPing::new(script);
        let sink = Arc::new(RecordingSink::default());
        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        let monitor = DbHealthMonitor::new(ping.clone(), sink.clone(), settings(threshold));
        let handle = tokio::spawn(monitor.run(async move {
            let _ = rx.await;
        }));
        Rig { ping, sink, stop, handle }
    }

    #[tokio::test(start_paused = true)]
    async fn no_ping_happens_before_one_interval() {
        let rig = start(vec![], 3);
        settle().await;
        advance(Duration::from_millis(4999)).await;
        assert_eq!(rig.ping.calls.load(Ordering::SeqCst), 0);
        advance(Duration::from_millis(1)).await;
        assert_eq!(rig.ping.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_threshold_gives_exactly_one_not_serving() {
        let rig = start(vec![Step::Err("e"), Step::Err("e"), Step::Err("e"), Step::Err("e"), Step::Err("e")], 3);
        settle().await;
        ticks(5).await;
        assert_eq!(rig.sink.seen(), vec![DbHealth::NotServing]);
    }

    #[tokio::test(start_paused = true)]
    async fn fewer_failures_than_the_threshold_change_nothing() {
        let rig = start(vec![Step::Err("e"), Step::Err("e"), Step::Ok], 3);
        settle().await;
        ticks(5).await;
        assert!(rig.sink.seen().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_success_between_failures_resets_the_count() {
        let rig = start(vec![Step::Err("e"), Step::Err("e"), Step::Ok, Step::Err("e"), Step::Err("e")], 3);
        settle().await;
        ticks(5).await;
        assert!(rig.sink.seen().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_gives_exactly_one_serving() {
        let rig = start(vec![Step::Err("e"), Step::Err("e"), Step::Err("e"), Step::Ok, Step::Ok], 3);
        settle().await;
        ticks(5).await;
        assert_eq!(rig.sink.seen(), vec![DbHealth::NotServing, DbHealth::Serving]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_ping_over_the_timeout_counts_as_a_failure() {
        let rig = start(vec![Step::Hang], 1);
        settle().await;
        advance(Duration::from_secs(5)).await;
        advance(Duration::from_secs(2)).await;
        assert_eq!(rig.sink.seen(), vec![DbHealth::NotServing]);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_ends_run_while_a_ping_hangs() {
        let rig = start(vec![Step::Hang], 3);
        settle().await;
        advance(Duration::from_millis(5500)).await;
        assert!(!rig.handle.is_finished());
        rig.stop.send(()).unwrap();
        settle().await;
        assert!(rig.handle.is_finished());
        assert!(rig.ping.hang_dropped.load(Ordering::SeqCst));
        assert!(rig.sink.seen().is_empty());
    }

    fn lines_with<'a>(text: &'a str, level: &str, needle: &str) -> Vec<&'a str> {
        text.lines().filter(|l| l.contains(&format!(" {level} ")) && l.contains(needle)).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_failure_warns_and_names_the_kind() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _rig = start(vec![Step::Err("boom")], 3);
        settle().await;
        ticks(1).await;
        let text = logs.text();
        let lines = lines_with(&text, "WARN", "database health ping failed");
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains("kind=\"error\"") && lines[0].contains("boom"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_warns_with_the_timeout_kind() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _rig = start(vec![Step::Hang], 3);
        settle().await;
        advance(Duration::from_secs(5)).await;
        advance(Duration::from_secs(2)).await;
        let text = logs.text();
        let lines = lines_with(&text, "WARN", "database health ping failed");
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains("kind=\"timeout\""), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn later_failures_in_a_sequence_are_debug() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _rig = start(vec![Step::Err("e"), Step::Err("e")], 3);
        settle().await;
        ticks(2).await;
        let text = logs.text();
        assert_eq!(lines_with(&text, "WARN", "database health ping failed").len(), 1, "{text}");
        assert_eq!(lines_with(&text, "DEBUG", "database health ping failed again").len(), 1, "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_change_to_not_serving_warns_once_with_the_count() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _rig = start(vec![Step::Err("e"), Step::Err("e")], 2);
        settle().await;
        ticks(2).await;
        let text = logs.text();
        let lines = lines_with(&text, "WARN", "gRPC health is NOT_SERVING: the database ping failed");
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains("failures=2") && lines[0].contains("kind=\"error\""), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_writes_one_info_line() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let _rig = start(vec![Step::Err("e"), Step::Ok], 1);
        settle().await;
        ticks(2).await;
        let text = logs.text();
        assert_eq!(lines_with(&text, "INFO", "gRPC health is SERVING again: the database ping succeeded").len(), 1, "{text}");
    }
}
