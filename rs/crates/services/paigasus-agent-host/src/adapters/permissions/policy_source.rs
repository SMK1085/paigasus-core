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
//! A fetch that ends after an invalidation does not store its answer. A newer version is never
//! replaced by an older one.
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

/// A cached set.
struct Entry {
    version: u64,
    policies: Arc<AgentPolicies>,
    /// The time before the fetch that gave the set. The age of the entry counts from here.
    fetched_at: Instant,
    /// The time at which the entry was stored.
    stored_at: Instant,
}

#[derive(Default)]
struct State {
    entries: HashMap<Uuid, Entry>,
    /// It grows with each invalidation. A fetch that started before an invalidation does not
    /// store its answer.
    epoch: u64,
}

/// The policy source of the agent host: IAM reads, with a cache.
pub struct CachedAgentPolicySource {
    iam: Arc<dyn Iam>,
    credential: CallerCredential,
    clock: Clock,
    state: Mutex<State>,
}

impl CachedAgentPolicySource {
    /// Make the source. `credential` is the `agent_host` credential. `clock` gives the time of
    /// the cache. Production code passes `Arc::new(Instant::now)`.
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, credential: CallerCredential, clock: Clock) -> Arc<Self> {
        Arc::new(CachedAgentPolicySource {
            iam,
            credential,
            clock,
            state: Mutex::new(State::default()),
        })
    }

    /// Drop the entry of one org. The next load fetches the set again.
    pub fn invalidate(&self, org: Uuid) {
        let mut state = self.lock();
        state.entries.remove(&org);
        state.epoch += 1;
    }

    /// Drop every entry.
    pub fn invalidate_all(&self) {
        let mut state = self.lock();
        state.entries.clear();
        state.epoch += 1;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // The state holds no invariant that a panic can break half way, so a poisoned lock is
        // still usable.
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Fetch the set from IAM and compile it.
    async fn fetch(&self, org: Uuid) -> Result<(u64, Arc<AgentPolicies>), PolicyLoadError> {
        let set = self
            .iam
            .get_compiled_agent_policies(&self.credential, &format!("prn:pgs:iam:::organization/{org}"))
            .await
            .map_err(map_iam_error)?;
        let CompiledAgentSet { version, cedar, schema_revision } = set;
        let policies = AgentPolicies::load(&cedar, schema_revision).map_err(|e| PolicyLoadError::Invalid(e.to_string()))?;
        Ok((version, Arc::new(policies)))
    }

    /// Store a fetched set and return the set that the caller must use. `started` is the time
    /// before the fetch. The store is skipped when an invalidation happened during the fetch. A
    /// stored version that is newer wins only if it was stored while this fetch ran: a later
    /// answer of IAM, even a lower version after a restore, replaces the entry.
    fn store(&self, org: Uuid, epoch: u64, started: Instant, version: u64, policies: Arc<AgentPolicies>) -> Arc<AgentPolicies> {
        let stored_at = (self.clock)();
        let mut state = self.lock();
        if state.epoch != epoch {
            return policies;
        }
        match state.entries.get_mut(&org) {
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
        let started = (self.clock)();
        let epoch = {
            let state = self.lock();
            if let Some(entry) = state.entries.get(&org)
                && age_at(started, entry).is_some_and(|age| age < REFRESH_AFTER)
            {
                return Ok(Arc::clone(&entry.policies));
            }
            state.epoch
        };

        match self.fetch(org).await {
            Ok((version, policies)) => Ok(self.store(org, epoch, started, version, policies)),
            Err(error) => {
                // A refusal or an invalid set is not an outage: the host may no longer hold the
                // right to read the set. Drop the entry and fail closed (rulings R12a, R12b).
                if matches!(error, PolicyLoadError::Denied | PolicyLoadError::Invalid(_)) {
                    self.lock().entries.remove(&org);
                    tracing::warn!(%org, %error, "the policy refresh was refused or not valid; the cached set is dropped");
                    return Err(error);
                }
                // An outage. The fetch took time, so read the clock again and use the entry that
                // is in the map now: an event can have dropped it, and a newer load can have
                // replaced it.
                let now = (self.clock)();
                let mut state = self.lock();
                match state.entries.get(&org) {
                    Some(entry) if age_at(now, entry).is_some_and(|age| age < MAX_AGE) => {
                        tracing::warn!(%org, %error, "the policy fetch failed; the cached set is used");
                        Ok(Arc::clone(&entry.policies))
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

    #[tokio::test]
    async fn a_fetch_that_started_before_an_invalidation_is_not_stored() {
        let (iam, _clock, source) = fixture();
        let gate = iam.push_gated(Ok(set(5)));
        let slow = tokio::spawn({
            let source = Arc::clone(&source);
            async move { source.load(org(1)).await }
        });
        wait_for_call(&iam).await;
        source.invalidate(org(1));
        gate.send(()).unwrap();
        join(slow).await.unwrap();
        iam.push(Ok(set(6)));
        source.load(org(1)).await.unwrap();
        assert_eq!(iam.calls().len(), 2, "the load after the event fetched again");
    }
}
