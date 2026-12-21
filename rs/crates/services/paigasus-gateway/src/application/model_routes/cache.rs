// SPDX-License-Identifier: Apache-2.0

//! The cache of the model routes of each organization.
//!
//! - An entry is fresh for `refresh`. A read of a stale entry loads it again.
//! - A load runs in a task that the cache spawns, so a waiter that goes away does not cancel it. All
//!   waiters of one org share one load. Each waiter waits at most `load_timeout`.
//! - [`Invalidate::invalidate_all`] marks every entry stale. It does not drop it: when the next load
//!   fails, the old entry is served while it is younger than `max_stale`. After that the lookup fails
//!   closed with [`RegistryUnavailable`]. A first load that fails fails at once.
//! - [`ModelRouteCache::run_refresh`] loads the entries again every `refresh`, and drops an entry that
//!   no request read for `idle_evict`.
//! - The observer sees each load and each removal, so that a holder of data that derives from an
//!   entry (the opened vendor keys) can drop it with the entry (ruling F7).
//!
//! Logs hold a code and the org id. They never hold the text of an error.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use futures::future::{BoxFuture, Shared};
use futures::{FutureExt, StreamExt};
use paigasus_iam_core::model_registry::{CallerScope, RouteCredential, RouteModel, resolve};
use tokio::sync::watch;
use uuid::Uuid;

use super::RegistryUnavailable;
use crate::application::tool_policy::Invalidate;
use crate::domain::limits::Clock;
use crate::domain::model_routes::{ModelRouteSource, OrgRoutes};

/// How many reloads one refresh pass runs at the same time.
const REFRESH_CONCURRENCY: usize = 16;

/// The cache timings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRouteSettings {
    /// How long an entry is fresh, and how often the refresh task reloads the read entries.
    pub refresh: Duration,
    /// How long after its load an entry stays usable when the reload fails.
    pub max_stale: Duration,
    /// How long an entry that no request reads stays before the refresh drops it.
    pub idle_evict: Duration,
    /// How long one lookup waits for a load.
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

/// Sees the life of the entries. Both methods are called with no cache lock held, and must not
/// block.
pub trait ModelRouteObserver: Send + Sync + 'static {
    /// An entry was loaded: the first load, a refresh, or a reload after a flush. `routes` is the
    /// new content, so the holder can drop what it derived from the old one.
    fn loaded(&self, org: Uuid, routes: &OrgRoutes);
    /// The entry is dropped (idle) or flushed. The flushed entry may still be served stale when its
    /// reload fails. The holder drops what it derived, and derives it again on demand.
    fn evicted(&self, org: Uuid);
}

/// An observer that does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl ModelRouteObserver for NoopObserver {
    fn loaded(&self, _org: Uuid, _routes: &OrgRoutes) {}
    fn evicted(&self, _org: Uuid) {}
}

/// A model with its credential, as `resolve` found them. A disabled model stays in the set: it
/// shadows a lower level (C23).
#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub model: RouteModel,
    pub credential: RouteCredential,
}

/// The routes of one org as loaded, and the resolved set of each caller scope that a request asked
/// for.
pub struct OrgView {
    pub routes: OrgRoutes,
    resolved: Mutex<HashMap<CallerScope, Arc<BTreeMap<String, ResolvedRoute>>>>,
}

impl OrgView {
    fn new(routes: OrgRoutes) -> Self {
        Self { routes, resolved: Mutex::default() }
    }

    /// The models that `caller` can use, by name. The result is memoised for the life of the view.
    pub fn for_caller(&self, caller: CallerScope) -> Arc<BTreeMap<String, ResolvedRoute>> {
        let mut map = lock(&self.resolved);
        if let Some(found) = map.get(&caller) {
            return Arc::clone(found);
        }
        let resolved: BTreeMap<String, ResolvedRoute> = resolve(&self.routes.set, caller)
            .into_iter()
            .map(|(name, r)| {
                (
                    name.to_owned(),
                    ResolvedRoute {
                        model: r.model.clone(),
                        credential: r.credential.clone(),
                    },
                )
            })
            .collect();
        let resolved = Arc::new(resolved);
        map.insert(caller, Arc::clone(&resolved));
        resolved
    }
}

impl std::fmt::Debug for OrgView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrgView").field("routes", &self.routes).finish_non_exhaustive()
    }
}

struct Entry {
    view: Arc<OrgView>,
    loaded_at: SystemTime,
    last_read: SystemTime,
    /// The flush generation when the load started. An older entry is stale.
    generation: u64,
}

type Load = Shared<BoxFuture<'static, Option<Arc<OrgView>>>>;

struct Inner {
    source: Arc<dyn ModelRouteSource>,
    settings: ModelRouteSettings,
    clock: Arc<dyn Clock>,
    observer: Arc<dyn ModelRouteObserver>,
    entries: Mutex<HashMap<Uuid, Entry>>,
    /// The running load of each org, with the flush generation it started in.
    loads: Mutex<HashMap<Uuid, (u64, Load)>>,
    generation: AtomicU64,
}

/// The model routes of each organization.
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
    /// Join the load of `org` that started in the current generation, or start one. A load that
    /// started before a flush is never joined: its answer may be older than the flush (G2).
    fn load(self: &Arc<Self>, org: Uuid) -> Load {
        let mut loads = lock(&self.loads);
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some((g, running)) = loads.get(&org)
            && *g == generation
        {
            return running.clone();
        }
        let this = Arc::clone(self);
        let task = tokio::spawn(async move { this.run_load(org, generation).await });
        let shared: Load = async move { task.await.ok().flatten() }.boxed().shared();
        loads.insert(org, (generation, shared.clone()));
        shared
    }

    /// The load itself: read from the source, store the entry, tell the observer.
    async fn run_load(self: Arc<Self>, org: Uuid, generation: u64) -> Option<Arc<OrgView>> {
        let result = tokio::time::timeout(self.settings.load_timeout, self.source.routes(org)).await;
        let out = match result {
            Ok(Ok(routes)) => {
                let now = self.clock.now();
                let view = Arc::new(OrgView::new(routes));
                // The check and the insert hold one lock. A load that a flush overtook stores
                // nothing and tells no observer: its answer may be older than the flush (G2).
                let stored = {
                    let mut entries = lock(&self.entries);
                    if self.generation.load(Ordering::SeqCst) == generation && entries.get(&org).is_none_or(|e| e.generation <= generation) {
                        let last_read = entries.get(&org).map_or(now, |e| e.last_read);
                        entries.insert(
                            org,
                            Entry {
                                view: Arc::clone(&view),
                                loaded_at: now,
                                last_read,
                                generation,
                            },
                        );
                        true
                    } else {
                        false
                    }
                };
                if stored {
                    self.observer.loaded(org, &view.routes);
                }
                Some(view)
            }
            Ok(Err(e)) => {
                let kind = match e {
                    crate::domain::model_routes::SourceError::Unavailable(_) => "unavailable",
                    crate::domain::model_routes::SourceError::Decode(_) => "decode",
                };
                tracing::warn!(%org, kind, "the model routes could not be loaded");
                None
            }
            Err(_) => {
                tracing::warn!(%org, kind = "timeout", "the model routes could not be loaded");
                None
            }
        };
        {
            let mut loads = lock(&self.loads);
            if loads.get(&org).is_some_and(|(g, _)| *g == generation) {
                loads.remove(&org);
            }
        }
        out
    }

    /// One refresh pass: drop the idle entries, reload the others.
    async fn refresh_pass(self: &Arc<Self>) {
        let mut idle = Vec::new();
        let mut keep = Vec::new();
        {
            let mut entries = lock(&self.entries);
            for (org, entry) in entries.iter() {
                if age(self.clock.as_ref(), entry.last_read) >= self.settings.idle_evict {
                    idle.push(*org);
                } else {
                    keep.push(*org);
                }
            }
            for org in &idle {
                entries.remove(org);
            }
        }
        for org in idle {
            self.observer.evicted(org);
        }
        futures::stream::iter(keep)
            .for_each_concurrent(REFRESH_CONCURRENCY, |org| async move {
                // A failed reload keeps the old entry. A read serves it while it is young enough.
                let _ = self.load(org).await;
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
            }),
        })
    }

    /// The view of `org`.
    ///
    /// # Errors
    ///
    /// [`RegistryUnavailable`] when the load fails and no entry younger than `max_stale` exists, or
    /// when the load takes longer than `load_timeout`.
    pub async fn org(&self, org: Uuid) -> Result<Arc<OrgView>, RegistryUnavailable> {
        let inner = &self.inner;
        let now = inner.clock.now();
        {
            let mut entries = lock(&inner.entries);
            if let Some(e) = entries.get_mut(&org)
                && e.generation == inner.generation.load(Ordering::SeqCst)
                && age(inner.clock.as_ref(), e.loaded_at) < inner.settings.refresh
            {
                e.last_read = now;
                return Ok(Arc::clone(&e.view));
            }
        }
        let loaded = tokio::time::timeout(inner.settings.load_timeout, inner.load(org)).await.ok().flatten();
        if let Some(view) = loaded {
            if let Some(e) = lock(&inner.entries).get_mut(&org) {
                e.last_read = now;
            }
            return Ok(view);
        }
        let mut entries = lock(&inner.entries);
        match entries.get_mut(&org) {
            Some(e) if age(inner.clock.as_ref(), e.loaded_at) < inner.settings.max_stale => {
                e.last_read = now;
                Ok(Arc::clone(&e.view))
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
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        let orgs: Vec<Uuid> = lock(&self.inner.entries).keys().copied().collect();
        for org in orgs {
            self.inner.observer.evicted(org);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use paigasus_iam_core::model_registry::RouteSet;

    use super::*;
    use crate::application::model_routes::FanOut;
    use crate::domain::model_routes::SourceError;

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
        async fn routes(&self, org: Uuid) -> Result<OrgRoutes, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mode = *self.mode.lock().unwrap();
            match mode {
                Mode::Serve => Ok(OrgRoutes {
                    set: RouteSet {
                        org,
                        credentials: vec![],
                        models: vec![],
                        grants: vec![],
                        project_teams: HashMap::new(),
                    },
                    sealed: HashMap::new(),
                }),
                Mode::Unavailable => Err(SourceError::Unavailable("down".into())),
                Mode::Decode => Err(SourceError::Decode("bad".into())),
                Mode::Hang => std::future::pending().await,
            }
        }
    }

    #[derive(Default)]
    struct Recorder {
        loaded: Mutex<Vec<Uuid>>,
        evicted: Mutex<Vec<Uuid>>,
    }

    impl ModelRouteObserver for Recorder {
        fn loaded(&self, org: Uuid, _routes: &OrgRoutes) {
            self.loaded.lock().unwrap().push(org);
        }
        fn evicted(&self, org: Uuid) {
            self.evicted.lock().unwrap().push(org);
        }
    }

    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);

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
        cache.org(ORG).await.expect("first");
        clock.advance(Duration::from_secs(29));
        cache.org(ORG).await.expect("second");
        assert_eq!(source.calls(), 1);
        clock.advance(Duration::from_secs(2));
        cache.org(ORG).await.expect("third");
        assert_eq!(source.calls(), 2, "after 30 s the entry is stale");
    }

    #[tokio::test]
    async fn invalidate_all_makes_the_next_lookup_reload() {
        let (cache, source, _, _) = setup();
        cache.org(ORG).await.expect("first");
        cache.invalidate_all();
        cache.org(ORG).await.expect("second");
        assert_eq!(source.calls(), 2);
        cache.org(ORG).await.expect("third");
        assert_eq!(source.calls(), 2, "the reload is fresh again");
    }

    #[tokio::test]
    async fn a_failed_load_serves_the_old_entry_for_up_to_300s() {
        let (cache, source, clock, _) = setup();
        let first = cache.org(ORG).await.expect("first");
        source.set(Mode::Unavailable);
        clock.advance(Duration::from_secs(299));
        let served = cache.org(ORG).await.expect("served stale at 299 s");
        assert!(Arc::ptr_eq(&first, &served));
        clock.advance(Duration::from_secs(2));
        assert_eq!(cache.org(ORG).await.err(), Some(RegistryUnavailable), "301 s");
    }

    #[tokio::test]
    async fn a_decode_failure_is_treated_like_an_unavailable_source() {
        let (cache, source, clock, _) = setup();
        cache.org(ORG).await.expect("first");
        source.set(Mode::Decode);
        clock.advance(Duration::from_secs(60));
        cache.org(ORG).await.expect("served stale");
        clock.advance(Duration::from_secs(300));
        assert_eq!(cache.org(ORG).await.err(), Some(RegistryUnavailable));
    }

    #[tokio::test]
    async fn a_first_load_that_fails_is_unavailable_at_once() {
        let (cache, source, _, rec) = setup();
        source.set(Mode::Unavailable);
        assert_eq!(cache.org(ORG).await.err(), Some(RegistryUnavailable));
        assert!(rec.loaded.lock().unwrap().is_empty());
        source.set(Mode::Decode);
        assert_eq!(cache.org(ORG).await.err(), Some(RegistryUnavailable));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_source_ends_at_the_load_timeout() {
        let (cache, source, _, _) = setup();
        source.set(Mode::Hang);
        let started = tokio::time::Instant::now();
        assert_eq!(cache.org(ORG).await.err(), Some(RegistryUnavailable));
        assert_eq!(started.elapsed(), Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn an_entry_idle_for_3600s_is_evicted() {
        let (cache, source, clock, rec) = setup();
        cache.org(ORG).await.expect("first");
        clock.advance(Duration::from_secs(3599));
        cache.refresh_now().await;
        assert!(rec.evicted.lock().unwrap().is_empty(), "not idle yet");
        assert_eq!(source.calls(), 2, "the refresh reloaded the read entry");
        clock.advance(Duration::from_secs(1));
        cache.refresh_now().await;
        assert_eq!(*rec.evicted.lock().unwrap(), vec![ORG]);
        assert_eq!(source.calls(), 2, "an evicted entry is not reloaded");
        cache.org(ORG).await.expect("a lookup loads it again");
        assert_eq!(source.calls(), 3);
    }

    #[tokio::test]
    async fn a_read_keeps_an_entry_from_idle_eviction() {
        let (cache, _, clock, rec) = setup();
        cache.org(ORG).await.expect("first");
        clock.advance(Duration::from_secs(3000));
        cache.org(ORG).await.expect("read");
        clock.advance(Duration::from_secs(1000));
        cache.refresh_now().await;
        assert!(rec.evicted.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_observer_sees_load_refresh_flush_and_idle_eviction() {
        let (cache, _, clock, rec) = setup();
        cache.org(ORG).await.expect("load");
        assert_eq!(rec.loaded.lock().unwrap().len(), 1, "load");
        clock.advance(Duration::from_secs(31));
        cache.refresh_now().await;
        assert_eq!(rec.loaded.lock().unwrap().len(), 2, "refresh");
        assert!(rec.evicted.lock().unwrap().is_empty());
        cache.invalidate_all();
        assert_eq!(*rec.evicted.lock().unwrap(), vec![ORG], "flush");
        cache.org(ORG).await.expect("reload after the flush");
        assert_eq!(rec.loaded.lock().unwrap().len(), 3);
        clock.advance(Duration::from_secs(3600));
        cache.refresh_now().await;
        assert_eq!(rec.evicted.lock().unwrap().len(), 2, "idle eviction");
    }

    #[tokio::test(start_paused = true)]
    async fn run_refresh_reloads_every_30s_and_stops_on_shutdown() {
        let (cache, source, clock, _) = setup();
        cache.org(ORG).await.expect("first");
        let (tx, rx) = watch::channel(());
        let task = tokio::spawn(Arc::clone(&cache).run_refresh(rx));
        clock.advance(Duration::from_secs(30));
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert_eq!(source.calls(), 2);
        tx.send(()).unwrap();
        task.await.expect("the loop ends");
    }

    #[tokio::test]
    async fn for_caller_is_memoised() {
        let (cache, _, _, _) = setup();
        let view = cache.org(ORG).await.expect("view");
        let a = view.for_caller(CallerScope::Org);
        let b = view.for_caller(CallerScope::Org);
        assert!(Arc::ptr_eq(&a, &b));
    }

    /// A source whose call `gate_at` waits for `release`. Each answer carries its call number in
    /// `project_teams`, so a test can tell which load an answer came from.
    struct GatedSource {
        /// The call (counted from 0) that waits for `release`.
        gate_at: usize,
        calls: AtomicUsize,
        release: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl ModelRouteSource for GatedSource {
        async fn routes(&self, org: Uuid) -> Result<OrgRoutes, SourceError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.gate_at {
                self.release.notified().await;
            }
            let mut project_teams = HashMap::new();
            project_teams.insert(Uuid::from_u128(n as u128), Uuid::nil());
            Ok(OrgRoutes {
                set: RouteSet {
                    org,
                    credentials: vec![],
                    models: vec![],
                    grants: vec![],
                    project_teams,
                },
                sealed: HashMap::new(),
            })
        }
    }

    fn marker(routes: &OrgRoutes) -> u128 {
        routes.set.project_teams.keys().next().expect("a marker").as_u128()
    }

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);

    impl ModelRouteObserver for Events {
        fn loaded(&self, _org: Uuid, routes: &OrgRoutes) {
            self.0.lock().unwrap().push(format!("loaded:{}", marker(routes)));
        }
        fn evicted(&self, _org: Uuid) {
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
            async move { cache.org(ORG).await }
        });
        wait_for_calls(&source, 1).await;
        cache.invalidate_all();
        let b = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.org(ORG).await }
        });
        wait_for_calls(&source, 2).await;
        let b = b.await.expect("join").expect("B loads");
        assert_eq!(marker(&b.routes), 1, "B holds the routes of its own load");

        source.release.notify_one();
        let _ = a.await.expect("join");
        let seen = events.0.lock().unwrap().clone();
        assert!(!seen.contains(&"loaded:0".to_owned()), "the old load fired loaded: {seen:?}");
        // No entry existed at the flush, so no `evicted` fired. Only the new load reached the observer.
        assert_eq!(seen, ["loaded:1"]);
        // The old load did not overwrite the newer entry.
        let again = cache.org(ORG).await.expect("a fresh entry");
        assert_eq!(marker(&again.routes), 1);
    }

    /// G2, the warm case: a refresh load is in flight, a flush arrives, and a lookup then loads the new
    /// routes. The refresh load must not store its old answer and must not fire `loaded`.
    #[tokio::test]
    async fn a_refresh_that_a_flush_overtook_stores_nothing() {
        let (cache, source, events, clock) = gated_at(1);
        let first = cache.org(ORG).await.expect("the initial load");
        assert_eq!(marker(&first.routes), 0);
        clock.advance(Duration::from_secs(31));
        let a = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.org(ORG).await }
        });
        wait_for_calls(&source, 2).await;
        cache.invalidate_all();
        let b = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.org(ORG).await }
        });
        wait_for_calls(&source, 3).await;
        let b = b.await.expect("join").expect("B loads");
        assert_eq!(marker(&b.routes), 2, "B holds the routes of the new load");

        source.release.notify_one();
        let _ = a.await.expect("join");
        assert_eq!(*events.0.lock().unwrap(), ["loaded:0", "evicted", "loaded:2"]);
        let again = cache.org(ORG).await.expect("a fresh entry");
        assert_eq!(marker(&again.routes), 2, "the old refresh did not overwrite the entry");
        assert_eq!(source.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn concurrent_cold_lookups_share_one_load() {
        let (cache, source, _) = gated();
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let cache = Arc::clone(&cache);
                tokio::spawn(async move { cache.org(ORG).await })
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
