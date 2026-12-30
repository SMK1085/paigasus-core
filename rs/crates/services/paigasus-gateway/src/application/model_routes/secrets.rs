// SPDX-License-Identifier: Apache-2.0

//! The secret resolver (SMA-986 spec section 5.5): the clear vendor key of a route.
//!
//! - [`SealedResolver`] opens the sealed blob that IAM sends with the routes, with the gateway's
//!   [`KeyRing`]. It opens lazily, at call time, never when the routes load.
//! - An opened key is kept in memory for its caller scope, keyed by `(credential id, generation)`,
//!   so a scope opens a blob once, not once for each call. A credential that two scopes use is
//!   opened once for each. The entry also holds the AAD that opened it: a route whose AAD differs
//!   (a changed base URL, owner scope, provider) never gets the cached key. It opens again, and the
//!   open fails.
//! - The route cache tells the resolver about each load ([`ModelRouteObserver::loaded`]: drop the
//!   keys of the scope whose credential id and generation are gone) and each eviction or flush
//!   ([`ModelRouteObserver::evicted`]: drop every key of the scope), ruling F7. A load or an
//!   eviction of one scope never touches another.
//! - Only a load ([`SecretResolver::retain`]) creates the entry of a scope. A scope with no entry
//!   gets its key, but the key is not kept. So a key stays in memory only for a scope that the route
//!   cache holds, and whose removal it reports.
//! - The vendor key test opens a key with [`CredentialOpener::open_once`], which does not read or
//!   write the kept keys.
//! - A failure counts `gateway_model_credential_open_failures_total{reason}` and logs the org, the
//!   credential id and the reason class. Never the blob, never the key (A1).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use paigasus_iam_core::model_registry::{OwnerScope, RecordState, RouteCredential};
use paigasus_model_seal::{CredentialAad, KeyRing, OpenError, ScopeRef};
use paigasus_observability::names;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{ModelRouteObserver, ResolvedRoute};
use crate::application::credential_test::CredentialOpener;
use crate::domain::model_routes::{ScopeKey, ScopeRoutes, SealedSecret};

/// A clear vendor key. Clones share one zeroized buffer (ruling F10), so a call does not copy the
/// key. `Debug` shows `<key>`. There is no `Display`.
#[derive(Clone)]
pub struct UpstreamKey(Arc<Zeroizing<String>>);

impl UpstreamKey {
    #[must_use]
    pub fn new(secret: Zeroizing<String>) -> Self {
        Self(Arc::new(secret))
    }

    /// The key, for the request header only.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for UpstreamKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<key>")
    }
}

/// Why a route has no key. The text names the reason class only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// IAM sent no blob for the credential (it is disabled, or the answer has no blob for it).
    #[error("the model credential has no sealed secret")]
    Missing,
    /// The blob did not open.
    #[error("the model credential could not be opened: {}", .0.as_reason())]
    Open(OpenError),
}

impl ResolveError {
    /// The reason class for a log line: `missing` or the open failure reason.
    #[must_use]
    pub fn as_reason(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Open(e) => e.as_reason(),
        }
    }
}

/// Gives the clear vendor key of a route.
#[async_trait]
pub trait SecretResolver: Send + Sync {
    /// The key of `route` in the scope `key`. `sealed` is the blob that IAM sent for the route's
    /// credential. The key is kept only when a load of the scope made an entry for it.
    async fn resolve(&self, key: ScopeKey, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError>;
    /// The scope `key` was loaded with `routes`: make its entry when it has none, and drop its keys
    /// whose `(credential id, generation)` is not an active credential of `routes`.
    fn retain(&self, key: ScopeKey, routes: &ScopeRoutes);
}

/// Every open failure reason, to prime the counter.
const OPEN_FAILURES: [OpenError; 4] = [OpenError::UnknownKeyId, OpenError::AadMismatch, OpenError::Format, OpenError::Internal];

/// Sets `gateway_model_credential_open_failures_total` to 0 for each reason.
pub fn prime_open_failure_metrics() {
    for e in OPEN_FAILURES {
        metrics::counter!(names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL, "reason" => e.as_reason()).increment(0);
    }
}

type OpenFn = dyn Fn(&KeyRing, &CredentialAad<'_>, &[u8]) -> Result<Zeroizing<String>, OpenError> + Send + Sync;

/// An opened key and the AAD bytes it opened with.
struct Opened {
    aad: Vec<u8>,
    key: UpstreamKey,
}

/// The opened keys of one scope, by credential id and generation. Only `retain` makes an entry, and
/// `forget` removes it, so entries exist only for scopes that the route cache holds.
struct ScopeKeys {
    /// The cleanup epoch of the scope. `retain` advances it, and it makes each new entry with a new
    /// one, all from [`SealedResolver::next_epoch`], so a value never repeats. A key is cached only
    /// when the entry existed before its open and has the same epoch after it. So a key that a
    /// cleanup dropped during the open does not come back into the cache.
    epoch: u64,
    opened: HashMap<(Uuid, i64), Opened>,
}

/// Opens the sealed blobs of the routes with the gateway's key ring.
pub struct SealedResolver {
    ring: Arc<KeyRing>,
    open: Box<OpenFn>,
    opened: Mutex<HashMap<ScopeKey, ScopeKeys>>,
    next_epoch: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The AAD of a credential, built from the same fields as IAM builds it at seal time (spec 5.3).
fn aad_of(org: Uuid, c: &RouteCredential) -> CredentialAad<'_> {
    CredentialAad {
        org,
        scope: match c.owner {
            OwnerScope::Org => ScopeRef::Org,
            OwnerScope::Team(t) => ScopeRef::Team(t),
            OwnerScope::Project(p) => ScopeRef::Project(p),
        },
        credential_id: c.id,
        generation: c.generation,
        provider: c.provider.as_str(),
        base_url: c.base_url.as_deref(),
    }
}

impl SealedResolver {
    #[must_use]
    pub fn new(ring: Arc<KeyRing>) -> Self {
        Self::with_open(ring, Box::new(paigasus_model_seal::open))
    }

    fn with_open(ring: Arc<KeyRing>, open: Box<OpenFn>) -> Self {
        Self {
            ring,
            open,
            opened: Mutex::default(),
            next_epoch: AtomicU64::new(0),
        }
    }

    /// Drop every key of the scope `key`.
    fn forget(&self, key: ScopeKey) {
        lock(&self.opened).remove(&key);
    }

    fn new_epoch(&self) -> u64 {
        self.next_epoch.fetch_add(1, Ordering::SeqCst)
    }

    /// Open `sealed` with `aad`. A failure is counted and logged. The cache is not used.
    fn open_blob(&self, org: Uuid, credential_id: Uuid, aad: &CredentialAad<'_>, sealed: &SealedSecret) -> Result<UpstreamKey, ResolveError> {
        match (self.open)(&self.ring, aad, sealed.as_bytes()) {
            Ok(secret) => Ok(UpstreamKey::new(secret)),
            Err(e) => {
                metrics::counter!(names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL, "reason" => e.as_reason()).increment(1);
                Err(Self::fail(org, credential_id, ResolveError::Open(e)))
            }
        }
    }

    /// Log the failure (no blob, no key) and return it.
    fn fail(org: Uuid, credential_id: Uuid, e: ResolveError) -> ResolveError {
        tracing::warn!(%org, %credential_id, reason = e.as_reason(), "the model credential could not be resolved");
        e
    }
}

impl fmt::Debug for SealedResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedResolver")
            .field("ring", &self.ring)
            .field("opened", &lock(&self.opened).values().map(|s| s.opened.len()).sum::<usize>())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl SecretResolver for SealedResolver {
    async fn resolve(&self, key: ScopeKey, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError> {
        let cred = &route.credential;
        // IAM sends no blob for a disabled credential. A blob that comes anyway is not opened.
        if cred.state != RecordState::Active {
            return Err(Self::fail(key.org, cred.id, ResolveError::Missing));
        }
        let aad = aad_of(key.org, cred);
        let aad_bytes = aad.encode();
        let slot = (cred.id, cred.generation);
        // One lock guard gives the cached key and the epoch. A scope with no entry gets no entry
        // here: no eviction would ever remove it.
        let epoch = {
            let opened = lock(&self.opened);
            let scope = opened.get(&key);
            if let Some(found) = scope.and_then(|s| s.opened.get(&slot))
                && found.aad == aad_bytes
            {
                return Ok(found.key.clone());
            }
            scope.map(|s| s.epoch)
        };
        let Some(sealed) = sealed else {
            return Err(Self::fail(key.org, cred.id, ResolveError::Missing));
        };
        // The open runs with no lock held. Two first calls may both open; both get the same key.
        let upstream = self.open_blob(key.org, cred.id, &aad, sealed)?;
        // The scope had no entry, or a cleanup of it ran during the open: the key serves this call
        // but stays out of the cache.
        if let Some(epoch) = epoch
            && let Some(scope) = lock(&self.opened).get_mut(&key)
            && scope.epoch == epoch
        {
            scope.opened.insert(
                slot,
                Opened {
                    aad: aad_bytes,
                    key: upstream.clone(),
                },
            );
        }
        Ok(upstream)
    }

    fn retain(&self, key: ScopeKey, routes: &ScopeRoutes) {
        let live: HashSet<(Uuid, i64)> = routes
            .models
            .values()
            .map(|r| &r.credential)
            .filter(|c| c.state == RecordState::Active)
            .map(|c| (c.id, c.generation))
            .collect();
        let mut opened = lock(&self.opened);
        let epoch = self.new_epoch();
        let scope = opened.entry(key).or_insert_with(|| ScopeKeys { epoch, opened: HashMap::new() });
        scope.epoch = epoch;
        scope.opened.retain(|slot, _| live.contains(slot));
    }
}

impl CredentialOpener for SealedResolver {
    fn open_once(&self, org: Uuid, credential: &RouteCredential, sealed: &SealedSecret) -> Result<UpstreamKey, ResolveError> {
        // As in `resolve`: a blob of a credential that is not active is not opened.
        if credential.state != RecordState::Active {
            return Err(Self::fail(org, credential.id, ResolveError::Missing));
        }
        self.open_blob(org, credential.id, &aad_of(org, credential), sealed)
    }
}

impl ModelRouteObserver for SealedResolver {
    /// Drop the keys that the new routes no longer hold. Nothing is opened here.
    fn loaded(&self, key: ScopeKey, routes: &ScopeRoutes) {
        SecretResolver::retain(self, key, routes);
    }

    fn evicted(&self, key: ScopeKey) {
        self.forget(key);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::Engine as _;
    use chrono::Utc;
    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteModel};
    use paigasus_model_seal::{RecipientPublicKey, seal};

    use super::*;
    use crate::application::model_routes::{ModelRouteCache, ModelRouteSettings};
    use crate::application::tool_policy::Invalidate;
    use crate::domain::limits::SystemClock;
    use crate::domain::model_routes::{ModelRouteSource, SourceError};
    use crate::test_support::counter;

    // Two X25519 key pairs from RFC 7748 section 6.1 (Alice and Bob).
    const SK1: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const PK2: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
    const ORG: Uuid = Uuid::from_u128(0x0190a100_0000_7000_8000_0000000000a1);
    const TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
    const CRED: Uuid = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e1);
    const OTHER_CRED: Uuid = Uuid::from_u128(0x0190a1d0_0000_7000_8000_0000000000e2);

    const OTHER_ORG: Uuid = Uuid::from_u128(0xbeef);
    /// The scope of most tests, another scope of the same org, and a scope of another org.
    const SCOPE: ScopeKey = ScopeKey {
        org: ORG,
        caller: CallerScope::Team(TEAM),
    };
    const SIBLING: ScopeKey = ScopeKey { org: ORG, caller: CallerScope::Org };
    const FOREIGN: ScopeKey = ScopeKey {
        org: OTHER_ORG,
        caller: CallerScope::Org,
    };

    fn key(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn ring() -> Arc<KeyRing> {
        Arc::new(KeyRing::new(vec![Zeroizing::new(key(SK1))]).unwrap())
    }

    fn credential(id: Uuid, generation: i64) -> RouteCredential {
        RouteCredential {
            id,
            owner: OwnerScope::Team(TEAM),
            provider: ModelProvider::OpenAiCompatible,
            base_url: Some("https://llm.example.com".into()),
            state: RecordState::Active,
            generation,
        }
    }

    fn route(credential: RouteCredential) -> ResolvedRoute {
        ResolvedRoute {
            model: RouteModel {
                id: Uuid::from_u128(7),
                owner: credential.owner,
                name: "fast".into(),
                vendor_model: "vendor-fast".into(),
                credential_id: credential.id,
                state: RecordState::Active,
                max_output_tokens: 1000,
                context_window_tokens: 8000,
                prices: Prices::default(),
                api_support: None,
                created_at: Utc::now(),
            },
            credential: Arc::new(credential),
        }
    }

    /// Seals `secret` for `cred` to `pk`, with the AAD that IAM builds from the row.
    fn sealed_for(org: Uuid, cred: &RouteCredential, pk: &str, secret: &str) -> SealedSecret {
        let aad = CredentialAad {
            org,
            scope: match cred.owner {
                OwnerScope::Org => ScopeRef::Org,
                OwnerScope::Team(t) => ScopeRef::Team(t),
                OwnerScope::Project(p) => ScopeRef::Project(p),
            },
            credential_id: cred.id,
            generation: cred.generation,
            provider: cred.provider.as_str(),
            base_url: cred.base_url.as_deref(),
        };
        SealedSecret::new(seal(&RecipientPublicKey::from_bytes(key(pk)), &aad, secret).unwrap())
    }

    /// The routes of a scope: one model on each credential.
    fn routes_with(credentials: Vec<RouteCredential>) -> ScopeRoutes {
        let models = credentials
            .into_iter()
            .map(|c| {
                let mut r = route(c);
                r.model.name = format!("m-{}", r.credential.id);
                (r.model.name.clone(), r)
            })
            .collect();
        ScopeRoutes {
            models,
            sealed: HashMap::new(),
            names: Default::default(),
        }
    }

    /// A resolver whose open counts its calls.
    fn counting() -> (SealedResolver, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let resolver = SealedResolver::with_open(
            ring(),
            Box::new(move |ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]| {
                seen.fetch_add(1, Ordering::SeqCst);
                paigasus_model_seal::open(ring, aad, blob)
            }),
        );
        (resolver, calls)
    }

    fn opened_count(r: &SealedResolver) -> usize {
        lock(&r.opened).values().map(|s| s.opened.len()).sum()
    }

    /// The first load of `scope`: its entry exists, and it holds no key yet.
    fn load(r: &SealedResolver, scope: ScopeKey) {
        ModelRouteObserver::loaded(r, scope, &ScopeRoutes::default());
    }

    fn holds(r: &SealedResolver, scope: ScopeKey, id: Uuid, generation: i64) -> bool {
        lock(&r.opened).get(&scope).is_some_and(|s| s.opened.contains_key(&(id, generation)))
    }

    #[tokio::test]
    async fn a_resolve_with_no_entry_returns_the_key_and_caches_nothing() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        for _ in 0..2 {
            let key = resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.expect("opens");
            assert_eq!(key.expose(), SECRET);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2, "each call opens");
        assert!(lock(&resolver.opened).is_empty(), "resolve creates no entry");
    }

    /// The routes of one model, from a source whose call waits for `release`.
    struct GatedSource {
        routes: ScopeRoutes,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl ModelRouteSource for GatedSource {
        async fn routes(&self, _key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(self.routes.clone())
        }
    }

    /// The route cache holds no entry for a first load that a flush overtook, but its waiter gets the
    /// routes. No later flush or idle removal can drop a key of that scope, so the resolver must not
    /// keep one.
    #[tokio::test]
    async fn a_first_load_that_a_flush_overtook_leaves_no_key() {
        let cred = credential(CRED, 1);
        let mut routes = routes_with(vec![cred.clone()]);
        routes.sealed.insert(CRED, sealed_for(ORG, &cred, PK1, SECRET));
        let source = Arc::new(GatedSource {
            routes,
            started: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        let (resolver, _) = counting();
        let resolver = Arc::new(resolver);
        let cache = ModelRouteCache::new(source.clone(), ModelRouteSettings::default(), Arc::new(SystemClock), resolver.clone());
        let waiter = tokio::spawn({
            let cache = Arc::clone(&cache);
            async move { cache.scope(SCOPE).await }
        });
        source.started.notified().await;
        cache.invalidate_all();
        source.release.notify_one();
        let routes = waiter.await.expect("join").expect("the waiter gets the routes");

        let route = routes.models.values().next().expect("a model");
        let key = resolver.resolve(SCOPE, route, routes.sealed.get(&CRED)).await.expect("opens");
        assert_eq!(key.expose(), SECRET);
        assert!(lock(&resolver.opened).is_empty(), "no key stays for a scope that the cache does not hold");
    }

    #[tokio::test]
    async fn a_flushed_scope_caches_again_only_after_its_next_load() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let r = route(cred.clone());
        load(&resolver, SCOPE);
        resolver.resolve(SCOPE, &r, Some(&sealed)).await.expect("opens");
        assert!(holds(&resolver, SCOPE, CRED, 1));

        ModelRouteObserver::evicted(&resolver, SCOPE);
        for _ in 0..2 {
            let key = resolver.resolve(SCOPE, &r, Some(&sealed)).await.expect("opens");
            assert_eq!(key.expose(), SECRET);
        }
        assert!(lock(&resolver.opened).is_empty(), "nothing is cached before the next load");
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        ModelRouteObserver::loaded(&resolver, SCOPE, &routes_with(vec![cred]));
        for _ in 0..2 {
            resolver.resolve(SCOPE, &r, Some(&sealed)).await.expect("opens");
        }
        assert!(holds(&resolver, SCOPE, CRED, 1));
        assert_eq!(calls.load(Ordering::SeqCst), 4, "one open after the load");
    }

    #[tokio::test]
    async fn a_blob_is_opened_once_for_many_calls() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let r = route(cred);
        load(&resolver, SCOPE);
        for _ in 0..5 {
            let key = resolver.resolve(SCOPE, &r, Some(&sealed)).await.expect("opens");
            assert_eq!(key.expose(), SECRET);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one open for five calls");
    }

    #[tokio::test]
    async fn a_new_generation_opens_again_and_retain_drops_the_old_entry() {
        let (resolver, calls) = counting();
        load(&resolver, SCOPE);
        let old = credential(CRED, 1);
        let old_sealed = sealed_for(ORG, &old, PK1, "sk-old-key-000000");
        assert_eq!(resolver.resolve(SCOPE, &route(old.clone()), Some(&old_sealed)).await.unwrap().expose(), "sk-old-key-000000");

        // The secret is replaced: IAM raises the generation and seals the new key.
        let new = credential(CRED, 2);
        let new_sealed = sealed_for(ORG, &new, PK1, "sk-new-key-111111");
        let got = resolver.resolve(SCOPE, &route(new.clone()), Some(&new_sealed)).await.unwrap();
        assert_eq!(got.expose(), "sk-new-key-111111", "never the key of the old generation");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the new generation is opened again");

        // The old entry lingers until the next load, but it is never returned for the new generation.
        let again = resolver.resolve(SCOPE, &route(new.clone()), Some(&new_sealed)).await.unwrap();
        assert_eq!(again.expose(), "sk-new-key-111111");
        assert_eq!(opened_count(&resolver), 2);
        resolver.retain(SCOPE, &routes_with(vec![new]));
        assert_eq!(opened_count(&resolver), 1, "retain drops the old generation");
        assert!(holds(&resolver, SCOPE, CRED, 2));
    }

    #[tokio::test]
    async fn a_removed_route_is_dropped_by_retain() {
        let (resolver, _) = counting();
        load(&resolver, SCOPE);
        load(&resolver, FOREIGN);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.unwrap();
        // The entry of another scope is not touched by a retain of SCOPE.
        let foreign = sealed_for(OTHER_ORG, &cred, PK1, SECRET);
        resolver.resolve(FOREIGN, &route(cred.clone()), Some(&foreign)).await.unwrap();
        assert_eq!(opened_count(&resolver), 2);

        resolver.retain(SCOPE, &routes_with(vec![credential(OTHER_CRED, 1)]));
        assert_eq!(opened_count(&resolver), 1);
        assert!(holds(&resolver, FOREIGN, CRED, 1));
    }

    #[tokio::test]
    async fn a_load_with_no_models_drops_the_keys_of_its_scope() {
        let (resolver, _) = counting();
        load(&resolver, SCOPE);
        load(&resolver, SIBLING);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.unwrap();
        resolver.resolve(SIBLING, &route(cred), Some(&sealed)).await.unwrap();
        assert!(holds(&resolver, SCOPE, CRED, 1));
        ModelRouteObserver::loaded(&resolver, SCOPE, &ScopeRoutes::default());
        assert!(!holds(&resolver, SCOPE, CRED, 1));
        assert!(holds(&resolver, SIBLING, CRED, 1));
    }

    #[tokio::test]
    async fn a_load_and_an_eviction_of_one_scope_keep_the_key_of_another() {
        let (resolver, calls) = counting();
        load(&resolver, SCOPE);
        load(&resolver, SIBLING);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(SIBLING, &route(cred.clone()), Some(&sealed)).await.unwrap();
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one open for each scope");

        ModelRouteObserver::loaded(&resolver, SCOPE, &routes_with(vec![credential(OTHER_CRED, 1)]));
        ModelRouteObserver::evicted(&resolver, SCOPE);
        assert!(holds(&resolver, SIBLING, CRED, 1));
        resolver.resolve(SIBLING, &route(cred), Some(&sealed)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the sibling key was not opened again");
    }

    #[tokio::test]
    async fn retain_drops_a_disabled_credential() {
        let (resolver, _) = counting();
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.unwrap();
        assert!(holds(&resolver, SCOPE, CRED, 1));
        let disabled = RouteCredential { state: RecordState::Disabled, ..cred };
        resolver.retain(SCOPE, &routes_with(vec![disabled]));
        assert_eq!(opened_count(&resolver), 0);
    }

    #[tokio::test]
    async fn evicted_drops_every_key_of_its_scope_only() {
        let (resolver, calls) = counting();
        load(&resolver, SCOPE);
        load(&resolver, FOREIGN);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let foreign = sealed_for(OTHER_ORG, &cred, PK1, SECRET);
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.unwrap();
        resolver.resolve(FOREIGN, &route(cred.clone()), Some(&foreign)).await.unwrap();

        ModelRouteObserver::evicted(&resolver, SCOPE);
        assert_eq!(opened_count(&resolver), 1);
        assert!(holds(&resolver, FOREIGN, CRED, 1));
        // The next call opens again, on demand.
        resolver.resolve(SCOPE, &route(cred), Some(&sealed)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    type Cleanup = fn(&SealedResolver);

    /// Resolves `SCOPE` with an open that runs `cleanup` in its first call. Returns the resolver and
    /// the open count.
    async fn resolve_across(cleanup: Cleanup) -> (Arc<SealedResolver>, Arc<AtomicUsize>) {
        let cell: Arc<std::sync::OnceLock<Arc<SealedResolver>>> = Arc::new(std::sync::OnceLock::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (seen_cell, seen_calls) = (Arc::clone(&cell), Arc::clone(&calls));
        let resolver = Arc::new(SealedResolver::with_open(
            ring(),
            Box::new(move |ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]| {
                if seen_calls.fetch_add(1, Ordering::SeqCst) == 0
                    && let Some(r) = seen_cell.get()
                {
                    cleanup(r);
                }
                paigasus_model_seal::open(ring, aad, blob)
            }),
        ));
        cell.set(Arc::clone(&resolver)).unwrap_or_else(|_| panic!("set once"));
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let key = resolver.resolve(SCOPE, &route(cred), Some(&sealed)).await.expect("opens");
        assert_eq!(key.expose(), SECRET, "the call still gets its key");
        (resolver, calls)
    }

    /// A cleanup of the scope that runs during an open: the call gets its key, and the key does not
    /// come back into the cache. The next call opens again.
    #[tokio::test]
    async fn a_key_opened_across_a_cleanup_is_returned_but_not_cached() {
        let cleanups: [(&str, Cleanup); 3] = [
            ("evicted", |r| ModelRouteObserver::evicted(r, SCOPE)),
            ("retain", |r| SecretResolver::retain(r, SCOPE, &ScopeRoutes::default())),
            // A new entry after an eviction never repeats the old epoch.
            ("evicted and opened again", |r| {
                ModelRouteObserver::evicted(r, SCOPE);
                load(r, SCOPE);
                let cred = credential(OTHER_CRED, 1);
                let sealed = sealed_for(ORG, &cred, PK1, SECRET);
                futures::executor::block_on(r.resolve(SCOPE, &route(cred), Some(&sealed))).expect("opens");
            }),
        ];
        for (name, cleanup) in cleanups {
            let (resolver, calls) = resolve_across(cleanup).await;
            assert!(!holds(&resolver, SCOPE, CRED, 1), "{name}: the key is not cached");
            let before = calls.load(Ordering::SeqCst);
            // With no cleanup, the next call after a load opens and caches the key.
            load(&resolver, SCOPE);
            let cred = credential(CRED, 1);
            let sealed = sealed_for(ORG, &cred, PK1, SECRET);
            resolver.resolve(SCOPE, &route(cred), Some(&sealed)).await.expect("opens");
            assert_eq!(calls.load(Ordering::SeqCst), before + 1, "{name}");
            assert!(holds(&resolver, SCOPE, CRED, 1), "{name}");
        }
    }

    #[tokio::test]
    async fn a_cleanup_of_another_scope_does_not_stop_the_caching() {
        let cleanups: [(&str, Cleanup); 2] = [
            ("evicted", |r| ModelRouteObserver::evicted(r, SIBLING)),
            ("retain", |r| SecretResolver::retain(r, SIBLING, &ScopeRoutes::default())),
        ];
        for (name, cleanup) in cleanups {
            let (resolver, _) = resolve_across(cleanup).await;
            assert!(holds(&resolver, SCOPE, CRED, 1), "{name}");
        }
    }

    #[tokio::test]
    async fn loaded_retains_and_does_not_open() {
        let (resolver, calls) = counting();
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let mut routes = routes_with(vec![credential(CRED, 2)]);
        routes.sealed.insert(CRED, sealed_for(ORG, &credential(CRED, 2), PK1, SECRET));
        resolver.resolve(SCOPE, &route(cred), Some(&sealed)).await.unwrap();
        assert!(holds(&resolver, SCOPE, CRED, 1));
        ModelRouteObserver::loaded(&resolver, SCOPE, &routes);
        assert_eq!(opened_count(&resolver), 0, "the old generation is gone and nothing is pre-opened");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn no_blob_is_missing_and_a_disabled_credential_is_not_opened() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        assert_eq!(resolver.resolve(SCOPE, &route(cred.clone()), None).await.unwrap_err(), ResolveError::Missing);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let disabled = RouteCredential { state: RecordState::Disabled, ..cred };
        assert_eq!(resolver.resolve(SCOPE, &route(disabled), Some(&sealed)).await.unwrap_err(), ResolveError::Missing);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// Resolves under a local recorder and returns the error and the failure count of `reason`.
    fn fail_count(resolver: &SealedResolver, scope: ScopeKey, r: &ResolvedRoute, sealed: &SealedSecret, reason: &str) -> (ResolveError, Option<u64>) {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let err = metrics::with_local_recorder(&recorder, || futures::executor::block_on(resolver.resolve(scope, r, Some(sealed)))).unwrap_err();
        let n = counter(&snapshotter, names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL, &[("reason", reason)]);
        (err, n)
    }

    #[test]
    fn a_blob_of_an_unknown_key_counts_unknown_key_id() {
        let resolver = SealedResolver::new(ring());
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK2, SECRET);
        let (err, n) = fail_count(&resolver, SCOPE, &route(cred), &sealed, "unknown_key_id");
        assert_eq!(err, ResolveError::Open(OpenError::UnknownKeyId));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn a_blob_copied_to_another_credential_counts_aad_mismatch() {
        let resolver = SealedResolver::new(ring());
        let sealed = sealed_for(ORG, &credential(CRED, 1), PK1, SECRET);
        let (err, n) = fail_count(&resolver, SCOPE, &route(credential(OTHER_CRED, 1)), &sealed, "aad_mismatch");
        assert_eq!(err, ResolveError::Open(OpenError::AadMismatch));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn a_blob_that_is_not_a_blob_counts_format() {
        let resolver = SealedResolver::new(ring());
        let (err, n) = fail_count(&resolver, SCOPE, &route(credential(CRED, 1)), &SealedSecret::new(vec![1, 2, 3]), "format");
        assert_eq!(err, ResolveError::Open(OpenError::Format));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn an_internal_open_failure_counts_internal() {
        let resolver = SealedResolver::with_open(ring(), Box::new(|_: &KeyRing, _: &CredentialAad<'_>, _: &[u8]| Err(OpenError::Internal)));
        let sealed = sealed_for(ORG, &credential(CRED, 1), PK1, SECRET);
        let (err, n) = fail_count(&resolver, SCOPE, &route(credential(CRED, 1)), &sealed, "internal");
        assert_eq!(err, ResolveError::Open(OpenError::Internal));
        assert_eq!(n, Some(1));
    }

    /// Each AAD field of the route must match the sealed one: a tampered base URL, owner scope,
    /// provider or org does not open, cold or warm.
    #[tokio::test]
    async fn a_route_whose_aad_differs_from_the_seal_does_not_open() {
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let tampered = [
            RouteCredential {
                base_url: Some("https://evil.example.com".into()),
                ..cred.clone()
            },
            RouteCredential {
                owner: OwnerScope::Org,
                ..cred.clone()
            },
            RouteCredential {
                owner: OwnerScope::Project(TEAM),
                ..cred.clone()
            },
            RouteCredential {
                provider: ModelProvider::OpenAi,
                ..cred.clone()
            },
        ];
        for t in tampered {
            // Cold: nothing is cached.
            let cold = SealedResolver::new(ring());
            assert_eq!(
                cold.resolve(SCOPE, &route(t.clone()), Some(&sealed)).await.unwrap_err(),
                ResolveError::Open(OpenError::AadMismatch),
                "cold {t:?}"
            );
            // Warm: the true route is cached in the same scope under the same (id, generation).
            let warm = SealedResolver::new(ring());
            load(&warm, SCOPE);
            warm.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.expect("the true route opens");
            assert!(holds(&warm, SCOPE, CRED, 1), "the true route is cached");
            assert_eq!(
                warm.resolve(SCOPE, &route(t.clone()), Some(&sealed)).await.unwrap_err(),
                ResolveError::Open(OpenError::AadMismatch),
                "warm {t:?}"
            );
        }
        let other_org = SealedResolver::new(ring());
        assert_eq!(other_org.resolve(FOREIGN, &route(cred), Some(&sealed)).await.unwrap_err(), ResolveError::Open(OpenError::AadMismatch));
    }

    #[tokio::test]
    async fn the_failure_log_has_no_blob_and_no_key() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let resolver = SealedResolver::new(ring());
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let tampered = RouteCredential {
            base_url: Some("https://evil.example.com".into()),
            ..cred.clone()
        };
        resolver.resolve(SCOPE, &route(tampered), Some(&sealed)).await.unwrap_err();
        resolver.resolve(SCOPE, &route(credential(OTHER_CRED, 1)), None).await.unwrap_err();
        let text = logs.text();
        assert!(text.contains(&ORG.to_string()), "{text}");
        assert!(text.contains(&CRED.to_string()), "{text}");
        assert!(text.contains("aad_mismatch"), "{text}");
        assert!(text.contains("missing"), "{text}");
        let blob = sealed.as_bytes();
        for needle in [
            SECRET.to_owned(),
            hex(SECRET.as_bytes()),
            base64::engine::general_purpose::STANDARD.encode(SECRET),
            hex(blob),
            base64::engine::general_purpose::STANDARD.encode(blob),
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(blob),
            format!("{blob:?}"),
        ] {
            assert!(!text.contains(&needle), "the log holds a secret or the blob: {needle}");
        }
    }

    #[test]
    fn open_once_opens_an_unused_credential_and_caches_nothing() {
        let (resolver, calls) = counting();
        // The scope has an entry, so a key that `open_once` kept would be there.
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        for _ in 0..2 {
            let key = resolver.open_once(ORG, &cred, &sealed).expect("opens");
            assert_eq!(key.expose(), SECRET);
        }
        assert_eq!(opened_count(&resolver), 0, "nothing is cached");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "each use opens the blob");

        // A blob that was sealed with another AAD does not open, and counts as in `resolve`.
        let foreign = sealed_for(ORG, &credential(OTHER_CRED, 1), PK1, SECRET);
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let err = metrics::with_local_recorder(&recorder, || resolver.open_once(ORG, &cred, &foreign)).unwrap_err();
        assert_eq!(err, ResolveError::Open(OpenError::AadMismatch));
        assert_eq!(counter(&snapshotter, names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL, &[("reason", "aad_mismatch")]), Some(1));
        assert_eq!(opened_count(&resolver), 0);
    }

    /// A key that the cache holds does not serve `open_once`, and a disabled credential is not
    /// opened.
    #[tokio::test]
    async fn open_once_does_not_read_the_cache_and_refuses_a_disabled_credential() {
        let (resolver, calls) = counting();
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed)).await.expect("opens");
        resolver.open_once(ORG, &cred, &sealed).expect("opens");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the cached key is not used");
        assert_eq!(opened_count(&resolver), 1, "the cache is as before");
        let disabled = RouteCredential { state: RecordState::Disabled, ..cred };
        assert_eq!(resolver.open_once(ORG, &disabled, &sealed).unwrap_err(), ResolveError::Missing);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn debug_shows_no_key() {
        let resolver = SealedResolver::new(ring());
        load(&resolver, SCOPE);
        let cred = credential(CRED, 1);
        let key = resolver.resolve(SCOPE, &route(cred.clone()), Some(&sealed_for(ORG, &cred, PK1, SECRET))).await.unwrap();
        assert!(holds(&resolver, SCOPE, CRED, 1));
        assert_eq!(format!("{key:?}"), "<key>");
        let dbg = format!("{resolver:?}");
        assert!(!dbg.contains(SECRET), "{dbg}");
        assert_eq!(ResolveError::Open(OpenError::AadMismatch).to_string(), "the model credential could not be opened: aad_mismatch");
        assert_eq!(ResolveError::Missing.to_string(), "the model credential has no sealed secret");
    }
}
