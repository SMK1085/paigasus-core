// SPDX-License-Identifier: Apache-2.0

//! The pause of the worker pool, or of the runs of one model, after host faults in a row (SMA-851
//! part F, spec D16).
//!
//! A host fault is a fault of the host or of the gateway link, not of the event. When many runs
//! end that way in a row, a claim only burns a run on a link that is down. The breaker counts the
//! faults per key, starts a pause when the count of a key reaches the limit and doubles the pause
//! for each further fault, up to `HOST_FAULT_PAUSE_CAP`. A completed or stopped run resets it.
//!
//! There are two kinds of key (spec D16, § 5.4.3):
//!
//! - The host key. A host-wide fault (a gateway 401, a long 429, 5xx, a failed link, a sandbox
//!   fault) counts on it, and its pause stops every claim of the pool.
//! - A model key, one per model name. A model-scoped fault (a gateway 403 or 404, a quota refusal or
//!   a silent model) counts only on the key of the model of the run, and its pause stops only the
//!   runs of that model. Model pauses
//!   never start a host pause. A completed run on a model resets its key but keeps the start of its
//!   last pause, so a stale run of that model does not count later. A model key with no running
//!   pause and no fault for `MODEL_KEY_IDLE` is dropped, and the map holds at most `MAX_MODEL_KEYS`
//!   keys.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use paigasus_observability::names;
use tokio::time::Instant;

/// The longest pause.
pub const HOST_FAULT_PAUSE_CAP: Duration = Duration::from_secs(600);

/// A model key with no running pause and no fault for this long is dropped: two times the pause cap.
pub const MODEL_KEY_IDLE: Duration = Duration::from_secs(1200);

// A pause starts at a fault. So an idle time that is longer than the longest pause means that the
// sweep never drops the key of a paused model. A dropped key would lose its fault count, and the
// next pause would not be longer.
const _: () = assert!(MODEL_KEY_IDLE.as_secs() > HOST_FAULT_PAUSE_CAP.as_secs());

/// The most model keys that the breaker holds.
pub const MAX_MODEL_KEYS: usize = 512;

/// The settings of the breaker. The service config makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostFaultSettings {
    /// The number of host faults in a row at which the first pause starts.
    pub pause_after: u32,
    /// The length of the first pause. Each further fault doubles it.
    pub pause: Duration,
}

/// The key that counts one host fault (spec D16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKey<'a> {
    /// The whole worker pool.
    Host,
    /// The runs of one model, by its name (the `model_id` of the agent).
    Model(&'a str),
}

#[derive(Debug, Default)]
struct State {
    /// The host faults since the last completed or stopped run.
    in_row: u32,
    /// The end of the current pause.
    until: Option<Instant>,
    /// The start of the current or the last pause. A run that started before it is stale.
    pause_started: Option<Instant>,
}

impl State {
    /// Count one fault. Return the length of the pause that it starts, or `None`.
    fn record(&mut self, settings: HostFaultSettings, run_started: Instant, now: Instant) -> Option<Duration> {
        if self.pause_started.is_some_and(|start| run_started < start) {
            return None;
        }
        self.in_row = self.in_row.saturating_add(1);
        let over = self.in_row.checked_sub(settings.pause_after)?;
        let factor = 1u32.checked_shl(over).unwrap_or(u32::MAX);
        let pause = settings.pause.saturating_mul(factor).min(HOST_FAULT_PAUSE_CAP);
        self.until = Some(now + pause);
        self.pause_started = Some(now);
        Some(pause)
    }

    /// A completed or stopped run: the count goes to 0 and the pause ends. The start of the pause
    /// stays, so a fault of a run that started before it still does not count. Return `true` when
    /// a pause ended.
    fn reset(&mut self) -> bool {
        self.in_row = 0;
        self.until.take().is_some()
    }

    /// The rest of the pause. A pause that is over ends here.
    fn left(&mut self, now: Instant) -> Option<Duration> {
        let until = self.until?;
        if let Some(left) = until.checked_duration_since(now).filter(|d| !d.is_zero()) {
            return Some(left);
        }
        self.until = None;
        None
    }
}

#[derive(Debug)]
struct ModelState {
    state: State,
    /// The time of the last fault on this key.
    last_fault: Instant,
}

#[derive(Debug, Default)]
struct Keys {
    host: State,
    models: HashMap<String, ModelState>,
    /// The value of the models-paused gauge.
    models_paused: usize,
}

impl Keys {
    /// End each model pause that is over, and drop each idle model key.
    fn sweep(&mut self, now: Instant) {
        self.models.retain(|_, m| m.state.left(now).is_some() || now.saturating_duration_since(m.last_fault) < MODEL_KEY_IDLE);
    }

    /// Set the models-paused gauge when the number of models with a running pause changed.
    fn update_models_gauge(&mut self) {
        let paused = self.models.values().filter(|m| m.state.until.is_some()).count();
        if paused != self.models_paused {
            self.models_paused = paused;
            #[allow(clippy::cast_precision_loss, reason = "the count is at most MAX_MODEL_KEYS")]
            metrics::gauge!(names::AGENT_HOST_WORKER_MODELS_PAUSED).set(paused as f64);
        }
    }

    /// The state of the key of `model`. A new key over the cap drops the key with no running pause
    /// that has the oldest fault. Only when every key has a running pause, it drops the key with
    /// the oldest fault. The caller swept the keys before, so `until` is set only for a pause that
    /// runs.
    fn model(&mut self, model: &str, now: Instant) -> &mut ModelState {
        if !self.models.contains_key(model) && self.models.len() >= MAX_MODEL_KEYS {
            let oldest = self.models.iter().min_by_key(|(_, m)| (m.state.until.is_some(), m.last_fault)).map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                self.models.remove(&oldest);
            }
        }
        self.models.entry(model.to_owned()).or_insert_with(|| ModelState {
            state: State::default(),
            last_fault: now,
        })
    }
}

/// The count of host faults in a row per key and the pause that follows it.
#[derive(Debug)]
pub struct HostFaultBreaker {
    settings: HostFaultSettings,
    state: Mutex<Keys>,
}

impl HostFaultBreaker {
    #[must_use]
    pub fn new(settings: HostFaultSettings) -> Self {
        // The series exist from boot, so a dashboard shows 0 and not "no data".
        metrics::gauge!(names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED).set(0.0);
        metrics::gauge!(names::AGENT_HOST_WORKER_MODELS_PAUSED).set(0.0);
        Self {
            settings,
            state: Mutex::new(Keys::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, Keys> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Count one host fault on `key`, of a run that started at `run_started`. When the count of the
    /// key reaches `pause_after`, start a pause of the key and return its length. Each further
    /// fault doubles the pause, up to `HOST_FAULT_PAUSE_CAP`. A fault of a run that started before
    /// the current (or last) pause of its key does not count: the run was in flight when the pause
    /// began, and it must not double the pause. A model fault never counts on the host key.
    pub fn record_host_fault(&self, key: FaultKey<'_>, run_started: Instant, now: Instant) -> Option<Duration> {
        let settings = self.settings;
        let mut keys = self.state();
        keys.sweep(now);
        let pause = match key {
            FaultKey::Host => {
                let pause = keys.host.record(settings, run_started, now)?;
                metrics::gauge!(names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED).set(1.0);
                tracing::warn!(
                    scope = "host",
                    pause_secs = pause.as_secs(),
                    in_row = keys.host.in_row,
                    "the worker pool pauses after host faults in a row"
                );
                Some(pause)
            }
            FaultKey::Model(model) => {
                let entry = keys.model(model, now);
                entry.last_fault = now;
                let pause = entry.state.record(settings, run_started, now);
                let in_row = entry.state.in_row;
                if let Some(pause) = pause {
                    tracing::warn!(scope = "model", model = %model, pause_secs = pause.as_secs(), in_row, "the runs of one model pause after host faults in a row");
                }
                pause
            }
        };
        keys.update_models_gauge();
        pause
    }

    /// A completed or stopped run on `model`: the host count goes to 0 and a host pause ends. The
    /// count of `model` goes to 0 and its pause ends too. Each key keeps the start of its last
    /// pause, so a run that started before that pause and ends later does not count (spec § 5.4.3).
    /// A model key with no pause start has nothing to keep, so it goes. The keys of the other
    /// models stay.
    pub fn record_completed(&self, model: &str) {
        let mut keys = self.state();
        if keys.host.reset() {
            metrics::gauge!(names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED).set(0.0);
        }
        match keys.models.get_mut(model) {
            Some(entry) if entry.state.pause_started.is_some() => {
                entry.state.reset();
            }
            Some(_) => {
                keys.models.remove(model);
            }
            None => {}
        }
        keys.update_models_gauge();
    }

    /// The rest of the current host pause, or `None`. It sets the gauge to 0 when a pause is over.
    /// It also ends the model pauses that are over and drops the idle model keys.
    pub fn pause_left(&self, now: Instant) -> Option<Duration> {
        let mut keys = self.state();
        keys.sweep(now);
        keys.update_models_gauge();
        let was_paused = keys.host.until.is_some();
        let left = keys.host.left(now);
        if was_paused && left.is_none() {
            metrics::gauge!(names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED).set(0.0);
        }
        left
    }

    /// The rest of the current pause of `model`, or `None`.
    pub fn model_pause_left(&self, model: &str, now: Instant) -> Option<Duration> {
        let mut keys = self.state();
        let left = keys.models.get_mut(model)?.state.left(now);
        keys.update_models_gauge();
        left
    }

    /// The number of model keys.
    #[cfg(test)]
    pub(crate) fn model_keys(&self) -> usize {
        self.state().models.len()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_observability::names;
    use tokio::time::Instant;

    use super::{FaultKey, HostFaultBreaker, HostFaultSettings};
    use crate::application::worker::test_fakes::{gauge, gauges};

    fn breaker() -> HostFaultBreaker {
        HostFaultBreaker::new(HostFaultSettings {
            pause_after: 3,
            pause: Duration::from_secs(30),
        })
    }

    fn secs(n: u64) -> Option<Duration> {
        Some(Duration::from_secs(n))
    }

    #[tokio::test(start_paused = true)]
    async fn three_host_faults_start_a_pause_of_the_base() {
        let b = breaker();
        let now = Instant::now();
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), secs(30));
        assert_eq!(b.pause_left(now), secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn each_further_host_fault_doubles_the_pause_to_the_cap() {
        let b = breaker();
        let now = Instant::now();
        let got: Vec<Option<Duration>> = (0..9).map(|_| b.record_host_fault(FaultKey::Host, now, now)).collect();
        assert_eq!(&got[..2], &[None, None]);
        assert_eq!(&got[2..], &[secs(30), secs(60), secs(120), secs(240), secs(480), secs(600), secs(600)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_resets_the_count_and_ends_the_pause() {
        let b = breaker();
        let now = Instant::now();
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Host, now, now);
        }
        assert!(b.pause_left(now).is_some());
        b.record_completed("m");
        assert_eq!(b.pause_left(now), None);
        // The runs below start at or after the old pause began, so they count.
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), secs(30));
    }

    #[test]
    fn the_pause_gauge_is_zero_from_boot() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let _b = breaker();
        assert_eq!(gauge(&recorder, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED), Some(0.0));
    }

    #[tokio::test(start_paused = true)]
    async fn the_pause_ends_after_its_length() {
        let b = breaker();
        let now = Instant::now();
        let paused = DebuggingRecorder::new();
        {
            let _guard = metrics::set_default_local_recorder(&paused);
            for _ in 0..3 {
                b.record_host_fault(FaultKey::Host, now, now);
            }
            assert_eq!(b.pause_left(now + Duration::from_secs(29)), secs(1));
        }
        assert_eq!(gauge(&paused, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED), Some(1.0));
        // A read resets the gauge to 0, so the end of the pause writes to a new recorder: there the
        // gauge is `None` unless the end of the pause sets it.
        let ended = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&ended);
        assert_eq!(b.pause_left(now + Duration::from_secs(30)), None);
        assert_eq!(gauge(&ended, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED), Some(0.0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_of_a_run_that_started_before_the_pause_does_not_double_it() {
        let b = breaker();
        let t0 = Instant::now();
        // Runs that started at t0 are in flight. The pause starts 5 s later.
        let pause_start = t0 + Duration::from_secs(5);
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Host, pause_start, pause_start);
        }
        assert_eq!(b.pause_left(pause_start), secs(30));
        // The runs that started at t0 end with a host fault after the pause began.
        let later = pause_start + Duration::from_secs(1);
        for _ in 0..10 {
            assert_eq!(b.record_host_fault(FaultKey::Host, t0, later), None);
        }
        assert_eq!(b.pause_left(later), secs(29), "the pause is not longer");
        // A run that started after the pause began counts and doubles it.
        assert_eq!(b.record_host_fault(FaultKey::Host, later, later), secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_pause_leaves_the_host_and_other_models_running() {
        let b = breaker();
        let now = Instant::now();
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), now, now), secs(30));
        assert_eq!(b.model_pause_left("a", now), secs(30));
        assert_eq!(b.pause_left(now), None);
        assert_eq!(b.model_pause_left("b", now), None);
    }

    #[tokio::test(start_paused = true)]
    async fn host_faults_and_model_faults_count_apart() {
        let b = breaker();
        let now = Instant::now();
        for key in [FaultKey::Host, FaultKey::Host, FaultKey::Model("a"), FaultKey::Model("a")] {
            assert_eq!(b.record_host_fault(key, now, now), None, "{key:?}");
        }
        assert_eq!(b.pause_left(now), None);
        assert_eq!(b.model_pause_left("a", now), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_resets_the_host_and_its_own_model_only() {
        let b = breaker();
        let now = Instant::now();
        for model in ["a", "b"] {
            for _ in 0..3 {
                b.record_host_fault(FaultKey::Model(model), now, now);
            }
        }
        b.record_completed("a");
        assert_eq!(b.model_pause_left("a", now), None);
        assert_eq!(b.model_pause_left("b", now), secs(30));
        // Two host faults, then a completed run on another model: the host count goes to 0.
        b.record_host_fault(FaultKey::Host, now, now);
        b.record_host_fault(FaultKey::Host, now, now);
        b.record_completed("b");
        assert_eq!(b.record_host_fault(FaultKey::Host, now, now), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_pause_doubles_after_it_ends() {
        let b = breaker();
        let t0 = Instant::now();
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Model("a"), t0, t0);
        }
        assert_eq!(b.model_pause_left("a", t0 + Duration::from_secs(30)), None);
        // The next run on the model is a probe: its fault starts the next pause at once.
        let probe = t0 + Duration::from_secs(31);
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), probe, probe), secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn a_fault_of_a_run_that_started_before_a_model_pause_does_not_double_it() {
        let b = breaker();
        let t0 = Instant::now();
        let pause_start = t0 + Duration::from_secs(5);
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Model("a"), pause_start, pause_start);
        }
        assert_eq!(b.model_pause_left("a", pause_start), secs(30));
        let later = pause_start + Duration::from_secs(1);
        for _ in 0..10 {
            assert_eq!(b.record_host_fault(FaultKey::Model("a"), t0, later), None);
        }
        assert_eq!(b.model_pause_left("a", later), secs(29), "the pause is not longer");
    }

    /// Sweep item 2: a completed run on the model ends its pause, but the start of the pause
    /// stays. A run that started before the pause and ends after the completed run does not
    /// count, as on the host key.
    #[tokio::test(start_paused = true)]
    async fn a_completed_run_keeps_the_pause_start_of_its_model() {
        let b = breaker();
        let t0 = Instant::now();
        let pause_start = t0 + Duration::from_secs(5);
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Model("a"), pause_start, pause_start);
        }
        let later = pause_start + Duration::from_secs(1);
        b.record_completed("a");
        assert_eq!(b.model_pause_left("a", later), None, "the completed run ended the pause");
        // Three runs that started at t0, before the pause, end with a fault now.
        for _ in 0..3 {
            assert_eq!(b.record_host_fault(FaultKey::Model("a"), t0, later), None, "a stale run counts again");
        }
        assert_eq!(b.model_pause_left("a", later), None);
        // Runs that started after the pause began count from 0.
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), later, later), None);
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), later, later), None);
        assert_eq!(b.record_host_fault(FaultKey::Model("a"), later, later), secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_run_drops_a_model_key_that_never_paused() {
        let b = breaker();
        let now = Instant::now();
        b.record_host_fault(FaultKey::Model("a"), now, now);
        assert_eq!(b.model_keys(), 1);
        b.record_completed("a");
        assert_eq!(b.model_keys(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_model_key_is_dropped() {
        let b = breaker();
        let t0 = Instant::now();
        b.record_host_fault(FaultKey::Model("a"), t0, t0);
        b.pause_left(t0 + Duration::from_secs(1199));
        assert_eq!(b.model_keys(), 1);
        b.pause_left(t0 + Duration::from_secs(1200));
        assert_eq!(b.model_keys(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_model_keys_are_capped() {
        let b = breaker();
        let mut now = Instant::now();
        let mut fault = |model: &str| {
            now += Duration::from_millis(1);
            b.record_host_fault(FaultKey::Model(model), now, now)
        };
        for n in 0..=512 {
            fault(&format!("m{n}"));
        }
        assert_eq!(b.model_keys(), 512);
        // The key of m0 had the oldest fault, so it went with its count.
        assert_eq!(fault("m0"), None);
        assert_eq!(fault("m0"), None);
        // The key of m512 stayed: its third fault starts a pause.
        assert_eq!(fault("m512"), None);
        assert_eq!(fault("m512"), secs(30));
        assert_eq!(b.model_keys(), 512);
    }

    /// Sweep item 3: over the cap, a key with no running pause goes first, even when a paused key
    /// has an older fault.
    #[tokio::test(start_paused = true)]
    async fn the_cap_keeps_a_model_key_with_a_running_pause() {
        let b = breaker();
        let mut now = Instant::now();
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Model("paused"), now, now);
        }
        for n in 1..=512 {
            now += Duration::from_millis(1);
            b.record_host_fault(FaultKey::Model(&format!("m{n}")), now, now);
        }
        assert_eq!(b.model_keys(), 512);
        assert_eq!(b.model_pause_left("paused", now), Some(Duration::from_secs(30) - Duration::from_millis(512)), "the paused key stayed");
        // When m512 came, the key of m1 had the oldest fault of the keys with no pause, so it went
        // with its count: two more faults start no pause.
        now += Duration::from_millis(1);
        assert_eq!(b.record_host_fault(FaultKey::Model("m1"), now, now), None);
        assert_eq!(b.record_host_fault(FaultKey::Model("m1"), now, now), None);
        assert_eq!(b.model_keys(), 512);
        assert!(b.model_pause_left("paused", now).is_some(), "the paused key stayed");
    }

    /// When every key has a running pause, the key with the oldest fault goes.
    #[tokio::test(start_paused = true)]
    async fn the_cap_drops_the_oldest_paused_key_when_every_key_pauses() {
        let b = breaker();
        let mut now = Instant::now();
        for n in 0..512 {
            now += Duration::from_millis(1);
            for _ in 0..3 {
                b.record_host_fault(FaultKey::Model(&format!("m{n}")), now, now);
            }
        }
        now += Duration::from_millis(1);
        b.record_host_fault(FaultKey::Model("new"), now, now);
        assert_eq!(b.model_keys(), 512);
        assert_eq!(b.model_pause_left("m0", now), None, "the oldest paused key went");
        assert!(b.model_pause_left("m1", now).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn the_models_paused_gauge_counts_the_paused_models() {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let b = breaker();
        // One snapshot per read: a snapshot resets every gauge to 0. So `[models, host]` shows
        // the last value set since the read before.
        let read = || gauges(&recorder, [names::AGENT_HOST_WORKER_MODELS_PAUSED, names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED]);
        assert_eq!(read(), [Some(0.0), Some(0.0)]);
        let now = Instant::now();
        let pause = |model: &str| {
            for _ in 0..3 {
                b.record_host_fault(FaultKey::Model(model), now, now);
            }
        };
        pause("a");
        pause("b");
        assert_eq!(read(), [Some(2.0), Some(0.0)]);
        b.record_completed("a");
        assert_eq!(read(), [Some(1.0), Some(0.0)]);
        let later = now + Duration::from_secs(30);
        b.pause_left(later);
        assert_eq!(read(), [Some(0.0), Some(0.0)]);
        // The count went to 0 above: a new pause sets 1 again.
        for _ in 0..3 {
            b.record_host_fault(FaultKey::Model("c"), later, later);
        }
        assert_eq!(read(), [Some(1.0), Some(0.0)]);
    }
}
