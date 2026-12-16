// SPDX-License-Identifier: Apache-2.0

//! The permission check of each agent tool call (SMA-793, spec §5.1 and §5.5 to §5.8).
//!
//! `ToolCallDecider` turns one tool call into Allow, Deny or Defer. It reads the org's agent
//! policy set, screens every high-risk call and writes a decision record before it returns the
//! decision. Every failure gives Deny (A2). This module has no Helikon type.

mod decider;
mod ports;
mod reasons;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
mod tier;

pub use decider::{Basis, Evaluation, FinalDecision, Outcome, ScreenRecord, ToolCallDecider, ToolCallRecord, outcome_from_verdict};
pub use ports::{
    AgentPolicySource, DecisionRecorder, DeferGate, Detection, GateVerdict, NoDeferral, PolicyLoadError, PrincipalKind, PrincipalStanding, RecordError, ScreenCallError, ScreenFinding, ScreenMessages,
    ScreenResult, Severity, ToolCall, ToolCallScreen,
};
pub use reasons::{
    APPROVAL_LIMIT, APPROVAL_NEEDED, APPROVAL_NO_APPROVER, APPROVAL_NO_CHANNEL, APPROVAL_UNHASHABLE, CHECK_FAILED, POLICY_DENIED, TOOL_NOT_AVAILABLE, UNSAFE_CALL, code, deny_reason_for_finding,
};
pub use tier::RiskTier;
