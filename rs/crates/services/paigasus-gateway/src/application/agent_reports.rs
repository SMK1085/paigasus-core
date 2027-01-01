// SPDX-License-Identifier: Apache-2.0

//! The reports of the gateway about the external agents (SMA-1047, spec section 7.4).
//!
//! Probe results and call results go into one bounded queue. One task sends them to the agent host in
//! groups, one call after the other, because the agent host applies the entries in their order. A call
//! that fails drops its entries. No queue keeps them.

use std::sync::Arc;
use std::time::Duration;

use paigasus_observability::names;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::domain::agent_probe::{AgentObservations, Observation, ObservationReport};
use crate::domain::agent_routes::AgentSourceError;

/// The entries that the queue holds at most.
pub const REPORT_QUEUE: usize = 256;
/// The entries of one report call at most.
pub const MAX_REPORT_ENTRIES: usize = 100;

/// The times of the report task.
#[derive(Debug, Clone, Copy)]
pub struct ReportTimes {
    /// A group goes out this long after its first entry at the latest.
    pub flush_after: Duration,
    /// After the answer "not supported", the task drops each entry for this long.
    pub host_pause: Duration,
}

impl Default for ReportTimes {
    fn default() -> Self {
        Self {
            flush_after: Duration::from_secs(1),
            host_pause: Duration::from_secs(300),
        }
    }
}

/// The reading end of the report queue.
pub struct ReportQueue(mpsc::Receiver<ObservationReport>);

/// The writing end of the report queue.
#[derive(Clone)]
pub struct ReportSender(mpsc::Sender<ObservationReport>);

/// The queue of the reports.
#[must_use]
pub fn report_queue() -> (ReportSender, ReportQueue) {
    let (sender, receiver) = mpsc::channel(REPORT_QUEUE);
    (ReportSender(sender), ReportQueue(receiver))
}

impl ReportSender {
    /// Wait for a place. `false` when the report task ended.
    pub async fn send(&self, report: ObservationReport) -> bool {
        self.0.send(report).await.is_ok()
    }

    /// Never waits. `false` when there is no place.
    pub fn try_send(&self, report: ObservationReport) -> bool {
        self.0.try_send(report).is_ok()
    }

    /// The report task ended.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The value of the label `kind`.
fn kind(report: &ObservationReport) -> &'static str {
    match report.observation {
        Observation::Health { .. } => "health",
        Observation::Credential(_) => "credential",
    }
}

fn count(report: &ObservationReport, result: &'static str) {
    metrics::counter!(names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL, "kind" => kind(report), "result" => result).increment(1);
}

/// Send the entries of the queue until the shutdown. The shutdown does not wait for an open call.
pub async fn run_reports(queue: ReportQueue, source: Arc<dyn AgentObservations>, times: ReportTimes, mut shutdown: watch::Receiver<()>) {
    tokio::select! {
        _ = shutdown.changed() => {}
        () = send_groups(queue, source, times) => {}
    }
}

async fn send_groups(queue: ReportQueue, source: Arc<dyn AgentObservations>, times: ReportTimes) {
    let ReportQueue(mut receiver) = queue;
    let mut paused_until: Option<Instant> = None;
    // One log line for the state "not supported", not one for each call.
    let mut unsupported = false;
    while let Some(first) = receiver.recv().await {
        // The task still reads the queue in a pause, so that a probe never waits for an old agent host.
        if paused_until.is_some_and(|until| Instant::now() < until) {
            count(&first, "dropped");
            continue;
        }
        let deadline = Instant::now() + times.flush_after;
        let mut group = vec![first];
        while group.len() < MAX_REPORT_ENTRIES {
            match tokio::time::timeout_at(deadline, receiver.recv()).await {
                Ok(Some(report)) => group.push(report),
                Ok(None) | Err(_) => break,
            }
        }
        let result = match source.report(&group).await {
            Ok(()) => {
                unsupported = false;
                "sent"
            }
            Err(AgentSourceError::Unsupported) => {
                paused_until = Some(Instant::now() + times.host_pause);
                if !unsupported {
                    unsupported = true;
                    tracing::warn!(
                        pause_secs = times.host_pause.as_secs(),
                        "the agent host does not serve ReportAgentObservations: it is older than this gateway. The gateway drops each report in the pause"
                    );
                }
                "failed"
            }
            // The text of the error holds a gRPC code or a config key: no address and no path.
            Err(error) => {
                tracing::warn!(%error, entries = group.len(), "the report of the agent observations failed");
                "failed"
            }
        };
        group.iter().for_each(|report| count(report, result));
    }
}

/// Start each series of the probe and of the reports at 0.
pub fn prime_agent_observation_metrics() {
    for result in ["reachable", "not_reachable", "skipped"] {
        metrics::counter!(names::GATEWAY_AGENT_PROBES_TOTAL, "result" => result).increment(0);
    }
    for reason in ["not_ready", "host_unimplemented", "task_ended"] {
        metrics::counter!(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "reason" => reason).increment(0);
    }
    for result in ["ok", "full", "failed"] {
        metrics::counter!(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "result" => result).increment(0);
    }
    for kind in ["health", "credential"] {
        for result in ["sent", "failed", "held_back", "dropped"] {
            metrics::counter!(names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL, "kind" => kind, "result" => result).increment(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    use super::*;
    use crate::domain::agent_routes::CredentialResult;
    use crate::test_support::{FakeObservations, ORG_A, ReportAnswer};

    fn entry(n: u128) -> ObservationReport {
        ObservationReport {
            org: ORG_A,
            agent_id: Uuid::from_u128(n),
            generation: 1,
            observation: Observation::Health {
                claim_id: "claim".to_owned(),
                result: Ok(()),
            },
        }
    }

    struct Task {
        source: Arc<FakeObservations>,
        sender: ReportSender,
        stop: watch::Sender<()>,
        task: JoinHandle<()>,
        start: Instant,
    }

    impl Task {
        fn start() -> Self {
            let source = Arc::new(FakeObservations::default());
            let (sender, queue) = report_queue();
            let (stop, shutdown) = watch::channel(());
            let task = tokio::spawn(run_reports(queue, Arc::clone(&source) as _, ReportTimes::default(), shutdown));
            Self {
                source,
                sender,
                stop,
                task,
                start: Instant::now(),
            }
        }

        /// Each call: its time in ms since the start, and the numbers of its entries.
        fn calls(&self) -> Vec<(u128, Vec<u128>)> {
            let calls = self.source.reports().into_iter();
            calls
                .map(|(at, group)| (at.duration_since(self.start).as_millis(), group.iter().map(|r| r.agent_id.as_u128()).collect()))
                .collect()
        }
    }

    async fn wait(ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    /// Each report series that is above 0. One snapshot clears the counters.
    fn report_counts(snapshotter: &Snapshotter) -> BTreeMap<(String, String), u64> {
        let mut out = BTreeMap::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            let label = |name: &str| key.labels().find(|l| l.key() == name).map(|l| l.value().to_owned()).unwrap_or_default();
            if let DebugValue::Counter(n @ 1..) = value
                && key.name() == names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL
            {
                out.insert((label("kind"), label("result")), n);
            }
        }
        out
    }

    fn health(result: &str) -> (String, String) {
        ("health".to_owned(), result.to_owned())
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_goes_out_1_s_after_the_first_entry() {
        let run = Task::start();
        assert!(run.sender.try_send(entry(1)));
        wait(900).await;
        assert!(run.sender.send(entry(2)).await);
        wait(2_000).await;
        assert_eq!(run.calls(), [(1_000, vec![1, 2])]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_group_goes_out_at_once() {
        let run = Task::start();
        for n in 0..150 {
            assert!(run.sender.try_send(entry(n)), "{n}");
        }
        wait(2_000).await;
        assert_eq!(run.calls(), [(0, (0..100).collect()), (1_000, (100..150).collect())]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_report_is_dropped_and_the_task_goes_on() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Task::start();
        run.source.answer_reports([ReportAnswer::Fail(AgentSourceError::Unavailable("agent host Unavailable".to_owned()))]);
        assert!(run.sender.try_send(entry(1)));
        wait(2_000).await;
        assert!(run.sender.try_send(entry(2)));
        assert!(run.sender.try_send(ObservationReport {
            observation: Observation::Credential(CredentialResult::Refused),
            ..entry(3)
        }));
        wait(2_000).await;
        assert_eq!(run.calls(), [(1_000, vec![1]), (3_000, vec![2, 3])]);
        let credential = ("credential".to_owned(), "sent".to_owned());
        assert_eq!(report_counts(&snapshotter), BTreeMap::from([(health("failed"), 1), (health("sent"), 1), (credential, 1)]));
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_agent_host_gets_no_report_for_300_s() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Task::start();
        run.source
            .answer_reports([ReportAnswer::Fail(AgentSourceError::Unsupported), ReportAnswer::Fail(AgentSourceError::Unsupported)]);
        for n in 0..=31 {
            assert!(run.sender.try_send(entry(n)), "{n}");
            wait(10_000).await;
        }
        // The pause ends at 301 s. The entry of 310 s goes out, and the host still refuses it.
        assert_eq!(run.calls(), [(1_000, vec![0]), (311_000, vec![31])]);
        assert_eq!(report_counts(&snapshotter), BTreeMap::from([(health("failed"), 2), (health("dropped"), 30)]));
        assert_eq!(logs.text().matches("does not serve ReportAgentObservations").count(), 1, "{}", logs.text());
    }

    #[tokio::test(start_paused = true)]
    async fn the_task_ends_at_the_shutdown_with_no_wait() {
        let run = Task::start();
        run.source.answer_reports([ReportAnswer::Hang]);
        assert!(run.sender.try_send(entry(1)));
        wait(2_000).await;
        assert_eq!(run.calls().len(), 1);
        let signal = Instant::now();
        run.stop.send(()).expect("the task listens");
        tokio::time::timeout(Duration::from_secs(60), run.task).await.expect("the task ends").expect("no panic");
        assert_eq!(signal.elapsed(), Duration::ZERO);
        assert!(run.sender.is_closed());
        assert!(!run.sender.send(entry(2)).await);
    }
}
