// SPDX-License-Identifier: Apache-2.0

//! The agent definition and the resolved agent.

use crate::context::ContextPolicy;
use crate::ids::{AgentId, PrincipalId};

/// The stored definition of an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinition {
    pub id: AgentId,
    pub name: String,
    pub model_id: String,
    pub instructions: String,
    pub tool_names: Vec<String>,
    /// The context policy: prompt caching and the overhead budget.
    pub context: ContextPolicy,
}

/// An agent definition together with the principal that the agent acts as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub definition: AgentDefinition,
    pub principal: PrincipalId,
    /// The principal has an enabled delivery channel. Without one, `send_message` queues nothing.
    pub has_delivery_channel: bool,
}
