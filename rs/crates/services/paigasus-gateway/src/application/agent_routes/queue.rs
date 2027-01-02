// SPDX-License-Identifier: Apache-2.0

//! The two background tasks of the route cache (SMA-1175): the pull task reads the change feed, and the reload
//! queue loads the changed orgs again. The pull task never waits for a load, so a long queue does not stop the
//! proof that the other entries are current.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use metrics::{counter, gauge};
use paigasus_observability::names;
use tokio::task::JoinSet;
use tokio::time::Instant;
use uuid::Uuid;

use super::{Entry, Failure, Feed, Inner, lock};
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
    /// Only the sealed form of a credential changed. The entry has no deadline.
    Reseal,
}

impl Class {
    fn of(feed: &Feed, entry: &Entry) -> Option<Self> {
        if entry.frozen_at.is_some() {
            Some(Self::Route)
        } else if feed.covers(entry) && entry.as_of < entry.named.seq {
            Some(Self::Reseal)
        } else {
            None
        }
    }
}

/// What the reload queue does with a free place.
enum Next {
    Load(Uuid),
    /// Nothing is ready. The time is the end of the first pause.
    Wait(Option<Instant>),
}

/// Ends the reload of `org` with a pause when it stored no answer: after a failure, and after a panic of the source.
struct Reloading<'a> {
    inner: &'a Inner,
    org: Uuid,
}

impl Drop for Reloading<'_> {
    fn drop(&mut self) {
        if let Some(entry) = lock(&self.inner.state).entries.get_mut(&self.org).filter(|e| e.reloading) {
            entry.reloading = false;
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
        // Task 7 of SMA-1175 applies the reset.
        return Err(Failure::new("reset", "the cursor does not fit the change numbers of the agent host"));
    }
    if answer.epoch != cursor.epoch {
        return Err(Failure::new("decode", "the changes have a different epoch and no reset"));
    }
    if answer.next_seq < cursor.seq {
        return Err(Failure::new("decode", "next_seq is below the cursor"));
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
        let result = loop {
            if pages == MAX_PAGES {
                break Err(Failure::new("decode", "the changes have too many pages"));
            }
            pages += 1;
            match self.read_page(started).await {
                Ok(Page::Last) => break Ok(()),
                Ok(Page::More) => {}
                Ok(Page::Stale) => {
                    count_pull("stale");
                    started = self.start_pass();
                }
                Err(failure) => break Err(failure),
            }
        };
        count_pull(result.as_ref().map_or_else(|f| f.kind, |()| "ok"));
        self.log_pull(&result);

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

    /// Read one page of the feed and apply it. `started` is the start of the pass.
    async fn read_page(&self, started: Instant) -> Result<Page, Failure> {
        let cursor = lock(&self.state).feed.cursor.clone();
        let answer = tokio::time::timeout(self.settings.load_timeout, self.source.changes(cursor.as_ref()))
            .await
            .map_err(|_| Failure::timeout())??;

        let state = &mut *lock(&self.state);
        // A load moved the cursor during the call. This answer does not name the changes below its own cursor.
        if state.feed.cursor != cursor {
            return Ok(Page::Stale);
        }
        check(cursor.as_ref(), &answer)?;
        let mut work = false;
        for change in &answer.changes {
            work |= state.name(change.org, change.seq, change.route_seq);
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
        state.feed.verified_at = Some(started);
        Ok(Page::Last)
    }

    fn log_pull(&self, result: &Result<(), Failure>) {
        match result {
            Ok(()) => self.changes_unsupported.store(false, Ordering::SeqCst),
            // The name lookup writes the log line.
            Err(Failure { kind: "unresolved", .. }) => {}
            // One line for the state, not one for each pull.
            Err(Failure { kind: "unsupported", .. }) => {
                if !self.changes_unsupported.swap(true, Ordering::SeqCst) {
                    tracing::warn!("the agent host does not serve ListAgentRouteChanges: it is older than this gateway");
                }
            }
            Err(Failure { kind, cause }) => tracing::warn!(kind, cause, "the changes of the agent routes could not be read"),
        }
    }

    fn set_gauges(&self) {
        let state = lock(&self.state);
        let count = |class| state.entries.values().filter(|e| Class::of(&state.feed, e) == Some(class)).count() as f64;
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => "route").set(count(Class::Route));
        gauge!(names::GATEWAY_AGENT_ROUTES_BEHIND, "kind" => "reseal").set(count(Class::Reseal));
        // Before the first good pull, the age counts from the start. So an agent host that never answered shows too.
        gauge!(names::GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS).set(state.feed.verified_at.unwrap_or(self.created_at).elapsed().as_secs_f64());
        // Also an entry that is too old to serve: in a long outage the age goes on.
        let oldest = state.entries.values().map(|e| state.feed.current_at(e).elapsed()).max();
        gauge!(names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS).set(oldest.unwrap_or_default().as_secs_f64());
    }

    /// Load the changed entries again, at most [`REFRESH_CONCURRENCY`] at the same time. An org that waits costs
    /// no task: the queue reads the state when a place is free.
    pub(super) async fn reload_queue(self: &Arc<Self>) {
        let mut running = JoinSet::new();
        loop {
            let mut pause_ends = None;
            while running.len() < REFRESH_CONCURRENCY {
                match self.next_reload() {
                    Next::Load(org) => {
                        running.spawn(Arc::clone(self).reload(org));
                    }
                    Next::Wait(until) => {
                        pause_ends = until;
                        break;
                    }
                }
            }
            tokio::select! {
                () = self.work.notified() => {}
                Some(_) = running.join_next() => {}
                () = tokio::time::sleep_until(pause_ends.unwrap_or_else(Instant::now)), if pause_ends.is_some() => {}
            }
        }
    }

    /// Take the next entry of the queue: the first class, and the oldest entry of it.
    fn next_reload(&self) -> Next {
        let now = Instant::now();
        let state = &mut *lock(&self.state);
        if let Some(until) = state.queue_paused_until.filter(|until| now < *until) {
            return Next::Wait(Some(until));
        }
        let mut next = None;
        let mut pause_ends: Option<Instant> = None;
        for (org, entry) in state.entries.iter().filter(|(_, e)| !e.reloading) {
            let Some(class) = Class::of(&state.feed, entry) else { continue };
            if let Some(until) = entry.paused_until.filter(|until| now < *until) {
                pause_ends = Some(pause_ends.map_or(until, |p| p.min(until)));
                continue;
            }
            let key = (class, entry.frozen_at.unwrap_or(entry.loaded_at));
            if next.is_none_or(|(first, _)| key < first) {
                next = Some((key, *org));
            }
        }
        match next.and_then(|(_, org)| Some((org, state.entries.get_mut(&org)?))) {
            Some((org, entry)) => {
                entry.reloading = true;
                Next::Load(org)
            }
            None => Next::Wait(pause_ends),
        }
    }

    async fn reload(self: Arc<Self>, org: Uuid) {
        let _reloading = Reloading { inner: &self, org };
        let started = Instant::now();
        match self.fetch(org).await {
            Ok(load) => {
                self.reloads_refused.store(false, Ordering::SeqCst);
                let mut state = lock(&self.state);
                // The cache was full and dropped the entry during the call. A new lookup loads the org itself.
                if state.entries.get(&org).is_some_and(|e| e.reloading) {
                    self.store(&mut state, org, &Arc::new(load.routes), load.epoch, load.as_of_seq, started);
                }
            }
            Err(failure) if matches!(failure.kind, "unavailable" | "unresolved") => self.pause_queue(&failure),
            Err(failure) => self.log_failed_load(org, &failure),
        }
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
