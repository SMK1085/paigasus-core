// SPDX-License-Identifier: Apache-2.0

//! How many usage reads run at one time (SMA-1158). A call goes through two bounds in order:
//!
//! 1. The authentications. A call has no proven caller yet. At the limit, a new call ends the
//!    oldest one, so a client with no valid credential cannot keep others out.
//! 2. The reads. Only an authenticated caller takes a place of its principal, and then a place of
//!    the replica. One replica has few database connections, so a caller cannot take all of them.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

/// The authentications of one replica at one time, and so the most IAM calls that callers with no
/// proven identity have in flight. It is half of [`MAX_CALLS`]: an authentication takes
/// milliseconds, and a read can take seconds.
pub const MAX_AUTHENTICATIONS: usize = 16;
/// The reads of authenticated callers in one replica at one time.
pub const MAX_CALLS: usize = 32;
/// The calls of one principal at one time.
pub const MAX_CALLS_PER_PRINCIPAL: usize = 4;
/// The time limit of one call, for IAM and for the database together. One read takes at most 8
/// seconds (2 for a connection, 5 for the statements, 1 of margin), so a read that starts within one
/// second still gives its own typed answer. It is below the 10 seconds of the console.
pub const CALL_LIMIT: Duration = Duration::from_secs(9);

/// The places of the calls that run.
pub struct ReadLimits {
    calls: Arc<Semaphore>,
    /// No entry has the count zero.
    principals: Mutex<HashMap<String, usize>>,
    authentications: Mutex<Authentications>,
}

/// The authentications that run, the oldest first. The drop of a sender ends its call.
#[derive(Default)]
struct Authentications {
    next: u64,
    running: VecDeque<(u64, oneshot::Sender<()>)>,
}

/// One authentication that runs. The drop gives its place back.
pub struct AuthenticationPermit {
    limits: Arc<ReadLimits>,
    id: u64,
}

impl Drop for AuthenticationPermit {
    fn drop(&mut self) {
        let mut all = self.limits.authentications.lock().unwrap_or_else(PoisonError::into_inner);
        all.running.retain(|(id, _)| *id != self.id);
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

impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            calls: Arc::new(Semaphore::new(MAX_CALLS)),
            principals: Mutex::default(),
            authentications: Mutex::default(),
        }
    }
}

impl ReadLimits {
    /// Before the authentication. It always gives a place. The receiver ends when a later call
    /// needs the place, and then this call must stop.
    #[must_use]
    pub fn authentication(self: &Arc<Self>) -> (AuthenticationPermit, oneshot::Receiver<()>) {
        let (ended, receiver) = oneshot::channel();
        let mut all = self.authentications.lock().unwrap_or_else(PoisonError::into_inner);
        if all.running.len() >= MAX_AUTHENTICATIONS {
            drop(all.running.pop_front());
        }
        let id = all.next;
        all.next = all.next.wrapping_add(1);
        all.running.push_back((id, ended));
        (AuthenticationPermit { limits: Arc::clone(self), id }, receiver)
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
        let calls = principals.entry(principal_prn.to_owned()).or_insert(0);
        // A count at the limit is above zero, so a refusal leaves no new entry.
        if *calls >= MAX_CALLS_PER_PRINCIPAL {
            return None;
        }
        *calls += 1;
        Some(PrincipalPermit {
            limits: Arc::clone(self),
            principal_prn: principal_prn.to_owned(),
        })
    }
}

impl Drop for PrincipalPermit {
    fn drop(&mut self) {
        let mut principals = self.limits.principals.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(calls) = principals.get_mut(&self.principal_prn) {
            *calls -= 1;
            if *calls == 0 {
                principals.remove(&self.principal_prn);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_authentication_ends_the_oldest_one_at_the_limit() {
        let limits = Arc::new(ReadLimits::default());
        let mut held: Vec<_> = (0..MAX_AUTHENTICATIONS).map(|_| limits.authentication()).collect();
        assert!(held.iter_mut().all(|(_, ended)| ended.try_recv() == Err(oneshot::error::TryRecvError::Empty)));
        let (_place, mut newest) = limits.authentication();
        assert_eq!(held[0].1.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        assert_eq!(held[1].1.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert_eq!(newest.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        drop(held);
        assert_eq!(limits.authentications.lock().unwrap().running.len(), 1);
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

    #[test]
    fn the_map_holds_no_principal_with_no_call() {
        let limits = Arc::new(ReadLimits::default());
        let permits = [limits.principal("a"), limits.principal("a"), limits.principal("b")];
        drop(permits);
        assert!(limits.principals.lock().unwrap().is_empty());
    }
}
