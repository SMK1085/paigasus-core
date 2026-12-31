// SPDX-License-Identifier: Apache-2.0

//! What the writer and the background task know about the store (SMA-1148).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use metrics::{counter, gauge};
use paigasus_observability::names;

/// The store is up when the migration is done, the last ping was good and the last write of records
/// did not fail. A ping alone is not enough: a server can answer while each write fails.
///
/// Each change sets the gauge `gateway_usage_store_up` and writes one log line when `up` changes.
#[derive(Debug)]
pub struct StoreHealth {
    migrated: AtomicBool,
    ping_ok: AtomicBool,
    write_ok: AtomicBool,
    last_up: AtomicBool,
}

impl StoreHealth {
    /// Not migrated, no good ping, no failed write.
    #[must_use]
    pub fn new() -> Arc<Self> {
        let health = StoreHealth {
            migrated: AtomicBool::new(false),
            ping_ok: AtomicBool::new(false),
            write_ok: AtomicBool::new(true),
            last_up: AtomicBool::new(false),
        };
        health.publish();
        // Zero, so that the first blocked tick shows as an increase.
        counter!(names::GATEWAY_USAGE_RETENTION_BLOCKED_TOTAL).increment(0);
        Arc::new(health)
    }

    pub fn set_migrated(&self) {
        self.migrated.store(true, Ordering::SeqCst);
        self.publish();
    }

    /// A statement met a table that does not exist: the database lost its tables, for example after a
    /// drop and a new create, or a failover to an empty server. The task then runs the start again, and
    /// the writer holds its batch until the start is done.
    pub fn lose_tables(&self) {
        if self.migrated.swap(false, Ordering::SeqCst) {
            tracing::warn!("a table of the usage store does not exist; the gateway runs the migration again");
        }
        self.publish();
    }

    #[must_use]
    pub fn migrated(&self) -> bool {
        self.migrated.load(Ordering::SeqCst)
    }

    pub fn set_ping(&self, ok: bool) {
        self.ping_ok.store(ok, Ordering::SeqCst);
        self.publish();
    }

    pub fn set_write(&self, ok: bool) {
        self.write_ok.store(ok, Ordering::SeqCst);
        self.publish();
    }

    #[must_use]
    pub fn up(&self) -> bool {
        self.migrated() && self.ping_ok.load(Ordering::SeqCst) && self.write_ok.load(Ordering::SeqCst)
    }

    fn publish(&self) {
        let up = self.up();
        gauge!(names::GATEWAY_USAGE_STORE_UP).set(if up { 1.0 } else { 0.0 });
        if self.last_up.swap(up, Ordering::SeqCst) != up {
            if up {
                tracing::info!("the usage store is up");
            } else {
                tracing::warn!("the usage store is down; the usage records wait in the queue");
            }
        }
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
        health.set_ping(true);
        health.lose_tables();
        assert!(!health.up() && !health.migrated());
        health.set_migrated();
        assert!(health.up(), "a new migration clears the loss");
    }
}
