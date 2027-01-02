// SPDX-License-Identifier: Apache-2.0

//! The reports of the gateway about the external agents (SMA-1047, spec section 7.4).
//!
//! Probe results and call results go into one bounded queue. One task sends them to the agent host in
//! groups, one call after the other, because the agent host applies the entries in their order. A call
//! that fails drops its entries. No queue keeps them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use paigasus_observability::names;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::domain::agent_probe::{AgentObservations, Observation, ObservationReport, ProbeKind};
use crate::domain::agent_routes::{AgentRoute, AgentSourceError, CredentialResult};

/// The entries that the queue holds at most.
pub const REPORT_QUEUE: usize = 256;
/// The entries of one report call at most.
pub const MAX_REPORT_ENTRIES: usize = 100;
/// The entries that the holdback holds at most.
pub const HOLDBACK_ENTRIES: usize = 10_000;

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
        Observation::Framework { .. } => "framework",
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

/// The last value that this replica sent for one (agent, `route_generation`), and its time.
type Sent = HashMap<(Uuid, i64), (CredentialResult, Instant)>;

/// Sends what a real call showed about the credential of an agent. A call never waits for it.
#[derive(Clone)]
pub struct CallReports {
    sender: ReportSender,
    holdback: Duration,
    sent: Arc<Mutex<Sent>>,
}

fn lock(sent: &Mutex<Sent>) -> MutexGuard<'_, Sent> {
    sent.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CallReports {
    #[must_use]
    pub fn new(sender: ReportSender, holdback: Duration) -> Self {
        Self {
            sender,
            holdback,
            sent: Arc::default(),
        }
    }

    /// `value` is what a call over `route` showed: `Accepted` or `Refused`.
    ///
    /// The known value is the last value that this replica sent in the holdback time, or else the value of
    /// the route. The sent value is first, because the cached route can be old. A report goes out only for a
    /// value that is not the known one. The generation is in the key: after a change of the URL or of the
    /// credential, the stored value is "not known" again.
    pub fn observe(&self, org: Uuid, route: &AgentRoute, value: CredentialResult) {
        let key = (route.agent_id, route.generation);
        let report = ObservationReport {
            org,
            agent_id: route.agent_id,
            generation: route.generation,
            observation: Observation::Credential(value),
        };
        // One lock for the check, the send and the insert: two calls at the same time give one report.
        let mut sent = lock(&self.sent);
        let now = Instant::now();
        let last = sent.get(&key).filter(|(_, at)| now.duration_since(*at) < self.holdback);
        if value == last.map_or(route.credential_result, |(last, _)| *last) {
            // A route with the same value needs no holdback.
            if value != route.credential_result {
                count(&report, "held_back");
            }
            return;
        }
        // A report that finds no place starts no holdback, so the next call sends it.
        if !self.sender.try_send(report.clone()) {
            count(&report, "dropped");
            return;
        }
        if sent.len() >= HOLDBACK_ENTRIES && !sent.contains_key(&key) {
            sent.retain(|_, (_, at)| now.duration_since(*at) < self.holdback);
            if sent.len() >= HOLDBACK_ENTRIES {
                let oldest = sent.iter().min_by_key(|(_, (_, at))| *at).map(|(key, _)| *key);
                if let Some(oldest) = oldest {
                    sent.remove(&oldest);
                }
            }
        }
        sent.insert(key, (value, now));
    }
}

/// Start each series of the probe and of the reports at 0.
pub fn prime_agent_observation_metrics() {
    for (kind, results) in [
        (ProbeKind::Health, &["reachable", "not_reachable", "skipped"][..]),
        (ProbeKind::Detection, &["identified", "unknown", "incomplete", "skipped"][..]),
    ] {
        for result in results {
            metrics::counter!(names::GATEWAY_AGENT_PROBES_TOTAL, "kind" => kind.as_str(), "result" => *result).increment(0);
        }
        for result in ["ok", "full", "failed"] {
            metrics::counter!(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "kind" => kind.as_str(), "result" => result).increment(0);
        }
    }
    for reason in ["not_ready", "host_unimplemented", "task_ended"] {
        metrics::counter!(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "reason" => reason).increment(0);
    }
    for kind in ["health", "credential", "framework"] {
        for result in ["sent", "failed", "held_back", "dropped"] {
            metrics::counter!(names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL, "kind" => kind, "result" => result).increment(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    use super::*;
    use crate::domain::agent_routes::AgentProtocol;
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

    const N: CredentialResult = CredentialResult::NotKnown;
    const A: CredentialResult = CredentialResult::Accepted;
    const R: CredentialResult = CredentialResult::Refused;
    const HOLDBACK: Duration = Duration::from_secs(60);

    fn route(agent: u128, generation: i64, stored: CredentialResult) -> AgentRoute {
        AgentRoute {
            agent_id: Uuid::from_u128(agent),
            label: "bot".to_owned(),
            description: String::new(),
            url: "https://agent.example.test/run".to_owned(),
            protocol: AgentProtocol::AgUi,
            protocol_version: "1".to_owned(),
            generation,
            entry_paths: BTreeSet::new(),
            allow_system_messages: false,
            sealed_credential: None,
            credential_result: stored,
        }
    }

    struct Calls {
        reports: CallReports,
        queue: ReportQueue,
    }

    impl Calls {
        fn new() -> Self {
            let (sender, queue) = report_queue();
            Self {
                reports: CallReports::new(sender, HOLDBACK),
                queue,
            }
        }

        /// One call of agent 1, generation 1: the value of the route and the value of the call.
        fn observe(&self, stored: CredentialResult, value: CredentialResult) {
            self.reports.observe(ORG_A, &route(1, 1, stored), value);
        }

        /// The reports in the queue: agent, generation and value.
        fn taken(&mut self) -> Vec<(u128, i64, CredentialResult)> {
            std::iter::from_fn(|| self.queue.0.try_recv().ok())
                .map(|report| {
                    assert_eq!(report.org, ORG_A);
                    let Observation::Credential(value) = report.observation else {
                        panic!("a credential report");
                    };
                    (report.agent_id.as_u128(), report.generation, value)
                })
                .collect()
        }

        fn values(&mut self) -> Vec<CredentialResult> {
            self.taken().into_iter().map(|(.., value)| value).collect()
        }
    }

    fn credential(result: &str) -> (String, String) {
        ("credential".to_owned(), result.to_owned())
    }

    /// Acceptance criteria 10 and 12.
    #[tokio::test(start_paused = true)]
    async fn the_first_result_goes_out_and_the_same_result_is_held_back() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let mut calls = Calls::new();
        calls.observe(N, A);
        assert_eq!(calls.values(), [A]);
        tokio::time::advance(Duration::from_secs(59)).await;
        calls.observe(N, A);
        assert_eq!(calls.values(), []);
        assert_eq!(report_counts(&snapshotter), BTreeMap::from([(credential("held_back"), 1)]));
        tokio::time::advance(Duration::from_secs(2)).await;
        calls.observe(N, A);
        assert_eq!(calls.values(), [A]);

        let mut calls = Calls::new();
        calls.observe(R, A);
        assert_eq!(calls.values(), [A]);
        let mut calls = Calls::new();
        calls.observe(A, A);
        assert_eq!(calls.values(), []);
        assert_eq!(report_counts(&snapshotter), BTreeMap::new());
    }

    #[tokio::test(start_paused = true)]
    async fn accepted_refused_accepted_gives_three_reports() {
        let mut calls = Calls::new();
        for value in [A, R, A] {
            calls.observe(N, value);
        }
        assert_eq!(calls.values(), [A, R, A]);
    }

    /// SMA-1047 review focus 5: the cached route can be old.
    #[tokio::test(start_paused = true)]
    async fn a_different_value_goes_out_also_when_the_route_is_old() {
        let mut calls = Calls::new();
        calls.observe(A, R);
        calls.observe(A, A);
        assert_eq!(calls.values(), [R, A]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_route_generation_starts_again() {
        let mut calls = Calls::new();
        calls.reports.observe(ORG_A, &route(1, 1, N), A);
        calls.reports.observe(ORG_A, &route(1, 2, N), A);
        assert_eq!(calls.taken(), [(1, 1, A), (1, 2, A)]);
    }

    #[tokio::test(start_paused = true)]
    async fn two_agents_have_their_own_holdback() {
        let mut calls = Calls::new();
        for agent in [1, 2, 1, 2] {
            calls.reports.observe(ORG_A, &route(agent, 1, N), A);
        }
        assert_eq!(calls.taken(), [(1, 1, A), (2, 1, A)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_queue_drops_the_report_and_starts_no_holdback() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let mut calls = Calls::new();
        for n in 0..REPORT_QUEUE as u128 {
            assert!(calls.reports.sender.try_send(entry(n)), "{n}");
        }
        calls.observe(N, A);
        assert_eq!(report_counts(&snapshotter), BTreeMap::from([(credential("dropped"), 1)]));
        calls.queue.0.try_recv().expect("one entry");
        calls.observe(N, A);
        let last = std::iter::from_fn(|| calls.queue.0.try_recv().ok()).last().expect("entries");
        assert_eq!(last.observation, Observation::Credential(A));
        assert_eq!(report_counts(&snapshotter), BTreeMap::new());
    }

    #[tokio::test(start_paused = true)]
    async fn the_map_has_a_maximum() {
        let mut calls = Calls::new();
        let reports = calls.reports.clone();
        let mut observe = |agent: u128| {
            calls.reports.observe(ORG_A, &route(agent, 1, N), A);
            assert_eq!(calls.taken().len(), 1, "{agent}");
        };
        let map = |reports: &CallReports| {
            let sent = lock(&reports.sent);
            (sent.len(), sent.contains_key(&(Uuid::from_u128(0), 1)), sent.contains_key(&(Uuid::from_u128(1), 1)))
        };
        observe(0);
        tokio::time::advance(Duration::from_secs(1)).await;
        for agent in 1..=HOLDBACK_ENTRIES as u128 {
            observe(agent);
        }
        // The oldest entry is gone.
        assert_eq!(map(&reports), (HOLDBACK_ENTRIES, false, true));
    }

    /// An entry that cannot hold back any report goes first.
    #[tokio::test(start_paused = true)]
    async fn an_old_entry_leaves_the_full_map_first() {
        let mut calls = Calls::new();
        for agent in 0..HOLDBACK_ENTRIES as u128 {
            if agent == 5_000 {
                tokio::time::advance(HOLDBACK).await;
            }
            calls.reports.observe(ORG_A, &route(agent, 1, N), A);
            calls.taken();
        }
        calls.reports.observe(ORG_A, &route(20_000, 1, N), A);
        assert_eq!(lock(&calls.reports.sent).len(), 5_001);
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

    #[test]
    fn each_series_of_the_probe_and_of_the_reports_starts_at_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, prime_agent_observation_metrics);
        let got: BTreeMap<(String, Vec<(String, String)>), u64> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| {
                let key = key.key();
                let mut labels: Vec<(String, String)> = key.labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
                labels.sort();
                let DebugValue::Counter(value) = value else {
                    panic!("{} is not a counter", key.name());
                };
                ((key.name().to_owned(), labels), value)
            })
            .collect();

        let mut want = BTreeMap::new();
        let mut series = |name: &str, labels: &[(&str, &str)]| {
            let labels = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            want.insert((name.to_owned(), labels), 0);
        };
        for (kind, result) in [
            ("health", "reachable"),
            ("health", "not_reachable"),
            ("health", "skipped"),
            ("detection", "identified"),
            ("detection", "unknown"),
            ("detection", "incomplete"),
            ("detection", "skipped"),
        ] {
            series(names::GATEWAY_AGENT_PROBES_TOTAL, &[("kind", kind), ("result", result)]);
        }
        for reason in ["not_ready", "host_unimplemented", "task_ended"] {
            series(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, &[("reason", reason)]);
        }
        for kind in ["health", "detection"] {
            for result in ["ok", "full", "failed"] {
                series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, &[("kind", kind), ("result", result)]);
            }
        }
        for kind in ["health", "credential", "framework"] {
            for result in ["sent", "failed", "held_back", "dropped"] {
                series(names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL, &[("kind", kind), ("result", result)]);
            }
        }
        assert_eq!(got, want);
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
