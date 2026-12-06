// SPDX-License-Identifier: Apache-2.0
//! The decision of one agent tool call.

use std::collections::BTreeSet;
use std::str::FromStr;

use cedar_policy::{AuthorizationError, Authorizer, Context, Decision, Effect, Entities, EntityId, EntityTypeName, EntityUid, Request, RestrictedExpression};

use super::compile::AgentPolicies;
use super::schema::{ACTION_TYPE, INVOKE, INVOKE_UNATTENDED, ORG_TYPE};
use crate::CedarUid;

/// One tool call of an agent, with the facts that the policies can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCall {
    /// The inbox principal, built with `to_cedar_uid`.
    pub principal: CedarUid,
    /// The org of the agent. It is the resource.
    pub org: uuid::Uuid,
    /// The agent PRN.
    pub agent: String,
    /// The tool name.
    pub tool: String,
    /// The risk tier: `read_only`, `internal_write`, `external_write` or `destructive`.
    pub tool_risk: String,
    /// The finding kinds from the screen. Empty if no screen ran.
    pub findings: BTreeSet<String>,
    /// -1 for no finding, else the `Severity::as_long` of the highest finding.
    pub max_severity: i64,
    /// True only if a working screen ran with detection on.
    pub screened: bool,
    /// The thread id.
    pub thread: String,
    /// The turn number.
    pub turn: i64,
}

/// The decision for one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDecision {
    /// The call may go on.
    Allow,
    /// The call is denied.
    Deny,
    /// The call needs a human approval.
    Defer,
}

/// The result of one action check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    /// Whether the action is permitted. An error never permits.
    pub permitted: bool,
    /// The `@id` values of the policies that decided, sorted. This is Cedar's determining set: the
    /// satisfied `forbid` policies if one is satisfied, else the satisfied permits.
    pub determining: Vec<String>,
    /// The `@id` values of the policies that failed to evaluate, sorted.
    pub errored: Vec<String>,
    /// The `@id` values of the policies of `errored` whose effect is `forbid`, sorted. An errored
    /// `forbid` denies, so `permitted` is false and `determining` then holds the satisfied
    /// `forbid` policies if one is satisfied, else the satisfied permits.
    /// A policy with no meta entry counts as a `forbid`.
    pub errored_forbids: Vec<String>,
}

impl ActionOutcome {
    fn denied() -> Self {
        Self {
            permitted: false,
            determining: Vec::new(),
            errored: Vec::new(),
            errored_forbids: Vec::new(),
        }
    }
}

/// The verdict of `decide_agent_call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentVerdict {
    /// The decision.
    pub decision: AgentDecision,
    /// The outcome of `InvokeTool`.
    pub invoke: ActionOutcome,
    /// The outcome of `InvokeToolUnattended`. `None` when `InvokeTool` did not permit.
    pub unattended: Option<ActionOutcome>,
    /// True when the request could not be built or evaluated. The decision is then `Deny`.
    pub failed: bool,
}

fn uid(entity_type: &str, id: &str) -> Option<EntityUid> {
    Some(EntityUid::from_type_name_and_id(EntityTypeName::from_str(entity_type).ok()?, EntityId::new(id)))
}

fn string(s: &str) -> RestrictedExpression {
    RestrictedExpression::new_string(s.to_owned())
}

fn context(call: &AgentCall) -> Option<Context> {
    let session = RestrictedExpression::new_record([("thread".to_owned(), string(&call.thread)), ("turn".to_owned(), RestrictedExpression::new_long(call.turn))]).ok()?;
    Context::from_pairs([
        ("tool".to_owned(), string(&call.tool)),
        ("tool_risk".to_owned(), string(&call.tool_risk)),
        ("agent".to_owned(), string(&call.agent)),
        ("findings".to_owned(), RestrictedExpression::new_set(call.findings.iter().map(|k| string(k)))),
        ("max_severity".to_owned(), RestrictedExpression::new_long(call.max_severity)),
        ("screened".to_owned(), RestrictedExpression::new_bool(call.screened)),
        ("session".to_owned(), session),
    ])
    .ok()
}

/// Evaluate one action. `None` if the request cannot be built.
fn evaluate(call: &AgentCall, action: &str, policies: &AgentPolicies) -> Option<ActionOutcome> {
    let request = Request::new(
        uid(&call.principal.entity_type, &call.principal.entity_id)?,
        uid(ACTION_TYPE, action)?,
        uid(ORG_TYPE, &call.org.as_hyphenated().to_string())?,
        context(call)?,
        None,
    )
    .ok()?;
    let response = Authorizer::new().is_authorized(&request, &policies.set, &Entities::empty());
    let diagnostics = response.diagnostics();
    let name = |id: &cedar_policy::PolicyId| policies.meta.get(id).map_or_else(|| id.to_string(), |(n, _)| n.clone());
    let mut errored_forbids: Vec<String> = Vec::new();
    let mut errored: Vec<String> = diagnostics
        .errors()
        .map(|e| {
            let AuthorizationError::PolicyEvaluationError(pe) = e;
            let policy = name(pe.policy_id());
            // A policy with no meta entry has an unknown effect: count it as a forbid (fail closed).
            if policies.meta.get(pe.policy_id()).is_none_or(|(_, effect)| *effect == Effect::Forbid) {
                errored_forbids.push(policy.clone());
            }
            policy
        })
        .collect();
    let mut determining: Vec<String> = diagnostics.reason().map(name).collect();
    errored.sort();
    errored_forbids.sort();
    determining.sort();
    Some(ActionOutcome {
        permitted: response.decision() == Decision::Allow && errored_forbids.is_empty(),
        determining,
        errored,
        errored_forbids,
    })
}

/// Decide one tool call. Pure: no I/O, no clock, no global state.
///
/// `InvokeTool` is evaluated first. `InvokeToolUnattended` is evaluated only if `InvokeTool`
/// permits. A request that cannot be built or evaluated gives `Deny` with `failed` true.
#[must_use]
pub fn decide_agent_call(call: &AgentCall, policies: &AgentPolicies) -> AgentVerdict {
    let failed = || AgentVerdict {
        decision: AgentDecision::Deny,
        invoke: ActionOutcome::denied(),
        unattended: None,
        failed: true,
    };
    let Some(invoke) = evaluate(call, INVOKE, policies) else {
        return failed();
    };
    if !invoke.permitted {
        return AgentVerdict {
            decision: AgentDecision::Deny,
            invoke,
            unattended: None,
            failed: false,
        };
    }
    let Some(unattended) = evaluate(call, INVOKE_UNATTENDED, policies) else {
        return failed();
    };
    let decision = if unattended.permitted { AgentDecision::Allow } else { AgentDecision::Defer };
    AgentVerdict {
        decision,
        invoke,
        unattended: Some(unattended),
        failed: false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::agent_policy::AGENT_SCHEMA_REVISION;

    fn call() -> AgentCall {
        AgentCall {
            principal: CedarUid {
                entity_type: "Pgs::Iam::Principal".to_owned(),
                entity_id: "0190a1d4-0000-7000-8000-000000000003".to_owned(),
            },
            org: uuid::Uuid::from_u128(0xaa),
            agent: "prn:pgs:agents:::agent/a".to_owned(),
            tool: "t".to_owned(),
            tool_risk: "read_only".to_owned(),
            findings: BTreeSet::new(),
            max_severity: -1,
            screened: true,
            thread: "thread-1".to_owned(),
            turn: 1,
        }
    }

    /// A-M2: an errored policy with no meta entry counts as a forbid, so the code fails closed on
    /// its own and does not trust that `load` filled the meta map for every policy.
    #[test]
    fn an_errored_policy_with_no_meta_entry_denies() {
        let text = r#"@id("p") permit(principal, action, resource);
@id("e") permit(principal, action, resource) when { context.tool < 3 };"#;
        let mut policies = AgentPolicies::load(text, AGENT_SCHEMA_REVISION).expect("the set loads");
        // Keep the meta entry of the clean permit only.
        policies.meta = policies.meta.into_iter().filter(|(_, (id, _))| id == "p").collect::<BTreeMap<_, _>>();
        let v = decide_agent_call(&call(), &policies);
        assert_eq!(v.invoke.errored.len(), 1, "{v:?}");
        assert!(!v.invoke.permitted, "an errored policy of unknown effect must not let the call through: {v:?}");
        assert_eq!(v.decision, AgentDecision::Deny);
    }
}
