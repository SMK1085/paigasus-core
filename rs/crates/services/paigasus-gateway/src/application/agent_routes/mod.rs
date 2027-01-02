// SPDX-License-Identifier: Apache-2.0

//! The cache of the routes of the external agents (SMA-1063, SMA-1175), one entry for each organization.
//! Only the organization of an authenticated caller must become a key.
//!
//! - The first lookup of an org loads its entry. After that, the cache follows the change feed of the agent
//!   host: one call each `refresh` names the orgs whose routes changed, for any number of orgs in memory. The
//!   number of calls does not grow with the orgs.
//! - A complete read of the feed proves that each entry with no change is current. This is one fact for the
//!   whole cache (`verified_at`), not one for each entry.
//! - A changed org is loaded again through the reload queue (`queue.rs`). Until then its entry is frozen: it
//!   serves for the rest of its `max_stale`, and a good read of the feed does not make that time longer.
//! - After a reset of the change numbers, for example a restore of the database of the agent host, nobody knows
//!   what changed. So each entry is frozen and loaded again. A pull finds a reset, and so does a load whose head
//!   number is below the cursor of its start.
//! - An agent host with no change feed is polled: each entry is loaded again when it is older than `refresh`.
//! - Each `repair_period`, the queue loads the oldest entry again. So a change with no number, for example with SQL
//!   by hand, does not stay hidden.
//! - An entry is usable for `max_stale` after the last time at which the gateway knew that it was current.
//!   After that time, and for an org with no entry, the lookup gives [`AgentRegistryUnavailable`]. There is no
//!   open mode.
//! - A lookup never starts a load for an org that has an entry. So an outage, and the time after it, give no
//!   load for each lookup.
//! - All waiters of one org share one first load. The load runs in a task of its own, so a waiter that goes
//!   away does not cancel it. Each waiter waits at most `load_timeout`. This time includes the wait for one of
//!   the [`FIRST_LOAD_PLACES`], so a lookup can also fail while the agent host answers.
//! - Each age starts before the call, not after it. So the time that the call took does not make the limits
//!   longer.
//! - The cache reads a monotonic clock only. A wall clock can step back, and an entry would then stay in
//!   use for longer than `max_stale`.
//! - An open stream waits in [`AgentRouteCache::ended`] for the end of its route (SMA-1043).
//!
//! A log line holds the org id and the cause as a gRPC code or a fixed text. It never holds a URL, an address,
//! a credential or a text of the agent host.

mod queue;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use metrics::{counter, gauge};
use paigasus_observability::names;
use tokio::sync::{Notify, Semaphore, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::domain::agent_routes::{AgentRoute, AgentRouteSource, AgentSourceError, OrgAgentRoutes, OrgRouteLoad, RouteCursor};

/// How many first loads run at the same time. The reload queue has places of its own, so a mass change does not
/// stop a new org. When very many orgs make their first call at the same time, a lookup can wait too long.
const FIRST_LOAD_PLACES: usize = 4;

/// The most organizations in the cache. A caller with a role at Root can name each org. At the maximum, a new
/// org takes the place of the org whose last read is the oldest.
const MAX_ORGS: usize = 10_000;

/// The values of the label `result` of `gateway_agent_route_loads_total`.
const LOAD_RESULTS: [&str; 6] = ["ok", "unavailable", "unresolved", "unsupported", "decode", "timeout"];

/// The values of the label `result` of `gateway_agent_route_pulls_total`.
const PULL_RESULTS: [&str; 8] = ["ok", "reset", "stale", "unavailable", "unresolved", "unsupported", "decode", "timeout"];

/// The routes of an org could not be read now, and no entry is young enough. The gateway answers 503
/// `agent-registry-unavailable`, never 404. The error holds no detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the agent registry is unavailable")]
pub struct AgentRegistryUnavailable;

/// Why an open stream of a route must end (spec SMA-1175 section 8.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteEnd {
    /// The agent is gone, disabled, or has a new `route_generation`.
    Changed,
    /// For `max_stale`, the gateway did not know that the entry is current, and one more wait of `load_timeout`
    /// did not help. The agent host does not answer, or the org waited too long in the reload queue.
    Unavailable,
}

/// The cache timings. They are constants in the first version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRouteSettings {
    /// How often the pull task reads the change feed, and the age at which an entry that the feed does not cover is
    /// loaded again.
    pub refresh: Duration,
    /// How long an entry stays usable after the last time at which the gateway knew that it was current.
    pub max_stale: Duration,
    /// How long an entry that no lookup reads stays before the pull task drops it.
    pub idle_evict: Duration,
    /// How long one lookup waits, and how long one call waits for the agent host. For one load, the agent host
    /// calls IAM two times and reads its database.
    pub load_timeout: Duration,
    /// How long the cache waits after a failed load of an org before it loads that org again, and after a failed
    /// pull before a pull on request.
    pub failure_pause: Duration,
    /// How often the reload queue reads an entry again that has no change.
    pub repair_period: Duration,
    /// The shortest time between the starts of two pulls.
    pub pull_gap: Duration,
}

impl Default for AgentRouteSettings {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(30),
            max_stale: Duration::from_secs(300),
            idle_evict: Duration::from_secs(3600),
            load_timeout: Duration::from_millis(3000),
            failure_pause: Duration::from_secs(5),
            repair_period: Duration::from_secs(2),
            pull_gap: Duration::from_secs(1),
        }
    }
}

/// An event of the agent host: the routes of one org changed (spec SMA-1175 section 7). It is a hint that makes a
/// change fast. The feed gives the same fact later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteNotice {
    pub org: Uuid,
    pub epoch: String,
    pub seq: i64,
    pub route_seq: i64,
}

/// Who an event adapter tells of the route changes. The cache implements it.
pub trait RouteEventTarget: Send + Sync {
    /// An event. `true` when an entry must be loaded again because of it.
    fn notice(&self, notice: &RouteNotice) -> bool;

    /// Ask for a read of the change feed. It does not wait.
    fn request_pull(&self);
}

/// The highest numbers that a notice gave for an entry.
#[derive(Debug, Clone, Copy, Default)]
struct Named {
    /// Any change, also a reseal of a credential. It is never below `route_seq`.
    seq: i64,
    /// A change of a route.
    route_seq: i64,
}

impl Named {
    /// `true` when a number is higher now.
    fn raise(&mut self, seq: i64, route_seq: i64) -> bool {
        let before = (self.seq, self.route_seq);
        self.route_seq = self.route_seq.max(route_seq);
        self.seq = self.seq.max(seq).max(route_seq);
        before != (self.seq, self.route_seq)
    }
}

/// Who gives a change notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeFrom {
    Feed,
    Event,
}

struct Entry {
    routes: Arc<OrgAgentRoutes>,
    /// The epoch of the answer. Empty: the agent host has no change numbers.
    epoch: String,
    /// The head number of the snapshot of the answer.
    as_of: i64,
    /// The time before the call of the load.
    loaded_at: Instant,
    last_read: Instant,
    /// From the feed and from the events.
    named: Named,
    /// The part of `named` that the feed gave.
    fed: Named,
    /// When a row of the feed or an event last raised `named`.
    named_at: Option<Instant>,
    /// When an event last raised `named`. Not `named_at`: a row of the feed must not move the time that
    /// [`State::drop_unconfirmed`] reads.
    event_at: Option<Instant>,
    /// Set while the routes can be different from the registry: the time at which the gateway last knew that
    /// the entry was current.
    frozen_at: Option<Instant>,
    /// The number of the reload that runs for this entry. An older reload, from before the cache dropped the org and
    /// got it again, has a different number.
    reloading: Option<u64>,
    /// The reload queue does not start this entry before this time.
    paused_until: Option<Instant>,
    /// How many loads in a row failed, without the failures of the link: those say nothing about the org.
    failures: u32,
    /// The value of [`State::good_calls`] at the last load that failed as a failure of the link does. A good load
    /// clears it.
    link_failed_at: Option<u64>,
    /// It tells the waiting lookups that a reload stored an answer. It closes when the cache drops the entry.
    reloaded: watch::Sender<()>,
}

impl Entry {
    fn new(routes: Arc<OrgAgentRoutes>, started: Instant) -> Self {
        Self {
            routes,
            epoch: String::new(),
            as_of: 0,
            loaded_at: started,
            last_read: started,
            named: Named::default(),
            fed: Named::default(),
            named_at: None,
            event_at: None,
            frozen_at: None,
            reloading: None,
            paused_until: None,
            failures: 0,
            link_failed_at: None,
            reloaded: watch::Sender::new(()),
        }
    }

    /// The numbers of before do not compare with the next ones.
    fn forget_numbers(&mut self) {
        self.named = Named::default();
        self.fed = Named::default();
        self.named_at = None;
        self.event_at = None;
    }

    /// The next load will probably fail too, and a load that times out holds its place for its complete time. One
    /// failure is not sufficient: near the ceiling of the polled mode, the org needs its next load at once.
    fn hangs(&self) -> bool {
        self.failures >= 2
    }
}

/// What the gateway knows of the change feed.
#[derive(Default)]
struct Feed {
    cursor: Option<RouteCursor>,
    /// The start of the last complete read of the feed. It is the one liveness fact of the cache.
    verified_at: Option<Instant>,
    /// The agent host answered `UNIMPLEMENTED` to the last changes call, so the feed covers no entry. The log says so
    /// one time.
    polled: bool,
    /// How many resets the cache applied.
    resets: u64,
}

impl Feed {
    /// Does the feed name each change of `entry`?
    fn covers(&self, entry: &Entry) -> bool {
        !self.polled && self.has_epoch_of(entry)
    }

    fn has_epoch_of(&self, entry: &Entry) -> bool {
        !entry.epoch.is_empty() && self.cursor.as_ref().is_some_and(|c| c.epoch == entry.epoch)
    }

    /// The last time at which the gateway knew that `entry` was current. In the polled mode, the last good read of the
    /// feed still counts: it does not get newer, but what it proved stays true.
    fn current_at(&self, entry: &Entry) -> Instant {
        match (entry.frozen_at, self.verified_at) {
            (Some(frozen_at), _) => frozen_at,
            (None, Some(verified_at)) if self.has_epoch_of(entry) => verified_at.max(entry.loaded_at),
            _ => entry.loaded_at,
        }
    }
}

/// When the next pull can start (spec SMA-1175 section 8.8).
struct Pulls {
    /// Somebody asked for a pull that did not start yet.
    asked: bool,
    running: bool,
    /// No pull starts before this time. A waiter that comes earlier gets the result of the last pull.
    not_before: Instant,
}

/// What a load must know of its start.
struct LoadStart {
    at: Instant,
    /// The number of resets at that time.
    resets: u64,
    /// The cursor at that time. The agent host gave its number before the load, so the answer of the load cannot
    /// have a lower one, unless the head went back.
    cursor: Option<RouteCursor>,
}

/// The result of one first load: the routes, or `None` after a failure.
type Load = Shared<BoxFuture<'static, Option<Arc<OrgAgentRoutes>>>>;

/// One lock guards all of it, because the rules need one view of the entries and the cursor.
struct State {
    feed: Feed,
    pulls: Pulls,
    entries: HashMap<Uuid, Entry>,
    /// The running first load of each org.
    first_loads: HashMap<Uuid, Load>,
    /// The orgs whose first load failed, with the end of the pause.
    failed: HashMap<Uuid, Instant>,
    /// The reload queue starts no load before this time, because the link to the agent host failed.
    queue_paused_until: Option<Instant>,
    /// How many calls gave an answer, for the routes of an org or for the changes. Each one proves that the link works.
    good_calls: u64,
    /// The next repair read starts not sooner than this time.
    repair_at: Instant,
    /// The number of the last reload.
    last_reload: u64,
}

impl State {
    fn start_load(&self) -> LoadStart {
        LoadStart {
            at: Instant::now(),
            resets: self.feed.resets,
            cursor: self.feed.cursor.clone(),
        }
    }

    /// The change numbers of the cache are not the numbers of the agent host. A reset names no org, so each entry can
    /// be different from the registry. The caller sets the new cursor after this.
    fn reset(&mut self) {
        self.feed.resets += 1;
        for entry in self.entries.values_mut() {
            entry.frozen_at = Some(self.feed.current_at(entry));
            entry.forget_numbers();
        }
    }

    /// The end of a complete pass that started at `started` and read the feed to the number `head`. An event can have
    /// a number that the agent host never gave, or that a restore of its database took away. No load reaches such a
    /// number, so the entry would stay frozen. The feed is the truth: an entry with a number above the head gets the
    /// numbers of the feed back. An event that came after the start can be newer than the head, so its number stays.
    ///
    /// This clears no `frozen_at`: only a load proves that the entry is current, and a reset can have frozen it too.
    fn drop_unconfirmed(&mut self, head: i64, started: Instant) {
        for entry in self.entries.values_mut() {
            if entry.named.seq > head && entry.event_at.is_some_and(|at| at < started) {
                entry.named = entry.fed;
                entry.event_at = None;
            }
        }
    }

    /// A change notice for `org` with the epoch of the cursor: a row of the feed, or an event. `true` when the
    /// entry must be loaded again.
    fn name(&mut self, org: Uuid, seq: i64, route_seq: i64, from: NoticeFrom) -> bool {
        let Some(entry) = self.entries.get_mut(&org).filter(|e| self.feed.covers(e)) else {
            return false;
        };
        let raised = entry.named.raise(seq, route_seq);
        if raised {
            entry.named_at = Some(Instant::now());
        }
        match from {
            NoticeFrom::Feed => {
                entry.fed.raise(seq, route_seq);
            }
            NoticeFrom::Event if raised => entry.event_at = entry.named_at,
            NoticeFrom::Event => {}
        }
        if entry.as_of < entry.named.route_seq {
            entry.frozen_at = Some(self.feed.current_at(entry));
        }
        entry.as_of < entry.named.seq
    }
}

/// What a lookup does now.
enum LookUp {
    Answer(Result<Arc<OrgAgentRoutes>, AgentRegistryUnavailable>),
    FirstLoad(Load),
    /// Look again after this signal: a reload of the org, or the end of a pull.
    Wait(watch::Receiver<()>),
}

struct Inner {
    source: Arc<dyn AgentRouteSource>,
    settings: AgentRouteSettings,
    created_at: Instant,
    state: Mutex<State>,
    /// It is never closed.
    first_load_places: Semaphore,
    /// It tells the open streams that a load changed the routes of an org, or that an entry went away.
    changes: watch::Sender<()>,
    /// It wakes the reload queue.
    work: Notify,
    /// It wakes the pull task after a request.
    pull_asked: Notify,
    /// It tells the waiting lookups that a pull ended.
    pull_ended: watch::Sender<()>,
    /// The agent host answered `UNIMPLEMENTED` to a load, and the log says so. The next good answer clears it.
    unsupported: AtomicBool,
    /// The link failed for a reload, and the log says so. The next good reload clears it.
    reloads_refused: AtomicBool,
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
    for result in LOAD_RESULTS {
        counter!(names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, "result" => result).increment(0);
    }
    for result in PULL_RESULTS {
        counter!(names::GATEWAY_AGENT_ROUTE_PULLS_TOTAL, "result" => result).increment(0);
    }
    for kind in ["route", "polled", "reseal"] {
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => kind).set(0.0);
    }
    gauge!(names::GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS).set(0.0);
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

/// A failed call: the value of the label `result`, and the cause for the log. The cause is a gRPC code or a fixed
/// text of this crate.
struct Failure {
    kind: &'static str,
    cause: String,
    /// The link to the agent host does not work, so a call for a different org would fail too. The agent host gives the
    /// same codes for one org, for example when IAM refuses it, so the reload queue also looks at the other calls.
    link: bool,
}

impl Failure {
    fn new(kind: &'static str, cause: &str) -> Self {
        Self {
            kind,
            cause: cause.to_owned(),
            link: false,
        }
    }

    fn timeout() -> Self {
        AgentSourceError::Timeout.into()
    }
}

impl From<AgentSourceError> for Failure {
    fn from(e: AgentSourceError) -> Self {
        let kind = match e {
            AgentSourceError::Unavailable(_) | AgentSourceError::Rejected(_) => "unavailable",
            AgentSourceError::Timeout => "timeout",
            AgentSourceError::Unresolved => "unresolved",
            AgentSourceError::Decode(_) => "decode",
            AgentSourceError::Unsupported => "unsupported",
        };
        let link = matches!(e, AgentSourceError::Unavailable(_) | AgentSourceError::Unresolved);
        Self { kind, cause: e.to_string(), link }
    }
}

/// Removes the first load of `org` when it ends, also after a panic of the source.
struct Unlist<'a> {
    inner: &'a Inner,
    org: Uuid,
}

impl Drop for Unlist<'_> {
    fn drop(&mut self) {
        lock(&self.inner.state).first_loads.remove(&self.org);
    }
}

impl Inner {
    /// What a lookup of `org` does now (spec SMA-1175 section 8.5). It counts as a read of the entry, also when
    /// the entry is too old.
    fn look_up(self: &Arc<Self>, org: Uuid) -> LookUp {
        let now = Instant::now();
        let state = &mut *lock(&self.state);
        let Some(entry) = state.entries.get_mut(&org) else {
            return self.first_load(state, org, now);
        };
        entry.last_read = now;
        if entry.frozen_at.is_some() {
            return LookUp::Wait(entry.reloaded.subscribe());
        }
        if now < state.feed.current_at(entry) + self.settings.max_stale {
            return LookUp::Answer(Ok(Arc::clone(&entry.routes)));
        }
        if !state.feed.covers(entry) {
            return LookUp::Wait(entry.reloaded.subscribe());
        }
        // One good pull makes the entry usable again, so no load is necessary.
        if !state.pulls.running {
            if now < state.pulls.not_before {
                return LookUp::Answer(Err(AgentRegistryUnavailable));
            }
            self.ask_pull(state);
        }
        LookUp::Wait(self.pull_ended.subscribe())
    }

    /// The entry of `org` while it is usable, frozen or not.
    fn usable(&self, org: Uuid) -> Option<Arc<OrgAgentRoutes>> {
        let state = lock(&self.state);
        let entry = state.entries.get(&org)?;
        (Instant::now() < state.feed.current_at(entry) + self.settings.max_stale).then(|| Arc::clone(&entry.routes))
    }

    /// Join the running first load of `org`, or start one. In the pause after a failed one, the lookup fails.
    fn first_load(self: &Arc<Self>, state: &mut State, org: Uuid, now: Instant) -> LookUp {
        if let Some(running) = state.first_loads.get(&org) {
            return LookUp::FirstLoad(running.clone());
        }
        if state.failed.get(&org).is_some_and(|until| now < *until) {
            return LookUp::Answer(Err(AgentRegistryUnavailable));
        }
        let this = Arc::clone(self);
        // The task cannot remove itself from `first_loads` before the insert below: the caller holds the lock.
        let task = tokio::spawn(async move { this.run_first_load(org).await });
        let load: Load = async move { task.await.unwrap_or(None) }.boxed().shared();
        state.first_loads.insert(org, load.clone());
        LookUp::FirstLoad(load)
    }

    async fn run_first_load(self: Arc<Self>, org: Uuid) -> Option<Arc<OrgAgentRoutes>> {
        let _unlist = Unlist { inner: &self, org };
        let _place = self.first_load_places.acquire().await.ok()?;
        let start = lock(&self.state).start_load();
        match self.fetch(org).await {
            Ok(load) => {
                let routes = Arc::new(load.routes);
                self.store(&mut lock(&self.state), org, &routes, load.epoch, load.as_of_seq, start);
                Some(routes)
            }
            // The gateway made no call, so a pause protects nothing.
            Err(Failure { kind: "unresolved", .. }) => None,
            Err(failure) => {
                self.log_failed_load(org, &failure);
                insert_bounded(&mut lock(&self.state).failed, org, Instant::now() + self.settings.failure_pause, |until| *until);
                None
            }
        }
    }

    /// Call the agent host for the routes of `org` and count the result. The caller writes the log line of a failure.
    async fn fetch(&self, org: Uuid) -> Result<OrgRouteLoad, Failure> {
        let result = match tokio::time::timeout(self.settings.load_timeout, self.source.routes(org)).await {
            Ok(answer) => answer.map_err(Failure::from),
            Err(_) => Err(Failure::timeout()),
        };
        counter!(names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, "result" => result.as_ref().map_or_else(|f| f.kind, |_| "ok")).increment(1);
        if result.is_ok() {
            lock(&self.state).good_calls += 1;
            self.unsupported.store(false, Ordering::SeqCst);
        }
        result
    }

    fn log_failed_load(&self, org: Uuid, failure: &Failure) {
        let Failure { kind, cause, .. } = failure;
        if *kind != "unsupported" {
            tracing::warn!(%org, kind, cause, "the agent routes could not be loaded");
        } else if !self.unsupported.swap(true, Ordering::SeqCst) {
            // One line for the state, not one for each load.
            tracing::warn!("the agent host does not serve AgentRouteService: it is older than this gateway. The agent registry is unavailable until the agent host is upgraded");
        }
    }

    /// The end of a good load (spec SMA-1175 section 8.4).
    ///
    /// The cursor must never be above the number of an entry that it covers, unless a notice named the change
    /// between them. So a load with a lower number moves the cursor back, and the next pull names the change.
    ///
    /// The number of a load that ran across a reset can be from before it, so that entry is frozen and loaded again.
    ///
    /// A number below the cursor of the start of the load is different: the head of the agent host went back, for
    /// example after a restore of its database. That is a reset. Without it, this load would lower the cursor to the
    /// new head, and the next pull would not see that the numbers are new. The cursor of now is not the measure: a
    /// pull can move it up while the load runs, and then a lower number is normal.
    fn store(&self, state: &mut State, org: Uuid, routes: &Arc<OrgAgentRoutes>, epoch: String, as_of: i64, start: LoadStart) {
        let mut ask_pull = false;
        let mut other_epoch = false;
        let across_reset = !epoch.is_empty() && start.resets != state.feed.resets;
        // After a reset that a pull or another load applied, the cursor of the start is from the old numbers.
        let head_went_back = !across_reset && start.cursor.as_ref().is_some_and(|c| !epoch.is_empty() && c.epoch == epoch && as_of < c.seq);
        if head_went_back {
            tracing::warn!(%org, head = as_of, "a load of agent routes gave a head number below the cursor of the gateway: each agent route is loaded again");
            state.reset();
            // The answer is from after the reset, so its entry is not frozen and its number is the new cursor.
            state.feed.cursor = Some(RouteCursor { epoch: epoch.clone(), seq: as_of });
            ask_pull = true;
        } else if !epoch.is_empty() {
            match &mut state.feed.cursor {
                None => state.feed.cursor = Some(RouteCursor { epoch: epoch.clone(), seq: as_of }),
                Some(cursor) if cursor.epoch != epoch => (other_epoch, ask_pull) = (true, true),
                Some(cursor) if as_of < cursor.seq => (cursor.seq, ask_pull) = (as_of, true),
                Some(_) => {}
            }
        }
        ask_pull |= across_reset;

        let mut wake_streams = false;
        if !state.entries.contains_key(&org) {
            wake_streams = insert_bounded(&mut state.entries, org, Entry::new(Arc::clone(routes), start.at), |e| e.last_read);
        }
        let Some(entry) = state.entries.get_mut(&org) else { return };
        // SMA-1047: a new credential result is stored, and it wakes no stream.
        wake_streams |= !entry.routes.same_for_streams(routes);
        if entry.routes != *routes {
            entry.routes = Arc::clone(routes);
        }
        let numbered = !epoch.is_empty() && !other_epoch;
        entry.epoch = epoch;
        let moved_forward = as_of > entry.as_of;
        entry.as_of = as_of;
        entry.loaded_at = start.at;
        entry.reloading = None;
        entry.failures = 0;
        entry.link_failed_at = None;
        if !numbered {
            // The numbers of two epochs do not compare.
            entry.forget_numbers();
        }
        let routes_are_behind = other_epoch || across_reset || as_of < entry.named.route_seq;
        entry.frozen_at = routes_are_behind.then(|| entry.frozen_at.unwrap_or(start.at));
        // An answer that is still behind must not make a loop. After a reset there is no loop: the next load starts
        // after it. An answer that moved the entry forward makes no loop either: an event can name a second change
        // while the load of the first one runs, and the next load gives that change. A load that started before the
        // notice says nothing about its number, so the next one starts at once. That one starts after the notice, so
        // there is one such reload for each raise of `named`. With a different epoch, `named_at` is clear: the notices
        // were for the old numbers, so the pause stays.
        let behind = other_epoch || as_of < entry.named.seq;
        let no_progress = other_epoch || !moved_forward;
        let before_notice = entry.named_at.is_some_and(|at| start.at < at);
        entry.paused_until = (behind && no_progress && !across_reset && !before_notice).then(|| Instant::now() + self.settings.failure_pause);
        entry.reloaded.send_replace(());

        if ask_pull {
            self.ask_pull(state);
        }
        if behind || across_reset || head_went_back {
            self.work.notify_one();
        }
        if wake_streams {
            self.changes.send_replace(());
        }
    }

    fn ask_pull(&self, state: &mut State) {
        state.pulls.asked = true;
        self.pull_asked.notify_one();
    }
}

impl AgentRouteCache {
    #[must_use]
    pub fn new(source: Arc<dyn AgentRouteSource>, settings: AgentRouteSettings) -> Arc<Self> {
        prime_metrics();
        let now = Instant::now();
        Arc::new(Self {
            inner: Arc::new(Inner {
                source,
                settings,
                created_at: now,
                state: Mutex::new(State {
                    feed: Feed::default(),
                    pulls: Pulls {
                        asked: false,
                        running: false,
                        not_before: now,
                    },
                    entries: HashMap::new(),
                    first_loads: HashMap::new(),
                    failed: HashMap::new(),
                    queue_paused_until: None,
                    good_calls: 0,
                    repair_at: now + settings.repair_period,
                    last_reload: 0,
                }),
                first_load_places: Semaphore::new(FIRST_LOAD_PLACES),
                changes: watch::Sender::new(()),
                work: Notify::new(),
                pull_asked: Notify::new(),
                pull_ended: watch::Sender::new(()),
                unsupported: AtomicBool::new(false),
                reloads_refused: AtomicBool::new(false),
            }),
        })
    }

    /// The routes of all external agents of `org`.
    ///
    /// For a changed org, the lookup waits for the reload, at most `load_timeout`. Then it gives the old entry
    /// while that is usable. It also waits for the reload of an entry that is too old and that the feed does not
    /// cover.
    ///
    /// # Errors
    ///
    /// [`AgentRegistryUnavailable`] when no usable entry exists and none comes in `load_timeout`.
    pub async fn org(&self, org: Uuid) -> Result<Arc<OrgAgentRoutes>, AgentRegistryUnavailable> {
        let inner = &self.inner;
        let deadline = Instant::now() + inner.settings.load_timeout;
        loop {
            let mut signal = match inner.look_up(org) {
                LookUp::Answer(answer) => return answer,
                LookUp::FirstLoad(load) => return tokio::time::timeout_at(deadline, load).await.ok().flatten().ok_or(AgentRegistryUnavailable),
                LookUp::Wait(signal) => signal,
            };
            // A closed channel means that the cache dropped the entry. The next turn sees that.
            if tokio::time::timeout_at(deadline, signal.changed()).await.is_err() {
                return inner.usable(org).ok_or(AgentRegistryUnavailable);
            }
        }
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
    /// The wait normally costs no call to the agent host. When the entry is no longer usable, the stream does what
    /// a lookup does, one time, before it ends: all streams of the cache share one pull, and the streams of a
    /// changed org wait for its reload. That wait is `load_timeout` at most. The wait counts as a read of the
    /// entry, so an org with an open stream does not become idle.
    pub async fn ended(&self, org: Uuid, route: &AgentRoute) -> RouteEnd {
        let inner = &self.inner;
        let mut changes = inner.changes.subscribe();
        loop {
            // Before the read of the entry, so that no change is lost between the read and the wait.
            changes.borrow_and_update();
            let entry = {
                let state = &mut *lock(&inner.state);
                state.entries.get_mut(&org).map(|entry| {
                    entry.last_read = Instant::now();
                    // A reseal changes the blob of the credential and not the route generation, so it ends no stream.
                    let same = entry.routes.get(&route.label).is_some_and(|r| r.agent_id == route.agent_id && r.generation == route.generation);
                    (same, state.feed.current_at(entry) + inner.settings.max_stale)
                })
            };
            match entry {
                Some((false, _)) => return RouteEnd::Changed,
                // A good pull moves the time, so the next turn of the loop reads it again.
                Some((true, expires)) if Instant::now() < expires => {
                    tokio::select! {
                        _ = changes.changed() => {}
                        () = tokio::time::sleep_until(expires) => {}
                    }
                }
                // The entry is too old, or the cache was full and dropped it. Without an entry, no notice shows a
                // change. The next turn of the loop looks at the new entry.
                Some((true, _)) | None => {
                    if self.org(org).await.is_err() {
                        return RouteEnd::Unavailable;
                    }
                }
            }
        }
    }

    /// An event of the agent host. It never moves the cursor and it proves nothing about the other orgs. An event
    /// with a different epoch only asks for a pull.
    ///
    /// `true` when the entry of the org must be loaded again.
    pub fn notice(&self, notice: &RouteNotice) -> bool {
        let inner = &self.inner;
        let state = &mut *lock(&inner.state);
        if state.feed.cursor.as_ref().is_none_or(|c| c.epoch != notice.epoch) {
            inner.ask_pull(state);
            return false;
        }
        let behind = state.name(notice.org, notice.seq, notice.route_seq, NoticeFrom::Event);
        if behind {
            inner.work.notify_one();
        }
        behind
    }

    /// Ask for a read of the change feed. It does not wait. The pull starts at the earliest permitted time.
    pub fn request_pull(&self) {
        self.inner.ask_pull(&mut lock(&self.inner.state));
    }

    /// Follow the change feed and load the changed orgs again, until `shutdown` changes or its sender is dropped.
    pub async fn run_refresh(&self, mut shutdown: watch::Receiver<()>) {
        // The two tasks and their calls are in this future, so the shutdown does not wait for a slow agent host.
        tokio::select! {
            _ = shutdown.changed() => {}
            () = self.inner.pull_task() => {}
            () = self.inner.reload_queue() => {}
        }
    }
}

impl RouteEventTarget for AgentRouteCache {
    fn notice(&self, notice: &RouteNotice) -> bool {
        AgentRouteCache::notice(self, notice)
    }

    fn request_pull(&self) {
        AgentRouteCache::request_pull(self);
    }
}
