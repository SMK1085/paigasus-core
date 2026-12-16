// SPDX-License-Identifier: Apache-2.0

//! The OAuth refresh service (spec §8.7). It keeps the access token of each OAuth credential in
//! memory and in `credential_token`, and refreshes it at most once at a time per credential in
//! the process (single flight). The database row lock makes it once at a time across sidecars.
//!
//! The order of one refresh:
//! 1. A cached token with 60 s or more left is used. A waiter uses the token of the refresh it
//!    waited for, whatever its life (ruling F16). In the back-off: `Failed`.
//! 2. `BEGIN`, `SET LOCAL idle_in_transaction_session_timeout = '15s'`, then the credential row
//!    `FOR UPDATE`. No row, or not `active`: `Unusable`.
//! 3. The credential seal is opened again; its kind and binding must equal the run's (decision
//!    D6), else `Unusable`. This comes before any reuse: a stored token of a newer generation
//!    may be for another binding (a run with a stale binding must not send it to its old host).
//! 4. The token row, read in a new statement after the lock (`rs/CLAUDE.md`, "Postgres fences").
//!    A row of the credential's generation that is still fresh (and, after a 401, is not the
//!    refused token) is opened and used: outcome `reused`. Else the token endpoint gets only the
//!    opened secret.
//! 5. A rotated refresh token is sealed with the final generation G + 1, and the access token
//!    with the final generation; both rows are written, then the commit: outcome `ok`.
//! 6. `invalid_grant`: `needs_reauthorization` (guarded by `state = 'active'`), `Unusable`.
//!    Another error: `last_error` (a fixed code), a 30 s back-off, `Failed`. When the endpoint
//!    rotated the refresh token but its access token is refused (decision D7), the rotation is
//!    stored and committed first (G + 1, no access-token row), so the new refresh token is kept.
//! 7. A failed commit after a rotation (spec R5): `needs_reauthorization`, `commit_failed`.
//!
//! No log line, error text or metric label holds a token, a secret or a response body.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use paigasus_egress_core::address::intersect_private;
use paigasus_egress_core::seal::{self, SEALED_CREDENTIAL_VERSION, SealedCredential};
use paigasus_egress_core::{AccessTokenAad, Binding, CredentialAad, CredentialKind, CredentialSecret, CredentialState, Injection, KeyRing, TokenStamp};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, Statement, TransactionTrait as _, Value};
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::bindings::BoundCredential;
use crate::config::EgressLimits;
use crate::metrics as m;
use crate::net::{AddressPolicy, Resolver};
use crate::oauth::token_client::{TokenClient, TokenError, TokenFailure, TokenResponse};
use crate::store::{EgressStore as _, PgEgressStore, STORE_CALL_TIMEOUT};

/// A token is used only with at least this much life left (spec §8.7).
pub const REUSE_MARGIN: Duration = Duration::from_secs(60);
/// The back-off after a failed refresh.
pub const BACKOFF: Duration = Duration::from_secs(30);
/// After a 401, a token younger than this is refreshed only on `error="invalid_token"`.
pub const UNAUTHORIZED_MIN_AGE: Duration = Duration::from_secs(60);
/// The least time between two sweeps of the idle credential states.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
/// The first deadline of the stamp of a refused token when its expiry is not known. The stamp is
/// not removed at this deadline while it is unresolved (see [`RefusedToken::resolved`]).
pub const REFUSED_KEEP: Duration = Duration::from_secs(3600);

/// The writer name in `credential.updated_by`.
const UPDATED_BY: &str = "paigasus-egress-proxy";

/// The token call runs between statements while the row lock is held; a `statement_timeout`
/// would not cover it (spec §8.7).
const IDLE_TIMEOUT_SQL: &str = "SET LOCAL idle_in_transaction_session_timeout = '15s'";
/// The longest wait for the row lock. It is longer than the 10 s token call, so a refresh that
/// holds the lock for a full token call does not make a waiter fail. A longer wait is a stuck
/// holder: the waiter ends as the refresh outcome `error`.
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(15);
/// The row lock. No expiry check here: the token row is read in the next statement.
const LOCK_SQL: &str = "SELECT org_id, principal_id, generation, state, sealed FROM credential WHERE id = $1 FOR UPDATE";
const TOKEN_SQL: &str = "SELECT generation, sealed, expires_at, refreshed_at, \
     expires_at > clock_timestamp() + interval '60 seconds' AS fresh, \
     expires_at > clock_timestamp() AS live \
     FROM credential_token WHERE credential_id = $1";
const ROTATE_SQL: &str = "UPDATE credential SET sealed = $2, key_id = $3, generation = $4, updated_at = now(), updated_by = $5 \
     WHERE id = $1 AND generation = $6";
const UPSERT_TOKEN_SQL: &str = "INSERT INTO credential_token (credential_id, generation, sealed, key_id, expires_at, refreshed_at, last_error) \
     VALUES ($1, $2, $3, $4, $5, clock_timestamp(), NULL) \
     ON CONFLICT (credential_id) DO UPDATE SET generation = EXCLUDED.generation, sealed = EXCLUDED.sealed, \
     key_id = EXCLUDED.key_id, expires_at = EXCLUDED.expires_at, refreshed_at = EXCLUDED.refreshed_at, last_error = NULL \
     RETURNING refreshed_at";
/// No token row: nothing is written (spec delta 5). The write applies only to the token row that
/// the failing refresh read (`$3` is its `refreshed_at`): another sidecar may have replaced the
/// token after the rollback, and its row must not get this error.
pub const LAST_ERROR_SQL: &str = "UPDATE credential_token SET last_error = $2 WHERE credential_id = $1 AND refreshed_at = $3";
/// The durable record of an upstream refusal: the refused token row expires now. `expires_at` is
/// in the AAD of the sealed token, so the row also never opens again. It applies only to the
/// token that got the 401 (`$2` is its `refreshed_at`): a replacement keeps its own row.
pub const REFUSED_SQL: &str = "UPDATE credential_token SET expires_at = LEAST(expires_at, clock_timestamp()) \
     WHERE credential_id = $1 AND refreshed_at = $2";

/// Why no token was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    /// The credential cannot be used (403, `credential_unusable`).
    #[error("the credential cannot be used")]
    Unusable,
    /// The refresh failed or is in its back-off (502, `refresh_failed`).
    #[error("the token refresh failed")]
    Failed,
}

/// A token in memory.
struct CachedToken {
    /// The generation of the bound credential that the token was given for. A token is used only
    /// for that generation, whether or not the re-check hook has run.
    generation: i64,
    injection: Arc<Injection>,
    expires_at: DateTime<Utc>,
    stamp: TokenStamp,
    /// When this process got the token (ruling F16).
    fetched: Instant,
}

/// The state of one credential. The lock holder refreshes; the others wait for it.
#[derive(Default)]
struct TokenState {
    cached: Option<CachedToken>,
    backoff_until: Option<Instant>,
    /// The token client of `(id, generation)`; the id is the map key.
    client: Option<(i64, Arc<TokenClient>)>,
}

/// Remember that the upstream refused the token `stamp` (the list of one credential). `known`: its
/// expiry, if the caller holds it. The first deadline of a stamp stays, and a late refusal of an
/// older token does not remove the stamp of a newer one. True when the stamp is new to the list.
fn bar(list: &mut Vec<RefusedToken>, stamp: TokenStamp, known: Option<DateTime<Utc>>) -> bool {
    let now = Utc::now();
    list.retain(|r| r.kept(now));
    if list.iter().any(|r| r.stamp == stamp) {
        return false;
    }
    list.push(RefusedToken {
        stamp,
        until: known.unwrap_or(now + REFUSED_KEEP),
        resolved: known.is_some(),
    });
    true
}

/// A token that got a refusal, and how long its stamp must be remembered.
#[derive(Clone, Copy)]
struct RefusedToken {
    stamp: TokenStamp,
    /// The expiry of the token when it is known; else [`REFUSED_KEEP`] after the refusal.
    until: DateTime<Utc>,
    /// False while the token row can still hold the refused token after `until`: the expiry is
    /// not known, and the mark of the row did not apply. An unresolved stamp stays barred after
    /// `until`. It is resolved when a refresh reads the row (the deadline moves to the expiry of
    /// the row, or the row holds a replacement), or when the mark of the row succeeds.
    resolved: bool,
}

impl RefusedToken {
    /// True while the stamp must stay in the list.
    fn kept(&self, now: DateTime<Utc>) -> bool {
        !self.resolved || self.until > now
    }
}

impl TokenState {
    /// True while the state holds something that a sweep must keep: a back-off (so that a sweep
    /// cannot shorten it) or a cached token that is not expired.
    fn worth_keeping(&self) -> bool {
        self.in_backoff() || self.cached.as_ref().is_some_and(|c| c.expires_at > Utc::now())
    }

    fn in_backoff(&self) -> bool {
        self.backoff_until.is_some_and(|until| Instant::now() < until)
    }

    /// The cached token for `generation` when it has 60 s left, or when it was fetched after
    /// `started` (the waiter waited for that refresh, ruling F16).
    fn usable(&self, generation: i64, started: Instant) -> Option<(Arc<Injection>, TokenStamp)> {
        let cached = self.cached.as_ref().filter(|c| c.generation == generation)?;
        let left = (cached.expires_at - Utc::now()).to_std().unwrap_or_default();
        (left >= REUSE_MARGIN || (cached.fetched > started && !left.is_zero())).then(|| (Arc::clone(&cached.injection), cached.stamp))
    }
}

/// The state of each credential that this process used, by credential id.
struct StateMap {
    by_id: HashMap<Uuid, Arc<tokio::sync::Mutex<TokenState>>>,
    /// The tokens that the upstream refused, by credential id. A stamp stays here when the store
    /// could not mark it, so that no refresh reuses its row. It is kept apart from the state, so
    /// that [`RefreshService::forget`] and the sweep do not remove it. A replacement has another
    /// stamp, and a successful refresh clears the list.
    ///
    /// The map stays small although an unresolved stamp has no deadline. A credential has one
    /// token row, and every refresh that reads it resolves each stamp that it saw: the stamp of
    /// the row gets the expiry of the row, and every other stamp is obsolete. A 401 starts such a
    /// refresh unless a back-off holds. So a credential holds about one unresolved stamp (the
    /// token of its row), and only while the mark of that row fails. A credential that is no
    /// longer used keeps at most that one entry, so the map is bounded by the credentials that the
    /// process used.
    refused: HashMap<Uuid, Vec<RefusedToken>>,
    /// The time of the last sweep.
    swept: Instant,
}

impl StateMap {
    fn new() -> StateMap {
        StateMap {
            by_id: HashMap::new(),
            refused: HashMap::new(),
            swept: Instant::now(),
        }
    }

    /// The state of `id`. At most once per [`SWEEP_INTERVAL`] this first removes the idle states,
    /// so that the map does not keep every credential that the process ever used.
    fn get(&mut self, id: Uuid, now: Instant) -> Arc<tokio::sync::Mutex<TokenState>> {
        if now.saturating_duration_since(self.swept) >= SWEEP_INTERVAL {
            evict_idle(&mut self.by_id);
            let wall = Utc::now();
            self.refused.retain(|_, list| {
                list.retain(|r| r.kept(wall));
                !list.is_empty()
            });
            self.swept = now;
        }
        Arc::clone(self.by_id.entry(id).or_default())
    }
}

impl StateMap {
    /// Bar `stamp` for `id`. True when the stamp is new: only then does the caller mark the row.
    fn bar(&mut self, id: Uuid, stamp: TokenStamp, known: Option<DateTime<Utc>>) -> bool {
        bar(self.refused.entry(id).or_default(), stamp, known)
    }

    /// Keep the stamp `stamp` of `id` at least until `until`, the expiry of its row. The stamp is
    /// then resolved. A stamp that is not barred stays out, and a later deadline is never
    /// shortened.
    fn hold_until(&mut self, id: Uuid, stamp: TokenStamp, until: DateTime<Utc>) {
        if let Some(r) = self.refused.get_mut(&id).and_then(|list| list.iter_mut().find(|r| r.stamp == stamp)) {
            r.until = r.until.max(until);
            r.resolved = true;
        }
    }

    /// Resolve the stamps of `id` for which `done` is true: the mark of the row applied, or the
    /// row holds another token. Each one then stays until its deadline.
    fn resolve(&mut self, id: Uuid, done: impl Fn(TokenStamp) -> bool) {
        if let Some(list) = self.refused.get_mut(&id) {
            for r in list.iter_mut().filter(|r| done(r.stamp)) {
                r.resolved = true;
            }
        }
    }

    /// Drop the state of `id`. The refused stamps stay: the token row still holds the token.
    fn forget(&mut self, id: Uuid) {
        self.by_id.remove(&id);
    }

    /// Drop the stamps in `seen` from the list of `id`: a refresh that read them has replaced the
    /// token row. A stamp that is not in `seen` stays.
    fn unbar(&mut self, id: Uuid, seen: &[TokenStamp]) {
        if let Some(list) = self.refused.get_mut(&id) {
            list.retain(|r| !seen.contains(&r.stamp));
            if list.is_empty() {
                self.refused.remove(&id);
            }
        }
    }

    fn barred(&self, id: Uuid) -> Vec<TokenStamp> {
        self.refused.get(&id).map(|list| list.iter().map(|r| r.stamp).collect()).unwrap_or_default()
    }
}

/// Remove each state that nobody uses and that holds nothing to keep. A state is in use when a
/// caller holds a clone of it (it waits for the lock or refreshes) or holds its lock. The caller
/// holds the map lock, so no new clone can appear meanwhile. A removed state costs at most one
/// read of the token row (outcome `reused`) at its next use.
fn evict_idle(states: &mut HashMap<Uuid, Arc<tokio::sync::Mutex<TokenState>>>) {
    states.retain(|_, state| Arc::strong_count(state) > 1 || state.try_lock().map_or(true, |st| st.worth_keeping()));
}

/// The token row that a refresh transaction read.
#[derive(Clone, Copy)]
struct ObservedRow {
    refreshed_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

/// A token that a refresh gave.
struct Token {
    injection: Arc<Injection>,
    expires_at: DateTime<Utc>,
    stamp: TokenStamp,
}

/// What the transaction found or wrote, before the commit.
enum Plan {
    /// A stored token of the right generation (outcome `reused`).
    Reuse(Token),
    /// A new token was written. `rotated`: a new refresh token too.
    Written { token: Token, rotated: bool, seen: i64 },
    /// Only the rotated refresh token was written: the access token failed `error`.
    RotatedOnly { error: TokenError, seen: i64 },
}

/// Why a refresh did not give a token.
enum Fail {
    Unusable,
    /// The endpoint refused the grant; `seen` is the generation that the lock read.
    InvalidGrant {
        seen: i64,
    },
    Token(TokenError),
    Store,
    /// The writes or the commit failed. `rotated`: the endpoint had rotated the refresh token.
    CommitFailed {
        rotated: bool,
        seen: i64,
    },
}

/// The refresh service of the sidecar. `ProxyDeps` holds it; it holds no registry, so there is
/// no cycle.
pub struct RefreshService {
    db: DatabaseConnection,
    /// The guarded failure-state write (`state = 'active'`, ruling F17).
    store: PgEgressStore,
    ring: Arc<KeyRing>,
    limits: Arc<EgressLimits>,
    resolver: Arc<dyn Resolver>,
    addresses: Arc<dyn AddressPolicy>,
    states: Mutex<StateMap>,
    /// The `lock_timeout` of the refresh transaction ([`LOCK_TIMEOUT`] outside tests).
    lock_timeout: Duration,
}

impl RefreshService {
    pub fn new(db: DatabaseConnection, ring: Arc<KeyRing>, limits: Arc<EgressLimits>, resolver: Arc<dyn Resolver>, addresses: Arc<dyn AddressPolicy>) -> Arc<RefreshService> {
        Self::with_lock_timeout(db, ring, limits, resolver, addresses, LOCK_TIMEOUT)
    }

    /// As [`RefreshService::new`], with another wait for the row lock (tests use a short one).
    pub fn with_lock_timeout(
        db: DatabaseConnection,
        ring: Arc<KeyRing>,
        limits: Arc<EgressLimits>,
        resolver: Arc<dyn Resolver>,
        addresses: Arc<dyn AddressPolicy>,
        lock_timeout: Duration,
    ) -> Arc<RefreshService> {
        Arc::new(RefreshService {
            lock_timeout,
            store: PgEgressStore::new(db.clone()),
            db,
            ring,
            limits,
            resolver,
            addresses,
            states: Mutex::new(StateMap::new()),
        })
    }

    /// True when the upstream refused the token `stamp` of credential `id` (its stamp is barred now).
    fn is_barred(&self, id: Uuid, stamp: TokenStamp) -> bool {
        self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).barred(id).contains(&stamp)
    }

    fn state_of(&self, id: Uuid) -> Arc<tokio::sync::Mutex<TokenState>> {
        self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(id, Instant::now())
    }

    /// The re-check hook: drop the memory of a credential whose generation or state changed. It
    /// does not block on a refresh, does no I/O and is idempotent. The cache keys on the
    /// generation too, so a missed call only keeps memory longer.
    pub fn forget(&self, credential_id: Uuid) {
        self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).forget(credential_id);
    }

    /// The refused stamps of a credential and how long each one stays. For the tests: no
    /// production path reads it.
    #[doc(hidden)]
    pub fn refused_deadlines(&self, credential_id: Uuid) -> Vec<(TokenStamp, DateTime<Utc>)> {
        let states = self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        states.refused.get(&credential_id).map(|list| list.iter().map(|r| (r.stamp, r.until)).collect()).unwrap_or_default()
    }

    /// The refused stamps of a credential that are not resolved yet. For the tests: no production
    /// path reads it.
    #[doc(hidden)]
    pub fn unresolved_refusals(&self, credential_id: Uuid) -> Vec<TokenStamp> {
        let states = self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        states
            .refused
            .get(&credential_id)
            .map(|list| list.iter().filter(|r| !r.resolved).map(|r| r.stamp).collect())
            .unwrap_or_default()
    }

    /// The access token of an OAuth credential of a run, and its stamp (ruling F6). The refresh
    /// runs in a detached task: a caller that drops its future cannot roll back a transaction
    /// after the token endpoint rotated the refresh token.
    pub async fn access_token(self: &Arc<Self>, cred: &Arc<BoundCredential>) -> Result<(Arc<Injection>, TokenStamp), RefreshError> {
        if !is_oauth(&cred.kind) {
            return Err(RefreshError::Unusable);
        }
        let started = Instant::now();
        let mut st = self.state_of(cred.id).lock_owned().await;
        if let Some(hit) = st.usable(cred.generation, started) {
            return Ok(hit);
        }
        if st.in_backoff() {
            return Err(RefreshError::Failed);
        }
        let this = Arc::clone(self);
        let cred = Arc::clone(cred);
        let id = cred.id;
        // The supervisor settles the task, so a caller that drops its future cannot skip the count.
        let supervisor = supervise(id, move |counted| async move { this.refresh(&cred, None, &mut st, &counted).await });
        supervisor.await.unwrap_or(Err(RefreshError::Failed))
    }

    /// After an upstream 401 on a request that used the token `used` (spec §8.7). The request is
    /// not replayed.
    ///
    /// - `error="invalid_token"`: the token counts as refused. It leaves the memory and its token
    ///   row expires, so no sidecar uses it again, also when the refresh fails.
    /// - No `invalid_token`, and the token is older than 60 s: a refresh starts, but the token
    ///   stays in memory and its row stays live. The old token serves until a new token arrives.
    ///   A failed refresh does not remove it.
    ///
    /// The refresh runs in the background, only outside the back-off.
    pub fn on_unauthorized(self: &Arc<Self>, cred: Arc<BoundCredential>, used: TokenStamp, invalid_token: bool) {
        if !refresh_after_401(token_age(used, Utc::now()), invalid_token, false) {
            return;
        }
        let this = Arc::clone(self);
        let id = cred.id;
        // The supervisor settles the task: a panic in the refresh still counts as a failed refresh.
        drop(supervise(id, move |counted| async move {
            let state = this.state_of(cred.id);
            // Another refresh already replaced the token.
            let replaced = |st: &TokenState| st.cached.as_ref().is_some_and(|c| c.generation == cred.generation && c.stamp != used);
            let mut st = state.lock().await;
            if replaced(&st) {
                return Ok(());
            }
            if invalid_token {
                // The refused token leaves the memory before the lock is released, so a failed or
                // skipped refresh cannot give it out again.
                let known = st.cached.as_ref().filter(|c| c.stamp == used).map(|c| c.expires_at);
                if st.cached.as_ref().is_some_and(|c| c.stamp == used) {
                    st.cached = None;
                }
                // The stamp also comes before the release: a failed mark must not let the next
                // refresh read the refused row as a good token.
                let new = this.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).bar(cred.id, used, known);
                if new {
                    // Only the first 401 of a token writes the mark, and without the credential
                    // lock: a slow store must not make a token request wait for it.
                    drop(st);
                    if this.mark_refused(cred.id, used).await {
                        // The row of the token expired (or holds a replacement): resolved.
                        this.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).resolve(cred.id, |stamp| stamp == used);
                    }
                    st = state.lock().await;
                    if replaced(&st) {
                        return Ok(());
                    }
                }
            }
            if st.in_backoff() {
                return Ok(());
            }
            // The outcome is counted and logged inside; nobody waits for it.
            this.refresh(&cred, Some(used), &mut st, &counted).await.map(drop)
        }));
    }

    /// The token client of `cred`, built once per `(id, generation)`.
    fn client(&self, cred: &BoundCredential, st: &mut TokenState) -> Result<Arc<TokenClient>, TokenError> {
        if let Some((generation, client)) = &st.client
            && *generation == cred.generation
        {
            return Ok(Arc::clone(client));
        }
        let client = Arc::new(TokenClient::new(&cred.kind, &cred.binding, Arc::clone(&self.resolver), Arc::clone(&self.addresses))?);
        st.client = Some((cred.generation, Arc::clone(&client)));
        Ok(client)
    }

    /// One refresh under the credential lock `st`. `force`: the stamp of a token that got a 401.
    /// `counted` is set once the outcome is counted (see [`settle`]).
    async fn refresh(&self, cred: &BoundCredential, force: Option<TokenStamp>, st: &mut TokenState, counted: &AtomicBool) -> Result<(Arc<Injection>, TokenStamp), RefreshError> {
        // The `refreshed_at` of the token row that the transaction read, if it read one.
        let mut observed: Option<ObservedRow> = None;
        let barred = self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).barred(cred.id);
        let result = match self.client(cred, st) {
            Ok(client) => self.run_refresh(cred, &client, force, barred.clone(), &mut observed).await,
            Err(e) => Err(Fail::Token(e)),
        };
        // The row of a barred stamp is live until its `expires_at`: the stamp must stay that long,
        // also when its first deadline was a guess (the mark of the row may have failed).
        if let Some(row) = observed {
            let mut states = self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if barred.iter().any(|b| b.refreshed_at == row.refreshed_at) {
                states.hold_until(cred.id, TokenStamp { refreshed_at: row.refreshed_at }, row.expires_at);
            }
            // The row holds another token than each other stamp of the snapshot: no row holds
            // those tokens any more. A stamp that came after the snapshot is not touched.
            states.resolve(cred.id, |stamp| stamp.refreshed_at != row.refreshed_at && barred.contains(&stamp));
        }
        match result {
            Ok((token, _)) if token.expires_at <= Utc::now() => {
                // The token is dead before it serves (`expires_in: 0`, or the write took the whole
                // lifetime). A committed rotation stays: it is in the database already. The cached
                // token stays: a refresh after a 401 of the age rule keeps the old token, and on
                // any other path the cached token is gone or not usable.
                count(counted, "error");
                tracing::warn!(credential_id = %cred.id, "the token endpoint gave a token that is already expired; back-off");
                st.backoff_until = Some(Instant::now() + BACKOFF);
                Err(RefreshError::Failed)
            }
            Ok((token, _)) if self.is_barred(cred.id, token.stamp) => {
                // The upstream refused this token after the snapshot of `barred`: a 401 that took
                // another state of the credential (after `forget`) barred it meanwhile. The token is
                // not cached and not returned (fail closed). Its stamp stays barred.
                count(counted, "error");
                tracing::warn!(credential_id = %cred.id, "the token of the refresh was refused meanwhile; back-off");
                st.backoff_until = Some(Instant::now() + BACKOFF);
                Err(RefreshError::Failed)
            }
            Ok((token, reused)) => {
                count(counted, if reused { "reused" } else { "ok" });
                let hit = (Arc::clone(&token.injection), token.stamp);
                st.cached = Some(CachedToken {
                    generation: cred.generation,
                    injection: token.injection,
                    expires_at: token.expires_at,
                    stamp: token.stamp,
                    fetched: Instant::now(),
                });
                st.backoff_until = None;
                // Only the stamps that this refresh saw: a refusal that came meanwhile stays.
                self.states.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).unbar(cred.id, &barred);
                Ok(hit)
            }
            Err(Fail::Unusable) => {
                st.cached = None;
                Err(RefreshError::Unusable)
            }
            Err(Fail::InvalidGrant { seen }) => {
                st.cached = None;
                count(counted, "invalid_grant");
                tracing::warn!(credential_id = %cred.id, "the token endpoint refused the grant; the credential needs a new grant");
                self.mark_needs_reauthorization(cred.id, seen).await;
                Err(RefreshError::Unusable)
            }
            Err(Fail::Token(e)) => {
                count(counted, "error");
                tracing::warn!(credential_id = %cred.id, code = e.code(), "the token refresh failed; back-off");
                self.write_last_error(cred.id, e, observed.map(|row| row.refreshed_at)).await;
                st.backoff_until = Some(Instant::now() + BACKOFF);
                Err(RefreshError::Failed)
            }
            Err(Fail::Store) => {
                count(counted, "error");
                Err(RefreshError::Failed)
            }
            Err(Fail::CommitFailed { rotated: true, seen }) => {
                // Spec R5: the endpoint may have spent the old refresh token.
                st.cached = None;
                count(counted, "commit_failed");
                tracing::warn!(credential_id = %cred.id, "the rotated refresh token was not stored; the credential needs a new grant");
                self.mark_needs_reauthorization(cred.id, seen).await;
                Err(RefreshError::Failed)
            }
            Err(Fail::CommitFailed { rotated: false, .. }) => {
                count(counted, "error");
                st.backoff_until = Some(Instant::now() + BACKOFF);
                Err(RefreshError::Failed)
            }
        }
    }

    /// The transaction of one refresh; `true` with the token when a stored token was reused.
    async fn run_refresh(&self, cred: &BoundCredential, client: &TokenClient, force: Option<TokenStamp>, barred: Vec<TokenStamp>, observed: &mut Option<ObservedRow>) -> Result<(Token, bool), Fail> {
        let txn = self.db.begin().await.map_err(|e| store_failed("begin", &e))?;
        match self.in_transaction(&txn, cred, client, force, &barred, observed).await {
            Ok(Plan::Reuse(token)) => match txn.commit().await {
                Ok(()) => Ok((token, true)),
                Err(e) => {
                    store_failed("commit", &e);
                    Err(Fail::CommitFailed {
                        rotated: false,
                        seen: cred.generation,
                    })
                }
            },
            Ok(Plan::Written { token, rotated, seen }) => match txn.commit().await {
                Ok(()) => Ok((token, false)),
                Err(e) => {
                    store_failed("commit", &e);
                    Err(Fail::CommitFailed { rotated, seen })
                }
            },
            Ok(Plan::RotatedOnly { error, seen }) => match txn.commit().await {
                // The rotation is stored; the refused access token is an ordinary error.
                Ok(()) => Err(Fail::Token(error)),
                Err(e) => {
                    store_failed("commit", &e);
                    Err(Fail::CommitFailed { rotated: true, seen })
                }
            },
            Err(fail) => {
                if let Err(e) = txn.rollback().await {
                    store_failed("rollback", &e);
                }
                Err(fail)
            }
        }
    }

    async fn in_transaction(
        &self,
        txn: &DatabaseTransaction,
        cred: &BoundCredential,
        client: &TokenClient,
        force: Option<TokenStamp>,
        barred: &[TokenStamp],
        observed: &mut Option<ObservedRow>,
    ) -> Result<Plan, Fail> {
        let id = cred.id;
        txn.execute_raw(Statement::from_string(DatabaseBackend::Postgres, IDLE_TIMEOUT_SQL))
            .await
            .map_err(|e| store_failed("idle_timeout", &e))?;
        // No wait without a limit for the row lock: a stuck holder ends this refresh as `error`.
        let lock_timeout = format!("SET LOCAL lock_timeout = '{}ms'", self.lock_timeout.as_millis().max(1));
        txn.execute_raw(Statement::from_string(DatabaseBackend::Postgres, lock_timeout))
            .await
            .map_err(|e| store_failed("lock_timeout", &e))?;
        let row = query_one(txn, LOCK_SQL, [id.into()], "lock_credential").await?.ok_or(Fail::Unusable)?;
        let read = |e: DbErr| store_failed("lock_credential", &e);
        let state: String = row.try_get("", "state").map_err(read)?;
        if CredentialState::parse(&state) != Some(CredentialState::Active) {
            return Err(Fail::Unusable);
        }
        let generation: i64 = row.try_get("", "generation").map_err(read)?;
        let aad = CredentialAad {
            id,
            org: row.try_get("", "org_id").map_err(read)?,
            principal: row.try_get("", "principal_id").map_err(read)?,
            generation,
        };
        let sealed = Zeroizing::new(row.try_get::<Vec<u8>>("", "sealed").map_err(read)?);

        // The seal again, inside the transaction: only this refresh token and this binding. The
        // binding check comes before any reuse (decision D6).
        let opened = seal::open(&self.ring, &aad.encode(), &sealed)
            .ok()
            .and_then(|plain| SealedCredential::from_plaintext(&plain).ok())
            .ok_or(Fail::Unusable)?;
        if !same_binding(&opened.kind, &opened.binding, cred, &self.limits.allow_private_cidrs) {
            // The run's binding is not the stored one; the re-check reloads it.
            tracing::warn!(credential_id = %id, "the stored credential differs from the run's binding; no token");
            return Err(Fail::Unusable);
        }

        // A new statement after the lock (`rs/CLAUDE.md`, "Postgres fences").
        if let Some(token) = query_one(txn, TOKEN_SQL, [id.into()], "read_token").await? {
            let read = |e: DbErr| store_failed("read_token", &e);
            let token_generation: i64 = token.try_get("", "generation").map_err(read)?;
            let fresh: bool = token.try_get("", "fresh").map_err(read)?;
            let refreshed_at: DateTime<Utc> = token.try_get("", "refreshed_at").map_err(read)?;
            let expires_at: DateTime<Utc> = token.try_get("", "expires_at").map_err(read)?;
            *observed = Some(ObservedRow { refreshed_at, expires_at });
            let refused = force.iter().chain(barred).any(|used| used.refreshed_at == refreshed_at);
            // A refresh after a 401 also takes a replacement that another sidecar stored for the
            // refused token and that is still live, whatever the margin: the row lock only
            // serializes the calls, so without this each sidecar would call the endpoint.
            let live: bool = token.try_get("", "live").map_err(read)?;
            let replaced = force.is_some() && live;
            if token_generation == generation && (fresh || replaced) && !refused {
                let blob = Zeroizing::new(token.try_get::<Vec<u8>>("", "sealed").map_err(read)?);
                if let Some(injection) = self.open_token(id, generation, expires_at, &blob) {
                    return Ok(Plan::Reuse(Token {
                        injection,
                        expires_at,
                        stamp: TokenStamp { refreshed_at },
                    }));
                }
            }
        }

        let response = match client.request(&opened.kind, &opened.secret).await {
            Ok(response) => response,
            Err(TokenFailure { error: TokenError::InvalidGrant, .. }) => return Err(Fail::InvalidGrant { seen: generation }),
            Err(TokenFailure { error, rotated }) => {
                return match rotation_of(&opened.kind, rotated) {
                    None => Err(Fail::Token(error)),
                    Some(refresh_token) => {
                        self.rotate(txn, &aad, opened, refresh_token).await?;
                        Ok(Plan::RotatedOnly { error, seen: generation })
                    }
                };
            }
        };
        self.store_token(txn, &aad, opened, response).await
    }

    /// Seal the rotated refresh token with the opened kind, binding and client secret under
    /// generation G + 1, and move the row from G to G + 1. The final generation, or the R5
    /// failure.
    async fn rotate(&self, txn: &DatabaseTransaction, aad: &CredentialAad, opened: SealedCredential, refresh_token: Zeroizing<Vec<u8>>) -> Result<i64, Fail> {
        let (id, seen) = (aad.id, aad.generation);
        let fail = || Fail::CommitFailed { rotated: true, seen };
        let final_generation = seen + 1;
        let next = SealedCredential {
            v: SEALED_CREDENTIAL_VERSION,
            kind: opened.kind,
            binding: opened.binding,
            secret: CredentialSecret {
                value: refresh_token,
                client_secret: opened.secret.client_secret,
            },
        };
        let aad = CredentialAad { generation: final_generation, ..*aad };
        let blob = seal::seal(&self.ring, &aad.encode(), &next.to_plaintext()).map_err(|_| fail())?;
        let values = [id.into(), blob.bytes.into(), Value::from(blob.key_id), final_generation.into(), Value::from(UPDATED_BY), seen.into()];
        match txn.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, ROTATE_SQL, values)).await {
            Ok(done) if done.rows_affected() == 1 => Ok(final_generation),
            Ok(_) => Err(fail()),
            Err(e) => {
                store_failed("rotate", &e);
                Err(fail())
            }
        }
    }

    /// Write the rows of a new token: the rotated refresh token first (when there is one), then
    /// the access token, both under the final generation.
    async fn store_token(&self, txn: &DatabaseTransaction, aad: &CredentialAad, opened: SealedCredential, response: TokenResponse) -> Result<Plan, Fail> {
        let (id, seen) = (aad.id, aad.generation);
        let rotation = rotation_of(&opened.kind, response.refresh_token);
        let rotated = rotation.is_some();
        let final_generation = match rotation {
            Some(refresh_token) => self.rotate(txn, aad, opened, refresh_token).await?,
            None => seen,
        };
        let injection = match Injection::bearer(&response.access_token) {
            Ok(injection) => Arc::new(injection),
            // The answer was checked (D7). The same rule as a refused answer: keep the rotation.
            Err(_) if rotated => return Ok(Plan::RotatedOnly { error: TokenError::Invalid, seen }),
            Err(_) => return Err(Fail::Token(TokenError::Invalid)),
        };
        let expires_at = token_expiry(Utc::now(), response.lifetime);
        let token_aad = AccessTokenAad {
            credential_id: id,
            generation: final_generation,
            expires_at_unix_micros: expires_at.timestamp_micros(),
        };
        let blob = seal::seal(&self.ring, &token_aad.encode(), &response.access_token).map_err(|_| Fail::CommitFailed { rotated, seen })?;
        let values = [id.into(), final_generation.into(), blob.bytes.into(), Value::from(blob.key_id), expires_at.into()];
        let row = query_one(txn, UPSERT_TOKEN_SQL, values, "store_token")
            .await
            .map_err(|_| Fail::CommitFailed { rotated, seen })?
            .ok_or(Fail::CommitFailed { rotated, seen })?;
        let refreshed_at: DateTime<Utc> = row.try_get("", "refreshed_at").map_err(|e| {
            store_failed("store_token", &e);
            Fail::CommitFailed { rotated, seen }
        })?;
        Ok(Plan::Written {
            token: Token {
                injection,
                expires_at,
                stamp: TokenStamp { refreshed_at },
            },
            rotated,
            seen,
        })
    }

    /// The injection of a stored access token, or `None` when its seal does not open.
    fn open_token(&self, id: Uuid, generation: i64, expires_at: DateTime<Utc>, blob: &[u8]) -> Option<Arc<Injection>> {
        let aad = AccessTokenAad {
            credential_id: id,
            generation,
            expires_at_unix_micros: expires_at.timestamp_micros(),
        };
        let token = seal::open(&self.ring, &aad.encode(), blob).ok()?;
        Injection::bearer(&token).ok().map(Arc::new)
    }

    async fn mark_needs_reauthorization(&self, id: Uuid, seen: i64) {
        // Best effort: the store logs its own failure.
        let _ = self.store.mark_state(id, seen, CredentialState::NeedsReauthorization).await;
    }

    /// Expire the stored token that the upstream refused ([`REFUSED_SQL`]). Best effort, with the
    /// limit of a store call: on a failure the row stays, and only the memory bars the token (its stamp stays in the state of the credential).
    /// True when the write applied: the row no longer gives the token.
    async fn mark_refused(&self, id: Uuid, used: TokenStamp) -> bool {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, REFUSED_SQL, [id.into(), used.refreshed_at.into()]);
        match tokio::time::timeout(STORE_CALL_TIMEOUT, self.db.execute_raw(stmt)).await {
            Ok(Ok(_)) => true,
            Ok(Err(e)) => {
                store_failed("mark_refused", &e);
                false
            }
            Err(_) => {
                tracing::warn!(credential_id = %id, "the refused token could not be marked in time");
                false
            }
        }
    }

    async fn write_last_error(&self, id: Uuid, e: TokenError, observed: Option<DateTime<Utc>>) {
        // No token row was read: there is nothing to mark (spec delta 5).
        let Some(observed) = observed else { return };
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LAST_ERROR_SQL, [id.into(), Value::from(e.code()), observed.into()]);
        if let Err(e) = self.db.execute_raw(stmt).await {
            store_failed("last_error", &e);
        }
    }
}

/// Count the refresh outcome `outcome`, and record in `counted` that the refresh counted one.
fn count(counted: &AtomicBool, outcome: &'static str) {
    counted.store(true, Ordering::Release);
    m::refresh(outcome);
}

/// The result of a detached refresh task. A task that panicked (or was cancelled) gave no result:
/// the caller gets `Failed`. When the task counted no outcome before it ended (`counted`), the
/// end counts as the outcome `error`, so the alert `AgentHostEgressRefreshFailures` sees it. A
/// task that counted an outcome is not counted again: one refresh counts once. The log line does
/// not hold the panic message.
fn settle<T>(joined: Result<Result<T, RefreshError>, tokio::task::JoinError>, credential_id: Uuid, counted: &AtomicBool) -> Result<T, RefreshError> {
    joined.unwrap_or_else(|e| {
        if !counted.load(Ordering::Acquire) {
            m::refresh("error");
        }
        tracing::error!(credential_id = %credential_id, panicked = e.is_panic(), "the token refresh task ended without a result");
        Err(RefreshError::Failed)
    })
}

/// Run `work` in a detached task, and settle that task in a second detached task. The caller
/// awaits the second task. When the caller drops its future, `work` still runs and a panic in it
/// still counts as a failed refresh. `work` gets the flag that [`count`] sets.
fn supervise<T, F, Fut>(credential_id: Uuid, work: F) -> tokio::task::JoinHandle<Result<T, RefreshError>>
where
    T: Send + 'static,
    F: FnOnce(Arc<AtomicBool>) -> Fut,
    Fut: std::future::Future<Output = Result<T, RefreshError>> + Send + 'static,
{
    let counted = Arc::new(AtomicBool::new(false));
    let work = work(Arc::clone(&counted));
    tokio::spawn(async move { settle(tokio::spawn(work).await, credential_id, &counted) })
}

/// The refresh token to store: only an `OAuthRefresh` rotates.
fn rotation_of(kind: &CredentialKind, refresh_token: Option<Zeroizing<Vec<u8>>>) -> Option<Zeroizing<Vec<u8>>> {
    match kind {
        CredentialKind::OAuthRefresh { .. } => refresh_token,
        _ => None,
    }
}

fn is_oauth(kind: &CredentialKind) -> bool {
    matches!(kind, CredentialKind::OAuthRefresh { .. } | CredentialKind::OAuthClientCredentials { .. })
}

async fn query_one<C: ConnectionTrait>(conn: &C, sql: &str, values: impl IntoIterator<Item = Value>, what: &'static str) -> Result<Option<sea_orm::QueryResult>, Fail> {
    conn.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values))
        .await
        .map_err(|e| store_failed(what, &e))
}

/// Log the database text at `warn` (it holds no token: the values are bound parameters).
fn store_failed(what: &'static str, e: &DbErr) -> Fail {
    tracing::warn!(operation = what, error = %e, "the token store failed");
    Fail::Store
}

/// `now + lifetime`, cut to whole microseconds: Postgres keeps microseconds, and the access-token
/// AAD holds `expires_at`, so a stored token must open after the round trip (Review Focus 2).
pub fn token_expiry(now: DateTime<Utc>, lifetime: Duration) -> DateTime<Utc> {
    let expires = now + chrono::Duration::from_std(lifetime).unwrap_or(chrono::Duration::zero());
    DateTime::from_timestamp_micros(expires.timestamp_micros()).unwrap_or(expires)
}

fn token_age(used: TokenStamp, now: DateTime<Utc>) -> Duration {
    (now - used.refreshed_at).to_std().unwrap_or_default()
}

/// The 401 rule of spec §8.7.
pub fn refresh_after_401(age: Duration, invalid_token: bool, in_backoff: bool) -> bool {
    !in_backoff && (invalid_token || age > UNAUTHORIZED_MIN_AGE)
}

/// Decision D6: the opened kind and binding equal the run's. The run's private ranges are the
/// sealed ones intersected with the operator limit, so the opened ranges are intersected first.
fn same_binding(kind: &CredentialKind, binding: &Binding, cred: &BoundCredential, operator_private: &[ipnet::IpNet]) -> bool {
    let effective = Binding {
        allow_private_cidrs: intersect_private(&binding.allow_private_cidrs, operator_private),
        ..binding.clone()
    };
    *kind == cred.kind && effective == cred.binding
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn the_expiry_is_cut_to_whole_microseconds() {
        let now = Utc.timestamp_opt(1_800_000_000, 123_456_789).unwrap();
        let expires = token_expiry(now, Duration::from_secs(30));
        assert_eq!(expires.timestamp(), 1_800_000_030);
        assert_eq!(expires.timestamp_subsec_nanos(), 123_456_000, "no nanoseconds: Postgres keeps microseconds");
    }

    #[test]
    fn the_401_rule() {
        let young = Duration::from_secs(10);
        let old = Duration::from_secs(61);
        assert!(!refresh_after_401(young, false, false), "a young token without invalid_token is kept");
        assert!(refresh_after_401(young, true, false), "invalid_token refreshes a young token");
        assert!(refresh_after_401(old, false, false), "an old token refreshes");
        assert!(!refresh_after_401(Duration::from_secs(60), false, false), "older than 60 s, not 60 s");
        assert!(!refresh_after_401(old, true, true), "never in the back-off");
    }

    fn cred(kind: CredentialKind, binding: Binding) -> BoundCredential {
        BoundCredential {
            id: Uuid::nil(),
            generation: 1,
            kind,
            binding,
            secret: CredentialSecret {
                value: Zeroizing::new(b"rt".to_vec()),
                client_secret: None,
            },
            injection: None,
        }
    }

    fn kind(url: &str) -> CredentialKind {
        CredentialKind::OAuthRefresh {
            token_url: url.into(),
            client_id: "c".into(),
            scopes: Vec::new(),
            client_auth: Default::default(),
        }
    }

    fn binding(private: &[&str]) -> Binding {
        Binding {
            hosts: vec!["api.test:443".parse().unwrap()],
            allow_wildcard: false,
            allow_private_cidrs: private.iter().map(|c| c.parse().unwrap()).collect(),
            upstream_ca_pem: None,
            placeholder_env: None,
        }
    }

    fn scripted_panic() -> Result<(), RefreshError> {
        panic!("a scripted panic in the refresh task")
    }

    #[tokio::test]
    async fn a_panic_after_the_caller_dropped_its_future_still_counts() {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        // The test runtime has one thread, so the tasks below record into this recorder.
        let _guard = metrics::set_default_local_recorder(&recorder);
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let handle = supervise(Uuid::nil(), move |_| async move {
            let _ = wait.await;
            scripted_panic()
        });
        // The caller gives up before the work ends.
        drop(handle);
        go.send(()).unwrap();
        let count = || -> u64 {
            snapshotter
                .snapshot()
                .into_vec()
                .into_iter()
                .filter_map(|(k, _, _, v)| {
                    let key = k.key();
                    let error = key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL && key.labels().any(|l| l.key() == "outcome" && l.value() == "error");
                    match v {
                        DebugValue::Counter(n) if error => Some(n),
                        _ => None,
                    }
                })
                .sum()
        };
        // A snapshot reads and resets a counter, so keep the sum of the reads.
        let mut counted = 0;
        for _ in 0..200 {
            counted += count();
            if counted > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(counted, 1, "the panic counts once, although nobody awaited the task");
    }

    #[tokio::test]
    async fn a_panic_in_the_refresh_task_counts_as_a_failed_refresh() {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};
        let joined = tokio::spawn(async { scripted_panic() }).await;
        assert!(joined.as_ref().is_err_and(tokio::task::JoinError::is_panic));
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let settled = metrics::with_local_recorder(&recorder, || settle(joined, Uuid::nil(), &AtomicBool::new(false)));
        assert_eq!(settled, Err(RefreshError::Failed));
        let errors: Vec<u64> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(k, _, _, v)| {
                let key = k.key();
                let error = key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL && key.labels().any(|l| l.key() == "outcome" && l.value() == "error");
                match v {
                    DebugValue::Counter(n) if error => Some(n),
                    _ => None,
                }
            })
            .collect();
        assert_eq!(errors, vec![1], "the panic counts once as the outcome error");
        // A task with a result passes it through and counts nothing more.
        let ok = metrics::with_local_recorder(&recorder, || settle(Ok(Ok(7)), Uuid::nil(), &AtomicBool::new(false)));
        assert_eq!(ok, Ok(7));
    }

    #[tokio::test]
    async fn a_panic_after_a_counted_outcome_does_not_count_again() {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        // The test runtime has one thread, so the tasks below record into this recorder.
        let _guard = metrics::set_default_local_recorder(&recorder);
        // The refresh counts `ok`, then panics before it returns.
        let handle = supervise(Uuid::nil(), move |counted| async move {
            count(&counted, "ok");
            scripted_panic()
        });
        assert_eq!(handle.await.unwrap(), Err(RefreshError::Failed), "the caller gets Failed");
        let mut outcomes: Vec<(String, u64)> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(k, _, _, v)| {
                let key = k.key();
                let outcome = key.labels().find(|l| l.key() == "outcome")?.value().to_owned();
                match v {
                    DebugValue::Counter(n) if key.name() == paigasus_observability::names::AGENT_HOST_EGRESS_REFRESHES_TOTAL && n > 0 => Some((outcome, n)),
                    _ => None,
                }
            })
            .collect();
        outcomes.sort();
        assert_eq!(outcomes, vec![("ok".to_owned(), 1)], "one refresh counts once");
    }

    fn cached(expires_in: i64) -> Option<CachedToken> {
        Some(CachedToken {
            generation: 1,
            injection: Arc::new(Injection::bearer(b"0123456789abcdef").unwrap()),
            expires_at: Utc::now() + chrono::Duration::seconds(expires_in),
            stamp: TokenStamp { refreshed_at: Utc::now() },
            fetched: Instant::now(),
        })
    }

    #[tokio::test]
    async fn a_sweep_removes_only_the_idle_states() {
        let id = |n: u128| Uuid::from_u128(n);
        let state = |st: TokenState| Arc::new(tokio::sync::Mutex::new(st));
        let mut map = StateMap::new();
        map.by_id.insert(id(1), state(TokenState::default()));
        map.by_id.insert(
            id(2),
            state(TokenState {
                cached: cached(-5),
                ..TokenState::default()
            }),
        );
        map.by_id.insert(
            id(3),
            state(TokenState {
                cached: cached(600),
                ..TokenState::default()
            }),
        );
        map.by_id.insert(
            id(4),
            state(TokenState {
                backoff_until: Some(Instant::now() + BACKOFF),
                ..TokenState::default()
            }),
        );
        let waiter = state(TokenState::default());
        map.by_id.insert(id(5), Arc::clone(&waiter));
        let locked = state(TokenState::default());
        map.by_id.insert(id(6), Arc::clone(&locked));
        let _held = Arc::clone(&locked).lock_owned().await;
        drop(locked);

        // Inside the interval: no sweep.
        let start = map.swept;
        map.get(id(7), start + SWEEP_INTERVAL - Duration::from_millis(1));
        assert_eq!(map.by_id.len(), 7, "no sweep inside the interval");
        map.get(id(7), start + SWEEP_INTERVAL);
        let mut kept: Vec<u128> = map.by_id.keys().map(|k| k.as_u128()).collect();
        kept.sort_unstable();
        // 1 (empty) and 2 (expired token) go. 7 is idle too, but `get` returns it to a caller.
        assert_eq!(kept, vec![3, 4, 5, 6, 7], "a live token, a back-off, a waiter and a lock holder stay");
        drop(waiter);
    }

    #[test]
    fn a_refused_stamp_survives_forget_and_the_sweep_until_its_deadline() {
        let svc_map = |map: &mut StateMap| {
            let id = Uuid::from_u128(1);
            let stamp = TokenStamp { refreshed_at: Utc::now() };
            map.bar(id, stamp, Some(Utc::now() + chrono::Duration::seconds(600)));
            map.bar(Uuid::from_u128(2), stamp, Some(Utc::now() - chrono::Duration::seconds(1)));
            (id, stamp)
        };
        let mut map = StateMap::new();
        let (id, stamp) = svc_map(&mut map);
        // What `forget` does to the state of the credential.
        map.forget(id);
        assert_eq!(map.barred(id), vec![stamp], "forget leaves the stamp");
        // A sweep removes the expired list and keeps the live one.
        let start = map.swept;
        map.get(Uuid::from_u128(9), start + SWEEP_INTERVAL);
        assert_eq!(map.barred(id), vec![stamp], "the sweep leaves the live stamp");
        assert!(map.barred(Uuid::from_u128(2)).is_empty(), "the sweep removes the expired stamp");
        assert!(!map.refused.contains_key(&Uuid::from_u128(2)));
    }

    #[test]
    fn an_unresolved_stamp_stays_after_its_first_deadline_until_it_is_resolved() {
        let id = Uuid::from_u128(1);
        let at = |s: i64| TokenStamp {
            refreshed_at: Utc::now() + chrono::Duration::seconds(s),
        };
        let (a, b, c, d) = (at(0), at(10), at(20), at(30));
        let mut map = StateMap::new();
        // No known expiry, and (by the caller) no applied mark: unresolved.
        map.bar(id, a, None);
        map.bar(id, b, None);
        map.bar(id, c, None);
        // `REFUSED_KEEP` passes and nothing reads the row.
        for r in map.refused.get_mut(&id).unwrap() {
            r.until = Utc::now() - chrono::Duration::seconds(1);
        }
        let start = map.swept;
        map.get(Uuid::from_u128(9), start + SWEEP_INTERVAL);
        // Another refusal of the credential prunes its list too.
        map.bar(id, d, Some(Utc::now() + chrono::Duration::hours(1)));
        assert_eq!(map.barred(id).len(), 4, "an unresolved stamp is not removed at its first deadline");
        // The mark of `a` applied; a refresh read the row of `b` (it expired a second ago); a
        // refresh found a replacement in the row instead of `c`.
        map.resolve(id, |stamp| stamp == a);
        map.hold_until(id, b, Utc::now() - chrono::Duration::seconds(1));
        map.resolve(id, |stamp| stamp == c);
        let start = map.swept;
        map.get(Uuid::from_u128(9), start + SWEEP_INTERVAL);
        assert_eq!(map.barred(id), vec![d], "a resolved stamp goes at its deadline");
    }

    #[test]
    fn a_refresh_clears_only_the_refusals_that_it_saw() {
        let at = |s: i64| TokenStamp {
            refreshed_at: Utc::now() + chrono::Duration::seconds(s),
        };
        let (a, b) = (at(0), at(10));
        let id = Uuid::from_u128(1);
        let until = Some(Utc::now() + chrono::Duration::seconds(600));
        let mut map = StateMap::new();
        map.bar(id, a, until);
        // A refresh starts and sees only `a`. Then a refusal of `b` arrives.
        let seen = map.barred(id);
        map.bar(id, b, until);
        map.unbar(id, &seen);
        assert_eq!(map.barred(id), vec![b], "the refusal that came meanwhile stays");
        map.unbar(id, &[b]);
        assert!(map.barred(id).is_empty());
        assert!(!map.refused.contains_key(&id), "an empty list leaves no entry");
    }

    #[test]
    fn a_barred_row_moves_the_deadline_only_later() {
        let id = Uuid::from_u128(1);
        let stamp = TokenStamp { refreshed_at: Utc::now() };
        let first = Utc::now() + chrono::Duration::hours(1);
        let mut map = StateMap::new();
        map.bar(id, stamp, Some(first));
        map.hold_until(id, stamp, first - chrono::Duration::minutes(5));
        assert_eq!(map.refused[&id][0].until, first, "an earlier expiry does not shorten the deadline");
        let later = first + chrono::Duration::hours(1);
        map.hold_until(id, stamp, later);
        assert_eq!(map.refused[&id][0].until, later, "the expiry of the row moves the deadline");
        // A stamp that is not barred stays out.
        map.hold_until(id, TokenStamp { refreshed_at: later }, later);
        assert_eq!(map.barred(id), vec![stamp]);
    }

    #[test]
    fn a_refusal_keeps_the_first_deadline_and_the_newer_stamp() {
        let at = |s: i64| TokenStamp {
            refreshed_at: Utc::now() + chrono::Duration::seconds(s),
        };
        let (a, b) = (at(0), at(10));
        let far = Utc::now() + chrono::Duration::hours(24);
        let mut list = Vec::new();
        bar(&mut list, b, Some(far));
        // The same stamp again, with no known expiry: the first deadline stays.
        bar(&mut list, b, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].until, far);
        // A late refusal of an older token: the stamp of the newer token stays.
        bar(&mut list, a, None);
        assert!(list.iter().any(|r| r.stamp == b && r.until == far));
        assert!(list.iter().any(|r| r.stamp == a));
    }

    #[test]
    fn a_binding_that_differs_from_the_run_is_refused() {
        let operator: Vec<ipnet::IpNet> = vec!["10.0.0.0/8".parse().unwrap()];
        // The run holds the intersected ranges: the sealed 192.168.0.0/16 is not in it.
        let run = cred(kind("https://idp.test/t"), binding(&["10.1.0.0/16"]));
        assert!(same_binding(&kind("https://idp.test/t"), &binding(&["10.1.0.0/16", "192.168.0.0/16"]), &run, &operator));
        assert!(!same_binding(&kind("https://other.test/t"), &binding(&["10.1.0.0/16"]), &run, &operator), "kind");
        assert!(!same_binding(&kind("https://idp.test/t"), &binding(&["10.2.0.0/16"]), &run, &operator), "private ranges");
        let mut hosts = binding(&["10.1.0.0/16"]);
        hosts.hosts = vec!["other.test:443".parse().unwrap()];
        assert!(!same_binding(&kind("https://idp.test/t"), &hosts, &run, &operator), "hosts");
        let mut ca = binding(&["10.1.0.0/16"]);
        ca.upstream_ca_pem = Some("pem".into());
        assert!(!same_binding(&kind("https://idp.test/t"), &ca, &run, &operator), "extra CA");
    }

    #[test]
    fn a_waiter_uses_the_token_it_waited_for() {
        let started = Instant::now();
        let injection = Arc::new(Injection::bearer(b"0123456789abcdef").unwrap());
        let stamp = TokenStamp { refreshed_at: Utc::now() };
        let state = |expires_in: i64, fetched: Instant| TokenState {
            cached: Some(CachedToken {
                generation: 1,
                injection: Arc::clone(&injection),
                expires_at: Utc::now() + chrono::Duration::seconds(expires_in),
                stamp,
                fetched,
            }),
            ..TokenState::default()
        };
        let later = started + Duration::from_millis(1);
        assert!(state(30, later).usable(1, started).is_some(), "fetched after the waiter started (F16)");
        assert!(state(30, started).usable(1, later).is_none(), "an old short-lived token is refreshed");
        assert!(state(120, started).usable(1, later).is_some(), "60 s or more left");
        assert!(state(0, later).usable(1, started).is_none(), "a waiter never gets an expired token");
        assert!(state(-5, later).usable(1, started).is_none(), "a waiter never gets an expired token");
        assert!(state(120, later).usable(2, started).is_none(), "another generation never matches");
    }
}
