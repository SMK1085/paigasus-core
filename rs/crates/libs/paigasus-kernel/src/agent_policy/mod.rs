// SPDX-License-Identifier: Apache-2.0
//! The agent tool-call decision (SMA-793, spec § 5.2). Feature `tool-policy`.
//!
//! Plain Cedar policies in the namespace `Pgs::Agents` decide one call of an unattended agent.
//! Two actions give three results: `InvokeTool` permits or denies, and `InvokeToolUnattended`
//! tells if the call needs no human approval. Pure functions only: no I/O, no clock.

mod compile;
mod decide;
mod default;
mod schema;

pub use compile::{AgentCompileError, AgentLoadError, AgentPolicies, CompiledAgentPolicies, compile};
pub use decide::{ActionOutcome, AgentCall, AgentDecision, AgentVerdict, decide_agent_call};
pub use default::DEFAULT_AGENT_POLICY;
pub use schema::{AGENT_SCHEMA_REVISION, AGENT_SCHEMA_SRC};
