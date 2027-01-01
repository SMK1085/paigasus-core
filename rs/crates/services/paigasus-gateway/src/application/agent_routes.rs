// SPDX-License-Identifier: Apache-2.0

//! The cache of the routes of the external agents (SMA-1063, spec section 7.3), one entry for each
//! organization. Only the organization of an authenticated caller must become a key.
//!
//! - The first lookup of an org loads its entry. An entry is fresh for `refresh`. A lookup of an older
//!   entry loads it again, so a disabled agent goes away after `refresh` at most.
//! - All waiters of one org share one load. The load runs in a task of its own, so a waiter that goes
//!   away does not cancel it. Each waiter waits at most `load_timeout`. This time includes the wait for one of the
//!   [`MAX_LOADS`] places, so a lookup can also fail while the agent host answers.
//! - When a load fails, the old entry is served while it is younger than `max_stale`. After that time,
//!   and for an org with no entry, the lookup gives [`AgentRegistryUnavailable`]. There is no open mode.
//! - After a failed load, the lookups do not wait: they get the old entry at once. The cache loads that org
//!   again after `failure_pause` at the earliest. So an outage does not give one call for each lookup.
//! - The age of an entry starts before the call, not after it. So the time that the call took does not
//!   make the limits longer.
//! - The cache reads a monotonic clock only. A wall clock can step back, and an entry would then stay in
//!   use for longer than `max_stale`.
//! - An open stream waits in [`AgentRouteCache::ended`] for the end of its route (SMA-1043).
//!
//! A log line holds the org id and the cause as a gRPC code or a fixed text. It never holds a URL, an address,
//! a credential or a text of the agent host.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::{BoxFuture, Shared};
use futures::{FutureExt, StreamExt};
use metrics::{counter, gauge};
use paigasus_observability::names;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::domain::agent_routes::{AgentRoute, AgentRouteSource, AgentSourceError, OrgAgentRoutes};

/// How many loads run at the same time, for the refresh pass, the lookups and the open streams together. With
/// very many orgs with open streams and a slow agent host, a lookup of a new org can wait too long (SMA-1106).
const MAX_LOADS: usize = 8;

/// The most organizations in the cache. A caller with a role at Root can name each org. At the maximum, a new
/// org takes the place of the org whose last read is the oldest.
const MAX_ORGS: usize = 10_000;

/// How many loads one refresh pass runs at the same time. This is less than [`MAX_LOADS`], so a
/// lookup does not wait for a complete pass.
const REFRESH_CONCURRENCY: usize = 4;

/// The values of the label `result` of `gateway_agent_route_loads_total`.
const RESULTS: [&str; 6] = ["ok", "unavailable", "unresolved", "unsupported", "decode", "timeout"];

/// The routes of an org could not be read now, and no entry is young enough. The gateway answers 503
/// `agent-registry-unavailable`, never 404. The error holds no detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the agent registry is unavailable")]
pub struct AgentRegistryUnavailable;

/// Why an open stream of a route must end (spec section 7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteEnd {
    /// The agent is gone, disabled, or has a new `route_generation`.
    Changed,
    /// The entry is older than `max_stale`, and one more load failed or gave no answer in `load_timeout`. The agent
    /// host does not answer, or the load waited too long for its place behind other loads.
    Unavailable,
}

/// The cache timings. They are constants in the first version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRouteSettings {
    /// How long an entry is fresh, and how often the refresh task loads the entries again.
    pub refresh: Duration,
    /// How long an entry stays usable when the loads fail.
    pub max_stale: Duration,
    /// How long an entry that no lookup reads stays before the refresh drops it.
    pub idle_evict: Duration,
    /// How long one lookup waits for a load, and how long one load waits for the agent host. For one
    /// load, the agent host calls IAM two times and reads its database.
    pub load_timeout: Duration,
    /// How long the cache waits after a failed load of an org before it loads that org again.
    pub failure_pause: Duration,
}

impl Default for AgentRouteSettings {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(30),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(3600),
            load_timeout: Duration::from_millis(3000),
            failure_pause: Duration::from_secs(5),
        }
    }
}

struct Entry {
    routes: Arc<OrgAgentRoutes>,
    /// The time before the call of the load.
    loaded_at: Instant,
    last_read: Instant,
}

/// The result of one load: the routes, or `None` after a failure.
type Load = Shared<BoxFuture<'static, Option<Arc<OrgAgentRoutes>>>>;

struct Inner {
    source: Arc<dyn AgentRouteSource>,
    settings: AgentRouteSettings,
    entries: Mutex<HashMap<Uuid, Entry>>,
    /// The running load of each org.
    loads: Mutex<HashMap<Uuid, Load>>,
    /// The orgs whose last load failed, with the end of the pause.
    failed: Mutex<HashMap<Uuid, Instant>>,
    /// It is never closed.
    permits: Semaphore,
    /// It tells the open streams that a load changed the routes of an org, or that an entry went away.
    changes: watch::Sender<()>,
    /// The agent host answered `UNIMPLEMENTED`, and the log says so. The next good answer clears it.
    unsupported: AtomicBool,
}

/// The routes of the external agents of each org.
pub struct AgentRouteCache {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Set each series to 0, so that a rate query works from the first scrape.
fn prime_metrics() {
    for result in RESULTS {
        counter!(names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, "result" => result).increment(0);
    }
    gauge!(names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS).set(0.0);
}

/// Insert `value`. A map with [`MAX_ORGS`] other entries loses the entry with the smallest `age` first.
/// `true` when it lost one.
fn insert_bounded<V>(map: &mut HashMap<Uuid, V>, org: Uuid, value: V, age: impl Fn(&V) -> Instant) -> bool {
    let mut lost = false;
    if map.len() >= MAX_ORGS && !map.contains_key(&org) {
        let oldest = map.iter().min_by_key(|(_, v)| age(v)).map(|(org, _)| *org);
        lost = oldest.and_then(|org| map.remove(&org)).is_some();
    }
    map.insert(org, value);
    lost
}

/// Removes the load of `org` when it ends, also after a panic of the source.
struct Unlist<'a> {
    inner: &'a Inner,
    org: Uuid,
}

impl Drop for Unlist<'_> {
    fn drop(&mut self) {
        lock(&self.inner.loads).remove(&self.org);
    }
}

impl Inner {
    /// Join the running load of `org`, or start one.
    fn load(self: &Arc<Self>, org: Uuid) -> Load {
        let mut loads = lock(&self.loads);
        if let Some(running) = loads.get(&org) {
            return running.clone();
        }
        let this = Arc::clone(self);
        // The task cannot remove itself from `loads` before the insert below: this function holds the lock.
        let task = tokio::spawn(async move { this.run_load(org).await });
        let load: Load = async move { task.await.unwrap_or(None) }.boxed().shared();
        loads.insert(org, load.clone());
        load
    }

    async fn run_load(self: Arc<Self>, org: Uuid) -> Option<Arc<OrgAgentRoutes>> {
        let _unlist = Unlist { inner: &self, org };
        let _permit = self.permits.acquire().await.ok()?;
        let started = Instant::now();
        let result = match tokio::time::timeout(self.settings.load_timeout, self.source.routes(org)).await {
            Ok(Ok(routes)) => {
                let routes = Arc::new(routes);
                let mut entries = lock(&self.entries);
                let last_read = entries.get(&org).map_or(started, |e| e.last_read);
                let changed = entries.get(&org).is_some_and(|e| !e.routes.same_for_streams(&routes));
                let entry = Entry {
                    routes: Arc::clone(&routes),
                    loaded_at: started,
                    last_read,
                };
                let lost = insert_bounded(&mut entries, org, entry, |e| e.last_read);
                drop(entries);
                if changed || lost {
                    self.changes.send_replace(());
                }
                Ok(routes)
            }
            Ok(Err(e)) => {
                let kind = match e {
                    AgentSourceError::Unavailable(_) => "unavailable",
                    AgentSourceError::Unresolved => "unresolved",
                    AgentSourceError::Decode(_) => "decode",
                    AgentSourceError::Unsupported => "unsupported",
                };
                // The text of the error is a gRPC code or a fixed text of this crate.
                Err((kind, e.to_string()))
            }
            Err(_) => Err(("timeout", "the agent host gave no answer in time".to_owned())),
        };
        counter!(names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, "result" => result.as_ref().map_or_else(|(kind, _)| *kind, |_| "ok")).increment(1);
        match result {
            Ok(routes) => {
                self.unsupported.store(false, Ordering::SeqCst);
                lock(&self.failed).remove(&org);
                Some(routes)
            }
            // The gateway made no call, so a pause protects nothing. The name lookup writes the log line.
            Err(("unresolved", _)) => None,
            Err((kind, cause)) => {
                insert_bounded(&mut lock(&self.failed), org, Instant::now() + self.settings.failure_pause, |until| *until);
                if kind != "unsupported" {
                    tracing::warn!(%org, kind, cause, "the agent routes could not be loaded");
                    return None;
                }
                // One line for the state, not one for each load.
                if !self.unsupported.swap(true, Ordering::SeqCst) {
                    tracing::warn!("the agent host does not serve AgentRouteService: it is older than this gateway. The agent registry is unavailable until the agent host is upgraded");
                }
                None
            }
        }
    }

    /// One refresh pass: drop the idle entries, load the others again, report the oldest age.
    async fn refresh_pass(self: &Arc<Self>) {
        let keep: Vec<Uuid> = {
            let mut entries = lock(&self.entries);
            entries.retain(|_, e| e.last_read.elapsed() < self.settings.idle_evict);
            let mut failed = lock(&self.failed);
            let now = Instant::now();
            failed.retain(|org, until| now < *until || entries.contains_key(org));
            entries.keys().filter(|org| failed.get(org).is_none_or(|until| now >= *until)).copied().collect()
        };
        futures::stream::iter(keep)
            .for_each_concurrent(REFRESH_CONCURRENCY, |org| async move {
                // After a failure the old entry stays. A lookup serves it while it is young enough.
                let _ = self.load(org).await;
            })
            .await;
        // Also an entry that is too old to serve: in a long outage the age goes on.
        let oldest = lock(&self.entries).values().map(|e| e.loaded_at.elapsed()).max();
        gauge!(names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS).set(oldest.unwrap_or_default().as_secs_f64());
    }
}

impl AgentRouteCache {
    #[must_use]
    pub fn new(source: Arc<dyn AgentRouteSource>, settings: AgentRouteSettings) -> Arc<Self> {
        prime_metrics();
        Arc::new(Self {
            inner: Arc::new(Inner {
                source,
                settings,
                entries: Mutex::default(),
                loads: Mutex::default(),
                failed: Mutex::default(),
                permits: Semaphore::new(MAX_LOADS),
                changes: watch::Sender::new(()),
                unsupported: AtomicBool::new(false),
            }),
        })
    }

    /// The routes of all external agents of `org`.
    ///
    /// # Errors
    ///
    /// [`AgentRegistryUnavailable`] when the load fails or takes too long, and no entry younger than
    /// `max_stale` exists.
    pub async fn org(&self, org: Uuid) -> Result<Arc<OrgAgentRoutes>, AgentRegistryUnavailable> {
        let inner = &self.inner;
        if let Some(routes) = self.cached(org, inner.settings.refresh) {
            return Ok(routes);
        }
        let paused_until = lock(&inner.failed).get(&org).copied();
        if let Some(until) = paused_until {
            let old = self.cached(org, inner.settings.max_stale);
            if Instant::now() < until {
                return old.ok_or(AgentRegistryUnavailable);
            }
            if let Some(routes) = old {
                // The load runs in its own task. This lookup does not wait for it.
                drop(inner.load(org));
                return Ok(routes);
            }
        }
        if let Ok(Some(routes)) = tokio::time::timeout(inner.settings.load_timeout, inner.load(org)).await {
            return Ok(routes);
        }
        self.cached(org, inner.settings.max_stale).ok_or(AgentRegistryUnavailable)
    }

    /// The route with `label` in `org`. The lookup ignores case. `None` means that the registry
    /// answered and has no such agent. The caller must still check [`AgentRoute::permits`].
    ///
    /// # Errors
    ///
    /// As [`AgentRouteCache::org`].
    pub async fn route(&self, org: Uuid, label: &str) -> Result<Option<Arc<AgentRoute>>, AgentRegistryUnavailable> {
        Ok(self.org(org).await?.get(label).cloned())
    }

    /// Wait until an open stream of `route` must end. `route` is the value that [`AgentRouteCache::route`] gave.
    ///
    /// The refresh task loads the entry, so the wait normally costs no call to the agent host. A refresh over many
    /// slow orgs can come too late. So the stream loads an entry that is too old itself, one time, before it ends. All
    /// streams of the org share that load. The stream waits `load_timeout` at most, with the wait for a place. The wait counts as a read of the
    /// entry, so an org with an open stream does not become idle.
    pub async fn ended(&self, org: Uuid, route: &AgentRoute) -> RouteEnd {
        let inner = &self.inner;
        let mut changes = inner.changes.subscribe();
        loop {
            // Before the read of the entry, so that no change is lost between the read and the wait.
            changes.borrow_and_update();
            let entry = lock(&inner.entries).get_mut(&org).map(|entry| {
                entry.last_read = Instant::now();
                // A reseal changes the blob of the credential and not the route generation, so it ends no stream.
                let same = entry.routes.get(&route.label).is_some_and(|r| r.agent_id == route.agent_id && r.generation == route.generation);
                (same, entry.loaded_at + inner.settings.max_stale)
            });
            match entry {
                Some((false, _)) => return RouteEnd::Changed,
                Some((true, expires)) if Instant::now() < expires => {
                    tokio::select! {
                        _ = changes.changed() => {}
                        () = tokio::time::sleep_until(expires) => {}
                    }
                }
                // The entry is too old, or the cache was full and dropped it. Without an entry, no refresh shows a
                // change. The next turn of the loop looks at the new entry.
                Some((true, _)) | None => {
                    if self.org(org).await.is_err() {
                        return RouteEnd::Unavailable;
                    }
                }
            }
        }
    }

    /// The entry of `org` when it is younger than `limit`. It counts as a read of the entry, also when the
    /// entry is too old.
    fn cached(&self, org: Uuid, limit: Duration) -> Option<Arc<OrgAgentRoutes>> {
        let mut entries = lock(&self.inner.entries);
        let entry = entries.get_mut(&org)?;
        entry.last_read = Instant::now();
        (entry.loaded_at.elapsed() < limit).then(|| Arc::clone(&entry.routes))
    }

    /// Load the entries again every `refresh` and drop the idle ones, until `shutdown` changes or its
    /// sender is dropped.
    pub async fn run_refresh(&self, mut shutdown: watch::Receiver<()>) {
        let period = self.inner.settings.refresh;
        let mut ticker = tokio::time::interval_at(Instant::now() + period, period);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                // The pass is in this future, so the shutdown does not wait for a slow agent host.
                () = async {
                    ticker.tick().await;
                    self.inner.refresh_pass().await;
                } => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    use metrics_util::debugging::DebuggingRecorder;

    use super::*;
    use crate::domain::agent_routes::{AgentProtocol, CredentialResult, EntryPath};
    use crate::test_support::{counter as counter_value, gauge as gauge_value};

    const ORG: Uuid = Uuid::from_u128(0xa1);
    const OTHER: Uuid = Uuid::from_u128(0xb2);

    /// Move the paused clock of tokio.
    async fn advance(secs: u64) {
        tokio::time::advance(Duration::from_secs(secs)).await;
    }

    async fn advance_ms(ms: u64) {
        tokio::time::advance(Duration::from_millis(ms)).await;
    }

    #[derive(Clone)]
    enum Mode {
        /// Serve these labels.
        Serve(Vec<&'static str>),
        Fail(AgentSourceError),
        Hang,
        Panic,
        /// Serve this one route.
        One(Box<AgentRoute>),
    }

    struct FakeSource {
        mode: Mutex<Mode>,
        calls: AtomicUsize,
        delay: Duration,
    }

    impl FakeSource {
        fn set(&self, mode: Mode) {
            *self.mode.lock().unwrap() = mode;
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl AgentRouteSource for FakeSource {
        async fn routes(&self, _org: Uuid) -> Result<OrgAgentRoutes, AgentSourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            let mode = self.mode.lock().unwrap().clone();
            match mode {
                Mode::Serve(labels) => {
                    let mut routes = OrgAgentRoutes::default();
                    for label in labels {
                        assert!(routes.insert(AgentRoute {
                            agent_id: Uuid::from_u128(1),
                            label: label.to_owned(),
                            description: String::new(),
                            url: "https://agent.example.test/".to_owned(),
                            protocol: AgentProtocol::AgUi,
                            protocol_version: String::new(),
                            generation: 1,
                            entry_paths: BTreeSet::from([EntryPath::Interactive]),
                            allow_system_messages: false,
                            sealed_credential: None,
                            credential_result: CredentialResult::NotKnown,
                        }));
                    }
                    Ok(routes)
                }
                Mode::One(route) => {
                    let mut routes = OrgAgentRoutes::default();
                    assert!(routes.insert(*route));
                    Ok(routes)
                }
                Mode::Fail(e) => Err(e),
                Mode::Hang => std::future::pending().await,
                Mode::Panic => panic!("a test panic of the source"),
            }
        }
    }

    fn down() -> Mode {
        Mode::Fail(AgentSourceError::Unavailable("down".to_owned()))
    }

    fn setup_with(delay: Duration) -> (Arc<AgentRouteCache>, Arc<FakeSource>) {
        let source = Arc::new(FakeSource {
            mode: Mutex::new(Mode::Serve(vec!["bot"])),
            calls: AtomicUsize::new(0),
            delay,
        });
        let cache = AgentRouteCache::new(Arc::clone(&source) as Arc<dyn AgentRouteSource>, AgentRouteSettings::default());
        (cache, source)
    }

    fn setup() -> (Arc<AgentRouteCache>, Arc<FakeSource>) {
        setup_with(Duration::ZERO)
    }

    #[test]
    fn the_defaults_are_the_values_of_the_spec() {
        let s = AgentRouteSettings::default();
        assert_eq!(
            (s.refresh, s.max_stale, s.idle_evict, s.load_timeout),
            (Duration::from_secs(30), Duration::from_secs(300), Duration::from_secs(3600), Duration::from_millis(3000))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_cache_has_a_maximum_and_drops_the_org_with_the_oldest_read() {
        let (cache, source) = setup();
        let org = |i: usize| Uuid::from_u128(i as u128 + 1);
        for i in 0..MAX_ORGS {
            cache.org(org(i)).await.expect("available");
            advance_ms(1).await;
        }
        cache.org(org(0)).await.expect("available");
        assert_eq!(source.calls(), MAX_ORGS);
        let changes = cache.inner.changes.subscribe();
        cache.org(org(MAX_ORGS)).await.expect("available");
        assert!(changes.has_changed().expect("open"), "an open stream of the dropped org must know it");
        assert_eq!(lock(&cache.inner.entries).len(), MAX_ORGS);
        cache.org(org(0)).await.expect("available");
        assert_eq!(source.calls(), MAX_ORGS + 1, "org 0 was read later than org 1");
        cache.org(org(1)).await.expect("available");
        assert_eq!(source.calls(), MAX_ORGS + 2, "org 1 is not in the cache");
        source.set(down());
        for i in 0..MAX_ORGS + 5 {
            let _ = cache.org(Uuid::from_u128(1 << 64 | i as u128)).await;
        }
        assert!(lock(&cache.inner.failed).len() <= MAX_ORGS);
    }

    /// SMA-1047: a credential result is not a change of the route. The cache holds the new value, and no
    /// open stream wakes.
    #[tokio::test(start_paused = true)]
    async fn a_new_credential_result_gives_no_change_signal() {
        let bot = |generation, credential_result| {
            Mode::One(Box::new(AgentRoute {
                agent_id: Uuid::from_u128(1),
                label: "bot".to_owned(),
                description: String::new(),
                url: "https://agent.example.test/".to_owned(),
                protocol: AgentProtocol::AgUi,
                protocol_version: String::new(),
                generation,
                entry_paths: BTreeSet::from([EntryPath::Interactive]),
                allow_system_messages: false,
                sealed_credential: None,
                credential_result,
            }))
        };
        let (cache, source) = setup();
        source.set(bot(1, CredentialResult::NotKnown));
        cache.route(ORG, "bot").await.expect("available").expect("a route");
        let changes = cache.inner.changes.subscribe();

        source.set(bot(1, CredentialResult::Refused));
        cache.inner.refresh_pass().await;
        assert!(!changes.has_changed().expect("open"), "a credential result wakes no stream");
        let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
        assert_eq!(route.credential_result, CredentialResult::Refused, "the cache has the new value");

        source.set(bot(2, CredentialResult::Refused));
        cache.inner.refresh_pass().await;
        assert!(changes.has_changed().expect("open"), "a new generation still wakes the streams");
    }

    /// An open stream is a read: its org stays in the cache, and the refresh shows a later change. The wait costs no
    /// load of its own.
    #[tokio::test(start_paused = true)]
    async fn an_open_stream_keeps_its_org_in_the_cache() {
        let (cache, source) = setup();
        let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
        let (_tx, rx) = watch::channel(());
        let refresh = Arc::clone(&cache);
        tokio::spawn(async move { refresh.run_refresh(rx).await });
        let started = Instant::now();
        assert!(tokio::time::timeout(Duration::from_secs(9010), cache.ended(ORG, &route)).await.is_err(), "nothing changed");
        assert_eq!(source.calls(), 1 + 300, "one load for each refresh");
        source.set(Mode::Serve(vec!["bot", "second"]));
        assert!(tokio::time::timeout(Duration::from_secs(100), cache.ended(ORG, &route)).await.is_err(), "a different agent changed");
        source.set(Mode::Serve(vec!["second"]));
        assert_eq!(cache.ended(ORG, &route).await, RouteEnd::Changed);
        assert!(started.elapsed() <= Duration::from_secs(9150), "{:?}", started.elapsed());
    }

    /// A refresh pass over many slow orgs comes too late to this org. The stream loads the org itself, one time.
    #[tokio::test(start_paused = true)]
    async fn an_entry_that_the_refresh_left_too_old_is_loaded_before_the_stream_ends() {
        // No refresh task runs here. That is a pass that never comes to the org.
        let (cache, source) = setup();
        let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
        let streams = futures::future::join_all((0..20).map(|_| cache.ended(ORG, &route)));
        assert!(tokio::time::timeout(Duration::from_secs(1000), streams).await.is_err(), "the agent host is up");
        assert_eq!(source.calls(), 1 + 3, "the streams of an org share one load in each 300 s");

        for (mode, end, millis) in [
            (Mode::Serve(vec![]), RouteEnd::Changed, 300_000),
            (down(), RouteEnd::Unavailable, 300_000),
            // The load timeout is the longest extra time.
            (Mode::Hang, RouteEnd::Unavailable, 303_000),
        ] {
            let (cache, source) = setup();
            let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
            let started = Instant::now();
            source.set(mode);
            assert_eq!(cache.ended(ORG, &route).await, end);
            assert_eq!((started.elapsed().as_millis() / 10, source.calls()), (millis / 10, 2));
        }
    }

    /// In the pause after a failed load, the stream makes no call.
    #[tokio::test(start_paused = true)]
    async fn an_old_entry_in_the_pause_after_a_failure_ends_the_stream_with_no_call() {
        let (cache, source) = setup();
        let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
        source.set(down());
        advance(298).await;
        cache.org(ORG).await.expect("served stale");
        assert_eq!(source.calls(), 2);
        source.set(Mode::Serve(vec!["bot"]));
        assert_eq!(cache.ended(ORG, &route).await, RouteEnd::Unavailable);
        assert_eq!(source.calls(), 2);
    }

    /// The cache is full and drops the org of an open stream. The stream loads it again.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_entry_does_not_hide_a_change_from_an_open_stream() {
        let (cache, source) = setup();
        let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
        let ended = cache.ended(ORG, &route);
        tokio::pin!(ended);
        assert!(futures::poll!(ended.as_mut()).is_pending());
        lock(&cache.inner.entries).remove(&ORG);
        source.set(Mode::Serve(vec![]));
        // An org that takes the place of a different one tells it to each stream.
        cache.inner.changes.send_replace(());
        assert_eq!(ended.await, RouteEnd::Changed);
        assert_eq!(source.calls(), 2);

        source.set(down());
        lock(&cache.inner.entries).remove(&ORG);
        assert_eq!(cache.ended(ORG, &route).await, RouteEnd::Unavailable, "no entry and no load");
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_lookup_loads_and_the_second_reads_the_cache() {
        let (cache, source) = setup();
        assert!(cache.route(ORG, "BOT").await.expect("available").is_some());
        assert!(cache.route(ORG, "other").await.expect("available").is_none(), "an unknown label is not an outage");
        assert_eq!(source.calls(), 1);
        cache.org(OTHER).await.expect("available");
        assert_eq!(source.calls(), 2, "each org has an entry of its own");
    }

    #[tokio::test(start_paused = true)]
    async fn a_disabled_agent_goes_away_after_one_refresh_period() {
        let (cache, source) = setup();
        cache.org(ORG).await.expect("available");
        source.set(Mode::Serve(vec![]));
        advance(29).await;
        assert!(cache.route(ORG, "bot").await.expect("available").is_some());
        advance(1).await;
        assert!(cache.route(ORG, "bot").await.expect("available").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_outage_serves_the_entry_until_the_maximum_stale_time() {
        for outage in [down(), Mode::Fail(AgentSourceError::Unsupported), Mode::Fail(AgentSourceError::Decode("x"))] {
            let (cache, source) = setup();
            cache.org(ORG).await.expect("available");
            source.set(outage);
            advance(299).await;
            assert!(cache.route(ORG, "bot").await.expect("served stale").is_some());
            advance(1).await;
            assert_eq!(cache.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
            source.set(Mode::Serve(vec!["bot"]));
            advance(5).await;
            assert!(cache.route(ORG, "bot").await.expect("available again").is_some());
        }
    }

    /// The entry holds instants of a monotonic clock, so a step of the wall clock cannot keep an entry in use. The
    /// type is the guard: this test does not compile with a `SystemTime`.
    #[tokio::test(start_paused = true)]
    async fn the_age_of_an_entry_does_not_depend_on_the_wall_clock() {
        let (cache, _) = setup();
        cache.org(ORG).await.expect("available");
        let entries = lock(&cache.inner.entries);
        let Entry { loaded_at, last_read, .. } = &entries[&ORG];
        let _: (&Instant, &Instant) = (loaded_at, last_read);
    }

    #[tokio::test(start_paused = true)]
    async fn an_org_with_no_entry_is_unavailable_and_not_unknown() {
        let (cache, source) = setup();
        for e in [
            AgentSourceError::Unavailable("down".to_owned()),
            AgentSourceError::Unresolved,
            AgentSourceError::Unsupported,
            AgentSourceError::Decode("x"),
        ] {
            source.set(Mode::Fail(e));
            assert_eq!(cache.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
            advance(5).await;
        }
        source.set(Mode::Panic);
        assert_eq!(cache.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
        source.set(Mode::Serve(vec!["bot"]));
        assert!(cache.route(ORG, "bot").await.is_ok(), "a panic does not block the next load");
    }

    #[tokio::test(start_paused = true)]
    async fn a_load_that_hangs_ends_after_3000_ms() {
        let (cache, source) = setup();
        source.set(Mode::Hang);
        let started = Instant::now();
        assert_eq!(cache.org(ORG).await, Err(AgentRegistryUnavailable));
        assert_eq!(started.elapsed().as_millis() / 10, 300);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_lookups_share_one_load_and_a_lost_waiter_does_not_cancel_it() {
        let (cache, source) = setup_with(Duration::from_millis(100));
        assert!(tokio::time::timeout(Duration::from_millis(10), cache.org(ORG)).await.is_err(), "the first waiter goes away");
        let results = futures::future::join_all((0..20).map(|_| cache.org(ORG))).await;
        assert!(results.iter().all(Result::is_ok));
        assert_eq!(source.calls(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_refresh_loads_a_read_entry_and_drops_an_idle_one() {
        let (cache, source) = setup();
        cache.org(ORG).await.expect("available");
        advance(3599).await;
        cache.inner.refresh_pass().await;
        assert_eq!(source.calls(), 2);
        advance(1).await;
        cache.inner.refresh_pass().await;
        assert_eq!(source.calls(), 2, "a refresh is not a read");
        assert!(lock(&cache.inner.entries).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_refresh_task_runs_each_period_and_stops_at_shutdown() {
        let (cache, source) = setup();
        cache.org(ORG).await.expect("available");
        let (tx, rx) = watch::channel(());
        let task = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.run_refresh(rx).await }
        });
        source.set(Mode::Serve(vec![]));
        advance(30).await;
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert_eq!(source.calls(), 2);
        tx.send(()).expect("the task listens");
        task.await.expect("a clean stop");
    }

    #[tokio::test(start_paused = true)]
    async fn the_shutdown_does_not_wait_for_a_slow_pass() {
        let (cache, source) = setup();
        cache.org(ORG).await.expect("available");
        source.set(Mode::Hang);
        let (tx, rx) = watch::channel(());
        let task = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.run_refresh(rx).await }
        });
        tokio::time::sleep(Duration::from_millis(30_100)).await;
        assert_eq!(source.calls(), 2, "the pass runs");
        let stopped = Instant::now();
        tx.send(()).expect("the task listens");
        task.await.expect("a clean stop");
        assert!(stopped.elapsed() < Duration::from_secs(1), "{:?}", stopped.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_failed_load_the_lookups_pause_the_loads_of_that_org() {
        let (cache, source) = setup();
        source.set(down());
        for _ in 0..1000 {
            assert!(cache.org(ORG).await.is_err());
        }
        assert_eq!(source.calls(), 1, "no entry");
        assert!(cache.org(OTHER).await.is_err());
        assert_eq!(source.calls(), 2, "the pause is for one org");
        source.set(Mode::Serve(vec!["bot"]));
        advance(5).await;
        assert!(cache.route(ORG, "bot").await.expect("available after the pause").is_some());

        source.set(down());
        advance(30).await;
        for _ in 0..1000 {
            assert!(cache.route(ORG, "bot").await.expect("the old entry").is_some());
        }
        assert_eq!(source.calls(), 4, "with an entry");
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_failed_load_a_lookup_gets_the_old_entry_with_no_wait() {
        let (cache, source) = setup();
        cache.org(ORG).await.expect("available");
        source.set(Mode::Hang);
        advance(30).await;
        cache.org(ORG).await.expect("the old entry, after the wait of the first lookup");
        let started = Instant::now();
        // 80 s, so many pauses end in this loop.
        for _ in 0..40 {
            let lookup = Instant::now();
            assert!(cache.route(ORG, "bot").await.expect("the old entry").is_some());
            assert_eq!(lookup.elapsed(), Duration::ZERO);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        assert!((8..=12).contains(&source.calls()), "one load of 3 s and one pause of 5 s in turn: {}", source.calls());
        // The limit of the entry holds.
        tokio::time::sleep(Duration::from_secs(270).saturating_sub(started.elapsed())).await;
        assert_eq!(cache.org(ORG).await, Err(AgentRegistryUnavailable));
        // The agent host is back, and the agent is disabled: the lookups see it after the pause.
        source.set(Mode::Serve(vec![]));
        tokio::time::sleep(Duration::from_secs(9)).await;
        assert!(cache.route(ORG, "bot").await.expect("available").is_none());
    }

    /// The gateway made no call, so there is nothing to protect. A lookup works when the name resolves.
    #[tokio::test(start_paused = true)]
    async fn an_unresolved_name_gives_no_pause_and_no_log_line_for_each_lookup() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::INFO);
        let (cache, source) = setup();
        source.set(Mode::Fail(AgentSourceError::Unresolved));
        assert!(cache.org(ORG).await.is_err());
        source.set(Mode::Serve(vec!["bot"]));
        assert!(cache.org(ORG).await.is_ok());
        assert_eq!(logs.text(), "", "the name lookup has a log line of its own");
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_line_of_a_failed_load_holds_the_cause() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let (cache, source) = setup();
        source.set(Mode::Fail(AgentSourceError::Unavailable("agent host PermissionDenied".to_owned())));
        assert!(cache.org(ORG).await.is_err());
        source.set(Mode::Fail(AgentSourceError::Decode("a label occurs twice")));
        assert!(cache.org(OTHER).await.is_err());
        source.set(Mode::Hang);
        assert!(cache.org(Uuid::from_u128(3)).await.is_err());
        tokio::time::sleep(Duration::from_secs(1)).await;
        for cause in ["PermissionDenied", "a label occurs twice", "timeout"] {
            assert!(logs.text().contains(cause), "{cause}: {}", logs.text());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_agent_host_gives_one_log_line() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let (cache, source) = setup();
        source.set(Mode::Fail(AgentSourceError::Unsupported));
        for org in [ORG, OTHER, ORG] {
            assert!(cache.org(org).await.is_err());
            advance(30).await;
        }
        assert_eq!(logs.text().matches("does not serve AgentRouteService").count(), 1, "{}", logs.text());
        // A good answer ends the state, so a later one gets a line again.
        source.set(Mode::Serve(vec![]));
        cache.org(ORG).await.expect("available");
        source.set(Mode::Fail(AgentSourceError::Unsupported));
        assert!(cache.org(OTHER).await.is_err());
        assert_eq!(logs.text().matches("does not serve AgentRouteService").count(), 2);
    }

    #[test]
    fn the_metrics_count_each_load_and_show_the_oldest_age() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let loads = |result| counter_value(&snapshotter, names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, &[("result", result)]);
        let age = || gauge_value(&snapshotter, names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS, &[]);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
        metrics::with_local_recorder(&recorder, || {
            let (cache, source) = setup();
            assert_eq!(loads("timeout"), Some(0), "primed");
            rt.block_on(cache.org(ORG)).expect("available");
            assert_eq!(loads("ok"), Some(1));
            source.set(down());
            rt.block_on(advance(60));
            rt.block_on(cache.inner.refresh_pass());
            assert_eq!(age(), Some(60.0));
            rt.block_on(advance(5));
            // Each snapshot clears the counters, so this one shows only the next load.
            rt.block_on(cache.inner.refresh_pass());
            assert_eq!(loads("unavailable"), Some(1));
            rt.block_on(advance(235));
            rt.block_on(cache.inner.refresh_pass());
            assert_eq!(age(), Some(300.0));
            // An outage of some hours: a lookup that fails keeps the entry, so the gauge does not go back to 0.
            for _ in 0..3 {
                rt.block_on(advance(3000));
                assert!(rt.block_on(cache.org(ORG)).is_err());
                rt.block_on(cache.inner.refresh_pass());
            }
            assert_eq!(age(), Some(9300.0));
        });
    }
}
