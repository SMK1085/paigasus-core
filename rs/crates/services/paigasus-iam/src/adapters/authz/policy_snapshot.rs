// SPDX-License-Identifier: Apache-2.0

//! `PolicySnapshot`: the authoritative, in-process compiled Cedar policy set (spec §7,
//! D11, ADR-0013) — decisions evaluate against this even if the accelerator caches
//! (entity-slice, decision) or Redis itself are unavailable.
//!
//! The spec sketches this component as an `ArcSwap<CompiledPolicies>`; this implementation
//! uses `tokio::sync::RwLock<Arc<CompiledPolicies>>` instead (plan Task 13) to avoid adding
//! the `arc-swap` crate for what is not a per-request hot path — policy changes are rare
//! (CRUD / grant / revoke), so an uncontended read-lock's cost is immaterial next to the
//! Postgres + Cedar-compile work a reload already does.
//!
//! **Reload triggers** (D11 / AC1 / AC3): [`PolicySnapshot::reload_if_stale`] recompiles
//! when the store's `policy_gen` DIFFERS from the currently-compiled `r#gen`;
//! [`PolicySnapshot::spawn_reload`] polls that on an interval AND forces an unconditional
//! reload once `ttl` has elapsed since the last successful (re)load, bounding staleness even
//! if the generation counter never visibly moves to this replica (e.g. the `memory` backend
//! under a change made through a different process). A later task's `CedarAuthorizer` also
//! calls `reload_if_stale` synchronously before deciding, so a grant is visible on the same
//! replica immediately (AC1) rather than waiting out the poll interval.
//!
//! **That same-replica immediacy is conditional.** It holds only while the installed
//! generation stamp is authoritative. Once the stamp is PROVISIONAL (the counter was
//! unreadable at the last load — a Redis outage), `reload_if_stale` suppresses request-driven
//! reloads entirely (see the two guards below), so the TTL backstop becomes the ONLY refresh
//! path: a revoke committed during the outage becomes visible on its own replica in up to
//! `ttl + poll` (`authz.policy_cache_ttl_secs + authz.refresh_interval_secs`, ~31s at the
//! defaults), not on the very next decision. `IamConfig::validate` permits
//! `refresh_interval_secs == policy_cache_ttl_secs`, so that worst case is a genuine SUM.
//!
//! **No-lost-update gen stamping:** [`PolicySnapshot::load_and_compile`] reads `policy_gen`
//! *before* `list_all`-ing policies/grants, and stamps the freshly compiled
//! `CompiledPolicies::r#gen` with that pre-load value — never a value read after the load
//! completes. If a concurrent writer's bump lands in the gap between the gen read and the
//! list reads, the stamped gen still undercounts the store's true current gen, so the NEXT
//! `reload_if_stale` still sees itself as stale and reloads again — the concurrent change is
//! delayed by at most one extra reload, never silently dropped.
//!
//! **The generation counter is advisory, never load-bearing** (SMA-470 D-A/D-C). It lives in
//! Redis; the policies and grants themselves live in Postgres. So an unreadable `policy_gen`
//! must not stop a reload: [`PolicySnapshot::load_and_compile`] degrades a failed read to a
//! PROVISIONAL stamp — the caller's last-known generation, carried over — and compiles from
//! Postgres regardless. And because a counter that went BACKWARDS means Redis was reset
//! (`Generations::read` maps a missing key to `0`), `reload_if_stale` reloads on inequality
//! rather than on advance; requiring an advance is what let a `FLUSHALL` freeze the snapshot
//! until process restart.
//!
//! **Two guards keep that from becoming a recompile-per-decision storm.** A provisional stamp
//! was never observed, so comparing it against a live counter read would report permanent
//! staleness — every decision would trigger a full recompile. `reload_if_stale` therefore
//! suppresses request-driven reloads entirely while `SnapshotState::stamp_trusted` is false
//! and leaves refreshing to the TTL backstop, which is unconditional and so always converges
//! (in at most `ttl + poll`). Independently, a single-flight `reload_gate` caps concurrent
//! reloads at one — closing a herd that predates SMA-470, where every in-flight request
//! observing the same bump ran its own full `list_all` + Cedar compile.
//!
//! **Never poisons on a transient error:** every reload path (a manual call, or one iteration
//! of `spawn_reload`'s loop) only swaps in a new compiled snapshot on `Ok` from
//! `load_and_compile`; an `Err` (a transient Postgres hiccup, say) is logged and the previous
//! known-good snapshot keeps serving decisions.
//!
//! **Monotonic-write guard:** [`PolicySnapshot::reload_now`] does not swap in a freshly
//! compiled set unconditionally — [`PolicySnapshot::install_if_fresher`] installs it only if
//! it comes from a load that started strictly later than the one currently installed (SMA-470
//! D-B). Two reloads can race for the write lock and finish out of start order (the one that
//! started EARLIER can acquire the lock AFTER one that started later, e.g. if it was already
//! mid-compile when the second reload started); an unconditional swap would then regress the
//! in-memory snapshot to a stale policy set — transiently un-revoking a revoked grant, say —
//! until the next reload self-heals it. That self-heal window is small but security-adjacent,
//! so the swap itself is guarded rather than relied upon to self-correct.
//!
//! That guard used to compare `CompiledPolicies::r#gen` directly, but `r#gen` is a
//! Redis-sourced counter that can stall, reset, or fail to advance across a reload — exactly
//! the SMA-470 scenario, where a revoke's `policy_gen` bump is lost during a Redis outage.
//! Requiring `r#gen` to strictly advance meant [`PolicySnapshot::spawn_reload`]'s TTL
//! backstop — the mechanism this module docs above describe as bounding staleness even with
//! no visible gen movement — could recompile at the SAME gen forever and never install the
//! result, so the swallowed revoke was never picked up. The guard now orders installs on
//! `load_seq`, a process-local counter claimed once per load regardless of what `policy_gen`
//! reports, so a same-gen recompile can still install.

use cedar_policy::PolicyId;
use metrics::counter;
use paigasus_iam_core::authz::engine::{CompiledPolicies, PolicyEngine};
use paigasus_iam_core::{AuthzError, PolicyStore, RoleGrantStore};
use paigasus_observability::names;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::MutexGuard as AsyncMutexGuard;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

/// The mutable half of [`PolicySnapshot`]'s state: the current compiled policy set plus
/// when it was last (re)loaded — bundled behind one lock so a reload's swap and its
/// TTL-clock reset are always observed together by [`PolicySnapshot::spawn_reload`]'s TTL
/// check.
struct SnapshotState {
    compiled: Arc<CompiledPolicies>,
    loaded_at: Instant,
    /// The `load_seq` of the load whose result is currently installed (SMA-470). The
    /// monotonic-write guard compares THIS, not `compiled.r#gen`: the generation is a
    /// Redis-sourced counter that can stall, reset, or repeat, so it cannot order two loads
    /// — and requiring it to strictly advance is what made the TTL backstop unable to install
    /// a same-generation recompile (defect D-B).
    installed_seq: u64,
    /// `false` when the installed `compiled.r#gen` is a PROVISIONAL stamp — the counter was
    /// unreadable at load time, so the value was carried over rather than observed. The
    /// compiled policy set itself is still fresh (it came from Postgres); only the stamp is
    /// a guess, so it must not be compared against a live counter read (SMA-470 §3.4).
    stamp_trusted: bool,
}

/// The authoritative compiled Cedar policy set, cached in-process and kept fresh via
/// [`PolicyStore::policy_gen`] (D11). Not `Clone` itself — callers share ONE instance across
/// every `AppState` clone via `Arc<PolicySnapshot>` (mirroring
/// `adapters::http::WiredAuthenticator`'s Arc-sharing posture), so a reload triggered through
/// any handle is immediately visible to every other clone.
pub struct PolicySnapshot {
    policies: Arc<dyn PolicyStore>,
    grants: Arc<dyn RoleGrantStore>,
    state: RwLock<SnapshotState>,
    /// Hands out a strictly increasing token per load. Claimed immediately BEFORE the first
    /// Postgres read (see [`Self::load_and_compile`]) so it orders loads by when they read
    /// their data — which is the property the monotonic-write guard actually needs.
    load_seq: AtomicU64,
    /// Single-flight gate: at most one reload runs at a time. A stale [`Self::reload_if_stale`]
    /// caller waits for the gate when a reload is in flight, so its decision sees the new grant
    /// or revoke. The wait is bounded by [`RELOAD_WAIT_BOUND`]. A waiter that finds the snapshot
    /// fresh does not compile again. A waiter does not repeat an attempt that failed while it
    /// waited. Without this gate, every in-flight request observing the same staleness runs
    /// its own full recompile (a pre-existing herd, SMA-470 §3.4 guard 1).
    ///
    /// One exception to the wait: when a wait already timed out on the holder that still holds
    /// the gate, a stale caller does not wait again (see `gate_releases` and `timed_out_on`).
    /// Every holder takes the gate only through [`Self::take_gate`] or [`Self::try_take_gate`],
    /// so every release moves the epoch that this exception compares.
    ///
    /// [`Self::reload_now`] takes the SAME gate with a blocking `lock` too: it is the TTL
    /// backstop, the only thing that can refresh a provisional stamp, so it must never be
    /// skipped merely because a request-driven reload happened to be in flight.
    /// `tokio::sync::Mutex` is FIFO-fair, so each waiter waits for at most the reloads queued
    /// before it.
    ///
    /// Both callers hold the gate across `load_and_compile` AND `install_if_fresher`, so
    /// in-process loads claim their `load_seq` and install in the same order — the
    /// monotonic-write guard is left as a defence for the direct (test/`new`) call paths.
    reload_gate: AsyncMutex<()>,
    /// Counts finished reload attempts (success or failure). Written only while the gate is
    /// held. A waiter reads it BEFORE it waits for the gate: if it moved while the waiter
    /// waited, an attempt finished in that time (see `last_attempt_failed`).
    attempts: AtomicU64,
    /// Whether the most recent finished attempt failed. Written only while the gate is held.
    /// A waiter does not repeat a load that failed while it waited: it decides on the
    /// last-known-good snapshot (fail-open, D1), as a `try_lock` loser did before.
    last_attempt_failed: AtomicBool,
    /// The release epoch of `reload_gate`: it counts releases of the gate. [`GateGuard`]'s `Drop`
    /// adds 1 BEFORE it releases the mutex permit, so the epoch moves before any other task can
    /// hold the gate. This is also true on an early return and on a panic. So while the gate is
    /// held, the epoch names that one holding period, and every new holder (a request-driven
    /// load or the TTL backstop) has a new epoch.
    gate_releases: AtomicU64,
    /// The epoch of a holding period that made a wait time out, or [`NO_TIMED_OUT_HOLDER`]. A
    /// waiter stores the epoch that it read when its `try_lock` failed, not a value read after
    /// its timer, so it can never mark a later holder. While the gate is busy and the epoch
    /// still equals this value, the same holder still holds the gate: a stale caller then does
    /// not wait for it again and decides at once on the current snapshot (fail-open, D1,
    /// counted as `outcome="wait_skipped"`). This skip is a decision on a snapshot that can be
    /// old, so it applies only to a holder that already made a wait time out.
    timed_out_on: AtomicU64,
}

/// The initial [`PolicySnapshot::timed_out_on`]: no wait has timed out. The epoch starts at 0
/// and only counts up, so it can never reach this value.
const NO_TIMED_OUT_HOLDER: u64 = u64::MAX;

/// A held `reload_gate`. Take it only through [`PolicySnapshot::take_gate`] or
/// [`PolicySnapshot::try_take_gate`], so that every release moves the epoch.
struct GateGuard<'a> {
    releases: &'a AtomicU64,
    _permit: AsyncMutexGuard<'a, ()>,
}

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        // `Drop::drop` runs BEFORE the fields drop. So the epoch moves while this holder still
        // has the permit, and the next holder can never see the epoch of this holder.
        self.releases.fetch_add(1, Ordering::SeqCst);
    }
}

/// The longest a stale [`PolicySnapshot::reload_if_stale`] caller waits for the reload gate.
/// When it expires, the call decides on the current snapshot (fail-open, D1) so a slow or hung
/// load cannot hold every decision on the replica. A load normally takes milliseconds.
const RELOAD_WAIT_BOUND: Duration = Duration::from_secs(2);

/// Decides whether a stale caller skips its own load because an attempt failed.
///
/// The rule applies only to a caller that WAITED for the gate. `attempts_before` is read before
/// `try_take_gate`. An attempt that ends between that read and an immediate acquire moves the
/// count, but this caller did not wait for it. It has to run the load, or its decision uses the
/// old snapshot and misses a fresh grant or revoke. The next stale decision loads again.
fn skips_after_failed_attempt(waited: bool, attempts_before: u64, attempts_now: u64, last_attempt_failed: bool) -> bool {
    waited && attempts_now != attempts_before && last_attempt_failed
}

impl PolicySnapshot {
    /// Loads every policy/template + role grant, compiles them, and stamps the result with
    /// the `policy_gen` observed at the START of this load (see the module docs' "no
    /// lost update" note). Builds the `load_seq` counter first so this initial load claims
    /// seq `1` through the exact same [`Self::load_and_compile`] path every later reload
    /// uses — no throwaway empty compile, no double install.
    pub async fn new(policies: Arc<dyn PolicyStore>, grants: Arc<dyn RoleGrantStore>) -> Result<Self, AuthzError> {
        let load_seq = AtomicU64::new(0);
        // `fallback_gen = 0`: nothing is installed yet, so there is no last-known generation
        // to carry over. Booting with an unreadable counter therefore stamps 0 provisionally
        // — which is exactly right, because 0 is also what a never-written counter reads as.
        let (compiled, seq, trusted) = Self::load_and_compile(policies.as_ref(), grants.as_ref(), &load_seq, 0).await?;
        Ok(Self {
            policies,
            grants,
            state: RwLock::new(SnapshotState {
                compiled: Arc::new(compiled),
                loaded_at: Instant::now(),
                installed_seq: seq,
                stamp_trusted: trusted,
            }),
            load_seq,
            reload_gate: AsyncMutex::new(()),
            gate_releases: AtomicU64::new(0),
            timed_out_on: AtomicU64::new(NO_TIMED_OUT_HOLDER),
            attempts: AtomicU64::new(0),
            last_attempt_failed: AtomicBool::new(false),
        })
    }

    /// The current compiled policy set: a read-lock, an `Arc` clone, then release — cheap
    /// enough to call once per decision.
    ///
    /// `async` rather than the sync `fn` a bare `Arc<RwLock<_>>` read might suggest:
    /// `tokio::sync::RwLock`'s only synchronous read, `blocking_read`, panics when called
    /// from within an async execution context — exactly every call site this has
    /// (HTTP/gRPC handlers, the reload loop below).
    pub async fn current(&self) -> Arc<CompiledPolicies> {
        self.state.read().await.compiled.clone()
    }

    /// Reloads iff the store's `policy_gen` differs from the currently-compiled `r#gen`;
    /// otherwise a cheap no-op (one `policy_gen` read, no recompile, no swap).
    ///
    /// **Inequality, not advance** (SMA-470 D-C): a counter that went BACKWARDS means Redis
    /// was reset (`Generations::read` maps a missing key to 0), so the installed stamp is
    /// meaningless and re-stamping is correct. It settles after one reload, because the new
    /// stamp then equals the store's value.
    ///
    /// Two guards keep that from becoming a recompile-per-decision storm: a provisional stamp
    /// (the counter was unreadable at the last load) suppresses request-driven reloads
    /// entirely, and the single-flight gate caps concurrent reloads at one. A stale caller
    /// waits for an in-flight reload, so its decision sees the new grant or revoke. There is
    /// one compile per waiting cohort. A waiter returns without a compile when a load that
    /// started after its `policy_gen` read has installed, also when that load stamped a newer
    /// gen (a burst of bumps). A load that started before the read does not count: it may
    /// predate the grant.
    /// Both guards are evaluated TWICE — once cheaply up front, once again after the gate is
    /// held — because the `policy_gen` read between them is a Redis round-trip the gate does
    /// not cover; see the inline TOCTOU note.
    ///
    /// The wait is bounded. It ends after [`RELOAD_WAIT_BOUND`], and the call then returns `Ok`
    /// and decides on the current snapshot (counted as `outcome="wait_timed_out"`). A waiter
    /// also does not repeat a load that failed while it waited. Both keep the fail-open
    /// behaviour (D1) when Postgres is slow or down.
    ///
    /// After a wait timed out, a later stale caller does not wait for the SAME holder again. It
    /// decides at once on the current snapshot (counted as `outcome="wait_skipped"`), so that
    /// decision can miss a recent grant or revoke. The skip ends when that holder releases the
    /// gate: a new holder (a request-driven load or the TTL backstop) gets the bounded wait again.
    /// A caller that started to wait before the first timeout keeps its own wait.
    ///
    /// Still returns `Err` when `policy_gen()` itself errors — every caller
    /// (`CedarAuthorizer::is_authorized`, [`Self::spawn_reload`]) logs and swallows it, so a
    /// Redis outage degrades a decision to "evaluated against the last-known-good snapshot",
    /// never to a failure (fail-open, D1).
    pub async fn reload_if_stale(&self) -> Result<(), AuthzError> {
        // Scoped so the read guard is released BEFORE `install_if_fresher` takes the write
        // guard below — `tokio::sync::RwLock` is not reentrant, and a writer queued in between
        // would deadlock a read-then-write held across the same task.
        let (current_gen, trusted) = {
            let state = self.state.read().await;
            (state.compiled.r#gen, state.stamp_trusted)
        };
        if !trusted {
            // The installed stamp is a carried-over guess; comparing it to a live read would
            // report permanent staleness. The TTL backstop owns refreshing until the counter
            // is readable again.
            return Ok(());
        }
        let store_gen = self.policies.policy_gen().await?;
        if store_gen == current_gen {
            return Ok(());
        }
        // Every load claims `load_seq + 1` after its own `policy_gen` read and BEFORE its first
        // Postgres read (`list_all`). So a load that installs with a seq above this value started
        // after the `policy_gen` read above, and read the data after the commit that this gen
        // reflects. A load with a seq at or below it may have read the data before that commit,
        // so it does not count.
        let seq_at_read = self.load_seq.load(Ordering::SeqCst);
        // The snapshot is stale and the stamp is trusted, so WAIT for the gate if a reload is
        // already in flight. A `try_lock` here let parallel decisions run on the old snapshot
        // during a reload: a fresh grant was refused, and a revoked grant was still allowed. The
        // re-check below stops a waiter from compiling again once the in-flight reload installed.
        // Read the attempt count BEFORE the wait, so a finished attempt is seen after it.
        let attempts_before = self.attempts.load(Ordering::SeqCst);
        let mut waited = false;
        let _guard = match self.try_take_gate() {
            Some(guard) => guard,
            None => {
                // The gate was busy at the `try_lock`. The release epoch moves before a holder
                // releases its permit, so if the epoch read here still equals `timed_out_on`, the
                // holder that made an earlier wait time out still holds the gate. Read the mark
                // FIRST and the epoch SECOND: a release between the two reads then moves the epoch
                // past the mark, and the call waits. In the other order, such a release goes
                // unseen and the call skips the wait for a holder that is already gone.
                let marked = self.timed_out_on.load(Ordering::SeqCst);
                let epoch = self.gate_releases.load(Ordering::SeqCst);
                if epoch == marked {
                    // Waiting again for the same hung holder would cost every decision the whole
                    // bound (D1). Decide on the current snapshot.
                    tracing::debug!(
                        observed_gen = store_gen,
                        "policy_snapshot: a hung reload is still in flight — not waiting again, deciding on the current snapshot"
                    );
                    counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "wait_skipped").increment(1);
                    return Ok(());
                }
                match tokio::time::timeout(RELOAD_WAIT_BOUND, self.take_gate()).await {
                    Ok(guard) => {
                        waited = true;
                        guard
                    }
                    Err(_) => {
                        // A slow or hung load must not hold every decision (D1). Mark the holder
                        // that this call saw at its `try_lock`: store the epoch read THEN, not a
                        // value read after the timer. If the holder changed during the wait, the
                        // stored epoch is a past one that never matches again, so the cost is one
                        // more bounded wait, never a skip of a healthy holder. No PII here.
                        self.timed_out_on.store(epoch, Ordering::SeqCst);
                        tracing::warn!(
                            current_gen,
                            observed_gen = store_gen,
                            wait_secs = RELOAD_WAIT_BOUND.as_secs(),
                            "policy_snapshot: gave up waiting for an in-flight reload — deciding on the current snapshot"
                        );
                        counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "wait_timed_out").increment(1);
                        return Ok(());
                    }
                }
            }
        };
        if skips_after_failed_attempt(waited, attempts_before, self.attempts.load(Ordering::SeqCst), self.last_attempt_failed.load(Ordering::SeqCst)) {
            // An attempt failed while this call waited. A call that got the gate at once did not
            // wait, so it never reaches this branch. Repeating it would queue every stale
            // decision behind a chain of failing loads. Decide on the last-known-good snapshot.
            tracing::debug!(
                observed_gen = store_gen,
                "policy_snapshot: a reload failed while this call waited — not retrying, deciding on the current snapshot"
            );
            return Ok(());
        }
        // A load that started after this call read `policy_gen` already installed while this call
        // waited. It is at least as fresh as the gen this call observed, even if it stamped a
        // newer gen (a burst of bumps). Do not compile the same data again once per waiter.
        if self.state.read().await.installed_seq > seq_at_read {
            return Ok(());
        }
        // TOCTOU re-check — deliberate, do not "simplify" it away. The `policy_gen()` read above
        // is a Redis round-trip, and the gate was NOT held across it; while Redis is flapping it
        // can stall for seconds. A concurrent `reload_now` (the TTL backstop takes this same gate
        // with a blocking `lock`) can install inside that window, so the `(current_gen, trusted)`
        // pair this call decided on may already be several loads stale. Re-reading under the gate
        // is what actually makes the two guards above hold: without it, a stamp that has JUST
        // gone provisional is ignored and every request stalled in `policy_gen` goes on to
        // recompile the whole policy set — precisely the per-decision storm §3.4 guard 2 exists
        // to prevent. It also keeps `fallback_gen` below equal to what is really installed.
        let (current_gen, trusted) = {
            let state = self.state.read().await;
            (state.compiled.r#gen, state.stamp_trusted)
        };
        if !trusted || store_gen == current_gen {
            return Ok(());
        }
        let (compiled, seq, stamp_trusted) = match Self::load_and_compile(self.policies.as_ref(), self.grants.as_ref(), &self.load_seq, current_gen).await {
            Ok(v) => v,
            Err(err) => {
                // Bounded cardinality: the error itself is never a label (SMA-470) — only the
                // fact that this attempt failed. `install_if_fresher` never runs on this path,
                // so it can't count `failed` on this caller's behalf.
                counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "failed").increment(1);
                self.record_attempt(true);
                return Err(err);
            }
        };
        self.install_if_fresher(compiled, seq, stamp_trusted).await;
        self.record_attempt(false);
        Ok(())
    }

    /// Unconditionally reloads and swaps in the new compiled snapshot. Not exposed directly —
    /// [`Self::spawn_reload`]'s TTL branch calls it as the max-staleness backstop (AC3), and it
    /// is the ONLY path that can refresh a provisional generation stamp back to authoritative.
    ///
    /// Takes the single-flight gate with a BLOCKING `lock`. It must not skip because some
    /// request-driven reload happened to be mid-flight: that would leave the snapshot
    /// suppressed for another whole `ttl` (see [`Self::reload_gate`]).
    ///
    /// [`Self::reload_if_stale`] deliberately does NOT delegate here — it inlines the same
    /// load-and-install because it already holds `reload_gate`, and `tokio::sync::Mutex` is not
    /// reentrant, so calling this from under the gate would deadlock the reload path outright.
    async fn reload_now(&self) -> Result<(), AuthzError> {
        let _guard = self.take_gate().await;
        // The read guard is a statement-scoped temporary — dropped at the `;`, well before
        // `install_if_fresher` takes the write lock.
        let fallback_gen = self.state.read().await.compiled.r#gen;
        let (compiled, seq, trusted) = match Self::load_and_compile(self.policies.as_ref(), self.grants.as_ref(), &self.load_seq, fallback_gen).await {
            Ok(v) => v,
            Err(err) => {
                // This is the TTL backstop's own load — a failure here is the scenario the
                // `IamPolicySnapshotReloadsStalled` alert exists to catch (bounded label, never
                // the error text; see the sibling comment in `reload_if_stale`).
                counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "failed").increment(1);
                self.record_attempt(true);
                return Err(err);
            }
        };
        self.install_if_fresher(compiled, seq, trusted).await;
        self.record_attempt(false);
        Ok(())
    }

    /// Takes `reload_gate` and waits for it. Every holder must take the gate through this
    /// method or [`Self::try_take_gate`]: the returned [`GateGuard`] moves the release epoch
    /// when it drops, which is what the wait skip in [`Self::reload_if_stale`] relies on.
    async fn take_gate(&self) -> GateGuard<'_> {
        GateGuard {
            releases: &self.gate_releases,
            _permit: self.reload_gate.lock().await,
        }
    }

    /// Takes `reload_gate` if it is free, without a wait. See [`Self::take_gate`].
    fn try_take_gate(&self) -> Option<GateGuard<'_>> {
        let permit = self.reload_gate.try_lock().ok()?;
        Some(GateGuard {
            releases: &self.gate_releases,
            _permit: permit,
        })
    }

    /// Records a finished reload attempt. Call it only while `reload_gate` is held.
    fn record_attempt(&self, failed: bool) {
        self.last_attempt_failed.store(failed, Ordering::SeqCst);
        self.attempts.fetch_add(1, Ordering::SeqCst);
    }

    /// Test-only access to the TTL backstop's unconditional reload, so sibling modules'
    /// tests (`cedar_authorizer`) can drive it without making `reload_now` public.
    #[cfg(test)]
    pub(crate) async fn reload_now_for_test(&self) -> Result<(), AuthzError> {
        self.reload_now().await
    }

    /// Installs `compiled` under the write lock iff `seq` is fresher than the installed load's
    /// — the monotonic-write guard. If it isn't (this load lost a race against one that
    /// started later), `compiled` is dropped and `state` is left completely untouched.
    ///
    /// `loaded_at` moves only on an actual install, so a losing no-op reload can never mask
    /// this replica's true staleness from [`Self::spawn_reload`]'s TTL backstop.
    ///
    /// `trusted` records whether this load actually OBSERVED its generation or carried one
    /// over (SMA-470 §3.4). This is also the only place that sees the old and the new flag
    /// together, so it owns the operator-visible transition logging — exactly one line per
    /// state change, rather than one per reload attempt.
    ///
    /// Also owns the `outcome="installed"`/`"rejected"` halves of
    /// `iam_authz_policy_snapshot_reloads_total` (SMA-470 D5) — the third outcome, `"failed"`,
    /// is counted by the two callers themselves, since a load that errors never reaches this
    /// method at all. `installed` is the metric an operator should watch: the TTL backstop
    /// installs one every `authz.policy_cache_ttl_secs` regardless of generation movement, so a
    /// regression of THAT guarantee shows up as `installed` going quiet while the process stays
    /// up — the exact defect this task's alert exists to catch.
    async fn install_if_fresher(&self, compiled: CompiledPolicies, seq: u64, trusted: bool) {
        let mut state = self.state.write().await;
        if seq > state.installed_seq {
            match (state.stamp_trusted, trusted) {
                (true, false) => tracing::warn!("policy_snapshot: policy_gen unreadable — serving a Postgres-compiled snapshot on a provisional generation stamp (fail-open, SMA-470)"),
                (false, true) => tracing::info!("policy_snapshot: policy_gen readable again — the generation stamp is authoritative"),
                _ => {}
            }
            state.stamp_trusted = trusted;
            state.compiled = Arc::new(compiled);
            state.loaded_at = Instant::now();
            state.installed_seq = seq;
            counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "installed").increment(1);
        } else {
            tracing::debug!(rejected_seq = seq, installed_seq = state.installed_seq, "policy_snapshot: discarding an out-of-order reload");
            counter!(names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL, "outcome" => "rejected").increment(1);
        }
    }

    /// Reads `policy_gen` (the pre-load stamp — see the module docs), then `list_all`s
    /// policies and grants and [`PolicyEngine::compile`]s them. `PolicyEngine::compile`
    /// silently skips a grant whose role template is absent (fail-safe: the grant
    /// contributes no permission) — this logs a `tracing::warn!` naming any such grants so
    /// an operator can tell a "dead" grant apart from one that's merely unused.
    ///
    /// Claims `load_seq`'s next token immediately before the first store read, so it orders
    /// loads by when they read their data — which is the property the monotonic-write guard
    /// in [`Self::install_if_fresher`] needs, and the generation counter cannot provide
    /// (SMA-470 D-B). Claiming it any earlier would put the `policy_gen` read — the step
    /// that stalls during exactly the Redis outage this guards against — between the token
    /// and the data it labels.
    ///
    /// **A failed `policy_gen` read never fails the load** (SMA-470 D-A). The counter lives in
    /// Redis; the policy set lives in Postgres. Propagating the error meant a Redis outage
    /// froze the snapshot for as long as Redis was down — including the TTL backstop, so a
    /// revoke committed during the outage was never picked up. Instead the load falls back to
    /// `fallback_gen` (the caller's last-known generation) and reports `trusted = false`, so
    /// the caller knows the stamp it installs is a carry-over rather than an observation.
    ///
    /// The per-attempt line is `debug!`, not `warn!`: at the default `refresh_interval_secs`
    /// of 1 this runs once a second per replica for the whole outage. The one-per-transition
    /// `warn!`/`info!` lives in [`Self::install_if_fresher`], the only place that sees both
    /// the old and the new flag.
    async fn load_and_compile(policies: &dyn PolicyStore, grants: &dyn RoleGrantStore, load_seq: &AtomicU64, fallback_gen: u64) -> Result<(CompiledPolicies, u64, bool), AuthzError> {
        let (observed_gen, trusted) = match policies.policy_gen().await {
            Ok(g) => (g, true),
            Err(err) => {
                tracing::debug!(error = %err, "policy_snapshot: policy_gen unreadable — compiling from Postgres anyway and stamping the last-known generation (fail-open, SMA-470)");
                (fallback_gen, false)
            }
        };
        // Claimed HERE — after the Redis-backed `policy_gen` read, immediately before the first
        // Postgres read — and NOT at the top of this function. `policy_gen()` stalls for whole
        // seconds during exactly the outage this guard exists for, so claiming the token first
        // would let a load hold a LOW seq while it waits and then read NEWER Postgres data than a
        // load that claimed a higher one. `install_if_fresher` would then discard the fresher
        // policy set as "out of order" — the inversion, not a mere delay.
        let seq = load_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let docs = policies.list_all().await?;
        let all_grants = grants.list_for_compile(&docs).await?;

        let mut compiled = PolicyEngine::compile(&docs, &all_grants)?;
        compiled.r#gen = observed_gen;

        let skipped_role_keys: Vec<&str> = all_grants
            .iter()
            .filter(|g| compiled.policy_set.template(&PolicyId::new(&g.role_key)).is_none())
            .map(|g| g.role_key.as_str())
            .collect();
        if !skipped_role_keys.is_empty() {
            tracing::warn!(
                ?skipped_role_keys,
                total_grants = all_grants.len(),
                "policy_snapshot: grant(s) named a role template absent from the compiled policy set — skipped (fail-safe, contributes no permission)"
            );
        }

        Ok((compiled, seq, trusted))
    }

    /// Spawns the background reload loop: every `poll` interval, reload if `policy_gen`
    /// advanced (D11); additionally force an unconditional reload once `ttl` has elapsed
    /// since the last successful (re)load, bounding staleness even with no gen movement
    /// visible on this replica (AC3). Exits cleanly once `shutdown` resolves. A reload
    /// error is logged (`tracing::warn!`) and the loop keeps running on the last-good
    /// snapshot — never poisoned by a transient store error.
    pub fn spawn_reload<S>(self: Arc<Self>, ttl: Duration, poll: Duration, shutdown: S) -> JoinHandle<()>
    where
        S: Future<Output = ()> + Send + 'static,
    {
        tokio::spawn(async move {
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    () = tokio::time::sleep(poll) => {
                        let ttl_elapsed = self.state.read().await.loaded_at.elapsed() >= ttl;
                        let result = if ttl_elapsed { self.reload_now().await } else { self.reload_if_stale().await };
                        if let Err(err) = result {
                            tracing::warn!(error = %err, "policy_snapshot: reload failed; keeping the last-good snapshot");
                        }
                    }
                    () = &mut shutdown => break,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::Utc;
    use paigasus_iam_core::authz::model::PolicyKind;
    use paigasus_iam_core::{GrantScope, PolicyDocument, PrincipalId, PutOutcome, RoleGrant, Transaction};
    use paigasus_kernel::Prn;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tokio::sync::Notify;
    use uuid::Uuid;

    fn principal_prn(n: u128) -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).expect("static test prn parts are valid")
    }

    fn policy_doc(policy_id: &str, kind: PolicyKind, source: &str) -> PolicyDocument {
        let now = Utc::now();
        PolicyDocument {
            policy_id: policy_id.to_string(),
            kind,
            source: source.to_string(),
            description: "test fixture".to_string(),
            system: true,
            created_at: now,
            updated_at: now,
        }
    }

    fn org_admin_template() -> PolicyDocument {
        policy_doc("org_admin", PolicyKind::Template, r#"permit(principal == ?principal, action, resource in ?resource);"#)
    }

    fn role_grant(id: Uuid, role_key: &str) -> RoleGrant {
        RoleGrant {
            id,
            principal: PrincipalId::from_prn(principal_prn(1)),
            role_key: role_key.to_string(),
            scope: GrantScope::Root,
            linked_policy_id: format!("grant:{id}"),
            created_at: Utc::now(),
        }
    }

    fn grant_policy_id(id: Uuid) -> PolicyId {
        PolicyId::new(format!("grant:{id}"))
    }

    /// In-memory `PolicyStore` fake: a `Mutex<Vec<PolicyDocument>>` + an `AtomicU64`
    /// `policy_gen`. `bump_on_next_list` lets a test simulate a concurrent writer's bump
    /// landing exactly inside another caller's `load_and_compile` (see
    /// `reload_captures_gen_before_load_so_a_mid_load_bump_is_not_lost` below);
    /// `park_next_list` lets a test freeze a load mid-flight, holding whatever locks its
    /// caller took (see `the_backstop_waits_out_an_in_flight_request_driven_reload`).
    struct FakePolicyStore {
        docs: Mutex<Vec<PolicyDocument>>,
        gen_counter: AtomicU64,
        bump_during_list: AtomicU64,
        park_armed: AtomicBool,
        /// When set, the parked `list_all()` returns `Err` after it is released.
        fail_after_park: AtomicBool,
        /// Counts `policy_gen()` calls, so a test can tell that a caller has passed its read.
        gen_reads: AtomicU64,
        list_parked: Notify,
        list_released: Notify,
    }

    impl FakePolicyStore {
        fn new(docs: Vec<PolicyDocument>) -> Self {
            Self {
                docs: Mutex::new(docs),
                gen_counter: AtomicU64::new(0),
                bump_during_list: AtomicU64::new(0),
                park_armed: AtomicBool::new(false),
                fail_after_park: AtomicBool::new(false),
                gen_reads: AtomicU64::new(0),
                list_parked: Notify::new(),
                list_released: Notify::new(),
            }
        }

        /// Arms a one-shot side effect: the NEXT `list_all()` call bumps `gen` by `amount`
        /// as well, simulating a second writer's `bump_policy_gen` landing in the window
        /// between a caller's `policy_gen()` read and its `list_all()` read.
        fn bump_on_next_list(&self, amount: u64) {
            self.bump_during_list.store(amount, Ordering::SeqCst);
        }

        /// Arms a one-shot park: the NEXT `list_all()` call announces itself (see
        /// [`Self::await_parked_list`]) and then blocks until [`Self::release_parked_list`],
        /// simulating a slow Postgres read. Its caller stays inside `load_and_compile` for
        /// as long as the test likes — and so keeps holding `PolicySnapshot::reload_gate`.
        fn park_next_list(&self) {
            self.park_armed.store(true, Ordering::SeqCst);
        }

        /// Resolves once the armed `list_all()` has actually parked. `Notify::notify_one`
        /// stores a permit when nobody is waiting yet, so this is order-independent — the
        /// park can happen before or after this call.
        async fn await_parked_list(&self) {
            self.list_parked.notified().await;
        }

        /// Makes the parked `list_all()` fail once it is released.
        fn fail_parked_list(&self) {
            self.fail_after_park.store(true, Ordering::SeqCst);
        }

        fn release_parked_list(&self) {
            self.list_released.notify_one();
        }

        /// Appends a policy document, simulating a write landing in Postgres. A `list_all()`
        /// currently parked will NOT see it — it snapshots `docs` before parking — which is
        /// what makes an earlier load's compiled result distinguishable from a later one's.
        fn add_doc(&self, doc: PolicyDocument) {
            self.docs.lock().unwrap().push(doc);
        }
    }

    #[async_trait]
    impl PolicyStore for FakePolicyStore {
        async fn list_all(&self) -> Result<Vec<PolicyDocument>, AuthzError> {
            let pending = self.bump_during_list.swap(0, Ordering::SeqCst);
            if pending > 0 {
                self.gen_counter.fetch_add(pending, Ordering::SeqCst);
            }
            // Snapshot the documents BEFORE parking (and drop the guard at the `;` — it must
            // not be held across the await below): this load's view of Postgres is the one it
            // had when it started, so a write landing while it is parked stays invisible to it.
            let docs = self.docs.lock().unwrap().clone();
            if self.park_armed.swap(false, Ordering::SeqCst) {
                self.list_parked.notify_one();
                self.list_released.notified().await;
                if self.fail_after_park.swap(false, Ordering::SeqCst) {
                    return Err(AuthzError::Backend("simulated postgres failure".into()));
                }
            }
            Ok(docs)
        }

        async fn put(&self, _doc: &PolicyDocument) -> Result<(), AuthzError> {
            unimplemented!("policy_snapshot tests never write through PolicyStore::put")
        }

        async fn delete(&self, _policy_id: &str) -> Result<(), AuthzError> {
            unimplemented!("policy_snapshot tests never write through PolicyStore::delete")
        }

        async fn put_in(&self, _tx: &dyn Transaction, _doc: &PolicyDocument) -> Result<PutOutcome, AuthzError> {
            unimplemented!("policy_snapshot tests never write through PolicyStore::put_in")
        }

        async fn delete_in(&self, _tx: &dyn Transaction, _policy_id: &str) -> Result<bool, AuthzError> {
            unimplemented!("policy_snapshot tests never write through PolicyStore::delete_in")
        }

        async fn policy_gen(&self) -> Result<u64, AuthzError> {
            self.gen_reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.gen_counter.load(Ordering::SeqCst))
        }

        async fn bump_policy_gen(&self) -> Result<u64, AuthzError> {
            Ok(self.gen_counter.fetch_add(1, Ordering::SeqCst) + 1)
        }
    }

    /// A `PolicyStore` fake whose `policy_gen()` returns `Ok(first)` for the first `ok_calls`
    /// calls and errors afterwards — simulating a Redis-backed counter that was readable at
    /// construction and then went away. Erroring from the very first call would make
    /// "stamped the last-known gen" and "stamped 0" indistinguishable.
    ///
    /// `heal` re-arms it with a NEW value, which is how the flapping case (`policy_gen`
    /// readable again, reporting a generation that differs from the provisional stamp) is
    /// reached — see `a_flapping_counter_is_suppressed_until_the_backstop_re_trusts_the_stamp`.
    struct FlakyGenPolicyStore {
        docs: Mutex<Vec<PolicyDocument>>,
        first: AtomicU64,
        ok_calls: AtomicU64,
    }

    impl FlakyGenPolicyStore {
        fn new(docs: Vec<PolicyDocument>, first: u64, ok_calls: u64) -> Self {
            Self {
                docs: Mutex::new(docs),
                first: AtomicU64::new(first),
                ok_calls: AtomicU64::new(ok_calls),
            }
        }

        /// Redis comes back, reporting `value` for the next `ok_calls` reads.
        fn heal(&self, value: u64, ok_calls: u64) {
            self.first.store(value, Ordering::SeqCst);
            self.ok_calls.store(ok_calls, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl PolicyStore for FlakyGenPolicyStore {
        async fn list_all(&self) -> Result<Vec<PolicyDocument>, AuthzError> {
            Ok(self.docs.lock().unwrap().clone())
        }

        async fn put(&self, _doc: &PolicyDocument) -> Result<(), AuthzError> {
            unimplemented!("never written in these tests")
        }

        async fn delete(&self, _policy_id: &str) -> Result<(), AuthzError> {
            unimplemented!("never written in these tests")
        }

        async fn put_in(&self, _tx: &dyn Transaction, _doc: &PolicyDocument) -> Result<PutOutcome, AuthzError> {
            unimplemented!("never written in these tests")
        }

        async fn delete_in(&self, _tx: &dyn Transaction, _policy_id: &str) -> Result<bool, AuthzError> {
            unimplemented!("never written in these tests")
        }

        async fn policy_gen(&self) -> Result<u64, AuthzError> {
            if self.ok_calls.load(Ordering::SeqCst) > 0 {
                self.ok_calls.fetch_sub(1, Ordering::SeqCst);
                Ok(self.first.load(Ordering::SeqCst))
            } else {
                Err(AuthzError::Backend("simulated generations-redis outage".into()))
            }
        }

        async fn bump_policy_gen(&self) -> Result<u64, AuthzError> {
            Err(AuthzError::Backend("simulated generations-redis outage".into()))
        }
    }

    /// In-memory `RoleGrantStore` fake: a plain `Mutex<Vec<RoleGrant>>`. Bumping
    /// `policy_gen` after a `grant()` call is the TEST's job here — `RoleGrantStore` itself
    /// never touches the generation counter (only `PolicyStore::bump_policy_gen` does); the
    /// real `PgRoleGrantStore` adapter composes both via a shared `Generations` handle,
    /// which these two independent fakes don't need to replicate for these unit tests.
    struct FakeRoleGrantStore {
        grants: Mutex<Vec<RoleGrant>>,
    }

    impl FakeRoleGrantStore {
        fn new(grants: Vec<RoleGrant>) -> Self {
            Self { grants: Mutex::new(grants) }
        }
    }

    #[async_trait]
    impl RoleGrantStore for FakeRoleGrantStore {
        async fn grant(&self, g: &RoleGrant) -> Result<(), AuthzError> {
            self.grants.lock().unwrap().push(g.clone());
            Ok(())
        }

        async fn revoke(&self, id: Uuid) -> Result<(), AuthzError> {
            self.grants.lock().unwrap().retain(|g| g.id != id);
            Ok(())
        }

        // Txn-scoped twins (SMA-446, Slice B): this fake has no real backing transaction, so
        // `tx` is ignored and the mutation applies immediately — mirrors `grant`/`revoke`
        // above, which never used a `Transaction` either.
        async fn grant_in(&self, _tx: &dyn Transaction, g: &RoleGrant) -> Result<(), AuthzError> {
            self.grants.lock().unwrap().push(g.clone());
            Ok(())
        }

        async fn revoke_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<bool, AuthzError> {
            let mut grants = self.grants.lock().unwrap();
            let before = grants.len();
            grants.retain(|g| g.id != id);
            Ok(grants.len() != before)
        }

        async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError> {
            Ok(self.grants.lock().unwrap().clone())
        }

        async fn list_by_principal(&self, _p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError> {
            unimplemented!("policy_snapshot tests never query by principal")
        }

        async fn find(&self, id: Uuid) -> Result<Option<RoleGrant>, AuthzError> {
            Ok(self.grants.lock().unwrap().iter().find(|g| g.id == id).cloned())
        }
    }

    /// SMA-470 D5: every reload outcome is counted, so a regression of the TTL backstop
    /// (which would show as reloads that never reach `outcome="installed"`) is visible.
    #[tokio::test]
    async fn reload_records_the_snapshot_reload_counter() {
        let handle = paigasus_observability::init("test-policy-snapshot-reload-metric");
        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        snapshot.reload_now().await.expect("reload succeeds");

        let out = handle.render();
        assert!(out.contains("iam_authz_policy_snapshot_reloads_total"), "expected the reload counter:\n{out}");
        assert!(out.contains(r#"outcome="installed""#), "expected an outcome=\"installed\" label:\n{out}");
    }

    #[tokio::test]
    async fn initial_snapshot_compiles_seeded_policies_and_grants() {
        let base = policy_doc("base-allow-list", PolicyKind::Static, r#"permit(principal, action, resource);"#);
        let grant_id = Uuid::from_u128(100);
        let grant = role_grant(grant_id, "org_admin");

        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template(), base]));
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![grant]));

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        let compiled = snapshot.current().await;

        assert!(compiled.policy_set.policy(&PolicyId::new("base-allow-list")).is_some());
        assert!(compiled.policy_set.policy(&grant_policy_id(grant_id)).is_some());
        assert_eq!(compiled.r#gen, 0);
    }

    #[tokio::test]
    async fn reload_if_stale_recompiles_after_a_grant_and_gen_bump() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        let before = snapshot.current().await;
        assert_eq!(before.r#gen, 0);

        let grant_id = Uuid::from_u128(200);
        let grant = role_grant(grant_id, "org_admin");
        grants_store.grant(&grant).await.unwrap();
        policies_store.bump_policy_gen().await.unwrap();

        snapshot.reload_if_stale().await.expect("reload succeeds");
        let after = snapshot.current().await;

        assert!(!Arc::ptr_eq(&before, &after), "a stale reload must swap in a new compiled Arc");
        assert_eq!(after.r#gen, 1);
        assert!(before.policy_set.policy(&grant_policy_id(grant_id)).is_none());
        assert!(after.policy_set.policy(&grant_policy_id(grant_id)).is_some());
    }

    #[tokio::test]
    async fn reload_if_stale_is_a_no_op_without_a_gen_bump() {
        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        let before = snapshot.current().await;

        snapshot.reload_if_stale().await.expect("no-op reload still returns Ok");
        let after = snapshot.current().await;

        assert!(Arc::ptr_eq(&before, &after), "no gen bump means no swap");
        assert_eq!(after.r#gen, before.r#gen);
    }

    /// Proves the "no lost update" semantics from the module docs: `load_and_compile`
    /// stamps the compiled `r#gen` with the value observed BEFORE its `list_all()` calls,
    /// not one read after they complete. A `FakePolicyStore::bump_on_next_list` simulates a
    /// second writer's bump landing exactly inside that window; the first reload must
    /// stamp the OLDER (pre-load) gen, and a follow-up `reload_if_stale` must still detect
    /// staleness and pick up the bump that landed mid-load.
    #[tokio::test]
    async fn reload_captures_gen_before_load_so_a_mid_load_bump_is_not_lost() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        assert_eq!(snapshot.current().await.r#gen, 0);

        // An ordinary bump to gen 1 (some other change), then arm the "concurrent writer"
        // hook: the NEXT `list_all()` call — which happens inside the reload this triggers
        // — bumps gen again, from 1 to 2, simulating a second writer's change landing in
        // the gap between `reload_if_stale`'s gen read and its `list_all()` reads.
        policies_store.bump_policy_gen().await.unwrap();
        policies_store.bump_on_next_list(1);

        snapshot.reload_if_stale().await.expect("reload succeeds");
        let first_reload = snapshot.current().await;
        assert_eq!(first_reload.r#gen, 1, "must stamp the pre-load gen, not a gen read after the concurrent bump lands mid-load");
        assert_eq!(
            policies_store.policy_gen().await.unwrap(),
            2,
            "the simulated concurrent writer's bump did land, just after our gen read"
        );

        snapshot.reload_if_stale().await.expect("second reload succeeds");
        let second_reload = snapshot.current().await;
        assert_eq!(
            second_reload.r#gen, 2,
            "the follow-up reload must still see itself as stale and pick up the bump that would otherwise be lost"
        );
        assert!(!Arc::ptr_eq(&first_reload, &second_reload));
    }

    /// SMA-470 D-B: the TTL backstop (`spawn_reload`'s `ttl_elapsed` branch calls
    /// `reload_now` unconditionally) must actually INSTALL a recompile when the generation
    /// counter has not moved — the exact case the module docs say the backstop exists for.
    /// Before this fix `install_if_newer` required a strictly greater gen, so the backstop
    /// recompiled and discarded on every poll, forever, and a grant/revoke whose bump was
    /// swallowed was never picked up.
    #[tokio::test]
    async fn ttl_backstop_installs_a_same_gen_recompile() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        assert_eq!(snapshot.current().await.r#gen, 0);

        // A grant lands in Postgres but its `policy_gen` bump is LOST (Redis down) — SMA-470's
        // scenario, in the grant direction so the effect is easy to observe.
        let grant_id = Uuid::from_u128(700);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();

        snapshot.reload_now().await.expect("reload_now succeeds");

        let after = snapshot.current().await;
        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_some(),
            "the TTL backstop must install a same-gen recompile — otherwise a swallowed bump is never recovered"
        );
    }

    /// SMA-470: the backstop must also reset the TTL clock when it installs, so
    /// `spawn_reload` stops re-entering the `ttl_elapsed` branch on every poll.
    #[tokio::test]
    async fn a_same_gen_backstop_install_resets_the_ttl_clock() {
        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        let before = snapshot.state.read().await.loaded_at;

        tokio::time::sleep(Duration::from_millis(5)).await;
        snapshot.reload_now().await.expect("reload_now succeeds");

        assert!(snapshot.state.read().await.loaded_at > before, "an installed recompile must refresh loaded_at");
    }

    /// SMA-470: the monotonic-write guard's intent is preserved, now expressed over the load
    /// sequence rather than the generation — a load that STARTED earlier must never overwrite
    /// one that started later, even if it reaches the write lock last. This replaces the old
    /// `install_if_newer_rejects_an_older_gen_arriving_after_a_newer_one_is_installed`.
    ///
    /// Deliberately does NOT bump `policy_gen` between the two loads — both `older` and
    /// `newer` observe the SAME generation (0), the swallowed-bump scenario SMA-470 is about.
    /// This is the case where the two orderings diverge: a gen-based guard sees `newer.r#gen
    /// == older.r#gen == 0`, so `newer.r#gen > 0` is false and it would reject the newer load
    /// outright, never installing the grant at all — the guard fails silently rather than
    /// merely picking the wrong winner. The seq-based guard installs `newer` correctly (`3 >
    /// 1`) and then correctly rejects `older` arriving second (`2 > 3` is false), which is
    /// what this test proves.
    #[tokio::test]
    async fn install_if_fresher_rejects_an_older_load_arriving_after_a_newer_one() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");

        // The "older" load starts first and so claims the lower seq — still at gen 0, no
        // grant yet.
        let (older, older_seq, older_trusted) = PolicySnapshot::load_and_compile(policies_store.as_ref(), grants_store.as_ref(), &snapshot.load_seq, 0)
            .await
            .expect("compiles");

        // A grant lands, but its `policy_gen` bump is LOST (Redis down) — the "newer" load
        // starts after it and claims the higher seq, still observing gen 0.
        let grant_id = Uuid::from_u128(900);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        let (newer, newer_seq, newer_trusted) = PolicySnapshot::load_and_compile(policies_store.as_ref(), grants_store.as_ref(), &snapshot.load_seq, 0)
            .await
            .expect("compiles");
        assert_eq!(newer.r#gen, older.r#gen, "both loads must observe the same generation — this is the case seq-ordering exists for");
        assert!(newer_seq > older_seq);

        // The newer load wins the race to the write lock.
        snapshot.install_if_fresher(newer, newer_seq, newer_trusted).await;
        let installed = snapshot.current().await;
        assert!(installed.policy_set.policy(&grant_policy_id(grant_id)).is_some());

        // The older load arrives second — the guard must reject it rather than regress.
        snapshot.install_if_fresher(older, older_seq, older_trusted).await;
        let after = snapshot.current().await;

        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_some(),
            "an older-seq load must never overwrite a newer installed one"
        );
        assert!(Arc::ptr_eq(&installed, &after), "the rejected install must leave the installed Arc untouched");
    }

    /// SMA-470 D-A: a Redis outage must not stop the snapshot reloading. Policies and grants
    /// live in POSTGRES; only the generation stamp comes from Redis, so an unreadable counter
    /// must degrade to a provisional stamp, never to a failed reload.
    #[tokio::test]
    async fn reload_survives_an_unreadable_policy_gen() {
        // One successful read (consumed by `new()`), then the counter goes away.
        let policies_store = Arc::new(FlakyGenPolicyStore::new(vec![org_admin_template()], 5, 1));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        assert_eq!(snapshot.current().await.r#gen, 5);

        // A grant lands while Redis is down — its bump is swallowed.
        let grant_id = Uuid::from_u128(710);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();

        // The TTL backstop still installs fresh Postgres data.
        snapshot.reload_now().await.expect("a Redis outage must not fail the reload");

        let after = snapshot.current().await;
        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_some(),
            "must compile fresh Postgres data with the counter unreadable"
        );
        assert_eq!(after.r#gen, 5, "must stamp the LAST-KNOWN gen, not 0");
    }

    /// SMA-470 D-C: after a Redis data loss the counter reads back 0 (`Generations::read` maps
    /// a missing key to 0). `reload_if_stale` must treat any INEQUALITY as staleness — a
    /// regression means the counter was reset and our stamp is meaningless. Before this fix
    /// `0 <= N` short-circuited and the backstop's `0 > N` install was rejected, freezing the
    /// snapshot until process restart.
    #[tokio::test]
    async fn gen_regression_after_a_redis_flush_still_reloads() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        for _ in 0..3 {
            policies_store.bump_policy_gen().await.unwrap();
        }
        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        assert_eq!(snapshot.current().await.r#gen, 3);

        // Redis is flushed: the counter restarts from 0, then a later grant bumps it to 1.
        policies_store.gen_counter.store(0, Ordering::SeqCst);
        let grant_id = Uuid::from_u128(800);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.bump_policy_gen().await.unwrap();

        snapshot.reload_if_stale().await.expect("reload succeeds");

        let after = snapshot.current().await;
        assert!(after.policy_set.policy(&grant_policy_id(grant_id)).is_some(), "a reset counter must not freeze the snapshot");
        assert_eq!(after.r#gen, 1, "the snapshot re-stamps to the store's post-reset value");

        // And it settles: equal gens are a cheap no-op, not a reload loop.
        let installed = snapshot.current().await;
        snapshot.reload_if_stale().await.expect("second call succeeds");
        assert!(Arc::ptr_eq(&installed, &snapshot.current().await), "equal gens must not reload");
    }

    /// SMA-470 §3.4 guard 2: while the stamp is PROVISIONAL (the counter was unreadable at the
    /// last load), request-driven reloads are suppressed and refreshing is left to the TTL
    /// backstop. Without this, a flapping Redis — `reload_if_stale`'s read succeeding with N
    /// while `load_and_compile`'s read fails and stamps M != N — yields permanent inequality,
    /// i.e. a full policy recompile on EVERY authorization decision, indefinitely.
    #[tokio::test]
    async fn a_provisional_stamp_suppresses_request_driven_reloads() {
        // `new()` consumes one Ok(5); `reload_now` below then fails its gen read and stamps
        // provisionally; the next `policy_gen()` (from `reload_if_stale`) also errors.
        let policies_store = Arc::new(FlakyGenPolicyStore::new(vec![org_admin_template()], 5, 1));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        snapshot.reload_now().await.expect("backstop reload succeeds with a provisional stamp");
        assert!(!snapshot.state.read().await.stamp_trusted, "the stamp is provisional after an unreadable gen read");

        let installed = snapshot.current().await;
        snapshot.reload_if_stale().await.expect("must not error");
        assert!(
            Arc::ptr_eq(&installed, &snapshot.current().await),
            "a provisional stamp must suppress request-driven reloads — the backstop owns refreshing"
        );
    }

    /// The FLAPPING half of §3.4 guard 2, and the reason suppressing is safe.
    ///
    /// `a_provisional_stamp_suppresses_request_driven_reloads` above only ever sees a
    /// permanently-down counter, so it would also pass against an implementation that merely
    /// swallowed `reload_if_stale`'s `policy_gen` error. The scenario the guard actually
    /// exists for is Redis coming BACK with a value that differs from the provisional stamp:
    /// there, an unguarded `reload_if_stale` sees genuine inequality and recompiles the whole
    /// policy set on every single decision.
    ///
    /// Phase 2 is the safety argument for suppressing at all: the TTL backstop is
    /// unconditional and takes the reload gate with a blocking `lock`, so it always runs, and
    /// the first backstop pass that observes a readable counter re-trusts the stamp and hands
    /// request-driven reloads back. A provisional stamp is therefore bounded by one `ttl`, not
    /// permanent.
    #[tokio::test]
    async fn a_flapping_counter_is_suppressed_until_the_backstop_re_trusts_the_stamp() {
        let policies_store = Arc::new(FlakyGenPolicyStore::new(vec![org_admin_template()], 5, 1));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        // gen 5, trusted → the counter goes away → the backstop stamps 5 provisionally.
        let snapshot = PolicySnapshot::new(policies, grants).await.expect("build succeeds");
        snapshot.reload_now().await.expect("backstop reload succeeds with a provisional stamp");
        assert!(!snapshot.state.read().await.stamp_trusted);

        // Phase 1 — Redis is back, reporting 9. That differs from the provisional 5, so an
        // unguarded `reload_if_stale` would recompile here (and on every later decision).
        policies_store.heal(9, 100);
        let grant_id = Uuid::from_u128(720);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();

        let installed = snapshot.current().await;
        snapshot.reload_if_stale().await.expect("must not error");
        assert!(
            Arc::ptr_eq(&installed, &snapshot.current().await),
            "a readable-but-differing counter must not reload while the stamp is provisional — that is the recompile-per-decision storm"
        );

        // Phase 2 — the backstop runs, observes the counter, and re-trusts the stamp.
        snapshot.reload_now().await.expect("the backstop always runs");
        let after = snapshot.current().await;
        assert!(snapshot.state.read().await.stamp_trusted, "an observed gen must restore the stamp to authoritative");
        assert_eq!(after.r#gen, 9, "the backstop re-stamps to the counter's live value");
        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_some(),
            "and installs the Postgres data written during the outage"
        );

        // Request-driven reloads are live again, and settled: equal gens are a no-op.
        snapshot.reload_if_stale().await.expect("reload_if_stale is live again");
        assert!(Arc::ptr_eq(&after, &snapshot.current().await), "a re-trusted stamp equal to the store's gen must not reload");
    }

    /// Lets the just-spawned reload loop run up to its first `sleep(poll)`, then drives one
    /// poll tick and gives the woken loop enough scheduler turns to run a whole reload
    /// (`load_and_compile` + `install_if_fresher`) to completion.
    ///
    /// The pre-advance yields are not cosmetic: under a paused clock a timer created AFTER an
    /// `advance` is scheduled relative to the already-advanced now, so advancing before the
    /// loop has registered its sleep would silently fire nothing.
    async fn tick_reload_loop(poll: Duration) {
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(poll).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// SMA-470 D-B, through the REAL `spawn_reload` loop — no Docker, no wall-clock sleeps.
    /// Pins the TTL backstop end to end: once `ttl` has elapsed with the generation counter
    /// never moving, the loop must install a fresh recompile. `spawn_reload` had no test at
    /// all, which is how D-B survived — a backstop that recompiled on every poll and then
    /// discarded the result forever, so a grant/revoke whose bump was swallowed by a Redis
    /// outage was never picked up.
    ///
    /// **The paused clock cannot drive the TTL check itself.** `SnapshotState::loaded_at` is a
    /// `std::time::Instant`, and `tokio::time`'s pause/advance is virtual — it mocks
    /// `tokio::time::Instant`, never std's. Advancing past `ttl` therefore leaves
    /// `loaded_at.elapsed()` at a few microseconds and the loop takes its `reload_if_stale`
    /// branch instead (measured: the assertion below fails that way). Back-dating `loaded_at`
    /// puts the loop in exactly the state a genuinely `ttl`-old snapshot is in, at zero
    /// wall-clock cost; the clock stays paused so the poll tick is fired on demand rather than
    /// waited out.
    #[tokio::test(start_paused = true)]
    async fn spawn_reload_backstop_installs_a_recompile_when_the_gen_never_moves() {
        let ttl = Duration::from_secs(30);
        let poll = Duration::from_secs(1);

        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let handle = snapshot.clone().spawn_reload(ttl, poll, async move {
            let _ = rx.await;
        });

        // A grant lands in Postgres with its `policy_gen` bump swallowed — nothing about the
        // counter changes, so the poll's staleness check can never see it and the TTL backstop
        // is the only mechanism that can recover it.
        let grant_id = Uuid::from_u128(950);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();

        // Age the installed snapshot past `ttl` (see the doc comment: `advance` cannot).
        {
            let mut state = snapshot.state.write().await;
            state.loaded_at = state.loaded_at.checked_sub(ttl).expect("the process monotonic clock is older than the test's ttl");
        }
        tick_reload_loop(poll).await;

        let after = snapshot.current().await;
        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_some(),
            "the backstop loop must install a recompile once the TTL elapses, even with no gen movement"
        );
        assert_eq!(after.r#gen, 0, "and it must install at the SAME generation — nothing ever bumped the counter");

        // Own the task's lifetime — never leave it running past the test.
        let _ = tx.send(());
        handle.await.expect("the reload loop exits cleanly on shutdown");
    }

    /// The other half of that branch, and what gives the test above its meaning: BEFORE `ttl`
    /// elapses the loop must take the cheap `reload_if_stale` path, which is a no-op while the
    /// generation is unchanged. Without this,
    /// `spawn_reload_backstop_installs_a_recompile_when_the_gen_never_moves` would pass just as
    /// happily against a loop that ignored `ttl` and recompiled the entire policy set on EVERY
    /// poll tick — once a second per replica at the default `refresh_interval_secs`.
    #[tokio::test(start_paused = true)]
    async fn spawn_reload_does_not_recompile_before_the_ttl_elapses() {
        let poll = Duration::from_secs(1);

        let policies: Arc<dyn PolicyStore> = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));
        let before = snapshot.current().await;

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        // A `ttl` far beyond anything this test ticks through: `loaded_at` is real-time and the
        // whole test runs in microseconds, so the backstop branch is unreachable here.
        let handle = snapshot.clone().spawn_reload(Duration::from_secs(3600), poll, async move {
            let _ = rx.await;
        });

        let grant_id = Uuid::from_u128(960);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();

        for _ in 0..3 {
            tick_reload_loop(poll).await;
        }

        let after = snapshot.current().await;
        assert!(Arc::ptr_eq(&before, &after), "an unexpired TTL plus an unmoved generation must not swap the snapshot");
        assert!(
            after.policy_set.policy(&grant_policy_id(grant_id)).is_none(),
            "the loop must not reload unconditionally on every poll — staleness is what it polls for, `ttl` is only the backstop"
        );

        let _ = tx.send(());
        handle.await.expect("the reload loop exits cleanly on shutdown");
    }

    /// SMA-470 §3.4 guard 1, the TTL backstop and the gate:
    /// `reload_if_stale` and `reload_now` — the TTL backstop — both take it with a BLOCKING
    /// `lock` (see `a_stale_caller_waits_for_the_in_flight_reload_and_sees_its_result` for the
    /// first). The backstop must never be skipped.
    ///
    /// The backstop's blocking wait is load-bearing: flipping `reload_now` to a
    /// `try_lock` passes every other test in this module while reintroducing a genuinely stuck
    /// backstop. Under sustained request-driven reloads the backstop is starved indefinitely —
    /// and it is the ONLY path that can refresh a provisional generation stamp or recover a
    /// bump swallowed during a Redis outage, i.e. exactly the mechanism the rest of SMA-470
    /// relies on for bounded staleness.
    ///
    /// The two loads have to be distinguishable, so the parked `list_all` snapshots its
    /// documents before blocking: the request-driven reload holding the gate compiles the
    /// PRE-write policy set, and only a backstop that actually waited out the gate can install
    /// the document written while that reload was parked.
    ///
    /// Runs on the default current-thread runtime deliberately, and with no clock involved: the
    /// handoff is deterministic only because a spawned task runs to its first pending await
    /// before this one is polled again — which a multi-thread runtime would not guarantee.
    #[tokio::test]
    async fn the_backstop_waits_out_an_in_flight_request_driven_reload() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        // Arm the park, then move the counter so a request-driven reload really does take the
        // gate rather than short-circuiting on an equal generation.
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();

        let requester = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        // Returning from here means that reload is parked inside `list_all` — holding the gate,
        // unable to progress until this test says so.
        policies_store.await_parked_list().await;

        // The write the backstop has to pick up. It lands after the in-flight load already
        // snapshotted its documents, so that load cannot possibly install it.
        let late_policy_id = "written-during-the-in-flight-reload";
        policies_store.add_doc(policy_doc(late_policy_id, PolicyKind::Static, r#"permit(principal, action, resource);"#));

        let backstop_entered = Arc::new(Notify::new());
        let backstop = tokio::spawn({
            let snapshot = snapshot.clone();
            let entered = backstop_entered.clone();
            async move {
                entered.notify_one();
                snapshot.reload_now().await
            }
        });
        // Resuming here means the backstop task has run up to its first pending await — the
        // gate acquisition — so it is genuinely contending for it rather than merely not having
        // started yet. (With a `try_lock` it instead ran straight to completion here, having
        // skipped its reload entirely; the assertion below is what catches that.)
        backstop_entered.notified().await;

        policies_store.release_parked_list();
        requester.await.expect("the requester task joins").expect("reload_if_stale succeeds");
        backstop.await.expect("the backstop task joins").expect("reload_now succeeds");

        assert!(
            snapshot.current().await.policy_set.policy(&PolicyId::new(late_policy_id)).is_some(),
            "the TTL backstop must WAIT for the single-flight gate, not skip its reload — a `try_lock` here starves the only path that refreshes a provisional stamp"
        );
    }

    /// A decision that finds the snapshot stale must WAIT for an in-flight reload, not decide on
    /// the old snapshot. Before this, `reload_if_stale` used `try_lock` and returned at once when
    /// another call held the gate: parallel decisions right after a grant were refused, and
    /// parallel decisions right after a revoke were still allowed.
    ///
    /// Call A takes the gate and parks inside `list_all`. Call B starts while A holds the gate.
    /// B must stay pending until A finishes, and the snapshot must hold the grant when B returns.
    /// Exactly one load runs for the cohort. Runs on the current-thread runtime with no clock: a
    /// spawned task runs to its first pending await before this task is polled again.
    #[tokio::test]
    async fn a_stale_caller_waits_for_the_in_flight_reload_and_sees_its_result() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();

        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));
        let grant_id = Uuid::from_u128(1100);
        assert!(snapshot.current().await.policy_set.policy(&grant_policy_id(grant_id)).is_none());

        // The grant commits and the counter moves: the installed snapshot is now stale.
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let seq_before = snapshot.load_seq.load(Ordering::SeqCst);

        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        // A is parked inside `list_all` and holds the gate.
        policies_store.await_parked_list().await;

        let reads_before_b = policies_store.gen_reads.load(Ordering::SeqCst);
        let call_b = tokio::spawn({
            let snapshot = snapshot.clone();
            async move {
                snapshot.reload_if_stale().await?;
                // The state B decides on, read at the moment B returns.
                Ok::<_, AuthzError>(snapshot.current().await.policy_set.policy(&grant_policy_id(grant_id)).is_some())
            }
        });
        // Let B run until it has read `policy_gen`. In the same poll it then reaches the gate and
        // parks there, so a check after this point cannot pass only because B did not start.
        while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before_b {
            tokio::task::yield_now().await;
        }
        assert!(!call_b.is_finished(), "a stale caller must wait for the in-flight reload, not decide on the old snapshot");

        policies_store.release_parked_list();
        call_a.await.expect("call A joins").expect("call A succeeds");
        let b_saw_grant = call_b.await.expect("call B joins").expect("call B succeeds");

        assert!(b_saw_grant, "after B returns, the snapshot must hold the grant");
        assert_eq!(snapshot.current().await.r#gen, 1);
        assert_eq!(
            snapshot.load_seq.load(Ordering::SeqCst) - seq_before,
            1,
            "one compile for the cohort: B must not reload again after A installed"
        );
    }

    /// A load that FAILS while callers wait must not be repeated by each waiter. Every waiter
    /// decides on the last-known-good snapshot (fail-open, D1), as a `try_lock` loser did. Without
    /// this, N stale decisions run N serial failing loads.
    #[tokio::test(start_paused = true)]
    async fn waiters_do_not_repeat_a_load_that_failed_while_they_waited() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));
        let before = snapshot.current().await;

        policies_store.park_next_list();
        policies_store.fail_parked_list();
        policies_store.bump_policy_gen().await.unwrap();
        let seq_before = snapshot.load_seq.load(Ordering::SeqCst);

        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;

        let mut waiters = Vec::new();
        for _ in 0..2 {
            let reads_before = policies_store.gen_reads.load(Ordering::SeqCst);
            waiters.push(tokio::spawn({
                let snapshot = snapshot.clone();
                async move { snapshot.reload_if_stale().await }
            }));
            while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before {
                tokio::task::yield_now().await;
            }
        }
        assert!(waiters.iter().all(|w| !w.is_finished()), "both waiters wait for the in-flight attempt");

        policies_store.release_parked_list();
        assert!(call_a.await.expect("call A joins").is_err(), "the attempt that failed reports its error to its own caller");
        for waiter in waiters {
            waiter.await.expect("waiter joins").expect("a waiter returns Ok and decides on the last-known-good snapshot");
        }

        assert_eq!(
            snapshot.load_seq.load(Ordering::SeqCst) - seq_before,
            1,
            "exactly one load attempt: the waiters must not repeat the failed one"
        );
        assert!(Arc::ptr_eq(&before, &snapshot.current().await), "a failed attempt leaves the last-known-good snapshot in place");
    }

    /// A caller that got the gate at once did not wait for any attempt. A failure that ended
    /// between its `attempts_before` read and `try_take_gate` must not make it skip its load. The
    /// two reads have no await between them, so a current-thread test cannot split them. The
    /// rule is a pure function, and this test pins it.
    #[test]
    fn a_caller_that_did_not_wait_never_skips_after_a_failed_attempt() {
        // Failure ended after the `attempts_before` read, and the caller got the gate at once.
        assert!(!skips_after_failed_attempt(false, 3, 4, true), "no wait: the caller must run its load");
        // The same failure, but the caller waited for it: it must not repeat the load.
        assert!(skips_after_failed_attempt(true, 3, 4, true), "a waiter skips after a failure");
        // A waiter that saw a success, or no attempt at all, does not skip.
        assert!(!skips_after_failed_attempt(true, 3, 4, false));
        assert!(!skips_after_failed_attempt(true, 3, 3, true));
    }

    /// A wait that exceeds `RELOAD_WAIT_BOUND` returns `Ok` without a load of its own, so a hung
    /// load cannot hold every decision (D1). The clock is paused: no real sleep happens.
    #[tokio::test(start_paused = true)]
    async fn a_wait_longer_than_the_bound_decides_on_the_current_snapshot() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));
        let before = snapshot.current().await;

        // A parks inside `list_all` and is never released, like a load that hangs.
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let seq_before = snapshot.load_seq.load(Ordering::SeqCst);
        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;

        let started = tokio::time::Instant::now();
        let call_b = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        // The runtime has nothing else to run, so the paused clock advances to B's deadline.
        call_b.await.expect("call B joins").expect("B returns Ok when the wait runs out");

        assert!(started.elapsed() >= RELOAD_WAIT_BOUND, "B must wait for the whole bound first");
        assert_eq!(snapshot.load_seq.load(Ordering::SeqCst) - seq_before, 1, "only A loaded: B must not start a load of its own");
        assert!(Arc::ptr_eq(&before, &snapshot.current().await), "B decides on the current snapshot");
        call_a.abort();
    }

    type MetricsSnapshot = Vec<(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, metrics_util::debugging::DebugValue)>;

    /// Runs `fut` on a current-thread runtime with a paused clock, under a thread-local
    /// `DebuggingRecorder`. Every task that `fut` spawns runs on this thread, so the recorder
    /// sees every counter that they emit (see `dead_letters::tests::with_debug_recorder`).
    fn run_paused_with_recorder(fut: impl std::future::Future<Output = ()>) -> MetricsSnapshot {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("building a current-thread runtime cannot fail here");
        metrics::with_local_recorder(&recorder, || rt.block_on(fut));
        snapshotter.snapshot().into_vec()
    }

    /// The value of `iam_authz_policy_snapshot_reloads_total{outcome}` in `snapshot`, 0 when absent.
    fn reload_outcome_count(snapshot: &MetricsSnapshot, outcome: &str) -> u64 {
        snapshot
            .iter()
            .filter(|(key, _, _, _)| key.key().name() == names::IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL && key.key().labels().any(|l| l.key() == "outcome" && l.value() == outcome))
            .map(|(_, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(n) => *n,
                other => panic!("reloads_total must be a counter, got {other:?}"),
            })
            .sum()
    }

    /// After one wait timed out on a hung load, later stale callers must not wait for that same
    /// load again: they decide at once (fail-open, D1) and count `wait_skipped`. Without this,
    /// every decision of a page pays the whole bound while Postgres hangs.
    #[test]
    fn a_later_caller_does_not_wait_again_for_a_load_that_already_timed_out_a_wait() {
        let metrics = run_paused_with_recorder(async {
            let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
            let policies: Arc<dyn PolicyStore> = policies_store.clone();
            let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));
            let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

            // A parks inside `list_all` and is never released, like a load that hangs.
            policies_store.park_next_list();
            policies_store.bump_policy_gen().await.unwrap();
            let call_a = tokio::spawn({
                let snapshot = snapshot.clone();
                async move { snapshot.reload_if_stale().await }
            });
            policies_store.await_parked_list().await;

            // B waits for the whole bound and gives up.
            let first = tokio::time::Instant::now();
            let snapshot_b = snapshot.clone();
            tokio::spawn(async move { snapshot_b.reload_if_stale().await }).await.expect("B joins").expect("B returns Ok");
            assert!(first.elapsed() >= RELOAD_WAIT_BOUND, "the first stale caller waits for the whole bound");

            // C and D come later, while the same load is still in flight: no wait at all, and no load.
            let seq_before = snapshot.load_seq.load(Ordering::SeqCst);
            let second = tokio::time::Instant::now();
            for _ in 0..2 {
                let snapshot_c = snapshot.clone();
                tokio::spawn(async move { snapshot_c.reload_if_stale().await }).await.expect("C joins").expect("C returns Ok");
            }
            assert!(
                second.elapsed() < RELOAD_WAIT_BOUND / 10,
                "a later caller must not wait again for the same hung load, waited {:?}",
                second.elapsed()
            );
            assert_eq!(snapshot.load_seq.load(Ordering::SeqCst), seq_before, "a skipped caller must not start a load");
            call_a.abort();
        });
        assert_eq!(reload_outcome_count(&metrics, "wait_timed_out"), 1, "only B timed out");
        assert_eq!(reload_outcome_count(&metrics, "wait_skipped"), 2, "C and D each count one skip");
    }

    /// The skip ends with the hung load. When a NEW load is in flight, a stale caller waits for
    /// it again and sees its result: the bounded wait of the race fix still applies.
    #[tokio::test(start_paused = true)]
    async fn a_caller_waits_again_for_a_new_load_after_the_hung_load_ended() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        // A hangs. B times out on it, so the hung load is marked.
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;
        let snapshot_b = snapshot.clone();
        tokio::spawn(async move { snapshot_b.reload_if_stale().await }).await.expect("B joins").expect("B returns Ok");

        // The hung load ends.
        policies_store.release_parked_list();
        call_a.await.expect("A joins").expect("A succeeds");

        // A new grant and a new in-flight load D.
        let grant_id = Uuid::from_u128(1200);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let call_d = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;

        let reads_before = policies_store.gen_reads.load(Ordering::SeqCst);
        let call_e = tokio::spawn({
            let snapshot = snapshot.clone();
            async move {
                snapshot.reload_if_stale().await?;
                Ok::<_, AuthzError>(snapshot.current().await.policy_set.policy(&grant_policy_id(grant_id)).is_some())
            }
        });
        while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before {
            tokio::task::yield_now().await;
        }
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert!(!call_e.is_finished(), "a stale caller must wait for a NEW in-flight load");

        policies_store.release_parked_list();
        call_d.await.expect("D joins").expect("D succeeds");
        assert!(call_e.await.expect("E joins").expect("E succeeds"), "E sees the result of the new load");
    }

    /// Spawns a stale caller that reports whether its decision sees `grant_id`, and yields until
    /// it has read `policy_gen` and run as far as it can. The caller is then either waiting for
    /// the gate or finished.
    async fn spawn_stale_caller_and_settle(snapshot: &Arc<PolicySnapshot>, policies_store: &FakePolicyStore, grant_id: Uuid) -> tokio::task::JoinHandle<Result<bool, AuthzError>> {
        let reads_before = policies_store.gen_reads.load(Ordering::SeqCst);
        let call = tokio::spawn({
            let snapshot = snapshot.clone();
            async move {
                snapshot.reload_if_stale().await?;
                Ok::<_, AuthzError>(snapshot.current().await.policy_set.policy(&grant_policy_id(grant_id)).is_some())
            }
        });
        while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before {
            tokio::task::yield_now().await;
        }
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        call
    }

    /// Boot: the TTL backstop holds the gate before any request-driven reload, and no wait has
    /// timed out yet. A stale caller must wait for it and see the grant (no skip without a timeout).
    #[tokio::test(start_paused = true)]
    async fn a_stale_caller_waits_for_the_backstop_when_no_wait_has_timed_out() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        policies_store.park_next_list();
        let backstop = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_now().await }
        });
        policies_store.await_parked_list().await;

        let grant_id = Uuid::from_u128(1300);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.bump_policy_gen().await.unwrap();
        let call = spawn_stale_caller_and_settle(&snapshot, &policies_store, grant_id).await;
        assert!(!call.is_finished(), "a stale caller must wait for the backstop when no wait has timed out");

        policies_store.release_parked_list();
        backstop.await.expect("backstop joins").expect("backstop succeeds");
        assert!(call.await.expect("call joins").expect("call succeeds"), "the stale caller sees the grant");
    }

    /// A hung request-driven load times out a wait and then ends. The TTL backstop is the next
    /// holder. A stale caller must wait for the backstop: it is a new holder.
    #[tokio::test(start_paused = true)]
    async fn a_stale_caller_waits_for_the_backstop_after_a_hung_load_ended() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;
        let snapshot_b = snapshot.clone();
        tokio::spawn(async move { snapshot_b.reload_if_stale().await }).await.expect("B joins").expect("B returns Ok");
        policies_store.release_parked_list();
        call_a.await.expect("A joins").expect("A succeeds");

        policies_store.park_next_list();
        let backstop = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_now().await }
        });
        policies_store.await_parked_list().await;
        let grant_id = Uuid::from_u128(1301);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.bump_policy_gen().await.unwrap();
        let call = spawn_stale_caller_and_settle(&snapshot, &policies_store, grant_id).await;
        assert!(!call.is_finished(), "a stale caller must wait for a backstop that took the gate after the hung load");

        policies_store.release_parked_list();
        backstop.await.expect("backstop joins").expect("backstop succeeds");
        assert!(call.await.expect("call joins").expect("call succeeds"), "the stale caller sees the grant");
    }

    /// A hung TTL backstop times out a wait and then ends. A new request-driven load D holds the
    /// gate. A stale caller must wait for D. This needs the backstop's release to move the epoch.
    #[tokio::test(start_paused = true)]
    async fn a_stale_caller_waits_for_a_new_load_after_a_hung_backstop_ended() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        policies_store.park_next_list();
        let backstop = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_now().await }
        });
        policies_store.await_parked_list().await;
        policies_store.bump_policy_gen().await.unwrap();
        let snapshot_b = snapshot.clone();
        tokio::spawn(async move { snapshot_b.reload_if_stale().await }).await.expect("B joins").expect("B returns Ok");
        policies_store.release_parked_list();
        backstop.await.expect("backstop joins").expect("backstop succeeds");

        let grant_id = Uuid::from_u128(1302);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let call_d = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;
        let call = spawn_stale_caller_and_settle(&snapshot, &policies_store, grant_id).await;
        assert!(!call.is_finished(), "a stale caller must wait for a new load after a hung backstop ended");

        policies_store.release_parked_list();
        call_d.await.expect("D joins").expect("D succeeds");
        assert!(call.await.expect("call joins").expect("call succeeds"), "the stale caller sees the grant");
    }

    /// I2: the holder changes while a waiter waits. Hung load A holds the gate; the backstop R
    /// queues first, then waiter W. A ends, and R takes the gate and hangs too. W times out
    /// while R holds the gate, but W must mark the holder that it saw when its `try_lock` failed
    /// (A), not R. So a later stale caller still waits once for R: at most one more bounded
    /// wait, never a wrong skip.
    #[tokio::test(start_paused = true)]
    async fn a_waiter_marks_the_holder_it_saw_not_a_later_one() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let grants_store = Arc::new(FakeRoleGrantStore::new(vec![]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = grants_store.clone();
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap();
        let call_a = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;

        // R queues on the gate before W, so the FIFO gate hands A's permit to R.
        policies_store.park_next_list();
        let backstop = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_now().await }
        });
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        let reads_before = policies_store.gen_reads.load(Ordering::SeqCst);
        let call_w = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before {
            tokio::task::yield_now().await;
        }
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert!(!call_w.is_finished(), "W waits behind A and R");

        // A ends; R takes the gate and hangs. W then times out while R holds the gate.
        policies_store.release_parked_list();
        call_a.await.expect("A joins").expect("A succeeds");
        policies_store.await_parked_list().await;
        call_w.await.expect("W joins").expect("W returns Ok");

        let grant_id = Uuid::from_u128(1303);
        grants_store.grant(&role_grant(grant_id, "org_admin")).await.unwrap();
        policies_store.bump_policy_gen().await.unwrap();
        let call = spawn_stale_caller_and_settle(&snapshot, &policies_store, grant_id).await;
        assert!(!call.is_finished(), "W timed out while R held the gate, but W saw A: R must not count as marked");

        policies_store.release_parked_list();
        backstop.await.expect("backstop joins").expect("backstop succeeds");
        assert!(call.await.expect("call joins").expect("call succeeds"), "the stale caller sees the grant");
    }

    /// A burst of bumps must not make every waiter compile again. C holds the gate and parks. The
    /// counter moves twice more: the waiters read gen 2, then a third bump lands before C
    /// finishes. C installs gen 1. W1 loads and stamps gen 3, newer than the gen 2 that W2 read.
    /// W2 must see that a load which started after its gen read installed, and not load again.
    #[tokio::test(start_paused = true)]
    async fn a_burst_of_bumps_costs_one_compile_for_the_whole_cohort() {
        let policies_store = Arc::new(FakePolicyStore::new(vec![org_admin_template()]));
        let policies: Arc<dyn PolicyStore> = policies_store.clone();
        let grants: Arc<dyn RoleGrantStore> = Arc::new(FakeRoleGrantStore::new(vec![]));
        let snapshot = Arc::new(PolicySnapshot::new(policies, grants).await.expect("build succeeds"));

        policies_store.park_next_list();
        policies_store.bump_policy_gen().await.unwrap(); // gen 1
        let seq_before = snapshot.load_seq.load(Ordering::SeqCst);
        let holder = tokio::spawn({
            let snapshot = snapshot.clone();
            async move { snapshot.reload_if_stale().await }
        });
        policies_store.await_parked_list().await;

        policies_store.bump_policy_gen().await.unwrap(); // gen 2: the waiters observe this
        let mut waiters = Vec::new();
        for _ in 0..2 {
            let reads_before = policies_store.gen_reads.load(Ordering::SeqCst);
            waiters.push(tokio::spawn({
                let snapshot = snapshot.clone();
                async move { snapshot.reload_if_stale().await }
            }));
            while policies_store.gen_reads.load(Ordering::SeqCst) == reads_before {
                tokio::task::yield_now().await;
            }
        }
        policies_store.bump_policy_gen().await.unwrap(); // gen 3: lands while they wait

        policies_store.release_parked_list();
        holder.await.expect("holder joins").expect("holder succeeds");
        for waiter in waiters {
            waiter.await.expect("waiter joins").expect("waiter succeeds");
        }

        assert_eq!(snapshot.current().await.r#gen, 3, "the newest gen is installed");
        assert_eq!(
            snapshot.load_seq.load(Ordering::SeqCst) - seq_before,
            2,
            "two loads: the holder's, and one that started after the waiters read — W2 must not add a third"
        );
    }
}
