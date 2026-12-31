// SPDX-License-Identifier: Apache-2.0

//! A memory sink for the usage capture tests (SMA-1122).

use std::sync::{Arc, Mutex};

use paigasus_gateway::application::request_meter::UsageCapture;
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::usage::{UsageRecord, UsageSink};

use super::limits::{FixedClock, NOON, at};

/// Keeps each record.
#[derive(Default)]
pub struct MemorySink(Mutex<Vec<UsageRecord>>);

impl UsageSink for MemorySink {
    fn record(&self, record: UsageRecord) {
        self.0.lock().expect("not poisoned").push(record);
    }
}

impl MemorySink {
    pub fn records(&self) -> Vec<UsageRecord> {
        self.0.lock().expect("not poisoned").clone()
    }
}

/// A capture that writes to `sink`, with a clock fixed at `NOON`.
pub fn capture(sink: &Arc<MemorySink>) -> Arc<UsageCapture> {
    Arc::new(UsageCapture {
        sink: sink.clone(),
        clock: Arc::new(FixedClock(at(NOON))),
        entropy: Arc::new(OsEntropy),
    })
}
