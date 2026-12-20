// SPDX-License-Identifier: Apache-2.0

//! An in-memory memory store for the tests of the operator API that do not read memory.

use std::sync::Arc;

use paigasus_agent_host::application::operator::OperatorMemory;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::memory::fake::InMemoryMemoryStore;

/// An empty store and the default caps.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn operator_memory() -> OperatorMemory {
    OperatorMemory {
        store: Arc::new(InMemoryMemoryStore::default()),
        caps: MemoryCaps::default(),
    }
}
