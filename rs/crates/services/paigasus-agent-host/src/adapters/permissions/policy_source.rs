// SPDX-License-Identifier: Apache-2.0

//! The IAM policy source of the agent host, with its cache (SMA-793, spec §5.13).
//!
//! The source reads the compiled agent policy set of an org from IAM (`GetCompiledAgentPolicies`)
//! and keeps it in a cache:
//!
//! - An entry that is younger than [`REFRESH_AFTER`] is used with no fetch.
//! - From [`REFRESH_AFTER`], the load fetches the set again. If IAM cannot be reached, an entry
//!   that is younger than [`MAX_AGE`] is used. If IAM refuses the read or sends a set that is not
//!   valid, the entry is dropped and the load fails.
//! - An entry that is [`MAX_AGE`] old or older is never used. The load fetches again, and it
//!   gives [`PolicyLoadError::Expired`] if the fetch fails.
//! - [`CachedAgentPolicySource::invalidate`] drops the entry of one org. The invalidation
//!   subscription calls it when IAM publishes `iam.agent_policy.set_published`.
//!
//! Each org has a generation, and the cache has one global generation. An invalidation of an org,
//! and a refusal or an invalid answer for it in the current generation, advance the generation of
//! that org. [`CachedAgentPolicySource::invalidate_all`] advances the global generation. A fetch
//! that ends in a later generation than the one it started in is superseded (ruling RC2):
//!
//! - A superseded set is not stored and not returned. The load fetches once more. If that fetch
//!   is superseded too, the load fails with [`PolicyLoadError::Unavailable`].
//! - A superseded refusal or invalid answer fails the load. It does not drop the entry, because
//!   that entry came after the event.
//! - A superseded outage fails the load, with no retry and no cached set.
//!
//! A failed load denies the call. An invalidation of one org never supersedes a fetch of another
//! org. A newer version is never replaced by an older one.
//!
//! The policy text is compiled in the blocking pool, so that the decision deadline also bounds
//! the compile (ruling RC3).
//!
//! Only an answer from IAM with `version = 0` gives the default set. The text of that set comes
//! from IAM. The host holds no copy of it, so an error never gives the default set.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use paigasus_agent_host_core::permission::{AgentPolicySource, PolicyLoadError};
use paigasus_kernel::agent_policy::AgentPolicies;
use uuid::Uuid;

use crate::adapters::iam::{CallerCredential, CompiledAgentSet, Iam, IamError};

/// The age from which a load fetches the set again.
pub const REFRESH_AFTER: Duration = Duration::from_secs(30);
/// The age from which an entry is never used.
pub const MAX_AGE: Duration = Duration::from_secs(300);

/// The source of the current time. It must be monotonic. An entry whose `fetched_at` is later
/// than the clock is treated as expired. A test sets its own.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// The compile of a policy text. Production code uses [`AgentPolicies::load`]. A test sets its
/// own, to make a compile that blocks or panics.
type Compile = Arc<dyn Fn(&str, u32) -> Result<AgentPolicies, String> + Send + Sync>;

/// A cached set.
struct Entry {
    version: u64,
    policies: Arc<AgentPolicies>,
    /// The time before the fetch that gave the set. The age of the entry counts from here.
    fetched_at: Instant,
    /// The time at which the entry was stored.
    stored_at: Instant,
}

/// The generation of one org: the global generation and the generation of the org. A fetch
/// whose generation changed while it ran is superseded.
type Generation = (u64, u64);

#[derive(Default)]
struct State {
    entries: HashMap<Uuid, Entry>,
    /// It grows with each [`CachedAgentPolicySource::invalidate_all`].
    global: u64,
    /// The generation of each org. It grows with each invalidation of the org, and with each
    /// refusal or invalid answer for it. An org that is not here is at generation 0. The map
    /// holds one `u64` for each org that was ever invalidated or refused.
    orgs: HashMap<Uuid, u64>,
}

impl State {
    fn generation(&self, org: Uuid) -> Generation {
        (self.global, self.orgs.get(&org).copied().unwrap_or(0))
    }

    /// Drop the entry of `org` and advance its generation.
    fn supersede(&mut self, org: Uuid) {
        self.entries.remove(&org);
        *self.orgs.entry(org).or_insert(0) += 1;
    }
}

/// The result of one fetch.
enum Fetched {
    /// The set that the caller must use.
    Current(Arc<AgentPolicies>),
    /// The generation changed during the fetch. The answer was not stored and must not be used.
    Superseded,
}

/// The policy source of the agent host: IAM reads, with a cache.
pub struct CachedAgentPolicySource {
    iam: Arc<dyn Iam>,
    credential: CallerCredential,
    clock: Clock,
    compile: Compile,
    state: Mutex<State>,
}

impl CachedAgentPolicySource {
    /// Make the source. `credential` is the `agent_host` credential. `clock` gives the time of
    /// the cache. Production code passes `Arc::new(Instant::now)`.
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, credential: CallerCredential, clock: Clock) -> Arc<Self> {
        Self::with_compile(
            iam,
            credential,
            clock,
            Arc::new(|cedar: &str, revision: u32| AgentPolicies::load(cedar, revision).map_err(|e| e.to_string())),
        )
    }

    fn with_compile(iam: Arc<dyn Iam>, credential: CallerCredential, clock: Clock, compile: Compile) -> Arc<Self> {
        Arc::new(CachedAgentPolicySource {
            iam,
            credential,
            clock,
            compile,
            state: Mutex::new(State::default()),
        })
    }

    /// Drop the entry of one org and advance its generation. The next load fetches the set
    /// again, and a fetch of this org that is in flight is superseded.
    pub fn invalidate(&self, org: Uuid) {
        self.lock().supersede(org);
    }

    /// Drop every entry and advance the global generation. Every fetch in flight is superseded.
    pub fn invalidate_all(&self) {
        let mut state = self.lock();
        state.entries.clear();
        state.global += 1;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // The state holds no invariant that a panic can break half way, so a poisoned lock is
        // still usable.
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Fetch the set from IAM and compile it. The compile runs in the blocking pool, not on the
    /// async worker, so that the decision deadline also ends a long compile (ruling RC3). When
    /// the deadline ends the load, the compile finishes in the blocking pool and its result is
    /// dropped: only this future stores a result. A panic in the compile is a load failure.
    async fn fetch(&self, org: Uuid) -> Result<(u64, Arc<AgentPolicies>), PolicyLoadError> {
        let set = self
            .iam
            .get_compiled_agent_policies(&self.credential, &format!("prn:pgs:iam:::organization/{org}"))
            .await
            .map_err(map_iam_error)?;
        let CompiledAgentSet { version, cedar, schema_revision } = set;
        let compile = Arc::clone(&self.compile);
        let policies = match tokio::task::spawn_blocking(move || compile(&cedar, schema_revision)).await {
            Ok(compiled) => compiled.map_err(PolicyLoadError::Invalid)?,
            Err(error) if error.is_panic() => {
                tracing::error!(%org, "the policy compile panicked; the load fails");
                return Err(PolicyLoadError::Invalid("the policy compile panicked".to_owned()));
            }
            Err(error) => return Err(PolicyLoadError::Unavailable(format!("the policy compile did not finish: {error}"))),
        };
        Ok((version, Arc::new(policies)))
    }

    /// Store a fetched set and return the set that the caller must use. `started` is the time
    /// before the fetch, and `generation` the generation of the org then. When the generation
    /// changed during the fetch, nothing is stored and the answer is superseded. A stored version
    /// that is newer wins only if it was stored while this fetch ran: a later answer of IAM, even
    /// a lower version after a restore, replaces the entry.
    fn store(&self, org: Uuid, generation: Generation, started: Instant, version: u64, policies: Arc<AgentPolicies>) -> Fetched {
        // The clock is read under the lock, as on every other path.
        let mut state = self.lock();
        let stored_at = (self.clock)();
        if state.generation(org) != generation {
            return Fetched::Superseded;
        }
        Fetched::Current(match state.entries.get_mut(&org) {
            Some(current) if current.version > version && current.stored_at >= started => Arc::clone(&current.policies),
            Some(current) if current.version == version && current.stored_at >= started => {
                current.fetched_at = current.fetched_at.max(started);
                current.stored_at = current.stored_at.max(stored_at);
                Arc::clone(&current.policies)
            }
            _ => {
                state.entries.insert(
                    org,
                    Entry {
                        version,
                        policies: Arc::clone(&policies),
                        fetched_at: started,
                        stored_at,
                    },
                );
                policies
            }
        })
    }

    /// One fetch with its store, or the fallback to the cached set on an outage.
    async fn fetch_and_store(&self, org: Uuid, started: Instant, generation: Generation) -> Result<Fetched, PolicyLoadError> {
        match self.fetch(org).await {
            Ok((version, policies)) => Ok(self.store(org, generation, started, version, policies)),
            Err(error) => {
                let mut state = self.lock();
                let current = state.generation(org) == generation;
                // A refusal or an invalid set is not an outage: the host may no longer hold the
                // right to read the set. The call that received it is always denied (rulings
                // R12a, R12b, RC2). If the generation is still the one that the fetch started in,
                // drop the entry and advance the generation, so that no fetch that started
                // before is stored. If an event superseded the fetch, the entry in the map came
                // after the event, and a late refusal must not remove it.
                if matches!(error, PolicyLoadError::Denied | PolicyLoadError::Invalid(_)) {
                    if current {
                        state.supersede(org);
                        tracing::warn!(%org, %error, "the policy refresh was refused or not valid; the cached set is dropped");
                    } else {
                        tracing::warn!(%org, %error, "a superseded policy refresh was refused or not valid; the call is denied");
                    }
                    return Err(error);
                }
                // An outage of a superseded fetch: the call is denied with no retry (ruling RC2).
                if !current {
                    tracing::warn!(%org, %error, "the policy fetch failed and an event superseded it; the call is denied");
                    return Err(error);
                }
                // An outage of a current fetch. The fetch took time, so read the clock again and
                // use the entry that is in the map now: a newer load of the same generation can
                // have replaced it. The clock is read under the lock: a fresher entry stored
                // between a clock read and the lock would look expired and be dropped.
                let now = (self.clock)();
                match state.entries.get(&org) {
                    Some(entry) if age_at(now, entry).is_some_and(|age| age < MAX_AGE) => {
                        tracing::warn!(%org, %error, "the policy fetch failed; the cached set is used");
                        Ok(Fetched::Current(Arc::clone(&entry.policies)))
                    }
                    Some(_) => {
                        // The entry is too old to use. Drop it, and say why.
                        state.entries.remove(&org);
                        tracing::warn!(%org, %error, "the policy fetch failed and the cached set is expired");
                        Err(PolicyLoadError::Expired)
                    }
                    None => Err(error),
                }
            }
        }
    }
}

/// Map an IAM error to a load error. A refusal is `Denied`. NOT_FOUND, INVALID_ARGUMENT and
/// UNIMPLEMENTED are not outages: they are `Invalid` (ruling R12b). Every other error is
/// `Unavailable`.
fn map_iam_error(error: IamError) -> PolicyLoadError {
    match error {
        IamError::Rpc(status) => match status.code() {
            tonic::Code::PermissionDenied | tonic::Code::Unauthenticated => PolicyLoadError::Denied,
            tonic::Code::NotFound | tonic::Code::InvalidArgument | tonic::Code::Unimplemented => PolicyLoadError::Invalid(format!("IAM answered {}", status.code())),
            _ => PolicyLoadError::Unavailable(IamError::Rpc(status).to_string()),
        },
        other => PolicyLoadError::Unavailable(other.to_string()),
    }
}

#[async_trait]
impl AgentPolicySource for CachedAgentPolicySource {
    async fn load(&self, org: Uuid) -> Result<Arc<AgentPolicies>, PolicyLoadError> {
        // The clock is read under the lock, so that no entry stored after the read is in the map
        // when the age is checked.
        let (started, generation) = {
            let state = self.lock();
            let started = (self.clock)();
            if let Some(entry) = state.entries.get(&org)
                && age_at(started, entry).is_some_and(|age| age < REFRESH_AFTER)
            {
                return Ok(Arc::clone(&entry.policies));
            }
            (started, state.generation(org))
        };
        if let Fetched::Current(policies) = self.fetch_and_store(org, started, generation).await? {
            return Ok(policies);
        }
        // An invalidation, or a refusal, came during the fetch. The answer can be older than that
        // event, so it is not used. Fetch once more from the new generation.
        let (started, generation) = {
            let state = self.lock();
            ((self.clock)(), state.generation(org))
        };
        match self.fetch_and_store(org, started, generation).await? {
            Fetched::Current(policies) => Ok(policies),
            Fetched::Superseded => {
                // Superseded again. Fail closed, so the call is denied (A2).
                tracing::warn!(%org, "the policy set changed during two fetches; the load fails");
                Err(PolicyLoadError::Unavailable("the policy set changed during the fetch".to_owned()))
            }
        }
    }
}

/// The age of an entry at `now`. `None` when the clock is behind the entry.
fn age_at(now: Instant, entry: &Entry) -> Option<Duration> {
    now.checked_duration_since(entry.fetched_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use tokio::sync::oneshot;

    const DEFAULT_JSON: &str = include_str!("../../../tests/fixtures/agent_policies/default.json");

    fn org(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn set(version: u64) -> CompiledAgentSet {
        let v: serde_json::Value = serde_json::from_str(DEFAULT_JSON).unwrap();
        CompiledAgentSet {
            version,
            cedar: v["cedar"].as_str().unwrap().to_owned(),
            schema_revision: u32::try_from(v["schema_revision"].as_u64().unwrap()).unwrap(),
        }
    }

    type Answer = Result<CompiledAgentSet, tonic::Status>;

    /// A fake IAM. Each call takes the next answer. A call may wait on a gate first.
    #[derive(Default)]
    struct FakeIam {
        answers: Mutex<VecDeque<(Option<oneshot::Receiver<()>>, Answer)>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeIam {
        fn push(&self, answer: Answer) {
            self.answers.lock().unwrap().push_back((None, answer));
        }
        fn push_gated(&self, answer: Answer) -> oneshot::Sender<()> {
            let (tx, rx) = oneshot::channel();
            self.answers.lock().unwrap().push_back((Some(rx), answer));
            tx
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, _: &str) -> Result<paigasus_proto::paigasus::iam::v1::IntrospectApiKeyResponse, IamError> {
            unimplemented!()
        }
        async fn introspect_token(&self, _: &str) -> Result<paigasus_proto::paigasus::iam::v1::IntrospectResponse, IamError> {
            unimplemented!()
        }
        async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
            unimplemented!()
        }
        async fn get_compiled_agent_policies(&self, caller: &CallerCredential, org_prn: &str) -> Result<CompiledAgentSet, IamError> {
            assert_eq!(caller, &CallerCredential::ApiKey("host-key".into()));
            self.calls.lock().unwrap().push(org_prn.to_owned());
            let (gate, answer) = self.answers.lock().unwrap().pop_front().expect("an answer is scripted");
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            answer.map_err(IamError::Rpc)
        }
        async fn check_agent_principal(&self, _: &CallerCredential, _: &str, _: &str) -> Result<paigasus_agent_host_core::permission::PrincipalStanding, IamError> {
            unimplemented!()
        }
        async fn check_principal_bind(&self, _: &CallerCredential, _: &str, _: &str) -> Result<bool, IamError> {
            unimplemented!()
        }

        async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
            unimplemented!("this fake serves no caller email")
        }

        async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
            Ok(Vec::new())
        }
    }

    /// A clock that the test moves.
    struct Manual {
        base: Instant,
        offset: Mutex<Duration>,
    }

    impl Manual {
        fn advance(&self, by: Duration) {
            *self.offset.lock().unwrap() += by;
        }

        fn set(&self, to: Duration) {
            *self.offset.lock().unwrap() = to;
        }
    }

    fn fixture() -> (Arc<FakeIam>, Arc<Manual>, Arc<CachedAgentPolicySource>) {
        let iam = Arc::new(FakeIam::default());
        let manual = Arc::new(Manual {
            base: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
        });
        let m = Arc::clone(&manual);
        let clock: Clock = Arc::new(move || m.base + *m.offset.lock().unwrap());
        let source = CachedAgentPolicySource::new(Arc::clone(&iam) as Arc<dyn Iam>, CallerCredential::ApiKey("host-key".into()), clock);
        (iam, manual, source)
    }

    /// Wait until `n` calls reached IAM. A bound makes a missing call a failure, not a hang.
    async fn wait_for_calls(iam: &FakeIam, n: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while iam.calls().len() < n {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the load called IAM");
    }

    async fn wait_for_call(iam: &FakeIam) {
        wait_for_calls(iam, 1).await;
    }

    /// Join a spawned load, with a bound.
    async fn join(task: tokio::task::JoinHandle<Result<Arc<AgentPolicies>, PolicyLoadError>>) -> Result<Arc<AgentPolicies>, PolicyLoadError> {
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the load ended").expect("the task did not panic")
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[tokio::test]
    async fn a_fresh_entry_is_used_without_a_fetch() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(secs(29));
        let second = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(iam.calls(), vec![format!("prn:pgs:iam:::organization/{}", org(1))]);
    }

    #[tokio::test]
    async fn an_entry_is_fetched_again_after_thirty_seconds() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Ok(set(2)));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(REFRESH_AFTER);
        let second = source.load(org(1)).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(iam.calls().len(), 2);
    }

    #[tokio::test]
    async fn a_stale_entry_under_three_hundred_seconds_survives_a_failed_fetch() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Err(tonic::Status::unavailable("down")));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(secs(299));
        let second = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(iam.calls().len(), 2, "the load tried the fetch");
    }

    #[tokio::test]
    async fn an_entry_over_three_hundred_seconds_is_not_used() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Err(tonic::Status::unavailable("down")));
        iam.push(Ok(set(1)));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(MAX_AGE);
        let err = source.load(org(1)).await.expect_err("the entry is expired");
        assert_eq!(err, PolicyLoadError::Expired);
        // The expired entry is gone: a later successful fetch gives a new set.
        let third = source.load(org(1)).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &third));
    }

    #[tokio::test]
    async fn a_denied_refresh_drops_the_entry_and_is_not_served_stale() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Err(tonic::Status::permission_denied("role revoked")));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        assert_eq!(source.load(org(1)).await.expect_err("denied"), PolicyLoadError::Denied);
        // The old set is gone: a later load fetches again and gets a new set.
        iam.push(Ok(set(1)));
        let later = source.load(org(1)).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &later));
        assert_eq!(iam.calls().len(), 3);
    }

    #[tokio::test]
    async fn an_invalid_refresh_drops_the_entry_and_is_not_served_stale() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        let mut newer = set(2);
        newer.schema_revision = 99;
        iam.push(Ok(newer));
        source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        assert!(matches!(source.load(org(1)).await.expect_err("invalid"), PolicyLoadError::Invalid(_)));
        // The entry is gone: an outage now gives an error, not the old set.
        iam.push(Err(tonic::Status::unavailable("down")));
        assert!(source.load(org(1)).await.is_err());
    }

    #[tokio::test]
    async fn a_refresh_that_is_not_an_outage_drops_the_entry() {
        // NOT_FOUND, INVALID_ARGUMENT and UNIMPLEMENTED are not outages (ruling R12b).
        for status in [tonic::Status::not_found("x"), tonic::Status::invalid_argument("x"), tonic::Status::unimplemented("x")] {
            let (iam, clock, source) = fixture();
            iam.push(Ok(set(1)));
            iam.push(Err(status));
            source.load(org(1)).await.unwrap();
            clock.advance(secs(31));
            assert!(matches!(source.load(org(1)).await.expect_err("not an outage"), PolicyLoadError::Invalid(_)));
            iam.push(Err(tonic::Status::unavailable("down")));
            assert!(source.load(org(1)).await.is_err(), "the old set is gone");
        }
    }

    #[tokio::test]
    async fn a_stale_entry_is_not_used_when_the_fetch_ends_after_the_max_age() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        source.load(org(1)).await.unwrap();
        clock.advance(secs(299));
        let gate = iam.push_gated(Err(tonic::Status::unavailable("slow")));
        let load = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_calls(&iam, 2).await;
        clock.advance(secs(2));
        gate.send(()).unwrap();
        assert!(join(load).await.is_err(), "the entry is 301 s old when the fetch fails");
    }

    #[tokio::test]
    async fn an_invalidation_during_a_failed_fetch_stops_the_stale_set() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        let gate = iam.push_gated(Err(tonic::Status::unavailable("down")));
        let load = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_calls(&iam, 2).await;
        source.invalidate(org(1));
        gate.send(()).unwrap();
        assert!(join(load).await.is_err(), "the event dropped the entry, so no stale set");
    }

    #[tokio::test]
    async fn a_lower_version_from_iam_replaces_a_cached_one_after_a_restore() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(3)));
        iam.push(Ok(set(0)));
        let first = source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        let second = source.load(org(1)).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &second), "IAM answered version 0; the old version 3 set is gone");
        let third = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&second, &third));
        assert_eq!(iam.calls().len(), 2);
    }

    #[tokio::test]
    async fn a_clock_that_goes_back_does_not_keep_an_entry_alive() {
        let (iam, clock, source) = fixture();
        clock.advance(secs(100));
        iam.push(Ok(set(1)));
        iam.push(Err(tonic::Status::unavailable("down")));
        source.load(org(1)).await.unwrap();
        clock.set(Duration::ZERO);
        assert_eq!(source.load(org(1)).await.expect_err("a clock in the past is expired"), PolicyLoadError::Expired);
    }

    #[tokio::test]
    async fn a_permission_denied_read_is_a_load_failure() {
        let (iam, _clock, source) = fixture();
        iam.push(Err(tonic::Status::permission_denied("no")));
        assert_eq!(source.load(org(1)).await.expect_err("denied"), PolicyLoadError::Denied);
        iam.push(Err(tonic::Status::unavailable("x")));
        assert!(matches!(source.load(org(1)).await.expect_err("unavailable"), PolicyLoadError::Unavailable(_)));
    }

    #[tokio::test]
    async fn a_newer_schema_revision_is_a_load_failure() {
        let (iam, _clock, source) = fixture();
        let mut newer = set(1);
        newer.schema_revision = 99;
        iam.push(Ok(newer));
        assert!(matches!(source.load(org(1)).await.expect_err("invalid"), PolicyLoadError::Invalid(_)));
    }

    #[tokio::test]
    async fn an_invalidation_drops_only_its_org() {
        let (iam, _clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Ok(set(1)));
        let a = source.load(org(1)).await.unwrap();
        let b = source.load(org(2)).await.unwrap();
        source.invalidate(org(1));
        iam.push(Ok(set(2)));
        let b2 = source.load(org(2)).await.unwrap();
        assert!(Arc::ptr_eq(&b, &b2), "the other org keeps its entry");
        let a2 = source.load(org(1)).await.unwrap();
        assert!(!Arc::ptr_eq(&a, &a2), "the dropped org fetched again");
    }

    #[tokio::test]
    async fn invalidate_all_drops_every_entry() {
        let (iam, _clock, source) = fixture();
        iam.push(Ok(set(1)));
        iam.push(Ok(set(1)));
        source.load(org(1)).await.unwrap();
        source.load(org(2)).await.unwrap();
        source.invalidate_all();
        iam.push(Ok(set(2)));
        iam.push(Ok(set(2)));
        source.load(org(1)).await.unwrap();
        source.load(org(2)).await.unwrap();
        assert_eq!(iam.calls().len(), 4);
    }

    #[tokio::test]
    async fn a_slow_older_fetch_does_not_replace_a_newer_version() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Ok(set(5)));
        iam.push(Ok(set(6)));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        let newer = source.load(org(1)).await.unwrap();
        gate.send(()).unwrap();
        let from_slow = join(slow).await.unwrap();
        assert!(Arc::ptr_eq(&newer, &from_slow), "the older answer gives way to the newer set");
        let cached = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&newer, &cached));
        assert_eq!(iam.calls().len(), 2, "the cache holds the newer version");
    }

    // Item a: an invalidation of one org does not touch a refresh of another org.
    #[tokio::test]
    async fn an_invalidation_of_one_org_does_not_stop_the_store_of_another_org() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        let old_b = source.load(org(2)).await.unwrap();
        clock.advance(secs(31));
        let gate = iam.push_gated(Ok(set(2)));
        let refresh_b = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(2)).await }
        });
        wait_for_calls(&iam, 2).await;
        source.invalidate(org(1));
        gate.send(()).unwrap();
        let new_b = join(refresh_b).await.unwrap();
        assert!(!Arc::ptr_eq(&old_b, &new_b), "the refresh gave the new set");
        // The new set is stored: an outage now serves the new set, not the old one.
        clock.advance(secs(31));
        iam.push(Err(tonic::Status::unavailable("down")));
        let during_outage = source.load(org(2)).await.unwrap();
        assert!(Arc::ptr_eq(&new_b, &during_outage), "the outage serves the newest set");
        assert_eq!(iam.calls().len(), 3);
    }

    // Item b: a refusal advances the generation, so an older delayed fetch is not stored.
    #[tokio::test]
    async fn a_fetch_that_started_before_a_refusal_is_not_stored() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        // The first refresh waits. The second refresh is refused.
        let gate = iam.push_gated(Ok(set(1)));
        iam.push(Err(tonic::Status::permission_denied("role revoked")));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_calls(&iam, 2).await;
        assert_eq!(source.load(org(1)).await.expect_err("refused"), PolicyLoadError::Denied);
        // The slow fetch ends now. Its answer predates the refusal: it is not stored, and the
        // retry that it makes is refused too.
        iam.push(Err(tonic::Status::permission_denied("role revoked")));
        gate.send(()).unwrap();
        assert_eq!(join(slow).await.expect_err("the refused set is not used"), PolicyLoadError::Denied);
        // No set is cached: the next load asks IAM.
        iam.push(Err(tonic::Status::unavailable("down")));
        assert!(source.load(org(1)).await.is_err(), "no pre-refusal set is cached");
        assert_eq!(iam.calls().len(), 5);
    }

    // Item c: a load whose fetch is superseded by an invalidation fetches once more.
    #[tokio::test]
    async fn a_load_superseded_by_an_invalidation_fetches_once_more() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Ok(set(5)));
        iam.push(Ok(set(6)));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate(org(1));
        gate.send(()).unwrap();
        let from_slow = join(slow).await.unwrap();
        assert_eq!(iam.calls().len(), 2, "the load fetched again after the event");
        let cached = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&from_slow, &cached), "the caller got the post-event set, and it is cached");
        assert_eq!(iam.calls().len(), 2);
    }

    // Item c: a second supersession fails closed.
    #[tokio::test]
    async fn a_load_superseded_twice_fails_closed() {
        let (iam, _clock, source) = fixture();
        let first = iam.push_gated(Ok(set(5)));
        let second = iam.push_gated(Ok(set(6)));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate(org(1));
        first.send(()).unwrap();
        wait_for_calls(&iam, 2).await;
        source.invalidate(org(1));
        second.send(()).unwrap();
        assert!(matches!(join(slow).await.expect_err("superseded twice"), PolicyLoadError::Unavailable(_)));
        assert_eq!(iam.calls().len(), 2, "the retry is bounded to one");
        iam.push(Ok(set(7)));
        source.load(org(1)).await.unwrap();
        assert_eq!(iam.calls().len(), 3, "nothing from the superseded fetches is cached");
    }

    // Item c with invalidate_all: the global generation also supersedes a fetch.
    #[tokio::test]
    async fn a_load_superseded_by_invalidate_all_fetches_once_more() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Ok(set(5)));
        iam.push(Ok(set(6)));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate_all();
        gate.send(()).unwrap();
        join(slow).await.unwrap();
        assert_eq!(iam.calls().len(), 2, "the load fetched again after invalidate_all");
    }

    // CodeRabbit T6: the clock is read under the cache lock, on the fast path and in the outage
    // fallback. Else a fresher entry that another load stores between the clock read and the lock
    // looks expired (its `fetched_at` is later than the clock read) and is dropped. The hook of
    // this clock stores such an entry on its first read that is NOT under the lock. A read under
    // the lock finds the lock taken (`try_lock`), so it stores nothing.
    #[tokio::test]
    async fn a_fresher_entry_stored_before_the_lock_is_not_dropped() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{OnceLock, Weak};
        let iam = Arc::new(FakeIam::default());
        let manual = Arc::new(Manual {
            base: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
        });
        let armed = Arc::new(AtomicBool::new(false));
        let weak: Arc<OnceLock<Weak<CachedAgentPolicySource>>> = Arc::new(OnceLock::new());
        let clock: Clock = Arc::new({
            let (m, armed, weak) = (Arc::clone(&manual), Arc::clone(&armed), Arc::clone(&weak));
            move || {
                let now = m.base + *m.offset.lock().unwrap();
                if armed.load(Ordering::SeqCst)
                    && let Some(source) = weak.get().and_then(Weak::upgrade)
                    && let Ok(mut state) = source.state.try_lock()
                {
                    armed.store(false, Ordering::SeqCst);
                    // A concurrent load stores a set that it fetched after this read.
                    let policies = Arc::clone(&state.entries[&org(1)].policies);
                    state.entries.insert(
                        org(1),
                        Entry {
                            version: 2,
                            policies,
                            fetched_at: now + secs(1),
                            stored_at: now + secs(1),
                        },
                    );
                }
                now
            }
        });
        let source = CachedAgentPolicySource::new(Arc::clone(&iam) as Arc<dyn Iam>, CallerCredential::ApiKey("host-key".into()), clock);
        weak.set(Arc::downgrade(&source)).unwrap();
        iam.push(Ok(set(1)));
        iam.push(Err(tonic::Status::unavailable("down")));
        source.load(org(1)).await.unwrap();
        manual.advance(secs(31));
        armed.store(true, Ordering::SeqCst);
        source.load(org(1)).await.expect("the fresher entry is used, not dropped as expired");
        assert!(source.lock().entries.contains_key(&org(1)), "the fresher entry stays in the cache");
    }

    // Every read of the cache clock is under the cache lock: the fast path, the store after a
    // fetch, and the outage fallback. The clock of this test counts each read that finds the lock
    // free (`try_lock` succeeds), which is a read outside the lock.
    #[tokio::test]
    async fn every_clock_read_is_under_the_cache_lock() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{OnceLock, Weak};
        let iam = Arc::new(FakeIam::default());
        let manual = Arc::new(Manual {
            base: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
        });
        let unlocked = Arc::new(AtomicUsize::new(0));
        let weak: Arc<OnceLock<Weak<CachedAgentPolicySource>>> = Arc::new(OnceLock::new());
        let clock: Clock = Arc::new({
            let (m, unlocked, weak) = (Arc::clone(&manual), Arc::clone(&unlocked), Arc::clone(&weak));
            move || {
                if let Some(source) = weak.get().and_then(Weak::upgrade)
                    && source.state.try_lock().is_ok()
                {
                    unlocked.fetch_add(1, Ordering::SeqCst);
                }
                m.base + *m.offset.lock().unwrap()
            }
        });
        let source = CachedAgentPolicySource::new(Arc::clone(&iam) as Arc<dyn Iam>, CallerCredential::ApiKey("host-key".into()), clock);
        weak.set(Arc::downgrade(&source)).unwrap();
        iam.push(Ok(set(1)));
        iam.push(Ok(set(2)));
        iam.push(Err(tonic::Status::unavailable("down")));
        source.load(org(1)).await.unwrap(); // a fetch and a store
        source.load(org(1)).await.unwrap(); // the fast path
        manual.advance(secs(31));
        source.load(org(1)).await.unwrap(); // a refresh and a store
        manual.advance(secs(31));
        source.load(org(1)).await.unwrap(); // the outage fallback
        assert_eq!(iam.calls().len(), 3);
        assert_eq!(unlocked.load(Ordering::SeqCst), 0, "a clock read outside the cache lock");
    }

    // CodeRabbit round 2, ruling RC2 (a): a refusal whose fetch an event superseded still denies
    // its call. It does not evict the entry that a newer load stored after the event.
    #[tokio::test]
    async fn a_superseded_refusal_denies_its_call_and_keeps_the_newer_entry() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Err(tonic::Status::permission_denied("role revoked")));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate(org(1));
        iam.push(Ok(set(2)));
        let newer = source.load(org(1)).await.unwrap();
        gate.send(()).unwrap();
        assert_eq!(join(slow).await.expect_err("the refusal denies its call"), PolicyLoadError::Denied);
        // A spare answer, so that a wrong eviction shows as a failed assertion, not a panic.
        iam.push(Ok(set(3)));
        let cached = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&newer, &cached), "the late refusal did not evict the newer entry");
        assert_eq!(iam.calls().len(), 2, "the newer entry was used with no fetch");
    }

    // Ruling RC2 (b): a refusal of the current generation denies its call, evicts the entry and
    // supersedes a fetch that started before it.
    #[tokio::test]
    async fn a_current_refusal_denies_and_evicts() {
        let (iam, clock, source) = fixture();
        iam.push(Ok(set(1)));
        source.load(org(1)).await.unwrap();
        clock.advance(secs(31));
        iam.push(Err(tonic::Status::permission_denied("role revoked")));
        assert_eq!(source.load(org(1)).await.expect_err("refused"), PolicyLoadError::Denied);
        assert!(!source.lock().entries.contains_key(&org(1)), "the refusal evicted the entry");
        // The entry is gone: an outage now denies, and does not serve the old set.
        iam.push(Err(tonic::Status::unavailable("down")));
        assert!(matches!(source.load(org(1)).await.expect_err("no entry"), PolicyLoadError::Unavailable(_)));
    }

    // Ruling RC2: an outage answer whose fetch an event superseded is denied with no retry, also
    // when a newer load stored an entry after the event.
    #[tokio::test]
    async fn a_superseded_outage_is_denied_without_a_retry() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Err(tonic::Status::unavailable("down")));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate(org(1));
        iam.push(Ok(set(2)));
        let newer = source.load(org(1)).await.unwrap();
        gate.send(()).unwrap();
        assert!(matches!(join(slow).await.expect_err("a superseded outage is denied"), PolicyLoadError::Unavailable(_)));
        assert_eq!(iam.calls().len(), 2, "no retry");
        let cached = source.load(org(1)).await.unwrap();
        assert!(Arc::ptr_eq(&newer, &cached), "the newer entry stays");
    }

    fn fixture_with_compile(compile: Compile) -> (Arc<FakeIam>, Arc<CachedAgentPolicySource>) {
        let iam = Arc::new(FakeIam::default());
        let clock: Clock = Arc::new(Instant::now);
        let source = CachedAgentPolicySource::with_compile(Arc::clone(&iam) as Arc<dyn Iam>, CallerCredential::ApiKey("host-key".into()), clock, compile);
        (iam, source)
    }

    // CodeRabbit round 2, ruling RC3: the compile runs off the async worker, so the decision
    // deadline (a `tokio::time::timeout` around the load, as in `ToolCallPolicy::check`) ends a
    // compile that blocks. The test runtime has one worker thread: a compile on that thread
    // blocks the timer too.
    #[tokio::test]
    async fn a_compile_that_blocks_past_the_deadline_is_cut_by_the_deadline() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let compile: Compile = Arc::new(move |cedar: &str, revision: u32| {
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(3));
            AgentPolicies::load(cedar, revision).map_err(|e| e.to_string())
        });
        let (iam, source) = fixture_with_compile(compile);
        iam.push(Ok(set(1)));
        let deadline = Duration::from_millis(100);
        let started = Instant::now();
        let outcome = tokio::time::timeout(deadline, source.load(org(1))).await;
        let elapsed = started.elapsed();
        assert!(outcome.is_err(), "the deadline ended the load");
        assert!(elapsed < Duration::from_secs(1), "the deadline ended the load in time: {elapsed:?}");
        // The compile ends now in the blocking pool. Its caller is gone, so nothing is stored.
        release.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!source.lock().entries.contains_key(&org(1)), "the late compile stored nothing");
    }

    // Ruling RC3: a panic in the compile is a load failure, and the call is denied.
    #[tokio::test]
    async fn a_panic_in_the_compile_is_a_load_failure() {
        let compile: Compile = Arc::new(|_: &str, _: u32| panic!("the compile panicked"));
        let (iam, source) = fixture_with_compile(compile);
        iam.push(Ok(set(1)));
        let task = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        let outcome = tokio::time::timeout(Duration::from_secs(5), task).await.expect("the load ended");
        let error = outcome.expect("the panic stays inside the compile").expect_err("a panic is a load failure");
        assert!(matches!(error, PolicyLoadError::Invalid(_)), "{error:?}");
    }
}
