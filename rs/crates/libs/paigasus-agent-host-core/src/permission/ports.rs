// SPDX-License-Identifier: Apache-2.0

//! The ports of the tool-call decision (spec §5.6): the policy source, the screen and the
//! decision recorder. Adapters live in the agent host service.

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_kernel::agent_policy::AgentPolicies;
use uuid::Uuid;

use super::decider::ToolCallRecord;
use super::tier::RiskTier;
use crate::ids::{AgentId, PrincipalId, RunId, ThreadId};
pub use crate::screen::Severity;

/// The message inputs of a run that the screen reads (spec §5.5).
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenMessages {
    /// The agent's instructions.
    pub instructions: String,
    /// The first user turn. After a compaction, the summary.
    pub first_user: String,
    /// The latest user turn.
    pub latest_user: String,
}

impl std::fmt::Debug for ScreenMessages {
    // No message content in `Debug` output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenMessages").finish_non_exhaustive()
    }
}

/// One tool call of an agent, with the facts that the decision reads.
#[derive(Clone)]
pub struct ToolCall {
    /// The agent. Its org is the org of the decision.
    pub agent: AgentId,
    /// The inbox principal.
    pub principal: PrincipalId,
    /// The run.
    pub run: RunId,
    /// The thread.
    pub thread: ThreadId,
    /// The turn number.
    pub turn: i64,
    /// The index of the call in the run. It makes each record of a run unique.
    pub call_index: u64,
    /// The tool name.
    pub tool: String,
    /// The tier of the tool. `None`: the agent does not have the tool.
    pub tier: Option<RiskTier>,
    /// The tool arguments. Only the screen reads them. The record never holds them.
    pub args: serde_json::Value,
    /// The input schema of the tool, if the agent has the tool.
    pub schema: Option<Arc<serde_json::Value>>,
    /// The message inputs of the run.
    pub messages: Arc<ScreenMessages>,
}

impl std::fmt::Debug for ToolCall {
    // No arguments and no message content in `Debug` output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolCall")
            .field("agent", &self.agent)
            .field("principal", &self.principal)
            .field("run", &self.run)
            .field("thread", &self.thread)
            .field("turn", &self.turn)
            .field("call_index", &self.call_index)
            .field("tool", &self.tool)
            .field("tier", &self.tier)
            .finish_non_exhaustive()
    }
}

/// The detection state of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    /// The detectors ran.
    On,
    /// The detectors are off for the org. The decision then uses `screened = false`.
    Disabled,
}

/// One finding of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenFinding {
    /// The finding kind, for example `secret_in_args`.
    pub kind: String,
    /// The severity.
    pub severity: Severity,
    /// The detector that found it.
    pub detector: String,
}

/// The result of one screen call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenResult {
    /// The detection state.
    pub detection: Detection,
    /// The findings. The decision ignores them when detection is `Disabled`.
    pub findings: Vec<ScreenFinding>,
}

/// The standing of a principal in an org. Used by the principal checks (spec §5.10, §5.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrincipalStanding {
    /// The principal is a member of the org.
    pub in_org: bool,
    /// The principal is active.
    pub active: bool,
}

/// The policy source could not give a usable set. Every variant gives Deny.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PolicyLoadError {
    /// IAM refused the read. The default set must not apply.
    #[error("the policy read was denied")]
    Denied,
    /// IAM could not be reached.
    #[error("the policy source is unavailable: {0}")]
    Unavailable(String),
    /// The stored set is not valid.
    #[error("the policy set is not valid: {0}")]
    Invalid(String),
    /// The cache entry is older than the maximum age.
    #[error("the cached policy set is expired")]
    Expired,
}

/// The screen call failed. Every variant gives Deny.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ScreenCallError {
    /// The gateway could not be reached.
    #[error("the screen is unavailable: {0}")]
    Unavailable(String),
    /// The gateway refused the call with this HTTP status.
    #[error("the screen refused the call: status {0}")]
    Refused(u16),
    /// The call did not complete in time.
    #[error("the screen call timed out")]
    Timeout,
    /// The response could not be decoded.
    #[error("the screen response could not be decoded: {0}")]
    Decode(String),
}

/// The decision record could not be written. Every variant gives Deny.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The publish failed.
    #[error("the record publish failed: {0}")]
    Publish(String),
    /// The stream sent no acknowledgement.
    #[error("the record publish got no acknowledgement")]
    NoAck,
    /// The publish did not complete in time.
    #[error("the record publish timed out")]
    Timeout,
}

/// The compiled agent policy set of an org, or the default set when the org has none (§5.3).
#[async_trait]
pub trait AgentPolicySource: Send + Sync {
    /// Load the set of the org.
    async fn load(&self, org: Uuid) -> Result<Arc<AgentPolicies>, PolicyLoadError>;
}

/// The gateway screen of one tool call.
#[async_trait]
pub trait ToolCallScreen: Send + Sync {
    /// Screen one call.
    async fn screen(&self, call: &ToolCall) -> Result<ScreenResult, ScreenCallError>;
}

/// The writer of the decision record (spec §5.8).
#[async_trait]
pub trait DecisionRecorder: Send + Sync {
    /// Write the record of one call. The decision applies only after this returns `Ok`.
    async fn record(&self, call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError>;
}
