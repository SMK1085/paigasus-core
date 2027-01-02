// SPDX-License-Identifier: Apache-2.0

//! The probe worker of the external agents (SMA-1047, spec section 7.2): one task for each replica and for
//! each probe kind. So the slow detection probes (SMA-1052) never take a place of a health probe.
//!
//! It claims only as many rows as it has free probe places. So each claimed row starts its probe at once,
//! and no replica holds work that it does not do. Each result goes to the report task when its probe ends.

use std::sync::Arc;
use std::time::Duration;

use paigasus_observability::names;
use tokio::sync::watch;
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;

use crate::application::agent_reports::ReportSender;
use crate::domain::agent_probe::{AgentObservations, AgentProber, ClaimedWork, ObservationReport, ProbeEnd, ProbeKind, ProbeWork};
use crate::domain::agent_routes::AgentSourceError;

/// The rows of one claim at most.
pub const MAX_CLAIM: usize = 50;
/// A claim of the agent host must be longer than one probe and this time.
const CLAIM_MARGIN: Duration = Duration::from_secs(2);

/// The times and the size of the probe worker.
#[derive(Debug, Clone, Copy)]
pub struct ProbeWorkerSettings {
    /// The time from one claim to the next, when the claim was not full.
    pub tick: Duration,
    /// The first claim comes after a random time up to this one.
    pub first_delay_max: Duration,
    /// The time to the next claim after the answer "not supported".
    pub host_pause: Duration,
    /// The probes that are open at the same time.
    pub max_parallel: usize,
    /// The time limit of one probe.
    pub probe_limit: Duration,
}

/// Claims probe work, probes and gives each result to the report task.
pub struct ProbeWorker {
    source: Arc<dyn AgentObservations>,
    prober: Arc<dyn AgentProber>,
    kind: ProbeKind,
    reports: ReportSender,
    settings: ProbeWorkerSettings,
    // Each flag gives one log line for a state, not one for each claim.
    not_ready: bool,
    unimplemented: bool,
    warned_short_claim: bool,
}

impl ProbeWorker {
    #[must_use]
    pub fn new(source: Arc<dyn AgentObservations>, prober: Arc<dyn AgentProber>, reports: ReportSender, settings: ProbeWorkerSettings) -> Self {
        Self {
            source,
            kind: prober.kind(),
            prober,
            reports,
            settings,
            not_ready: false,
            unimplemented: false,
            warned_short_claim: false,
        }
    }

    /// Run until the shutdown, or until the report task ends. The end drops each open probe.
    pub async fn run(mut self, mut shutdown: watch::Receiver<()>) {
        let mut probes = JoinSet::new();
        // The last claim was full: the next one does not wait for the tick.
        let mut full = false;
        // The replicas of one deployment must not ask at the same moment.
        let mut next = Instant::now() + self.settings.first_delay_max.mul_f64(rand::random::<f64>());
        loop {
            while let Some(done) = probes.try_join_next() {
                ended(self.kind, done);
            }
            if self.reports.is_closed() {
                return;
            }
            let free = self.settings.max_parallel.saturating_sub(probes.len());
            if free > 0 && (full || Instant::now() >= next) {
                let started = Instant::now();
                // A replica that cannot probe must not take the work of the replicas that can.
                if !self.prober.ready() {
                    self.pause_not_ready();
                    (full, next) = (false, started + self.settings.tick);
                    continue;
                }
                self.not_ready = false;
                let max = free.min(MAX_CLAIM);
                let answer = tokio::select! {
                    _ = shutdown.changed() => return,
                    answer = self.source.claim(self.kind, u32::try_from(max).unwrap_or(u32::MAX)) => answer,
                };
                (full, next) = self.start(max, started, answer, &mut probes);
                continue;
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                Some(done) = probes.join_next(), if !probes.is_empty() => ended(self.kind, done),
                () = tokio::time::sleep_until(next), if free > 0 => {}
            }
        }
    }

    fn pause_not_ready(&mut self) {
        if !self.not_ready {
            self.not_ready = true;
            pause("not_ready");
            tracing::warn!(
                kind = self.kind.as_str(),
                "the gateway cannot probe the external agents: it did not resolve each server name that it must refuse yet"
            );
        }
    }

    /// Start the probes of one claim. The answer says whether the claim was full, and gives the time of
    /// the next tick.
    fn start(&mut self, max: usize, started: Instant, answer: Result<ClaimedWork, AgentSourceError>, probes: &mut JoinSet<()>) -> (bool, Instant) {
        let next = started + self.settings.tick;
        let kind = self.kind;
        let claimed = match answer {
            Ok(claimed) => claimed,
            Err(error) => {
                claim(kind, "failed");
                if error != AgentSourceError::Unsupported {
                    // The text of the error holds a gRPC code or a config key: no address and no path.
                    tracing::warn!(kind = kind.as_str(), %error, "the claim of the agent probes failed");
                    return (false, next);
                }
                if !self.unimplemented {
                    self.unimplemented = true;
                    pause("host_unimplemented");
                    tracing::warn!(
                        kind = kind.as_str(),
                        pause_secs = self.settings.host_pause.as_secs(),
                        "the agent host does not serve ClaimAgentProbes: it is older than this gateway. The gateway makes no probe in the pause"
                    );
                }
                return (false, started + self.settings.host_pause);
            }
        };
        self.unimplemented = false;
        let full = claimed.returned >= max;
        claim(kind, if full { "full" } else { "ok" });
        if !self.warned_short_claim && claimed.claim <= self.settings.probe_limit.saturating_add(CLAIM_MARGIN) {
            self.warned_short_claim = true;
            tracing::warn!(
                kind = kind.as_str(),
                claim_secs = claimed.claim.as_secs(),
                "the claim of the agent host is short: a second replica can claim an agent while the first probe runs"
            );
        }
        let usable = !claimed.work.is_empty();
        let mut count = 0;
        for work in claimed.work.into_iter().take(max) {
            probes.spawn(probe_one(Arc::clone(&self.prober), self.reports.clone(), work));
            count += 1;
        }
        // The rows that the gateway cannot probe.
        probed(kind, "skipped", claimed.returned.saturating_sub(count) as u64);
        // A full claim with no usable row waits for the tick. Else a defect of the host makes a loop with no pause.
        (full && usable, next)
    }
}

/// One probe and its report. The probe keeps its place until its report is in the queue.
async fn probe_one(prober: Arc<dyn AgentProber>, reports: ReportSender, work: ProbeWork) {
    let (kind, started) = (prober.kind(), Instant::now());
    let end = prober.probe(&work).await;
    probed(kind, end.result, 1);
    // A fault of the gateway is not a probe of the agent.
    if end != ProbeEnd::SKIPPED {
        metrics::histogram!(names::GATEWAY_AGENT_PROBE_DURATION_SECONDS, "kind" => kind.as_str()).record(started.elapsed().as_secs_f64());
        tracing::debug!(kind = kind.as_str(), agent = %work.agent_id, result = end.code, "agent probe ended");
    }
    let Some(observation) = end.observation else { return };
    reports
        .send(ObservationReport {
            org: work.org,
            agent_id: work.agent_id,
            generation: work.generation,
            observation,
        })
        .await;
}

/// A probe task ended. A panic frees the place too, and the line does not hold the text of the panic.
fn ended(kind: ProbeKind, done: Result<(), JoinError>) {
    if done.is_err_and(|error| error.is_panic()) {
        probed(kind, "skipped", 1);
        tracing::error!(kind = kind.as_str(), "a probe of an external agent panicked");
    }
}

fn probed(kind: ProbeKind, result: &'static str, count: u64) {
    metrics::counter!(names::GATEWAY_AGENT_PROBES_TOTAL, "kind" => kind.as_str(), "result" => result).increment(count);
}

fn claim(kind: ProbeKind, result: &'static str) {
    metrics::counter!(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "kind" => kind.as_str(), "result" => result).increment(1);
}

/// Count the end of a task of the probe or of the reports that no shutdown asked for.
pub fn count_task_ended() {
    pause("task_ended");
}

fn pause(reason: &'static str) {
    metrics::counter!(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "reason" => reason).increment(1);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use tokio::sync::Semaphore;
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    use super::*;
    use crate::application::agent_reports::{ReportTimes, report_queue, run_reports};
    use crate::domain::agent_probe::{ClaimedWork, Observation, ProbeFailure, ProbeResult};
    use crate::test_support::{Claim, FakeObservations, ORG_A};

    /// What one probe of the fake does.
    enum Behave {
        Now(ProbeResult),
        After(Duration, ProbeResult),
        /// Until the test releases it.
        Held,
        Panic,
    }

    type Script = Box<dyn Fn(&ProbeWork) -> Behave + Send + Sync>;

    struct FakeProber {
        kind: ProbeKind,
        ready: AtomicBool,
        script: Script,
        released: Semaphore,
        open: Arc<AtomicUsize>,
    }

    struct Open(Arc<AtomicUsize>);

    impl Drop for Open {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl AgentProber for FakeProber {
        fn kind(&self) -> ProbeKind {
            self.kind
        }

        fn ready(&self) -> bool {
            self.ready.load(Ordering::SeqCst)
        }

        async fn probe(&self, work: &ProbeWork) -> ProbeEnd {
            self.open.fetch_add(1, Ordering::SeqCst);
            let _open = Open(Arc::clone(&self.open));
            let result = match (self.script)(work) {
                Behave::Now(result) => result,
                Behave::After(time, result) => {
                    tokio::time::sleep(time).await;
                    result
                }
                Behave::Held => {
                    self.released.acquire().await.expect("the semaphore is open").forget();
                    ProbeResult::Reachable
                }
                Behave::Panic => panic!("a probe panics"),
            };
            ProbeEnd::health(work, result)
        }
    }

    fn row(n: u128) -> ProbeWork {
        ProbeWork {
            org: ORG_A,
            agent_id: Uuid::from_u128(n),
            url: format!("https://canary-{n}.example.test/canary-run"),
            health_path: Some("/canary-health".to_owned()),
            generation: 3,
            claim_id: format!("claim-{n}"),
        }
    }

    const LIMIT: Duration = Duration::from_secs(5);

    fn settings(max_parallel: usize) -> ProbeWorkerSettings {
        ProbeWorkerSettings {
            tick: Duration::from_secs(15),
            first_delay_max: Duration::ZERO,
            host_pause: Duration::from_secs(300),
            max_parallel,
            probe_limit: LIMIT,
        }
    }

    struct Run {
        source: Arc<FakeObservations>,
        prober: Arc<FakeProber>,
        stop: watch::Sender<()>,
        worker: JoinHandle<()>,
        start: Instant,
    }

    impl Run {
        /// The health worker and the real report task. `prepare` runs before the first claim.
        fn start(settings: ProbeWorkerSettings, script: impl Fn(&ProbeWork) -> Behave + Send + Sync + 'static, prepare: impl FnOnce(&FakeObservations, &FakeProber)) -> Self {
            Self::start_kind(ProbeKind::Health, settings, script, prepare)
        }

        fn start_kind(kind: ProbeKind, settings: ProbeWorkerSettings, script: impl Fn(&ProbeWork) -> Behave + Send + Sync + 'static, prepare: impl FnOnce(&FakeObservations, &FakeProber)) -> Self {
            let source = Arc::new(FakeObservations::default());
            let prober = Arc::new(FakeProber {
                kind,
                ready: AtomicBool::new(true),
                script: Box::new(script),
                released: Semaphore::new(0),
                open: Arc::default(),
            });
            prepare(&source, &prober);
            let (sender, queue) = report_queue();
            let (stop, shutdown) = watch::channel(());
            tokio::spawn(run_reports(queue, Arc::clone(&source) as _, ReportTimes::default(), shutdown.clone()));
            let worker = ProbeWorker::new(Arc::clone(&source) as _, Arc::clone(&prober) as _, sender, settings);
            let start = Instant::now();
            let worker = tokio::spawn(worker.run(shutdown));
            Self { source, prober, stop, worker, start }
        }

        /// Run until `secs` after the start.
        async fn until(&self, secs: u64) {
            tokio::time::sleep_until(self.start + Duration::from_secs(secs)).await;
        }

        fn secs(&self, at: Instant) -> u64 {
            at.duration_since(self.start).as_secs()
        }

        /// The second and the size of each claim.
        fn claims(&self) -> Vec<(u64, u32)> {
            self.source.claims().iter().map(|c| (self.secs(c.at), c.max)).collect()
        }

        fn reported(&self) -> Vec<ObservationReport> {
            self.source.reports().into_iter().flat_map(|(_, group)| group).collect()
        }
    }

    fn held(_: &ProbeWork) -> Behave {
        Behave::Held
    }

    fn reachable(_: &ProbeWork) -> Behave {
        Behave::Now(ProbeResult::Reachable)
    }

    /// Each series of the probe that is above 0. One snapshot clears the counters.
    fn probe_counts(snapshotter: &Snapshotter) -> BTreeMap<(String, String), u64> {
        let mut out = BTreeMap::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            let key = key.key();
            if let DebugValue::Counter(n @ 1..) = value
                && key.name().starts_with("gateway_agent_probe")
            {
                let label = key.labels().find(|l| l.key() != "kind").map(|l| l.value().to_owned()).unwrap_or_default();
                out.insert((key.name().to_owned(), label), n);
            }
        }
        out
    }

    fn series(name: &str, label: &str, n: u64) -> ((String, String), u64) {
        ((name.to_owned(), label.to_owned()), n)
    }

    /// Acceptance criterion 11.
    #[tokio::test(start_paused = true)]
    async fn a_full_claim_is_followed_when_a_place_is_free() {
        for (max_parallel, due, second_claim_at) in [(50, 50, 2), (50, 49, 15), (8, 8, 2), (8, 7, 15)] {
            let run = Run::start(settings(max_parallel), held, |source, _| source.add_due((0..due as u128).map(row)));
            run.until(2).await;
            assert_eq!(run.claims().len(), 1, "{max_parallel} {due}");
            run.prober.released.add_permits(1);
            run.until(16).await;
            let claims = run.claims();
            assert_eq!(claims[0], (0, max_parallel as u32), "{max_parallel} {due}");
            assert_eq!(claims[1], (second_claim_at, (max_parallel - due + 1) as u32), "{max_parallel} {due}");
        }
    }

    /// Acceptance criteria 1 and 2, the gateway half. 50 agents, 16 places. 49 agents time out after 5 s.
    /// The healthy agent is last in the due list, and then in the middle, where slow probes start after it.
    /// The first 16 probes end at different times. So the later ones start at different times, and a probe
    /// is open at each moment of the first round.
    #[tokio::test(start_paused = true)]
    async fn a_healthy_agent_between_slow_ones_is_reported_in_time() {
        const HEALTHY: u128 = 999;
        for position in [49_usize, 19] {
            let round = AtomicUsize::new(0);
            let first: Vec<AtomicBool> = (0..16).map(|_| AtomicBool::new(true)).collect();
            let script = move |work: &ProbeWork| {
                if work.agent_id.as_u128() != HEALTHY {
                    let n = work.agent_id.as_u128() as usize;
                    let time = match first.get(n) {
                        Some(first) if first.swap(false, Ordering::SeqCst) => Duration::from_millis(300 * (n as u64 + 1)),
                        _ => LIMIT,
                    };
                    return Behave::After(time, ProbeResult::NotReachable(ProbeFailure::Timeout));
                }
                Behave::Now(match round.fetch_add(1, Ordering::SeqCst) {
                    1 => ProbeResult::NotReachable(ProbeFailure::Connect),
                    _ => ProbeResult::Reachable,
                })
            };
            let run = Run::start(settings(16), script, |source, _| {
                let mut rows: Vec<ProbeWork> = (0..49).map(row).collect();
                rows.insert(position, row(HEALTHY));
                source.add_due(rows);
                source.due_again(Duration::from_secs(60));
            });
            run.until(170).await;

            let healthy = Uuid::from_u128(HEALTHY);
            let claimed: Vec<Instant> = run.source.claims().into_iter().filter(|c: &Claim| c.agents.contains(&healthy)).map(|c| c.at).collect();
            let mut reported = Vec::new();
            for (at, group) in run.source.reports() {
                for report in group.into_iter().filter(|r| r.agent_id == healthy) {
                    let Observation::Health { result, .. } = report.observation else {
                        panic!("a health report");
                    };
                    reported.push((at, result));
                }
            }
            let results: Vec<Result<(), ProbeFailure>> = reported.iter().map(|(_, result)| *result).collect();
            assert_eq!(results, [Ok(()), Err(ProbeFailure::Connect), Ok(())], "position {position}");
            assert_eq!(claimed.len(), 3, "position {position}");
            for (claimed, (at, _)) in claimed.into_iter().zip(reported) {
                assert!(
                    at - claimed <= LIMIT + Duration::from_secs(1),
                    "position {position}: {:?} after the claim at {}",
                    at - claimed,
                    run.secs(claimed)
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_claim_size_is_the_number_of_free_places() {
        // At most 50 rows.
        let run = Run::start(settings(64), held, |_, _| {});
        run.until(1).await;
        assert_eq!(run.claims(), [(0, 50)]);

        let run = Run::start(settings(8), held, |source, _| source.add_due((0..3).map(row)));
        run.until(16).await;
        assert_eq!(run.claims(), [(0, 8), (15, 5)]);

        // No free place: no claim, and then a claim when a place is free.
        let run = Run::start(settings(2), held, |source, _| source.add_due((0..2).map(row)));
        run.until(40).await;
        assert_eq!(run.claims(), [(0, 2)]);
        run.prober.released.add_permits(1);
        run.until(41).await;
        assert_eq!(run.claims(), [(0, 2), (40, 1)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gateway_that_is_not_ready_makes_no_claim_and_logs_one_time() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Run::start(settings(4), reachable, |_, prober| prober.ready.store(false, Ordering::SeqCst));
        run.until(61).await;
        assert_eq!(run.claims(), []);
        assert_eq!(logs.text().matches("the gateway cannot probe").count(), 1, "{}", logs.text());
        assert_eq!(probe_counts(&snapshotter), BTreeMap::from([series(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "not_ready", 1)]));
        run.prober.ready.store(true, Ordering::SeqCst);
        run.until(76).await;
        assert_eq!(run.claims(), [(75, 4)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fault_of_the_gateway_gives_no_report() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Run::start(settings(4), |_| Behave::Now(ProbeResult::GatewayNotReady), |source, _| source.add_due([row(1)]));
        run.until(5).await;
        assert_eq!(run.reported(), []);
        let want = BTreeMap::from([series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "ok", 1), series(names::GATEWAY_AGENT_PROBES_TOTAL, "skipped", 1)]);
        assert_eq!(probe_counts(&snapshotter), want);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_result_goes_to_the_report() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let script = |work: &ProbeWork| match work.agent_id.as_u128() {
            1 => Behave::Now(ProbeResult::Reachable),
            _ => Behave::Now(ProbeResult::NotReachable(ProbeFailure::HttpStatus(503))),
        };
        let run = Run::start(settings(2), script, |source, _| source.add_due([row(1), row(2)]));
        run.until(5).await;
        let mut reports = run.reported();
        reports.sort_by_key(|r| r.agent_id);
        let want = |n: u128, result| ObservationReport {
            org: ORG_A,
            agent_id: Uuid::from_u128(n),
            generation: 3,
            observation: Observation::Health {
                claim_id: format!("claim-{n}"),
                result,
            },
        };
        assert_eq!(reports, [want(1, Ok(())), want(2, Err(ProbeFailure::HttpStatus(503)))]);
        // A full claim, then one with no due row.
        let want = BTreeMap::from([
            series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "full", 1),
            series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "ok", 1),
            series(names::GATEWAY_AGENT_PROBES_TOTAL, "reachable", 1),
            series(names::GATEWAY_AGENT_PROBES_TOTAL, "not_reachable", 1),
        ]);
        assert_eq!(probe_counts(&snapshotter), want);
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_agent_host_gets_the_next_claim_after_300_s() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Run::start(settings(4), reachable, |source, _| {
            source.answer_claims([Err(AgentSourceError::Unsupported), Err(AgentSourceError::Unsupported)]);
        });
        run.until(299).await;
        assert_eq!(run.claims(), [(0, 4)]);
        run.until(601).await;
        assert_eq!(run.claims(), [(0, 4), (300, 4), (600, 4)]);
        let want = BTreeMap::from([
            series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "failed", 2),
            series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "ok", 1),
            series(names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "host_unimplemented", 1),
        ]);
        assert_eq!(probe_counts(&snapshotter), want);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_claim_is_tried_again_at_the_next_tick() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Run::start(settings(4), reachable, |source, _| {
            source.answer_claims([Err(AgentSourceError::Unavailable("agent host Unavailable".to_owned()))]);
        });
        run.until(16).await;
        assert_eq!(run.claims(), [(0, 4), (15, 4)]);
        let want = BTreeMap::from([series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "failed", 1), series(names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "ok", 1)]);
        assert_eq!(probe_counts(&snapshotter), want);
    }

    /// Plan decision P8: a defect of the agent host must not make a loop with no pause.
    #[tokio::test(start_paused = true)]
    async fn a_full_claim_with_no_usable_row_waits_for_the_tick() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let run = Run::start(settings(4), reachable, |source, _| {
            source.answer_claims([Ok(ClaimedWork {
                returned: 4,
                work: Vec::new(),
                claim: Duration::from_secs(90),
            })]);
        });
        run.until(16).await;
        assert_eq!(run.claims(), [(0, 4), (15, 4)]);
        assert_eq!(probe_counts(&snapshotter).get(&(names::GATEWAY_AGENT_PROBES_TOTAL.to_owned(), "skipped".to_owned())), Some(&4));
    }

    #[tokio::test(start_paused = true)]
    async fn a_short_claim_time_gives_one_warning() {
        for (claim, lines) in [(7, 1), (8, 0)] {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs();
            let run = Run::start(settings(4), reachable, |source, _| source.claim_time(Duration::from_secs(claim)));
            run.until(31).await;
            assert_eq!(run.claims().len(), 3);
            assert_eq!(logs.text().matches("the claim of the agent host is short").count(), lines, "{claim}: {}", logs.text());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_that_panics_frees_its_place() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        let script = |work: &ProbeWork| match work.agent_id.as_u128() {
            1 => Behave::Panic,
            _ => Behave::Now(ProbeResult::Reachable),
        };
        let run = Run::start(settings(1), script, |source, _| source.add_due([row(1), row(2)]));
        run.until(5).await;
        assert_eq!(run.reported().iter().map(|r| r.agent_id.as_u128()).collect::<Vec<_>>(), [2]);
        assert_eq!(probe_counts(&snapshotter).get(&(names::GATEWAY_AGENT_PROBES_TOTAL.to_owned(), "skipped".to_owned())), Some(&1));
    }

    #[tokio::test(start_paused = true)]
    async fn the_worker_ends_at_the_shutdown_and_drops_open_probes() {
        let run = Run::start(settings(4), held, |source, _| source.add_due((0..2).map(row)));
        run.until(1).await;
        let open = Arc::clone(&run.prober.open);
        assert_eq!(open.load(Ordering::SeqCst), 2);
        let signal = Instant::now();
        run.stop.send(()).expect("the tasks listen");
        tokio::time::timeout(Duration::from_secs(60), run.worker).await.expect("the worker ends").expect("no panic");
        assert_eq!(signal.elapsed(), Duration::ZERO);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(open.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_holds_no_url() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let script = |_: &ProbeWork| Behave::Now(ProbeResult::NotReachable(ProbeFailure::Dns));
        let run = Run::start(settings(4), script, |source, _| {
            source.add_due([row(1)]);
            source.claim_time(Duration::from_secs(1));
        });
        run.until(5).await;
        assert!(logs.text().contains(&Uuid::from_u128(1).to_string()) && logs.text().contains("dns-failed"), "{}", logs.text());
        assert!(!logs.text().contains("canary"), "{}", logs.text());
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_claim_comes_in_the_first_15_s() {
        let settings = ProbeWorkerSettings {
            first_delay_max: Duration::from_secs(15),
            ..settings(4)
        };
        let runs: Vec<Run> = (0..8).map(|_| Run::start(settings, reachable, |_, _| {})).collect();
        tokio::time::sleep(Duration::from_millis(15_001)).await;
        let delays: Vec<Duration> = runs.iter().map(|run| run.source.claims().first().expect("a claim").at - run.start).collect();
        // The delay is random, so the replicas do not all ask at the same moment.
        assert!(delays.iter().any(|delay| *delay != delays[0]), "{delays:?}");
    }

    /// SMA-1052: each worker claims only its own kind, and its metrics show the kind.
    #[tokio::test(start_paused = true)]
    async fn a_worker_claims_only_the_kind_of_its_prober() {
        for kind in [ProbeKind::Health, ProbeKind::Detection] {
            let recorder = DebuggingRecorder::new();
            let snapshotter = recorder.snapshotter();
            let _recorder = metrics::set_default_local_recorder(&recorder);
            let run = Run::start_kind(kind, settings(4), reachable, |source, _| source.add_due([row(1)]));
            run.until(5).await;
            assert_eq!(run.source.claims().iter().map(|c| c.kind).collect::<Vec<_>>(), [kind]);
            let kinds: std::collections::BTreeSet<_> = snapshotter
                .snapshot()
                .into_vec()
                .into_iter()
                .filter(|(key, _, _, value)| key.key().name().starts_with("gateway_agent_probe") && !matches!(value, DebugValue::Counter(0)))
                .map(|(key, ..)| key.key().labels().find(|l| l.key() == "kind").expect("the label").value().to_owned())
                .collect();
            assert_eq!(kinds, [kind.as_str().to_owned()].into());
        }
    }
}
