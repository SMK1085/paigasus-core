// SPDX-License-Identifier: Apache-2.0

//! The secret resolver (SMA-986 spec section 5.5): the clear vendor key of a route.
//!
//! - [`SealedResolver`] opens the sealed blob that IAM sends with the routes, with the gateway's
//!   [`KeyRing`]. It opens lazily, at call time, never when the routes load.
//! - An opened key is kept in memory, keyed by the current route's `(org, credential id,
//!   generation)`, so a blob is opened once, not once for each call. The entry also holds the AAD
//!   that opened it: a route whose AAD differs (a changed base URL, owner scope, provider) never
//!   gets the cached key. It opens again, and the open fails.
//! - The route cache tells the resolver about each load ([`ModelRouteObserver::loaded`]: drop the
//!   keys whose credential id and generation are gone) and each eviction or flush
//!   ([`ModelRouteObserver::evicted`]: drop every key of the org), ruling F7.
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
use crate::domain::model_routes::{OrgRoutes, SealedSecret};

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
    /// The key of `route` in `org`. `sealed` is the blob that IAM sent for the route's credential.
    async fn resolve(&self, org: Uuid, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError>;
    /// Drop the keys of `org` whose `(credential id, generation)` is not an active credential of
    /// `routes`.
    fn retain(&self, org: Uuid, routes: &OrgRoutes);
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

/// The cache slot: org, credential id, generation.
type Slot = (Uuid, Uuid, i64);

/// Opens the sealed blobs of the routes with the gateway's key ring.
pub struct SealedResolver {
    ring: Arc<KeyRing>,
    open: Box<OpenFn>,
    opened: Mutex<HashMap<Slot, Opened>>,
    /// The cleanup epoch. `retain` and `forget` advance it while they hold the `opened` lock. An
    /// open that started in an older epoch returns its key but does not cache it, so a key that a
    /// cleanup dropped during the open does not come back into the cache.
    epoch: AtomicU64,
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
            epoch: AtomicU64::new(0),
        }
    }

    /// Drop every key of `org`.
    fn forget(&self, org: Uuid) {
        let mut opened = lock(&self.opened);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        opened.retain(|(o, _, _), _| *o != org);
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
            .field("opened", &lock(&self.opened).len())
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl SecretResolver for SealedResolver {
    async fn resolve(&self, org: Uuid, route: &ResolvedRoute, sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError> {
        let cred = &route.credential;
        // IAM sends no blob for a disabled credential. A blob that comes anyway is not opened.
        if cred.state != RecordState::Active {
            return Err(Self::fail(org, cred.id, ResolveError::Missing));
        }
        let aad = aad_of(org, cred);
        let aad_bytes = aad.encode();
        let slot = (org, cred.id, cred.generation);
        let epoch = {
            let opened = lock(&self.opened);
            if let Some(found) = opened.get(&slot)
                && found.aad == aad_bytes
            {
                return Ok(found.key.clone());
            }
            self.epoch.load(Ordering::SeqCst)
        };
        let Some(sealed) = sealed else {
            return Err(Self::fail(org, cred.id, ResolveError::Missing));
        };
        // The open runs with no lock held. Two first calls may both open; both get the same key.
        let key = self.open_blob(org, cred.id, &aad, sealed)?;
        let mut opened = lock(&self.opened);
        // A cleanup ran during the open: the key serves this call but stays out of the cache.
        if self.epoch.load(Ordering::SeqCst) == epoch {
            opened.insert(slot, Opened { aad: aad_bytes, key: key.clone() });
        }
        Ok(key)
    }

    fn retain(&self, org: Uuid, routes: &OrgRoutes) {
        let live: HashSet<(Uuid, i64)> = routes.set.credentials.iter().filter(|c| c.state == RecordState::Active).map(|c| (c.id, c.generation)).collect();
        let mut opened = lock(&self.opened);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        opened.retain(|(o, id, generation), _| *o != org || live.contains(&(*id, *generation)));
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
    fn loaded(&self, org: Uuid, routes: &OrgRoutes) {
        SecretResolver::retain(self, org, routes);
    }

    fn evicted(&self, org: Uuid) {
        self.forget(org);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::Engine as _;
    use chrono::Utc;
    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_iam_core::model_registry::{ModelProvider, Prices, RouteModel, RouteSet};
    use paigasus_model_seal::{RecipientPublicKey, seal};

    use super::*;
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
                created_at: Utc::now(),
            },
            credential,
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

    fn routes_with(credentials: Vec<RouteCredential>) -> OrgRoutes {
        OrgRoutes {
            set: RouteSet {
                org: ORG,
                credentials,
                models: vec![],
                grants: vec![],
                project_teams: HashMap::new(),
            },
            sealed: HashMap::new(),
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
        lock(&r.opened).len()
    }

    #[tokio::test]
    async fn a_blob_is_opened_once_for_many_calls() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let r = route(cred);
        for _ in 0..5 {
            let key = resolver.resolve(ORG, &r, Some(&sealed)).await.expect("opens");
            assert_eq!(key.expose(), SECRET);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one open for five calls");
    }

    #[tokio::test]
    async fn a_new_generation_opens_again_and_retain_drops_the_old_entry() {
        let (resolver, calls) = counting();
        let old = credential(CRED, 1);
        let old_sealed = sealed_for(ORG, &old, PK1, "sk-old-key-000000");
        assert_eq!(resolver.resolve(ORG, &route(old.clone()), Some(&old_sealed)).await.unwrap().expose(), "sk-old-key-000000");

        // The secret is replaced: IAM raises the generation and seals the new key.
        let new = credential(CRED, 2);
        let new_sealed = sealed_for(ORG, &new, PK1, "sk-new-key-111111");
        let got = resolver.resolve(ORG, &route(new.clone()), Some(&new_sealed)).await.unwrap();
        assert_eq!(got.expose(), "sk-new-key-111111", "never the key of the old generation");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the new generation is opened again");

        // The old entry lingers until the next load, but it is never returned for the new generation.
        let again = resolver.resolve(ORG, &route(new.clone()), Some(&new_sealed)).await.unwrap();
        assert_eq!(again.expose(), "sk-new-key-111111");
        assert_eq!(opened_count(&resolver), 2);
        resolver.retain(ORG, &routes_with(vec![new]));
        assert_eq!(opened_count(&resolver), 1, "retain drops the old generation");
        assert!(lock(&resolver.opened).contains_key(&(ORG, CRED, 2)));
    }

    #[tokio::test]
    async fn a_removed_route_is_dropped_by_retain() {
        let (resolver, _) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.unwrap();
        // Another org's entry is not touched by a retain of ORG.
        let other_org = Uuid::from_u128(0xbeef);
        let foreign = sealed_for(other_org, &cred, PK1, SECRET);
        resolver.resolve(other_org, &route(cred.clone()), Some(&foreign)).await.unwrap();
        assert_eq!(opened_count(&resolver), 2);

        resolver.retain(ORG, &routes_with(vec![credential(OTHER_CRED, 1)]));
        assert_eq!(opened_count(&resolver), 1);
        assert!(lock(&resolver.opened).contains_key(&(other_org, CRED, 1)));
    }

    #[tokio::test]
    async fn retain_drops_a_disabled_credential() {
        let (resolver, _) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.unwrap();
        let disabled = RouteCredential { state: RecordState::Disabled, ..cred };
        resolver.retain(ORG, &routes_with(vec![disabled]));
        assert_eq!(opened_count(&resolver), 0);
    }

    #[tokio::test]
    async fn evicted_drops_every_key_of_the_org_only() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let other_org = Uuid::from_u128(0xbeef);
        let foreign = sealed_for(other_org, &cred, PK1, SECRET);
        resolver.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.unwrap();
        resolver.resolve(other_org, &route(cred.clone()), Some(&foreign)).await.unwrap();

        ModelRouteObserver::evicted(&resolver, ORG);
        assert_eq!(opened_count(&resolver), 1);
        assert!(lock(&resolver.opened).contains_key(&(other_org, CRED, 1)));
        // The next call opens again, on demand.
        resolver.resolve(ORG, &route(cred), Some(&sealed)).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    /// A cleanup that runs during an open: the call gets its key, and the key does not come back
    /// into the cache. The next call opens again.
    #[tokio::test]
    async fn a_key_opened_across_a_cleanup_is_returned_but_not_cached() {
        for cleanup in ["forget", "retain"] {
            let cell: Arc<std::sync::OnceLock<Arc<SealedResolver>>> = Arc::new(std::sync::OnceLock::new());
            let calls = Arc::new(AtomicUsize::new(0));
            let (seen_cell, seen_calls) = (Arc::clone(&cell), Arc::clone(&calls));
            let resolver = Arc::new(SealedResolver::with_open(
                ring(),
                Box::new(move |ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]| {
                    // The first open races a cleanup of the org.
                    if seen_calls.fetch_add(1, Ordering::SeqCst) == 0
                        && let Some(r) = seen_cell.get()
                    {
                        if cleanup == "forget" {
                            ModelRouteObserver::evicted(r.as_ref(), ORG);
                        } else {
                            SecretResolver::retain(r.as_ref(), ORG, &routes_with(vec![]));
                        }
                    }
                    paigasus_model_seal::open(ring, aad, blob)
                }),
            ));
            cell.set(Arc::clone(&resolver)).unwrap_or_else(|_| panic!("set once"));
            let cred = credential(CRED, 1);
            let sealed = sealed_for(ORG, &cred, PK1, SECRET);
            let key = resolver.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.expect("opens");
            assert_eq!(key.expose(), SECRET, "{cleanup}: the call still gets its key");
            assert_eq!(opened_count(&resolver), 0, "{cleanup}: the key is not cached");
            // With no cleanup, the next call opens and caches the key.
            resolver.resolve(ORG, &route(cred), Some(&sealed)).await.expect("opens");
            assert_eq!(calls.load(Ordering::SeqCst), 2, "{cleanup}");
            assert_eq!(opened_count(&resolver), 1, "{cleanup}");
        }
    }

    #[tokio::test]
    async fn loaded_retains_and_does_not_open() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let mut routes = routes_with(vec![credential(CRED, 2)]);
        routes.sealed.insert(CRED, sealed_for(ORG, &credential(CRED, 2), PK1, SECRET));
        resolver.resolve(ORG, &route(cred), Some(&sealed)).await.unwrap();
        ModelRouteObserver::loaded(&resolver, ORG, &routes);
        assert_eq!(opened_count(&resolver), 0, "the old generation is gone and nothing is pre-opened");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn no_blob_is_missing_and_a_disabled_credential_is_not_opened() {
        let (resolver, calls) = counting();
        let cred = credential(CRED, 1);
        assert_eq!(resolver.resolve(ORG, &route(cred.clone()), None).await.unwrap_err(), ResolveError::Missing);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        let disabled = RouteCredential { state: RecordState::Disabled, ..cred };
        assert_eq!(resolver.resolve(ORG, &route(disabled), Some(&sealed)).await.unwrap_err(), ResolveError::Missing);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// Resolves under a local recorder and returns the error and the failure count of `reason`.
    fn fail_count(resolver: &SealedResolver, org: Uuid, r: &ResolvedRoute, sealed: &SealedSecret, reason: &str) -> (ResolveError, Option<u64>) {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let err = metrics::with_local_recorder(&recorder, || futures::executor::block_on(resolver.resolve(org, r, Some(sealed)))).unwrap_err();
        let n = counter(&snapshotter, names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL, &[("reason", reason)]);
        (err, n)
    }

    #[test]
    fn a_blob_of_an_unknown_key_counts_unknown_key_id() {
        let resolver = SealedResolver::new(ring());
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK2, SECRET);
        let (err, n) = fail_count(&resolver, ORG, &route(cred), &sealed, "unknown_key_id");
        assert_eq!(err, ResolveError::Open(OpenError::UnknownKeyId));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn a_blob_copied_to_another_credential_counts_aad_mismatch() {
        let resolver = SealedResolver::new(ring());
        let sealed = sealed_for(ORG, &credential(CRED, 1), PK1, SECRET);
        let (err, n) = fail_count(&resolver, ORG, &route(credential(OTHER_CRED, 1)), &sealed, "aad_mismatch");
        assert_eq!(err, ResolveError::Open(OpenError::AadMismatch));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn a_blob_that_is_not_a_blob_counts_format() {
        let resolver = SealedResolver::new(ring());
        let (err, n) = fail_count(&resolver, ORG, &route(credential(CRED, 1)), &SealedSecret::new(vec![1, 2, 3]), "format");
        assert_eq!(err, ResolveError::Open(OpenError::Format));
        assert_eq!(n, Some(1));
    }

    #[test]
    fn an_internal_open_failure_counts_internal() {
        let resolver = SealedResolver::with_open(ring(), Box::new(|_: &KeyRing, _: &CredentialAad<'_>, _: &[u8]| Err(OpenError::Internal)));
        let sealed = sealed_for(ORG, &credential(CRED, 1), PK1, SECRET);
        let (err, n) = fail_count(&resolver, ORG, &route(credential(CRED, 1)), &sealed, "internal");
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
                cold.resolve(ORG, &route(t.clone()), Some(&sealed)).await.unwrap_err(),
                ResolveError::Open(OpenError::AadMismatch),
                "cold {t:?}"
            );
            // Warm: the true route is cached under the same (org, id, generation).
            let warm = SealedResolver::new(ring());
            warm.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.expect("the true route opens");
            assert_eq!(
                warm.resolve(ORG, &route(t.clone()), Some(&sealed)).await.unwrap_err(),
                ResolveError::Open(OpenError::AadMismatch),
                "warm {t:?}"
            );
        }
        let other_org = SealedResolver::new(ring());
        assert_eq!(
            other_org.resolve(Uuid::from_u128(0xbeef), &route(cred), Some(&sealed)).await.unwrap_err(),
            ResolveError::Open(OpenError::AadMismatch)
        );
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
        resolver.resolve(ORG, &route(tampered), Some(&sealed)).await.unwrap_err();
        resolver.resolve(ORG, &route(credential(OTHER_CRED, 1)), None).await.unwrap_err();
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
        let cred = credential(CRED, 1);
        let sealed = sealed_for(ORG, &cred, PK1, SECRET);
        resolver.resolve(ORG, &route(cred.clone()), Some(&sealed)).await.expect("opens");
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
        let cred = credential(CRED, 1);
        let key = resolver.resolve(ORG, &route(cred.clone()), Some(&sealed_for(ORG, &cred, PK1, SECRET))).await.unwrap();
        assert_eq!(format!("{key:?}"), "<key>");
        let dbg = format!("{resolver:?}");
        assert!(!dbg.contains(SECRET), "{dbg}");
        assert_eq!(ResolveError::Open(OpenError::AadMismatch).to_string(), "the model credential could not be opened: aad_mismatch");
        assert_eq!(ResolveError::Missing.to_string(), "the model credential has no sealed secret");
    }
}
