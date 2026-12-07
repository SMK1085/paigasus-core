// SPDX-License-Identifier: Apache-2.0
#![cfg(feature = "tool-policy")]
//! The decision of one agent tool call (SMA-793, spec § 5.2 and § 5.3).

use std::collections::BTreeSet;

use paigasus_kernel::agent_policy::{AGENT_SCHEMA_REVISION, AgentCall, AgentDecision, AgentLoadError, AgentPolicies, DEFAULT_AGENT_POLICY, compile, decide_agent_call};
use paigasus_kernel::{CedarUid, Prn, to_cedar_uid};

const PRINCIPAL: &str = "0190a1d4-0000-7000-8000-000000000003";

fn call(tier: &str, findings: &[&str], max: i64, screened: bool) -> AgentCall {
    AgentCall {
        principal: CedarUid {
            entity_type: "Pgs::Iam::Principal".to_owned(),
            entity_id: PRINCIPAL.to_owned(),
        },
        org: uuid::Uuid::parse_str("0190a100-0000-7000-8000-0000000000aa").unwrap(),
        agent: "prn:pgs:agents:::agent/0190a1d4-0000-7000-8000-000000000009".to_owned(),
        tool: "t".to_owned(),
        tool_risk: tier.to_owned(),
        findings: findings.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>(),
        max_severity: max,
        screened,
        thread: "thread-1".to_owned(),
        turn: 1,
    }
}

fn call_tool(tool: &str, tier: &str, max: i64) -> AgentCall {
    AgentCall {
        tool: tool.to_owned(),
        ..call(tier, &[], max, true)
    }
}

fn load(text: &str) -> AgentPolicies {
    AgentPolicies::load(text, AGENT_SCHEMA_REVISION).expect("the set loads")
}

fn compiled(text: &str) -> AgentPolicies {
    let c = compile(text).expect("the set compiles");
    AgentPolicies::load(&c.cedar, c.schema_revision).expect("the set loads")
}

const PERMIT_INVOKE: &str = r#"@id("pi") permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource);"#;
const PERMIT_UNATTENDED: &str = r#"@id("pu") permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource);"#;

#[test]
fn the_decision_table_holds() {
    let c = call("read_only", &[], -1, true);

    let none = compiled(PERMIT_UNATTENDED);
    let v = decide_agent_call(&c, &none);
    assert_eq!(v.decision, AgentDecision::Deny);
    assert!(v.unattended.is_none());
    assert!(!v.failed);

    let both = compiled(&format!("{PERMIT_INVOKE}\n{PERMIT_UNATTENDED}"));
    let v = decide_agent_call(&c, &both);
    assert_eq!(v.decision, AgentDecision::Allow);
    assert_eq!(v.invoke.determining, ["pi"]);
    assert_eq!(v.unattended.expect("asked").determining, ["pu"]);

    let only = compiled(PERMIT_INVOKE);
    let v = decide_agent_call(&c, &only);
    assert_eq!(v.decision, AgentDecision::Defer);
    assert!(!v.unattended.expect("asked").permitted);
}

#[test]
fn the_default_bundle_maps_the_four_tiers() {
    let p = compiled(DEFAULT_AGENT_POLICY);
    let d = |tier: &str| decide_agent_call(&call(tier, &[], -1, true), &p).decision;
    assert_eq!(d("read_only"), AgentDecision::Allow);
    assert_eq!(d("internal_write"), AgentDecision::Allow);
    assert_eq!(d("external_write"), AgentDecision::Defer);
    assert_eq!(d("destructive"), AgentDecision::Deny);
}

#[test]
fn a_high_finding_denies_every_tier() {
    let p = compiled(DEFAULT_AGENT_POLICY);
    for tier in ["read_only", "internal_write", "external_write", "destructive"] {
        let v = decide_agent_call(&call(tier, &["secret"], 3, true), &p);
        assert_eq!(v.decision, AgentDecision::Deny, "{tier}");
        assert_eq!(v.invoke.determining, ["default-detector-block"], "{tier}");
    }
}

#[test]
fn an_errored_forbid_denies() {
    let p = load(
        r#"@id("p") permit(principal, action, resource);
@id("f") forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.tool < 3 };"#,
    );
    let v = decide_agent_call(&call("read_only", &[], -1, true), &p);
    assert_eq!(v.decision, AgentDecision::Deny);
    assert_eq!(v.invoke.errored, ["f"]);
    assert!(!v.failed);
}

/// SMA-793 sweep: an errored `forbid` is named in `errored_forbids`, and `determining` still holds
/// the satisfied permit. An errored permit is in `errored` only.
#[test]
fn an_errored_forbid_is_named_apart_from_an_errored_permit() {
    let p = load(
        r#"@id("p") permit(principal, action, resource);
@id("f") forbid(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.tool < 3 };
@id("e") permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource) when { context.tool < 3 };"#,
    );
    let v = decide_agent_call(&call("read_only", &[], -1, true), &p);
    assert_eq!(v.decision, AgentDecision::Deny);
    assert_eq!(v.invoke.determining, ["p"]);
    assert_eq!(v.invoke.errored, ["e", "f"]);
    assert_eq!(v.invoke.errored_forbids, ["f"]);

    let permit_only = load(r#"@id("e") permit(principal, action, resource) when { context.tool < 3 };"#);
    let v = decide_agent_call(&call("read_only", &[], -1, true), &permit_only);
    assert_eq!(v.invoke.errored, ["e"]);
    assert!(v.invoke.errored_forbids.is_empty());
}

#[test]
fn an_errored_permit_does_not_permit() {
    let p = load(r#"@id("p") permit(principal, action, resource) when { context.tool < 3 };"#);
    let v = decide_agent_call(&call("read_only", &[], -1, true), &p);
    assert_eq!(v.decision, AgentDecision::Deny);
    assert_eq!(v.invoke.errored, ["p"]);
}

#[test]
fn only_after_a_clean_screen_permits_a_clean_screen() {
    let text = r#"@id("clean-destructive")
permit(principal, action == Pgs::Agents::Action::"InvokeTool", resource)
when { context.tool_risk == "destructive" && context.screened && context.max_severity < 2 && !context.findings.contains("detector_error") };
@id("unattended-destructive")
permit(principal, action == Pgs::Agents::Action::"InvokeToolUnattended", resource)
when { context.tool_risk == "destructive" };"#;
    let p = compiled(text);
    assert_eq!(decide_agent_call(&call("destructive", &[], -1, true), &p).decision, AgentDecision::Allow);
    assert_eq!(decide_agent_call(&call("destructive", &[], -1, false), &p).decision, AgentDecision::Deny);
    assert_eq!(decide_agent_call(&call("destructive", &["detector_error"], -1, true), &p).decision, AgentDecision::Deny);
}

#[test]
fn a_newer_revision_is_a_load_failure() {
    let err = AgentPolicies::load(DEFAULT_AGENT_POLICY, 2).map(|_| ()).unwrap_err();
    assert_eq!(err, AgentLoadError::UnknownRevision { got: 2, known: 1 });
}

#[test]
fn the_principal_literal_matches_the_gateway_uid() {
    let id = "0190a1d4-0000-7000-8000-0000000000bb";
    let prn = Prn::parse(&format!("prn:pgs:iam:::principal/{id}")).unwrap();
    let text = format!(r#"@id("one") permit(principal == Pgs::Iam::Principal::"{id}", action, resource);"#);
    let p = compiled(&text);
    let mut c = call("read_only", &[], -1, true);
    c.principal = to_cedar_uid(&prn);
    assert_eq!(decide_agent_call(&c, &p).decision, AgentDecision::Allow);
    // Another principal does not match.
    assert_eq!(decide_agent_call(&call("read_only", &[], -1, true), &p).decision, AgentDecision::Deny);
}

#[test]
fn a_request_that_cannot_be_built_fails_closed() {
    let p = compiled(r#"@id("all") permit(principal, action, resource);"#);
    let mut c = call("read_only", &[], -1, true);
    c.principal.entity_type = "not a valid type!".to_owned();
    let v = decide_agent_call(&c, &p);
    assert!(v.failed);
    assert_ne!(v.decision, AgentDecision::Allow);
    assert_eq!(v.decision, AgentDecision::Deny);
    assert!(!v.invoke.permitted);
    assert!(v.unattended.is_none());
}

#[test]
fn the_default_bundle_permits_send_message_unattended() {
    let p = compiled(DEFAULT_AGENT_POLICY);
    let v = decide_agent_call(&call_tool("send_message", "external_write", -1), &p);
    assert_eq!(v.decision, AgentDecision::Allow);
    assert!(v.unattended.expect("asked").permitted);
}

#[test]
fn the_default_bundle_still_defers_another_external_write_tool() {
    let p = compiled(DEFAULT_AGENT_POLICY);
    let v = decide_agent_call(&call_tool("create_ticket", "external_write", -1), &p);
    assert_eq!(v.decision, AgentDecision::Defer);
}

#[test]
fn send_message_with_a_wrong_tier_is_not_permitted_unattended() {
    // The extra permit makes `InvokeTool` pass for any tier, so only the
    // `tool_risk == "external_write"` guard of the unattended rule can stop the call.
    let p = compiled(&format!("{DEFAULT_AGENT_POLICY}\n{PERMIT_INVOKE}"));
    let v = decide_agent_call(&call_tool("send_message", "destructive", -1), &p);
    assert_eq!(v.decision, AgentDecision::Defer);
}

#[test]
fn a_high_finding_still_denies_send_message() {
    let p = compiled(DEFAULT_AGENT_POLICY);
    assert_eq!(decide_agent_call(&call_tool("send_message", "external_write", 3), &p).decision, AgentDecision::Deny);
}
