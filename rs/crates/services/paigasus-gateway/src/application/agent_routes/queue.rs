// SPDX-License-Identifier: Apache-2.0

//! The two background tasks of the route cache (SMA-1175): the pull task reads the change feed, and the reload
//! queue loads the orgs again that changed, or that the feed does not cover. The pull task never waits for a load,
//! so a long queue does not stop the proof that the other entries are current.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use metrics::{counter, gauge};
use paigasus_observability::names;
use tokio::task::JoinSet;
use tokio::time::Instant;
use uuid::Uuid;

use super::{Entry, Failure, Feed, Inner, NoticeFrom, lock};
use crate::domain::agent_routes::{RouteChanges, RouteCursor};

/// How many reloads run at the same time.
const REFRESH_CONCURRENCY: usize = 4;

/// The most pages that one pull reads. A page has at most 5000 orgs, and the feed has one row for each org, so this
/// is a backlog of 100 000 changed orgs.
pub(super) const MAX_PAGES: usize = 20;

/// Why an entry is in the reload queue. The queue starts the first class first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// The routes can be different from the registry, so the entry is frozen.
    Route,
    /// The feed does not cover the entry, and it is older than `refresh`.
    Polled,
    /// Only the sealed form of a credential changed, or the credential result of a call. The entry has no
    /// deadline.
    Reseal,
}

impl Class {
    /// `None`: the entry does not wait. A covered one can then get a repair read.
    fn of(feed: &Feed, entry: &Entry, refresh: Duration) -> Option<Self> {
        if entry.frozen_at.is_some() {
            Some(Self::Route)
        } else if !feed.covers(entry) {
            (entry.loaded_at.elapsed() >= refresh).then_some(Self::Polled)
        } else {
            (entry.as_of < entry.named.seq).then_some(Self::Reseal)
        }
    }
}

/// What the reload queue does with a free place.
enum Next {
    /// Start the reload with this number.
    Load(Uuid, u64),
    /// Nothing is ready before this time.
    Wait(Instant),
}

/// Ends the reload `number` of `org` with a pause when it stored no answer: after a failure, and after a panic of the
/// source.
struct Reloading<'a> {
    inner: &'a Inner,
    org: Uuid,
    number: u64,
    link_failed: bool,
}

impl Drop for Reloading<'_> {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.inner.state).entries.get_mut(&self.org).filter(|e| e.reloading == Some(self.number)) {
            entry.reloading = None;
            if !self.link_failed {
                entry.failures = entry.failures.saturating_add(1);
            }
            entry.paused_until = Some(Instant::now() + self.inner.settings.failure_pause);
        }
    }
}

/// Can the pull apply `answer` to a request with `cursor`? One wrong value makes the complete answer wrong.
fn check(cursor: Option<&RouteCursor>, answer: &RouteChanges) -> Result<(), Failure> {
    let Some(cursor) = cursor else {
        return if answer.reset {
            Ok(())
        } else {
            Err(Failure::new("decode", "the answer to a request with no cursor is not a reset"))
        };
    };
    if answer.reset {
        return Ok(());
    }
    if answer.epoch != cursor.epoch {
        return Err(Failure::new("decode", "the changes have a different epoch and no reset"));
    }
    if answer.next_seq < cursor.seq {
        return Err(Failure::new("decode", "next_seq is below the cursor"));
    }
    // No load reaches such a number, so its entry would stay frozen.
    if answer.changes.iter().any(|c| c.seq > answer.next_seq || c.route_seq > c.seq) {
        return Err(Failure::new("decode", "a change has a number above next_seq, or a route_seq above its seq"));
    }
    // Without this, a faulty agent host would hold the pull in a loop.
    if !answer.complete && answer.next_seq == cursor.seq {
        return Err(Failure::new("decode", "more changes exist, but next_seq does not move"));
    }
    Ok(())
}

fn count_pull(result: &'static str) {
    counter!(names::GATEWAY_AGENT_ROUTE_PULLS_TOTAL, "result" => result).increment(1);
}

impl Inner {
    /// Read the change feed now, then `refresh` after the start of the last pull, and on a request.
    pub(super) async fn pull_task(&self) {
        let mut due = Instant::now();
        loop {
            let at = {
                let pulls = &lock(&self.state).pulls;
                if pulls.asked { pulls.not_before } else { due.max(pulls.not_before) }
            };
            tokio::select! {
                () = self.pull_asked.notified() => continue,
                () = tokio::time::sleep_until(at) => {}
            }
            due = Instant::now() + self.settings.refresh;
            self.pull().await;
            self.set_gauges();
        }
    }

    /// One pull: drop the idle entries, read the feed to its end, and tell the waiters.
    async fn pull(&self) {
        {
            let mut state = lock(&self.state);
            state.entries.retain(|_, e| e.last_read.elapsed() < self.settings.idle_evict);
            let now = Instant::now();
            state.failed.retain(|_, until| now < *until);
            state.pulls.running = true;
        }
        let mut started = self.start_pass();
        // A dropped answer counts as a page, and a new pass does not start the count again. So each pull ends, also
        // when the agent host always has more changes. The applied pages stay applied, and the next pull goes on.
        let mut pages = 0;
        // Only a reset of an answer of this pull. A load can find one too, and that is not a result of the pull.
        let mut reset = false;
        let result = loop {
            if pages == MAX_PAGES {
                break Err(Failure::new("decode", "the changes have too many pages"));
            }
            pages += 1;
            match self.read_page(started, &mut reset).await {
                Ok(Page::Last) => break Ok(()),
                Ok(Page::More) => {}
                Ok(Page::Stale) => {
                    count_pull("stale");
                    started = self.start_pass();
                }
                Err(failure) => break Err(failure),
            }
        };
        count_pull(match &result {
            Err(failure) => failure.kind,
            Ok(()) if reset => "reset",
            Ok(()) => "ok",
        });
        if reset {
            tracing::warn!("the cursor of the gateway does not fit the change numbers of the agent host: each agent route is loaded again");
        }
        if let Err(failure) = &result {
            self.pull_failed(failure);
        }

        let mut state = lock(&self.state);
        state.pulls.running = false;
        state.pulls.not_before = started + self.settings.pull_gap;
        if result.is_err() {
            state.pulls.not_before = state.pulls.not_before.max(Instant::now() + self.settings.failure_pause);
        }
        self.pull_ended.send_replace(());
    }

    /// The start time of a pass over the feed. The pass serves each request that came before it.
    fn start_pass(&self) -> Instant {
        lock(&self.state).pulls.asked = false;
        Instant::now()
    }

    /// Read one page of the feed and apply it. `started` is the start of the pass. It sets `reset` when the answer is
    /// a reset of the cache.
    async fn read_page(&self, started: Instant, reset: &mut bool) -> Result<Page, Failure> {
        let (cursor, resets) = {
            let state = lock(&self.state);
            (state.feed.cursor.clone(), state.feed.resets)
        };
        let answer = tokio::time::timeout(self.settings.load_timeout, self.source.changes(cursor.as_ref()))
            .await
            .map_err(|_| Failure::timeout())??;

        let state = &mut *lock(&self.state);
        state.good_calls += 1;
        // A load moved the cursor during the call. This answer does not name the changes below its own cursor. After a
        // reset that a load found, the answer can be from the old numbers, also when the cursor has the same value.
        if state.feed.cursor != cursor || state.feed.resets != resets {
            return Ok(Page::Stale);
        }
        check(cursor.as_ref(), &answer)?;
        // The agent host has the feed. This comes before the notices: they are only for entries that the feed covers,
        // and the cursor moves over them now.
        state.feed.polled = false;
        // The first answer, to a request with no cursor, is also a reset, but then no entry has a number.
        let mut work = answer.reset && cursor.is_some();
        if work {
            state.reset();
            *reset = true;
        }
        for change in &answer.changes {
            work |= state.name(change.org, change.seq, change.route_seq, NoticeFrom::Feed);
        }
        if work {
            self.work.notify_one();
        }
        state.feed.cursor = Some(RouteCursor {
            epoch: answer.epoch,
            seq: answer.next_seq,
        });
        if !answer.complete {
            return Ok(Page::More);
        }
        state.drop_unconfirmed(answer.next_seq, started);
        state.feed.verified_at = Some(started);
        Ok(Page::Last)
    }

    fn pull_failed(&self, Failure { kind, cause, .. }: &Failure) {
        match *kind {
            // The name lookup writes the log line.
            "unresolved" => {}
            "unsupported" => {
                let was_polled = std::mem::replace(&mut lock(&self.state).feed.polled, true);
                // One line for the state, not one for each pull.
                if !was_polled {
                    tracing::warn!("the agent host does not serve ListAgentRouteChanges: it is older than this gateway. The gateway loads the agent routes of each org again every 30 s");
                    self.work.notify_one();
                }
            }
            kind => tracing::warn!(kind, cause, "the changes of the agent routes could not be read"),
        }
    }

    fn set_gauges(&self) {
        let state = lock(&self.state);
        let count = |class| state.entries.values().filter(|e| Class::of(&state.feed, e, self.settings.refresh) == Some(class)).count() as f64;
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => "route").set(count(Class::Route));
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => "polled").set(count(Class::Polled));
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => "reseal").set(count(Class::Reseal));
        // Before the first good pull, the age counts from the start. So an agent host that never answered shows too.
        gauge!(names::GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS).set(state.feed.verified_at.unwrap_or(self.created_at).elapsed().as_secs_f64());
        // Also an entry that is too old to serve: in a long outage the age goes on.
        let oldest = state.entries.values().map(|e| state.feed.current_at(e).elapsed()).max();
        gauge!(names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS).set(oldest.unwrap_or_default().as_secs_f64());
    }

    /// Load the entries of the four classes of spec SMA-1175 section 8.4 again, at most [`REFRESH_CONCURRENCY`] at
    /// the same time. An org that waits costs no task: the queue reads the state when a place is free.
    pub(super) async fn reload_queue(self: &Arc<Self>) {
        let mut running = JoinSet::new();
        loop {
            let mut ready_at = None;
            while running.len() < REFRESH_CONCURRENCY {
                match self.next_reload() {
                    Next::Load(org, number) => {
                        running.spawn(Arc::clone(self).reload(org, number));
                    }
                    Next::Wait(until) => {
                        ready_at = Some(until);
                        break;
                    }
                }
            }
            tokio::select! {
                () = self.work.notified() => {}
                Some(_) = running.join_next() => {}
                () = tokio::time::sleep_until(ready_at.unwrap_or_else(Instant::now)), if ready_at.is_some() => {}
            }
        }
    }

    /// Take the next entry of the queue: the first class, and the oldest entry of it. When no entry waits, take the
    /// entry of the repair read, if that is due.
    fn next_reload(&self) -> Next {
        let now = Instant::now();
        let state = &mut *lock(&self.state);
        if let Some(until) = state.queue_paused_until.filter(|until| now < *until) {
            return Next::Wait(until);
        }
        // All hanging orgs together hold one place, so they cannot stop the loads of the others.
        let a_hanging_one_runs = state.entries.values().any(|e| e.hangs() && e.reloading.is_some());
        let mut next = None;
        let mut hanging_ready = Vec::new();
        let mut repair = None;
        let mut ready_at: Option<Instant> = None;
        for (org, entry) in state.entries.iter().filter(|(_, e)| e.reloading.is_none()) {
            let class = Class::of(&state.feed, entry, self.settings.refresh);
            if entry.hangs() && a_hanging_one_runs {
                continue;
            }
            let waits_until = match class {
                None if !state.feed.covers(entry) => Some(entry.loaded_at + self.settings.refresh),
                _ => entry.paused_until.filter(|until| now < *until),
            };
            if let Some(until) = waits_until {
                ready_at = Some(ready_at.map_or(until, |r| r.min(until)));
            } else if let Some(class) = class {
                // Above the ceiling of the polled mode, the places go to the orgs with a waiting lookup or stream. Else
                // orgs that nobody uses now take them, and more streams end than with the poll before SMA-1175.
                let nobody_waits = class == Class::Polled && entry.reloaded.receiver_count() == 0;
                let key = (class, nobody_waits, entry.frozen_at.unwrap_or(entry.loaded_at));
                if entry.hangs() {
                    hanging_ready.push((entry.paused_until, *org, key));
                } else if next.is_none_or(|(first, _)| key < first) {
                    next = Some((key, *org));
                }
            } else {
                // After a failure, the end of the pause counts. So some orgs that cannot be loaded do not take each
                // repair read.
                let key = entry.paused_until.map_or(entry.loaded_at, |until| until.max(entry.loaded_at));
                if repair.is_none_or(|(first, _)| key < first) {
                    repair = Some((key, *org));
                }
            }
        }
        // The hanging entries take turns, so an org that works again gets its load while others still hang: of those
        // that come before each healthy entry, the one whose pause ended first is loaded. One that comes behind a
        // healthy entry takes no turn, because its load can be a long time away.
        let turn = hanging_ready
            .into_iter()
            .filter(|(_, _, key)| next.is_none_or(|(first, _)| *key < first))
            .min_by_key(|(until, org, _)| (*until, *org));
        let mut org = turn.map(|(_, org, _)| org).or(next.map(|(_, org)| org));
        if org.is_none() && state.repair_at <= now {
            // Also with no entry to read. So the queue looks again after one period and sees the new entries.
            state.repair_at = now + self.settings.repair_period;
            org = repair.map(|(_, org)| org);
        }
        match org.and_then(|org| Some((org, state.entries.get_mut(&org)?))) {
            Some((org, entry)) => {
                state.last_reload += 1;
                entry.reloading = Some(state.last_reload);
                Next::Load(org, state.last_reload)
            }
            None => Next::Wait(ready_at.map_or(state.repair_at, |r| r.min(state.repair_at))),
        }
    }

    async fn reload(self: Arc<Self>, org: Uuid, number: u64) {
        let mut reloading = Reloading {
            inner: &self,
            org,
            number,
            link_failed: false,
        };
        let start = lock(&self.state).start_load();
        match self.fetch(org).await {
            Ok(load) => {
                self.reloads_refused.store(false, Ordering::SeqCst);
                let mut state = lock(&self.state);
                // Else the cache was full and dropped the entry during the call. A new lookup loads the org itself.
                if state.entries.get(&org).is_some_and(|e| e.reloading == Some(number)) {
                    self.store(&mut state, org, &Arc::new(load.routes), load.epoch, load.as_of_seq, start);
                }
            }
            Err(failure) if failure.link && !self.is_of_the_org(org, number) => {
                reloading.link_failed = true;
                self.pause_queue(&failure);
            }
            Err(failure) => self.log_failed_load(org, &failure),
        }
    }

    /// A reload failed as a failure of the link does. Is it a failure of this org only? Yes, when a call was good after
    /// the last such failure of the org: the good call was for a different org or for the changes, because a good load
    /// of this org clears the mark. In an outage no call is good, so each failure is one of the link.
    fn is_of_the_org(&self, org: Uuid, number: u64) -> bool {
        let state = &mut *lock(&self.state);
        let entry = state.entries.get_mut(&org).filter(|e| e.reloading == Some(number));
        entry.and_then(|e| e.link_failed_at.replace(state.good_calls)).is_some_and(|last| last < state.good_calls)
    }

    /// The link to the agent host failed, so the next org would fail too. Without this pause, an agent host that
    /// refuses at once would get a call for each changed org every `failure_pause`. A timeout gives no pause: such a
    /// load holds its place for its complete time.
    fn pause_queue(&self, failure: &Failure) {
        lock(&self.state).queue_paused_until = Some(Instant::now() + self.settings.failure_pause);
        // One line for the state, not one for each org.
        if !self.reloads_refused.swap(true, Ordering::SeqCst) {
            tracing::warn!(
                kind = failure.kind,
                cause = failure.cause,
                "the agent host refused a reload of agent routes: the reloads pause and try again"
            );
        }
    }
}

/// What one page of the feed gave.
enum Page {
    /// More changes exist.
    More,
    Last,
    /// The cursor moved during the call, so the answer was dropped.
    Stale,
}
