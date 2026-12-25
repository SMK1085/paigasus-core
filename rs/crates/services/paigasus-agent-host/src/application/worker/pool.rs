// SPDX-License-Identifier: Apache-2.0

//! The worker pool (spec §6.1), in the form of `application::scheduler_loop::run_scheduler_loop`
//! (SMA-788). `main` spawns `run_worker_pool` in its `servers` set with a clone of the shutdown
//! watch. The pool starts `concurrency` worker tasks and supervises them. Each task takes a lease
//! with `acquire_next` and serves it with `RunWorker::serve`.
//!
//! No `select!` puts the pool token against `acquire_next` or `serve`: a take that is cut short
//! can drop a lease that the database already gave, and `serve` handles the token itself. Only a
//! sleep is raced with the token, so a shutdown ends a sleep at once.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_observability::names;
use tokio::sync::watch;
use tokio::task::{Id, JoinSet};
use tokio_util::sync::CancellationToken;

use super::run::{LeaseEnd, RunWorker};

/// The settings of the pool. The service config makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSettings {
    /// The number of worker tasks (`worker.concurrency`).
    pub concurrency: u32,
    /// The sleep after an empty poll, before the jitter (`worker.poll_interval_ms`).
    pub poll_interval: Duration,
    /// The ttl of a taken lease.
    pub lease_ttl: Duration,
}

/// The period of the pause sweep of the pool. The two pause gauges change only when a call ends a
/// pause that is over. A task reads the pauses before each claim, but a task inside a run reads
/// none, and a run can last up to `run.timeout_secs` (at most 3600 s). So with every task in a long
/// run, the gauge `agent_host_worker_models_paused` stayed at 1 after the pause ended, and
/// `AgentHostModelRunsPaused` could fire with no pause. With this sweep a gauge is at most 15 s
/// late. That is far below the `max_over_time(...[2m])` window and the `for: 15m` of the alert,
/// and the sweep costs one lock per 15 s.
pub const PAUSE_SWEEP_INTERVAL: Duration = Duration::from_secs(15);

/// `<HOSTNAME or unknown-host>/<pid>`. The pool appends `/<task index>` (spec §6.1).
#[must_use]
pub fn holder_prefix() -> String {
    let host = std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty()).unwrap_or_else(|| "unknown-host".to_owned());
    format!("{host}/{}", std::process::id())
}

/// `interval × jitter`, with `jitter` clamped to [0.9, 1.1] (± 10 %). A NaN jitter counts as 1.
#[must_use]
pub fn poll_sleep(interval: Duration, jitter: f64) -> Duration {
    let jitter = if jitter.is_nan() { 1.0 } else { jitter.clamp(0.9, 1.1) };
    interval.mul_f64(jitter)
}

/// Run the pool until the shutdown watch changes or its sender is gone. The pool then cancels its
/// own token and waits for its tasks. It sets no drain timer: `main` gives the server tasks
/// `DRAIN_TIMEOUT` and then aborts them, and the drop of the pool's `JoinSet` aborts the worker
/// tasks.
///
/// Every `PAUSE_SWEEP_INTERVAL` the pool ends the breaker pauses that are over, so that the pause
/// gauges stay current while every task is inside a run.
///
/// A task that panics restarts with the same index and counts one
/// `AGENT_HOST_WORKER_RESTARTS_TOTAL`. A task that ends while the token is live also restarts and
/// counts (it does not do that today: a task ends only on the token).
///
/// # Errors
///
/// None. The task must not end on an error, because `main` treats an ended task as fatal. It
/// returns `Ok(())` only on shutdown.
pub async fn run_worker_pool(worker: Arc<RunWorker>, leases: Arc<dyn LeaseRepository>, settings: PoolSettings, holder_prefix: String, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
    let token = CancellationToken::new();
    // The pause sweep (see `PAUSE_SWEEP_INTERVAL`). Its interval is absolute, so the other arms of
    // the `select!` below do not restart it.
    let mut sweep = tokio::time::interval_at(tokio::time::Instant::now() + PAUSE_SWEEP_INTERVAL, PAUSE_SWEEP_INTERVAL);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let sweeper = Arc::clone(&worker);
    let task = WorkerTask {
        worker,
        leases,
        settings,
        token: token.clone(),
    };
    let mut tasks = JoinSet::new();
    let mut index_of: HashMap<Id, u32> = HashMap::new();
    let spawn = |tasks: &mut JoinSet<()>, index_of: &mut HashMap<Id, u32>, index: u32, restarted: bool| {
        let holder = format!("{holder_prefix}/{index}");
        let id = tasks.spawn(task.clone().run(holder, restarted)).id();
        index_of.insert(id, index);
    };
    for index in 0..settings.concurrency {
        spawn(&mut tasks, &mut index_of, index, false);
    }
    loop {
        tokio::select! {
            // A new value and a dropped sender both mean shutdown.
            _ = shutdown.changed() => break,
            _ = sweep.tick() => sweeper.sweep_pauses(),
            Some(joined) = tasks.join_next_with_id() => {
                let (id, panicked) = match joined {
                    Ok((id, ())) => (id, false),
                    Err(e) => (e.id(), e.is_panic()),
                };
                let Some(index) = index_of.remove(&id) else { continue };
                if panicked {
                    tracing::error!(index, "a worker task panicked; the pool restarts it");
                } else {
                    tracing::warn!(index, "a worker task ended while the pool runs; the pool restarts it");
                }
                metrics::counter!(names::AGENT_HOST_WORKER_RESTARTS_TOTAL).increment(1);
                spawn(&mut tasks, &mut index_of, index, true);
            }
        }
    }
    token.cancel();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

/// The shared parts of one worker task.
#[derive(Clone)]
struct WorkerTask {
    worker: Arc<RunWorker>,
    leases: Arc<dyn LeaseRepository>,
    settings: PoolSettings,
    token: CancellationToken,
}

impl WorkerTask {
    /// Step 1 of spec §6.1 and the loop around `serve`. A restarted task first sleeps one poll, so
    /// that a task that panics at once does not restart in a hot loop.
    async fn run(self, holder: String, restarted: bool) {
        if restarted && !self.pause(self.jittered()).await {
            return;
        }
        while !self.token.is_cancelled() {
            // A pause after host faults in a row takes no claim. `serve` checks it again before
            // each further claim of a lease. A sleep lasts at most one poll interval, so a task
            // sees that a completed run of another task has ended the pause.
            if let Some(left) = self.worker.pause_left() {
                if !self.pause(left.min(self.settings.poll_interval)).await {
                    return;
                }
                continue;
            }
            let pause = match self.leases.acquire_next(&holder, self.settings.lease_ttl).await {
                Ok(Some(handle)) => match self.worker.serve(handle, &self.token).await {
                    LeaseEnd::Shutdown => return,
                    LeaseEnd::Released => None,
                    LeaseEnd::Dropped => Some(self.settings.poll_interval),
                    // The inbox was a candidate, but its claim found nothing. Without a sleep the
                    // next take could pick the same inbox at once, in a hot loop.
                    LeaseEnd::NothingToClaim => Some(self.jittered()),
                },
                Ok(None) => Some(self.jittered()),
                Err(error) => {
                    tracing::warn!(%holder, %error, "acquire_next failed; the task tries again after one poll");
                    Some(self.jittered())
                }
            };
            if let Some(pause) = pause
                && !self.pause(pause).await
            {
                return;
            }
        }
    }

    fn jittered(&self) -> Duration {
        poll_sleep(self.settings.poll_interval, rand::random_range(0.9..=1.1))
    }

    /// Sleep for `d`, or less when the token is cancelled. It returns false on a cancel.
    async fn pause(&self, d: Duration) -> bool {
        tokio::select! {
            () = self.token.cancelled() => false,
            () = tokio::time::sleep(d) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::Duration;

    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
    use paigasus_agent_host_core::fault::NoFaults;
    use paigasus_agent_host_core::ids::{AgentId, EventId, InboxId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::inbox::{EventStatus, InboxEvent};
    use paigasus_agent_host_core::lease::LeaseHandle;
    use paigasus_agent_host_core::memory::MemoryCaps;
    use paigasus_agent_host_core::retry::RetryPolicy;
    use paigasus_agent_host_core::run::{LeaseToken, RunUsage, ThreadGuard};
    use paigasus_observability::names;
    use serde_json::json;
    use tokio::sync::watch;
    use tokio::time::Instant;
    use uuid::Uuid;

    use super::{PAUSE_SWEEP_INTERVAL, PoolSettings, holder_prefix, poll_sleep, run_worker_pool};
    use crate::adapters::helikon::session::compacted_row;
    use crate::application::lease_keeper::KeeperTiming;
    use crate::application::worker::breaker::{FaultKey, HostFaultSettings};
    use crate::application::worker::ports::{FaultScope, RunEnd, RunLimits, SummaryEnd};
    use crate::application::worker::run::{RunWorker, WorkerPorts, WorkerSettings};
    use crate::application::worker::test_fakes::{
        FakeCapabilities, FakeClaims, FakeCommitter, FakeLeases, FakeResolver, FakeRunner, FakeScreen, FakeSessionReader, FakeSummarizer, TestMemoryStore, counter, empty_tail, gauge, resolved_agent,
    };

    const PREFIX: &str = "host/7";

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn inbox() -> InboxId {
        InboxId::new(u(1), u(2))
    }

    fn handle() -> LeaseHandle {
        LeaseHandle::new(inbox(), LeaseToken(1), format!("{PREFIX}/0"))
    }

    /// A claim of one event.
    fn claim() -> Claim {
        Claim {
            run: RunId::new(u(1), u(200)),
            thread: ThreadId::from_uuid(u(300)),
            lease_token: LeaseToken(1),
            fresh_thread: true,
            events: vec![InboxEvent {
                id: EventId::from_uuid(u(101)),
                inbox: inbox(),
                source: "urn:test".into(),
                ce_id: "1".into(),
                ce_type: "agents.e1".into(),
                thread: None,
                received_at: jiff::Timestamp::UNIX_EPOCH,
                status: EventStatus::Pending,
                attempts: 1,
                not_before: jiff::Timestamp::UNIX_EPOCH,
                claimed_run: None,
                envelope: json!({}),
                data: json!({}),
            }],
        }
    }

    fn worker_settings() -> WorkerSettings {
        WorkerSettings {
            timer_caps: paigasus_agent_host_core::timer::TimerCaps::default(),
            outbox_max_messages_per_run: 5,
            claim: ClaimConfig {
                batch_limit: 20,
                max_attempts: 5,
                thread_ttl: Duration::from_secs(86400),
            },
            timing: KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)).expect("timing"),
            limits: RunLimits {
                max_turns: 16,
                timeout: Duration::from_secs(300),
            },
            retry: RetryPolicy {
                base: Duration::from_secs(30),
                max: Duration::from_secs(1800),
            },
            max_runs_per_lease: 8,
            caps: MemoryCaps::default(),
            host_fault: HostFaultSettings {
                pause_after: 3,
                pause: Duration::from_secs(30),
            },
        }
    }

    fn pool_settings(concurrency: u32, poll_interval: Duration) -> PoolSettings {
        PoolSettings {
            concurrency,
            poll_interval,
            lease_ttl: Duration::from_secs(30),
        }
    }

    /// A real `RunWorker` on the fakes. It returns the lease store too, to read its holder log.
    fn worker(leases: FakeLeases, claims: Vec<Claim>, runner: FakeRunner) -> (Arc<RunWorker>, Arc<FakeLeases>) {
        let (worker, leases, _runner) = worker_and_runner(leases, claims, runner);
        (worker, leases)
    }

    /// The same, with the runner too, to read its call count.
    fn worker_and_runner(leases: FakeLeases, claims: Vec<Claim>, runner: FakeRunner) -> (Arc<RunWorker>, Arc<FakeLeases>, Arc<FakeRunner>) {
        let leases = Arc::new(leases);
        let runner = Arc::new(runner);
        let ports = WorkerPorts {
            timers: None,
            approvals: None,
            ids: std::sync::Arc::new(paigasus_agent_host_core::timer::fake::SeqIds::default()),
            leases: leases.clone(),
            claims: Arc::new(FakeClaims::new(claims)),
            committer: Arc::new(FakeCommitter::default()),
            resolver: Arc::new(FakeResolver::new(Ok(resolved_agent(AgentId::new(u(1), u(5)), PrincipalId::from_uuid(u(6)))))),
            screen: Arc::new(FakeScreen::default()),
            runner: runner.clone(),
            memory: Arc::new(TestMemoryStore::default()),
            faults: Arc::new(NoFaults),
            nonce: || "N1".to_owned(),
            sessions: Arc::new(FakeSessionReader::new(ThreadGuard::default(), empty_tail())),
            summarizer: Arc::new(FakeSummarizer::new(vec![SummaryEnd::Failed { error: "not used".into() }])),
            capabilities: Arc::new(FakeCapabilities(None)),
            compacted_row,
            principals: Arc::new(crate::application::worker::test_fakes::FakePrincipalCheck::member()),
            resolutions: Arc::new(crate::application::worker::test_fakes::FakeResolutions::default()),
            sandbox: None,
        };
        (Arc::new(RunWorker::new(ports, worker_settings())), leases, runner)
    }

    fn completed() -> FakeRunner {
        FakeRunner::ending(RunEnd::Completed {
            output: "done".into(),
            usage: RunUsage::default(),
        })
    }

    /// A wait for the pool task, bounded in (paused) time, so that a pool that does not end fails
    /// the test and does not hang it.
    async fn join_within(limit: Duration, task: tokio::task::JoinHandle<anyhow::Result<()>>) {
        tokio::time::timeout(limit, task)
            .await
            .expect("the pool ends within the limit")
            .expect("the pool task does not panic")
            .expect("the pool returns Ok on shutdown");
    }

    #[test]
    fn the_poll_sleep_stays_within_ten_percent() {
        assert_eq!(poll_sleep(Duration::from_millis(1000), 2.0), Duration::from_millis(1100));
        assert_eq!(poll_sleep(Duration::from_millis(1000), 0.0), Duration::from_millis(900));
        assert_eq!(poll_sleep(Duration::from_millis(1000), 1.0), Duration::from_millis(1000));
        assert_eq!(poll_sleep(Duration::from_millis(1000), f64::NAN), Duration::from_millis(1000), "a NaN jitter is no jitter");
    }

    #[test]
    fn the_holder_names_host_and_pid() {
        let prefix = holder_prefix();
        assert!(prefix.ends_with(&format!("/{}", std::process::id())), "{prefix}");
        assert!(!prefix.starts_with('/'), "the host part is never empty: {prefix}");
    }

    /// The pause sweep: a model pause ends while no task reads a pause. A task inside a long run
    /// reads none; here the only task sleeps a poll of 3600 s, which has the same effect. The sweep
    /// sets the gauge to 0 at most `PAUSE_SWEEP_INTERVAL` after the end of the pause.
    #[tokio::test(start_paused = true)]
    async fn the_sweep_ends_a_model_pause_while_no_task_reads_it() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let (worker, leases) = worker(FakeLeases::new(Ok(())), Vec::new(), completed());
        let start = Instant::now();
        for _ in 0..3 {
            worker.breaker().record_host_fault(FaultKey::Model("m"), start, start);
        }
        assert_eq!(gauge(&recorder, names::AGENT_HOST_WORKER_MODELS_PAUSED), Some(1.0), "the model pauses");
        let task = tokio::spawn(run_worker_pool(Arc::clone(&worker), leases.clone(), pool_settings(1, Duration::from_secs(3600)), PREFIX.to_owned(), rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(leases.holders().len(), 1, "the task polled once and now sleeps for about 3600 s");
        // The pause of 30 s ends at 30 s. The sweep runs every 15 s, so the gauge is 0 by 45 s.
        tokio::time::sleep_until(start + Duration::from_secs(30) + PAUSE_SWEEP_INTERVAL + Duration::from_millis(1)).await;
        assert_eq!(leases.holders().len(), 1, "no task read a pause in the meantime");
        assert_eq!(gauge(&recorder, names::AGENT_HOST_WORKER_MODELS_PAUSED), Some(0.0), "the sweep ended the model pause");
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
    }

    /// Review Focus 2: a shutdown ends a poll sleep at once, not at the end of the sleep.
    #[tokio::test(start_paused = true)]
    async fn shutdown_ends_a_poll_sleep_at_once() {
        let (tx, rx) = watch::channel(());
        let (worker, leases) = worker(FakeLeases::new(Ok(())), Vec::new(), completed());
        let started = Instant::now();
        let task = tokio::spawn(run_worker_pool(worker, leases.clone(), pool_settings(1, Duration::from_secs(60)), PREFIX.to_owned(), rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(leases.holders().len(), 1, "the task polled once and now sleeps for 60 s");

        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_millis(500), task).await;
        assert!(started.elapsed() < Duration::from_secs(2), "the pool ended after {:?}", started.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_panicking_task_restarts_with_its_index() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let (worker, leases) = worker(FakeLeases::new(Ok(())).with_next(vec![handle()]), vec![claim()], completed().panics_once());
        let task = tokio::spawn(run_worker_pool(worker, leases.clone(), pool_settings(1, Duration::from_secs(1)), PREFIX.to_owned(), rx));
        tokio::time::sleep(Duration::from_secs(10)).await;

        let holders = leases.holders();
        assert!(holders.len() >= 2, "the task acquires again after the panic: {holders:?}");
        assert!(holders.iter().all(|h| h == &format!("{PREFIX}/0")), "the new task keeps index 0: {holders:?}");
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
        assert_eq!(counter(&recorder, names::AGENT_HOST_WORKER_RESTARTS_TOTAL, None), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_pool_starts_concurrency_tasks() {
        let (tx, rx) = watch::channel(());
        let (worker, leases) = worker(FakeLeases::new(Ok(())), Vec::new(), completed());
        let task = tokio::spawn(run_worker_pool(worker, leases.clone(), pool_settings(3, Duration::from_secs(1)), PREFIX.to_owned(), rx));
        tokio::time::sleep(Duration::from_millis(100)).await;

        let holders: HashSet<String> = leases.holders().into_iter().collect();
        let want: HashSet<String> = (0..3).map(|i| format!("{PREFIX}/{i}")).collect();
        assert_eq!(holders, want);
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
    }

    fn host_fault_end() -> RunEnd {
        RunEnd::HostFault {
            error: "link down".into(),
            retry_after: None,
            scope: FaultScope::Host,
        }
    }

    fn three_faults_then_completed() -> FakeRunner {
        FakeRunner::sequence(vec![
            host_fault_end(),
            host_fault_end(),
            host_fault_end(),
            RunEnd::Completed {
                output: "done".into(),
                usage: RunUsage::default(),
            },
        ])
    }

    #[tokio::test(start_paused = true)]
    async fn three_host_faults_pause_the_pool_and_a_completed_run_resets_it() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let leases = FakeLeases::new(Ok(())).with_next(vec![handle(), handle(), handle(), handle()]);
        let (worker, leases, runner) = worker_and_runner(leases, vec![claim(), claim(), claim(), claim()], three_faults_then_completed());
        let task = tokio::spawn(run_worker_pool(worker, leases, pool_settings(1, Duration::from_secs(1)), PREFIX.to_owned(), rx));

        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(runner.calls(), 3);
        assert_eq!(gauge(&recorder, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED), Some(1.0));
        // The read above reset the gauge to 0. A new recorder shows `None` unless the pool sets
        // the gauge again, so the read below can fail.
        let after = DebuggingRecorder::new();
        let _after = metrics::set_default_local_recorder(&after);
        tokio::time::sleep(Duration::from_secs(19)).await;
        assert_eq!(runner.calls(), 3, "no claim during the pause");
        tokio::time::sleep(Duration::from_secs(11)).await;
        assert_eq!(runner.calls(), 4, "the first claim after the pause completes");
        assert_eq!(gauge(&after, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED), Some(0.0));
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
    }

    /// A completed run of one task ends the pause. A second task that sleeps in the pause
    /// claims again within one poll interval, and does not wait for the old deadline (30 s).
    #[tokio::test(start_paused = true)]
    async fn a_completed_run_ends_the_pause_of_a_sleeping_task_within_one_poll() {
        let (tx, rx) = watch::channel(());
        let handles = (0..10).map(|_| handle()).collect();
        let leases = FakeLeases::new(Ok(())).with_next(handles);
        // Call 1 completes after 5 s. Calls 2 to 4 are host faults, which start the pause (30 s).
        let runner = FakeRunner::sequence(vec![
            RunEnd::Completed {
                output: "done".into(),
                usage: RunUsage::default(),
            },
            host_fault_end(),
            host_fault_end(),
            host_fault_end(),
            RunEnd::Completed {
                output: "done".into(),
                usage: RunUsage::default(),
            },
        ])
        .with_first_call_delay(Duration::from_secs(5));
        let (worker, leases, runner) = worker_and_runner(leases, (0..10).map(|_| claim()).collect(), runner);
        let task = tokio::spawn(run_worker_pool(worker, leases.clone(), pool_settings(2, Duration::from_secs(1)), PREFIX.to_owned(), rx));
        let second = format!("{PREFIX}/1");
        let second_polls = || leases.holders().iter().filter(|h| **h == second).count();

        tokio::time::sleep(Duration::from_millis(4500)).await;
        assert_eq!(runner.calls(), 4, "the three faults and the slow run have started");
        // One lease serves the three faulting claims, so the second task polled once.
        assert_eq!(second_polls(), 1, "the second task is in the pause and takes no claim");
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(second_polls() > 1, "the second task claims again within one poll after the run completed, not at 30 s");
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
    }

    /// Ruling F1: one lease serves up to `max_runs_per_lease` (8) claims, and the pause stops the
    /// claims inside that lease too. Without the check in `serve`, the fourth claim runs at once.
    #[tokio::test(start_paused = true)]
    async fn a_pause_stops_a_further_claim_inside_the_same_lease() {
        let (tx, rx) = watch::channel(());
        let leases = FakeLeases::new(Ok(())).with_next(vec![handle()]);
        let (worker, leases, runner) = worker_and_runner(leases, vec![claim(), claim(), claim(), claim()], three_faults_then_completed());
        let task = tokio::spawn(run_worker_pool(worker, leases.clone(), pool_settings(1, Duration::from_secs(1)), PREFIX.to_owned(), rx));

        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(runner.calls(), 3, "the fourth claim of the same lease waits for the pause to end");
        assert_eq!(leases.releases(), 1, "the worker released the lease at the pause");
        tx.send(()).expect("send the shutdown");
        join_within(Duration::from_secs(5), task).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_sender_ends_the_pool() {
        let (tx, rx) = watch::channel(());
        let (worker, leases) = worker(FakeLeases::new(Ok(())), Vec::new(), completed());
        let task = tokio::spawn(run_worker_pool(worker, leases, pool_settings(2, Duration::from_secs(60)), PREFIX.to_owned(), rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(tx);
        join_within(Duration::from_millis(500), task).await;
    }
}
