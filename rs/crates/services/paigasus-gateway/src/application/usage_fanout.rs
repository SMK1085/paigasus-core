// SPDX-License-Identifier: Apache-2.0

//! The sink of the usage records (SMA-1122): a bounded queue and a worker for a [`UsageBackend`].
//!
//! [`UsageFanout::record`] is on the request path. It uses `try_send` only, so a slow or dead
//! backend never delays a request. A record that cannot wait is dropped and counted. One queue
//! exists today, `store`. An export gets its own queue, so that one backend cannot fill the queue of
//! another one.
//!
//! The depth counts each record that the sink accepted and the worker did not yet write or drop.
//!
//! A backend that panics loses the batch of that call only. The worker goes on.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::FutureExt;
use metrics::{counter, gauge};
use paigasus_observability::names;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::application::warn_limit::WarnLimiter;
use crate::domain::usage::{UsageBackend, UsageBackendError, UsageKind, UsageOutcome, UsageRecord, UsageSink};

/// The `sink` label of the one queue.
const STORE: &str = "store";
/// The first delay before a batch goes out again.
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);
/// At most one warn of a drop in each window.
const WARN_WINDOW: Duration = Duration::from_secs(60);

/// Why a record was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    QueueFull,
    RefusalShed,
    SystemShed,
    Rejected,
    /// The backend panicked during the write of the record.
    BackendPanic,
    /// The worker ended while the gateway runs.
    WorkerDead,
    Shutdown,
}

impl Lost {
    const ALL: [Lost; 7] = [
        Lost::QueueFull,
        Lost::RefusalShed,
        Lost::SystemShed,
        Lost::Rejected,
        Lost::BackendPanic,
        Lost::WorkerDead,
        Lost::Shutdown,
    ];

    fn as_label(self) -> &'static str {
        match self {
            Lost::QueueFull => "queue_full",
            Lost::RefusalShed => "refusal_shed",
            Lost::SystemShed => "system_shed",
            Lost::Rejected => "rejected",
            Lost::BackendPanic => "backend_panic",
            Lost::WorkerDead => "worker_dead",
            Lost::Shutdown => "shutdown",
        }
    }
}

/// The sizes and times of one queue.
#[derive(Debug, Clone, Copy)]
pub struct UsageQueueSettings {
    pub capacity: usize,
    pub batch: usize,
    pub flush: Duration,
    pub max_retry_delay: Duration,
}

impl Default for UsageQueueSettings {
    fn default() -> Self {
        UsageQueueSettings {
            capacity: 10_000,
            batch: 500,
            flush: Duration::from_secs(1),
            max_retry_delay: Duration::from_secs(30),
        }
    }
}

/// What the sink and the worker share: the depth and the warn limits.
struct Losses {
    depth: AtomicUsize,
    warns: WarnLimiter<()>,
    /// Its own limit, so that a warn of another drop cannot hide the first panic.
    panics: WarnLimiter<()>,
}

impl Losses {
    fn drop_records(&self, reason: Lost, count: u64) {
        if count == 0 {
            return;
        }
        counter!(names::GATEWAY_USAGE_DROPPED_TOTAL, "sink" => STORE, "reason" => reason.as_label()).increment(count);
        if reason == Lost::BackendPanic {
            if let Some(suppressed) = self.panics.admit((), Instant::now()) {
                // Not the text of the panic: it can hold a part of a record.
                tracing::error!(sink = STORE, count, suppressed, "the usage backend panicked; its records are lost");
            }
            return;
        }
        if let Some(suppressed) = self.warns.admit((), Instant::now()) {
            // The reason and the number only: no organization and no part of a record.
            tracing::warn!(sink = STORE, reason = reason.as_label(), count, suppressed, "usage records were dropped");
        }
    }

    /// `count` records left the queue.
    fn leave(&self, count: usize) {
        self.depth.fetch_sub(count, Ordering::SeqCst);
        gauge!(names::GATEWAY_USAGE_QUEUE_DEPTH, "sink" => STORE).decrement(count as f64);
    }
}

/// The sink of the pipeline. A clone of the `Arc` of one record goes to each queue. One queue
/// today: `store`.
pub struct UsageFanout {
    store: mpsc::Sender<Arc<UsageRecord>>,
    capacity: usize,
    losses: Arc<Losses>,
    /// Cancelled when the shutdown starts.
    stop: CancellationToken,
}

impl UsageFanout {
    /// Primes the metrics and starts the worker.
    pub fn start(store: Arc<dyn UsageBackend>, settings: UsageQueueSettings) -> (Arc<UsageFanout>, UsageTasks) {
        prime_metrics();
        let capacity = settings.capacity.max(1);
        let (tx, rx) = mpsc::channel(capacity);
        let losses = Arc::new(Losses {
            depth: AtomicUsize::new(0),
            warns: WarnLimiter::new(WARN_WINDOW),
            panics: WarnLimiter::new(WARN_WINDOW),
        });
        let stop = CancellationToken::new();
        let worker = Worker {
            backend: store,
            settings,
            rx,
            losses: Arc::clone(&losses),
            stop: stop.clone(),
        };
        let tasks = UsageTasks {
            stop: stop.clone(),
            worker: tokio::spawn(worker.run()),
            losses: Arc::clone(&losses),
        };
        let fanout = UsageFanout { store: tx, capacity, losses, stop };
        (Arc::new(fanout), tasks)
    }
}

/// Registers each series at zero, so that `increase()` sees the first event.
fn prime_metrics() {
    for kind in UsageKind::ALL {
        counter!(names::GATEWAY_USAGE_RECORDS_TOTAL, "kind" => kind.as_str()).increment(0);
    }
    counter!(names::GATEWAY_USAGE_WRITTEN_TOTAL, "sink" => STORE).increment(0);
    for reason in Lost::ALL {
        counter!(names::GATEWAY_USAGE_DROPPED_TOTAL, "sink" => STORE, "reason" => reason.as_label()).increment(0);
    }
    gauge!(names::GATEWAY_USAGE_QUEUE_DEPTH, "sink" => STORE).set(0.0);
}

impl UsageSink for UsageFanout {
    fn record(&self, record: UsageRecord) {
        counter!(names::GATEWAY_USAGE_RECORDS_TOTAL, "kind" => record.kind.as_str()).increment(1);
        // A refusal and a judge record enter only while less than half of the queue is in use, so
        // that they cannot push out the records of user calls.
        let in_use = self.capacity - self.store.capacity();
        if in_use.saturating_mul(2) >= self.capacity {
            if record.kind == UsageKind::Judge {
                return self.losses.drop_records(Lost::SystemShed, 1);
            }
            if record.outcome == UsageOutcome::Refused {
                return self.losses.drop_records(Lost::RefusalShed, 1);
            }
        }
        // Counted before the send: the worker can take the record at once.
        self.losses.depth.fetch_add(1, Ordering::SeqCst);
        gauge!(names::GATEWAY_USAGE_QUEUE_DEPTH, "sink" => STORE).increment(1.0);
        if let Err(refused) = self.store.try_send(Arc::new(record)) {
            self.losses.leave(1);
            let reason = match refused {
                mpsc::error::TrySendError::Full(_) => Lost::QueueFull,
                mpsc::error::TrySendError::Closed(_) if self.stop.is_cancelled() => Lost::Shutdown,
                mpsc::error::TrySendError::Closed(_) => Lost::WorkerDead,
            };
            self.losses.drop_records(reason, 1);
        }
    }
}

/// The end of one write.
enum Wrote {
    Done,
    /// The backend refused the data.
    Rejected,
    /// The backend panicked. Whether it wrote the records is not known. They do not go out again,
    /// because the same records can cause the same panic.
    Panicked,
}

struct Worker {
    backend: Arc<dyn UsageBackend>,
    settings: UsageQueueSettings,
    rx: mpsc::Receiver<Arc<UsageRecord>>,
    losses: Arc<Losses>,
    stop: CancellationToken,
}

impl Worker {
    async fn run(mut self) {
        let size = self.settings.batch.max(1);
        let mut stopping = false;
        loop {
            let first = if stopping {
                self.rx.recv().await
            } else {
                tokio::select! {
                    first = self.rx.recv() => first,
                    () = self.stop.cancelled() => {
                        // No new record enters. What is in the queue is still read.
                        stopping = true;
                        self.rx.close();
                        continue;
                    }
                }
            };
            let Some(first) = first else { return };
            let mut batch = vec![first];
            let deadline = Instant::now() + self.settings.flush;
            while batch.len() < size {
                let next = if stopping {
                    self.rx.recv().await
                } else {
                    tokio::select! {
                        next = timeout_at(deadline, self.rx.recv()) => next.unwrap_or(None),
                        () = self.stop.cancelled() => {
                            stopping = true;
                            self.rx.close();
                            continue;
                        }
                    }
                };
                let Some(next) = next else { break };
                batch.push(next);
            }
            self.write(&batch).await;
        }
    }

    /// Writes one batch. A rejected batch goes out record by record, and a record that is rejected
    /// alone is dropped.
    async fn write(&self, batch: &[Arc<UsageRecord>]) {
        match self.write_until_answered(batch).await {
            Wrote::Done => return self.written(batch.len()),
            Wrote::Panicked => return self.lost(Lost::BackendPanic, batch.len()),
            Wrote::Rejected => {}
        }
        for record in batch.chunks(1) {
            match self.write_until_answered(record).await {
                Wrote::Done => self.written(1),
                Wrote::Panicked => self.lost(Lost::BackendPanic, 1),
                Wrote::Rejected => self.lost(Lost::Rejected, 1),
            }
        }
    }

    fn lost(&self, reason: Lost, count: usize) {
        self.losses.leave(count);
        self.losses.drop_records(reason, count as u64);
    }

    fn written(&self, count: usize) {
        self.losses.leave(count);
        counter!(names::GATEWAY_USAGE_WRITTEN_TOTAL, "sink" => STORE).increment(count as u64);
    }

    /// `Retry` and `Refused` keep the batch and try again, without an end; [`UsageTasks::drain`]
    /// bounds that at shutdown.
    async fn write_until_answered(&self, batch: &[Arc<UsageRecord>]) -> Wrote {
        let mut delay = FIRST_RETRY_DELAY;
        loop {
            // The `async` block also catches a panic before the first `await` of the backend.
            match AssertUnwindSafe(async { self.backend.write(batch).await }).catch_unwind().await {
                Ok(Ok(())) => return Wrote::Done,
                Ok(Err(UsageBackendError::Rejected)) => return Wrote::Rejected,
                Ok(Err(UsageBackendError::Retry | UsageBackendError::Refused)) => {}
                Err(_) => return Wrote::Panicked,
            }
            if self.stop.is_cancelled() {
                // The drain has a short budget: the delay does not grow past the first one.
                sleep(FIRST_RETRY_DELAY).await;
                continue;
            }
            tokio::select! {
                () = sleep(delay.min(self.settings.max_retry_delay)) => {}
                () = self.stop.cancelled() => {}
            }
            delay = delay.saturating_mul(2).min(self.settings.max_retry_delay);
        }
    }
}

/// The worker of the queues, for the shutdown.
pub struct UsageTasks {
    stop: CancellationToken,
    worker: JoinHandle<()>,
    losses: Arc<Losses>,
}

impl UsageTasks {
    /// Writes what is in the queue for at most `budget`. Counts the rest as `shutdown`, or as
    /// `worker_dead` when the worker did not end by itself.
    pub async fn drain(self, budget: Duration) {
        let Self { stop, mut worker, losses } = self;
        stop.cancel();
        let mut reason = Lost::Shutdown;
        match tokio::time::timeout(budget, &mut worker).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                reason = Lost::WorkerDead;
                // Not the error itself: its text can hold the text of the panic.
                tracing::error!(panic = e.is_panic(), "the usage worker ended before the shutdown");
            }
            Err(_) => {
                worker.abort();
                // Wait for the abort, so that the depth does not change after it is read.
                let _ = worker.await;
            }
        }
        let rest = losses.depth.load(Ordering::SeqCst);
        if rest > 0 {
            losses.leave(rest);
            losses.drop_records(reason, rest as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};

    use super::*;
    use crate::test_support::{ORG_A, usage_record};

    /// What the next write answers.
    #[derive(Clone, Copy)]
    enum Step {
        Ok,
        Retry,
        Refused,
        Never,
        Panic,
    }

    /// Keeps the batches that it accepted. It follows its script, then it accepts. A batch that
    /// holds a record with the model name `bad` is rejected.
    #[derive(Default)]
    struct MemoryBackend {
        script: Mutex<VecDeque<Step>>,
        batches: Mutex<Vec<Vec<Arc<UsageRecord>>>>,
        /// The answer after the script ends.
        stuck: bool,
    }

    impl MemoryBackend {
        fn scripted(steps: &[Step]) -> Arc<Self> {
            Arc::new(MemoryBackend {
                script: Mutex::new(steps.iter().copied().collect()),
                ..MemoryBackend::default()
            })
        }

        fn never() -> Arc<Self> {
            Arc::new(MemoryBackend {
                stuck: true,
                ..MemoryBackend::default()
            })
        }

        fn batch_sizes(&self) -> Vec<usize> {
            self.batches.lock().unwrap().iter().map(Vec::len).collect()
        }

        fn records(&self) -> usize {
            self.batch_sizes().iter().sum()
        }
    }

    #[async_trait]
    impl UsageBackend for MemoryBackend {
        async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
            let step = self.script.lock().unwrap().pop_front().unwrap_or(if self.stuck { Step::Never } else { Step::Ok });
            match step {
                Step::Retry => return Err(UsageBackendError::Retry),
                Step::Refused => return Err(UsageBackendError::Refused),
                Step::Never => std::future::pending().await,
                Step::Panic => panic!("canary-panic"),
                Step::Ok => {}
            }
            if batch.iter().any(|r| r.model_name == "bad") {
                return Err(UsageBackendError::Rejected);
            }
            self.batches.lock().unwrap().push(batch.to_vec());
            Ok(())
        }
    }

    /// Every metric of the recorder, from one snapshot: a snapshot drains the counters.
    struct Seen(HashMap<(String, String), f64>);

    impl Seen {
        fn take(snapshotter: &Snapshotter) -> Seen {
            let mut out = HashMap::new();
            for (key, _, _, value) in snapshotter.snapshot().into_vec() {
                let key = key.key();
                let reason = key.labels().find(|l| l.key() == "reason").map(|l| l.value().to_owned()).unwrap_or_default();
                let value = match value {
                    DebugValue::Counter(n) => n as f64,
                    DebugValue::Gauge(g) => g.into_inner(),
                    DebugValue::Histogram(_) => continue,
                };
                *out.entry((key.name().to_owned(), reason)).or_insert(0.0) += value;
            }
            Seen(out)
        }

        fn value(&self, name: &str, reason: &str) -> Option<f64> {
            self.0.get(&(name.to_owned(), reason.to_owned())).copied()
        }

        fn dropped(&self, reason: &str) -> Option<f64> {
            self.value(names::GATEWAY_USAGE_DROPPED_TOTAL, reason)
        }

        fn written(&self) -> Option<f64> {
            self.value(names::GATEWAY_USAGE_WRITTEN_TOTAL, "")
        }

        fn depth(&self) -> Option<f64> {
            self.value(names::GATEWAY_USAGE_QUEUE_DEPTH, "")
        }
    }

    fn record() -> UsageRecord {
        usage_record(ORG_A)
    }

    fn small(capacity: usize) -> UsageQueueSettings {
        UsageQueueSettings {
            capacity,
            ..UsageQueueSettings::default()
        }
    }

    /// Lets the worker run until it waits for a time.
    async fn settle() {
        sleep(Duration::from_millis(1)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_goes_out_at_its_size_and_after_its_time() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let backend = MemoryBackend::scripted(&[]);
        let (fanout, _tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        for _ in 0..503 {
            fanout.record(record());
        }
        settle().await;
        assert_eq!(backend.batch_sizes(), [500], "a full batch does not wait");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(backend.batch_sizes(), [500, 3]);
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.written(), seen.depth()), (Some(503.0), Some(0.0)));
        assert_eq!(seen.value(names::GATEWAY_USAGE_RECORDS_TOTAL, ""), Some(503.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_queue_drops_and_counts() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (fanout, _tasks) = UsageFanout::start(MemoryBackend::scripted(&[]), small(10));
        // No await: the worker does not run.
        for _ in 0..17 {
            fanout.record(record());
        }
        assert_eq!(Seen::take(&snapshotter).dropped("queue_full"), Some(7.0));
    }

    #[tokio::test(start_paused = true)]
    async fn refusals_and_judge_records_stop_at_half() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (fanout, _tasks) = UsageFanout::start(MemoryBackend::scripted(&[]), small(10));
        for _ in 0..5 {
            fanout.record(record());
        }
        fanout.record(UsageRecord {
            outcome: UsageOutcome::Refused,
            ..record()
        });
        fanout.record(UsageRecord { kind: UsageKind::Judge, ..record() });
        fanout.record(record());
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.dropped("refusal_shed"), seen.dropped("system_shed"), seen.depth()), (Some(1.0), Some(1.0), Some(6.0)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_keeps_the_batch() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let backend = MemoryBackend::scripted(&[Step::Retry, Step::Refused, Step::Ok]);
        let (fanout, _tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        for _ in 0..3 {
            fanout.record(record());
        }
        // 1 s to the flush, then 1 s and 2 s of delay.
        sleep(Duration::from_millis(3_900)).await;
        assert_eq!(backend.records(), 0, "the second delay is 2 s");
        sleep(Duration::from_millis(200)).await;
        assert_eq!(backend.batch_sizes(), [3]);
        assert_eq!(Seen::take(&snapshotter).written(), Some(3.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_batch_is_written_one_by_one() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let backend = MemoryBackend::scripted(&[]);
        let (fanout, _tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        fanout.record(record());
        fanout.record(UsageRecord {
            model_name: "bad".to_owned(),
            ..record()
        });
        fanout.record(record());
        sleep(Duration::from_secs(2)).await;
        assert_eq!(backend.batch_sizes(), [1, 1]);
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.dropped("rejected"), seen.written(), seen.depth()), (Some(1.0), Some(2.0), Some(0.0)));
    }

    /// A panic of the backend loses its batch only. The worker goes on.
    #[tokio::test(start_paused = true)]
    async fn a_backend_that_panics_does_not_stop_the_worker() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (logs, _capture) = paigasus_logging::test_support::capture_logs();
        let backend = MemoryBackend::scripted(&[Step::Panic, Step::Panic]);
        let (fanout, _tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        for count in [3, 1, 2] {
            for _ in 0..count {
                fanout.record(record());
            }
            sleep(Duration::from_millis(1_500)).await;
        }
        assert_eq!(backend.batch_sizes(), [2]);
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.dropped("backend_panic"), seen.dropped("shutdown")), (Some(4.0), Some(0.0)));
        assert_eq!((seen.written(), seen.depth()), (Some(2.0), Some(0.0)));
        let text = logs.text();
        assert_eq!(text.lines().filter(|l| l.contains("the usage backend panicked")).count(), 1, "one line in the window: {text}");
        assert!(!text.contains("canary-panic"), "the text of a panic can hold a part of a record: {text}");
    }

    /// The same when the records of a rejected batch go out one by one.
    #[tokio::test(start_paused = true)]
    async fn a_panic_on_one_record_of_a_rejected_batch_loses_that_record() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        // The whole batch is rejected, the first record alone panics.
        let backend = MemoryBackend::scripted(&[Step::Ok, Step::Panic]);
        let (fanout, _tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        for name in ["fast", "bad", "fast"] {
            fanout.record(UsageRecord {
                model_name: name.to_owned(),
                ..record()
            });
        }
        sleep(Duration::from_secs(2)).await;
        assert_eq!(backend.batch_sizes(), [1]);
        let seen = Seen::take(&snapshotter);
        assert_eq!(
            (seen.dropped("backend_panic"), seen.dropped("rejected"), seen.written(), seen.depth()),
            (Some(1.0), Some(1.0), Some(1.0), Some(0.0))
        );
    }

    /// A worker that ends while the gateway runs is a fault, and not a shutdown.
    #[tokio::test(start_paused = true)]
    async fn a_dead_worker_is_not_a_shutdown() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (fanout, tasks) = UsageFanout::start(MemoryBackend::never(), UsageQueueSettings::default());
        for _ in 0..2 {
            fanout.record(record());
        }
        tasks.worker.abort();
        settle().await;
        fanout.record(record());
        tasks.drain(Duration::from_secs(5)).await;
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.dropped("worker_dead"), seen.dropped("shutdown"), seen.depth()), (Some(3.0), Some(0.0), Some(0.0)));
    }

    /// The test has no `await`: `record` cannot wait for anything.
    #[tokio::test(start_paused = true)]
    async fn record_never_waits() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (fanout, _tasks) = UsageFanout::start(MemoryBackend::never(), UsageQueueSettings::default());
        for _ in 0..20_000 {
            fanout.record(record());
        }
        assert_eq!(Seen::take(&snapshotter).dropped("queue_full"), Some(10_000.0));
    }

    #[tokio::test(start_paused = true)]
    async fn the_drain_writes_what_is_in_the_queue() {
        let backend = MemoryBackend::scripted(&[]);
        let (fanout, tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        for _ in 0..42 {
            fanout.record(record());
        }
        let started = Instant::now();
        tasks.drain(Duration::from_secs(5)).await;
        assert_eq!(backend.records(), 42);
        assert!(started.elapsed() < Duration::from_secs(1), "the drain does not wait for the flush time");
    }

    #[tokio::test(start_paused = true)]
    async fn the_drain_ends_in_its_budget() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (fanout, tasks) = UsageFanout::start(MemoryBackend::never(), UsageQueueSettings::default());
        for _ in 0..42 {
            fanout.record(record());
        }
        let started = Instant::now();
        tasks.drain(Duration::from_secs(5)).await;
        assert!(started.elapsed() <= Duration::from_secs(5));
        // A record after the end is counted too.
        fanout.record(record());
        let seen = Seen::take(&snapshotter);
        assert_eq!((seen.dropped("shutdown"), seen.depth()), (Some(43.0), Some(0.0)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_drop_warns_once_a_minute_with_no_record_content() {
        let (logs, _capture) = paigasus_logging::test_support::capture_logs();
        let (fanout, _tasks) = UsageFanout::start(MemoryBackend::never(), small(1));
        for _ in 0..5 {
            fanout.record(UsageRecord {
                model_name: "canary-model".to_owned(),
                ..record()
            });
        }
        sleep(Duration::from_secs(61)).await;
        fanout.record(record());
        fanout.record(record());
        let text = logs.text();
        assert_eq!(text.lines().filter(|l| l.contains("usage records were dropped")).count(), 2, "{text}");
        assert!(!text.contains("canary-model") && !text.contains(&ORG_A.to_string()), "{text}");
    }
}
