// SPDX-License-Identifier: Apache-2.0

//! How many usage reads run at one time, and how long each part of a read can take (SMA-1158).
//!
//! A call goes through these bounds in order:
//!
//! 1. The authentications: one bound for each peer address and one for the replica. A call has no
//!    proven caller yet. At a limit the NEW call is refused. No running call is ended.
//! 2. The places of the reads: only an authenticated caller takes a place of its principal, and
//!    then a place of the replica. At a limit the new call is refused.
//! 3. The places at the store: the database has few connections. A read waits for a place, in the
//!    order of the requests, for at most [`STORE_WAIT`]. One principal holds at most half of the
//!    connections. A read keeps its place until it ended or the reader gave it up, also when its
//!    call is gone.
//!
//! The longest time of one call is [`CALL_LIMIT`], 14 seconds. A client of the usage reads must
//! wait 15 seconds, as the console does (`USAGE_TIMEOUT_MS`).
//!
//! What remains: the peer address is the address of the connection. Behind a proxy, or for a client
//! that shares the address of the console, the bound of a peer does not separate them. Clients from
//! several addresses can fill the bound of the replica together. The network policy of the port is
//! the control for these cases.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The authentications of one replica at one time, and so the most calls that wait for IAM with no
/// proven identity.
pub const MAX_AUTHENTICATIONS: usize = 64;
/// The authentications of one peer address at one time. The console is one peer for all its users,
/// and an authentication takes milliseconds.
pub const MAX_AUTHENTICATIONS_PER_PEER: usize = 16;
/// The reads of authenticated callers in one replica at one time.
pub const MAX_CALLS: usize = 32;
/// The calls of one principal at one time.
pub const MAX_CALLS_PER_PRINCIPAL: usize = 4;
/// The reads at the store at one time: the read pool of 4 connections, minus one in reserve.
pub const STORE_READS: usize = 3;
/// The reads of one principal at the store at one time: half of the pool. One page of the console
/// sends 2 calls at one time.
pub const STORE_READS_PER_PRINCIPAL: usize = 2;
/// The time limit of the IAM steps of one call together: the authentication, the authorization
/// and the node read. At a normal time these calls take much less. It is two times the default
/// limit of one IAM call (2 s), so one slow call ends at its own limit first. Several slow calls
/// end here, with the answer that IAM is not available.
pub const IAM_LIMIT: Duration = Duration::from_secs(4);
/// The longest wait for a place at the store.
pub const STORE_WAIT: Duration = Duration::from_secs(2);
/// The time limit of one read at the store. It is the worst case of the reader: 2 seconds for a
/// connection, 5 for the statements and 1 of margin. The reader ends each read at these limits by
/// itself. So this limit is a second guard, and with the reader of Postgres it does not end a read.
pub const READ_LIMIT: Duration = Duration::from_secs(8);
/// The longest time of one call.
pub const CALL_LIMIT: Duration = IAM_LIMIT.saturating_add(STORE_WAIT).saturating_add(READ_LIMIT);

/// The places of the calls that run.
pub struct ReadLimits {
    calls: Arc<Semaphore>,
    store: Arc<Semaphore>,
    /// No entry has both counts zero.
    principals: Mutex<HashMap<String, Principal>>,
    authentications: Mutex<Authentications>,
}

struct Principal {
    calls: usize,
    /// The reads of this principal that wait for the store or are at it.
    reads: usize,
    store: Arc<Semaphore>,
}

impl Default for Principal {
    fn default() -> Self {
        Self {
            calls: 0,
            reads: 0,
            store: Arc::new(Semaphore::new(STORE_READS_PER_PRINCIPAL)),
        }
    }
}

#[derive(Default)]
struct Authentications {
    all: usize,
    /// No entry has the count zero. `None`: a connection with no address.
    peers: HashMap<Option<IpAddr>, usize>,
}

/// One authentication that runs. The drop gives its place back.
pub struct AuthenticationPermit {
    limits: Arc<ReadLimits>,
    peer: Option<IpAddr>,
}

impl Drop for AuthenticationPermit {
    fn drop(&mut self) {
        let mut running = self.limits.authentications.lock().unwrap_or_else(PoisonError::into_inner);
        running.all -= 1;
        if let Some(count) = running.peers.get_mut(&self.peer) {
            *count -= 1;
            if *count == 0 {
                running.peers.remove(&self.peer);
            }
        }
    }
}

/// One place of the replica. The drop gives it back.
pub struct CallPermit {
    _place: OwnedSemaphorePermit,
}

/// One place of a principal. The drop gives it back.
pub struct PrincipalPermit {
    limits: Arc<ReadLimits>,
    principal_prn: String,
}

/// One place at the store. It goes with the read, not with the call.
pub struct StorePermit {
    _of_principal: OwnedSemaphorePermit,
    _of_replica: OwnedSemaphorePermit,
    _count: ReadCount,
}

/// Keeps the entry of a principal while one of its reads waits or runs.
struct ReadCount {
    limits: Arc<ReadLimits>,
    principal_prn: String,
}

impl Drop for ReadCount {
    fn drop(&mut self) {
        self.limits.forget(&self.principal_prn, |principal| principal.reads -= 1);
    }
}

impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            calls: Arc::new(Semaphore::new(MAX_CALLS)),
            store: Arc::new(Semaphore::new(STORE_READS)),
            principals: Mutex::default(),
            authentications: Mutex::default(),
        }
    }
}

impl ReadLimits {
    /// Before the authentication. `None`: the peer or the replica is at its limit.
    #[must_use]
    pub fn authentication(self: &Arc<Self>, peer: Option<IpAddr>) -> Option<AuthenticationPermit> {
        let mut running = self.authentications.lock().unwrap_or_else(PoisonError::into_inner);
        if running.all >= MAX_AUTHENTICATIONS || running.peers.get(&peer).is_some_and(|count| *count >= MAX_AUTHENTICATIONS_PER_PEER) {
            return None;
        }
        running.all += 1;
        *running.peers.entry(peer).or_insert(0) += 1;
        Some(AuthenticationPermit { limits: Arc::clone(self), peer })
    }

    /// After [`Self::principal`]. `None`: the replica is full.
    #[must_use]
    pub fn enter(self: &Arc<Self>) -> Option<CallPermit> {
        Arc::clone(&self.calls).try_acquire_owned().ok().map(|_place| CallPermit { _place })
    }

    /// After the authentication. `None`: this principal has each of its places.
    #[must_use]
    pub fn principal(self: &Arc<Self>, principal_prn: &str) -> Option<PrincipalPermit> {
        let mut principals = self.principals.lock().unwrap_or_else(PoisonError::into_inner);
        let principal = principals.entry(principal_prn.to_owned()).or_default();
        // A count at the limit is above zero, so a refusal leaves no new entry.
        if principal.calls >= MAX_CALLS_PER_PRINCIPAL {
            return None;
        }
        principal.calls += 1;
        Some(PrincipalPermit {
            limits: Arc::clone(self),
            principal_prn: principal_prn.to_owned(),
        })
    }

    /// Before the read. `None`: no place was free within [`STORE_WAIT`]. The place of the
    /// principal comes first, so the waits of one principal do not stand before other callers.
    pub async fn store(self: &Arc<Self>, principal_prn: &str) -> Option<StorePermit> {
        let (count, own) = {
            let mut principals = self.principals.lock().unwrap_or_else(PoisonError::into_inner);
            let principal = principals.entry(principal_prn.to_owned()).or_default();
            principal.reads += 1;
            let count = ReadCount {
                limits: Arc::clone(self),
                principal_prn: principal_prn.to_owned(),
            };
            (count, Arc::clone(&principal.store))
        };
        let places = async {
            let own = own.acquire_owned().await.ok()?;
            let all = Arc::clone(&self.store).acquire_owned().await.ok()?;
            Some((own, all))
        };
        let (_of_principal, _of_replica) = tokio::time::timeout(STORE_WAIT, places).await.ok()??;
        Some(StorePermit {
            _of_principal,
            _of_replica,
            _count: count,
        })
    }

    /// Takes one count of a principal back, and removes an entry with no count.
    fn forget(&self, principal_prn: &str, take: impl FnOnce(&mut Principal)) {
        let mut principals = self.principals.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(principal) = principals.get_mut(principal_prn) {
            take(principal);
            if principal.calls == 0 && principal.reads == 0 {
                principals.remove(principal_prn);
            }
        }
    }
}

impl Drop for PrincipalPermit {
    fn drop(&mut self) {
        self.limits.forget(&self.principal_prn, |principal| principal.calls -= 1);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn peer(n: u8) -> Option<IpAddr> {
        Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, n)))
    }

    #[test]
    fn a_peer_at_its_limit_leaves_the_places_of_another_peer() {
        let limits = Arc::new(ReadLimits::default());
        let mut held: Vec<_> = (0..MAX_AUTHENTICATIONS_PER_PEER).map(|_| limits.authentication(peer(1)).expect("a place")).collect();
        assert!(limits.authentication(peer(1)).is_none());
        assert!(limits.authentication(peer(2)).is_some());
        held.pop();
        assert!(limits.authentication(peer(1)).is_some());
    }

    #[test]
    fn the_replica_has_64_authentications() {
        let limits = Arc::new(ReadLimits::default());
        let mut held = Vec::new();
        for n in 0..4 {
            held.extend((0..MAX_AUTHENTICATIONS_PER_PEER).map(|_| limits.authentication(peer(n)).expect("a place")));
        }
        assert_eq!(held.len(), MAX_AUTHENTICATIONS);
        assert!(limits.authentication(peer(9)).is_none());
        drop(held);
        assert!(limits.authentications.lock().unwrap().peers.is_empty());
    }

    #[test]
    fn the_replica_has_32_places() {
        let limits = Arc::new(ReadLimits::default());
        let mut held: Vec<CallPermit> = (0..MAX_CALLS).map(|_| limits.enter().expect("a place")).collect();
        assert!(limits.enter().is_none());
        held.pop();
        assert!(limits.enter().is_some());
    }

    #[test]
    fn a_principal_has_4_places_and_another_one_has_its_own() {
        let limits = Arc::new(ReadLimits::default());
        let mut held: Vec<PrincipalPermit> = (0..MAX_CALLS_PER_PRINCIPAL).map(|_| limits.principal("a").expect("a place")).collect();
        assert!(limits.principal("a").is_none());
        assert!(limits.principal("b").is_some());
        held.pop();
        assert!(limits.principal("a").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn the_store_has_3_places_and_one_principal_has_2() {
        let limits = Arc::new(ReadLimits::default());
        let first = limits.store("a").await.expect("a place");
        let _second = limits.store("a").await.expect("a place");
        let started = tokio::time::Instant::now();
        assert!(limits.store("a").await.is_none(), "a third read of one principal");
        assert_eq!(started.elapsed(), STORE_WAIT);
        let _other = limits.store("b").await.expect("another principal");
        assert!(limits.store("c").await.is_none(), "a fourth read of the replica");
        // A read that waits gets the place of the read that ends.
        let waiting = tokio::spawn({
            let limits = Arc::clone(&limits);
            async move { limits.store("c").await.is_some() }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(first);
        assert!(waiting.await.unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn the_map_holds_no_principal_with_no_call_and_no_read() {
        let limits = Arc::new(ReadLimits::default());
        let permits = [limits.principal("a"), limits.principal("a"), limits.principal("b")];
        let read = limits.store("a").await.expect("a place");
        drop(permits);
        assert_eq!(limits.principals.lock().unwrap().len(), 1, "the read of a still runs");
        drop(read);
        assert!(limits.principals.lock().unwrap().is_empty());
    }
}
