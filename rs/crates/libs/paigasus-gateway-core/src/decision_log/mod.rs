// SPDX-License-Identifier: Apache-2.0
//! The domain record of one applied tool decision (SMA-755 § 5.1) and the builders that make it
//! from the report entries (§ 5.4). Pure: no I/O, no clock and no entropy. The caller passes the
//! ids, the time and the sequence in through [`RecordHeader`].

mod agent;
mod build;
mod digest;
mod record;
pub mod replay_schema;
pub mod trace;

pub use agent::{
    AGENT_ITEM_MAX_BYTES, AGENT_MAX_FINDINGS, AGENT_MAX_POLICY_IDS, AGENT_PROBE_SUBJECT, AGENT_SUBJECT_SUFFIX, AGENT_TOOL_MAX_BYTES, AgentActionRecord, AgentDecisionRecord, AgentMapError,
    AgentRecordBasis, AgentRecordDecision, AgentScreenState, agent_subject, from_agent_event, to_agent_event,
};
pub use build::{MAX_FIELD_BYTES, build_refusal, build_request, build_response, build_screen, cap, response_org};
pub use digest::{DigestKey, MIN_KEY_BYTES};
pub use record::{
    AppliedEffect, ArgumentDigest, CallFacts, CedarDetail, DecisionDetail, DecisionRecord, FindingRecord, Prevention, RecordBasis, RecordHeader, RecordedAction, ReportedCall, Side, ToolRef,
    derive_max_severity, records_of,
};
