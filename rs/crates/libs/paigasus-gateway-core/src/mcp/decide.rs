// SPDX-License-Identifier: Apache-2.0
//! The pure half of the MCP tool decisions (SMA-756 §§ 5.5.2, 5.5.3, 5.5.6): the hold that the
//! decider gets for one `tools/call`, the report entry of its decision, and the list decision of
//! one `tools/list` page. The service runs the decider, records and counts.

use std::collections::BTreeSet;
use std::time::Instant;

use paigasus_kernel::detect::{Finding, Severity};
use paigasus_kernel::tool_policy::{Findings, NAME_COLLISION, ToolVerdict, decide_tool};
use serde_json::Value;

use super::tools::{CallRequest, call_invocation, collisions, list_items, qualified};
use crate::decider::DecidedCall;
use crate::decision_log::{CallFacts, CedarDetail, ReportedCall};
use crate::policy::{FieldPlan, PolicyBasis, PolicySet, PolicySnapshot, TenantMode, TenantPart, call_fields, real_result_pair};
use crate::report::{ReportDecision, RequestAction, RequestEntry, RequestReason, report_entry};
use crate::turn::{ToolDefinition, ToolTurn, TurnFacts};
use crate::types::{Basis, Decision, ToolCall, ToolCallKind};

/// The hold of one `tools/call` for the decider: a turn whose only definition is the called tool,
/// so the call is `Declared::Yes` (§ 5.5.3: the server is the source of its tools), and the call
/// itself. The call has no call id (the JSON-RPC id is not a tool call id, § 5.5.3), the label as
/// its namespace and the kind `Function`, so its arguments are JSON.
#[must_use]
pub fn call_hold(label: &str, c: &CallRequest) -> (ToolTurn, ToolCall) {
    let call = ToolCall {
        choice: 0,
        position: 0,
        id: None,
        name: c.name.clone(),
        namespace: Some(label.to_owned()),
        kind: ToolCallKind::Function,
        arguments: c.arguments.clone(),
    };
    let definition = ToolDefinition {
        name: c.name.clone(),
        namespace: Some(label.to_owned()),
        kind: ToolCallKind::Function,
        schema: None,
    };
    let turn = ToolTurn::Parsed(TurnFacts {
        definitions: vec![definition],
        ..TurnFacts::default()
    });
    (turn, call)
}

/// The report entry of the decision of one `tools/call`, as the LLM report site builds it: a
/// block is enforced, an observed call carries the code it would have had. The entry name is
/// `{label}.{name}`, the name of the history event.
#[must_use]
pub fn call_reported(call: &ToolCall, decided: &DecidedCall, plan: Option<&FieldPlan>) -> ReportedCall {
    let (decision, code) = match decided.decision {
        Decision::Block { code } => (ReportDecision::Block, Some(code)),
        Decision::Observe { would } => (ReportDecision::Allow, Some(would)),
        _ => (ReportDecision::Allow, None),
    };
    let entry = report_entry(call, decision, Basis::Decider, code);
    ReportedCall::new(entry, Some(CallFacts::of(call)), decided.detail.clone())
        .with_decision_id(decided.decision_id)
        .with_fields(call_fields(call, plan))
}

/// The list decision of one `tools/list` page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListDecision {
    /// The indexes of `result.tools` that the client does not get.
    pub hidden: BTreeSet<usize>,
    /// The hidden entries whose name is outside the MCP name grammar (§ 5.1.3).
    pub invalid: usize,
    /// The valid entries whose name key another entry of the page shares. Each one was decided
    /// with the `name_collision` finding (§ 5.1.3).
    pub collisions: BTreeSet<usize>,
    /// One remove-definition entry per tool that a policy denies for every input, enforced or
    /// not, in list order. An invalid name has no entry.
    pub entries: Vec<RequestEntry>,
}

/// Decide one `tools/list` page (§ 5.5.2). An entry with no name or a name outside the MCP grammar
/// is hidden in every mode. Every other entry is decided by the optimistic evaluation on
/// `{label}.{name}`, with `name_collision` when another entry of the page has the same name key.
/// A tool that a floor policy denies for every input is hidden in every mode (§ 5.5.6, D33). A
/// tenant deny is hidden in `enforce`, reported with `enforced: false` in `log_only`, and ignored
/// in `off` and when the tenant part is not evaluated (P-4). With the policies unavailable only
/// the invalid names are hidden, as the LLM request side changes nothing then (§ 6.4).
#[must_use]
pub fn decide_list(snapshot: &PolicySnapshot, label: &str, result: &Value) -> ListDecision {
    let items = list_items(result, label);
    let mut out = ListDecision::default();
    for it in items.iter().filter(|it| !it.valid) {
        out.hidden.insert(it.index);
        out.invalid += 1;
    }
    out.collisions = collisions(&items, label);
    let PolicySet::Available { policies, tenant, facts, .. } = &snapshot.set else {
        return out;
    };
    let floor_only = snapshot.mode == TenantMode::Off || *tenant != TenantPart::Evaluated;
    for it in items.iter().filter(|it| it.valid) {
        let Some(name) = it.name else { continue };
        let tool = qualified(label, name);
        let mut findings = Findings::new();
        if out.collisions.contains(&it.index) {
            findings.add(NAME_COLLISION, Severity::High);
        }
        let enforced = match decide_tool(&tool, facts, &findings, policies) {
            ToolVerdict::DeniedForAllInputs { by_floor } if by_floor || !floor_only => by_floor || snapshot.mode == TenantMode::Enforce,
            _ => continue,
        };
        if enforced {
            out.hidden.insert(it.index);
        }
        out.entries.push(RequestEntry::new(tool, RequestAction::RemoveDefinition, enforced, RequestReason::ToolCallDenied));
    }
    out
}

/// The differential pair of one real `tools/call` result (§ 5.5.4).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ResultPair {
    /// `Some(enforced)` when the result findings change the verdict in a way that counts: A is
    /// Deny, and B (no findings) is Allow or lacks a forbid of A. `enforced` when a floor policy
    /// is in the difference (every mode) or the mode is `enforce`. `None`: the result passes.
    pub counts: Option<bool>,
    /// The basis of verdict A.
    pub basis: PolicyBasis,
    /// The Cedar detail of verdict A, with the result findings.
    pub cedar: CedarDetail,
}

/// Decide the differential pair of the result of the forwarded call `call` on the server `label`
/// (§ 5.5.4). A is the decision on (the call, its real input, the result findings `given`), B the
/// decision on (the call, its real input, no findings), both with `Declared::Yes` as the call had.
/// `None` when `given` is empty or the policies are unavailable: no pair is decided, and the result
/// passes.
#[must_use]
pub fn decide_result(snapshot: &PolicySnapshot, label: &str, call: &CallRequest, given: &[Finding], now: &dyn Fn() -> Instant) -> Option<ResultPair> {
    let (counts, basis, cedar) = real_result_pair(snapshot, call_invocation(label, call), given, now)?;
    Some(ResultPair { counts, basis, cedar })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use paigasus_kernel::tool_policy::{Declared, RequestInfo, SessionInfo, ToolPolicies};
    use paigasus_kernel::{Prn, to_cedar_uid};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::mcp::{call_invocation, call_request, parse_message};
    use crate::policy::{OnUnavailable, decide_calls, invocation};
    use crate::types::BlockCode;

    const FLOOR: &str = r#"@id("f") forbid(principal, action == Pgs::Gateway::Action::"gh.rm", resource);"#;
    const TENANT: &str = r#"
        @id("p") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);
        @id("t") forbid(principal, action == Pgs::Gateway::Action::"gh.drop", resource);
    "#;

    fn facts() -> paigasus_kernel::tool_policy::Facts {
        let prn = Prn::parse("prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004").expect("prn");
        paigasus_kernel::tool_policy::Facts::new(to_cedar_uid(&prn), Uuid::nil(), RequestInfo::new("s", crate::INGRESS_MCP, "", ""), SessionInfo::placeholder())
    }

    fn snapshot(mode: TenantMode, tenant: TenantPart) -> PolicySnapshot {
        let floor = Arc::new(ToolPolicies::compile_floor(FLOOR).expect("floor"));
        let catalog = ["gh.search".to_owned(), "gh.drop".to_owned(), "gh.rm".to_owned()];
        let text = if tenant == TenantPart::Evaluated { TENANT } else { "" };
        let set = PolicySet::Available {
            policies: Arc::new(ToolPolicies::compile(Arc::clone(&floor), text, &catalog).expect("compile")),
            floor_only: Arc::new(ToolPolicies::compile(floor, "", &[]).expect("floor only")),
            tenant,
            facts: facts(),
        };
        PolicySnapshot::new(set, mode, OnUnavailable::Closed)
    }

    fn page() -> Value {
        json!({"tools": [{"name": "search"}, {"name": "drop"}, {"name": "rm"}, {"name": "other"}, {"name": "bad name"}], "nextCursor": "c"})
    }

    fn removed(d: &ListDecision) -> Vec<(&str, bool)> {
        d.entries.iter().map(|e| (e.tool.as_str(), e.enforced)).collect()
    }

    #[test]
    fn enforce_hides_tenant_and_floor_denies_and_invalid_names() {
        let d = decide_list(&snapshot(TenantMode::Enforce, TenantPart::Evaluated), "gh", &page());
        // `other` is outside the catalog: parent `Unregistered`, no permit.
        assert_eq!(d.hidden, BTreeSet::from([1, 2, 3, 4]));
        assert_eq!(d.invalid, 1);
        assert_eq!(removed(&d), [("gh.drop", true), ("gh.rm", true), ("gh.other", true)]);
    }

    #[test]
    fn log_only_hides_only_the_floor_and_invalid_names() {
        let d = decide_list(&snapshot(TenantMode::LogOnly, TenantPart::Evaluated), "gh", &page());
        assert_eq!(d.hidden, BTreeSet::from([2, 4]));
        assert_eq!(removed(&d), [("gh.drop", false), ("gh.rm", true), ("gh.other", false)]);
    }

    #[test]
    fn off_and_an_unevaluated_tenant_count_only_the_floor() {
        for (mode, part) in [(TenantMode::Off, TenantPart::Off), (TenantMode::Enforce, TenantPart::Unavailable)] {
            let d = decide_list(&snapshot(mode, part), "gh", &page());
            assert_eq!(d.hidden, BTreeSet::from([2, 4]), "{mode:?} {part:?}");
            assert_eq!(removed(&d), [("gh.rm", true)], "{mode:?} {part:?}");
        }
    }

    #[test]
    fn an_unavailable_set_hides_only_invalid_names() {
        let snap = PolicySnapshot::new(PolicySet::Unavailable, TenantMode::Enforce, OnUnavailable::Closed);
        let d = decide_list(&snap, "gh", &page());
        assert_eq!((d.hidden, d.entries.len()), (BTreeSet::from([4]), 0));
    }

    #[test]
    fn a_colliding_pair_is_marked_and_decided_with_the_finding() {
        let d = decide_list(
            &snapshot(TenantMode::Enforce, TenantPart::Evaluated),
            "gh",
            &json!({"tools": [{"name": "search"}, {"name": "Search"}, {"name": "drop"}]}),
        );
        assert_eq!(d.collisions, BTreeSet::from([0, 1]));
        // A forbid that reads the findings is dropped by the optimistic evaluation, so the pair stays.
        assert_eq!(d.hidden, BTreeSet::from([2]));
    }

    fn call(params: &str) -> CallRequest {
        let m = parse_message(format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{params}}}"#).as_bytes()).unwrap();
        call_request(&m).unwrap()
    }

    #[test]
    fn the_hold_gives_the_invocation_of_the_call() {
        let c = call(r#"{"name":"Search","arguments":{"q":"a"}}"#);
        let (turn, tool_call) = call_hold("gh", &c);
        let inv = invocation(&tool_call, &turn);
        assert_eq!(inv, call_invocation("gh", &c));
        assert_eq!(inv.declared, Declared::Yes);
        assert_eq!((tool_call.id.as_deref(), tool_call.display_name()), (None, "gh.Search".to_owned()));
    }

    #[test]
    fn a_held_call_is_decided_on_the_qualified_name() {
        let c = call(r#"{"name":"DROP"}"#);
        let (turn, tool_call) = call_hold("gh", &c);
        let out = decide_calls(&snapshot(TenantMode::Enforce, TenantPart::Evaluated), &turn, std::slice::from_ref(&tool_call), &[], &Instant::now);
        assert_eq!(out[0].decision, Decision::Block { code: BlockCode::Policy });
        let ok = call_hold("gh", &call(r#"{"name":"search"}"#));
        let out = decide_calls(&snapshot(TenantMode::Enforce, TenantPart::Evaluated), &ok.0, std::slice::from_ref(&ok.1), &[], &Instant::now);
        assert_eq!(out[0].decision, Decision::Allow);
    }

    #[test]
    fn the_report_entry_follows_the_decision() {
        let (_, tool_call) = call_hold("gh", &call(r#"{"name":"x"}"#));
        let id = Uuid::from_u128(5);
        let blocked = call_reported(&tool_call, &DecidedCall::new(Decision::Block { code: BlockCode::Policy }, None).with_decision_id(id), None);
        assert_eq!(
            (blocked.entry.name.as_str(), blocked.entry.decision, blocked.entry.enforced, blocked.decision_id),
            ("gh.x", ReportDecision::Block, Some(true), Some(id))
        );
        assert_eq!(blocked.call.as_ref().map(|c| (c.namespace.as_deref(), c.name.as_str(), c.id.as_deref())), Some((Some("gh"), "x", None)));
        let observed = call_reported(&tool_call, &DecidedCall::new(Decision::Observe { would: BlockCode::Policy }, None), None);
        assert_eq!(
            (observed.entry.decision, observed.entry.code, observed.entry.enforced),
            (ReportDecision::Allow, Some(BlockCode::Policy), Some(false))
        );
        let allowed = call_reported(&tool_call, &DecidedCall::new(Decision::Allow, None), None);
        assert_eq!((allowed.entry.decision, allowed.entry.code), (ReportDecision::Allow, None));
    }

    /// A snapshot of `floor` and `tenant` (catalog `gh.search`) in `mode`.
    fn pair_snapshot(mode: TenantMode, floor: &str, tenant: &str) -> PolicySnapshot {
        let floor = Arc::new(ToolPolicies::compile_floor(floor).expect("floor"));
        let set = PolicySet::Available {
            policies: Arc::new(ToolPolicies::compile(Arc::clone(&floor), if mode == TenantMode::Off { "" } else { tenant }, &["gh.search".to_owned()]).expect("compile")),
            floor_only: Arc::new(ToolPolicies::compile(floor, "", &[]).expect("floor only")),
            tenant: if mode == TenantMode::Off { TenantPart::Off } else { TenantPart::Evaluated },
            facts: facts(),
        };
        PolicySnapshot::new(set, mode, OnUnavailable::Closed)
    }

    fn injection() -> Vec<Finding> {
        vec![Finding::new("injection_markers", "injection_markers", Severity::Medium, "v1")]
    }

    const PERMIT: &str = r#"@id("p") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);"#;
    const NO_INJECTION: &str = r#"@id("p") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);
        @id("inj") forbid(principal, action, resource) when { context.findings.contains("injection_markers") };"#;

    fn counts(snap: &PolicySnapshot, given: &[Finding]) -> Option<Option<bool>> {
        decide_result(snap, "gh", &call(r#"{"name":"search","arguments":{"q":"x"}}"#), given, &Instant::now).map(|p| p.counts)
    }

    #[test]
    fn a_pair_that_differs_counts_and_the_mode_decides_enforcement() {
        assert_eq!(counts(&pair_snapshot(TenantMode::Enforce, FLOOR, NO_INJECTION), &injection()), Some(Some(true)));
        assert_eq!(counts(&pair_snapshot(TenantMode::LogOnly, FLOOR, NO_INJECTION), &injection()), Some(Some(false)));
        // No policy reads the finding: the pair is decided and does not differ.
        assert_eq!(counts(&pair_snapshot(TenantMode::Enforce, FLOOR, PERMIT), &injection()), Some(None));
    }

    #[test]
    fn no_finding_or_no_policies_decides_no_pair() {
        assert_eq!(counts(&pair_snapshot(TenantMode::Enforce, FLOOR, NO_INJECTION), &[]), None);
        let snap = PolicySnapshot::new(PolicySet::Unavailable, TenantMode::Enforce, OnUnavailable::Closed);
        assert_eq!(counts(&snap, &injection()), None);
    }

    #[test]
    fn a_floor_policy_in_the_difference_is_enforced_in_off_mode() {
        let floor = r#"@id("f-inj") forbid(principal, action, resource) when { context.findings.contains("injection_markers") };"#;
        let pair = decide_result(&pair_snapshot(TenantMode::Off, floor, NO_INJECTION), "gh", &call(r#"{"name":"search"}"#), &injection(), &Instant::now).expect("a pair");
        assert_eq!((pair.counts, pair.basis), (Some(true), PolicyBasis::Policy));
        assert!(pair.cedar.floor_denied, "{:?}", pair.cedar);
    }

    #[test]
    fn b_with_the_same_forbid_as_a_does_not_count() {
        // The forbid does not read the result finding: A and B both deny by it.
        let tenant = r#"@id("p") permit(principal, action in Pgs::Gateway::Action::"InvokeTool", resource);
            @id("t") forbid(principal, action == Pgs::Gateway::Action::"gh.search", resource);"#;
        assert_eq!(counts(&pair_snapshot(TenantMode::Enforce, FLOOR, tenant), &injection()), Some(None));
    }
}
