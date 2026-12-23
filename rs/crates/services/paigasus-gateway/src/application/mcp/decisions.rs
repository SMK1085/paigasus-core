// SPDX-License-Identifier: Apache-2.0

//! The tool decisions of the MCP proxy (SMA-756 §§ 5.5.2, 5.5.3, 5.5.6, 5.6, 5.7).
//!
//! - The policy snapshot of a request comes from the tool-policy cache with the real floor, as on
//!   the LLM path when the source holds the tenant settings: the tenant settings decide the mode
//!   and the fail setting, and a floor outage follows the GLOBAL fail setting (§ 5.5.6).
//! - `tools/list`: [`McpDecisions::decide_list`] applies the optimistic evaluation to each tool of
//!   the page. An invalid name is hidden in every mode, a floor deny too.
//! - `tools/call`: [`McpDecisions::decide_call`] runs the shared Cedar decider on one hold. The
//!   decider writes the pending `call` event (with no call id) before the decision, runs the
//!   built-in call detectors and decides. Then the call is recorded with ingress `mcp` and the
//!   label as the namespace, and the event is settled. A block is answered with the notice result
//!   and is never forwarded.
//!
//! - The real result: [`McpDecisions::decide_result`] screens the result of a forwarded call with
//!   the built-in result detectors and decides the differential pair (§ 5.5.4). The client gets the
//!   server's bytes or, for a block, the whole notice result: the gateway never edits a result. A
//!   result over a cap, or a malformed one, is answered by [`McpDecisions::result_failure`].
//!
//! The webhook detectors and the judge do not run on the MCP path (§ 5.5.5): the snapshot carries
//! no webhook opt-in and no judge opt-in, and the result screen gives the pipeline result subjects
//! only, which never reach a webhook or the judge (D40).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use metrics::counter;
use paigasus_gateway_core::decision_log::FindingRecord;
use paigasus_gateway_core::mcp::{
    CallRequest, Era, JsonRpcError, Message, ResultScan, call_hold, call_reported, decide_result, error_response, mark_complete, notice_result, qualified, scan_error, scan_modern_result, scan_result,
    valid_call_name,
};
use paigasus_gateway_core::{
    BlockCode, DecidedCall, Decision, DecisionContext, INGRESS_MCP, OnUnavailable, PolicyBasis, PolicySet, PolicySnapshot, RequestAction, RequestEntry, RequestReason, ScreenRecord, TenantMode,
    ToolCallDecider, notice_line, result_notice, screens,
};
use paigasus_kernel::detect::{DETECTOR_BUILT_IN, DETECTOR_KERNEL, Evidence, Finding, NAME_COLLISION, Severity, detector_error};
use paigasus_kernel::tool_policy::history::Part;
use paigasus_kernel::tool_policy::{Facts, RequestInfo, SessionInfo};
use paigasus_kernel::{Prn, to_cedar_uid};
use paigasus_observability::names;
use reqwest::header::HeaderValue;
use serde_json::Value;
use uuid::Uuid;

use super::proxy::McpCall;
use super::session::history_session;
use super::sse::{Failure, ResultDecision};
use crate::adapters::history::HmacHistoryDigester;
use crate::application::tool_history::Settled;
use crate::application::tool_policy::decider::{FindingLabels, count_finding};
use crate::application::tool_policy::request::policies_of;
use crate::application::tool_policy::{CedarDecider, Lookup, PolicyCache};
use crate::domain::detectors::{DetectBatch, SCAN_LIMIT, Side as DetectSide, Stage, Subject, UNSCANNED_SHAPE};
use crate::domain::tool_policy::TenantSettings;

/// What the MCP decisions need from the tool policy of the gateway.
pub struct McpPolicy {
    /// The one Cedar decider of the gateway, with its recorder, its history and its pipeline.
    pub decider: Arc<CedarDecider>,
    /// The history digester, for the session id (P-5). A keyless digester gives each request its own session.
    pub digester: Arc<HmacHistoryDigester>,
    /// `[tool_policy] on_policy_unavailable`: the global fail setting. A floor outage follows it.
    pub on_policy_unavailable: OnUnavailable,
    /// `[tool_policy] load_timeout_ms`: the floor and the tenant lookups share it.
    pub load_timeout: Duration,
    /// `[tool_policy.detectors] enabled`, for `Facts.detection`.
    pub detection: bool,
}

/// The decision facts of one MCP request.
#[derive(Debug, Clone)]
pub struct McpCtx {
    pub principal: String,
    pub org: Uuid,
    pub scope_prn: String,
    pub api_key_id: Option<String>,
    /// The registry label of the route.
    pub label: String,
    /// The history session (P-5).
    pub session_uuid: Uuid,
    pub mode: TenantMode,
    pub snapshot: Arc<PolicySnapshot>,
    /// The context of the decider and the recorder: ingress `mcp`, model `""`, the snapshot and,
    /// with a history, the session.
    pub decision: Arc<DecisionContext>,
    /// The era of the request (SMA-934 § 5.1).
    pub era: Era,
}

/// The list decision of one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListOutcome {
    /// The indexes of `result.tools` that the client does not get.
    pub hidden: BTreeSet<usize>,
}

/// The `tools/call` event of the history that a forwarded call reserved. Task 14 links the
/// observed result to it.
#[derive(Debug, Clone)]
pub struct PendingCallEvent {
    /// The event id: the decision id of the call, never a client value.
    pub event_id: Option<Uuid>,
    /// The `{label}.{name}` of the call.
    pub tool: String,
    pub decision: Arc<DecisionContext>,
    /// The end of the settle task of this call. The observed result waits for it.
    pub settled: Option<Settled>,
}

/// A forwarded `tools/call` whose result is held for the result decision (§ 5.5.4): the decision
/// facts of its request, the call itself, and its history event.
#[derive(Debug, Clone)]
pub struct HeldCall {
    pub ctx: McpCtx,
    pub request: CallRequest,
    pub pending: PendingCallEvent,
}

/// The decision on one `tools/call`.
#[derive(Debug, Clone)]
pub enum CallOutcome {
    /// Forward the client's bytes.
    Forward { pending: PendingCallEvent },
    /// Answer the client with this JSON-RPC message and forward nothing.
    Notice(Value),
}

/// The decision service of the MCP proxy.
pub struct McpDecisions {
    cache: Arc<PolicyCache>,
    policy: McpPolicy,
}

impl McpDecisions {
    #[must_use]
    pub fn new(cache: Arc<PolicyCache>, policy: McpPolicy) -> Self {
        McpDecisions { cache, policy }
    }

    /// The decision facts of one legacy request of `call` with the client's `Mcp-Session-Id`.
    pub(crate) async fn context(&self, call: &McpCall, session: Option<&HeaderValue>) -> McpCtx {
        self.context_of(call, session, Era::Legacy).await
    }

    /// The decision facts of one MCP 2026-07-28 request of `call` (SMA-934 § 5.9, D6). The history
    /// session is random, one for each request: a client `Mcp-Session-Id` is never read.
    pub(crate) async fn modern_context(&self, call: &McpCall) -> McpCtx {
        self.context_of(call, None, Era::Modern).await
    }

    async fn context_of(&self, call: &McpCall, session: Option<&HeaderValue>, era: Era) -> McpCtx {
        let label = call.route.label.clone();
        let session_uuid = history_session(&self.policy.digester, call.org, &call.principal, &label, session);
        let snapshot = self.snapshot(call, session_uuid).await;
        let mode = snapshot.mode;
        let mut decision = DecisionContext::new(call.principal.clone(), call.scope.clone(), call.request_id.clone()).with_request(call.api_key_id.clone(), INGRESS_MCP, "");
        // SMA-753 D5, P7: a session only when the mode is `log_only` or `enforce`, or the floor has
        // a history condition, as on the LLM path.
        let floor_conditioned = snapshot.history.as_ref().is_some_and(|h| h.has_part(Part::Floor));
        if let Some(history) = self.policy.decider.history()
            && (mode != TenantMode::Off || floor_conditioned)
        {
            decision = decision.with_session(history.derived_session(call.org, session_uuid, 0));
        }
        let snapshot = Arc::new(snapshot);
        McpCtx {
            principal: call.principal.clone(),
            org: call.org,
            scope_prn: call.scope.clone(),
            api_key_id: call.api_key_id.clone(),
            label,
            session_uuid,
            mode,
            decision: Arc::new(decision.with_policy(Arc::clone(&snapshot))),
            snapshot,
            era,
        }
    }

    /// The policy snapshot of a request (§§ 5.5.3, 5.5.6). The tenant settings decide the mode and
    /// the fail setting; the last known settings, else `enforce` with the global fail setting, are
    /// the default. A floor outage, or a principal PRN that does not parse, is an unavailable set
    /// under the GLOBAL fail setting.
    async fn snapshot(&self, call: &McpCall, session_uuid: Uuid) -> PolicySnapshot {
        let global = self.policy.on_policy_unavailable;
        let pre = self.cache.tenant_settings(call.org).unwrap_or(TenantSettings {
            mode: TenantMode::Enforce,
            on_unavailable: global,
            webhooks: Arc::from([]),
            judge: false,
        });
        let unavailable = |mode: TenantMode| PolicySnapshot::new(PolicySet::Unavailable, mode, global);
        let Ok(principal) = Prn::parse(&call.principal) else {
            return unavailable(pre.mode);
        };
        let deadline = tokio::time::Instant::now() + self.policy.load_timeout;
        let Lookup::Ready(floor) = self.cache.floor_until(global, deadline).await else {
            let mode = self.cache.tenant_settings(call.org).map_or(pre.mode, |s| s.mode);
            return unavailable(mode);
        };
        // The set and the settings come from one cache entry (CodeRabbit, PR 485).
        let (tenant, settings) = self.cache.tenant_with_settings_until(call.org, &floor, pre.on_unavailable, deadline).await;
        let fin = settings.unwrap_or(pre);
        // The tenant set is not consulted in mode off (P-4).
        let tenant = (fin.mode != TenantMode::Off).then_some(tenant);
        let (policies, part, history) = policies_of(&self.cache, call.org, &floor, tenant);
        let facts = Facts::new(
            to_cedar_uid(&principal),
            call.org,
            RequestInfo::new(call.scope.clone(), INGRESS_MCP, "", call.api_key_id.clone().unwrap_or_default()),
            // § 5.4.4: the MCP path has no conversation turns.
            SessionInfo::new(session_uuid.to_string(), 0),
        )
        .with_detection(self.policy.detection);
        let set = PolicySet::Available {
            policies,
            floor_only: Arc::clone(&floor.floor_only),
            tenant: part,
            facts,
        };
        let snapshot = PolicySnapshot::new(set, fin.mode, fin.on_unavailable);
        match history {
            Some(h) => snapshot.with_history(h),
            None => snapshot,
        }
    }

    /// Decide one `tools/list` page (§ 5.5.2): count, record, and give the indexes to hide.
    pub(crate) fn decide_list(&self, ctx: &McpCtx, page: &Value) -> ListOutcome {
        let d = paigasus_gateway_core::mcp::decide_list(&ctx.snapshot, &ctx.label, page);
        let mode = ctx.mode.as_str();
        let by_policy = d.hidden.len() - d.invalid;
        for (reason, n) in [("invalid_name", d.invalid), ("policy", by_policy)] {
            if n > 0 {
                counter!(names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, "mode" => mode, "reason" => reason).increment(n as u64);
            }
        }
        // One finding per colliding tool, as on the LLM request side (SMA-755 § 5.9).
        for _ in &d.collisions {
            count_finding(
                FindingLabels::shared_built_in(),
                "request",
                &FindingRecord::new(NAME_COLLISION, Some(Severity::High), DETECTOR_KERNEL, ""),
                None,
            );
        }
        let recorder = self.policy.decider.recorder();
        for e in &d.entries {
            let effect = if e.enforced { "block" } else { "observe" };
            counter!(names::GATEWAY_TOOL_POLICY_DECISIONS_TOTAL, "side" => "request", "mode" => mode, "effect" => effect, "basis" => PolicyBasis::Policy.as_str()).increment(1);
            recorder.record_request(&ctx.decision, Some(ctx.mode), e, PolicyBasis::Policy, None);
        }
        ListOutcome { hidden: d.hidden }
    }

    /// The answer to a `tools/call` whose name is not one valid MCP name part (§ 5.1.3), or `None`
    /// for a valid name. The list hides such a tool in every mode, so the call gets the answer of a
    /// hidden tool: the notice result, with no reference, because no decision is made or recorded.
    /// It counts `gateway_mcp_tools_hidden_total{reason="invalid_name"}`.
    pub(crate) fn refuse_invalid_name(&self, ctx: &McpCtx, call: &CallRequest) -> Option<Value> {
        if valid_call_name(&call.name) {
            return None;
        }
        counter!(names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL, "mode" => ctx.mode.as_str(), "reason" => "invalid_name").increment(1);
        Some(made_by_gateway(ctx, notice_result(&call.id, &notice_line(&qualified(&ctx.label, &call.name), BlockCode::Policy, None))))
    }

    /// Decide one `tools/call` (§ 5.5.3). The decider reserves the pending `call` event, runs the
    /// built-in call detectors and decides from the snapshot of `ctx`. The decision is recorded and
    /// the event settled before the answer. A block (enforce mode, a floor deny in any mode, or an
    /// unavailable set under `closed`) is the notice result; anything else forwards.
    pub(crate) async fn decide_call(&self, ctx: &McpCtx, call: &CallRequest) -> CallOutcome {
        let (turn, tool_call) = call_hold(&ctx.label, call);
        let decided = self.policy.decider.decide_by(Arc::clone(&ctx.decision), Arc::new(turn), vec![tool_call.clone()], Instant::now()).await;
        // The decider gives exactly one decision; anything else is a decider error, and fails closed.
        let decided = match decided {
            Ok(mut d) if d.len() == 1 => d.remove(0),
            _ => DecidedCall::from(Decision::Block { code: BlockCode::DeciderError }),
        };
        let plan = ctx.snapshot.history.as_ref().map(|h| Arc::clone(h.fields()));
        let reported = call_reported(&tool_call, &decided, plan.as_deref());
        self.policy.decider.recorder().record_response(&ctx.decision, &reported);
        let settled = match self.policy.decider.history() {
            Some(history) if ctx.decision.session.is_some() => history.settle(&ctx.decision, std::slice::from_ref(&reported)),
            _ => None,
        };
        let tool = qualified(&ctx.label, &call.name);
        match decided.decision {
            Decision::Block { code } => CallOutcome::Notice(made_by_gateway(ctx, notice_result(&call.id, &notice_line(&tool, code, decided.decision_id)))),
            _ => CallOutcome::Forward {
                pending: PendingCallEvent {
                    event_id: decided.decision_id,
                    tool,
                    decision: Arc::clone(&ctx.decision),
                    settled,
                },
            },
        }
    }

    /// The result decision of a held call (§ 5.5.4). `answer` is the server's response to the call:
    /// a `result` or an `error`.
    ///
    /// The observed result event is written to the history BEFORE the screen: a client that goes
    /// away during the screen still leaves the result in its session, so a history policy sees it.
    /// The built-in result detectors then screen every text a model can see, within
    /// `max_scan_bytes` (`scan_limit` past it, `unscanned_shape` for content they cannot read).
    /// Without findings the result passes. With findings the differential pair decides, as on the
    /// LLM path (SMA-855 § 6.11.2):
    /// - an enforced difference replaces the whole result with the notice: `REPLACE_RESULT`, Block;
    /// - a difference that is not enforced passes: `REPLACE_RESULT` with `enforced = false`, Observe;
    /// - no difference passes: `SCREEN_RESULT`, Allow.
    ///
    /// The only wait is the built-in screen. A dropped future (the client went away) leaves no
    /// decision record; the call event is already settled by [`Self::decide_call`].
    pub(crate) async fn decide_result(&self, held: &HeldCall, answer: &Message) -> ResultDecision {
        let HeldCall { ctx, request, pending } = held;
        let scan = match (answer.value.get("result"), ctx.era) {
            // SMA-934 § 5.8: `resultType` is a known member of a modern result.
            (Some(result), Era::Modern) => scan_modern_result(result),
            (Some(result), Era::Legacy) => scan_result(result),
            (None, _) => answer.value.get("error").map(scan_error).unwrap_or_default(),
        };
        self.observe(held);
        let findings = self.result_findings(ctx, &pending.tool, scan).await;
        let Some(pair) = decide_result(&ctx.snapshot, &ctx.label, request, &findings, &Instant::now) else {
            return ResultDecision::Pass;
        };
        let recorder = self.policy.decider.recorder();
        let mode = ctx.mode.as_str();
        let Some(enforced) = pair.counts else {
            recorder.record_screen(&ctx.decision, Some(ctx.mode), &ScreenRecord::new(pending.tool.clone(), pair.cedar));
            return ResultDecision::Pass;
        };
        let effect = if enforced { "block" } else { "observe" };
        counter!(names::GATEWAY_TOOL_POLICY_DECISIONS_TOTAL, "side" => "request", "mode" => mode, "effect" => effect, "basis" => pair.basis.as_str()).increment(1);
        let entry = RequestEntry::new(pending.tool.clone(), RequestAction::ReplaceResult, enforced, RequestReason::ToolResultBlocked);
        recorder.record_request(&ctx.decision, Some(ctx.mode), &entry, pair.basis, Some(&pair.cedar));
        if enforced { ResultDecision::Replace(result_notice_of(held)) } else { ResultDecision::Pass }
    }

    /// The answer to a held call whose response the gateway cannot decide (§§ 5.4.1, 5.5.4):
    /// - over a cap (`max_response_bytes` or `max_event_bytes`): the notice result in every mode,
    ///   recorded as `REPLACE_RESULT` with the basis `TooLarge`, because the gateway cannot scan it;
    /// - malformed: the notice result in enforce mode, else `mcp-upstream-unavailable`;
    /// - the upstream ended or failed first: `mcp-upstream-unavailable`.
    ///
    /// None of these writes a result event: no result was observed.
    pub(crate) fn result_failure(&self, held: &HeldCall, failure: Failure) -> Value {
        let HeldCall { ctx, request, pending } = held;
        match failure {
            // RESULT-CAP begin
            Failure::TooLarge => {
                counter!(names::GATEWAY_TOOL_POLICY_DECISIONS_TOTAL, "side" => "request", "mode" => ctx.mode.as_str(), "effect" => "block", "basis" => PolicyBasis::TooLarge.as_str()).increment(1);
                let entry = RequestEntry::new(pending.tool.clone(), RequestAction::ReplaceResult, true, RequestReason::ToolResultBlocked);
                self.policy.decider.recorder().record_request(&ctx.decision, Some(ctx.mode), &entry, PolicyBasis::TooLarge, None);
                result_notice_of(held)
            }
            // RESULT-CAP end
            Failure::Malformed if ctx.mode == TenantMode::Enforce => result_notice_of(held),
            Failure::Malformed | Failure::Unavailable => error_response(&request.id, &JsonRpcError::UPSTREAM_UNAVAILABLE),
        }
    }

    /// § 5.7: the observed result event of a held call, against the event id of its own call (the
    /// decision id, never a server or client value). No event id (no decision was made), no event.
    fn observe(&self, held: &HeldCall) {
        if let (Some(history), Some(event_id)) = (self.policy.decider.history(), held.pending.event_id) {
            history.observe(&held.pending.decision, event_id, &held.pending.tool, held.pending.settled.clone());
        }
    }

    /// The built-in result findings of one answer, counted on the request side. None when § 6.8.0
    /// says not to screen. As on the LLM request screen, the texts of the result are joined with
    /// `"\n"` into one subject, and a result over `max_scan_bytes` is not scanned and gets
    /// `detector_error` with the rule `scan_limit`. The pipeline runs under the detector `timeout`.
    /// It gets result subjects only, with no caller opt-in, so no webhook and no judge runs
    /// (§ 5.5.5, D40).
    async fn result_findings(&self, ctx: &McpCtx, tool: &str, scan: ResultScan) -> Vec<Finding> {
        if !screens(&ctx.snapshot, self.policy.detection) {
            return Vec::new();
        }
        let mut findings = Vec::new();
        if let (Some(pipeline), Some(settings)) = (self.policy.decider.pipeline(), self.policy.decider.detector_settings())
            && !scan.texts.is_empty()
        {
            // The joined length: every text and one "\n" between two texts.
            let size = scan.texts.iter().fold(scan.texts.len() - 1, |n, t| n.saturating_add(t.len()));
            if size > settings.max_scan_bytes {
                findings.push(detector_error(DETECTOR_BUILT_IN).with_evidence(Evidence::result(SCAN_LIMIT, 0)));
            } else {
                let subjects = vec![Subject::Result {
                    index: 0,
                    tool: Some(tool.to_owned()),
                    text: Arc::from(scan.texts.join("\n")),
                }];
                let batch = DetectBatch::new(DetectSide::Request, Some(ctx.org), ctx.decision.request_id.clone(), subjects, None);
                let out = pipeline.run(batch, tokio::time::Instant::now() + settings.timeout).await;
                findings.extend(out.findings.into_iter().flatten());
            }
        }
        // O5 and I3: an image, audio or unknown item, a text that is not a string, or an answer shape
        // that the scan does not read (no `content`, an unknown result member, an error message that
        // is not a string). An absent `content` is not a clean result.
        if scan.unscanned {
            findings.push(detector_error(DETECTOR_BUILT_IN).with_evidence(Evidence::result(UNSCANNED_SHAPE, 0)));
        }
        for f in &findings {
            count_finding(
                FindingLabels::shared_built_in(),
                "request",
                &FindingRecord::new(f.kind.clone(), Some(f.severity), f.detector.clone(), f.version.clone()),
                Some(Stage::BuiltIn),
            );
        }
        findings
    }
}

/// The notice result that replaces the whole result of a held call (§ 5.5.4). It is built from the
/// tool name and the reason only, never from the result.
fn result_notice_of(held: &HeldCall) -> Value {
    made_by_gateway(&held.ctx, notice_result(&held.request.id, &result_notice(&held.pending.tool, RequestReason::ToolResultBlocked)))
}

/// A result that the gateway makes for a request of `ctx`. On the 2026-07-28 path it carries
/// `"resultType": "complete"` (SMA-934 § 5.8, P-8); on the legacy path it is unchanged. A response
/// with no result (an error) is unchanged on both.
fn made_by_gateway(ctx: &McpCtx, response: Value) -> Value {
    match ctx.era {
        Era::Modern => mark_complete(response),
        Era::Legacy => response,
    }
}
