// SPDX-License-Identifier: Apache-2.0

//! Where the agent call records of a test gateway go (SMA-1044).

use std::sync::Arc;

use paigasus_gateway::adapters::agent_call_log::TracingAgentCallLog;
use paigasus_gateway::application::agent_call::AgentCallRecorder;
use paigasus_gateway::domain::agent_call::{AgentCallLog, AgentCallRecord};
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::limits::SystemClock;

#[path = "../../src/test_support/memory_agent_call_log.rs"]
mod memory_agent_call_log;

pub use memory_agent_call_log::MemoryAgentCallLog;

/// The log that the recorder of the gateway writes to.
#[derive(Default)]
pub enum Calls {
    /// `TestGateway::calls` keeps the records.
    #[default]
    Memory,
    /// The log lines of a gateway with the record path off.
    Tracing,
    Port(Arc<dyn AgentCallLog>),
    /// A recorder that the test built, for example with `build_agent_calls`.
    Recorder(Arc<AgentCallRecorder>),
}

impl Calls {
    /// The recorder of the gateway. `memory` gets the records of [`Calls::Memory`] only.
    pub fn recorder(self, memory: &Arc<MemoryAgentCallLog>) -> Arc<AgentCallRecorder> {
        let log: Arc<dyn AgentCallLog> = match self {
            Self::Memory => memory.clone(),
            Self::Tracing => Arc::new(TracingAgentCallLog),
            Self::Port(log) => log,
            Self::Recorder(recorder) => return recorder,
        };
        Arc::new(AgentCallRecorder::new(log, Arc::new(SystemClock), Arc::new(OsEntropy)))
    }
}
