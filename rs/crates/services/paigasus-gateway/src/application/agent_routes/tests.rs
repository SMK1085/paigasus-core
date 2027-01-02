// SPDX-License-Identifier: Apache-2.0

//! The tests use the paused clock of tokio, the real cache and a fake agent host with change numbers.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::sync::atomic::AtomicUsize;

use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use tokio::task::JoinHandle;

use super::*;
use crate::domain::agent_routes::{AgentProtocol, CredentialResult, EntryPath, OrgRouteChange, RouteChanges};

const ORG: Uuid = Uuid::from_u128(0xa1);
const OTHER: Uuid = Uuid::from_u128(0xb2);
const EPOCH: &str = "epoch-1";

fn nth(i: usize) -> Uuid {
    Uuid::from_u128(1 << 64 | i as u128)
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

// ---- The fake agent host --------------------------------------------------------------------------

#[derive(Clone)]
enum Mode {
    Up,
    Fail(AgentSourceError),
    Hang,
    Panic,
}

impl Mode {
    async fn apply(self) -> Result<(), AgentSourceError> {
        match self {
            Self::Up => Ok(()),
            Self::Fail(e) => Err(e),
            Self::Hang => std::future::pending().await,
            Self::Panic => panic!("a test panic of the source"),
        }
    }
}

fn down() -> Mode {
    Mode::Fail(AgentSourceError::Unavailable("down".to_owned()))
}

#[derive(Clone)]
struct OrgRow {
    labels: Vec<&'static str>,
    seq: i64,
    route_seq: i64,
    credential_result: CredentialResult,
}

impl OrgRow {
    /// The agent `bot` and no change.
    fn new() -> Self {
        Self {
            labels: vec!["bot"],
            seq: 0,
            route_seq: 0,
            credential_result: CredentialResult::NotKnown,
        }
    }
}

struct Registry {
    epoch: String,
    head: i64,
    /// An org with no row has the agent `bot` and no change.
    orgs: HashMap<Uuid, OrgRow>,
    answer_time: Duration,
    routes: Mode,
    /// Only for these orgs.
    org_routes: HashMap<Uuid, Mode>,
    changes: Mode,
    /// The next answers of the changes call, in place of the real ones.
    scripted: VecDeque<RouteChanges>,
}

struct FakeSource {
    registry: Mutex<Registry>,
    /// The `routes` answers of these orgs wait. The snapshot of such an answer is from before the wait.
    held: watch::Sender<HashSet<Uuid>>,
    routes_calls: Mutex<HashMap<Uuid, usize>>,
    changes_calls: AtomicUsize,
}

impl FakeSource {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        lock(&self.registry)
    }

    fn set_answer_time(&self, seconds: f64) {
        self.registry().answer_time = secs(seconds);
    }

    /// The mode of both calls.
    fn set(&self, mode: Mode) {
        let mut registry = self.registry();
        registry.routes = mode.clone();
        registry.changes = mode;
    }

    fn set_routes(&self, org: Uuid, mode: Mode) {
        self.registry().org_routes.insert(org, mode);
    }

    /// Commit a change of the routes of `org`. Give the notice of it.
    fn commit(&self, org: Uuid, labels: &[&'static str]) -> RouteNotice {
        self.write(org, Some(labels))
    }

    fn reseal(&self, org: Uuid) -> RouteNotice {
        self.write(org, None)
    }

    /// Change the routes of `org` with no change number, for example with SQL by hand.
    fn change_silently(&self, org: Uuid, labels: &[&'static str]) {
        let labels = labels.to_vec();
        self.registry().orgs.insert(org, OrgRow { labels, ..OrgRow::new() });
    }

    /// Store what a call showed about the credential of each agent of `org` (SMA-1047). As at the agent host,
    /// a new result gets a change number that is no change of the routes, and the stored result again gets
    /// none.
    fn report_credential(&self, org: Uuid, value: CredentialResult) -> Option<RouteNotice> {
        let stored = self.registry().orgs.get(&org).map_or(CredentialResult::NotKnown, |row| row.credential_result);
        (stored != value).then(|| {
            let notice = self.write(org, None);
            self.registry().orgs.entry(org).or_insert_with(OrgRow::new).credential_result = value;
            notice
        })
    }

    /// An agent host from before the change feed.
    fn be_old(&self) {
        let mut registry = self.registry();
        registry.epoch.clear();
        registry.changes = Mode::Fail(AgentSourceError::Unsupported);
    }

    fn upgrade(&self, head: i64) {
        let mut registry = self.registry();
        registry.epoch = EPOCH.to_owned();
        registry.head = head;
        registry.changes = Mode::Up;
    }

    fn write(&self, org: Uuid, labels: Option<&[&'static str]>) -> RouteNotice {
        let registry = &mut *self.registry();
        registry.head += 1;
        let row = registry.orgs.entry(org).or_insert_with(OrgRow::new);
        row.seq = registry.head;
        if let Some(labels) = labels {
            row.labels = labels.to_vec();
            row.route_seq = registry.head;
        }
        RouteNotice {
            org,
            epoch: registry.epoch.clone(),
            seq: row.seq,
            route_seq: row.route_seq,
        }
    }

    fn hold(&self, orgs: impl IntoIterator<Item = Uuid>) {
        self.held.send_modify(|held| held.extend(orgs));
    }

    fn release(&self, org: Uuid) {
        self.held.send_modify(|held| {
            held.remove(&org);
        });
    }

    fn open(&self) {
        self.held.send_modify(HashSet::clear);
    }

    /// The `routes` calls of all orgs.
    fn loads(&self) -> usize {
        lock(&self.routes_calls).values().sum()
    }

    fn loads_of(&self, org: Uuid) -> usize {
        lock(&self.routes_calls).get(&org).copied().unwrap_or_default()
    }

    fn pulls(&self) -> usize {
        self.changes_calls.load(Ordering::SeqCst)
    }
}

/// A time of zero must not cost a step of the clock.
async fn wait(time: Duration) {
    if !time.is_zero() {
        tokio::time::sleep(time).await;
    }
}

fn routes_of(row: &OrgRow) -> OrgAgentRoutes {
    let mut routes = OrgAgentRoutes::default();
    for label in &row.labels {
        assert!(routes.insert(AgentRoute {
            agent_id: Uuid::from_u128(1),
            label: (*label).to_owned(),
            description: String::new(),
            url: "https://agent.example.test/".to_owned(),
            protocol: AgentProtocol::AgUi,
            protocol_version: String::new(),
            generation: 1,
            entry_paths: BTreeSet::from([EntryPath::Interactive]),
            allow_system_messages: false,
            sealed_credential: None,
            credential_result: row.credential_result,
        }));
    }
    routes
}

#[async_trait::async_trait]
impl AgentRouteSource for FakeSource {
    async fn routes(&self, org: Uuid) -> Result<OrgRouteLoad, AgentSourceError> {
        *lock(&self.routes_calls).entry(org).or_default() += 1;
        let (mode, time, load) = {
            let registry = self.registry();
            let load = OrgRouteLoad {
                routes: routes_of(registry.orgs.get(&org).unwrap_or(&OrgRow::new())),
                epoch: registry.epoch.clone(),
                as_of_seq: registry.head,
            };
            (registry.org_routes.get(&org).unwrap_or(&registry.routes).clone(), registry.answer_time, load)
        };
        wait(time).await;
        let _ = self.held.subscribe().wait_for(|held| !held.contains(&org)).await;
        mode.apply().await?;
        Ok(load)
    }

    async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError> {
        self.changes_calls.fetch_add(1, Ordering::SeqCst);
        let (mode, time, answer) = {
            let registry = &mut *self.registry();
            let after = cursor.filter(|c| c.epoch == registry.epoch && c.seq <= registry.head).map(|c| c.seq);
            let changed = |row: &OrgRow| after.is_some_and(|after| row.seq > after);
            let answer = registry.scripted.pop_front().unwrap_or_else(|| RouteChanges {
                epoch: registry.epoch.clone(),
                next_seq: registry.head,
                changes: registry.orgs.iter().filter(|(_, row)| changed(row)).map(|(org, row)| change(*org, row.seq, row.route_seq)).collect(),
                complete: true,
                reset: after.is_none(),
            });
            (registry.changes.clone(), registry.answer_time, answer)
        };
        wait(time).await;
        mode.apply().await?;
        Ok(answer)
    }
}

fn change(org: Uuid, seq: i64, route_seq: i64) -> OrgRouteChange {
    OrgRouteChange { org, seq, route_seq }
}

// ---- The rig --------------------------------------------------------------------------------------

/// A cache with its background tasks. The first pull is done, and the answer time is 0.
struct Rig {
    cache: Arc<AgentRouteCache>,
    source: Arc<FakeSource>,
    /// The start of the first pull, so the pulls are at 30 s, 60 s and so on.
    started: Instant,
    stop: watch::Sender<()>,
    task: JoinHandle<()>,
}

/// A cache with no background task.
fn idle_cache() -> (Arc<AgentRouteCache>, Arc<FakeSource>) {
    idle_cache_with(AgentRouteSettings::default())
}

fn idle_cache_with(settings: AgentRouteSettings) -> (Arc<AgentRouteCache>, Arc<FakeSource>) {
    let source = Arc::new(FakeSource {
        registry: Mutex::new(Registry {
            epoch: EPOCH.to_owned(),
            head: 0,
            orgs: HashMap::new(),
            answer_time: Duration::ZERO,
            routes: Mode::Up,
            org_routes: HashMap::new(),
            changes: Mode::Up,
            scripted: VecDeque::new(),
        }),
        held: watch::Sender::new(HashSet::new()),
        routes_calls: Mutex::default(),
        changes_calls: AtomicUsize::new(0),
    });
    let cache = AgentRouteCache::new(Arc::clone(&source) as Arc<dyn AgentRouteSource>, settings);
    (cache, source)
}

fn start(cache: Arc<AgentRouteCache>, source: Arc<FakeSource>) -> Rig {
    let (stop, stopped) = watch::channel(());
    let task = tokio::spawn({
        let cache = Arc::clone(&cache);
        async move { cache.run_refresh(stopped).await }
    });
    Rig {
        cache,
        source,
        started: Instant::now(),
        stop,
        task,
    }
}

async fn rig() -> Rig {
    let (cache, source) = idle_cache();
    first_pull(start(cache, source)).await
}

/// For a test that counts the `routes` calls of the other rules.
fn without_repair() -> AgentRouteSettings {
    AgentRouteSettings {
        repair_period: secs(1e6),
        ..AgentRouteSettings::default()
    }
}

async fn rig_without_repair() -> Rig {
    let (cache, source) = idle_cache_with(without_repair());
    first_pull(start(cache, source)).await
}

/// The agent host has no change feed.
async fn rig_with_an_old_host() -> Rig {
    let (cache, source) = idle_cache();
    source.be_old();
    first_pull(start(cache, source)).await
}

async fn first_pull(rig: Rig) -> Rig {
    rig.until(0.01).await;
    rig
}

type Streams = JoinHandle<(Uuid, RouteEnd, Duration)>;

impl Rig {
    /// Sleep until `s` seconds after the first pull.
    async fn until(&self, s: f64) {
        tokio::time::sleep_until(self.started + secs(s)).await;
    }

    async fn has_bot(&self, org: Uuid) -> bool {
        self.cache.route(org, "bot").await.expect("available").is_some()
    }

    /// An open stream of the agent `bot`. The time of its end counts from the first pull.
    async fn stream(&self, org: Uuid) -> Streams {
        let route = self.cache.route(org, "bot").await.expect("available").expect("a route");
        let (cache, started) = (Arc::clone(&self.cache), self.started);
        tokio::spawn(async move {
            let end = cache.ended(org, &route).await;
            (org, end, started.elapsed())
        })
    }

    async fn streams(&self, orgs: impl IntoIterator<Item = Uuid>) -> Vec<Streams> {
        let mut streams = Vec::new();
        for org in orgs {
            streams.push(self.stream(org).await);
        }
        streams
    }

    fn cursor(&self) -> Option<i64> {
        lock(&self.cache.inner.state).feed.cursor.as_ref().map(|c| c.seq)
    }

    fn resets(&self) -> u64 {
        lock(&self.cache.inner.state).feed.resets
    }

    fn frozen(&self, org: Uuid) -> bool {
        self.frozen_at(org).is_some()
    }

    fn frozen_at(&self, org: Uuid) -> Option<Instant> {
        lock(&self.cache.inner.state).entries[&org].frozen_at
    }

    /// How many entries does the feed cover?
    fn covered(&self) -> usize {
        let state = lock(&self.cache.inner.state);
        state.entries.values().filter(|e| state.feed.covers(e)).count()
    }
}

/// Is `time` in the range, with some milliseconds for the steps of the timers?
fn between(time: Duration, from: f64, to: f64) -> bool {
    (secs(from)..=secs(to + 0.05)).contains(&time)
}

/// Record the metrics of this thread. Leaked, because the guard borrows the recorder.
fn record() -> (Snapshotter, metrics::LocalRecorderGuard<'static>) {
    let recorder = Box::leak(Box::new(DebuggingRecorder::new()));
    (recorder.snapshotter(), metrics::set_default_local_recorder(recorder))
}

/// The metrics since the last call, by the name and the value of the label (or an empty text).
struct Seen(HashMap<(String, String), f64>);

impl Seen {
    fn read(snapshotter: &Snapshotter) -> Self {
        let values = snapshotter.snapshot().into_vec().into_iter().filter_map(|(key, _, _, value)| {
            let key = key.key();
            let label = key.labels().next().map(|l| l.value().to_owned()).unwrap_or_default();
            let value = match value {
                DebugValue::Counter(n) => n as f64,
                DebugValue::Gauge(v) => v.into_inner(),
                DebugValue::Histogram(_) => return None,
            };
            Some(((key.name().to_owned(), label), value))
        });
        Self(values.collect())
    }

    fn get(&self, name: &str, label: &str) -> f64 {
        self.0.get(&(name.to_owned(), label.to_owned())).copied().unwrap_or_else(|| panic!("no value of {name} {label}"))
    }

    fn pulls(&self, result: &str) -> f64 {
        self.get(names::GATEWAY_AGENT_ROUTE_PULLS_TOTAL, result)
    }

    fn loads(&self, result: &str) -> f64 {
        self.get(names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL, result)
    }

    fn behind(&self, kind: &str) -> f64 {
        self.get(names::GATEWAY_AGENT_ROUTES_BEHIND, kind)
    }

    fn verified_age(&self) -> f64 {
        self.get(names::GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS, "")
    }

    fn oldest_age(&self) -> f64 {
        self.get(names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS, "")
    }
}

// ---- The first loads ------------------------------------------------------------------------------

#[test]
fn the_defaults_are_the_values_of_the_spec() {
    let s = AgentRouteSettings::default();
    assert_eq!(
        [s.refresh, s.max_stale, s.idle_evict, s.load_timeout, s.failure_pause, s.repair_period, s.pull_gap].map(|d| d.as_millis()),
        [30_000, 300_000, 3_600_000, 3000, 5000, 2000, 1000]
    );
}

#[tokio::test(start_paused = true)]
async fn the_first_lookup_loads_and_the_second_reads_the_cache() {
    let (cache, source) = idle_cache();
    assert!(cache.route(ORG, "BOT").await.expect("available").is_some());
    assert!(cache.route(ORG, "other").await.expect("available").is_none(), "an unknown label is not an outage");
    assert_eq!(source.loads(), 1);
    cache.org(OTHER).await.expect("available");
    assert_eq!(source.loads(), 2, "each org has an entry of its own");
}

#[tokio::test(start_paused = true)]
async fn the_cache_has_a_maximum_and_drops_the_org_with_the_oldest_read() {
    let (cache, source) = idle_cache();
    for i in 0..MAX_ORGS {
        cache.org(nth(i)).await.expect("available");
        tokio::time::advance(Duration::from_millis(1)).await;
    }
    cache.org(nth(0)).await.expect("available");
    assert_eq!(source.loads(), MAX_ORGS);
    let changes = cache.inner.changes.subscribe();
    cache.org(nth(MAX_ORGS)).await.expect("available");
    assert!(changes.has_changed().expect("open"), "an open stream of the dropped org must know it");
    assert_eq!(lock(&cache.inner.state).entries.len(), MAX_ORGS);
    cache.org(nth(0)).await.expect("available");
    assert_eq!(source.loads(), MAX_ORGS + 1, "org 0 was read later than org 1");
    cache.org(nth(1)).await.expect("available");
    assert_eq!(source.loads(), MAX_ORGS + 2, "org 1 is not in the cache");
    source.set(down());
    for i in 0..MAX_ORGS + 5 {
        let _ = cache.org(Uuid::from_u128(1 << 65 | i as u128)).await;
    }
    assert_eq!(lock(&cache.inner.state).failed.len(), MAX_ORGS);
}

#[tokio::test(start_paused = true)]
async fn an_org_with_no_entry_is_unavailable_and_not_unknown() {
    let (cache, source) = idle_cache();
    for e in [
        AgentSourceError::Unavailable("down".to_owned()),
        AgentSourceError::Unresolved,
        AgentSourceError::Unsupported,
        AgentSourceError::Decode("x"),
    ] {
        source.set(Mode::Fail(e));
        assert_eq!(cache.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
        tokio::time::advance(secs(5.0)).await;
    }
    source.set(Mode::Panic);
    assert_eq!(cache.route(ORG, "bot").await, Err(AgentRegistryUnavailable));
    source.set(Mode::Up);
    assert!(cache.route(ORG, "bot").await.is_ok(), "a panic does not block the next load");
}

#[tokio::test(start_paused = true)]
async fn a_load_that_hangs_ends_after_3000_ms() {
    let (cache, source) = idle_cache();
    source.set(Mode::Hang);
    let started = Instant::now();
    assert_eq!(cache.org(ORG).await, Err(AgentRegistryUnavailable));
    assert_eq!(started.elapsed().as_millis() / 10, 300);
}

#[tokio::test(start_paused = true)]
async fn concurrent_lookups_share_one_load_and_a_lost_waiter_does_not_cancel_it() {
    let (cache, source) = idle_cache();
    source.set_answer_time(0.1);
    assert!(tokio::time::timeout(Duration::from_millis(10), cache.org(ORG)).await.is_err(), "the first waiter goes away");
    let results = futures::future::join_all((0..20).map(|_| cache.org(ORG))).await;
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(source.loads(), 1);
}

#[tokio::test(start_paused = true)]
async fn after_a_failed_first_load_the_lookups_pause_the_loads_of_that_org() {
    let (cache, source) = idle_cache();
    source.set(down());
    for _ in 0..1000 {
        assert!(cache.org(ORG).await.is_err());
    }
    assert_eq!(source.loads(), 1);
    assert!(cache.org(OTHER).await.is_err());
    assert_eq!(source.loads(), 2, "the pause is for one org");
    source.set(Mode::Up);
    tokio::time::advance(secs(5.0)).await;
    assert!(cache.route(ORG, "bot").await.expect("available after the pause").is_some());
}

// ---- The pull -------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_quiet_cache_makes_one_changes_call_each_30_s_and_no_routes_call() {
    let rig = rig_without_repair().await;
    for i in 0..50 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    let (loads, pulls) = (rig.source.loads(), rig.source.pulls());
    rig.until(301.0).await;
    assert_eq!(rig.source.loads(), loads);
    assert!((10..=11).contains(&(rig.source.pulls() - pulls)), "{}", rig.source.pulls() - pulls);
}

#[tokio::test(start_paused = true)]
async fn the_first_load_sets_the_cursor() {
    let (cache, source) = idle_cache();
    source.commit(OTHER, &["bot"]);
    cache.org(ORG).await.expect("available");
    let cursor = lock(&cache.inner.state).feed.cursor.clone().expect("a cursor");
    assert_eq!((cursor.epoch.as_str(), cursor.seq), (EPOCH, 1));
    // The first pull then has a cursor, so it is no reset.
    source.commit(ORG, &[]);
    let rig = start(cache, source);
    rig.until(1.0).await;
    assert_eq!(rig.cursor(), Some(2));
    assert!(!rig.has_bot(ORG).await);
}

#[tokio::test(start_paused = true)]
async fn a_pull_with_no_cursor_sets_it_and_freezes_nothing() {
    let (snapshotter, _guard) = record();
    let (cache, source) = idle_cache();
    source.commit(ORG, &["bot"]);
    source.registry().epoch.clear();
    cache.org(ORG).await.expect("an entry with no epoch sets no cursor");
    source.registry().epoch = EPOCH.to_owned();
    assert!(lock(&cache.inner.state).feed.cursor.is_none());
    let rig = start(cache, source);
    rig.until(0.5).await;
    assert_eq!(rig.cursor(), Some(1));
    assert!(!rig.frozen(ORG));
    assert_eq!(rig.source.loads(), 1);
    assert_eq!(Seen::read(&snapshotter).pulls("ok"), 1.0);
}

/// A pull in the answer time of a first load: the load sets the cursor, and the reset answer for "no cursor" does not
/// move it over a change.
#[tokio::test(start_paused = true)]
async fn a_reset_answer_for_no_cursor_does_not_replace_the_cursor_of_a_load() {
    let (cache, source) = idle_cache();
    source.hold([ORG]);
    let lookup = tokio::spawn({
        let cache = Arc::clone(&cache);
        async move { cache.route(ORG, "bot").await }
    });
    tokio::time::sleep(secs(0.1)).await;
    source.commit(ORG, &[]);
    source.set_answer_time(1.0);
    let rig = start(cache, source);
    rig.until(0.5).await;
    rig.source.open();
    assert!(lookup.await.unwrap().expect("available").is_some(), "the snapshot is from before the change");
    assert_eq!(rig.cursor(), Some(0));
    rig.until(4.0).await;
    assert_eq!(rig.cursor(), Some(1));
    assert!(!rig.has_bot(ORG).await);
}

#[tokio::test(start_paused = true)]
async fn a_disable_with_no_event_ends_the_stream_and_stops_a_new_call_after_the_next_pull() {
    for others in [0, 100] {
        let rig = rig().await;
        let stream = rig.stream(ORG).await;
        for i in 0..others {
            rig.cache.org(nth(i)).await.expect("available");
        }
        rig.source.set_answer_time(1.0);
        // The worst time: the change comes directly after the snapshot of a pull.
        rig.until(30.1).await;
        for i in 0..others {
            rig.source.commit(nth(i), &["bot"]);
        }
        rig.source.commit(ORG, &[]);
        let (_, end, at) = stream.await.unwrap();
        assert_eq!(end, RouteEnd::Changed);
        // The time in the queue: each org in front of it takes a quarter of the answer time.
        let queue = others as f64 / 4.0;
        assert!(between(at, 30.1, 30.1 + 30.0 + 1.0 + queue + 1.0), "{others} others: {at:?}");
        assert!(!rig.has_bot(ORG).await);
    }
}

/// The feed has pages. The task asks for the next page at once, and only the last page proves something.
#[tokio::test(start_paused = true)]
async fn a_pull_reads_all_pages_and_verifies_at_the_last_one() {
    let (snapshotter, _guard) = record();
    let rig = rig().await;
    let _ = Seen::read(&snapshotter);
    for org in [ORG, OTHER] {
        rig.cache.org(org).await.expect("available");
        rig.source.commit(org, &[]);
    }
    let page = |org, seq, complete| RouteChanges {
        epoch: EPOCH.to_owned(),
        next_seq: seq,
        changes: vec![change(org, seq, seq)],
        complete,
        reset: false,
    };
    rig.source.registry().scripted = [page(ORG, 1, false), page(OTHER, 2, true)].into();
    rig.source.set_answer_time(1.0);
    rig.until(31.5).await;
    let verified = || lock(&rig.cache.inner.state).feed.verified_at.expect("verified") - rig.started;
    assert_eq!(rig.cursor(), Some(1));
    assert!(verified() < secs(1.0), "the pass is not complete");
    rig.until(32.5).await;
    assert_eq!((rig.cursor(), rig.source.pulls()), (Some(2), 3));
    assert!(between(verified(), 30.0, 30.0), "the start of the pass: {:?}", verified());
    assert_eq!(Seen::read(&snapshotter).pulls("ok"), 1.0, "one pass");
    rig.until(34.0).await;
    assert!(!rig.has_bot(ORG).await && !rig.has_bot(OTHER).await);
}

#[tokio::test(start_paused = true)]
async fn a_decode_error_of_the_changes_call_does_not_move_the_cursor() {
    let good = || RouteChanges {
        epoch: EPOCH.to_owned(),
        next_seq: 9,
        changes: vec![change(ORG, 9, 9)],
        complete: true,
        reset: false,
    };
    let answers = [
        // The adapter found a wrong shape, for example a bad `org_prn`.
        None,
        Some(RouteChanges { next_seq: 0, ..good() }),
        Some(RouteChanges {
            epoch: "epoch-2".to_owned(),
            ..good()
        }),
        // A row above the head of its own answer, and a change of a route above the last change of its org.
        Some(RouteChanges {
            changes: vec![change(ORG, 10, 9)],
            ..good()
        }),
        Some(RouteChanges {
            changes: vec![change(ORG, 9, 10)],
            ..good()
        }),
        // A page that does not move must not hold the pull in a loop.
        Some(RouteChanges {
            next_seq: 1,
            complete: false,
            ..good()
        }),
    ];
    for (i, answer) in answers.into_iter().enumerate() {
        let (snapshotter, _guard) = record();
        let (cache, source) = idle_cache();
        source.commit(OTHER, &["bot"]);
        let rig = start(cache, source);
        rig.until(0.01).await;
        rig.cache.org(ORG).await.expect("available");
        let _ = Seen::read(&snapshotter);
        match answer {
            Some(answer) => rig.source.registry().scripted.push_back(answer),
            None => rig.source.registry().changes = Mode::Fail(AgentSourceError::Decode("org_prn is not a PRN")),
        }
        rig.until(31.0).await;
        assert_eq!((rig.cursor(), rig.source.pulls()), (Some(1), 2), "answer {i}");
        assert!(!rig.frozen(ORG), "answer {i}: no part of the answer is applied");
        assert!(lock(&rig.cache.inner.state).feed.verified_at.expect("verified") < rig.started + secs(1.0));
        assert_eq!(Seen::read(&snapshotter).pulls("decode"), 1.0, "answer {i}");
    }
}

/// An agent host that always has more changes. The pull ends as a failed one, so the alert signal shows it.
#[tokio::test(start_paused = true)]
async fn a_pull_has_a_maximum_of_pages() {
    let (snapshotter, _guard) = record();
    let rig = rig().await;
    let _ = Seen::read(&snapshotter);
    rig.source.registry().scripted = (1..1000)
        .map(|seq| RouteChanges {
            epoch: EPOCH.to_owned(),
            next_seq: seq,
            changes: vec![],
            complete: false,
            reset: false,
        })
        .collect();
    rig.until(31.0).await;
    assert_eq!(rig.source.pulls(), 1 + queue::MAX_PAGES);
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.pulls("decode"), seen.pulls("ok")), (1.0, 0.0));
    assert!(!lock(&rig.cache.inner.state).pulls.running);
    rig.until(91.0).await;
    let age = Seen::read(&snapshotter).verified_age();
    assert!((90.0..90.1).contains(&age), "{age}");
    assert_eq!(rig.source.pulls(), 1 + 3 * queue::MAX_PAGES);
}

#[tokio::test(start_paused = true)]
async fn a_reset_freezes_each_entry_and_loads_it_again() {
    let (snapshotter, _guard) = record();
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let rig = rig_without_repair().await;
    let orgs = || (0..20).map(nth);
    let streams = rig.streams(orgs()).await;
    rig.until(25.0).await;
    // This entry is frozen before the reset, and it keeps its time.
    rig.source.hold(orgs());
    rig.source.set_routes(nth(0), down());
    rig.cache.notice(&rig.source.commit(nth(0), &["bot"]));
    let _ = Seen::read(&snapshotter);
    rig.source.registry().epoch = "epoch-2".to_owned();
    rig.until(30.5).await;
    for org in orgs() {
        let frozen_at = rig.frozen_at(org).expect("frozen") - rig.started;
        assert!(between(frozen_at, 0.0, 0.01), "the time of the last proof: {frozen_at:?}");
    }
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.pulls("reset"), seen.pulls("ok"), seen.behind("route")), (1.0, 0.0, 20.0));
    assert_eq!(logs.text().matches("does not fit the change numbers").count(), 1, "{}", logs.text());

    rig.source.set_routes(nth(0), Mode::Up);
    rig.source.open();
    rig.until(45.0).await;
    assert!(orgs().all(|org| !rig.frozen(org)));
    assert_eq!(rig.covered(), 20);
    assert!(streams.iter().all(|s| !s.is_finished()), "no route changed");
    // The feed works with the new numbers.
    rig.source.commit(nth(7), &[]);
    rig.until(61.0).await;
    assert!(!rig.has_bot(nth(7)).await);
    assert_eq!(Seen::read(&snapshotter).pulls("reset"), 0.0, "one reset");
}

#[tokio::test(start_paused = true)]
async fn a_head_below_the_cursor_is_a_reset_and_a_lower_number_is_accepted() {
    let (cache, source) = idle_cache_with(without_repair());
    source.registry().head = 50;
    let rig = first_pull(start(cache, source)).await;
    for i in 0..20 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    // A number of the old history must not hold the entry behind.
    rig.cache.notice(&rig.source.commit(nth(0), &["bot"]));
    rig.until(20.0).await;
    let before: Vec<usize> = (0..20).map(|i| rig.source.loads_of(nth(i))).collect();
    rig.source.registry().head = 10;
    rig.source.registry().orgs.clear();
    rig.until(31.0).await;
    assert_eq!(rig.cursor(), Some(10));
    assert!((0..20).all(|i| !rig.frozen(nth(i))));
    rig.until(151.0).await;
    for (i, before) in before.into_iter().enumerate() {
        assert_eq!(rig.source.loads_of(nth(i)), before + 1, "org {i}");
    }
}

/// The numbers of the answer look good, but they are from before the reset.
#[tokio::test(start_paused = true)]
async fn a_load_that_runs_across_a_reset_is_stored_frozen_and_loaded_again() {
    for first_load in [true, false] {
        let (cache, source) = idle_cache_with(without_repair());
        source.registry().head = 50;
        let rig = first_pull(start(cache, source)).await;
        if !first_load {
            rig.cache.org(ORG).await.expect("available");
        }
        rig.until(29.0).await;
        rig.source.hold([ORG]);
        let lookup = tokio::spawn({
            let cache = Arc::clone(&rig.cache);
            async move { cache.org(ORG).await }
        });
        if !first_load {
            rig.cache.notice(&rig.source.reseal(ORG));
        }
        rig.until(29.5).await;
        let loads = rig.source.loads_of(ORG);
        // The restored database has the disable, and a lower number.
        rig.source.change_silently(ORG, &[]);
        rig.source.registry().head = 10;
        rig.source.set_answer_time(1.0);
        rig.until(31.4).await;
        assert_eq!(rig.cursor(), Some(10));
        rig.source.open();
        rig.until(31.6).await;
        assert!(rig.frozen(ORG), "first load: {first_load}");
        assert!(lookup.await.unwrap().is_ok());
        rig.until(33.0).await;
        assert!(!rig.frozen(ORG));
        assert!(!rig.has_bot(ORG).await);
        rig.until(60.0).await;
        assert_eq!(rig.source.loads_of(ORG), loads + 1, "one more load, with no pause before it");
        assert!(rig.source.pulls() >= 3, "the load asked for a pull");
    }
}

/// The repair read runs more often than the pull. It must not hide the restore from the cache: each entry from
/// before the restore has a number above the new head, and ignores each notice below that number.
#[tokio::test(start_paused = true)]
async fn after_a_restore_to_a_lower_head_a_disable_applies_in_the_time_of_the_spec() {
    let (snapshotter, _guard) = record();
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let (cache, source) = idle_cache();
    source.registry().head = 100;
    let rig = first_pull(start(cache, source)).await;
    for i in 0..200 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    // The repair read loads one entry each 2 s, so it can come to these two after 400 s.
    let with_event = rig.stream(OTHER).await;
    let without_event = rig.stream(ORG).await;
    rig.until(11.0).await;
    let loads = rig.source.loads();
    let _ = Seen::read(&snapshotter);
    rig.source.registry().head = 80;
    rig.until(13.0).await;
    assert_eq!((rig.cursor(), rig.resets()), (Some(80), 1), "the repair read at 12 s found the lower head");
    assert_eq!(rig.source.loads(), loads + 202, "each entry one time, and no load again for the entry of the repair read");
    assert!(!rig.frozen(ORG) && !rig.frozen(OTHER));
    assert_eq!(logs.text().matches("a head number below the cursor").count(), 1, "{}", logs.text());
    assert_eq!(logs.text().matches("does not fit the change numbers").count(), 0, "{}", logs.text());

    // Two disables with numbers below the numbers of the old entries.
    rig.until(20.0).await;
    rig.cache.notice(&rig.source.commit(OTHER, &[]));
    rig.source.commit(ORG, &[]);
    let (_, end, at) = with_event.await.unwrap();
    assert!(end == RouteEnd::Changed && between(at, 20.0, 20.0), "{end:?} at {at:?}");
    let (_, end, at) = without_event.await.unwrap();
    // The reset asked for a pull at 12 s, so the next one is at 42 s. A repair read can come to the org before it.
    assert!(end == RouteEnd::Changed && between(at, 20.0, 42.0), "{end:?} at {at:?}");
    rig.until(75.0).await;
    assert_eq!((rig.cursor(), rig.resets()), (Some(82), 1), "no second reset");
    let seen = Seen::read(&snapshotter);
    assert_eq!(seen.pulls("reset"), 0.0, "the counter is for a reset that a pull found");
}

/// Rule 3 of spec 8.4: the snapshot of the load is older than the cursor. Nothing went back.
#[tokio::test(start_paused = true)]
async fn a_load_from_before_a_move_of_the_cursor_lowers_it_and_resets_nothing() {
    let rig = rig_without_repair().await;
    rig.source.registry().head = 50;
    rig.cache.org(ORG).await.expect("available");
    rig.cache.org(OTHER).await.expect("available");
    rig.until(28.0).await;
    // The reload of ORG reads at 51 and waits. The pull moves the cursor to 52 in that time.
    rig.source.hold([ORG]);
    rig.cache.notice(&rig.source.reseal(ORG));
    rig.until(28.5).await;
    rig.source.reseal(OTHER);
    rig.until(30.5).await;
    assert_eq!(rig.cursor(), Some(52));
    let loads = rig.source.loads_of(OTHER);
    rig.source.open();
    rig.until(30.6).await;
    assert_eq!((rig.cursor(), rig.resets()), (Some(51), 0));
    assert!(!rig.frozen(ORG) && !rig.frozen(OTHER));
    rig.until(32.0).await;
    assert_eq!((rig.cursor(), rig.resets()), (Some(52), 0), "the pull on request");
    assert_eq!(rig.source.loads_of(OTHER), loads, "its reseal was loaded before");
}

/// Two loads read the restored database, and a change commits between them. Only the first answer is a reset.
#[tokio::test(start_paused = true)]
async fn two_loads_after_a_restore_give_one_reset_in_each_order() {
    for higher_first in [true, false] {
        let (cache, source) = idle_cache_with(without_repair());
        source.registry().head = 100;
        let rig = first_pull(start(cache, source)).await;
        rig.cache.org(nth(0)).await.expect("available");
        rig.until(10.0).await;
        rig.source.registry().head = 80;
        rig.source.hold([ORG, OTHER]);
        let lookups = [ORG, OTHER].map(|org| {
            let cache = Arc::clone(&rig.cache);
            let source = Arc::clone(&rig.source);
            tokio::spawn(async move {
                // OTHER reads at 81.
                if org == OTHER {
                    tokio::time::sleep(secs(0.5)).await;
                    source.commit(nth(1), &["bot"]);
                }
                cache.org(org).await
            })
        });
        rig.until(11.0).await;
        let (first, second) = if higher_first { (OTHER, ORG) } else { (ORG, OTHER) };
        rig.source.release(first);
        rig.until(11.1).await;
        assert_eq!(rig.resets(), 1);
        assert_eq!(rig.source.loads_of(nth(0)), 2, "the old entry is loaded again");
        rig.source.release(second);
        for lookup in lookups {
            assert!(lookup.await.unwrap().is_ok());
        }
        rig.until(20.0).await;
        assert_eq!((rig.cursor(), rig.resets()), (Some(81), 1), "higher first: {higher_first}");
        assert!([ORG, OTHER, nth(0)].into_iter().all(|org| !rig.frozen(org)));
        assert_eq!(rig.source.loads_of(first), 1);
        assert_eq!(rig.source.loads_of(second), 2, "it ran across the reset");
        assert_eq!(rig.source.loads_of(nth(0)), 2);
    }
}

/// The polled mode has no pull that can find the lower head, and its loads must not reset again and again.
#[tokio::test(start_paused = true)]
async fn a_lower_head_in_the_polled_mode_is_one_reset() {
    let (cache, source) = idle_cache_with(without_repair());
    source.registry().head = 100;
    let rig = first_pull(start(cache, source)).await;
    for i in 0..10 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.registry().changes = Mode::Fail(AgentSourceError::Unsupported);
    rig.until(40.0).await;
    assert_eq!((rig.covered(), rig.resets()), (0, 0));
    let loads = rig.source.loads();
    rig.source.registry().head = 80;
    rig.until(100.0).await;
    assert_eq!((rig.cursor(), rig.resets()), (Some(80), 1));
    assert!((0..10).all(|i| !rig.frozen(nth(i))));
    assert_eq!(rig.source.loads(), loads + 10 + 10, "the poll at 60 s and at 90 s, and no load more for the reset");
}

#[tokio::test(start_paused = true)]
async fn a_load_with_another_epoch_than_the_cursor_is_stored_frozen_and_asks_for_a_pull() {
    let rig = rig_without_repair().await;
    rig.until(10.0).await;
    rig.source.registry().epoch = "epoch-2".to_owned();
    rig.source.registry().changes = down();
    rig.cache.org(ORG).await.expect("the answer of the first load");
    assert!(rig.frozen(ORG));
    rig.until(20.5).await;
    assert_eq!(rig.source.pulls(), 1 + 3, "at 10 s, 15 s and 20 s");
    assert!(rig.frozen(ORG));
    assert_eq!(rig.source.loads_of(ORG), 1 + 2, "no loop: one load each 5 s");
    rig.source.registry().changes = Mode::Up;
    rig.until(31.0).await;
    assert!(!rig.frozen(ORG), "the pull set the new epoch");
    assert_eq!(rig.covered(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_pull_on_request_runs_not_sooner_than_1_s_after_the_last_and_5_s_after_a_failed_one() {
    let rig = rig().await;
    for _ in 0..100 {
        rig.cache.request_pull();
    }
    rig.until(0.9).await;
    assert_eq!(rig.source.pulls(), 1);
    rig.until(1.1).await;
    assert_eq!(rig.source.pulls(), 2, "the requests share one pull");
    rig.until(10.0).await;
    assert_eq!(rig.source.pulls(), 2);

    rig.source.set(down());
    rig.cache.request_pull();
    rig.until(10.1).await;
    assert_eq!(rig.source.pulls(), 3, "the last pull is long ago");
    rig.cache.request_pull();
    rig.until(14.9).await;
    assert_eq!(rig.source.pulls(), 3);
    rig.until(15.1).await;
    assert_eq!(rig.source.pulls(), 4);
    // The period starts again with each pull.
    rig.until(44.9).await;
    assert_eq!(rig.source.pulls(), 4);
    rig.until(45.1).await;
    assert_eq!(rig.source.pulls(), 5);
}

#[tokio::test(start_paused = true)]
async fn the_pull_drops_an_idle_entry() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.until(3599.0).await;
    assert_eq!(lock(&rig.cache.inner.state).entries.len(), 1);
    rig.until(3631.0).await;
    assert!(lock(&rig.cache.inner.state).entries.is_empty(), "a pull is not a read");
}

#[tokio::test(start_paused = true)]
async fn the_shutdown_does_not_wait_for_a_pull_or_a_load() {
    let rig = rig().await;
    for i in 0..10 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set(Mode::Hang);
    for i in 0..10 {
        rig.cache.notice(&rig.source.commit(nth(i), &[]));
    }
    rig.cache.request_pull();
    rig.until(1.5).await;
    assert_eq!((rig.source.pulls(), rig.source.loads()), (2, 14), "a pull and 4 loads hang");
    let stopped = Instant::now();
    rig.stop.send(()).expect("the task listens");
    rig.task.await.expect("a clean stop");
    assert_eq!(stopped.elapsed(), Duration::ZERO);
}

// ---- The notice and the reload queue --------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_notice_tells_if_an_entry_must_be_loaded_again() {
    let rig = rig_without_repair().await;
    assert!(!rig.cache.notice(&rig.source.commit(ORG, &["bot"])), "no entry");
    assert!(rig.has_bot(ORG).await);
    let notice = rig.source.commit(ORG, &["bot"]);
    let other = RouteNotice {
        epoch: "other".to_owned(),
        ..notice.clone()
    };
    assert!(!rig.cache.notice(&other), "another epoch");
    assert!(rig.cache.notice(&notice), "a change of a route");
    rig.until(3.0).await;
    assert!(!rig.cache.notice(&notice), "the entry holds the change");
    assert!(rig.cache.notice(&rig.source.reseal(ORG)), "a reseal");
}

#[tokio::test(start_paused = true)]
async fn a_notice_ends_the_stream_after_one_load() {
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    rig.source.set_answer_time(1.0);
    rig.until(10.0).await;
    let notice = rig.source.commit(ORG, &[]);
    rig.cache.notice(&notice);
    let (_, end, at) = stream.await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 11.0, 11.0), "{at:?}");
    // The same event again, and the next pull, find an entry that has the change.
    rig.cache.notice(&notice);
    rig.until(40.0).await;
    assert_eq!(rig.source.loads_of(ORG), 2);
}

#[tokio::test(start_paused = true)]
async fn a_notice_for_an_org_with_no_entry_does_nothing() {
    let rig = rig().await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(20.0).await;
    assert_eq!((rig.source.loads(), rig.source.pulls(), rig.cursor()), (0, 1, Some(0)));
}

#[tokio::test(start_paused = true)]
async fn a_notice_with_another_epoch_asks_for_a_pull_and_changes_nothing() {
    let rig = rig_without_repair().await;
    rig.cache.org(ORG).await.expect("available");
    rig.cache.notice(&RouteNotice {
        org: ORG,
        epoch: "epoch-2".to_owned(),
        seq: 7,
        route_seq: 7,
    });
    rig.until(5.0).await;
    assert!(!rig.frozen(ORG));
    assert_eq!((rig.source.loads(), rig.source.pulls(), rig.cursor()), (1, 2, Some(0)));
}

/// An event with the epoch of the cursor and a number that the agent host never gave.
fn false_notice() -> RouteNotice {
    RouteNotice {
        org: ORG,
        epoch: EPOCH.to_owned(),
        seq: 1_000_000,
        route_seq: 1_000_000,
    }
}

#[tokio::test(start_paused = true)]
async fn a_number_that_the_feed_does_not_confirm_holds_an_org_only_until_the_next_pull() {
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    rig.until(10.0).await;
    assert!(rig.cache.notice(&false_notice()));
    rig.until(29.0).await;
    assert!(rig.frozen(ORG), "a load does not reach the number");
    // The pull is at 30 s, and the pause after the last load is 5 s.
    rig.until(35.5).await;
    assert!(!rig.frozen(ORG));
    let loads = rig.source.loads();
    rig.until(400.0).await;
    assert!(rig.has_bot(ORG).await);
    assert!(!stream.is_finished());
    assert_eq!(rig.source.loads(), loads, "the number is gone");
    // A real change with a lower number still applies.
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    assert!(!rig.has_bot(ORG).await);
}

/// Only a load makes an entry current again. The entry can also be frozen for a different reason, here a reset.
#[tokio::test(start_paused = true)]
async fn a_dropped_number_does_not_make_an_entry_current_with_no_load() {
    let rig = rig_without_repair().await;
    assert!(rig.has_bot(ORG).await);
    rig.source.set_routes(ORG, Mode::Hang);
    lock(&rig.cache.inner.state).reset();
    rig.source.change_silently(ORG, &[]);
    rig.cache.notice(&false_notice());
    rig.until(31.0).await;
    assert_eq!(lock(&rig.cache.inner.state).entries[&ORG].named.seq, 0);
    assert!(rig.frozen(ORG));
    rig.source.set_routes(ORG, Mode::Up);
    rig.until(45.0).await;
    assert!(!rig.has_bot(ORG).await);
}

/// The pull read the head before the change, so its head proves nothing about the number of the event.
#[tokio::test(start_paused = true)]
async fn a_number_of_an_event_that_arrives_during_a_pull_stays() {
    let rig = rig_without_repair().await;
    assert!(rig.has_bot(ORG).await);
    rig.source.set_answer_time(1.0);
    rig.source.hold([ORG]);
    // The pull reads the head 0 at 30 s, and its answer comes at 31 s. The snapshot of this load is from before the
    // change.
    rig.until(30.2).await;
    rig.cache.notice(&rig.source.reseal(ORG));
    rig.until(30.5).await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(31.5).await;
    assert_eq!((rig.source.pulls(), rig.cursor()), (2, Some(0)));
    rig.source.open();
    rig.until(32.0).await;
    // The first load moved forward from 0 to 1, so the next one started at once. It runs until 32.5 s.
    assert_eq!(rig.source.loads_of(ORG), 3);
    assert!(rig.frozen(ORG), "the load does not hold the change");
    rig.until(33.0).await;
    assert!(!rig.frozen(ORG) && !rig.has_bot(ORG).await);
}

/// A number that is too high does not hide the change that the feed shows.
#[tokio::test(start_paused = true)]
async fn the_change_of_the_feed_stays_when_a_higher_number_is_dropped() {
    let rig = rig_without_repair().await;
    assert!(rig.has_bot(ORG).await);
    rig.source.hold([ORG]);
    // The snapshot of this load is from before the change, and the event of the change is lost.
    rig.until(28.5).await;
    rig.cache.notice(&false_notice());
    rig.until(29.0).await;
    rig.source.commit(ORG, &[]);
    rig.until(30.5).await;
    let named = lock(&rig.cache.inner.state).entries[&ORG].named;
    assert_eq!((named.seq, named.route_seq), (1, 1));
    rig.source.open();
    rig.until(30.6).await;
    assert_eq!(rig.source.loads_of(ORG), 2);
    assert!(rig.frozen(ORG), "the load does not hold the change");
    rig.until(36.0).await;
    assert!(!rig.frozen(ORG) && !rig.has_bot(ORG).await);
}

#[tokio::test(start_paused = true)]
async fn a_load_that_read_before_a_change_is_repaired_by_the_next_pull() {
    let rig = rig().await;
    rig.until(28.0).await;
    rig.source.hold([ORG]);
    let lookup = rig.cache.route(ORG, "bot");
    tokio::pin!(lookup);
    assert!(tokio::time::timeout(secs(0.5), lookup.as_mut()).await.is_err());
    rig.source.commit(ORG, &[]);
    rig.until(30.5).await;
    assert_eq!(rig.cursor(), Some(1), "the pull named the org, which has no entry");
    rig.source.open();
    assert!(lookup.await.expect("available").is_some(), "the snapshot is from before the change");
    assert_eq!(rig.cursor(), Some(0));
    rig.until(31.5).await;
    assert_eq!((rig.cursor(), rig.source.loads_of(ORG)), (Some(1), 2));
    assert!(!rig.has_bot(ORG).await);
}

#[tokio::test(start_paused = true)]
async fn a_changes_answer_for_a_cursor_that_a_load_lowered_is_dropped() {
    let (snapshotter, _guard) = record();
    let rig = rig().await;
    rig.until(8.0).await;
    rig.source.hold([ORG]);
    let lookup = tokio::spawn({
        let cache = Arc::clone(&rig.cache);
        async move { cache.route(ORG, "bot").await }
    });
    rig.until(8.5).await;
    rig.source.commit(ORG, &[]);
    rig.cache.request_pull();
    rig.until(9.0).await;
    assert_eq!(rig.cursor(), Some(1));
    // The next pull asks for the changes after 1. The load ends during that call.
    rig.source.set_answer_time(1.0);
    rig.cache.request_pull();
    rig.until(10.0).await;
    rig.source.open();
    assert!(lookup.await.unwrap().expect("available").is_some());
    rig.until(10.6).await;
    assert_eq!(rig.cursor(), Some(0), "the answer of the first call did not move it");
    assert_eq!(Seen::read(&snapshotter).pulls("stale"), 1.0);
    rig.until(13.0).await;
    assert_eq!(rig.cursor(), Some(1));
    assert!(!rig.has_bot(ORG).await);
}

/// SMA-1047: a credential result is not a change of the route. The cache holds the new value, and no open
/// stream wakes. The report has a change number as a reseal has (SMA-1175 spec 5.2), so the feed brings the
/// value: no repair read is necessary, and nothing freezes.
#[tokio::test(start_paused = true)]
async fn a_new_credential_result_gives_no_change_signal() {
    let (snapshotter, _guard) = record();
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    let changes = rig.cache.inner.changes.subscribe();
    let credential_result = async || rig.cache.route(ORG, "bot").await.expect("available").expect("a route").credential_result;

    // The event is lost. The pull at 30 s names the org. The reload hangs, so the gauge shows the entry.
    assert!(rig.source.report_credential(ORG, CredentialResult::Refused).is_some(), "a new result has a number");
    rig.source.hold([ORG]);
    rig.until(30.5).await;
    assert!(!rig.frozen(ORG), "a new credential result freezes nothing");
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.behind("route"), seen.behind("reseal")), (0.0, 1.0));
    rig.source.open();
    rig.until(31.0).await;
    assert_eq!(credential_result().await, CredentialResult::Refused, "the cache has the new value");
    assert!(!changes.has_changed().expect("open"), "a credential result wakes no stream");

    // With the event, the value is there at once.
    let loads = rig.source.loads_of(ORG);
    let notice = rig.source.report_credential(ORG, CredentialResult::Accepted).expect("a new result has a number");
    assert!(notice.route_seq < notice.seq, "{notice:?}");
    rig.cache.notice(&notice);
    rig.until(31.5).await;
    assert_eq!(credential_result().await, CredentialResult::Accepted);
    assert!(!changes.has_changed().expect("open"), "a credential result wakes no stream");
    // The stored result again has no number, so nothing loads the org.
    assert!(rig.source.report_credential(ORG, CredentialResult::Accepted).is_none());
    rig.until(200.0).await;
    assert_eq!(rig.source.loads_of(ORG), loads + 1);
    assert!(!stream.is_finished());

    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(201.0).await;
    assert!(changes.has_changed().expect("open"), "a change of the routes still wakes the streams");
    assert!(matches!(stream.await.expect("no panic"), (_, RouteEnd::Changed, _)));
}

#[tokio::test(start_paused = true)]
async fn a_reseal_notice_freezes_nothing() {
    let (snapshotter, _guard) = record();
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    // The reload hangs until the next pull, so the gauge shows the entry.
    rig.source.hold([ORG]);
    rig.until(28.5).await;
    rig.cache.notice(&rig.source.reseal(ORG));
    rig.until(29.0).await;
    assert!(!rig.frozen(ORG));
    let lookup = Instant::now();
    assert!(rig.has_bot(ORG).await);
    assert_eq!(lookup.elapsed(), Duration::ZERO, "no lookup waits for a reseal");
    rig.until(30.5).await;
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.behind("route"), seen.behind("reseal")), (0.0, 1.0));
    rig.source.open();
    rig.until(1000.0).await;
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.behind("route"), seen.behind("reseal")), (0.0, 0.0));
    assert!(!stream.is_finished());
    assert_eq!(rig.source.loads_of(ORG), 2, "one reload");
}

/// An answer can be older than the change that an event named. When its number is not above the number of the entry,
/// the queue waits 5 s, so it does not load the org in a loop.
#[tokio::test(start_paused = true)]
async fn an_answer_that_is_still_behind_is_loaded_again_after_5_s() {
    let rig = rig_without_repair().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_answer_time(0.5);
    rig.until(10.0).await;
    // The event comes before the change is visible, so the snapshot of the reload has the number of the entry.
    rig.cache.notice(&RouteNotice {
        org: ORG,
        epoch: EPOCH.to_owned(),
        seq: 1,
        route_seq: 1,
    });
    rig.until(10.1).await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(15.4).await;
    assert!(rig.frozen(ORG));
    assert_eq!(rig.source.loads_of(ORG), 2);
    rig.until(16.1).await;
    assert!(!rig.has_bot(ORG).await);
    assert_eq!(rig.source.loads_of(ORG), 3);
}

/// The first reload moved forward, so the second change does not wait for the pause.
#[tokio::test(start_paused = true)]
async fn a_change_during_the_reload_of_another_one_is_loaded_with_no_pause() {
    let rig = rig_without_repair().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_answer_time(1.0);
    rig.until(10.0).await;
    rig.cache.notice(&rig.source.commit(ORG, &["bot", "second"]));
    rig.until(10.5).await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    let lookup = Instant::now();
    assert!(!rig.has_bot(ORG).await, "the routes of the second change");
    assert!(between(lookup.elapsed(), 1.5, 1.5), "{:?}", lookup.elapsed());
    assert!(!rig.frozen(ORG));
    rig.until(29.0).await;
    assert_eq!(rig.source.loads_of(ORG), 3, "one reload for each change");
}

/// The repair read at 2 s has its snapshot when the change comes, so its answer says nothing about the change.
#[tokio::test(start_paused = true)]
async fn a_change_during_a_repair_read_is_loaded_with_no_pause() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_answer_time(1.0);
    rig.until(2.1).await;
    assert_eq!(rig.source.loads_of(ORG), 2, "the repair read runs");
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    let lookup = Instant::now();
    assert!(!rig.has_bot(ORG).await);
    assert!(between(lookup.elapsed(), 1.9, 1.9), "{:?}", lookup.elapsed());
    assert_eq!(rig.source.loads_of(ORG), 3);
}

/// As above, but the event is lost and a row of the feed names the change.
#[tokio::test(start_paused = true)]
async fn a_change_that_the_feed_names_during_a_load_is_loaded_with_no_pause() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.until(27.9).await;
    rig.source.hold([ORG]);
    // The repair read at 28 s has its snapshot, and the pull at 30 s names the change.
    rig.until(29.0).await;
    rig.source.commit(ORG, &[]);
    rig.until(30.5).await;
    assert!(rig.frozen(ORG));
    rig.source.open();
    rig.until(30.6).await;
    assert!(!rig.frozen(ORG) && !rig.has_bot(ORG).await);
}

/// The load that starts after the notice is the proof. When it does not reach the number, the pause comes.
#[tokio::test(start_paused = true)]
async fn a_notice_during_a_load_gives_only_one_reload_with_no_pause() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_answer_time(1.0);
    rig.until(2.1).await;
    rig.cache.notice(&false_notice());
    rig.until(3.1).await;
    assert_eq!(rig.source.loads_of(ORG), 3, "at once after the repair read");
    // That load ends at 4 s, so its pause ends at 9 s.
    rig.until(8.9).await;
    assert_eq!(rig.source.loads_of(ORG), 3);
    rig.until(9.1).await;
    assert_eq!(rig.source.loads_of(ORG), 4);
}

#[tokio::test(start_paused = true)]
async fn a_lookup_of_a_changed_org_waits_for_its_reload() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_answer_time(1.0);
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    let lookup = Instant::now();
    assert!(!rig.has_bot(ORG).await);
    assert!(between(lookup.elapsed(), 1.0, 1.0), "{:?}", lookup.elapsed());
    assert_eq!(rig.source.loads_of(ORG), 2);
}

#[tokio::test(start_paused = true)]
async fn a_frozen_entry_serves_the_old_routes_for_300_s_and_then_fails_closed() {
    for mode in [down(), Mode::Hang, Mode::Panic] {
        let rig = rig().await;
        let stream = rig.stream(ORG).await;
        rig.cache.org(OTHER).await.expect("available");
        rig.source.set_routes(ORG, mode);
        rig.source.commit(ORG, &[]);
        // The pull at 30 s names the org, so the last time at which the entry was known to be current is 0 s.
        rig.until(31.0).await;
        assert!(rig.frozen(ORG));
        let lookup = Instant::now();
        assert!(rig.has_bot(ORG).await, "the old routes");
        assert!(between(lookup.elapsed(), 3.0, 3.0), "{:?}", lookup.elapsed());
        rig.until(296.0).await;
        assert!(rig.has_bot(ORG).await);
        let (_, end, at) = stream.await.unwrap();
        assert_eq!(end, RouteEnd::Unavailable);
        assert!(between(at, 300.0, 303.0), "{at:?}");
        assert_eq!(rig.cache.org(ORG).await, Err(AgentRegistryUnavailable));
        assert!(rig.has_bot(OTHER).await, "the other orgs are not affected");
        // The org can be loaded again: no restart is necessary.
        rig.source.set_routes(ORG, Mode::Up);
        rig.until(320.0).await;
        assert!(!rig.has_bot(ORG).await);
    }
}

#[tokio::test(start_paused = true)]
async fn first_loads_and_reloads_do_not_share_places() {
    for reloads_hang in [false, true] {
        let rig = rig().await;
        for org in [ORG, nth(0), nth(1), nth(2), nth(3)] {
            rig.cache.org(org).await.expect("available");
        }
        rig.source.set_answer_time(0.9);
        let started = Instant::now();
        if reloads_hang {
            rig.source.hold((0..4).map(nth));
            for i in 0..4 {
                rig.cache.notice(&rig.source.commit(nth(i), &[]));
            }
            tokio::time::sleep(secs(0.1)).await;
            rig.cache.org(OTHER).await.expect("a new org has a place");
        } else {
            rig.source.hold((10..14).map(nth));
            for i in 10..14 {
                let cache = Arc::clone(&rig.cache);
                tokio::spawn(async move { cache.org(nth(i)).await });
            }
            tokio::time::sleep(secs(0.1)).await;
            rig.cache.notice(&rig.source.commit(ORG, &[]));
            assert!(!rig.has_bot(ORG).await, "the reload has a place");
        }
        assert!(between(started.elapsed(), 0.9, 1.0), "{:?}", started.elapsed());
        assert_eq!(rig.source.loads(), 5 + 4 + 1);
    }
}

/// The cache is full and drops two frozen entries: one that waits for its place, and one that the queue loads now.
#[tokio::test(start_paused = true)]
async fn the_queue_skips_an_entry_that_the_cache_dropped() {
    let rig = rig().await;
    let changed: Vec<Uuid> = (0..5).map(|i| Uuid::from_u128(i + 1)).collect();
    let streams = rig.streams(changed.clone()).await;
    rig.until(1.0).await;
    for i in 5..MAX_ORGS {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.hold(changed.clone());
    for org in &changed {
        rig.cache.notice(&rig.source.commit(*org, &["bot"]));
    }
    rig.until(2.0).await;
    assert_eq!(rig.source.loads(), MAX_ORGS + 4, "4 reloads run and 1 org waits");
    // The streams read their entries at the start, so these 5 entries have the oldest read.
    for i in 0..5 {
        rig.cache.org(nth(MAX_ORGS + i)).await.expect("available");
    }
    rig.source.open();
    rig.until(20.0).await;
    for (org, stream) in changed.iter().zip(&streams) {
        assert!(!stream.is_finished(), "the stream went on");
        assert!(rig.has_bot(*org).await);
        assert!(!rig.frozen(*org));
    }
    assert_eq!(lock(&rig.cache.inner.state).entries.len(), MAX_ORGS);
    // And an end of the route still reaches the stream.
    rig.cache.notice(&rig.source.commit(changed[4], &[]));
    let last = streams.into_iter().next_back().expect("a stream");
    assert_eq!(last.await.unwrap().1, RouteEnd::Changed);
}

/// A reload whose entry went away stores nothing: an org that nobody reads must not take the place of another one.
#[tokio::test(start_paused = true)]
async fn the_answer_for_a_dropped_entry_is_not_stored() {
    let rig = rig().await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.hold([ORG]);
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(1.0).await;
    assert_eq!(rig.source.loads_of(ORG), 2, "the reload runs");
    lock(&rig.cache.inner.state).entries.remove(&ORG);
    rig.source.open();
    rig.until(2.0).await;
    assert!(lock(&rig.cache.inner.state).entries.is_empty());
}

/// A route change has a deadline and a reseal has none. So a long reseal run does not hold a disabled agent.
#[tokio::test(start_paused = true)]
async fn a_route_change_goes_before_the_waiting_reseals() {
    let rig = rig().await;
    for org in (0..100).map(nth).chain([ORG]) {
        rig.cache.org(org).await.expect("available");
    }
    rig.source.set_answer_time(1.0);
    rig.until(10.0).await;
    for i in 0..100 {
        rig.cache.notice(&rig.source.reseal(nth(i)));
    }
    rig.until(12.5).await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    // The next place is free at 13 s.
    rig.until(14.1).await;
    assert!(!rig.frozen(ORG));
    assert!(!rig.has_bot(ORG).await);
}

/// The cache dropped an org and got it again during a reload. The old reload does not end the new one.
#[tokio::test(start_paused = true)]
async fn an_old_reload_does_not_touch_the_reload_of_a_new_entry() {
    for old_reload in [Mode::Up, Mode::Fail(AgentSourceError::Timeout)] {
        let rig = rig_without_repair().await;
        rig.cache.org(ORG).await.expect("available");
        rig.source.set_answer_time(2.5);
        rig.source.set_routes(ORG, old_reload);
        rig.cache.notice(&rig.source.commit(ORG, &["bot", "second"]));
        rig.until(0.5).await;
        lock(&rig.cache.inner.state).entries.remove(&ORG);
        rig.source.set_answer_time(0.0);
        rig.source.set_routes(ORG, Mode::Up);
        rig.cache.org(ORG).await.expect("a new entry");
        rig.until(1.0).await;
        rig.source.set_answer_time(2.0);
        rig.cache.notice(&rig.source.commit(ORG, &["second"]));
        // The old reload ends at 2.5 s and the new one at 3 s.
        rig.until(2.8).await;
        assert!(rig.frozen(ORG));
        assert_eq!(rig.source.loads_of(ORG), 4, "no third reload");
        rig.until(3.2).await;
        assert!(!rig.frozen(ORG), "the answer of the new reload is stored");
        assert!(!rig.has_bot(ORG).await);
        assert_eq!(rig.source.loads_of(ORG), 4);
    }
}

// ---- The polled mode: an agent host with no change feed --------------------------------------------

#[tokio::test(start_paused = true)]
async fn an_agent_host_without_the_feed_is_polled_as_before() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let rig = rig_with_an_old_host().await;
    let mut streams = rig.streams((0..100).map(nth)).await;
    for (time, loads) in [(29.0, 1), (31.0, 2), (59.0, 2), (62.0, 3), (93.0, 4)] {
        rig.until(time).await;
        for i in 0..100 {
            assert_eq!(rig.source.loads_of(nth(i)), loads, "org {i} at {time} s");
        }
    }
    rig.source.commit(nth(7), &[]);
    let (_, end, at) = streams.remove(7).await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 93.0, 93.0 + 31.0), "{at:?}");
    rig.until(1000.0).await;
    assert!(streams.iter().all(|s| !s.is_finished()));
    assert!((0..100).all(|i| !rig.frozen(nth(i))));
    assert_eq!(logs.text().lines().count(), 1, "one line for the state: {}", logs.text());
    assert!(logs.text().contains("does not serve ListAgentRouteChanges"));
}

#[tokio::test(start_paused = true)]
async fn the_gauges_show_the_polled_entries_that_wait() {
    let (snapshotter, _guard) = record();
    let rig = rig_with_an_old_host().await;
    for i in 0..200 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set_answer_time(1.0);
    // The queue starts at 30 s with 4 orgs each second, so at 61 s about 120 of 200 are loaded.
    rig.until(61.5).await;
    let seen = Seen::read(&snapshotter);
    assert!((75.0..=90.0).contains(&seen.behind("polled")), "{}", seen.behind("polled"));
    assert_eq!((seen.behind("route"), seen.behind("reseal")), (0.0, 0.0));
    assert!((59.0..=61.0).contains(&seen.oldest_age()), "{}", seen.oldest_age());
}

/// The agent host was upgraded before this lookup, or its link works again: the lookup of a too old entry waits for the
/// reload, and it starts no load.
#[tokio::test(start_paused = true)]
async fn a_lookup_of_a_too_old_polled_entry_waits_for_its_reload() {
    let rig = rig_with_an_old_host().await;
    let stream = rig.stream(ORG).await;
    rig.source.registry().routes = Mode::Fail(AgentSourceError::Timeout);
    let (_, end, at) = stream.await.unwrap();
    assert_eq!(end, RouteEnd::Unavailable);
    assert!(between(at, 300.0, 303.0), "{at:?}");
    rig.until(330.0).await;
    let loads = rig.source.loads();
    let lookups = futures::future::join_all((0..100).map(|_| rig.cache.org(ORG))).await;
    assert!(lookups.iter().all(Result::is_err));
    assert!(rig.source.loads() - loads <= 1, "the queue only");
    // The next load is good. This lookup starts while that load runs, so the entry is still too old.
    rig.source.registry().routes = Mode::Up;
    rig.source.set_answer_time(1.0);
    let loads = rig.source.loads();
    while rig.source.loads() == loads {
        tokio::time::sleep(secs(0.1)).await;
    }
    let lookup = Instant::now();
    assert!(rig.has_bot(ORG).await);
    assert!(between(lookup.elapsed(), 0.5, 1.0), "{:?}", lookup.elapsed());
    assert_eq!(rig.source.loads(), loads + 1, "the lookup started no load");
}

#[tokio::test(start_paused = true)]
async fn when_the_feed_appears_the_polled_entries_get_numbers_one_by_one_and_nothing_is_frozen() {
    let rig = rig_with_an_old_host().await;
    let streams = rig.streams((0..100).map(nth)).await;
    rig.source.set_answer_time(0.5);
    rig.until(95.0).await;
    assert_eq!((rig.covered(), rig.cursor()), (0, None));
    rig.source.upgrade(5);
    let mut counts = Vec::new();
    for time in 96..180 {
        rig.until(f64::from(time)).await;
        assert!((0..100).all(|i| !rig.frozen(nth(i))), "at {time} s");
        counts.push(rig.covered());
    }
    assert!(counts.is_sorted() && counts.iter().any(|n| (1..100).contains(n)), "{counts:?}");
    assert_eq!((counts.last(), rig.cursor()), (Some(&100), Some(5)));
    assert!(streams.iter().all(|s| !s.is_finished()));
    // Now the entries follow the feed: only the repair read loads an org with no change.
    let loads = rig.source.loads();
    rig.until(240.0).await;
    assert!(rig.source.loads() - loads <= 31, "{}", rig.source.loads() - loads);
}

#[tokio::test(start_paused = true)]
async fn when_the_feed_goes_away_each_entry_is_polled() {
    let rig = rig_without_repair().await;
    let mut streams = rig.streams((0..50).map(nth)).await;
    let each_org = |loads: usize| (0..50).all(|i| rig.source.loads_of(nth(i)) == loads);
    rig.until(40.0).await;
    rig.source.registry().changes = Mode::Fail(AgentSourceError::Unsupported);
    rig.until(59.0).await;
    assert!(each_org(1));
    for (time, loads) in [(61.0, 2), (89.0, 2), (91.5, 3), (122.5, 4)] {
        rig.until(time).await;
        assert!(each_org(loads), "at {time} s");
    }
    rig.source.commit(nth(7), &[]);
    let (_, end, at) = streams.remove(7).await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 122.5, 122.5 + 31.0), "{at:?}");

    // The feed is back. Its first answer names a change that no entry has.
    rig.until(155.0).await;
    rig.source.registry().changes = Mode::Up;
    rig.source.commit(nth(8), &[]);
    rig.cache.request_pull();
    let (_, end, at) = streams.remove(7).await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 155.0, 156.5), "{at:?}");
    let loads = rig.source.loads();
    rig.until(300.0).await;
    assert_eq!(rig.source.loads(), loads, "the feed covers each entry again");
    assert!(streams.iter().all(|s| !s.is_finished()));
}

/// A rollback of the agent host. The entries are old, because only the repair read loaded them, but the feed proved
/// them current 30 s ago.
#[tokio::test(start_paused = true)]
async fn when_the_feed_goes_away_the_old_entries_stay_usable() {
    for (answer_time, routes) in [(1.0, Mode::Up), (0.05, Mode::Up), (0.0, Mode::Fail(AgentSourceError::Timeout))] {
        let lost_for_good = matches!(routes, Mode::Fail(_));
        let rig = rig().await;
        // Each failed load is tried again each 5 s, so a small number is sufficient for the last case.
        let count = if lost_for_good { 100 } else { 1000 };
        let orgs = || (0..count).map(nth);
        for org in orgs() {
            rig.cache.org(org).await.expect("available");
        }
        // The last good pull is at 3000 s.
        rig.until(3001.0).await;
        rig.source.set_answer_time(answer_time);
        rig.source.registry().routes = routes;
        rig.source.registry().changes = Mode::Fail(AgentSourceError::Unsupported);
        let times: &[f64] = if lost_for_good { &[3032.0, 3299.0] } else { &[3032.0, 3150.0, 3299.0, 3400.0] };
        for time in times {
            rig.until(*time).await;
            assert!(lock(&rig.cache.inner.state).feed.polled);
            let start = Instant::now();
            let lookups = futures::future::join_all(orgs().map(|org| rig.cache.org(org))).await;
            let refused = lookups.iter().filter(|l| l.is_err()).count();
            assert_eq!((refused, start.elapsed()), (0, Duration::ZERO), "answer time {answer_time} at {time} s");
        }
        if lost_for_good {
            // At most the last repair read is younger than the last good pull.
            rig.until(3302.0).await;
            let lookups = futures::future::join_all(orgs().map(|org| rig.cache.org(org))).await;
            assert!(lookups.iter().all(Result::is_err), "300 s after the last proof");
        }
    }
}

// ---- Orgs whose loads fail ------------------------------------------------------------------------

/// A client that tries again 1 s after each answer.
fn client(rig: &Rig, org: Uuid) {
    let cache = Arc::clone(&rig.cache);
    tokio::spawn(async move {
        loop {
            let _ = cache.org(org).await;
            tokio::time::sleep(secs(1.0)).await;
        }
    });
}

/// 12 orgs whose loads time out.
fn hanging_orgs() -> impl Iterator<Item = Uuid> {
    (1_000_000..1_000_012).map(nth)
}

/// Polled orgs, a stream on each of `orgs`, and `hanging` of the hanging ones before them in the queue. The answer time is 1 s.
async fn polled_orgs(orgs: usize, hanging: usize) -> (Rig, Vec<Streams>) {
    let rig = rig_with_an_old_host().await;
    if hanging > 0 {
        for org in hanging_orgs().take(hanging) {
            rig.cache.org(org).await.expect("available");
            rig.source.set_routes(org, Mode::Hang);
            // No two have the same age, so each run has the same order.
            tokio::time::sleep(secs(0.002)).await;
        }
        rig.until(0.1).await;
    }
    let streams = rig.streams((0..orgs).map(nth)).await;
    rig.source.set_answer_time(1.0);
    (rig, streams)
}

fn ended(streams: &[Streams]) -> usize {
    streams.iter().filter(|s| s.is_finished()).count()
}

#[tokio::test(start_paused = true)]
async fn changed_orgs_that_time_out_do_not_stop_the_reloads_of_the_other_orgs() {
    let rig = rig().await;
    for org in hanging_orgs() {
        rig.cache.org(org).await.expect("available");
        rig.source.set_routes(org, Mode::Hang);
    }
    // The other orgs are younger, so the queue takes the 12 first.
    rig.until(0.1).await;
    let mut streams = rig.streams((0..100).map(nth)).await;
    rig.source.set_answer_time(0.1);
    rig.until(5.0).await;
    for org in hanging_orgs().chain((0..100).map(nth)) {
        rig.cache.notice(&rig.source.commit(org, &["bot"]));
    }
    rig.until(290.0).await;
    assert_eq!(ended(&streams), 0);
    assert!((0..100).all(|i| !rig.frozen(nth(i))));
    rig.cache.notice(&rig.source.commit(nth(7), &[]));
    let (_, end, at) = streams.remove(7).await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 290.1, 290.1), "three places are free: {at:?}");
    rig.until(310.0).await;
    assert_eq!(ended(&streams), 0);
}

#[tokio::test(start_paused = true)]
async fn polled_orgs_that_time_out_do_not_stop_the_reloads_of_the_other_orgs() {
    for lookups in [true, false] {
        let (rig, mut streams) = polled_orgs(100, 12).await;
        if lookups {
            hanging_orgs().for_each(|org| client(&rig, org));
        }
        rig.until(1000.0).await;
        assert_eq!(ended(&streams), 0, "lookups: {lookups}");
        rig.source.commit(nth(7), &[]);
        let (_, end, at) = streams.remove(7).await.unwrap();
        assert_eq!(end, RouteEnd::Changed);
        // 100 orgs, 3 places and 1 s: a turn of the queue takes some more than 30 s.
        assert!(between(at, 1000.0, 1040.0), "lookups: {lookups}, {at:?}");
    }
}

/// One timeout says nothing about the next load. Near the ceiling, the org has no time for a second turn of the queue.
#[tokio::test(start_paused = true)]
async fn after_one_timeout_near_the_ceiling_an_org_is_loaded_again_at_once() {
    for orgs in [1000, 800] {
        let (rig, mut streams) = polled_orgs(orgs, 0).await;
        // The youngest entry has its first turn at the latest time.
        rig.until(0.1).await;
        rig.source.set_answer_time(0.0);
        streams.push(rig.stream(ORG).await);
        rig.source.set_answer_time(1.0);
        rig.source.set_routes(ORG, Mode::Hang);
        let refused = Arc::new(AtomicUsize::new(0));
        tokio::spawn({
            let (cache, refused) = (Arc::clone(&rig.cache), Arc::clone(&refused));
            async move {
                loop {
                    if cache.org(ORG).await.is_err() {
                        refused.fetch_add(1, Ordering::SeqCst);
                    }
                    tokio::time::sleep(secs(10.0)).await;
                }
            }
        });
        let load_number = async |n: usize| {
            while rig.source.loads_of(ORG) < n {
                tokio::time::sleep(secs(0.1)).await;
            }
            rig.started.elapsed().as_secs_f64()
        };
        let hangs = load_number(2).await;
        rig.source.set_routes(ORG, Mode::Up);
        let next = load_number(3).await;
        // 3 s until the timeout, and a pause of 5 s.
        let wait = next - (hangs + 8.0);
        rig.until(1000.0).await;
        let result = (ended(&streams), refused.load(Ordering::SeqCst));
        assert!(result == (0, 0) && wait <= 10.1, "{orgs} orgs: (ended, refused) {result:?}, next load {wait} s after the pause");
    }
}

/// The limit starts after two failures in a row. A failure of the link does not count, and it does not reset the count.
#[tokio::test(start_paused = true)]
async fn two_failures_that_are_not_of_the_link_limit_the_orgs_to_one_place() {
    for link_failure_between in [false, true] {
        let rig = rig_without_repair().await;
        for i in 0..4 {
            rig.cache.org(nth(i)).await.expect("available");
        }
        let started = async |time: f64| {
            rig.until(time).await;
            rig.source.loads() - 4
        };
        rig.source.set(Mode::Hang);
        for i in 0..4 {
            rig.cache.notice(&rig.source.commit(nth(i), &["bot"]));
        }
        // A load hangs for 3 s, and the pause is 5 s.
        assert_eq!(started(1.0).await, 4);
        let mut second = 8.5;
        if link_failure_between {
            rig.source.set(down());
            assert_eq!(started(8.5).await, 8);
            rig.source.set(Mode::Hang);
            second = 13.5;
        }
        let before = rig.source.loads() - 4;
        assert_eq!(started(second).await - before, 4, "one failure is no limit, link failure: {link_failure_between}");
        assert_eq!(started(second + 8.0).await - before, 5, "after two failures, one at a time, link failure: {link_failure_between}");
    }
}

/// The failures of the link are no failures of the orgs that the queue tried.
#[tokio::test(start_paused = true)]
async fn a_short_link_failure_near_the_ceiling_ends_no_stream() {
    for orgs in [1000, 800] {
        let (rig, streams) = polled_orgs(orgs, 0).await;
        rig.until(500.0).await;
        rig.source.registry().routes = down();
        rig.until(520.0).await;
        rig.source.registry().routes = Mode::Up;
        rig.until(1500.0).await;
        assert_eq!(ended(&streams), 0, "{orgs} orgs");
    }
}

/// Some orgs hang for good, and the others recover. The others get their turn for the one place.
#[tokio::test(start_paused = true)]
async fn a_changed_org_that_recovers_is_loaded_while_others_hang_for_good() {
    for for_good in [3, 4] {
        let rig = rig().await;
        for org in hanging_orgs() {
            rig.cache.org(org).await.expect("available");
            rig.source.set_routes(org, Mode::Hang);
            // No two have the same age, so each run has the same order. The ones that hang for good are the oldest.
            tokio::time::sleep(secs(0.002)).await;
        }
        hanging_orgs().for_each(|org| {
            rig.cache.notice(&rig.source.commit(org, &["bot"]));
        });
        rig.until(100.0).await;
        hanging_orgs().skip(for_good).for_each(|org| rig.source.set_routes(org, Mode::Up));
        let frozen = || hanging_orgs().skip(for_good).filter(|org| rig.frozen(*org)).count();
        while frozen() > 0 && rig.started.elapsed() < secs(2000.0) {
            tokio::time::sleep(secs(1.0)).await;
        }
        assert_eq!(frozen(), 0, "{for_good} orgs hang for good");
        assert!(rig.started.elapsed() <= secs(125.0), "{for_good} orgs hang for good: {:?}", rig.started.elapsed());
    }
}

/// The pause of the first org ended long ago, but it waits only for a repair read.
#[tokio::test(start_paused = true)]
async fn an_entry_that_waits_for_a_repair_read_does_not_hold_the_turn() {
    let rig = rig_without_repair().await;
    for org in [OTHER, ORG] {
        rig.cache.org(org).await.expect("available");
        let state = &mut *lock(&rig.cache.inner.state);
        let entry = state.entries.get_mut(&org).expect("an entry");
        entry.failures = 2;
        entry.paused_until = Some(rig.started + secs(if org == OTHER { 1.0 } else { 2.0 }));
    }
    rig.until(5.0).await;
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(6.0).await;
    assert!(!rig.frozen(ORG));
}

#[tokio::test(start_paused = true)]
async fn a_polled_org_that_recovers_is_loaded_while_others_hang_for_good() {
    for for_good in [3, 4] {
        let (rig, _) = polled_orgs(0, 12).await;
        hanging_orgs().for_each(|org| client(&rig, org));
        rig.until(100.0).await;
        let recovered = || hanging_orgs().skip(for_good);
        recovered().for_each(|org| rig.source.set_routes(org, Mode::Up));
        let before: Vec<usize> = recovered().map(|org| rig.source.loads_of(org)).collect();
        rig.until(2000.0).await;
        let loads: Vec<usize> = recovered().zip(before).map(|(org, before)| rig.source.loads_of(org) - before).collect();
        assert!(loads.iter().all(|n| *n >= 60), "{for_good} orgs hang for good: {loads:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_healthy_org_with_two_timeouts_is_loaded_while_others_hang_for_good() {
    // The hanging orgs are older, so the result does not depend on the order of equal entries.
    for for_good in [3, 4] {
        let (rig, streams) = polled_orgs(100, for_good).await;
        hanging_orgs().take(for_good).for_each(|org| client(&rig, org));
        rig.source.set_routes(nth(7), Mode::Hang);
        while rig.source.loads_of(nth(7)) < 3 {
            tokio::time::sleep(secs(0.5)).await;
        }
        rig.source.set_routes(nth(7), Mode::Up);
        let from = rig.started.elapsed().as_secs_f64();
        let mut refused = 0;
        for lookup in 1..=100 {
            rig.until(from + 10.0 * f64::from(lookup)).await;
            refused += usize::from(rig.cache.org(nth(7)).await.is_err());
        }
        let loads = rig.source.loads_of(nth(7)) - 3;
        assert!(loads >= 25 && refused == 0, "{for_good} orgs hang for good: {loads} loads in 1000 s, {refused} lookups refused");
        assert_eq!(ended(&streams), 0, "{for_good} orgs hang for good");
    }
}

/// 1500 s, to keep the test short. In 4000 s, each of the 3000 orgs gets 5 or 6 loads, and this org gets 6.
#[tokio::test(start_paused = true)]
async fn after_one_timeout_above_the_ceiling_an_org_is_loaded_like_the_others() {
    let rig = rig_with_an_old_host().await;
    // This org is the oldest, so its timeout comes first.
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_routes(ORG, Mode::Hang);
    rig.until(0.1).await;
    for i in 0..3000 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set_answer_time(1.0);
    client(&rig, ORG);
    (0..3000).for_each(|i| client(&rig, nth(i)));
    rig.until(31.0).await;
    assert_eq!(rig.source.loads_of(ORG), 2);
    rig.source.set_routes(ORG, Mode::Up);
    rig.until(1531.0).await;
    let org = rig.source.loads_of(ORG) - 2;
    let others = (0..3000).map(|i| rig.source.loads_of(nth(i)) - 1).min().expect("an org");
    assert!(org >= 1 && org >= others, "{org} loads, and each other org at least {others}");
}

/// Above the ceiling, a hanging org with no waiter is loaded after all healthy orgs with one, so almost never. It must
/// not hold the turn of the hanging orgs for that time.
#[tokio::test(start_paused = true)]
async fn a_hanging_org_that_nobody_uses_does_not_hold_the_turn_above_the_ceiling() {
    let rig = rig_with_an_old_host().await;
    // These two are the oldest. Both hang after two timeouts, before the other orgs come.
    for org in [OTHER, ORG] {
        rig.cache.org(org).await.expect("available");
        rig.source.set_routes(org, Mode::Hang);
        tokio::time::sleep(secs(0.002)).await;
    }
    // The loads at 30 s and at 38 s time out.
    rig.until(45.0).await;
    assert!([OTHER, ORG].iter().all(|org| lock(&rig.cache.inner.state).entries[org].hangs()));
    for i in 0..1500 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set_answer_time(1.0);
    // Nobody uses OTHER, and it hangs for good.
    client(&rig, ORG);
    (0..1500).for_each(|i| client(&rig, nth(i)));
    rig.until(600.0).await;
    rig.source.set_routes(ORG, Mode::Up);
    let before: Vec<usize> = (0..1500).map(|i| rig.source.loads_of(nth(i))).collect();
    let org_before = rig.source.loads_of(ORG);
    rig.until(2600.0).await;
    let org = rig.source.loads_of(ORG) - org_before;
    let others = (0..1500).zip(before).map(|(i, before)| rig.source.loads_of(nth(i)) - before).min().expect("an org");
    // Measured: 6 loads, and each other org at least 5.
    assert!(org >= 4 && org + 1 >= others, "{org} loads in 2000 s, and each other org at least {others}");
}

/// The stated cost of the rule: the hanging orgs take one of the four places. With no limit for them, each stream ends.
#[tokio::test(start_paused = true)]
async fn orgs_that_time_out_near_the_ceiling_end_only_some_streams() {
    // Measured: 35 and 235.
    for (orgs, most) in [(800, 40), (1000, 245)] {
        let (rig, streams) = polled_orgs(orgs, 12).await;
        hanging_orgs().for_each(|org| client(&rig, org));
        rig.until(1000.0).await;
        assert!(ended(&streams) <= most, "{orgs} orgs: {} streams ended", ended(&streams));
    }
}

// ---- The repair read ------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn the_repair_read_loads_the_oldest_entry_each_2_s_and_finds_a_silent_change() {
    for orgs in [10, 100] {
        let rig = rig().await;
        let mut streams = rig.streams((0..orgs).map(nth)).await;
        rig.until(9.0).await;
        let loads = rig.source.loads();
        rig.until(69.0).await;
        assert_eq!(rig.source.loads() - loads, 30, "{orgs} orgs");
        rig.source.change_silently(nth(7), &[]);
        let (_, end, at) = streams.remove(7).await.unwrap();
        assert_eq!(end, RouteEnd::Changed);
        assert!(between(at, 69.0, 69.0 + 2.0 * orgs as f64 + 1.0), "{orgs} orgs: {at:?}");
        assert!(streams.iter().all(|s| !s.is_finished()));
    }
}

#[tokio::test(start_paused = true)]
async fn the_repair_read_waits_while_an_entry_of_class_1_to_3_waits() {
    for reseal in [false, true] {
        let rig = rig().await;
        for i in 0..50 {
            rig.cache.org(nth(i)).await.expect("available");
        }
        rig.until(9.0).await;
        rig.source.set_answer_time(1.0);
        let quiet = || (40..50).map(|i| rig.source.loads_of(nth(i))).sum::<usize>();
        // The repair reads find the other orgs first from now on.
        for i in 0..40 {
            lock(&rig.cache.inner.state).entries.get_mut(&nth(i)).expect("an entry").loaded_at = Instant::now();
        }
        let before = quiet();
        for i in 0..40 {
            rig.cache.notice(&if reseal { rig.source.reseal(nth(i)) } else { rig.source.commit(nth(i), &["bot"]) });
        }
        // 40 orgs and 4 places: the last start is at 18 s.
        rig.until(17.9).await;
        assert_eq!(quiet(), before, "reseal: {reseal}");
        rig.until(24.0).await;
        assert!((2..=4).contains(&(quiet() - before)), "{}", quiet() - before);
    }
}

/// Some orgs can never be loaded. They do not take each repair read.
#[tokio::test(start_paused = true)]
async fn a_failed_repair_read_goes_behind_the_other_entries() {
    let rig = rig().await;
    for i in 0..5 {
        rig.cache.org(nth(i)).await.expect("available");
        rig.source.set_routes(nth(i), Mode::Fail(AgentSourceError::Decode("x")));
    }
    // These 5 are younger, so the queue tries the other ones first.
    rig.until(0.1).await;
    let mut streams = rig.streams((5..10).map(nth)).await;
    rig.source.change_silently(nth(7), &[]);
    let (_, end, at) = streams.remove(2).await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 0.0, 21.0), "{at:?}");
}

#[tokio::test(start_paused = true)]
async fn a_refused_repair_read_pauses_the_queue() {
    let rig = rig().await;
    for i in 0..100 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.until(9.0).await;
    rig.source.set(down());
    let loads = rig.source.loads();
    rig.until(69.0).await;
    assert!((10..=13).contains(&(rig.source.loads() - loads)), "one call each 5 s: {}", rig.source.loads() - loads);
}

// ---- The open streams -----------------------------------------------------------------------------

/// An open stream is a read: its org stays in the cache, and the feed shows a later change. The wait costs no load.
#[tokio::test(start_paused = true)]
async fn an_open_stream_keeps_its_org_in_the_cache() {
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    rig.until(9010.0).await;
    assert!(!stream.is_finished(), "nothing changed");
    assert_eq!(rig.source.loads(), 1);
    rig.source.commit(ORG, &["bot", "second"]);
    rig.until(9100.0).await;
    assert!(!stream.is_finished(), "a different agent changed");
    rig.source.commit(ORG, &["second"]);
    let (_, end, at) = stream.await.unwrap();
    assert_eq!(end, RouteEnd::Changed);
    assert!(between(at, 9100.0, 9130.0), "{at:?}");
}

/// The cache is full and drops the org of an open stream. The stream loads it again.
#[tokio::test(start_paused = true)]
async fn a_dropped_entry_does_not_hide_a_change_from_an_open_stream() {
    let (cache, source) = idle_cache();
    let route = cache.route(ORG, "bot").await.expect("available").expect("a route");
    let ended = cache.ended(ORG, &route);
    tokio::pin!(ended);
    assert!(futures::poll!(ended.as_mut()).is_pending());
    lock(&cache.inner.state).entries.remove(&ORG);
    source.commit(ORG, &[]);
    // An org that takes the place of a different one tells it to each stream.
    cache.inner.changes.send_replace(());
    assert_eq!(ended.await, RouteEnd::Changed);
    assert_eq!(source.loads(), 2);

    source.set(down());
    lock(&cache.inner.state).entries.remove(&ORG);
    assert_eq!(cache.ended(ORG, &route).await, RouteEnd::Unavailable, "no entry and no load");
}

// ---- An outage ------------------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn in_an_outage_the_entries_serve_for_300_s_and_no_org_is_loaded() {
    for outage in [down(), Mode::Hang, Mode::Fail(AgentSourceError::Decode("x"))] {
        let rig = rig_without_repair().await;
        let streams = rig.streams((0..200).map(nth)).await;
        let loads = rig.source.loads();
        rig.until(31.0).await;
        // The last good pull was at 30 s.
        rig.source.set(outage);
        rig.until(329.0).await;
        for i in 0..200 {
            let lookup = Instant::now();
            assert!(rig.has_bot(nth(i)).await);
            assert_eq!(lookup.elapsed(), Duration::ZERO);
        }
        for stream in streams {
            let (_, end, at) = stream.await.unwrap();
            assert_eq!(end, RouteEnd::Unavailable);
            assert!(between(at, 330.0, 333.0), "{at:?}");
        }
        for i in 0..200 {
            assert_eq!(rig.cache.org(nth(i)).await, Err(AgentRegistryUnavailable));
        }
        assert_eq!(rig.source.loads(), loads);
    }
}

#[tokio::test(start_paused = true)]
async fn all_streams_share_one_changes_call_at_the_deadline() {
    for outage in [down(), Mode::Hang] {
        let rig = rig().await;
        let streams = rig.streams((0..2000).map(nth)).await;
        rig.source.set(outage);
        rig.until(299.0).await;
        let pulls = rig.source.pulls();
        rig.until(304.0).await;
        assert!(rig.source.pulls() - pulls <= 2, "{}", rig.source.pulls() - pulls);
        for stream in streams {
            assert!(stream.is_finished());
            assert_eq!(stream.await.unwrap().1, RouteEnd::Unavailable);
        }
    }
}

/// The agent host answers again in the last wait of the streams: one pull saves all of them.
#[tokio::test(start_paused = true)]
async fn a_good_pull_at_the_deadline_keeps_the_streams() {
    let rig = rig_without_repair().await;
    let streams = rig.streams((0..200).map(nth)).await;
    rig.source.set(down());
    rig.until(290.0).await;
    rig.source.set(Mode::Up);
    rig.source.set_answer_time(1.0);
    let pulls = rig.source.pulls();
    rig.until(310.0).await;
    assert!(streams.iter().all(|s| !s.is_finished()));
    assert_eq!((rig.source.pulls() - pulls, rig.source.loads()), (1, 200));
}

/// In the pause after a failed pull, a lookup at the deadline gets the result of that pull at once.
#[tokio::test(start_paused = true)]
async fn in_the_pause_after_a_failed_pull_a_lookup_makes_no_call() {
    let rig = rig_without_repair().await;
    let stream = rig.stream(ORG).await;
    rig.source.set(down());
    rig.until(298.0).await;
    rig.cache.request_pull();
    rig.until(299.0).await;
    let pulls = rig.source.pulls();
    rig.source.set(Mode::Up);
    let (_, end, at) = stream.await.unwrap();
    assert_eq!(end, RouteEnd::Unavailable);
    assert!(between(at, 300.0, 300.0), "{at:?}");
    for _ in 0..1000 {
        assert!(rig.cache.org(ORG).await.is_err());
    }
    assert_eq!(rig.source.pulls(), pulls);
    // After the pause, one lookup asks for a pull, and it gets the entry.
    rig.until(303.5).await;
    assert!(rig.has_bot(ORG).await);
    assert_eq!((rig.source.pulls(), rig.source.loads()), (pulls + 1, 1));
}

#[tokio::test(start_paused = true)]
async fn after_an_outage_one_pull_makes_each_entry_usable_again() {
    let rig = rig_without_repair().await;
    for i in 0..200 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set(down());
    rig.until(400.0).await;
    assert!(rig.cache.org(nth(0)).await.is_err());
    rig.source.set(Mode::Up);
    let pulls = rig.source.pulls();
    rig.until(431.0).await;
    for i in 0..200 {
        let lookup = Instant::now();
        assert!(rig.has_bot(nth(i)).await);
        assert_eq!(lookup.elapsed(), Duration::ZERO);
    }
    assert_eq!((rig.source.pulls() - pulls, rig.source.loads()), (1, 200));
}

#[tokio::test(start_paused = true)]
async fn a_lookup_never_starts_a_load_for_an_org_with_an_entry() {
    let rig = rig_without_repair().await;
    rig.cache.org(ORG).await.expect("available");
    rig.until(100.0).await;
    rig.cache.org(ORG).await.expect("usable");
    // Frozen: only the queue loads it, one time in each pause of 5 s.
    rig.source.set_routes(ORG, down());
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    let lookups = futures::future::join_all((0..100).map(|_| rig.cache.org(ORG))).await;
    assert!(lookups.iter().all(Result::is_ok));
    assert_eq!(rig.source.loads(), 2);
    // Not usable.
    rig.source.set(down());
    rig.until(500.0).await;
    let loads = rig.source.loads();
    let lookups = futures::future::join_all((0..100).map(|_| rig.cache.org(ORG))).await;
    assert!(lookups.iter().all(Result::is_err));
    assert!(rig.source.loads() - loads <= 1, "the queue only");
}

/// Many changed orgs, and an agent host that refuses at once. The queue does not call it for each org.
#[tokio::test(start_paused = true)]
async fn a_refused_reload_pauses_the_whole_queue() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    for (i, refusal) in [down(), Mode::Fail(AgentSourceError::Unresolved)].into_iter().enumerate() {
        let rig = rig().await;
        for i in 0..5000 {
            rig.cache.org(nth(i)).await.expect("available");
        }
        rig.source.set(refusal);
        for i in 0..5000 {
            rig.cache.notice(&rig.source.commit(nth(i), &[]));
        }
        let (loads, from) = (rig.source.loads(), rig.started.elapsed().as_secs_f64());
        rig.until(from + 60.0).await;
        let calls = rig.source.loads() - loads;
        assert!((4..=4 * (60 / 5 + 1)).contains(&calls), "{calls}");
        assert_eq!(logs.text().matches("the reloads pause").count(), i + 1, "one line for the outage");
        assert!(!logs.text().contains("the agent routes could not be loaded"), "no line for each org");

        rig.source.set(Mode::Up);
        rig.until(from + 75.0).await;
        assert!((0..5000).all(|i| !rig.frozen(nth(i))), "each entry is loaded");
    }
}

/// A timeout, a decode error and a failed call can be about one org, so the queue goes on with the other ones.
#[tokio::test(start_paused = true)]
async fn a_failure_of_one_org_does_not_pause_the_queue() {
    for mode in [
        Mode::Hang,
        Mode::Fail(AgentSourceError::Timeout),
        Mode::Fail(AgentSourceError::Decode("x")),
        Mode::Fail(AgentSourceError::Rejected("Internal error")),
    ] {
        let rig = rig().await;
        for org in [ORG, OTHER] {
            rig.cache.org(org).await.expect("available");
        }
        rig.source.set_routes(ORG, mode);
        rig.cache.notice(&rig.source.commit(ORG, &[]));
        rig.until(3.5).await;
        rig.cache.notice(&rig.source.commit(OTHER, &[]));
        rig.until(3.6).await;
        assert!(rig.frozen(ORG) && !rig.frozen(OTHER));
    }
}

/// The agent host gives the codes of a link failure for one org too, for example when IAM refuses that org.
fn link_codes() -> [Mode; 2] {
    [down(), Mode::Fail(AgentSourceError::Unavailable("agent host PermissionDenied".to_owned()))]
}

/// 300 orgs with an open stream, and ORG, which is the oldest. The loads of ORG always fail as a link failure does.
async fn an_org_that_looks_like_a_link_failure(rig: &Rig, failure: Mode) -> Vec<Streams> {
    rig.cache.org(ORG).await.expect("available");
    rig.source.set_routes(ORG, failure);
    tokio::time::sleep(secs(0.01)).await;
    let streams = rig.streams((0..300).map(nth)).await;
    rig.source.set_answer_time(1.0);
    streams
}

#[tokio::test(start_paused = true)]
async fn after_a_reset_one_org_with_a_link_code_does_not_stop_the_reloads_of_the_others() {
    for failure in link_codes() {
        let rig = rig_without_repair().await;
        let streams = an_org_that_looks_like_a_link_failure(&rig, failure).await;
        rig.source.registry().epoch = "epoch-2".to_owned();
        // The pull starts at 30 s, and its answer freezes each entry at 31 s.
        rig.until(31.5).await;
        assert!(rig.frozen(ORG) && (0..300).all(|i| rig.frozen(nth(i))));
        // 300 loads of 1 s on 4 places are 75 s. The first failure pauses the queue for 5 s, and the org takes a place
        // for 1 s of each 6 s.
        rig.until(31.0 + 90.0).await;
        let frozen = (0..300).filter(|i| rig.frozen(nth(*i))).count();
        assert_eq!(frozen, 0, "healthy orgs that wait");
        assert!(rig.frozen(ORG));
        rig.until(700.0).await;
        assert_eq!(ended(&streams), 0);
        assert_eq!(rig.cache.org(ORG).await, Err(AgentRegistryUnavailable), "the org itself fails closed");
    }
}

#[tokio::test(start_paused = true)]
async fn in_the_polled_mode_one_org_with_a_link_code_does_not_stop_the_reloads_of_the_others() {
    for failure in link_codes() {
        let rig = rig_with_an_old_host().await;
        let streams = an_org_that_looks_like_a_link_failure(&rig, failure).await;
        client(&rig, ORG);
        // Each entry is due at 30 s. The times are those of the test above.
        rig.until(30.0 + 90.0).await;
        let waiting = (0..300).filter(|i| rig.source.loads_of(nth(*i)) < 2).count();
        assert_eq!(waiting, 0, "healthy orgs that wait");
        rig.until(1000.0).await;
        assert_eq!(ended(&streams), 0);
    }
}

/// A failure is one of the org when a call for a different org, or a pull, was good after the last failure of the org.
#[tokio::test(start_paused = true)]
async fn a_link_code_after_a_good_call_is_a_failure_of_the_org() {
    let rig = rig_without_repair().await;
    rig.cache.org(ORG).await.expect("available");
    // (loads of ORG after the first one, failures that count, is the queue paused).
    let state = || {
        let state = &*lock(&rig.cache.inner.state);
        let paused = state.queue_paused_until.is_some_and(|until| Instant::now() < until);
        (rig.source.loads_of(ORG) - 1, state.entries[&ORG].failures, paused)
    };
    rig.source.set_routes(ORG, down());
    rig.cache.notice(&rig.source.commit(ORG, &[]));
    rig.until(1.0).await;
    assert_eq!(state(), (1, 0, true), "the first failure");
    rig.until(6.0).await;
    assert_eq!(state(), (2, 0, true), "no good call");
    // A first load does not wait for the queue, so the order is always the same.
    rig.cache.org(OTHER).await.expect("available");
    rig.until(11.0).await;
    assert_eq!(state(), (3, 1, false), "a good load of a different org");
    rig.until(16.0).await;
    assert_eq!(state(), (4, 1, true), "no good call after the last failure");
    // The pull at 30 s is good.
    rig.until(36.0).await;
    assert_eq!(state().1, 2, "a good pull");
    rig.source.set_routes(ORG, Mode::Up);
    rig.until(50.0).await;
    assert!(!rig.frozen(ORG));
    let state = lock(&rig.cache.inner.state);
    assert_eq!((state.entries[&ORG].failures, state.entries[&ORG].link_failed_at), (0, None));
}

/// A long outage with many changed orgs: each round of the queue is 4 calls, and no failure counts for an org.
#[tokio::test(start_paused = true)]
async fn in_an_outage_the_queue_makes_one_round_of_calls_each_5_s() {
    let rig = rig().await;
    for i in 0..5000 {
        rig.cache.org(nth(i)).await.expect("available");
    }
    rig.source.set(down());
    for i in 0..5000 {
        rig.cache.notice(&rig.source.commit(nth(i), &[]));
    }
    let mut before = rig.source.loads();
    for minute in 1..=60 {
        rig.until(60.0 * f64::from(minute)).await;
        let calls = rig.source.loads() - before;
        assert!(calls <= 4 * (60 / 5 + 1), "minute {minute}: {calls}");
        before = rig.source.loads();
    }
    assert!(lock(&rig.cache.inner.state).entries.values().all(|e| e.failures == 0), "no failure is one of an org");
}

// ---- The clock, the log and the metrics -----------------------------------------------------------

/// The cache holds instants of a monotonic clock, so a step of the wall clock cannot keep an entry in use. The type is
/// the guard: this test does not compile with a `SystemTime`.
#[tokio::test(start_paused = true)]
async fn the_age_of_an_entry_does_not_depend_on_the_wall_clock() {
    let (cache, _) = idle_cache();
    cache.org(ORG).await.expect("available");
    let state = lock(&cache.inner.state);
    let Entry { loaded_at, last_read, frozen_at, .. } = &state.entries[&ORG];
    let _: (&Instant, &Instant, &Option<Instant>, &Option<Instant>) = (loaded_at, last_read, frozen_at, &state.feed.verified_at);
}

/// The gateway made no call, so there is nothing to protect. A lookup works when the name resolves.
#[tokio::test(start_paused = true)]
async fn an_unresolved_name_gives_no_pause_and_no_log_line() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::INFO);
    let (cache, source) = idle_cache();
    source.set(Mode::Fail(AgentSourceError::Unresolved));
    let rig = start(cache, source);
    assert!(rig.cache.org(ORG).await.is_err());
    rig.source.set(Mode::Up);
    assert!(rig.cache.org(ORG).await.is_ok());
    assert_eq!(rig.source.pulls(), 1);
    assert_eq!(logs.text(), "", "the name lookup has a log line of its own");
}

#[tokio::test(start_paused = true)]
async fn the_log_line_of_a_failed_call_holds_the_cause() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let (cache, source) = idle_cache();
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
    source.set(Mode::Fail(AgentSourceError::Decode("a change has no number")));
    let rig = start(cache, source);
    rig.until(1.0).await;
    assert!(logs.text().contains("a change has no number"), "{}", logs.text());
}

#[tokio::test(start_paused = true)]
async fn an_old_agent_host_gives_one_log_line_for_each_call() {
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();
    let lines = |text| logs.text().matches(text).count();
    let (routes, changes) = ("does not serve AgentRouteService", "does not serve ListAgentRouteChanges");
    let rig = rig().await;
    rig.source.set(Mode::Fail(AgentSourceError::Unsupported));
    for (i, org) in [ORG, OTHER, ORG].into_iter().enumerate() {
        rig.until(31.0 + 30.0 * i as f64).await;
        assert!(rig.cache.org(org).await.is_err());
    }
    assert_eq!((lines(routes), lines(changes)), (1, 1), "{}", logs.text());
    // A good answer ends the state, so a later one gets a line again.
    rig.source.set(Mode::Up);
    rig.until(121.0).await;
    rig.cache.org(ORG).await.expect("available");
    rig.source.set(Mode::Fail(AgentSourceError::Unsupported));
    assert!(rig.cache.org(OTHER).await.is_err());
    rig.until(151.0).await;
    assert_eq!((lines(routes), lines(changes)), (2, 2), "{}", logs.text());
}

#[tokio::test(start_paused = true)]
async fn the_metrics_count_each_call_and_show_the_ages() {
    let (snapshotter, _guard) = record();
    let near = |value: f64, want: f64| assert!((want - 0.05..want + 0.05).contains(&value), "{value}, not {want}");
    let (cache, source) = idle_cache_with(without_repair());
    let seen = Seen::read(&snapshotter);
    for result in LOAD_RESULTS {
        assert_eq!(seen.loads(result), 0.0, "primed");
    }
    for result in PULL_RESULTS {
        assert_eq!(seen.pulls(result), 0.0, "primed");
    }
    for kind in ["route", "polled", "reseal"] {
        assert_eq!(seen.behind(kind), 0.0, "primed");
    }

    // The agent host is down at the start: the age counts from the start, and there is no entry.
    source.set(down());
    let rig = start(cache, source);
    rig.until(60.5).await;
    let seen = Seen::read(&snapshotter);
    assert_eq!(seen.pulls("unavailable"), 3.0);
    near(seen.verified_age(), 60.0);
    near(seen.oldest_age(), 0.0);

    rig.source.set(Mode::Up);
    for org in [ORG, OTHER] {
        rig.cache.org(org).await.expect("available");
    }
    rig.until(90.5).await;
    let seen = Seen::read(&snapshotter);
    assert_eq!((seen.loads("ok"), seen.pulls("ok")), (2.0, 1.0));
    near(seen.verified_age(), 0.0);

    // One org cannot be loaded: its age goes on, and the feed is good.
    rig.source.set_routes(ORG, down());
    rig.source.commit(ORG, &[]);
    rig.until(150.5).await;
    let seen = Seen::read(&snapshotter);
    near(seen.verified_age(), 0.0);
    near(seen.oldest_age(), 60.0);
    assert_eq!(seen.behind("route"), 1.0);

    // An outage of some hours.
    rig.source.set(down());
    rig.until(3750.5).await;
    near(Seen::read(&snapshotter).verified_age(), 3600.0);
}

// ---- Many orgs (spec SMA-1175 section 12) ---------------------------------------------------------

/// A new org each second from `from` to `to`. Give the seconds of the refused ones.
async fn new_orgs_refused(rig: &Rig, from: usize, to: usize) -> Vec<usize> {
    let mut lookups = Vec::new();
    for second in from..to {
        rig.until(second as f64 + 0.5).await;
        let (cache, org) = (Arc::clone(&rig.cache), nth(1_000_000 + second));
        lookups.push(tokio::spawn(async move { cache.org(org).await }));
    }
    rig.until(to as f64 + 4.0).await;
    let mut refused = Vec::new();
    for (second, lookup) in (from..to).zip(lookups) {
        if lookup.await.unwrap().is_err() {
            refused.push(second);
        }
    }
    refused
}

/// A new org each second from `from` to `to`. None is refused.
async fn a_new_org_each_second(rig: &Rig, from: usize, to: usize) {
    assert_eq!(new_orgs_refused(rig, from, to).await, Vec::<usize>::new());
    for second in from..to {
        assert_eq!(rig.source.loads_of(nth(1_000_000 + second)), 1);
        assert!(lock(&rig.cache.inner.state).entries.contains_key(&nth(1_000_000 + second)), "the org of second {second}");
    }
}

#[tokio::test(start_paused = true)]
async fn five_thousand_orgs_with_streams_and_no_change() {
    let mut counts = Vec::new();
    for orgs in [5000, 500] {
        let rig = rig().await;
        let streams = rig.streams((0..orgs).map(nth)).await;
        rig.source.set_answer_time(1.0);
        a_new_org_each_second(&rig, 301, 1000).await;
        assert!(streams.iter().all(|s| !s.is_finished()), "{orgs} orgs: no stream ends");
        for i in 0..orgs {
            assert!(rig.has_bot(nth(i)).await);
        }
        // Each load after the first one of an org is a repair read.
        let repairs = rig.source.loads() - orgs - (301..1000).len();
        assert!((450..=rig.started.elapsed().as_secs() as usize / 2).contains(&repairs), "{orgs} orgs: {repairs}");
        assert!(rig.source.pulls() <= 35, "{}", rig.source.pulls());
        counts.push(rig.source.pulls());
    }
    assert_eq!(counts[0], counts[1], "the calls do not grow with the orgs");
}

#[tokio::test(start_paused = true)]
async fn a_route_notice_for_5000_orgs_keeps_the_pull_and_the_new_orgs_alive() {
    let rig = rig().await;
    let streams = rig.streams((0..5000).map(nth)).await;
    rig.source.set_answer_time(1.0);
    // The change is not one of `bot`, so a loaded org keeps its stream.
    for i in 0..5000 {
        rig.cache.notice(&rig.source.commit(nth(i), &["bot"]));
    }
    let reloaded = || (0..5000).filter(|i| rig.source.loads_of(nth(*i)) > 1).count();
    a_new_org_each_second(&rig, 1, 296).await;
    assert!(between(rig.started.elapsed(), 300.0, 300.0));
    assert!((1100..=1300).contains(&reloaded()), "{}", reloaded());
    rig.until(304.0).await;
    assert_eq!(rig.source.pulls(), 11, "one pull each 30 s");
    about_1200_streams_stay(streams).await;
}

/// The reload queue has 300 s for the 5000 frozen orgs. The streams of the other ones fail closed.
async fn about_1200_streams_stay(streams: Vec<Streams>) {
    let (mut ended, mut open) = (0, 0);
    for stream in streams {
        if !stream.is_finished() {
            open += 1;
            continue;
        }
        let (_, end, at) = stream.await.unwrap();
        assert_eq!(end, RouteEnd::Unavailable);
        assert!(between(at, 300.0, 303.0), "{at:?}");
        ended += 1;
    }
    assert!((1100..=1300).contains(&open), "{open} open, {ended} ended");
}

#[tokio::test(start_paused = true)]
async fn a_reseal_notice_for_5000_orgs_ends_no_stream() {
    let rig = rig().await;
    let streams = rig.streams((0..5000).map(nth)).await;
    rig.source.set_answer_time(1.0);
    for i in 0..5000 {
        rig.cache.notice(&rig.source.reseal(nth(i)));
    }
    a_new_org_each_second(&rig, 1, 1200).await;
    assert!(lock(&rig.cache.inner.state).entries.values().all(|e| e.frozen_at.is_none()));
    rig.until(1500.5).await;
    assert!(streams.iter().all(|s| !s.is_finished()));
    assert_eq!(rig.source.pulls(), 51, "one pull each 30 s");
    for i in 0..5000 {
        assert!(rig.source.loads_of(nth(i)) >= 2, "a reload");
    }
    // The reseals need 1250 s. Then the repair reads start again.
    let more = rig.source.loads() - 2 * 5000 - (1..1200).len();
    assert!((100..=130).contains(&more), "{more}");
}

#[tokio::test(start_paused = true)]
async fn a_reset_with_5000_orgs_keeps_the_pull_and_the_new_orgs_alive() {
    let rig = rig().await;
    let streams = rig.streams((0..5000).map(nth)).await;
    rig.source.set_answer_time(1.0);
    rig.source.registry().epoch = "epoch-2".to_owned();
    rig.cache.request_pull();
    // The pull starts at 1 s and resets the cache at 2 s.
    a_new_org_each_second(&rig, 3, 296).await;
    rig.until(304.0).await;
    assert_eq!(rig.source.pulls(), 12, "one pull each 30 s, and the one on request");
    about_1200_streams_stay(streams).await;
}

#[tokio::test(start_paused = true)]
async fn the_polled_mode_holds_the_orgs_that_the_poll_of_today_holds() {
    let rig = rig_with_an_old_host().await;
    let streams = rig.streams((0..1000).map(nth)).await;
    rig.source.set_answer_time(1.0);
    let refused = new_orgs_refused(&rig, 301, 1000).await;
    let ended = streams.iter().filter(|s| s.is_finished()).count();
    assert_eq!((refused.len(), ended), (0, 0), "(new orgs refused, streams ended)");
}

#[tokio::test(start_paused = true)]
async fn the_polled_mode_above_the_ceiling_is_not_worse_than_today() {
    let rig = rig_with_an_old_host().await;
    let streams = rig.streams((0..1500).map(nth)).await;
    rig.source.set_answer_time(1.0);
    let refused = new_orgs_refused(&rig, 301, 1001).await;
    let ended = streams.iter().filter(|s| s.is_finished()).count();
    assert!(refused.len() <= 102 && ended <= 700, "{} new orgs refused, {ended} streams ended", refused.len());
}
