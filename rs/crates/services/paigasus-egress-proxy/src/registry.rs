// SPDX-License-Identifier: Apache-2.0

//! The registered runs (spec §7.2). `RegisterRun` checks the run predicate in the database, opens
//! the credentials of the principal, makes the run CA and binds the run socket. `UnregisterRun`
//! removes the run at once.
//!
//! The order of the checks in [`RunRegistry::register`]: the holder prefix, `max_runs` (a run that
//! is already registered does not count), the predicate, the idempotent return, the deadline
//! clamp, the credentials, the CA, then under the lock `max_runs` again and the socket. A new
//! run gets its proxy (`proxy::serve_run`) on that socket. A log line holds the run id (and the
//! code of a refusal) only.
//!
//! [`RunRegistry::recheck_all`] is the re-check of spec §7.3; `recheck::recheck_loop` calls it
//! every 30 seconds.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{DateTime, Duration, Utc};
use futures::StreamExt as _;
use paigasus_egress_core::{Authority, ControlErrorCode, CredentialState, HostPattern, KeyRing, RegisteredReply};
use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::bindings::{BindResult, BoundCredential, RunBindings, Skip, bind_credentials, egress_intersection};
use crate::ca::{CaError, RunCa};
use crate::config::EgressLimits;
use crate::control::bind_control_socket;
use crate::metrics as m;
use crate::proxy::{ProxyDeps, serve_run};
use crate::store::{CredentialVersion, EgressStore, RunContext, RunQuery, StoreError};

/// The longest run: a deadline is clamped to `run.started_at` plus this (spec §7.2).
pub const MAX_RUN_SECONDS: i64 = 3600;
/// The CA stays valid this long after the deadline.
pub const CA_GRACE_SECONDS: i64 = 300;
/// Failed re-checks in a row that suspend every run (spec §7.3).
pub const FAILED_CHECKS_TO_SUSPEND: u32 = 2;
/// The runs that one re-check pass checks at the same time. Each check uses at most one database
/// connection at a time, so a pass needs at most this many connections. The re-check has its own
/// pool of this size ([`recheck_pool_options`]): a token refresh holds a connection of the main
/// pool for up to 15 s, and a check must not wait for it.
pub const RECHECK_CONCURRENCY: usize = 4;

/// The options of the re-check pool: the options of the main pool (`Database::connect` with the
/// URL), with at most [`RECHECK_CONCURRENCY`] connections.
pub fn recheck_pool_options(database_url: &str) -> sea_orm::ConnectOptions {
    let mut options = sea_orm::ConnectOptions::new(database_url.to_owned());
    options.max_connections(u32::try_from(RECHECK_CONCURRENCY).unwrap_or(u32::MAX));
    options
}

/// A hook that the re-check calls with the id of a credential whose generation or state changed,
/// or that was deleted.
pub type GenerationHook = Box<dyn Fn(Uuid) + Send + Sync>;

/// What the registry needs.
pub struct RegistryDeps {
    /// The store of the registration.
    pub store: Arc<dyn EgressStore>,
    /// The store of the re-check, on its own pool ([`recheck_pool_options`]).
    pub recheck_store: Arc<dyn EgressStore>,
    pub ring: Arc<KeyRing>,
    pub limits: Arc<EgressLimits>,
    pub runs_dir: PathBuf,
    /// The only uid that may connect to the control socket and to a run socket.
    pub worker_uid: u32,
    /// `"<HOSTNAME>/"`. The lease holder of a run of this pod starts with it.
    pub holder_prefix: String,
    /// Set after two failed re-checks in a row; cleared by the first good one. While it is set,
    /// every new `CONNECT` and every inner request gets 503 (outcome `suspended`). The proxy holds
    /// a clone of this `Arc` (ruling F11).
    pub suspended: Arc<AtomicBool>,
    /// Called by a re-check reload for each credential whose generation or state changed.
    pub on_generation_change: Vec<GenerationHook>,
    /// The proxy of each run. `register` starts it for a new run.
    pub proxy: Arc<ProxyDeps>,
}

/// The arguments of `RegisterRun`.
#[derive(Debug, Clone, Copy)]
pub struct RegisterRunArgs {
    pub run_id: Uuid,
    pub inbox_id: Uuid,
    pub lease_token: i64,
    pub deadline: DateTime<Utc>,
}

/// One registered run.
pub struct RunEntry {
    pub run_id: Uuid,
    pub ctx: RunContext,
    /// Private: a leaf is minted only through [`RunEntry::leaf`], for a normalized host.
    ca: RunCa,
    pub socket_path: PathBuf,
    pub bindings: RwLock<Arc<RunBindings>>,
    /// The credentials that were usable at registration (ruling F9), each with its sorted
    /// `host:port` set. A reload keeps a credential in `usable` only when it is in this map with
    /// the same host set (spec §7.3: a credential that is created or turned on during the run
    /// applies from the next run; one whose new binding has other hosts stops at once).
    hosts_at_registration: HashMap<Uuid, Vec<String>>,
    /// The `blocked` hosts of the registration: the display hosts of every credential row and the
    /// sealed hosts of every row that opened. Each reload adds them to its own `blocked`, so a
    /// host stays blocked for the rest of the run, also after its row is deleted (sticky, like
    /// `dropped`).
    blocked_at_registration: Vec<HostPattern>,
    /// The credentials of the registration that a reload dropped. A dropped credential stays out
    /// for the rest of the run, even when it is turned on again or moved back.
    dropped: Mutex<HashSet<Uuid>>,
    /// The clamped deadline of the run. The re-check removes the run once it passes, also when
    /// its lease stays live and no `UnregisterRun` comes (a hard stop).
    ends_at: DateTime<Utc>,
    /// Cancelled when the run is removed.
    pub cancel: CancellationToken,
    listener: Mutex<Option<UnixListener>>,
    /// The predicate of the run, for the re-check.
    query: RunQuery,
    /// The `(id, generation, state)` of the credentials of the last load, sorted by id.
    seen: Mutex<Vec<CredentialVersion>>,
    /// Held by one reload at a time (the re-check pass and the registration both reload). A
    /// reload that was computed before a revocation cannot publish after a later one. `unregister`
    /// never takes it, so a removal stays prompt. The re-check does not wait for it: it skips the
    /// reload of a run whose lock is held (see [`RunCheck::Busy`]).
    reload: tokio::sync::Mutex<()>,
}

impl RunEntry {
    /// The bindings at this moment.
    pub fn current_bindings(&self) -> Arc<RunBindings> {
        Arc::clone(&self.bindings.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// The listener of the run socket, once. The proxy of the run serves it.
    pub fn take_listener(&self) -> Option<UnixListener> {
        self.listener.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
    }

    /// The credentials of a reload that the run may still use (spec §7.3, the sticky rule). A
    /// credential stays only when (a) it was usable at registration, (b) no earlier reload of
    /// this run dropped it, (c) its `host:port` set equals the set at registration, and (d) the
    /// run CA permits each of its hosts. (d) follows from (a) and (c); it stays as a second
    /// guard. Every credential of the registration that is not kept is dropped for the rest of
    /// the run. The hosts of a dropped credential stay in `blocked` (`blocked_at_registration`),
    /// also when its row is deleted, so its route is `Unusable` and never `Pass`.
    fn keep_usable(&self, loaded: Vec<Arc<BoundCredential>>) -> Vec<Arc<BoundCredential>> {
        let mut dropped = self.dropped.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let usable: Vec<Arc<BoundCredential>> = loaded
            .into_iter()
            .filter(|c| !dropped.contains(&c.id) && self.hosts_at_registration.get(&c.id).is_some_and(|hosts| *hosts == host_keys(c)) && c.binding.hosts.iter().all(|h| self.ca.permits(h)))
            .collect();
        for id in self.hosts_at_registration.keys() {
            if !usable.iter().any(|c| c.id == *id) {
                dropped.insert(*id);
            }
        }
        usable
    }

    /// The leaf certificate for the host of a `CONNECT`. The `Authority` is already normalized
    /// (lower case, no trailing dot). Call it only after the route of that authority is `Inject`
    /// or `Pass`, so a denied host mints no leaf.
    pub fn leaf(&self, connect: &Authority) -> Result<Arc<CertifiedKey>, CaError> {
        self.ca.leaf(connect.host())
    }

    /// The run CA certificate in DER form.
    pub fn ca_der(&self) -> &CertificateDer<'static> {
        self.ca.ca_der()
    }

    /// The clamped deadline. The re-check removes the run once it passes.
    pub fn ends_at(&self) -> DateTime<Utc> {
        self.ends_at
    }

    /// The end of the run CA and of every leaf.
    pub fn ca_not_after(&self) -> DateTime<Utc> {
        self.ca.not_after()
    }

    fn reply(&self) -> Result<RegisteredReply, ControlErrorCode> {
        let socket_path = self.socket_path.to_str().ok_or(ControlErrorCode::Internal)?.to_owned();
        Ok(RegisteredReply {
            socket_path,
            ca_pem: self.ca.ca_pem().to_owned(),
        })
    }
}

/// What one [`RunRegistry::recheck_all`] did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RecheckReport {
    /// Runs that were removed: their predicate failed, or their deadline passed.
    pub removed: usize,
    /// Runs whose bindings were loaded again.
    pub reloaded: usize,
    /// Runs whose credential reload this pass skipped, because another reload of the run (the
    /// registration) held its lock. That reload reads the versions itself, and the next pass
    /// checks again. A skip is not a failed check.
    pub skipped: usize,
    /// A store call failed: the check counts as failed.
    pub store_failed: bool,
}

/// What the re-check did with one run.
enum RunCheck {
    Unchanged,
    Reloaded,
    Removed,
    /// Another reload of the run held its lock: this pass did not read the credential versions.
    Busy,
}

/// The runs of this sidecar.
///
/// No lock is held across a database call: `register` reads the store first, then takes the
/// write lock of `runs` only to check `max_runs` again, bind the socket and insert. So a slow query
/// never delays `UnregisterRun`.
///
/// A registration in flight has a token in `pending`. `unregister` cancels the tokens of its run,
/// and the insert refuses a cancelled registration, so an `UnregisterRun` that overlaps a
/// `RegisterRun` of the same run is not lost. Lock order: `runs`, then `pending`.
pub struct RunRegistry {
    deps: RegistryDeps,
    runs: RwLock<HashMap<Uuid, Arc<RunEntry>>>,
    pending: Mutex<HashMap<Uuid, Vec<(u64, CancellationToken)>>>,
    next_pending: AtomicU64,
    /// Failed re-checks in a row.
    failed_checks: AtomicU32,
}

/// One registration in flight. Dropping it removes its token from `pending`.
struct PendingRegistration<'a> {
    registry: &'a RunRegistry,
    run_id: Uuid,
    seq: u64,
    token: CancellationToken,
}

impl Drop for PendingRegistration<'_> {
    fn drop(&mut self) {
        let mut pending = self.registry.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(list) = pending.get_mut(&self.run_id) {
            list.retain(|(seq, _)| *seq != self.seq);
            if list.is_empty() {
                pending.remove(&self.run_id);
            }
        }
    }
}

impl RunRegistry {
    pub fn new(deps: RegistryDeps) -> Arc<RunRegistry> {
        Arc::new(RunRegistry {
            deps,
            runs: RwLock::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_pending: AtomicU64::new(0),
            failed_checks: AtomicU32::new(0),
        })
    }

    pub fn deps(&self) -> &RegistryDeps {
        &self.deps
    }

    pub fn get(&self, run_id: Uuid) -> Option<Arc<RunEntry>> {
        self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&run_id).cloned()
    }

    pub fn len(&self) -> usize {
        self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Register a run, or return the entry of a run that is already registered (after the same
    /// checks).
    pub async fn register(&self, args: RegisterRunArgs) -> Result<RegisteredReply, ControlErrorCode> {
        let result = self.register_inner(args).await;
        if let Err(code) = result {
            m::registration_failure(code);
            tracing::info!(run_id = %args.run_id, code = code.as_str(), "register_run refused");
        }
        result
    }

    /// Record a registration of `run_id` in flight.
    fn start_pending(&self, run_id: Uuid) -> PendingRegistration<'_> {
        let seq = self.next_pending.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(run_id)
            .or_default()
            .push((seq, token.clone()));
        PendingRegistration { registry: self, run_id, seq, token }
    }

    /// `Capacity` when `runs` is full and does not hold `run_id`.
    fn check_capacity(&self, runs: &HashMap<Uuid, Arc<RunEntry>>, run_id: Uuid) -> Result<(), ControlErrorCode> {
        if !runs.contains_key(&run_id) && runs.len() >= self.deps.limits.max_runs {
            return Err(ControlErrorCode::Capacity);
        }
        Ok(())
    }

    async fn register_inner(&self, args: RegisterRunArgs) -> Result<RegisteredReply, ControlErrorCode> {
        // An empty prefix would match every holder in the predicate (`starts_with`).
        let host = self.deps.holder_prefix.strip_suffix('/');
        if host.is_none_or(str::is_empty) {
            tracing::warn!("register_run: the holder prefix is empty; every registration is refused");
            return Err(ControlErrorCode::Refused);
        }
        // A first check before the database work; the insert checks again under the lock.
        // The read lock stays held until the pending token is recorded. `unregister` takes the
        // write lock first, so it either runs before this registration starts or finds the token.
        let pending = {
            let runs = self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner());
            self.check_capacity(&runs, args.run_id)?;
            self.start_pending(args.run_id)
        };
        let query = RunQuery {
            run_id: args.run_id,
            inbox_id: args.inbox_id,
            lease_token: args.lease_token,
            holder_prefix: self.deps.holder_prefix.clone(),
        };
        let ctx = match self.deps.store.check_run(&query).await {
            Ok(Some(ctx)) => ctx,
            Ok(None) => return Err(ControlErrorCode::Refused),
            Err(StoreError::Unavailable) => return Err(ControlErrorCode::StoreUnavailable),
        };
        {
            // The lookup and the cancellation check are under one read lock. `unregister` cancels
            // the tokens under the write lock, so a cancelled registration never returns the
            // entry of a later registration of the same run.
            let runs = self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.token.is_cancelled() {
                return Err(ControlErrorCode::Refused);
            }
            if let Some(entry) = runs.get(&args.run_id) {
                return entry.reply();
            }
        }
        let deadline = args.deadline.min(ctx.started_at + Duration::seconds(MAX_RUN_SECONDS));
        if deadline <= Utc::now() {
            return Err(ControlErrorCode::BadRequest);
        }

        let (bound, seen) = self
            .load_bound(&ctx, self.deps.store.as_ref())
            .await
            .map_err(|StoreError::Unavailable| ControlErrorCode::StoreUnavailable)?;
        // The lease can end while the credentials load. Look at the run again before a socket is
        // bound. The window that is left (between this call and the insert) is bounded by the
        // next re-check.
        match self.deps.store.check_run(&query).await {
            Ok(Some(_)) => {}
            Ok(None) => return Err(ControlErrorCode::Refused),
            Err(StoreError::Unavailable) => return Err(ControlErrorCode::StoreUnavailable),
        }
        let egress = egress_intersection(&ctx.egress_domains, &self.deps.limits.allow_domains, &self.deps.limits.allowed_ports);
        let mut permitted: Vec<HostPattern> = bound.usable.iter().flat_map(|c| c.binding.hosts.iter().cloned()).collect();
        permitted.extend(egress.iter().cloned());
        let ca = RunCa::new(&permitted, deadline + Duration::seconds(CA_GRACE_SECONDS)).map_err(|_| ControlErrorCode::Internal)?;
        let socket_path = self.deps.runs_dir.join(format!("{}.sock", args.run_id));
        if socket_path.to_str().is_none() {
            return Err(ControlErrorCode::Internal);
        }

        // The socket is bound under the write lock, so a concurrent `unregister` of the same run
        // cannot delete the file of this registration.
        let (entry, reply) = {
            let mut runs = self.runs.write().unwrap_or_else(|poisoned| poisoned.into_inner());
            // An `UnregisterRun` arrived while this registration read the store: it wins, also over
            // an entry that a later registration of the run installed.
            if pending.token.is_cancelled() {
                return Err(ControlErrorCode::Refused);
            }
            if let Some(entry) = runs.get(&args.run_id) {
                // A concurrent call registered the run first.
                return entry.reply();
            }
            // The credentials took time to load. A deadline that passed meanwhile gives no socket.
            if deadline <= Utc::now() {
                return Err(ControlErrorCode::BadRequest);
            }
            self.check_capacity(&runs, args.run_id)?;
            let listener = bind_control_socket(&socket_path).map_err(|e: io::Error| {
                tracing::warn!(run_id = %args.run_id, error = %e, "register_run: the run socket cannot be bound");
                ControlErrorCode::Internal
            })?;
            let entry = Arc::new(RunEntry {
                run_id: args.run_id,
                ctx,
                ca,
                socket_path,
                ends_at: deadline,
                hosts_at_registration: bound.usable.iter().map(|c| (c.id, host_keys(c))).collect(),
                blocked_at_registration: bound.blocked.clone(),
                dropped: Mutex::new(HashSet::new()),
                bindings: RwLock::new(Arc::new(RunBindings {
                    usable: bound.usable,
                    blocked: bound.blocked,
                    egress,
                })),
                cancel: CancellationToken::new(),
                listener: Mutex::new(Some(listener)),
                query,
                seen: Mutex::new(seen),
                reload: tokio::sync::Mutex::new(()),
            });
            let reply = entry.reply();
            runs.insert(args.run_id, Arc::clone(&entry));
            // The gauge is set under the lock, so the order of the values is the order of the changes.
            m::runs_registered(runs.len());
            // The guard ends here, before the awaits below.
            (entry, reply)
        };
        // The proxy ends with `entry.cancel`.
        tokio::spawn(serve_run(Arc::clone(&entry), Arc::clone(&self.deps.proxy)));
        // A credential can change between the load and the insert. A pass of the re-check that
        // took its list of runs before the insert did not see this run, so the versions are read
        // once more now that the run is published. A failure is left to the next pass.
        if self.reload_if_changed(&entry, false, self.deps.store.as_ref()).await.is_err() {
            tracing::warn!(run_id = %args.run_id, "register_run: the credential versions could not be read after the insert");
        }
        tracing::info!(run_id = %args.run_id, "run registered");
        reply
    }

    /// Load the credentials of a run and bind them: the one path of a registration and of a
    /// re-check reload. An `active` row whose seal does not authenticate is marked `unreadable`.
    /// Returns the bind result and the sorted versions of the rows that were bound.
    async fn load_bound(&self, ctx: &RunContext, store: &dyn EgressStore) -> Result<(BindResult, Vec<CredentialVersion>), StoreError> {
        let rows = store.load_credentials(ctx.org, ctx.principal).await?;
        let mut seen: Vec<CredentialVersion> = rows
            .iter()
            .map(|r| CredentialVersion {
                id: r.id,
                generation: r.generation,
                state: r.state,
            })
            .collect();
        seen.sort_by_key(|v| v.id);
        let active: HashSet<Uuid> = rows.iter().filter(|r| r.state == CredentialState::Active).map(|r| r.id).collect();
        let bound = bind_credentials(ctx, rows, &self.deps.ring, &self.deps.limits);
        for &(id, generation, skip) in &bound.skipped {
            m::credential_skipped(skip);
            if skip == Skip::AuthFailed && active.contains(&id) {
                // The credential stays out of the run whatever the write does.
                // `Ok(true)`: the row now reads `unreadable`; record it, so the next check does
                // not reload for the write of this sidecar. `Err`: the write may not have
                // committed. Record `unreadable` anyway: the row still reads `active`, so the
                // versions differ at the next check, which reloads and retries the guarded write.
                // `Ok(false)`: the guard refused; the row differs already.
                if matches!(store.mark_state(id, generation, CredentialState::Unreadable).await, Ok(true) | Err(_))
                    && let Some(v) = seen.iter_mut().find(|v| v.id == id && v.generation == generation)
                {
                    v.state = CredentialState::Unreadable;
                }
            }
        }
        Ok((bound, seen))
    }

    /// Remove a run: cancel its work, close its socket and delete the socket file. An unknown run
    /// is not an error.
    pub async fn unregister(&self, run_id: Uuid) {
        let mut runs = self.runs.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        // A registration of this run in flight must not insert after this removal.
        if let Some(list) = self.pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&run_id) {
            for (_, token) in list {
                token.cancel();
            }
        }
        if let Some(entry) = runs.remove(&run_id) {
            // Under the lock: a new registration of this run cannot bind its socket meanwhile.
            close_entry(&entry);
            m::runs_registered(runs.len());
            drop(runs);
        } else {
            drop(runs);
        }
        tracing::info!(run_id = %run_id, "run unregistered");
    }

    /// True while every run is suspended (two failed re-checks in a row).
    pub fn is_suspended(&self) -> bool {
        self.deps.suspended.load(Ordering::Acquire)
    }

    /// The re-check of spec §7.3. For each run: the predicate again (a failure removes the run),
    /// then the credential versions; when they changed, the credentials are loaded and bound
    /// again and the bindings are swapped. The first store failure ends the pass and counts one
    /// failed check. The first good check after a suspension reloads every run (ruling F24).
    ///
    /// No lock is held across a store call, so an `UnregisterRun` is never delayed.
    pub async fn recheck_all(&self) -> RecheckReport {
        self.recheck_at(Utc::now()).await
    }

    /// [`RunRegistry::recheck_all`] at the time `now`. A test sets the time of the deadline check.
    async fn recheck_at(&self, now: DateTime<Utc>) -> RecheckReport {
        let force = self.is_suspended();
        let entries: Vec<Arc<RunEntry>> = self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner()).values().cloned().collect();
        let mut report = RecheckReport::default();
        // The hard stop at the deadline comes first and needs no store call, so a store fault
        // or a slow pass cannot keep a run past its end.
        let (expired, entries): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| e.ends_at <= now);
        for entry in expired {
            if self.remove_if_current(&entry, "the run reached its deadline; run removed") {
                report.removed += 1;
            }
        }
        // Up to `RECHECK_CONCURRENCY` runs at a time, so the time of a pass is not the sum of all
        // database calls. The first store failure still ends the pass: the stream is dropped,
        // which drops the checks in flight. A dropped check swaps no bindings (its swap comes
        // after its last store call), as a pass that `recheck_loop` drops at its time limit.
        let checks: Vec<_> = entries.into_iter().map(|entry| async move { self.recheck_run(&entry, force).await }).collect();
        let mut checks = futures::stream::iter(checks).buffer_unordered(RECHECK_CONCURRENCY);
        while let Some(checked) = checks.next().await {
            match checked {
                Ok(RunCheck::Unchanged) => {}
                Ok(RunCheck::Reloaded) => report.reloaded += 1,
                Ok(RunCheck::Removed) => report.removed += 1,
                Ok(RunCheck::Busy) => report.skipped += 1,
                Err(StoreError::Unavailable) => {
                    report.store_failed = true;
                    break;
                }
            }
        }
        drop(checks);
        self.record_check(report.store_failed);
        report
    }

    /// Count a re-check that did not end in time as a failed check (`recheck::RECHECK_TIMEOUT`).
    pub(crate) fn record_timeout(&self) {
        self.record_check(true);
    }

    /// Count a failed check, or clear the count and the suspension after a good one.
    fn record_check(&self, failed: bool) {
        if failed {
            let in_a_row = self.failed_checks.fetch_add(1, Ordering::AcqRel).saturating_add(1);
            if in_a_row >= FAILED_CHECKS_TO_SUSPEND && !self.deps.suspended.swap(true, Ordering::AcqRel) {
                crate::metrics::suspended(true);
                tracing::warn!(failed_checks = in_a_row, "the egress store failed in a row; every run is suspended");
            } else {
                tracing::warn!(failed_checks = in_a_row, "an egress re-check failed");
            }
        } else {
            self.failed_checks.store(0, Ordering::Release);
            if self.deps.suspended.swap(false, Ordering::AcqRel) {
                crate::metrics::suspended(false);
                tracing::info!("the egress store answers again; the suspension is lifted");
            }
        }
    }

    async fn recheck_run(&self, entry: &Arc<RunEntry>, force: bool) -> Result<RunCheck, StoreError> {
        if entry.cancel.is_cancelled() {
            return Ok(RunCheck::Unchanged);
        }
        let store = self.deps.recheck_store.as_ref();
        if store.check_run(&entry.query).await?.is_none() {
            return Ok(if self.remove_if_current(entry, "the run predicate failed; run removed") {
                RunCheck::Removed
            } else {
                RunCheck::Unchanged
            });
        }
        // No wait for the reload lock. The registration holds it across its reload through the
        // main store, and a slow main pool must not make this pass reach `RECHECK_TIMEOUT`. The
        // holder reads the versions itself, and the next pass checks the run again.
        let Ok(serial) = entry.reload.try_lock() else {
            tracing::debug!(run_id = %entry.run_id, "another reload of the run is in progress; this pass skips its reload");
            return Ok(RunCheck::Busy);
        };
        self.reload_locked(entry, force, store, serial).await
    }

    /// The credential half of a re-check: read the versions, and load and bind the credentials
    /// again when they changed (or when `force`). `store`: the store of the caller (registration or
    /// re-check).
    async fn reload_if_changed(&self, entry: &Arc<RunEntry>, force: bool, store: &dyn EgressStore) -> Result<RunCheck, StoreError> {
        let serial = entry.reload.lock().await;
        self.reload_locked(entry, force, store, serial).await
    }

    /// [`RunRegistry::reload_if_changed`] with the reload lock of the run held (`_serial`): one
    /// reload at a time for the run, from the version read to the update of `seen`.
    async fn reload_locked(&self, entry: &Arc<RunEntry>, force: bool, store: &dyn EgressStore, _serial: tokio::sync::MutexGuard<'_, ()>) -> Result<RunCheck, StoreError> {
        let mut versions = store.credential_versions(entry.ctx.org, entry.ctx.principal).await?;
        versions.sort_by_key(|v| v.id);
        let changed = *entry.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) != versions;
        if !changed && !force {
            return Ok(RunCheck::Unchanged);
        }
        let (bound, seen) = self.load_bound(&entry.ctx, store).await?;
        if entry.cancel.is_cancelled() {
            // Unregistered during the load: nothing to swap.
            return Ok(RunCheck::Unchanged);
        }
        let usable = entry.keep_usable(bound.usable);
        {
            let mut bindings = entry.bindings.write().unwrap_or_else(|poisoned| poisoned.into_inner());
            // A change of the agent's egress domains applies from the next run (spec §7.3).
            let egress = bindings.egress.clone();
            // The hosts of the registration stay blocked, also when a row was deleted.
            let mut blocked = bound.blocked;
            for host in &entry.blocked_at_registration {
                if !blocked.contains(host) {
                    blocked.push(host.clone());
                }
            }
            *bindings = Arc::new(RunBindings { usable, blocked, egress });
        }
        let before = std::mem::replace(&mut *entry.seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), seen.clone());
        for id in changed_ids(&before, &seen) {
            for hook in &self.deps.on_generation_change {
                hook(id);
            }
        }
        tracing::info!(run_id = %entry.run_id, "the credentials of a run were loaded again");
        Ok(RunCheck::Reloaded)
    }

    /// Remove `entry` if it is still the registered entry of its run. A newer registration of
    /// the same run stays.
    fn remove_if_current(&self, entry: &Arc<RunEntry>, why: &'static str) -> bool {
        let mut runs = self.runs.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !runs.get(&entry.run_id).is_some_and(|current| Arc::ptr_eq(current, entry)) {
            return false;
        }
        runs.remove(&entry.run_id);
        close_entry(entry);
        m::runs_registered(runs.len());
        drop(runs);
        tracing::info!(run_id = %entry.run_id, "{why}");
        true
    }
}

/// The sorted, deduplicated `host:port` set of a credential's binding.
fn host_keys(c: &BoundCredential) -> Vec<String> {
    let mut keys: Vec<String> = c.binding.hosts.iter().map(ToString::to_string).collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Cancel the work of a removed run, close its listener and delete its socket file. The caller
/// holds the write lock of `runs`.
fn close_entry(entry: &RunEntry) {
    entry.cancel.cancel();
    drop(entry.take_listener());
    remove_socket(&entry.socket_path);
}

/// The ids whose version differs between two lists, or that are in one list only.
fn changed_ids(before: &[CredentialVersion], after: &[CredentialVersion]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = before.iter().filter(|v| !after.contains(v)).map(|v| v.id).collect();
    for v in after {
        if !before.contains(v) && !ids.contains(&v.id) {
            ids.push(v.id);
        }
    }
    ids
}

fn remove_socket(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(error = %e, "the run socket file cannot be removed"),
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use paigasus_egress_core::seal::{self, SealedCredential};
    use paigasus_egress_core::{Binding, CredentialAad, CredentialKind, CredentialSecret, HeaderFormat, KeyId};
    use zeroize::Zeroizing;

    use super::*;
    use crate::store::{CredentialRow, CredentialVersion};

    fn uuid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    /// A store with one run and two rows whose seals do not authenticate: one `active`, one
    /// `disabled`. It records each `mark_state` call. It does not apply the `state = 'active'`
    /// guard of the SQL, so the registry's own filter is what is tested.
    struct RecordingStore {
        ring: Arc<KeyRing>,
        marks: Mutex<Vec<Uuid>>,
    }

    impl RecordingStore {
        fn row(&self, id: u128, state: CredentialState) -> CredentialRow {
            let plain = SealedCredential {
                v: 1,
                kind: CredentialKind::StaticHeader {
                    header: "authorization".into(),
                    format: HeaderFormat::Bearer,
                },
                binding: Binding {
                    hosts: vec!["api.test:443".parse().unwrap()],
                    allow_wildcard: false,
                    allow_private_cidrs: Vec::new(),
                    upstream_ca_pem: None,
                    placeholder_env: None,
                },
                secret: CredentialSecret {
                    value: Zeroizing::new(b"a-secret-value-of-24-byte".to_vec()),
                    client_secret: None,
                },
            }
            .to_plaintext();
            // Sealed for generation 1, stored as generation 2: the seal does not authenticate.
            let aad = CredentialAad {
                id: uuid(id),
                org: uuid(1),
                principal: uuid(2),
                generation: 1,
            };
            let blob = seal::seal(&self.ring, &aad.encode(), &plain).unwrap();
            CredentialRow {
                id: uuid(id),
                generation: 2,
                state,
                key_id: blob.key_id,
                sealed: Zeroizing::new(blob.bytes),
                display_hosts: vec!["api.test:443".to_owned()],
            }
        }
    }

    #[async_trait]
    impl EgressStore for RecordingStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            Ok(vec![self.row(10, CredentialState::Active), self.row(11, CredentialState::Disabled)])
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            // What the table holds: the first row reads `unreadable` once it was marked.
            let first = if self.marks.lock().unwrap().is_empty() {
                CredentialState::Active
            } else {
                CredentialState::Unreadable
            };
            Ok(vec![
                CredentialVersion {
                    id: uuid(10),
                    generation: 2,
                    state: first,
                },
                CredentialVersion {
                    id: uuid(11),
                    generation: 2,
                    state: CredentialState::Disabled,
                },
            ])
        }
        async fn mark_state(&self, id: Uuid, seen_generation: i64, to: CredentialState) -> Result<bool, StoreError> {
            assert_eq!((seen_generation, to), (2, CredentialState::Unreadable));
            self.marks.lock().unwrap().push(id);
            Ok(true)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    /// A store that passes every run after a delay, with no credential.
    struct SlowStore;

    #[async_trait]
    impl EgressStore for SlowStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            Ok(Vec::new())
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            Ok(Vec::new())
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    fn deps(store: Arc<dyn EgressStore>, ring: Arc<KeyRing>, runs_dir: &std::path::Path, max_runs: usize) -> RegistryDeps {
        RegistryDeps {
            recheck_store: Arc::clone(&store),
            store,
            ring,
            limits: Arc::new(EgressLimits {
                allow_domains: Vec::new(),
                allowed_ports: vec![443],
                allow_private_cidrs: Vec::new(),
                deny_cidrs: Vec::new(),
                strip_headers: Vec::new(),
                max_runs,
                max_connections_per_run: 1,
            }),
            runs_dir: runs_dir.to_path_buf(),
            worker_uid: 1,
            holder_prefix: "podA/".to_owned(),
            suspended: Arc::new(AtomicBool::new(false)),
            on_generation_change: Vec::new(),
            proxy: crate::proxy::test_proxy(),
        }
    }

    fn args(run: u128) -> RegisterRunArgs {
        RegisterRunArgs {
            run_id: uuid(run),
            inbox_id: uuid(4),
            lease_token: 7,
            deadline: Utc::now() + Duration::minutes(5),
        }
    }

    fn ring() -> Arc<KeyRing> {
        let key = [9u8; 32];
        Arc::new(KeyRing::new(vec![Zeroizing::new(key)], &KeyId::of(&key).to_hex()).unwrap())
    }

    #[test]
    fn the_recheck_pool_holds_at_most_the_checks_of_a_pass() {
        let options = recheck_pool_options("postgres://u:p@db.test/agent_host");
        assert_eq!(options.get_max_connections(), Some(4));
        assert_eq!(options.get_url(), "postgres://u:p@db.test/agent_host");
    }

    #[tokio::test]
    async fn two_concurrent_registrations_do_not_pass_max_runs() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let registry = RunRegistry::new(deps(Arc::new(SlowStore), ring(), dir.path(), 1));
        // Both calls pass the first capacity check before either inserts.
        let (a, b) = tokio::join!(registry.register(args(6)), registry.register(args(7)));
        let mut codes = [a.err(), b.err()];
        codes.sort_by_key(|c| c.map(ControlErrorCode::as_str));
        assert_eq!(codes, [None, Some(ControlErrorCode::Capacity)]);
        assert_eq!(registry.len(), 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "one socket file");
    }

    /// A store whose first `check_run` signals `started` and then waits for `release`. The later
    /// calls (the registration checks the lease again after the load) pass at once.
    #[derive(Default)]
    struct BlockingStore {
        calls: std::sync::atomic::AtomicUsize,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl EgressStore for BlockingStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.started.notify_one();
                self.release.notified().await;
            }
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            Ok(Vec::new())
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            Ok(Vec::new())
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    /// A registration of run 6 that is blocked in `check_run`, and its registry.
    async fn blocked_registration(dir: &std::path::Path) -> (Arc<BlockingStore>, Arc<RunRegistry>, tokio::task::JoinHandle<Result<RegisteredReply, ControlErrorCode>>) {
        let store = Arc::new(BlockingStore::default());
        let registry = RunRegistry::new(deps(store.clone(), ring(), dir, 2));
        let task = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.register(args(6)).await }
        });
        store.started.notified().await;
        (store, registry, task)
    }

    #[tokio::test]
    async fn unregister_is_not_delayed_by_a_slow_registration() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry, task) = blocked_registration(dir.path()).await;
        tokio::time::timeout(std::time::Duration::from_secs(1), registry.unregister(uuid(6)))
            .await
            .expect("unregister does not wait for the store call of a registration");
        assert!(!task.is_finished(), "the registration still waits for the store");
        assert!(registry.get(uuid(6)).is_none());
        store.release.notify_one();
        let _ = task.await.unwrap();
    }

    /// A store whose first `check_run` blocks until `release`; later calls pass at once. The first
    /// call is the registration that the test cancels.
    #[derive(Default)]
    struct FirstCallBlocks {
        calls: std::sync::atomic::AtomicUsize,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
        /// How long `load_credentials` takes.
        load_delay: Option<std::time::Duration>,
    }

    #[async_trait]
    impl EgressStore for FirstCallBlocks {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 && self.load_delay.is_none() {
                self.started.notify_one();
                self.release.notified().await;
            }
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            if let Some(delay) = self.load_delay {
                tokio::time::sleep(delay).await;
            }
            Ok(Vec::new())
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            Ok(Vec::new())
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn a_cancelled_registration_does_not_return_a_later_registration_of_the_run() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let store = Arc::new(FirstCallBlocks::default());
        let registry = RunRegistry::new(deps(store.clone(), ring(), dir.path(), 2));
        let a = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.register(args(6)).await }
        });
        store.started.notified().await;
        // A is cancelled; B registers the run while A waits.
        registry.unregister(uuid(6)).await;
        registry.register(args(6)).await.expect("B registers");
        store.release.notify_one();
        assert_eq!(a.await.unwrap(), Err(ControlErrorCode::Refused), "A never returns the socket of B");
        assert!(registry.get(uuid(6)).is_some(), "B stays registered");
    }

    #[tokio::test]
    async fn a_deadline_that_passes_while_the_credentials_load_gives_no_socket() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let slow = Arc::new(FirstCallBlocks {
            load_delay: Some(std::time::Duration::from_millis(400)),
            ..FirstCallBlocks::default()
        });
        let registry = RunRegistry::new(deps(slow, ring(), dir.path(), 2));
        let mut late = args(6);
        late.deadline = Utc::now() + Duration::milliseconds(150);
        assert_eq!(registry.register(late).await, Err(ControlErrorCode::BadRequest));
        assert!(registry.get(uuid(6)).is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no socket file");
        // The positive control: a deadline that outlasts the load registers.
        let mut ok = args(7);
        ok.deadline = Utc::now() + Duration::seconds(30);
        registry.register(ok).await.expect("registered");
    }

    #[tokio::test]
    async fn an_unregister_during_a_registration_is_not_lost() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry, task) = blocked_registration(dir.path()).await;
        // Bounded: an `unregister` that waits for the registration would otherwise hang here.
        tokio::time::timeout(std::time::Duration::from_secs(1), registry.unregister(uuid(6)))
            .await
            .expect("unregister ends while the registration waits");
        store.release.notify_one();
        assert_eq!(task.await.unwrap(), Err(ControlErrorCode::Refused));
        assert!(registry.get(uuid(6)).is_none());
        assert!(registry.is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no socket file");
        assert!(registry.pending.lock().unwrap().is_empty(), "no token is left behind");
        // Positive control: a registration after the removal registers.
        let store = Arc::new(BlockingStore::default());
        let registry = RunRegistry::new(deps(store.clone(), ring(), dir.path(), 2));
        store.release.notify_one();
        registry.register(args(6)).await.expect("registered");
        assert_eq!(registry.len(), 1);
        assert!(registry.pending.lock().unwrap().is_empty(), "the finished registration removed its token");
    }

    #[tokio::test]
    async fn only_an_active_row_that_fails_authentication_is_marked_unreadable() {
        let key = [9u8; 32];
        let ring = Arc::new(KeyRing::new(vec![Zeroizing::new(key)], &KeyId::of(&key).to_hex()).unwrap());
        let store = Arc::new(RecordingStore {
            ring: Arc::clone(&ring),
            marks: Mutex::new(Vec::new()),
        });
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let registry = RunRegistry::new(RegistryDeps {
            store: store.clone(),
            recheck_store: store.clone(),
            ring,
            limits: Arc::new(EgressLimits {
                allow_domains: Vec::new(),
                allowed_ports: vec![443],
                allow_private_cidrs: Vec::new(),
                deny_cidrs: Vec::new(),
                strip_headers: Vec::new(),
                max_runs: 1,
                max_connections_per_run: 1,
            }),
            runs_dir: dir.path().to_path_buf(),
            worker_uid: 1,
            holder_prefix: "podA/".to_owned(),
            suspended: Arc::new(AtomicBool::new(false)),
            on_generation_change: Vec::new(),
            proxy: crate::proxy::test_proxy(),
        });
        let args = RegisterRunArgs {
            run_id: uuid(6),
            inbox_id: uuid(4),
            lease_token: 7,
            deadline: Utc::now() + Duration::minutes(5),
        };
        registry.register(args).await.expect("registered");
        assert_eq!(*store.marks.lock().unwrap(), vec![uuid(10)]);
    }

    /// A correctly sealed static credential `id` of generation `generation` for `host`.
    fn good_row(ring: &KeyRing, id: u128, generation: i64, state: CredentialState, host: &str) -> CredentialRow {
        let plain = SealedCredential {
            v: 1,
            kind: CredentialKind::StaticHeader {
                header: "authorization".into(),
                format: HeaderFormat::Bearer,
            },
            binding: Binding {
                hosts: vec![host.parse().unwrap()],
                allow_wildcard: false,
                allow_private_cidrs: Vec::new(),
                upstream_ca_pem: None,
                placeholder_env: None,
            },
            secret: CredentialSecret {
                value: Zeroizing::new(b"a-secret-value-of-24-byte".to_vec()),
                client_secret: None,
            },
        }
        .to_plaintext();
        let aad = CredentialAad {
            id: uuid(id),
            org: uuid(1),
            principal: uuid(2),
            generation,
        };
        let blob = seal::seal(ring, &aad.encode(), &plain).unwrap();
        CredentialRow {
            id: uuid(id),
            generation,
            state,
            key_id: blob.key_id,
            sealed: Zeroizing::new(blob.bytes),
            display_hosts: vec![host.to_owned()],
        }
    }

    /// A store whose answers the test scripts: one credential 10 for `api.test:443` of
    /// `generation`, a predicate that passes while `predicate` is set, and every call failing
    /// while `fail` is set. While `hold` is set, the next `check_run` signals `started` and waits
    /// for `release` before it reads `predicate`.
    struct ScriptedStore {
        ring: Arc<KeyRing>,
        fail: AtomicBool,
        predicate: AtomicBool,
        generation: std::sync::atomic::AtomicI64,
        /// While set, the credential row is deleted: no row and no version.
        deleted: AtomicBool,
        /// When set, the next `load_credentials` deletes the row after it answers.
        delete_after_load: AtomicBool,
        /// When set, the next `load_credentials` ends the predicate after it answers.
        expire_after_load: AtomicBool,
        /// How many times `load_credentials` was called.
        loads: std::sync::atomic::AtomicUsize,
        /// While set, the next `load_credentials` signals `load_started` and waits for
        /// `load_release`.
        load_hold: AtomicBool,
        load_started: tokio::sync::Notify,
        load_release: tokio::sync::Notify,
        hold: AtomicBool,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    impl ScriptedStore {
        fn new(ring: Arc<KeyRing>) -> Arc<ScriptedStore> {
            Arc::new(ScriptedStore {
                ring,
                fail: AtomicBool::new(false),
                predicate: AtomicBool::new(true),
                generation: std::sync::atomic::AtomicI64::new(1),
                deleted: AtomicBool::new(false),
                delete_after_load: AtomicBool::new(false),
                expire_after_load: AtomicBool::new(false),
                loads: std::sync::atomic::AtomicUsize::new(0),
                load_hold: AtomicBool::new(false),
                load_started: tokio::sync::Notify::new(),
                load_release: tokio::sync::Notify::new(),
                hold: AtomicBool::new(false),
                started: tokio::sync::Notify::new(),
                release: tokio::sync::Notify::new(),
            })
        }

        fn failing(&self) -> Result<(), StoreError> {
            if self.fail.load(Ordering::SeqCst) { Err(StoreError::Unavailable) } else { Ok(()) }
        }
    }

    #[async_trait]
    impl EgressStore for ScriptedStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            if self.hold.swap(false, Ordering::SeqCst) {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.failing()?;
            Ok(self.predicate.load(Ordering::SeqCst).then(|| RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                // An egress domain only where the operator list covers it.
                egress_domains: vec!["api.test".to_owned()],
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            if self.load_hold.swap(false, Ordering::SeqCst) {
                self.load_started.notify_one();
                self.load_release.notified().await;
            }
            self.failing()?;
            if self.deleted.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            let rows = vec![good_row(&self.ring, 10, self.generation.load(Ordering::SeqCst), CredentialState::Active, "api.test:443")];
            if self.delete_after_load.swap(false, Ordering::SeqCst) {
                self.deleted.store(true, Ordering::SeqCst);
            }
            if self.expire_after_load.swap(false, Ordering::SeqCst) {
                self.predicate.store(false, Ordering::SeqCst);
            }
            Ok(rows)
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            self.failing()?;
            if self.deleted.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            Ok(vec![CredentialVersion {
                id: uuid(10),
                generation: self.generation.load(Ordering::SeqCst),
                state: CredentialState::Active,
            }])
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    /// A registry over a scripted store with runs `runs` registered.
    async fn scripted(dir: &std::path::Path, runs: &[u128]) -> (Arc<ScriptedStore>, Arc<RunRegistry>) {
        let ring = ring();
        let store = ScriptedStore::new(Arc::clone(&ring));
        let registry = RunRegistry::new(deps(store.clone(), ring, dir, 8));
        for &run in runs {
            registry.register(args(run)).await.expect("registered");
        }
        (store, registry)
    }

    fn injects(registry: &RunRegistry, run: u128) -> Option<(u128, i64)> {
        match registry.get(uuid(run))?.current_bindings().route("api.test", 443) {
            crate::bindings::Route::Inject(c) => Some((c.id.as_u128(), c.generation)),
            _ => None,
        }
    }

    #[tokio::test]
    async fn reloads_of_one_run_do_not_overlap() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        let entry = registry.get(uuid(6)).expect("the run");
        let loads_after_registration = store.loads.load(Ordering::SeqCst);
        // The credential changed, so a reload loads the rows again. The first load is held.
        store.generation.store(2, Ordering::SeqCst);
        store.load_hold.store(true, Ordering::SeqCst);
        let first = tokio::spawn({
            let (registry, entry) = (Arc::clone(&registry), Arc::clone(&entry));
            async move { registry.reload_if_changed(&entry, false, registry.deps.store.as_ref()).await }
        });
        store.load_started.notified().await;
        let second = tokio::spawn({
            let (registry, entry) = (Arc::clone(&registry), Arc::clone(&entry));
            async move { registry.reload_if_changed(&entry, false, registry.deps.store.as_ref()).await }
        });
        // The second reload has time to run. It must wait for the first one.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!second.is_finished(), "the second reload waits");
        assert_eq!(store.loads.load(Ordering::SeqCst), loads_after_registration + 1, "no second load while the first runs");
        store.load_release.notify_one();
        assert!(matches!(first.await.unwrap(), Ok(RunCheck::Reloaded)));
        // The first reload updated `seen`, so the second finds nothing to do.
        assert!(matches!(second.await.unwrap(), Ok(RunCheck::Unchanged)));
        assert_eq!(store.loads.load(Ordering::SeqCst), loads_after_registration + 1);
    }

    #[tokio::test]
    async fn a_re_check_skips_the_reload_of_a_run_whose_reload_lock_is_held() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        let entry = registry.get(uuid(6)).expect("the run");
        // The credential changed, and a reload of the registration holds the lock (as when its
        // reload through a slow main store is in flight).
        store.generation.store(2, Ordering::SeqCst);
        let held = entry.reload.lock().await;
        let report = tokio::time::timeout(std::time::Duration::from_secs(5), registry.recheck_all())
            .await
            .expect("the re-check does not wait for the reload lock");
        assert_eq!(
            report,
            RecheckReport {
                removed: 0,
                reloaded: 0,
                skipped: 1,
                store_failed: false
            },
            "a skip is not a failed check"
        );
        assert_eq!(injects(&registry, 6), Some((10, 1)), "the skipped pass swaps no bindings");
        // The next pass after the holder ends checks the run again and reloads it.
        drop(held);
        let report = registry.recheck_all().await;
        assert_eq!((report.reloaded, report.skipped), (1, 0));
        assert_eq!(injects(&registry, 6), Some((10, 2)), "the new generation serves");
    }

    #[tokio::test]
    async fn a_lease_that_ends_while_the_credentials_load_gives_no_socket() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let ring = ring();
        let store = ScriptedStore::new(Arc::clone(&ring));
        let registry = RunRegistry::new(deps(store.clone(), ring, dir.path(), 8));
        store.expire_after_load.store(true, Ordering::SeqCst);
        assert_eq!(registry.register(args(6)).await, Err(ControlErrorCode::Refused));
        assert!(registry.get(uuid(6)).is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no socket file");
        // The positive control: with the lease intact the same registration succeeds.
        store.predicate.store(true, Ordering::SeqCst);
        registry.register(args(6)).await.expect("registered");
    }

    #[tokio::test]
    async fn a_credential_deleted_between_the_load_and_the_insert_is_not_served() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let ring = ring();
        let store = ScriptedStore::new(Arc::clone(&ring));
        let registry = RunRegistry::new(deps(store.clone(), ring, dir.path(), 8));
        store.delete_after_load.store(true, Ordering::SeqCst);
        registry.register(args(6)).await.expect("registered");
        // No pass of the re-check ran. The registration itself read the versions again.
        assert!(
            matches!(registry.get(uuid(6)).unwrap().current_bindings().route("api.test", 443), crate::bindings::Route::Unusable),
            "the deleted credential does not inject"
        );
    }

    #[tokio::test]
    async fn one_failed_check_keeps_the_bindings() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        store.fail.store(true, Ordering::SeqCst);
        let report = registry.recheck_all().await;
        assert_eq!(
            report,
            RecheckReport {
                removed: 0,
                reloaded: 0,
                skipped: 0,
                store_failed: true
            }
        );
        assert!(!registry.is_suspended(), "one failed check does not suspend");
        assert_eq!(injects(&registry, 6), Some((10, 1)), "the bindings stay");
    }

    #[tokio::test]
    async fn two_failed_checks_suspend_every_run() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6, 7]).await;
        let flag = Arc::clone(&registry.deps().suspended);
        store.fail.store(true, Ordering::SeqCst);
        registry.recheck_all().await;
        assert!(!registry.is_suspended());
        assert!(registry.recheck_all().await.store_failed);
        assert!(registry.is_suspended(), "two failed checks in a row suspend");
        assert!(flag.load(Ordering::SeqCst), "the shared flag of the proxy sees it");
        assert_eq!(registry.len(), 2, "a failed check removes no run");
    }

    /// The value of `agent_host_egress_suspended`. A snapshot resets what it reads, so call it
    /// once for each check.
    fn suspended_gauge(snapshotter: &metrics_util::debugging::Snapshotter) -> Option<f64> {
        use metrics_util::debugging::DebugValue;
        snapshotter.snapshot().into_vec().into_iter().find_map(|(k, _, _, v)| match v {
            DebugValue::Gauge(g) if k.key().name() == paigasus_observability::names::AGENT_HOST_EGRESS_SUSPENDED => Some(g.into_inner()),
            _ => None,
        })
    }

    /// A snapshot resets what it reads, so each test takes one.
    async fn gauge_after(checks: &[bool]) -> Option<f64> {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        for fail in checks {
            store.fail.store(*fail, Ordering::SeqCst);
            registry.recheck_all().await;
        }
        suspended_gauge(&snapshotter)
    }

    #[tokio::test]
    async fn one_failed_check_does_not_set_the_suspension_gauge() {
        assert_eq!(gauge_after(&[true]).await, None);
    }

    #[tokio::test]
    async fn two_failed_checks_set_the_suspension_gauge_to_one() {
        assert_eq!(gauge_after(&[true, true]).await, Some(1.0));
    }

    #[tokio::test]
    async fn a_good_check_sets_the_suspension_gauge_back_to_zero() {
        assert_eq!(gauge_after(&[true, true, false]).await, Some(0.0));
    }

    #[tokio::test]
    async fn failed_checks_that_are_not_in_a_row_do_not_suspend() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        for fail in [true, false, true] {
            store.fail.store(fail, Ordering::SeqCst);
            assert_eq!(registry.recheck_all().await.store_failed, fail);
        }
        assert!(!registry.is_suspended(), "a good check resets the count");
    }

    #[tokio::test]
    async fn a_good_check_lifts_the_suspension() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6, 7]).await;
        store.fail.store(true, Ordering::SeqCst);
        registry.recheck_all().await;
        registry.recheck_all().await;
        assert!(registry.is_suspended());
        let before = registry.get(uuid(6)).unwrap().current_bindings();
        store.fail.store(false, Ordering::SeqCst);
        let report = registry.recheck_all().await;
        assert!(!registry.is_suspended(), "the first good check lifts the suspension");
        // Ruling F24: every run is loaded again, although no credential changed.
        assert_eq!(
            report,
            RecheckReport {
                removed: 0,
                reloaded: 2,
                skipped: 0,
                store_failed: false
            }
        );
        assert!(!Arc::ptr_eq(&before, &registry.get(uuid(6)).unwrap().current_bindings()), "new bindings");
        assert_eq!(injects(&registry, 6), Some((10, 1)));
        // The next good check has nothing to load.
        assert_eq!(registry.recheck_all().await.reloaded, 0);
    }

    #[tokio::test]
    async fn a_run_whose_predicate_fails_is_removed() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        let entry = registry.get(uuid(6)).unwrap();
        assert!(entry.socket_path.exists());
        // Positive control: a passing predicate keeps the run.
        assert_eq!(registry.recheck_all().await, RecheckReport::default());
        assert_eq!(registry.len(), 1);
        store.predicate.store(false, Ordering::SeqCst);
        assert_eq!(registry.recheck_all().await.removed, 1);
        assert!(registry.get(uuid(6)).is_none());
        assert!(entry.cancel.is_cancelled(), "the work of the run is cancelled");
        assert!(!entry.socket_path.exists(), "the socket file is deleted");
    }

    #[tokio::test]
    async fn a_run_is_removed_at_its_deadline_while_its_lease_stays_live() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[]).await;
        // The test sets the time of each pass, so the load of the host cannot move a deadline.
        let mut short = args(6);
        short.deadline = Utc::now() + Duration::minutes(2);
        let mut long = args(7);
        long.deadline = Utc::now() + Duration::minutes(10);
        registry.register(short).await.expect("registered");
        registry.register(long).await.expect("registered");
        let entry = registry.get(uuid(6)).unwrap();
        assert_eq!(entry.ends_at(), short.deadline, "the clamped deadline is kept");
        // Positive control: before the deadline the run stays.
        assert_eq!(registry.recheck_at(short.deadline - Duration::seconds(1)).await.removed, 0);
        assert!(registry.get(uuid(6)).is_some());
        // The lease stays live, and the store even fails: the deadline alone removes the run.
        store.fail.store(true, Ordering::SeqCst);
        let report = registry.recheck_at(short.deadline + Duration::seconds(1)).await;
        assert_eq!(report.removed, 1);
        assert!(registry.get(uuid(6)).is_none(), "the run is gone");
        assert!(entry.cancel.is_cancelled(), "its listener and its tunnels stop");
        assert!(!entry.socket_path.exists(), "the socket file is deleted");
        assert!(registry.get(uuid(7)).is_some(), "a run before its deadline stays");
    }

    /// A store that passes every run. While `delay_ms` is above 0, each `check_run` takes that
    /// long, and `in_flight_max` records the most calls at the same time.
    #[derive(Default)]
    struct DelayStore {
        delay_ms: std::sync::atomic::AtomicU64,
        in_flight: std::sync::atomic::AtomicUsize,
        in_flight_max: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl EgressStore for DelayStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.in_flight_max.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms.load(Ordering::SeqCst))).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            Ok(Vec::new())
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            Ok(Vec::new())
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            Ok(false)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn a_pass_checks_runs_at_the_same_time_up_to_its_bound() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let store = Arc::new(DelayStore::default());
        let registry = RunRegistry::new(deps(store.clone(), ring(), dir.path(), 16));
        for run in 0..12 {
            registry.register(args(100 + run)).await.expect("registered");
        }
        // 12 runs and 200 ms for each predicate read. The test measures the most reads in flight,
        // not the time of the pass: the pass starts a read of each slot before any read can end,
        // so the load of the host does not change the count. One run after the other gives 1.
        store.delay_ms.store(200, Ordering::SeqCst);
        store.in_flight_max.store(0, Ordering::SeqCst);
        assert_eq!(registry.recheck_all().await, RecheckReport::default());
        assert_eq!(store.in_flight_max.load(Ordering::SeqCst), RECHECK_CONCURRENCY, "the bound holds, and the pass uses it");
    }

    #[tokio::test]
    async fn a_generation_change_reloads_and_calls_the_hook() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let ring = ring();
        let store = ScriptedStore::new(Arc::clone(&ring));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut d = deps(store.clone(), ring, dir.path(), 8);
        let sink = Arc::clone(&seen);
        d.on_generation_change.push(Box::new(move |id| sink.lock().unwrap().push(id)));
        let registry = RunRegistry::new(d);
        registry.register(args(6)).await.expect("registered");
        // No change: no reload, no hook.
        assert_eq!(registry.recheck_all().await.reloaded, 0);
        assert!(seen.lock().unwrap().is_empty());
        store.generation.store(2, Ordering::SeqCst);
        assert_eq!(registry.recheck_all().await.reloaded, 1);
        assert_eq!(*seen.lock().unwrap(), vec![uuid(10)]);
        assert_eq!(injects(&registry, 6), Some((10, 2)), "the new generation is bound");
    }

    #[tokio::test]
    async fn a_recheck_does_not_delay_an_unregister() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        store.hold.store(true, Ordering::SeqCst);
        let task = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.recheck_all().await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), store.started.notified())
            .await
            .expect("the re-check calls the store");
        tokio::time::timeout(std::time::Duration::from_secs(1), registry.unregister(uuid(6)))
            .await
            .expect("unregister does not wait for the store call of a re-check");
        store.release.notify_one();
        assert_eq!(task.await.unwrap(), RecheckReport::default());
        assert!(registry.is_empty(), "the re-check does not bring the run back");
    }

    #[tokio::test]
    async fn a_recheck_does_not_remove_a_newer_registration_of_the_same_run() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let (store, registry) = scripted(dir.path(), &[6]).await;
        store.hold.store(true, Ordering::SeqCst);
        let task = tokio::spawn({
            let registry = Arc::clone(&registry);
            async move { registry.recheck_all().await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), store.started.notified())
            .await
            .expect("the re-check calls the store");
        // The old entry goes and a new registration of the same run comes in.
        registry.unregister(uuid(6)).await;
        registry.register(args(6)).await.expect("registered again");
        let newer = registry.get(uuid(6)).unwrap();
        // The held re-check of the old entry now sees a failing predicate.
        store.predicate.store(false, Ordering::SeqCst);
        store.release.notify_one();
        assert_eq!(task.await.unwrap().removed, 0);
        assert!(Arc::ptr_eq(&registry.get(uuid(6)).expect("the newer run stays"), &newer));
        assert!(newer.socket_path.exists());
    }

    /// The host of a credential that existed at registration stays blocked for the rest of the
    /// run, also after the row is deleted. Without this, a host that is also an egress domain
    /// turns into `Pass`, and the agent's own headers go to a credential host.
    #[tokio::test]
    async fn a_deleted_credential_host_that_is_also_an_egress_domain_stays_unusable() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let ring = ring();
        let store = ScriptedStore::new(Arc::clone(&ring));
        let mut d = deps(store.clone(), ring, dir.path(), 8);
        d.limits = Arc::new(EgressLimits {
            allow_domains: vec!["api.test:443".parse().unwrap()],
            allowed_ports: vec![443],
            allow_private_cidrs: Vec::new(),
            deny_cidrs: Vec::new(),
            strip_headers: Vec::new(),
            max_runs: 8,
            max_connections_per_run: 1,
        });
        let registry = RunRegistry::new(d);
        registry.register(args(6)).await.expect("registered");
        let route = || registry.get(uuid(6)).unwrap().current_bindings().route("api.test", 443);
        assert!(matches!(route(), crate::bindings::Route::Inject(_)), "the credential is bound");
        store.deleted.store(true, Ordering::SeqCst);
        assert_eq!(registry.recheck_all().await.reloaded, 1, "the deletion reloads the run");
        let after = route();
        assert!(matches!(after, crate::bindings::Route::Unusable), "a deleted credential host never routes Pass: {after:?}");
    }

    /// A store whose credential 10 becomes unreadable (its seal no longer authenticates) when
    /// `unreadable` is set, and whose `mark_state` always fails. It counts the calls.
    struct FailingWriteStore {
        ring: Arc<KeyRing>,
        unreadable: AtomicBool,
        marks: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl EgressStore for FailingWriteStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            Ok(Some(RunContext {
                org: uuid(1),
                principal: uuid(2),
                agent: uuid(3),
                started_at: Utc::now(),
                egress_domains: Vec::new(),
            }))
        }
        async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
            let mut row = good_row(&self.ring, 10, 1, CredentialState::Active, "api.test:443");
            if self.unreadable.load(Ordering::SeqCst) {
                // Sealed for generation 1, stored as generation 2: the seal does not authenticate.
                row.generation = 2;
            }
            Ok(vec![row])
        }
        async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
            let generation = if self.unreadable.load(Ordering::SeqCst) { 2 } else { 1 };
            Ok(vec![CredentialVersion {
                id: uuid(10),
                generation,
                state: CredentialState::Active,
            }])
        }
        async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
            self.marks.fetch_add(1, Ordering::SeqCst);
            Err(StoreError::Unavailable)
        }
        async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn a_failed_unreadable_write_is_retried_at_the_next_check() {
        let dir = tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").unwrap();
        let ring = ring();
        let store = Arc::new(FailingWriteStore {
            ring: Arc::clone(&ring),
            unreadable: AtomicBool::new(false),
            marks: std::sync::atomic::AtomicUsize::new(0),
        });
        let registry = RunRegistry::new(deps(store.clone(), ring, dir.path(), 8));
        registry.register(args(6)).await.expect("registered");
        assert_eq!(store.marks.load(Ordering::SeqCst), 0, "a readable credential is not marked");
        store.unreadable.store(true, Ordering::SeqCst);
        // The first check reloads, the seal fails and the write fails.
        assert_eq!(registry.recheck_all().await.reloaded, 1);
        assert_eq!(store.marks.load(Ordering::SeqCst), 1);
        // The row still reads `active`, so the next check reloads and writes again.
        let report = registry.recheck_all().await;
        assert_eq!(report.reloaded, 1, "the next check reloads the run");
        assert_eq!(store.marks.load(Ordering::SeqCst), 2, "the write is tried again");
        assert!(!report.store_failed, "a failed write is not a store failure");
        assert!(!registry.is_suspended());
        assert!(injects(&registry, 6).is_none(), "the unreadable credential stays out of the run");
    }
}
