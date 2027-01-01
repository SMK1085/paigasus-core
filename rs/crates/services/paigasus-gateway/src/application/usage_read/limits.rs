// SPDX-License-Identifier: Apache-2.0

//! How many usage reads run at one time (SMA-1158): a limit for the replica and one for each
//! principal. One replica has few database connections, so a caller cannot take all of them for
//! long.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The calls of one replica at one time.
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
        }
    }
}

impl ReadLimits {
    /// Before the authentication. `None`: the replica is full.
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
