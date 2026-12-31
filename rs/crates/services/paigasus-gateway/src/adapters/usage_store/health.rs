// SPDX-License-Identifier: Apache-2.0

//! What the writer and the background task know about the store (SMA-1148).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The store is up when the migration is done, the last ping was good and the last write did not
/// fail. A ping alone is not enough: a server can answer while each write fails.
#[derive(Debug)]
pub struct StoreHealth {
    migrated: AtomicBool,
    ping_ok: AtomicBool,
    write_ok: AtomicBool,
}

impl StoreHealth {
    /// Not migrated, no good ping, no failed write.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(StoreHealth {
            migrated: AtomicBool::new(false),
            ping_ok: AtomicBool::new(false),
            write_ok: AtomicBool::new(true),
        })
    }

    pub fn set_migrated(&self) {
        self.migrated.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn migrated(&self) -> bool {
        self.migrated.load(Ordering::SeqCst)
    }

    pub fn set_ping(&self, ok: bool) {
        self.ping_ok.store(ok, Ordering::SeqCst);
    }

    pub fn set_write(&self, ok: bool) {
        self.write_ok.store(ok, Ordering::SeqCst);
    }

    #[must_use]
    pub fn up(&self) -> bool {
        self.migrated() && self.ping_ok.load(Ordering::SeqCst) && self.write_ok.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_needs_all_three() {
        let health = StoreHealth::new();
        assert!(!health.up() && !health.migrated());
        health.set_ping(true);
        assert!(!health.up(), "not migrated");
        health.set_migrated();
        assert!(health.up());
        health.set_write(false);
        assert!(!health.up());
        health.set_write(true);
        health.set_ping(false);
        assert!(!health.up());
    }
}
