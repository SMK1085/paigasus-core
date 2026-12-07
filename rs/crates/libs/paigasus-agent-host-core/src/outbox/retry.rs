// SPDX-License-Identifier: Apache-2.0

//! The back-off of the outbox. It wraps the shared `RetryPolicy` with the outbox cap.

use std::time::Duration;

use crate::retry::{Jitter, RetryPolicy};

/// The longest delay between two attempts.
pub const BACKOFF_CAP: Duration = Duration::from_secs(3600);

/// The delay before attempt number `attempts`: `base * 2^(attempts-1)`, capped at `BACKOFF_CAP`.
/// An `attempts` of 0 counts as 1. There is no jitter.
pub fn backoff(base: Duration, attempts: u32) -> Duration {
    RetryPolicy { base, max: BACKOFF_CAP }.delay(attempts, Jitter::new(1.0), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        let b = Duration::from_secs(30);
        assert_eq!(backoff(b, 1), Duration::from_secs(30));
        assert_eq!(backoff(b, 2), Duration::from_secs(60));
        assert_eq!(backoff(b, 8), Duration::from_secs(3600)); // 30 * 128 = 3840 > cap
        assert_eq!(backoff(b, 10_000), Duration::from_secs(3600)); // no overflow
        assert_eq!(backoff(b, 0), Duration::from_secs(30)); // 0 is treated as 1
    }
}
