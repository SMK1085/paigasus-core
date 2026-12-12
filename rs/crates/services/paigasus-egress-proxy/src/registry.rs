// SPDX-License-Identifier: Apache-2.0

//! The registered runs (spec §7.2). `RegisterRun` checks the run predicate in the database, opens
//! the credentials of the principal, makes the run CA and binds the run socket. `UnregisterRun`
//! removes the run at once.
//!
//! The order of the checks in [`RunRegistry::register`]: the holder prefix, `max_runs` (a run that
//! is already registered does not count), the predicate, the idempotent return, the deadline
//! clamp, the credentials, the CA, then under the lock `max_runs` again and the socket. A log
//! line holds the run id (and the code of a refusal) only.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{DateTime, Duration, Utc};
use paigasus_egress_core::{Authority, ControlErrorCode, CredentialState, HostPattern, KeyRing, RegisteredReply};
use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::bindings::{RunBindings, Skip, bind_credentials, egress_intersection};
use crate::ca::{CaError, RunCa};
use crate::config::EgressLimits;
use crate::control::bind_control_socket;
use crate::metrics as m;
use crate::store::{EgressStore, RunContext, RunQuery, StoreError};

/// The longest run: a deadline is clamped to `run.started_at` plus this (spec §7.2).
pub const MAX_RUN_SECONDS: i64 = 3600;
/// The CA stays valid this long after the deadline.
pub const CA_GRACE_SECONDS: i64 = 300;

/// What the registry needs.
pub struct RegistryDeps {
    pub store: Arc<dyn EgressStore>,
    pub ring: Arc<KeyRing>,
    pub limits: Arc<EgressLimits>,
    pub runs_dir: PathBuf,
    /// The only uid that may connect to the control socket and to a run socket.
    pub worker_uid: u32,
    /// `"<HOSTNAME>/"`. The lease holder of a run of this pod starts with it.
    pub holder_prefix: String,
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
    /// The credentials that were usable at registration (ruling F9). The run CA permits only their
    /// hosts and the egress domains, so a reload keeps in `usable` only these ids: a credential
    /// that is created or turned on during the run applies from the next run (spec §7.3).
    pub usable_at_registration: HashSet<Uuid>,
    /// Cancelled when the run is removed.
    pub cancel: CancellationToken,
    listener: Mutex<Option<UnixListener>>,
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
        self.check_capacity(&self.runs.read().unwrap_or_else(|poisoned| poisoned.into_inner()), args.run_id)?;
        let pending = self.start_pending(args.run_id);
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
        if let Some(entry) = self.get(args.run_id) {
            return entry.reply();
        }
        let deadline = args.deadline.min(ctx.started_at + Duration::seconds(MAX_RUN_SECONDS));
        if deadline <= Utc::now() {
            return Err(ControlErrorCode::BadRequest);
        }

        let rows = self
            .deps
            .store
            .load_credentials(ctx.org, ctx.principal)
            .await
            .map_err(|StoreError::Unavailable| ControlErrorCode::StoreUnavailable)?;
        let active: HashSet<Uuid> = rows.iter().filter(|r| r.state == CredentialState::Active).map(|r| r.id).collect();
        let bound = bind_credentials(&ctx, rows, &self.deps.ring, &self.deps.limits);
        for &(id, generation, skip) in &bound.skipped {
            m::credential_skipped(skip);
            if skip == Skip::AuthFailed && active.contains(&id) {
                // A failed write leaves the row as it is; the credential stays out of the run.
                let _ = self.deps.store.mark_state(id, generation, CredentialState::Unreadable).await;
            }
        }
        let egress = egress_intersection(&ctx.egress_domains, &self.deps.limits.allow_domains);
        let mut permitted: Vec<HostPattern> = bound.usable.iter().flat_map(|c| c.binding.hosts.iter().cloned()).collect();
        permitted.extend(egress.iter().cloned());
        let ca = RunCa::new(&permitted, deadline + Duration::seconds(CA_GRACE_SECONDS)).map_err(|_| ControlErrorCode::Internal)?;
        let socket_path = self.deps.runs_dir.join(format!("{}.sock", args.run_id));
        if socket_path.to_str().is_none() {
            return Err(ControlErrorCode::Internal);
        }

        // The socket is bound under the write lock, so a concurrent `unregister` of the same run
        // cannot delete the file of this registration.
        let mut runs = self.runs.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = runs.get(&args.run_id) {
            // A concurrent call registered the run first.
            return entry.reply();
        }
        // An `UnregisterRun` arrived while this registration read the store: it wins.
        if pending.token.is_cancelled() {
            return Err(ControlErrorCode::Refused);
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
            usable_at_registration: bound.usable.iter().map(|c| c.id).collect(),
            bindings: RwLock::new(Arc::new(RunBindings {
                usable: bound.usable,
                blocked: bound.blocked,
                egress,
            })),
            cancel: CancellationToken::new(),
            listener: Mutex::new(Some(listener)),
        });
        let reply = entry.reply();
        runs.insert(args.run_id, entry);
        let count = runs.len();
        drop(runs);
        m::runs_registered(count);
        tracing::info!(run_id = %args.run_id, "run registered");
        reply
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
            entry.cancel.cancel();
            drop(entry.take_listener());
            // Under the lock: a new registration of this run cannot bind its socket meanwhile.
            remove_socket(&entry.socket_path);
            let count = runs.len();
            drop(runs);
            m::runs_registered(count);
        } else {
            drop(runs);
        }
        tracing::info!(run_id = %run_id, "run unregistered");
    }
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
            Ok(Vec::new())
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

    /// A store whose `check_run` signals `started` and then waits for `release`.
    #[derive(Default)]
    struct BlockingStore {
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl EgressStore for BlockingStore {
        async fn check_run(&self, _: &RunQuery) -> Result<Option<RunContext>, StoreError> {
            self.started.notify_one();
            self.release.notified().await;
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
}
