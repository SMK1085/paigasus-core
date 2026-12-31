// SPDX-License-Identifier: Apache-2.0

//! The cache of the model routes of each caller scope. Only the scope of an authenticated caller
//! becomes a key, so a client cannot add entries with invented names.
//!
//! - An entry is fresh for `refresh`. A read of a stale entry loads it again.
//! - A load runs in a task that the cache spawns, so a waiter that goes away does not cancel it. All
//!   waiters of one scope share one load. Each waiter waits at most `load_timeout`.
//! - At most [`MAX_LOADS`] calls of the source run at the same time. The other loads wait for a
//!   permit. The `load_timeout` of a load starts when it has its permit. A waiter counts its time in
//!   the queue too.
//! - A refresh pass runs at most [`REFRESH_CONCURRENCY`] loads, so requests can use the other permits.
//! - A load that a flush overtook before it got its permit does not call the source. So the queue
//!   gives no permit to a call that stores nothing. Its waiters join or start the load of the current
//!   generation, in the time that remains of their `load_timeout`. A load that holds its permit at the
//!   flush finishes: its waiters get the answer, and it stores nothing.
//! - [`Invalidate::invalidate_all`] marks every entry stale. It does not drop it: when the next load
//!   fails, the old entry is served while it is younger than `max_stale`. After that the lookup fails
//!   closed with [`RegistryUnavailable`]. A first load that fails fails at once.
//! - [`ModelRouteCache::run_refresh`] loads the entries again every `refresh`, and drops an entry that
//!   no request read for `idle_evict`.
//! - The observer sees each load and each removal, so that a holder of data that derives from an
//!   entry (the opened vendor keys) can drop it with the entry (ruling F7).
//!
//! Logs hold a code, the org id and the scope. They never hold the text of an error.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use futures::future::{BoxFuture, Shared};
use futures::{FutureExt, StreamExt};
use tokio::sync::{Semaphore, watch};

use super::RegistryUnavailable;
use crate::application::tool_policy::Invalidate;
use crate::domain::limits::Clock;
use crate::domain::model_routes::{ModelRouteSource, ScopeKey, ScopeRoutes, SourceError};

/// How many calls of the source run at the same time, for the refresh pass and the requests together.
const MAX_LOADS: usize = 8;

/// How many reloads one refresh pass runs at the same time. This is less than [`MAX_LOADS`].
const REFRESH_CONCURRENCY: usize = 4;

/// The cache timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRouteSettings {
    /// How long an entry is fresh, and how often the refresh task reloads the read entries.
    pub refresh: Duration,
    /// How long after its load an entry stays usable when the reload fails.
    pub max_stale: Duration,
    /// How long an entry that no request reads stays before the refresh drops it.
    pub idle_evict: Duration,
    /// How long one lookup waits for a load, and how long a load waits for the source after it
    /// has its permit.
    pub load_timeout: Duration,
}

impl Default for ModelRouteSettings {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(30),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(3600),
            load_timeout: Duration::from_millis(1000),
        }
    }
}

/// Sees the life of the entries. The cache calls both methods while it holds the lock of its
/// entries. So the calls have the same order as the changes of the entries, and a removal cannot
/// come between an insert and its `loaded` call. An implementation must not block, must not await,
/// and must not call the cache: a call into the cache can deadlock.
pub trait ModelRouteObserver: Send + Sync + 'static {
    /// An entry was loaded: the first load, a refresh, or a reload after a flush. `routes` is the
    /// new content, so the holder can drop what it derived from the old one.
    fn loaded(&self, key: ScopeKey, routes: &ScopeRoutes);
    /// The entry is dropped (idle) or flushed. The flushed entry may still be served stale when its
    /// reload fails. The holder drops what it derived, and derives it again on demand.
    fn evicted(&self, key: ScopeKey);
}

/// An observer that does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl ModelRouteObserver for NoopObserver {
    fn loaded(&self, _key: ScopeKey, _routes: &ScopeRoutes) {}
    fn evicted(&self, _key: ScopeKey) {}
}

struct Entry {
    routes: Arc<ScopeRoutes>,
    loaded_at: SystemTime,
    last_read: SystemTime,
    /// The flush generation when the load started. An older entry is stale.
    generation: u64,
}

/// The result of one load.
#[derive(Clone)]
enum LoadResult {
    /// The answer of the source.
    Routes(Arc<ScopeRoutes>),
    /// The source failed, or did not answer in time.
    Failed,
    /// A flush overtook the load before it got its permit, so it did not call the source.
    Overtaken,
}

type Load = Shared<BoxFuture<'static, LoadResult>>;

/// Removes the load of `key` from `loads` when it ends, also by a panic of the source. It does not
/// remove the load of another generation.
struct Unlist<'a> {
    inner: &'a Inner,
    key: ScopeKey,
    generation: u64,
}

impl Drop for Unlist<'_> {
    fn drop(&mut self) {
        let mut loads = lock(&self.inner.loads);
        if loads.get(&self.key).is_some_and(|(g, _)| *g == self.generation) {
            loads.remove(&self.key);
        }
    }
}

struct Inner {
    source: Arc<dyn ModelRouteSource>,
    settings: ModelRouteSettings,
    clock: Arc<dyn Clock>,
    observer: Arc<dyn ModelRouteObserver>,
    entries: Mutex<HashMap<ScopeKey, Entry>>,
    /// The running load of each scope, with the flush generation it started in.
    loads: Mutex<HashMap<ScopeKey, (u64, Load)>>,
    generation: AtomicU64,
    /// Limits the calls of the source that run at the same time. It is never closed.
    permits: Semaphore,
}

/// The model routes of each caller scope.
pub struct ModelRouteCache {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn age(clock: &dyn Clock, since: SystemTime) -> Duration {
    // A clock that went back counts as age zero.
    clock.now().duration_since(since).unwrap_or(Duration::ZERO)
}

impl Inner {
    /// Join the load of `key` that started in the current generation, or start one. A load that
    /// started before a flush is never joined: its answer may be older than the flush (G2).
    fn load(self: &Arc<Self>, key: ScopeKey) -> Load {
        let mut loads = lock(&self.loads);
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some((g, running)) = loads.get(&key)
            && *g == generation
        {
            return running.clone();
        }
        let this = Arc::clone(self);
        let task = tokio::spawn(async move { this.run_load(key, generation).await });
        let shared: Load = async move { task.await.unwrap_or(LoadResult::Failed) }.boxed().shared();
        loads.insert(key, (generation, shared.clone()));
        shared
    }

    /// The load itself: read from the source, store the entry, tell the observer. `generation` is
    /// the one of the request for this load, so a flush while the load waits for its permit makes
    /// it old.
    async fn run_load(self: Arc<Self>, key: ScopeKey, generation: u64) -> LoadResult {
        let _unlist = Unlist { inner: &self, key, generation };
        let result = {
            // The cache never closes the semaphore, so this does not return here. A panic of the
            // source drops the permit too.
            let Ok(_permit) = self.permits.acquire().await else {
                return LoadResult::Failed;
            };
            // A load that a flush overtook stores nothing, so it must not use the permit.
            if self.generation.load(Ordering::SeqCst) != generation {
                tracing::debug!(org = %key.org, scope = %key.label(), "a flush overtook a queued model route load");
                return LoadResult::Overtaken;
            }
            tokio::time::timeout(self.settings.load_timeout, self.source.routes(key)).await
        };
        match result {
            Ok(Ok(routes)) => {
                let now = self.clock.now();
                let routes = Arc::new(routes);
                // The check and the insert hold one lock. A load that a flush overtook stores
                // nothing and tells no observer: its answer may be older than the flush (G2). The
                // observer call holds the lock too, so no removal comes before it.
                {
                    let mut entries = lock(&self.entries);
                    if self.generation.load(Ordering::SeqCst) == generation && entries.get(&key).is_none_or(|e| e.generation <= generation) {
                        let last_read = entries.get(&key).map_or(now, |e| e.last_read);
                        entries.insert(
                            key,
                            Entry {
                                routes: Arc::clone(&routes),
                                loaded_at: now,
                                last_read,
                                generation,
                            },
                        );
                        self.observer.loaded(key, &routes);
                    }
                }
                LoadResult::Routes(routes)
            }
            Ok(Err(e)) => {
                let kind = match e {
                    SourceError::Unavailable(_) => "unavailable",
                    SourceError::Decode(_) => "decode",
                    SourceError::Unsupported => "unsupported",
                };
                tracing::warn!(org = %key.org, scope = %key.label(), kind, "the model routes could not be loaded");
                LoadResult::Failed
            }
            Err(_) => {
                tracing::warn!(org = %key.org, scope = %key.label(), kind = "timeout", "the model routes could not be loaded");
                LoadResult::Failed
            }
        }
    }

    /// One refresh pass: drop the idle entries, reload the others.
    async fn refresh_pass(self: &Arc<Self>) {
        let mut idle = Vec::new();
        let mut keep = Vec::new();
        {
            let mut entries = lock(&self.entries);
            for (key, entry) in entries.iter() {
                if age(self.clock.as_ref(), entry.last_read) >= self.settings.idle_evict {
                    idle.push(*key);
                } else {
                    keep.push(*key);
                }
            }
            for key in idle {
                entries.remove(&key);
                self.observer.evicted(key);
            }
        }
        futures::stream::iter(keep)
            .for_each_concurrent(REFRESH_CONCURRENCY, |key| async move {
                // A failed reload keeps the old entry. A read serves it while it is young enough.
                // A reload that a flush overtook is not repeated: a request or the next pass loads
                // the scope.
                let _ = self.load(key).await;
            })
            .await;
    }
}

impl ModelRouteCache {
    #[must_use]
    pub fn new(source: Arc<dyn ModelRouteSource>, settings: ModelRouteSettings, clock: Arc<dyn Clock>, observer: Arc<dyn ModelRouteObserver>) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                source,
                settings,
                clock,
                observer,
                entries: Mutex::default(),
                loads: Mutex::default(),
                generation: AtomicU64::new(0),
                permits: Semaphore::new(MAX_LOADS),
            }),
        })
    }

    /// The routes of the scope `key`.
    ///
    /// # Errors
    ///
    /// [`RegistryUnavailable`] when the load fails and no entry younger than `max_stale` exists, or
    /// when the load takes longer than `load_timeout`. The limit is for the total wait, also when
    /// flushes overtake more than one load.
    pub async fn scope(&self, key: ScopeKey) -> Result<Arc<ScopeRoutes>, RegistryUnavailable> {
        let inner = &self.inner;
        let now = inner.clock.now();
        {
            let mut entries = lock(&inner.entries);
            if let Some(e) = entries.get_mut(&key)
                && e.generation == inner.generation.load(Ordering::SeqCst)
                && age(inner.clock.as_ref(), e.loaded_at) < inner.settings.refresh
            {
                e.last_read = now;
                return Ok(Arc::clone(&e.routes));
            }
        }
        // One time limit for all the loads that this lookup waits for.
        let loaded = tokio::time::timeout(inner.settings.load_timeout, async {
            loop {
                // This loop does not spin. `Overtaken` says that the generation is now newer than the
                // one of that load. `load` joins or starts only a load of the current generation, so
                // each repeat waits on a load of a newer generation, and then only after a flush.
                match inner.load(key).await {
                    LoadResult::Routes(routes) => break Some(routes),
                    LoadResult::Failed => break None,
                    LoadResult::Overtaken => {}
                }
            }
        })
        .await
        .ok()
        .flatten();
        if let Some(routes) = loaded {
            if let Some(e) = lock(&inner.entries).get_mut(&key) {
                e.last_read = now;
            }
            return Ok(routes);
        }
        let mut entries = lock(&inner.entries);
        match entries.get_mut(&key) {
            Some(e) if age(inner.clock.as_ref(), e.loaded_at) < inner.settings.max_stale => {
                e.last_read = now;
                Ok(Arc::clone(&e.routes))
            }
            _ => Err(RegistryUnavailable),
        }
    }

    /// Reload the read entries every `refresh` and drop the idle ones, until `shutdown` changes or
    /// its sender is dropped.
    pub async fn run_refresh(self: Arc<Self>, mut shutdown: watch::Receiver<()>) {
        let period = self.inner.settings.refresh;
        // The first tick is one period away: the entries are young at start.
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = ticker.tick() => self.inner.refresh_pass().await,
            }
        }
    }

    /// One refresh pass, for tests.
    #[cfg(test)]
    async fn refresh_now(&self) {
        self.inner.refresh_pass().await;
    }
}

impl Invalidate for ModelRouteCache {
    fn invalidate_all(&self) {
        // The lock comes first. A load of the new generation then cannot store its entry, and call
        // `loaded`, before the `evicted` calls of this flush.
        let entries = lock(&self.inner.entries);
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        for key in entries.keys() {
            self.inner.observer.evicted(*key);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use uuid::Uuid;

    use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteModel};

    use super::*;
    use crate::application::model_routes::FanOut;
    use crate::domain::model_routes::{ResolvedRoute, SourceError};

    #[derive(Clone)]
    struct ManualClock(Arc<Mutex<SystemTime>>);

    impl ManualClock {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000))))
        }
        fn advance(&self, d: Duration) {
            *self.0.lock().unwrap() += d;
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> SystemTime {
            *self.0.lock().unwrap()
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Serve,
        Unavailable,
        Decode,
        Hang,
    }

    struct FakeSource {
        mode: Mutex<Mode>,
        calls: AtomicUsize,
    }

    impl FakeSource {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                mode: Mutex::new(Mode::Serve),
                calls: AtomicUsize::new(0),
            })
        }
        fn set(&self, mode: Mode) {
            *self.mode.lock().unwrap() = mode;
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ModelRouteSource for FakeSource {
        async fn routes(&self, _key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mode = *self.mode.lock().unwrap();
            match mode {
                Mode::Serve => Ok(ScopeRoutes::default()),
                Mode::Unavailable => Err(SourceError::Unavailable("down".into())),
                Mode::Decode => Err(SourceError::Decode("bad".into())),
                Mode::Hang => std::future::pending().await,
            }
        }
    }

    #[derive(Default)]
    struct Recorder {
        loaded: Mutex<Vec<ScopeKey>>,
        evicted: Mutex<Vec<ScopeKey>>,
    }

    impl ModelRouteObserver for Recorder {
        fn loaded(&self, key: ScopeKey, _routes: &ScopeRoutes) {
            self.loaded.lock().unwrap().push(key);
        }
        fn evicted(&self, key: ScopeKey) {
            self.evicted.lock().unwrap().push(key);
        }
    }

    /// Records each observer call, and whether the caller held the `entries` lock.
    #[derive(Default)]
    struct LockCheck {
        cache: std::sync::OnceLock<std::sync::Weak<Inner>>,
        calls: Mutex<Vec<(&'static str, bool)>>,
    }

    impl LockCheck {
        fn record(&self, call: &'static str) {
            let inner = self.cache.get().and_then(std::sync::Weak::upgrade).expect("the cache");
            let held = matches!(inner.entries.try_lock(), Err(std::sync::TryLockError::WouldBlock));
            self.calls.lock().unwrap().push((call, held));
        }
    }

    impl ModelRouteObserver for LockCheck {
        fn loaded(&self, _key: ScopeKey, _routes: &ScopeRoutes) {
            self.record("loaded");
        }
        fn evicted(&self, _key: ScopeKey) {
            self.record("evicted");
        }
    }

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const KEY: ScopeKey = ScopeKey { org: ORG, caller: CallerScope::Org };
    const TEAM_KEY: ScopeKey = ScopeKey {
        org: ORG,
        caller: CallerScope::Team(Uuid::from_u128(0x31)),
    };

    fn setup() -> (Arc<ModelRouteCache>, Arc<FakeSource>, ManualClock, Arc<Recorder>) {
        let source = FakeSource::new();
        let clock = ManualClock::new();
        let rec = Arc::new(Recorder::default());
        let cache = ModelRouteCache::new(source.clone(), ModelRouteSettings::default(), Arc::new(clock.clone()), rec.clone());
        (cache, source, clock, rec)
    }

    #[tokio::test]
    async fn a_second_lookup_within_30s_does_not_call_the_source() {
        let (cache, source, clock, _) = setup();
        cache.scope(KEY).await.expect("first");
        clock.advance(Duration::from_secs(29));
        cache.scope(KEY).await.expect("second");
        assert_eq!(source.calls(), 1);
        clock.advance(Duration::from_secs(2));
        cache.scope(KEY).await.expect("third");
        assert_eq!(source.calls(), 2, "after 30 s the entry is stale");
    }

    #[tokio::test]
    async fn invalidate_all_makes_the_next_lookup_reload() {
        let (cache, source, _, _) = setup();
        cache.scope(KEY).await.expect("first");
        cache.invalidate_all();
        cache.scope(KEY).await.expect("second");
        assert_eq!(source.calls(), 2);
        cache.scope(KEY).await.expect("third");
        assert_eq!(source.calls(), 2, "the reload is fresh again");
    }

    #[tokio::test]
    async fn a_failed_load_serves_the_old_entry_for_up_to_300s() {
        let (cache, source, clock, _) = setup();
        let first = cache.scope(KEY).await.expect("first");
        source.set(Mode::Unavailable);
        clock.advance(Duration::from_secs(299));
        let served = cache.scope(KEY).await.expect("served stale at 299 s");
        assert!(Arc::ptr_eq(&first, &served));
        clock.advance(Duration::from_secs(2));
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable), "301 s");
    }

    #[tokio::test]
    async fn a_decode_failure_is_treated_like_an_unavailable_source() {
        let (cache, source, clock, _) = setup();
        cache.scope(KEY).await.expect("first");
        source.set(Mode::Decode);
        clock.advance(Duration::from_secs(60));
        cache.scope(KEY).await.expect("served stale");
        clock.advance(Duration::from_secs(300));
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable));
    }

    #[tokio::test]
    async fn a_first_load_that_fails_is_unavailable_at_once() {
        let (cache, source, _, rec) = setup();
        source.set(Mode::Unavailable);
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable));
        assert!(rec.loaded.lock().unwrap().is_empty());
        source.set(Mode::Decode);
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_source_ends_at_the_load_timeout() {
        let (cache, source, _, _) = setup();
        source.set(Mode::Hang);
        let started = tokio::time::Instant::now();
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable));
        assert_eq!(started.elapsed(), Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn an_entry_idle_for_3600s_is_evicted() {
        let (cache, source, clock, rec) = setup();
        cache.scope(KEY).await.expect("first");
        clock.advance(Duration::from_secs(3599));
        cache.refresh_now().await;
        assert!(rec.evicted.lock().unwrap().is_empty(), "not idle yet");
        assert_eq!(source.calls(), 2, "the refresh reloaded the read entry");
        clock.advance(Duration::from_secs(1));
        cache.refresh_now().await;
        assert_eq!(*rec.evicted.lock().unwrap(), vec![KEY]);
        assert_eq!(source.calls(), 2, "an evicted entry is not reloaded");
        cache.scope(KEY).await.expect("a lookup loads it again");
        assert_eq!(source.calls(), 3);
    }

    #[tokio::test]
    async fn a_read_keeps_an_entry_from_idle_eviction() {
        let (cache, _, clock, rec) = setup();
        cache.scope(KEY).await.expect("first");
        clock.advance(Duration::from_secs(3000));
        cache.scope(KEY).await.expect("read");
        clock.advance(Duration::from_secs(1000));
        cache.refresh_now().await;
        assert!(rec.evicted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_observer_sees_load_refresh_flush_and_idle_eviction() {
        let (cache, _, clock, rec) = setup();
        cache.scope(KEY).await.expect("load");
        assert_eq!(rec.loaded.lock().unwrap().len(), 1, "load");
        clock.advance(Duration::from_secs(31));
        cache.refresh_now().await;
        assert_eq!(rec.loaded.lock().unwrap().len(), 2, "refresh");
        assert!(rec.evicted.lock().unwrap().is_empty());
        cache.invalidate_all();
        assert_eq!(*rec.evicted.lock().unwrap(), vec![KEY], "flush");
        cache.scope(KEY).await.expect("reload after the flush");
        assert_eq!(rec.loaded.lock().unwrap().len(), 3);
        clock.advance(Duration::from_secs(3600));
        cache.refresh_now().await;
        assert_eq!(rec.evicted.lock().unwrap().len(), 2, "idle eviction");
    }

    /// A removal on another thread must not come between an insert and its `loaded` call. The
    /// observer then keeps data for an entry that the cache does not hold.
    #[tokio::test]
    async fn the_observer_is_called_while_the_entries_lock_is_held() {
        let check = Arc::new(LockCheck::default());
        let clock = ManualClock::new();
        let cache = ModelRouteCache::new(FakeSource::new(), ModelRouteSettings::default(), Arc::new(clock.clone()), check.clone());
        assert!(check.cache.set(Arc::downgrade(&cache.inner)).is_ok());

        cache.scope(KEY).await.expect("load");
        cache.invalidate_all();
        cache.scope(KEY).await.expect("reload after the flush");
        clock.advance(Duration::from_secs(3600));
        cache.refresh_now().await;

        assert_eq!(*check.calls.lock().unwrap(), [("loaded", true), ("evicted", true), ("loaded", true), ("evicted", true)]);
    }

    #[tokio::test(start_paused = true)]
    async fn run_refresh_reloads_every_30s_and_stops_on_shutdown() {
        let (cache, source, clock, _) = setup();
        cache.scope(KEY).await.expect("first");
        let (tx, rx) = watch::channel(());
        let task = tokio::spawn(Arc::clone(&cache).run_refresh(rx));
        clock.advance(Duration::from_secs(30));
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert_eq!(source.calls(), 2);
        tx.send(()).unwrap();
        task.await.expect("the loop ends");
    }

    #[tokio::test]
    async fn two_scopes_of_one_org_have_separate_entries_and_loads() {
        let (cache, source, _, rec) = setup();
        let org = cache.scope(KEY).await.expect("org");
        let team = cache.scope(TEAM_KEY).await.expect("team");
        assert_eq!(source.calls(), 2, "one load for each scope");
        assert!(!Arc::ptr_eq(&org, &team));
        assert!(Arc::ptr_eq(&org, &cache.scope(KEY).await.expect("org again")));
        assert!(Arc::ptr_eq(&team, &cache.scope(TEAM_KEY).await.expect("team again")));
        assert_eq!(source.calls(), 2);
        assert_eq!(*rec.loaded.lock().unwrap(), [KEY, TEAM_KEY]);
    }

    #[tokio::test]
    async fn a_cached_scope_serves_during_an_outage_and_a_new_scope_does_not() {
        let (cache, source, clock, _) = setup();
        let first = cache.scope(KEY).await.expect("first");
        source.set(Mode::Unavailable);
        clock.advance(Duration::from_secs(60));
        assert!(Arc::ptr_eq(&first, &cache.scope(KEY).await.expect("served stale")));
        assert_eq!(cache.scope(TEAM_KEY).await.err(), Some(RegistryUnavailable), "a new scope has no entry");
    }

    #[tokio::test]
    async fn a_flush_marks_every_scope_stale() {
        let (cache, source, _, rec) = setup();
        cache.scope(KEY).await.expect("org");
        cache.scope(TEAM_KEY).await.expect("team");
        cache.invalidate_all();
        let evicted: std::collections::HashSet<ScopeKey> = rec.evicted.lock().unwrap().iter().copied().collect();
        assert_eq!(evicted, [KEY, TEAM_KEY].into_iter().collect());
        cache.scope(KEY).await.expect("org");
        cache.scope(TEAM_KEY).await.expect("team");
        assert_eq!(source.calls(), 4, "both scopes load again");
    }

    /// A source whose call `gate_at` waits for `release`. Each answer holds one model `load-<n>`
    /// with its call number, so a test can tell which load an answer came from.
    struct GatedSource {
        /// The call (counted from 0) that waits for `release`.
        gate_at: usize,
        calls: AtomicUsize,
        release: tokio::sync::Notify,
    }

    fn marked(n: usize) -> ScopeRoutes {
        let credential = Arc::new(RouteCredential {
            id: Uuid::from_u128(1),
            owner: OwnerScope::Org,
            provider: ModelProvider::OpenAi,
            base_url: None,
            state: RecordState::Active,
            generation: 1,
        });
        let name = format!("load-{n}");
        let model = RouteModel {
            id: Uuid::from_u128(2),
            owner: OwnerScope::Org,
            name: name.clone(),
            vendor_model: name.clone(),
            credential_id: credential.id,
            state: RecordState::Active,
            max_output_tokens: 1,
            context_window_tokens: 1,
            prices: Prices::default(),
            api_support: None,
            ask_stream_usage: false,
            created_at: chrono::DateTime::UNIX_EPOCH,
        };
        ScopeRoutes {
            models: [(name, ResolvedRoute { model, credential })].into_iter().collect(),
            sealed: std::collections::HashMap::new(),
            names: Default::default(),
        }
    }

    #[async_trait::async_trait]
    impl ModelRouteSource for GatedSource {
        async fn routes(&self, _key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.gate_at {
                self.release.notified().await;
            }
            Ok(marked(n))
        }
    }

    fn marker(routes: &ScopeRoutes) -> usize {
        let name = routes.models.keys().next().expect("a marker");
        name.strip_prefix("load-").expect("a marker name").parse().expect("a number")
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);

    impl ModelRouteObserver for Events {
        fn loaded(&self, _key: ScopeKey, routes: &ScopeRoutes) {
            self.0.lock().unwrap().push(format!("loaded:{}", marker(routes)));
        }
        fn evicted(&self, _key: ScopeKey) {
            self.0.lock().unwrap().push("evicted".into());
        }
    }

    async fn wait_for_calls(source: &GatedSource, want: usize) {
        for _ in 0..500 {
            if source.calls.load(Ordering::SeqCst) >= want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("the source has {} calls, want {want}", source.calls.load(Ordering::SeqCst));
    }

    fn gated() -> (Arc<ModelRouteCache>, Arc<GatedSource>, Arc<Events>) {
        let (cache, source, events, _) = gated_at(0);
        (cache, source, events)
    }

    fn gated_at(gate_at: usize) -> (Arc<ModelRouteCache>, Arc<GatedSource>, Arc<Events>, ManualClock) {
        let source = Arc::new(GatedSource {
            gate_at,
            calls: AtomicUsize::new(0),
            release: tokio::sync::Notify::new(),
        });
        let events = Arc::new(Events::default());
        let clock = ManualClock::new();
        let cache = ModelRouteCache::new(source.clone(), ModelRouteSettings::default(), Arc::new(clock.clone()), events.clone());
        (cache, source, events, clock)
    }

    /// G2: a lookup after a flush must not join a load that started before the flush.
    #[tokio::test]
    async fn a_lookup_after_a_flush_does_not_join_an_older_load() {
        let (cache, source, events) = gated();
        let a = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.scope(KEY).await }
        });
        wait_for_calls(&source, 1).await;
        cache.invalidate_all();
        let b = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.scope(KEY).await }
        });
        wait_for_calls(&source, 2).await;
        let b = b.await.expect("join").expect("B loads");
        assert_eq!(marker(&b), 1, "B holds the routes of its own load");

        source.release.notify_one();
        let _ = a.await.expect("join");
        let seen = events.0.lock().unwrap().clone();
        assert!(!seen.contains(&"loaded:0".to_owned()), "the old load fired loaded: {seen:?}");
        // No entry existed at the flush, so no `evicted` fired. Only the new load reached the observer.
        assert_eq!(seen, ["loaded:1"]);
        // The old load did not overwrite the newer entry.
        let again = cache.scope(KEY).await.expect("a fresh entry");
        assert_eq!(marker(&again), 1);
    }

    /// G2, the warm case: a refresh load is in flight, a flush arrives, and a lookup then loads the new
    /// routes. The refresh load must not store its old answer and must not fire `loaded`.
    #[tokio::test]
    async fn a_refresh_that_a_flush_overtook_stores_nothing() {
        let (cache, source, events, clock) = gated_at(1);
        let first = cache.scope(KEY).await.expect("the initial load");
        assert_eq!(marker(&first), 0);
        clock.advance(Duration::from_secs(31));
        let a = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.scope(KEY).await }
        });
        wait_for_calls(&source, 2).await;
        cache.invalidate_all();
        let b = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.scope(KEY).await }
        });
        wait_for_calls(&source, 3).await;
        let b = b.await.expect("join").expect("B loads");
        assert_eq!(marker(&b), 2, "B holds the routes of the new load");

        source.release.notify_one();
        let _ = a.await.expect("join");
        assert_eq!(*events.0.lock().unwrap(), ["loaded:0", "evicted", "loaded:2"]);
        let again = cache.scope(KEY).await.expect("a fresh entry");
        assert_eq!(marker(&again), 2, "the old refresh did not overwrite the entry");
        assert_eq!(source.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn concurrent_cold_lookups_share_one_load() {
        let (cache, source, _) = gated();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let cache = Arc::clone(&cache);
                tokio::spawn(async move { cache.scope(KEY).await })
            })
            .collect();
        wait_for_calls(&source, 1).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        source.release.notify_one();
        for t in tasks {
            t.await.expect("join").expect("loaded");
        }
        assert_eq!(source.calls.load(Ordering::SeqCst), 1, "one IAM call");
    }

    /// The n-th scope of a test with many scopes.
    fn scope_n(n: usize) -> ScopeKey {
        ScopeKey {
            org: ORG,
            caller: CallerScope::Team(Uuid::from_u128(0x1000 + n as u128)),
        }
    }

    /// A source that counts its running calls. A call waits for one permit of `gate`, then for the
    /// delay of its scope.
    struct SlowSource {
        gate: tokio::sync::Semaphore,
        delays: Mutex<HashMap<ScopeKey, Duration>>,
        panics: Mutex<std::collections::HashSet<ScopeKey>>,
        /// Every call, in the order of its start.
        started: Mutex<Vec<ScopeKey>>,
        running: AtomicUsize,
        max_running: AtomicUsize,
    }

    /// Counts one call out, also when the cache drops the call at its timeout.
    struct Running<'a>(&'a AtomicUsize);

    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl SlowSource {
        const OPEN: usize = 10_000_000;

        fn new() -> Arc<Self> {
            Arc::new(Self {
                gate: tokio::sync::Semaphore::new(Self::OPEN),
                delays: Mutex::default(),
                panics: Mutex::default(),
                started: Mutex::default(),
                running: AtomicUsize::new(0),
                max_running: AtomicUsize::new(0),
            })
        }

        /// Each call from now on waits until [`Self::release`].
        fn close(&self) {
            self.gate.forget_permits(usize::MAX);
        }

        /// Let `n` waiting calls go, in the order of their arrival.
        fn release(&self, n: usize) {
            self.gate.add_permits(n);
        }

        fn delay(&self, key: ScopeKey, d: Duration) {
            self.delays.lock().unwrap().insert(key, d);
        }

        fn running(&self) -> usize {
            self.running.load(Ordering::SeqCst)
        }

        fn calls_of(&self, key: ScopeKey) -> usize {
            self.started.lock().unwrap().iter().filter(|k| **k == key).count()
        }
    }

    #[async_trait::async_trait]
    impl ModelRouteSource for SlowSource {
        async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            self.started.lock().unwrap().push(key);
            let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_running.fetch_max(now, Ordering::SeqCst);
            let _running = Running(&self.running);
            assert!(!self.panics.lock().unwrap().contains(&key), "the source panics for this scope");
            self.gate.acquire().await.expect("open").forget();
            let delay = self.delays.lock().unwrap().get(&key).copied();
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            Ok(ScopeRoutes::default())
        }
    }

    fn limited() -> (Arc<ModelRouteCache>, Arc<SlowSource>, ManualClock, Arc<Recorder>) {
        let source = SlowSource::new();
        let clock = ManualClock::new();
        let rec = Arc::new(Recorder::default());
        let cache = ModelRouteCache::new(source.clone(), ModelRouteSettings::default(), Arc::new(clock.clone()), rec.clone());
        (cache, source, clock, rec)
    }

    fn lookup(cache: &Arc<ModelRouteCache>, key: ScopeKey) -> tokio::task::JoinHandle<Result<Arc<ScopeRoutes>, RegistryUnavailable>> {
        let cache = Arc::clone(cache);
        tokio::spawn(async move { cache.scope(key).await })
    }

    /// Let every task run until it waits. The tests that call this use paused time, so the sleep
    /// ends only when no task can run.
    async fn settle() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    /// Start one load for each of the scopes `0..n` and let them reach the source.
    async fn start_loads(cache: &Arc<ModelRouteCache>, n: usize) -> Vec<tokio::task::JoinHandle<Result<Arc<ScopeRoutes>, RegistryUnavailable>>> {
        let tasks = (0..n).map(|i| lookup(cache, scope_n(i))).collect();
        settle().await;
        tasks
    }

    #[tokio::test(start_paused = true)]
    async fn at_most_eight_loads_run_at_the_same_time() {
        let (cache, source, _, rec) = limited();
        for i in 0..500 {
            cache.scope(scope_n(i)).await.expect("the first load");
        }
        cache.invalidate_all();
        source.close();
        let tasks = start_loads(&cache, 500).await;
        assert_eq!(source.running(), 8);
        source.release(SlowSource::OPEN);
        for t in tasks {
            t.await.expect("join").expect("routes");
        }
        assert_eq!(source.max_running.load(Ordering::SeqCst), 8);
        assert_eq!(rec.loaded.lock().unwrap().len(), 1000, "every scope loaded again");
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_pass_leaves_four_permits_for_requests() {
        let (cache, source, _, _) = limited();
        for i in 0..20 {
            cache.scope(scope_n(i)).await.expect("the first load");
        }
        source.close();
        let pass = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.refresh_now().await }
        });
        settle().await;
        assert_eq!(source.running(), 4, "the refresh pass");
        let new = lookup(&cache, scope_n(100));
        settle().await;
        assert_eq!(source.calls_of(scope_n(100)), 1, "the request reached the source");
        assert_eq!(source.running(), 5);
        source.release(SlowSource::OPEN);
        new.await.expect("join").expect("routes");
        pass.await.expect("the pass ends");
    }

    /// The load waits 900 ms for its permit and then takes 500 ms. Its lookup leaves at 1000 ms.
    #[tokio::test(start_paused = true)]
    async fn the_load_timeout_starts_with_the_permit() {
        let (cache, source, _, _) = limited();
        for i in 0..8 {
            source.delay(scope_n(i), Duration::from_millis(900));
        }
        source.delay(scope_n(8), Duration::from_millis(500));
        let holders: Vec<_> = (0..8).map(|i| lookup(&cache, scope_n(i))).collect();
        // The holders take their permits first.
        settle().await;
        let started = tokio::time::Instant::now();
        assert_eq!(cache.scope(scope_n(8)).await.err(), Some(RegistryUnavailable));
        assert_eq!(started.elapsed(), Duration::from_millis(1000), "a lookup waits at most 1000 ms in total");
        tokio::time::sleep(Duration::from_millis(401)).await;
        cache.scope(scope_n(8)).await.expect("the load stored its entry");
        assert_eq!(source.calls_of(scope_n(8)), 1);
        for t in holders {
            t.await.expect("join").expect("routes");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiter_that_leaves_does_not_hold_a_permit() {
        let (cache, source, _, _) = limited();
        source.close();
        let holders = start_loads(&cache, 8).await;
        let waiter = lookup(&cache, scope_n(8));
        settle().await;
        assert_eq!(source.calls_of(scope_n(8)), 0, "the load is in the queue");
        waiter.abort();
        assert!(waiter.await.expect_err("aborted").is_cancelled());
        source.release(SlowSource::OPEN);
        for t in holders {
            t.await.expect("join").expect("routes");
        }
        settle().await;
        assert_eq!(source.calls_of(scope_n(8)), 1, "the load ran");
        assert_eq!(cache.inner.permits.available_permits(), 8);
        cache.scope(scope_n(8)).await.expect("the entry");
        assert_eq!(source.calls_of(scope_n(8)), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_or_a_panic_of_the_source_releases_the_permit() {
        let (cache, source, _, _) = limited();
        source.close();
        for t in start_loads(&cache, 8).await {
            assert_eq!(t.await.expect("join").err(), Some(RegistryUnavailable), "the source hangs");
        }
        assert_eq!(cache.inner.permits.available_permits(), 8, "after a timeout");
        for i in 10..18 {
            source.panics.lock().unwrap().insert(scope_n(i));
            assert_eq!(cache.scope(scope_n(i)).await.err(), Some(RegistryUnavailable));
        }
        assert_eq!(cache.inner.permits.available_permits(), 8, "after a panic");
    }

    #[tokio::test(start_paused = true)]
    async fn a_flush_during_the_queue_does_not_store_an_old_generation() {
        let (cache, source, _, rec) = limited();
        source.close();
        let holders = start_loads(&cache, 8).await;
        let key = scope_n(8);
        let old = lookup(&cache, key);
        settle().await;
        assert_eq!(source.calls_of(key), 0, "the load is in the queue");
        cache.invalidate_all();
        let new = lookup(&cache, key);
        settle().await;
        // The holders end. The old load of `key` is skipped. The new one waits in the source.
        source.release(8);
        settle().await;
        assert_eq!(source.calls_of(key), 1, "only the load after the flush calls the source");
        assert!(rec.loaded.lock().unwrap().is_empty());
        source.release(1);
        let new = new.await.expect("join").expect("routes");
        let old = old.await.expect("join").expect("the old waiter joins the current load");
        assert!(Arc::ptr_eq(&new, &old));
        assert_eq!(*rec.loaded.lock().unwrap(), [key]);
        for t in holders {
            t.await.expect("join").expect("routes");
        }
    }

    /// Give the scopes `0..n` the answer delay `d`.
    fn delay_all(source: &SlowSource, n: usize, d: Duration) {
        for i in 0..n {
            source.delay(scope_n(i), d);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_overtaken_queued_load_with_no_waiter_does_not_call_the_source() {
        let (cache, source, _, rec) = limited();
        source.close();
        let _holders = start_loads(&cache, 8).await;
        let key = scope_n(8);
        let waiter = lookup(&cache, key);
        settle().await;
        waiter.abort();
        cache.invalidate_all();
        source.release(8);
        settle().await;
        assert_eq!(source.calls_of(key), 0);
        assert_eq!(cache.inner.permits.available_permits(), 8);
        assert!(!lock(&cache.inner.loads).contains_key(&key), "the skipped load is gone");
        assert!(rec.loaded.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_overtaken_load_with_a_permit_answers_its_waiter() {
        let (cache, source, _, rec) = limited();
        source.close();
        let key = scope_n(0);
        let waiter = lookup(&cache, key);
        settle().await;
        cache.invalidate_all();
        source.release(1);
        waiter.await.expect("join").expect("the waiter gets the answer");
        assert_eq!(source.calls_of(key), 1);
        assert!(rec.loaded.lock().unwrap().is_empty(), "it stores nothing");
    }

    #[tokio::test(start_paused = true)]
    async fn an_overtaken_queued_load_is_skipped_and_its_waiter_joins_the_current_load() {
        let (cache, source, _, _) = limited();
        delay_all(&source, 9, Duration::from_millis(400));
        let _holders = start_loads(&cache, 8).await;
        let key = scope_n(8);
        let started = tokio::time::Instant::now();
        let waiter = lookup(&cache, key);
        settle().await;
        cache.invalidate_all();
        let routes = waiter.await.expect("join").expect("the answer");
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert_eq!(source.calls_of(key), 1, "only the load of the current generation calls the source");
        let entries = lock(&cache.inner.entries);
        let entry = entries.get(&key).expect("an entry");
        assert_eq!(entry.generation, 1);
        assert!(Arc::ptr_eq(&entry.routes, &routes));
    }

    /// One lookup of `scope_n(0)` while a flush comes every 400 ms and its load is skipped each
    /// time: 8 loads of other scopes of each new generation are in the queue before it. Returns the
    /// answer of the lookup and its total wait.
    async fn lookup_under_repeated_flushes(cache: &Arc<ModelRouteCache>, source: &SlowSource) -> (Result<Arc<ScopeRoutes>, RegistryUnavailable>, Duration) {
        source.close();
        let fill = |round: usize| (0..8).map(|i| lookup(cache, scope_n(100 + 8 * round + i))).collect::<Vec<_>>();
        let mut fillers = fill(0);
        settle().await;
        let started = tokio::time::Instant::now();
        let waiter = tokio::spawn({
            let cache = Arc::clone(cache);
            async move { (cache.scope(scope_n(0)).await, started.elapsed()) }
        });
        settle().await;
        for round in 1..=4 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            cache.invalidate_all();
            fillers.extend(fill(round));
            settle().await;
            source.release(8);
            settle().await;
        }
        waiter.await.expect("join")
    }

    #[tokio::test(start_paused = true)]
    async fn the_total_wait_stays_1000_ms_and_gives_the_old_entry() {
        let (cache, source, _, _) = limited();
        let old = cache.scope(scope_n(0)).await.expect("the first load");
        cache.invalidate_all();
        let (got, waited) = lookup_under_repeated_flushes(&cache, &source).await;
        assert_eq!(waited, Duration::from_millis(1000));
        assert!(Arc::ptr_eq(&old, &got.expect("the old entry")));
        assert_eq!(source.calls_of(scope_n(0)), 1, "every later load of the scope was skipped");
    }

    #[tokio::test(start_paused = true)]
    async fn the_total_wait_stays_1000_ms_and_gives_the_error_with_no_entry() {
        let (cache, source, _, _) = limited();
        let (got, waited) = lookup_under_repeated_flushes(&cache, &source).await;
        assert_eq!(waited, Duration::from_millis(1000));
        assert_eq!(got.err(), Some(RegistryUnavailable));
        assert_eq!(source.calls_of(scope_n(0)), 0);
    }

    /// A clock that follows the paused tokio time, so the entries age with the test.
    struct TokioClock(tokio::time::Instant);

    impl Clock for TokioClock {
        fn now(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000) + self.0.elapsed()
        }
    }

    /// The time of each stored load of each scope.
    #[derive(Default)]
    struct StoredAt(Mutex<HashMap<ScopeKey, Vec<tokio::time::Instant>>>);

    impl ModelRouteObserver for StoredAt {
        fn loaded(&self, key: ScopeKey, _routes: &ScopeRoutes) {
            self.0.lock().unwrap().entry(key).or_default().push(tokio::time::Instant::now());
        }
        fn evicted(&self, _key: ScopeKey) {}
    }

    /// The next number of a fixed pseudo-random sequence (xorshift).
    fn next(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// 300 scopes, a source that answers after 26 ms (about 304 loads each second) and a flush every
    /// 500 ms. One round of all scopes takes about 1 s, so a flush comes before the round ends. After
    /// each flush one lookup of each scope comes, in a new order. The entries must still get new
    /// content, and no lookup gets the error in 360 s. The test depends on the changing order: with
    /// a fixed order at this rate, the scopes at the end get no permit.
    #[tokio::test(start_paused = true)]
    async fn repeated_flushes_do_not_stop_the_progress() {
        const SCOPES: usize = 300;
        const ROUNDS: usize = 720;
        let source = SlowSource::new();
        delay_all(&source, SCOPES, Duration::from_millis(26));
        let stored = Arc::new(StoredAt::default());
        let cache = ModelRouteCache::new(source.clone(), ModelRouteSettings::default(), Arc::new(TokioClock(tokio::time::Instant::now())), stored.clone());
        for i in 0..SCOPES {
            cache.scope(scope_n(i)).await.expect("the first load");
        }
        let start = tokio::time::Instant::now();
        let mut order: Vec<usize> = (0..SCOPES).collect();
        let mut seed = 0x2545_F491_4F6C_DD1D;
        let mut waiters = Vec::new();
        for _ in 0..ROUNDS {
            cache.invalidate_all();
            for i in (1..SCOPES).rev() {
                order.swap(i, (next(&mut seed) % (i as u64 + 1)) as usize);
            }
            waiters.extend(order.iter().map(|i| lookup(&cache, scope_n(*i))));
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let end = tokio::time::Instant::now();
        let mut errors = 0;
        for w in waiters {
            errors += usize::from(w.await.expect("join").is_err());
        }
        let stored = stored.0.lock().unwrap();
        let mut largest = Duration::ZERO;
        for i in 0..SCOPES {
            let mut last = start;
            for at in stored[&scope_n(i)].iter().copied().filter(|at| *at > start && *at < end) {
                largest = largest.max(at - last);
                last = at;
            }
            largest = largest.max(end - last);
        }
        assert_eq!(errors, 0, "largest gap {largest:?}");
        assert!(largest < Duration::from_secs(30), "largest gap {largest:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_current_load_runs_after_a_wait_longer_than_the_load_timeout() {
        let (cache, source, _, rec) = limited();
        delay_all(&source, 16, Duration::from_millis(900));
        let _holders = start_loads(&cache, 16).await;
        let key = scope_n(16);
        assert_eq!(lookup(&cache, key).await.expect("join").err(), Some(RegistryUnavailable));
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert_eq!(source.calls_of(key), 1);
        assert!(rec.loaded.lock().unwrap().contains(&key), "it stores its entry");
    }

    /// Five flushes come while all permits are busy, each with a lookup of 40 scopes: 200 loads go
    /// to the queue. Only these call the source: the 8 first loads and the 40 loads of the last
    /// flush.
    #[tokio::test(start_paused = true)]
    async fn a_flush_storm_costs_about_one_call_for_each_scope() {
        const SCOPES: usize = 40;
        let (cache, source, _, _) = limited();
        delay_all(&source, SCOPES, Duration::from_millis(900));
        let mut waiters = start_loads(&cache, 8).await;
        for _ in 0..5 {
            cache.invalidate_all();
            waiters.extend((0..SCOPES).map(|i| lookup(&cache, scope_n(i))));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
        {
            let entries = lock(&cache.inner.entries);
            for i in 0..SCOPES {
                assert_eq!(entries.get(&scope_n(i)).map(|e| e.generation), Some(5), "scope {i}");
            }
        }
        assert_eq!(source.started.lock().unwrap().len(), 8 + SCOPES);
        assert_eq!(cache.inner.permits.available_permits(), 8);
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_of_the_source_does_not_leave_a_dead_load() {
        let (cache, source, _, _) = limited();
        source.panics.lock().unwrap().insert(KEY);
        assert_eq!(cache.scope(KEY).await.err(), Some(RegistryUnavailable));
        source.panics.lock().unwrap().remove(&KEY);
        cache.scope(KEY).await.expect("the next lookup loads again");
        assert_eq!(source.calls_of(KEY), 2);
    }

    #[derive(Default)]
    struct Count(AtomicUsize);

    impl Invalidate for Count {
        fn invalidate_all(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn fan_out_flushes_both_targets() {
        let (a, b) = (Arc::new(Count::default()), Arc::new(Count::default()));
        let fan = FanOut(vec![a.clone() as Arc<dyn Invalidate>, b.clone() as Arc<dyn Invalidate>]);
        fan.invalidate_all();
        assert_eq!((a.0.load(Ordering::SeqCst), b.0.load(Ordering::SeqCst)), (1, 1));
    }
}
