// SPDX-License-Identifier: Apache-2.0

//! `ToolCallDecider`: the steps for each tool call (spec §5.7).
//!
//! `evaluate` does steps 1 to 4: the tool check, the tier, the policy load, the screen and
//! `decide_agent_call`. `commit` does step 5: it writes the record, and only after the write
//! succeeds it returns the decision. Every failure gives Deny with "the permission check failed"
//! (A2). No error path gives Allow or Defer.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::Arc;

use paigasus_kernel::agent_policy::{AgentCall, AgentDecision, AgentVerdict, decide_agent_call};
use paigasus_kernel::to_cedar_uid;

use super::ports::{AgentPolicySource, DecisionRecorder, Detection, ScreenFinding, Severity, ToolCall, ToolCallScreen};
use super::reasons::{APPROVAL_NEEDED, CHECK_FAILED, POLICY_DENIED, TOOL_NOT_AVAILABLE, UNSAFE_CALL, code, finding_text};
use super::tier::RiskTier;

/// The final decision for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalDecision {
    /// The tool may run.
    Allow,
    /// The tool must not run.
    Deny,
    /// The call needs a human approval. Until SMA-795, the caller maps it to a deny text.
    Defer,
}

/// What the decision is based on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The agent policy set decided.
    Policy,
    /// The agent does not have the tool.
    ToolUnavailable,
    /// The decision path failed.
    Failure,
}

/// The screen state of the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenRecord {
    /// The tier is not high risk, or the decision did not reach the screen (a tool that is not
    /// available, a policy load error).
    NotNeeded,
    /// The screen ran with detection on, with these findings.
    On(Vec<ScreenFinding>),
    /// The screen ran with detection off for the org.
    Disabled,
    /// The call needed the screen and it did not finish: a screen error, or the decision deadline
    /// or a panic of the evaluation of a high-risk call. The call is denied (A2).
    Failed,
}

/// The decision facts that go into the decision record. It never holds the raw arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallRecord {
    /// The final decision.
    pub decision: FinalDecision,
    /// What the decision is based on.
    pub basis: Basis,
    /// The policy verdict. `None` when no policy decided.
    pub verdict: Option<AgentVerdict>,
    /// The screen state.
    pub screen: ScreenRecord,
    /// The row of the deny-reason table (`super::code`), not the text.
    pub reason_code: &'static str,
}

/// The result of steps 1 to 4: the record and the reason text. Only `commit` turns it into an
/// outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    record: ToolCallRecord,
    reason: Option<&'static str>,
}

impl Evaluation {
    /// A failure of the decision path before the screen: Deny with "the permission check failed".
    /// For the deadline or a panic use [`Evaluation::interrupted`].
    #[must_use]
    pub fn failure() -> Self {
        Self::failed(ScreenRecord::NotNeeded)
    }

    /// A failure that ended the evaluation from outside: the decision deadline or a panic. The
    /// host cannot know how far the screen got. A high-risk call needed the screen and has no
    /// result of it, so the record says `Failed`. A lower tier never needed it.
    #[must_use]
    pub fn interrupted(tier: Option<RiskTier>) -> Self {
        Self::failed(if tier.is_some_and(RiskTier::is_high_risk) {
            ScreenRecord::Failed
        } else {
            ScreenRecord::NotNeeded
        })
    }

    /// A failure that keeps the screen state that the decision reached.
    fn failed(screen: ScreenRecord) -> Self {
        Self::deny(Basis::Failure, screen, CHECK_FAILED, code::CHECK_FAILED)
    }

    /// The agent does not have the tool.
    fn tool_unavailable() -> Self {
        Self::deny(Basis::ToolUnavailable, ScreenRecord::NotNeeded, TOOL_NOT_AVAILABLE, code::TOOL_UNAVAILABLE)
    }

    /// A Deny with no policy verdict.
    fn deny(basis: Basis, screen: ScreenRecord, reason: &'static str, reason_code: &'static str) -> Self {
        Self {
            record: ToolCallRecord {
                decision: FinalDecision::Deny,
                basis,
                verdict: None,
                screen,
                reason_code,
            },
            reason: Some(reason),
        }
    }

    /// The record that `commit` writes.
    #[must_use]
    pub fn record(&self) -> &ToolCallRecord {
        &self.record
    }

    /// The reason text. `Some` for Deny and Defer.
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        self.reason
    }
}

/// The decision that the caller applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The decision.
    pub decision: FinalDecision,
    /// The fixed reason text. `Some` for Deny and Defer.
    pub reason: Option<&'static str>,
    /// True for a failure of the decision path: a policy load error, a screen error, a failed
    /// verdict, a record error or an expired deadline. The decision is then Deny. A policy Deny
    /// and a tool that is not available are not failures.
    pub failed: bool,
}

/// Map a policy verdict and the screen state to an evaluation. Pure.
///
/// A verdict with `failed` gives Deny with basis `Failure`. A Deny of `InvokeTool` takes its text
/// from the finding table when a finding is at or above `high`, else the policy text.
#[must_use]
pub fn outcome_from_verdict(verdict: AgentVerdict, screen: ScreenRecord) -> Evaluation {
    if verdict.failed {
        return Evaluation::failed(screen);
    }
    let (decision, reason, reason_code) = match verdict.decision {
        AgentDecision::Allow => (FinalDecision::Allow, None, code::ALLOW),
        AgentDecision::Defer => (FinalDecision::Defer, Some(APPROVAL_NEEDED), code::APPROVAL_NEEDED),
        AgentDecision::Deny => {
            let (reason, reason_code) = deny_reason(&screen);
            (FinalDecision::Deny, Some(reason), reason_code)
        }
    };
    Evaluation {
        record: ToolCallRecord {
            decision,
            basis: Basis::Policy,
            verdict: Some(verdict),
            screen,
            reason_code,
        },
        reason,
    }
}

/// The text and the code of a policy Deny. The first finding at or above `high`, by severity
/// (high first) and then by kind, selects the text. With no such finding, the policy text.
fn deny_reason(screen: &ScreenRecord) -> (&'static str, &'static str) {
    let ScreenRecord::On(findings) = screen else {
        return (POLICY_DENIED, code::POLICY);
    };
    let first = findings.iter().filter(|f| f.severity >= Severity::High).min_by_key(|f| (Reverse(f.severity), f.kind.as_str()));
    match first.map(|f| finding_text(&f.kind)) {
        None => (POLICY_DENIED, code::POLICY),
        Some(Some(text)) => (text, code::FINDING),
        Some(None) => (UNSAFE_CALL, code::FINDING_UNKNOWN),
    }
}

/// The policy facts of the screen state: the finding kinds, `max_severity` and `screened`.
fn screen_facts(screen: &ScreenRecord) -> (BTreeSet<String>, i64, bool) {
    match screen {
        ScreenRecord::On(findings) => {
            let kinds = findings.iter().map(|f| f.kind.clone()).collect();
            let max = findings.iter().map(|f| f.severity.as_long()).max().unwrap_or(-1);
            (kinds, max, true)
        }
        ScreenRecord::NotNeeded | ScreenRecord::Disabled | ScreenRecord::Failed => (BTreeSet::new(), -1, false),
    }
}

/// The domain service that decides each tool call. It holds the three ports.
#[derive(Clone)]
pub struct ToolCallDecider {
    source: Arc<dyn AgentPolicySource>,
    screen: Arc<dyn ToolCallScreen>,
    recorder: Arc<dyn DecisionRecorder>,
}

impl ToolCallDecider {
    /// Make a decider.
    #[must_use]
    pub fn new(source: Arc<dyn AgentPolicySource>, screen: Arc<dyn ToolCallScreen>, recorder: Arc<dyn DecisionRecorder>) -> Self {
        Self { source, screen, recorder }
    }

    /// Steps 1 to 4 of §5.7. Every error gives a failure evaluation.
    pub async fn evaluate(&self, call: &ToolCall) -> Evaluation {
        // Steps 1 and 2: the tool and its tier. No policy load for a tool the agent does not have.
        let Some(tier) = call.tier else {
            return Evaluation::tool_unavailable();
        };
        // Step 3: the org's set. An error never selects the default set.
        let org = call.agent.org();
        let Ok(policies) = self.source.load(org).await else {
            return Evaluation::failure();
        };
        // Step 4: screen every high-risk call, then decide.
        let screen = if tier.is_high_risk() {
            match self.screen.screen(call).await {
                Ok(result) => match result.detection {
                    Detection::On => ScreenRecord::On(result.findings),
                    Detection::Disabled => ScreenRecord::Disabled,
                },
                Err(_) => return Evaluation::failed(ScreenRecord::Failed),
            }
        } else {
            ScreenRecord::NotNeeded
        };
        let (findings, max_severity, screened) = screen_facts(&screen);
        let agent_call = AgentCall {
            principal: to_cedar_uid(call.principal.as_prn()),
            org,
            agent: call.agent.as_prn().canonical(),
            tool: call.tool.clone(),
            tool_risk: tier.as_wire().to_owned(),
            findings,
            max_severity,
            screened,
            thread: call.thread.uuid().as_hyphenated().to_string(),
            turn: call.turn,
        };
        outcome_from_verdict(decide_agent_call(&agent_call, &policies), screen)
    }

    /// Step 5 of §5.7: write the record, then return the decision. A failed write gives Deny with
    /// "the permission check failed". The caller logs and counts that failure.
    pub async fn commit(&self, call: &ToolCall, evaluation: Evaluation) -> Outcome {
        match self.recorder.record(call, &evaluation.record).await {
            Ok(()) => Outcome {
                decision: evaluation.record.decision,
                reason: evaluation.reason,
                failed: evaluation.record.basis == Basis::Failure,
            },
            Err(_) => Outcome {
                decision: FinalDecision::Deny,
                reason: Some(CHECK_FAILED),
                failed: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use paigasus_kernel::agent_policy::{ActionOutcome, AgentDecision, AgentVerdict};
    use uuid::Uuid;

    use super::*;
    use crate::ids::{AgentId, PrincipalId, RunId, ThreadId};
    use crate::permission::ports::{Detection, PolicyLoadError, RecordError, ScreenCallError, ScreenMessages, ScreenResult, Severity};
    use crate::permission::reasons::{APPROVAL_NEEDED, CHECK_FAILED, POLICY_DENIED, TOOL_NOT_AVAILABLE, UNSAFE_CALL, code, deny_reason_for_finding};
    use crate::permission::testing::{FixedPolicySource, FixedScreen, MemoryRecorder, policies};
    use crate::permission::tier::RiskTier;

    const ORG: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00aa);

    const SECRET_TEXT: &str = "the arguments seem to contain a secret; remove it and try again";
    const INJECTION_TEXT: &str = "the arguments seem to contain instructions for the model; remove them and try again";
    const INVALID_ARGS_TEXT: &str = "the arguments do not match the tool schema; fix them and try again";

    /// A tenant set that permits `InvokeTool` only after a screen with detection on.
    const SCREENED_ONLY: &str = r#"@id("tenant-screened-only")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.screened };

@id("tenant-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource);
"#;

    fn call(tier: Option<RiskTier>, index: u64) -> ToolCall {
        ToolCall {
            agent: AgentId::new(ORG, Uuid::from_u128(1)),
            principal: PrincipalId::from_uuid(Uuid::from_u128(2)),
            run: RunId::new(ORG, Uuid::from_u128(3)),
            thread: ThreadId::from_uuid(Uuid::from_u128(4)),
            turn: 1,
            call_index: index,
            tool: "send_email".to_owned(),
            tier,
            args: serde_json::json!({"to": "someone"}),
            schema: None,
            messages: Arc::new(ScreenMessages {
                instructions: "be helpful".to_owned(),
                first_user: "hello".to_owned(),
                latest_user: "send it".to_owned(),
            }),
        }
    }

    fn finding(kind: &str, severity: Severity, detector: &str) -> ScreenFinding {
        ScreenFinding {
            kind: kind.to_owned(),
            severity,
            detector: detector.to_owned(),
        }
    }

    fn on(findings: Vec<ScreenFinding>) -> FixedScreen {
        FixedScreen::ok(ScreenResult { detection: Detection::On, findings })
    }

    struct Rig {
        source: Arc<FixedPolicySource>,
        screen: Arc<FixedScreen>,
        recorder: Arc<MemoryRecorder>,
        decider: ToolCallDecider,
    }

    fn rig(source: FixedPolicySource, screen: FixedScreen, recorder: MemoryRecorder) -> Rig {
        let source = Arc::new(source);
        let screen = Arc::new(screen);
        let recorder = Arc::new(recorder);
        let decider = ToolCallDecider::new(source.clone(), screen.clone(), recorder.clone());
        Rig { source, screen, recorder, decider }
    }

    impl Rig {
        async fn decide(&self, call: &ToolCall) -> Outcome {
            let evaluation = self.decider.evaluate(call).await;
            self.decider.commit(call, evaluation).await
        }
    }

    /// A Deny that is not a failure: a policy Deny or a tool that is not available.
    fn denied(reason: &'static str) -> Outcome {
        Outcome {
            decision: FinalDecision::Deny,
            reason: Some(reason),
            failed: false,
        }
    }

    /// A failure of the decision path.
    fn check_failed() -> Outcome {
        Outcome {
            decision: FinalDecision::Deny,
            reason: Some(CHECK_FAILED),
            failed: true,
        }
    }

    fn all_load_errors() -> Vec<PolicyLoadError> {
        vec![
            PolicyLoadError::Denied,
            PolicyLoadError::Unavailable("iam down".to_owned()),
            PolicyLoadError::Invalid("bad set".to_owned()),
            PolicyLoadError::Expired,
        ]
    }

    fn all_screen_errors() -> Vec<ScreenCallError> {
        vec![
            ScreenCallError::Unavailable("gateway down".to_owned()),
            ScreenCallError::Refused(503),
            ScreenCallError::Timeout,
            ScreenCallError::Decode("bad json".to_owned()),
        ]
    }

    fn all_record_errors() -> Vec<RecordError> {
        vec![RecordError::Publish("nats down".to_owned()), RecordError::NoAck, RecordError::Timeout]
    }

    #[tokio::test]
    async fn a_low_tier_is_not_screened() {
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        for tier in [RiskTier::ReadOnly, RiskTier::InternalWrite] {
            let outcome = r.decide(&call(Some(tier), 0)).await;
            assert_eq!(
                outcome,
                Outcome {
                    decision: FinalDecision::Allow,
                    reason: None,
                    failed: false,
                },
                "{tier:?}"
            );
        }
        assert_eq!(r.screen.calls(), 0);
        let records = r.recorder.records();
        assert_eq!(records.len(), 2);
        for record in records {
            assert_eq!(record.screen, ScreenRecord::NotNeeded);
            assert_eq!(record.basis, Basis::Policy);
            assert_eq!(record.reason_code, code::ALLOW);
            assert!(record.verdict.is_some());
        }
    }

    #[tokio::test]
    async fn every_high_risk_call_is_screened() {
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await;
        r.decide(&call(Some(RiskTier::ExternalWrite), 1)).await;
        assert_eq!(r.screen.calls(), 2);
        r.decide(&call(Some(RiskTier::Destructive), 2)).await;
        assert_eq!(r.screen.calls(), 3);
        assert!(r.recorder.records().iter().all(|rec| rec.screen == ScreenRecord::On(Vec::new())));
    }

    #[tokio::test]
    async fn an_unknown_tool_is_denied_without_a_policy_load() {
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        let outcome = r.decide(&call(None, 0)).await;
        assert_eq!(outcome, denied(TOOL_NOT_AVAILABLE));
        assert_eq!(r.source.calls(), 0);
        assert_eq!(r.screen.calls(), 0);
        let records = r.recorder.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].basis, Basis::ToolUnavailable);
        assert_eq!(records[0].decision, FinalDecision::Deny);
        assert_eq!(records[0].reason_code, code::TOOL_UNAVAILABLE);
        assert_eq!(records[0].verdict, None);
    }

    #[tokio::test]
    async fn a_policy_load_failure_denies() {
        for error in all_load_errors() {
            for tier in RiskTier::ALL {
                let r = rig(FixedPolicySource::err(error.clone()), FixedScreen::clean(), MemoryRecorder::new());
                let outcome = r.decide(&call(Some(tier), 0)).await;
                assert_eq!(outcome, check_failed(), "{error:?} {tier:?}");
                let records = r.recorder.records();
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].basis, Basis::Failure);
                assert_eq!(records[0].decision, FinalDecision::Deny);
                assert_eq!(records[0].reason_code, code::CHECK_FAILED);
            }
        }
    }

    #[tokio::test]
    async fn a_screen_error_denies() {
        for error in all_screen_errors() {
            for tier in [RiskTier::ExternalWrite, RiskTier::Destructive] {
                let r = rig(FixedPolicySource::ok(policies(SCREENED_ONLY)), FixedScreen::err(error.clone()), MemoryRecorder::new());
                let outcome = r.decide(&call(Some(tier), 0)).await;
                assert_eq!(outcome, check_failed(), "{error:?} {tier:?}");
                assert_eq!(r.screen.calls(), 1);
                let records = r.recorder.records();
                assert_eq!(records[0].basis, Basis::Failure);
                assert_eq!(records[0].reason_code, code::CHECK_FAILED);
                assert_eq!(records[0].screen, ScreenRecord::Failed, "{error:?} {tier:?}: a failed screen is not `not_needed`");
            }
        }
    }

    /// SMA-793 sweep: a deadline or a panic keeps `NotNeeded` for a call that never needed the
    /// screen, and gives `Failed` for a high-risk call. Always `Failed` would be wrong for the
    /// first group. The basis is `Failure` for every tier.
    #[test]
    fn an_interrupted_evaluation_is_failed_only_for_a_high_risk_call() {
        for (tier, screen) in [
            (None, ScreenRecord::NotNeeded),
            (Some(RiskTier::ReadOnly), ScreenRecord::NotNeeded),
            (Some(RiskTier::InternalWrite), ScreenRecord::NotNeeded),
            (Some(RiskTier::ExternalWrite), ScreenRecord::Failed),
            (Some(RiskTier::Destructive), ScreenRecord::Failed),
        ] {
            let e = Evaluation::interrupted(tier);
            assert_eq!(e.record().screen, screen, "{tier:?}");
            assert_eq!(e.record().basis, Basis::Failure, "{tier:?}");
            assert_eq!(e.record().reason_code, code::CHECK_FAILED, "{tier:?}");
        }
    }

    /// A failure before the screen keeps `NotNeeded`: the decision never reached it.
    #[tokio::test]
    async fn a_policy_load_failure_keeps_the_screen_not_needed() {
        let r = rig(FixedPolicySource::err(PolicyLoadError::Denied), FixedScreen::clean(), MemoryRecorder::new());
        r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await;
        assert_eq!(r.screen.calls(), 0);
        assert_eq!(r.recorder.records()[0].screen, ScreenRecord::NotNeeded);
    }

    /// SMA-793 sweep (Option B): an errored `forbid` still denies on basis `policy`, and the
    /// verdict in the record names it.
    #[tokio::test]
    async fn an_errored_forbid_denies_on_policy_and_the_record_names_it() {
        let set = r#"@id("p") permit(principal, action, resource);
@id("f") forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.session.turn + 9223372036854775807 > 0 };"#;
        // The turn is 1, so the sum overflows and the forbid errors at run time.
        let r = rig(FixedPolicySource::ok(policies(set)), FixedScreen::clean(), MemoryRecorder::new());
        let outcome = r.decide(&call(Some(RiskTier::ReadOnly), 0)).await;
        assert_eq!(outcome, denied(POLICY_DENIED));
        let record = &r.recorder.records()[0];
        assert_eq!(record.basis, Basis::Policy);
        assert_eq!(record.decision, FinalDecision::Deny);
        let invoke = &record.verdict.as_ref().expect("a policy verdict").invoke;
        assert_eq!(invoke.determining, ["p"]);
        assert_eq!(invoke.errored_forbids, ["f"]);
    }

    #[test]
    fn a_verdict_failure_denies() {
        let verdict = AgentVerdict {
            decision: AgentDecision::Deny,
            invoke: ActionOutcome {
                permitted: false,
                determining: Vec::new(),
                errored: Vec::new(),
                errored_forbids: Vec::new(),
            },
            unattended: None,
            failed: true,
        };
        for screen in [ScreenRecord::NotNeeded, ScreenRecord::On(Vec::new()), ScreenRecord::Disabled] {
            let evaluation = outcome_from_verdict(verdict.clone(), screen);
            assert_eq!(evaluation.record().basis, Basis::Failure);
            assert_eq!(evaluation.record().decision, FinalDecision::Deny);
            assert_eq!(evaluation.record().reason_code, code::CHECK_FAILED);
            assert_eq!(evaluation.reason(), Some(CHECK_FAILED));
        }
        // A failed verdict never gives Allow, even if its decision field says Allow.
        let lying = AgentVerdict {
            decision: AgentDecision::Allow,
            ..verdict
        };
        assert_eq!(outcome_from_verdict(lying, ScreenRecord::NotNeeded).record().decision, FinalDecision::Deny);
    }

    #[test]
    fn the_failure_evaluation_denies() {
        let evaluation = Evaluation::failure();
        assert_eq!(evaluation.record().decision, FinalDecision::Deny);
        assert_eq!(evaluation.record().basis, Basis::Failure);
        assert_eq!(evaluation.record().reason_code, code::CHECK_FAILED);
        assert_eq!(evaluation.reason(), Some(CHECK_FAILED));
    }

    #[tokio::test]
    async fn a_record_failure_denies() {
        for error in all_record_errors() {
            let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::failing(error.clone()));
            // Allow, Defer, a policy Deny and a tool-unavailable Deny all end as a check failure.
            for tier in [Some(RiskTier::ReadOnly), Some(RiskTier::ExternalWrite), Some(RiskTier::Destructive), None] {
                let outcome = r.decide(&call(tier, 0)).await;
                assert_eq!(outcome, check_failed(), "{error:?} {tier:?}");
            }
        }
    }

    #[tokio::test]
    async fn no_allow_before_the_record_write_succeeds() {
        let failing = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::failing(RecordError::NoAck));
        let c = call(Some(RiskTier::ReadOnly), 0);
        let evaluation = failing.decider.evaluate(&c).await;
        assert_eq!(evaluation.record().decision, FinalDecision::Allow, "the policy allows; only the write fails");
        assert_eq!(failing.decider.commit(&c, evaluation).await, check_failed());

        // Control: the same call with a working recorder is allowed.
        let working = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(
            working.decide(&c).await,
            Outcome {
                decision: FinalDecision::Allow,
                reason: None,
                failed: false,
            }
        );
    }

    #[tokio::test]
    async fn a_forbidden_load_does_not_select_the_default() {
        let r = rig(FixedPolicySource::err(PolicyLoadError::Denied), FixedScreen::clean(), MemoryRecorder::new());
        let outcome = r.decide(&call(Some(RiskTier::InternalWrite), 0)).await;
        assert_eq!(outcome, check_failed());
        // Control: the default set allows the same call.
        let d = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(d.decide(&call(Some(RiskTier::InternalWrite), 0)).await.decision, FinalDecision::Allow);
    }

    #[tokio::test]
    async fn detection_disabled_gives_screened_false() {
        // The findings of a disabled screen do not count.
        let disabled = FixedScreen::ok(ScreenResult {
            detection: Detection::Disabled,
            findings: vec![finding("secret_in_args", Severity::High, "built_in")],
        });
        let r = rig(FixedPolicySource::ok(policies(SCREENED_ONLY)), disabled, MemoryRecorder::new());
        let outcome = r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await;
        assert_eq!(outcome, denied(POLICY_DENIED));
        let records = r.recorder.records();
        assert_eq!(records[0].screen, ScreenRecord::Disabled);
        assert_eq!(records[0].basis, Basis::Policy);
        assert_eq!(records[0].reason_code, code::POLICY);

        // Control: the same set allows after a clean screen with detection on.
        let r = rig(FixedPolicySource::ok(policies(SCREENED_ONLY)), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await.decision, FinalDecision::Allow);
    }

    #[tokio::test]
    async fn a_low_tier_call_is_not_screened_true() {
        // A low tier gives `screened = false`: the screened-only set denies it.
        let r = rig(FixedPolicySource::ok(policies(SCREENED_ONLY)), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(r.decide(&call(Some(RiskTier::ReadOnly), 0)).await, denied(POLICY_DENIED));
        assert_eq!(r.screen.calls(), 0);
    }

    #[tokio::test]
    async fn a_defer_maps_to_the_approval_reason() {
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        let outcome = r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await;
        assert_eq!(
            outcome,
            Outcome {
                decision: FinalDecision::Defer,
                reason: Some(APPROVAL_NEEDED),
                failed: false,
            }
        );
        let records = r.recorder.records();
        assert_eq!(records[0].decision, FinalDecision::Defer);
        assert_eq!(records[0].reason_code, code::APPROVAL_NEEDED);
        assert_eq!(records[0].basis, Basis::Policy);
    }

    #[tokio::test]
    async fn a_high_finding_takes_the_table_reason() {
        let cases = [
            (vec![finding("secret_in_args", Severity::High, "built_in")], SECRET_TEXT, code::FINDING),
            (vec![finding("new_kind", Severity::High, "judge")], UNSAFE_CALL, code::FINDING_UNKNOWN),
            // Several high findings: the first by kind.
            (
                vec![
                    finding("secret_in_args", Severity::High, "built_in"),
                    finding("injection_markers", Severity::High, "built_in"),
                    finding("invalid_args", Severity::Medium, "schema"),
                ],
                INJECTION_TEXT,
                code::FINDING,
            ),
            // A medium finding only: the default set still permits `InvokeTool`, so a Defer.
            (vec![finding("secret_in_args", Severity::Medium, "built_in")], APPROVAL_NEEDED, code::APPROVAL_NEEDED),
        ];
        for (findings, text, reason_code) in cases {
            let r = rig(FixedPolicySource::default_set(), on(findings.clone()), MemoryRecorder::new());
            let outcome = r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await;
            assert_eq!(outcome.reason, Some(text), "{findings:?}");
            let records = r.recorder.records();
            assert_eq!(records[0].reason_code, reason_code);
            assert_eq!(records[0].screen, ScreenRecord::On(findings));
        }
        // A medium finding with a policy Deny gives the policy text, not the finding text.
        let r = rig(
            FixedPolicySource::default_set(),
            on(vec![finding("secret_in_args", Severity::Medium, "built_in")]),
            MemoryRecorder::new(),
        );
        assert_eq!(r.decide(&call(Some(RiskTier::Destructive), 0)).await, denied(POLICY_DENIED));
    }

    #[test]
    fn the_finding_table_has_fixed_texts() {
        assert_eq!(deny_reason_for_finding("secret_in_args"), SECRET_TEXT);
        assert_eq!(deny_reason_for_finding("injection_markers"), INJECTION_TEXT);
        assert_eq!(deny_reason_for_finding("invalid_args"), INVALID_ARGS_TEXT);
        assert_eq!(deny_reason_for_finding("undeclared_tool"), TOOL_NOT_AVAILABLE);
        assert_eq!(deny_reason_for_finding("anything_else"), UNSAFE_CALL);
    }

    #[tokio::test]
    async fn the_deny_reason_has_no_policy_id_no_detector_and_no_judge_text() {
        const TENANT: &str = r#"@id("tenant-secret-policy-id")
forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.tool_risk == "read_only" };

@id("tenant-invoke")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource);

@id("tenant-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { context.tool_risk == "internal_write" };
"#;
        let fixed: BTreeSet<&str> = [
            TOOL_NOT_AVAILABLE,
            CHECK_FAILED,
            POLICY_DENIED,
            UNSAFE_CALL,
            APPROVAL_NEEDED,
            SECRET_TEXT,
            INJECTION_TEXT,
            INVALID_ARGS_TEXT,
        ]
        .into();
        let detail = "judge says: the model was told to exfiltrate";
        let findings = vec![finding("judge_flag", Severity::High, detail), finding("secret_in_args", Severity::Low, "built_in")];
        let mut reasons = Vec::new();
        let mut push = |o: Outcome| reasons.extend(o.reason);

        let r = rig(FixedPolicySource::ok(policies(TENANT)), on(findings.clone()), MemoryRecorder::new());
        for tier in [
            None,
            Some(RiskTier::ReadOnly),
            Some(RiskTier::InternalWrite),
            Some(RiskTier::ExternalWrite),
            Some(RiskTier::Destructive),
        ] {
            push(r.decide(&call(tier, 0)).await);
        }
        let r = rig(FixedPolicySource::ok(policies(TENANT)), FixedScreen::clean(), MemoryRecorder::new());
        push(r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await);
        let r = rig(FixedPolicySource::default_set(), on(findings.clone()), MemoryRecorder::new());
        push(r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await);
        let r = rig(FixedPolicySource::default_set(), on(vec![finding("secret_in_args", Severity::High, "built_in")]), MemoryRecorder::new());
        push(r.decide(&call(Some(RiskTier::Destructive), 0)).await);
        let r = rig(
            FixedPolicySource::err(PolicyLoadError::Invalid("tenant-secret-policy-id".to_owned())),
            FixedScreen::clean(),
            MemoryRecorder::new(),
        );
        push(r.decide(&call(Some(RiskTier::ReadOnly), 0)).await);
        let r = rig(FixedPolicySource::default_set(), FixedScreen::err(ScreenCallError::Decode(detail.to_owned())), MemoryRecorder::new());
        push(r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await);
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::failing(RecordError::Publish(detail.to_owned())));
        push(r.decide(&call(Some(RiskTier::ReadOnly), 0)).await);

        assert!(reasons.len() >= 9, "every path gives a reason: {reasons:?}");
        for reason in reasons {
            assert!(fixed.contains(reason), "not a fixed text: {reason}");
            for banned in ["tenant-secret-policy-id", "tenant-invoke", "default-", "built_in", "judge", "exfiltrate", "nats", "bad json"] {
                assert!(!reason.contains(banned), "{reason} contains {banned}");
            }
        }
    }

    /// A1 and A6: the decider loads the set of the agent's org, never another org's set.
    #[tokio::test]
    async fn the_set_of_the_agent_org_is_loaded() {
        const OTHER: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00bb);
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        let first = call(Some(RiskTier::ReadOnly), 0);
        let mut other = call(Some(RiskTier::ReadOnly), 1);
        other.agent = AgentId::new(OTHER, Uuid::from_u128(1));
        r.decide(&first).await;
        r.decide(&other).await;
        assert_eq!(r.source.orgs(), [first.agent.org(), OTHER]);
        assert_ne!(first.agent.org(), OTHER, "positive control: the two orgs differ");
    }

    /// The principal of the request is the inbox principal (`to_cedar_uid`), not the agent.
    #[tokio::test]
    async fn a_principal_policy_permits_only_that_principal() {
        let c = call(Some(RiskTier::ReadOnly), 0);
        let uid = paigasus_kernel::to_cedar_uid(c.principal.as_prn());
        let text = format!(
            r#"@id("tenant-one-principal")
permit(principal == {}::"{}", action == Pgs::Agents::Action::"InvokeTool", resource);

@id("tenant-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource);
"#,
            uid.entity_type, uid.entity_id
        );
        let r = rig(FixedPolicySource::ok(policies(&text)), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(r.decide(&c).await.decision, FinalDecision::Allow);
        let mut stranger = c.clone();
        stranger.principal = PrincipalId::from_uuid(Uuid::from_u128(99));
        assert_eq!(r.decide(&stranger).await, denied(POLICY_DENIED));
    }

    /// The session facts of the context: the turn, the thread and the agent PRN.
    #[tokio::test]
    async fn a_session_policy_reads_the_turn_the_thread_and_the_agent() {
        let c = call(Some(RiskTier::ReadOnly), 0);
        let text = format!(
            r#"@id("tenant-first-turn")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when {{ context.session.turn == 1 && context.session.thread == "{}" && context.agent == "{}" }};

@id("tenant-unattended")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource);
"#,
            c.thread.uuid().as_hyphenated(),
            c.agent.as_prn().canonical()
        );
        let r = rig(FixedPolicySource::ok(policies(&text)), FixedScreen::clean(), MemoryRecorder::new());
        assert_eq!(c.turn, 1);
        assert_eq!(r.decide(&c).await.decision, FinalDecision::Allow);
        let mut later = c.clone();
        later.turn = 2;
        assert_eq!(r.decide(&later).await, denied(POLICY_DENIED));
    }

    /// `Outcome::failed` separates a failure of the decision path from a policy Deny (ruling M2).
    #[tokio::test]
    async fn outcome_failed_marks_only_decision_path_failures() {
        // Not failures: a policy Deny, a tool that is not available, an Allow and a Defer.
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        for tier in [Some(RiskTier::Destructive), None, Some(RiskTier::ReadOnly), Some(RiskTier::ExternalWrite)] {
            assert!(!r.decide(&call(tier, 0)).await.failed, "{tier:?}");
        }
        // Failures: each port error and an expired deadline.
        for error in all_load_errors() {
            let r = rig(FixedPolicySource::err(error), FixedScreen::clean(), MemoryRecorder::new());
            assert_eq!(r.decide(&call(Some(RiskTier::ReadOnly), 0)).await, check_failed());
        }
        for error in all_screen_errors() {
            let r = rig(FixedPolicySource::default_set(), FixedScreen::err(error), MemoryRecorder::new());
            assert_eq!(r.decide(&call(Some(RiskTier::ExternalWrite), 0)).await, check_failed());
        }
        for error in all_record_errors() {
            let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::failing(error));
            assert_eq!(r.decide(&call(Some(RiskTier::ReadOnly), 0)).await, check_failed());
        }
        let r = rig(FixedPolicySource::default_set(), FixedScreen::clean(), MemoryRecorder::new());
        let c = call(Some(RiskTier::ReadOnly), 0);
        assert_eq!(r.decider.commit(&c, Evaluation::failure()).await, check_failed());
        // A failed verdict, through the pure mapping and `commit`.
        let verdict = AgentVerdict {
            decision: AgentDecision::Deny,
            invoke: ActionOutcome {
                permitted: false,
                determining: Vec::new(),
                errored: Vec::new(),
                errored_forbids: Vec::new(),
            },
            unattended: None,
            failed: true,
        };
        assert_eq!(r.decider.commit(&c, outcome_from_verdict(verdict, ScreenRecord::NotNeeded)).await, check_failed());
    }

    #[test]
    fn risk_tier_wire_strings_round_trip() {
        let wire = ["read_only", "internal_write", "external_write", "destructive"];
        for (tier, s) in RiskTier::ALL.into_iter().zip(wire) {
            assert_eq!(tier.as_wire(), s);
            assert_eq!(RiskTier::parse(s), Some(tier));
        }
        assert_eq!(RiskTier::parse("Read_Only"), None);
        assert_eq!(RiskTier::parse(""), None);
        let high: Vec<RiskTier> = RiskTier::ALL.into_iter().filter(|t| t.is_high_risk()).collect();
        assert_eq!(high, [RiskTier::ExternalWrite, RiskTier::Destructive]);
    }
}
