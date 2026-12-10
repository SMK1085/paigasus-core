// SPDX-License-Identifier: Apache-2.0

//! The rate limit of the warns (SMA-856 D17, SMA-857 D7, SMA-729). One limiter lets one warn
//! through per key in each window and counts the others. Three users share it. The webhook
//! adapter keys on the provider and the reason, with a 10 s window. The judge keys on the
//! failure, with a 60 s window. The limits service keys on the endpoint, with a 10 s window. The
//! time is an input, so a test needs no clock.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// Lets one warn through per key in each window and counts the warns that it holds back.
pub(crate) struct WarnLimiter<K> {
    window: Duration,
    state: Mutex<HashMap<K, (Instant, u64)>>,
}

impl<K: Eq + Hash> WarnLimiter<K> {
    /// A limiter with this window.
    pub(crate) fn new(window: Duration) -> Self {
        Self {
            window,
            state: Mutex::new(HashMap::new()),
        }
    }

    /// `Some(suppressed)` when the caller may warn now, with the number of warns that the limiter
    /// held back for this key since the last one. `None` when the warn is held back.
    pub(crate) fn admit(&self, key: K, now: Instant) -> Option<u64> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match state.get_mut(&key) {
            None => {
                state.insert(key, (now, 0));
                Some(0)
            }
            Some((last, suppressed)) if now.saturating_duration_since(*last) >= self.window => {
                let held = *suppressed;
                *last = now;
                *suppressed = 0;
                Some(held)
            }
            Some((_, suppressed)) => {
                *suppressed = suppressed.saturating_add(1);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_a_parameter_and_each_key_has_its_own() {
        let limiter = WarnLimiter::new(Duration::from_secs(60));
        let t0 = Instant::now();
        let s = Duration::from_secs;
        assert_eq!(limiter.admit("timeout", t0), Some(0));
        assert_eq!(limiter.admit("timeout", t0 + s(10)), None, "a 10 s window would let this one through");
        assert_eq!(limiter.admit("timeout", t0 + s(59)), None);
        assert_eq!(limiter.admit("shape", t0 + s(1)), Some(0), "another key has its own window");
        assert_eq!(limiter.admit("timeout", t0 + s(60)), Some(2));
        assert_eq!(limiter.admit("timeout", t0 + s(61)), None);
    }

    #[test]
    fn the_suppressed_count_saturates() {
        let limiter = WarnLimiter::new(Duration::from_secs(10));
        let t0 = Instant::now();
        assert_eq!(limiter.admit("k", t0), Some(0));
        limiter.state.lock().expect("not poisoned").get_mut(&"k").expect("present").1 = u64::MAX;
        assert_eq!(limiter.admit("k", t0), None, "held back, and no overflow panic");
        assert_eq!(limiter.admit("k", t0 + Duration::from_secs(10)), Some(u64::MAX));
    }
}
