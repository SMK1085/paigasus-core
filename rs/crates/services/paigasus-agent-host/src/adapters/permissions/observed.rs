// SPDX-License-Identifier: Apache-2.0

//! The logs and the metric of the decision ports (SMA-793 spec §5.7).
//!
//! `ToolCallDecider` turns every port error into a Deny and drops the error on purpose: the core
//! crate has no tracing. These wrappers sit between the decider and the real adapters. Each one
//! writes one `error` line for a port error, with the run, the call index and the tool name. A line
//! never holds the arguments or the message texts. A failed record write also counts in
//! `agent_host_tool_decision_record_failures_total`. The decision itself does not change.

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host_core::permission::{
    AgentPolicySource, DecisionRecorder, PolicyLoadError, RecordError, ScreenCallError, ScreenResult, ToolCall, ToolCallDecider, ToolCallRecord, ToolCallScreen,
};
use paigasus_kernel::agent_policy::AgentPolicies;
use paigasus_observability::names;
use uuid::Uuid;

use crate::adapters::helikon::permissions::log_tool_name;

/// A policy source that logs each load error.
struct LoggedSource(Arc<dyn AgentPolicySource>);

#[async_trait]
impl AgentPolicySource for LoggedSource {
    async fn load(&self, org: Uuid) -> Result<Arc<AgentPolicies>, PolicyLoadError> {
        let result = self.0.load(org).await;
        if let Err(error) = &result {
            tracing::error!(%org, %error, "the agent policy load failed; the tool call is denied");
        }
        result
    }
}

/// A screen that logs each screen error.
struct LoggedScreen(Arc<dyn ToolCallScreen>);

#[async_trait]
impl ToolCallScreen for LoggedScreen {
    async fn screen(&self, call: &ToolCall) -> Result<ScreenResult, ScreenCallError> {
        let result = self.0.screen(call).await;
        if let Err(error) = &result {
            tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %log_tool_name(&call.tool), %error, "the tool-call screen failed; the tool call is denied");
        }
        result
    }
}

/// A recorder that logs and counts each failed write. It never writes again: one call is one
/// decision.
struct LoggedRecorder(Arc<dyn DecisionRecorder>);

#[async_trait]
impl DecisionRecorder for LoggedRecorder {
    async fn record(&self, call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError> {
        let result = self.0.record(call, record).await;
        if let Err(error) = &result {
            metrics::counter!(names::AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL).increment(1);
            tracing::error!(run = %call.run.uuid(), call_index = call.call_index, tool = %log_tool_name(&call.tool), %error, "the decision record write failed; the tool call is denied");
        }
        result
    }
}

/// The decider over the three ports, each wrapped so that its errors are logged, and the record
/// failures counted.
#[must_use]
pub fn observed_decider(source: Arc<dyn AgentPolicySource>, screen: Arc<dyn ToolCallScreen>, recorder: Arc<dyn DecisionRecorder>) -> ToolCallDecider {
    ToolCallDecider::new(Arc::new(LoggedSource(source)), Arc::new(LoggedScreen(screen)), Arc::new(LoggedRecorder(recorder)))
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder};
    use paigasus_agent_host_core::permission::{FinalDecision, NoDeferral, RiskTier, ScreenMessages};

    use super::*;

    /// A marker in the arguments and the messages. No log line may hold it.
    const MARKER: &str = "zq-secret-argument-marker";

    fn call(tier: RiskTier) -> ToolCall {
        let org = Uuid::from_u128(7);
        ToolCall {
            agent: AgentId::new(org, Uuid::from_u128(1)),
            principal: PrincipalId::from_uuid(Uuid::from_u128(2)),
            run: RunId::new(org, Uuid::from_u128(3)),
            thread: ThreadId::from_uuid(Uuid::from_u128(4)),
            turn: 1,
            call_index: 0,
            tool: "send_email".to_owned(),
            tier: Some(tier),
            args: serde_json::json!({"to": MARKER}),
            schema: None,
            messages: Arc::new(ScreenMessages {
                instructions: MARKER.to_owned(),
                first_user: MARKER.to_owned(),
                latest_user: MARKER.to_owned(),
            }),
        }
    }

    fn record_failures(snapshot: Vec<(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, DebugValue)>) -> Option<DebugValue> {
        snapshot
            .into_iter()
            .find_map(|(key, _, _, value)| (key.key().name() == names::AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL).then_some(value))
    }

    /// The carry of Task 11: the decider drops a port error, so the wrapper logs it at `error`,
    /// without the arguments, and counts a failed record write.
    #[tokio::test]
    async fn a_failed_record_is_logged_and_counted() {
        let (logs, _log_guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let metrics = DebuggingRecorder::new();
        let snapshotter = metrics.snapshotter();
        let _metrics_guard = metrics::set_default_local_recorder(&metrics);
        let decider = observed_decider(
            Arc::new(FixedPolicySource::default_set()),
            Arc::new(FixedScreen::clean()),
            Arc::new(MemoryRecorder::failing(RecordError::Timeout)),
        );
        let call = call(RiskTier::InternalWrite);
        let outcome = decider.commit(&call, decider.evaluate(&call, &NoDeferral).await).await;
        assert_eq!((outcome.decision, outcome.failed), (FinalDecision::Deny, true));
        let text = logs.text();
        assert!(text.contains("the decision record write failed"), "{text}");
        assert!(text.contains("the record publish timed out"), "{text}");
        assert!(!text.contains(MARKER), "{text}");
        assert_eq!(record_failures(snapshotter.snapshot().into_vec()), Some(DebugValue::Counter(1)));
    }

    #[tokio::test]
    async fn a_failed_load_and_a_failed_screen_are_logged() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let decider = observed_decider(
            Arc::new(FixedPolicySource::err(PolicyLoadError::Expired)),
            Arc::new(FixedScreen::clean()),
            Arc::new(MemoryRecorder::new()),
        );
        decider.evaluate(&call(RiskTier::InternalWrite), &NoDeferral).await;
        let decider = observed_decider(
            Arc::new(FixedPolicySource::default_set()),
            Arc::new(FixedScreen::err(ScreenCallError::Timeout)),
            Arc::new(MemoryRecorder::new()),
        );
        decider.evaluate(&call(RiskTier::ExternalWrite), &NoDeferral).await;
        let text = logs.text();
        assert!(text.contains("the agent policy load failed"), "{text}");
        assert!(text.contains("the cached policy set is expired"), "{text}");
        assert!(text.contains("the tool-call screen failed"), "{text}");
        assert!(!text.contains(MARKER), "{text}");
    }
}
