// SPDX-License-Identifier: Apache-2.0

//! The one agent call log that keeps its records. `tests/support/agent_calls.rs` includes this file too, because an
//! integration test cannot see a `cfg(test)` module of the crate. So the imports come from the parent module.

use std::sync::Mutex;

use super::{AgentCallLog, AgentCallRecord};

/// An agent call log that keeps each record.
#[derive(Default)]
pub struct MemoryAgentCallLog(Mutex<Vec<AgentCallRecord>>);

impl AgentCallLog for MemoryAgentCallLog {
    fn record(&self, record: AgentCallRecord) {
        self.0.lock().expect("not poisoned").push(record);
    }
}

impl MemoryAgentCallLog {
    pub fn records(&self) -> Vec<AgentCallRecord> {
        self.0.lock().expect("not poisoned").clone()
    }
}
