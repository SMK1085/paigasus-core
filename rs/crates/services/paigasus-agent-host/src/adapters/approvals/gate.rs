// SPDX-License-Identifier: Apache-2.0

//! `RunDeferGate`: the deferral preconditions of one run (spec §6.3, C4, C39, C41).
//!
//! The decider asks the gate only when the policy defers a call. The gate checks the rows of the
//! precondition table in a fixed order and gives the first row that fails. Before the table, it
//! looks for the pair of the call in the one-shot multiset of approved calls (C4). That step runs
//! also when `[approvals]` is absent (C39).
//!
//! The worker reads the inputs at the start of the run (C23): the principal kind of the run-start
//! check, the delivery channel, the open approval requests of the inbox and the pairs with an
//! unknown outcome of the thread. The gate counts the calls that it lets defer in this run, so
//! the open limit counts them too.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::deferral::approval::approval_prompt;
use paigasus_agent_host_core::jcs::numbers_survive_f64;
use paigasus_agent_host_core::permission::{
    APPROVAL_LIMIT, APPROVAL_NEEDED, APPROVAL_NO_APPROVER, APPROVAL_NO_CHANNEL, APPROVAL_UNHASHABLE, DeferGate, FinalDecision, GateVerdict, PrincipalKind, ToolCall, ToolCallRecord, code,
};

use super::hash::args_hash;

/// The inputs of the gate, read once at the start of a run.
#[derive(Clone, PartialEq, Eq)]
pub struct DeferInputs {
    /// `[approvals]` is configured.
    pub approvals_on: bool,
    /// The run resumes a deferred thread (C39). Helikon then must accept the resolutions, also
    /// on a replica with no `[approvals]`.
    pub resuming: bool,
    /// `approvals.max_open_per_inbox`.
    pub max_open: u32,
    /// The kind of the inbox principal from the run-start check.
    pub kind: PrincipalKind,
    /// The inbox principal has at least one enabled delivery channel.
    pub has_channel: bool,
    /// The open approval requests of the inbox at the start of the run.
    pub open_at_start: u32,
    /// The `(tool, args_hash)` pairs of the resolved rows of the thread with the outcome
    /// `outcome_unknown` (C53).
    pub unknown_pairs: BTreeSet<(String, ArgsHash)>,
    /// The approved calls of this run: `(tool, args_hash, approver PRN)`, one entry per approved
    /// row (C4).
    pub approved: Vec<(String, ArgsHash, String)>,
}

impl DeferInputs {
    /// The inputs of a run with approvals off and no approved call.
    #[must_use]
    pub fn off() -> Self {
        Self {
            approvals_on: false,
            resuming: false,
            max_open: 0,
            kind: PrincipalKind::Unspecified,
            has_channel: false,
            open_at_start: 0,
            unknown_pairs: BTreeSet::new(),
            approved: Vec::new(),
        }
    }
}

impl std::fmt::Debug for DeferInputs {
    // The pairs and the approver PRNs stay out of `Debug` output: only their counts.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeferInputs")
            .field("approvals_on", &self.approvals_on)
            .field("resuming", &self.resuming)
            .field("max_open", &self.max_open)
            .field("kind", &self.kind)
            .field("has_channel", &self.has_channel)
            .field("open_at_start", &self.open_at_start)
            .field("unknown_pairs", &self.unknown_pairs.len())
            .field("approved", &self.approved.len())
            .finish()
    }
}

/// The state of the gate that changes during the run.
struct GateState {
    /// The calls that this run let defer.
    deferred: u32,
    /// The approved calls that are not used up.
    approved: Vec<(String, ArgsHash, String)>,
}

/// The deferral gate of one run. A flush turn and a run with no `[approvals]` and no approved
/// call use [`RunDeferGate::none`].
pub struct RunDeferGate {
    approvals_on: bool,
    resuming: bool,
    max_open: u32,
    kind: PrincipalKind,
    has_channel: bool,
    open_at_start: u32,
    unknown_pairs: BTreeSet<(String, ArgsHash)>,
    state: Mutex<GateState>,
}

impl RunDeferGate {
    #[must_use]
    pub fn new(inputs: DeferInputs) -> Self {
        Self {
            approvals_on: inputs.approvals_on,
            resuming: inputs.resuming,
            max_open: inputs.max_open,
            kind: inputs.kind,
            has_channel: inputs.has_channel,
            open_at_start: inputs.open_at_start,
            unknown_pairs: inputs.unknown_pairs,
            state: Mutex::new(GateState {
                deferred: 0,
                approved: inputs.approved,
            }),
        }
    }

    /// The gate of a turn that cannot defer: approvals off and no approved call. Every deferred
    /// call gets `APPROVAL_NEEDED`.
    #[must_use]
    pub fn none() -> Self {
        Self::new(DeferInputs::off())
    }

    /// True when the run context must accept deferred calls (C39): `[approvals]` is configured,
    /// or the run resumes a deferred thread. On a resuming run with no `[approvals]`, a new Defer
    /// still gets `APPROVAL_NEEDED` from the gate.
    #[must_use]
    pub fn deferral_on(&self) -> bool {
        self.approvals_on || self.resuming
    }

    /// Undo the effect of one verdict whose record was not written. The call was denied with the
    /// failure text, so it did not use up its approval and did not defer: the approved entry
    /// comes back, and the deferred count goes down by one. `record` is the record that the
    /// decider tried to write.
    pub fn undo(&self, call: &ToolCall, record: &ToolCallRecord) {
        let mut state = self.lock();
        if let Some(approver) = &record.approver_prn {
            state.approved.push((call.tool.clone(), args_hash(&call.args), approver.clone()));
        } else if record.decision == FinalDecision::Defer {
            state.deferred = state.deferred.saturating_sub(1);
        }
    }

    /// True when the run holds an approved call that is not used up.
    #[must_use]
    pub fn has_approved(&self) -> bool {
        !self.lock().approved.is_empty()
    }

    /// True when `tool` and `args` match an approved call that is not used up (C4), by the rule of
    /// the gate. It does not use up the entry. The run context then re-checks the call with the
    /// facts of its deferring turn (spec §6.3).
    #[must_use]
    pub fn matches_approved(&self, tool: &str, args: &serde_json::Value) -> bool {
        let state = self.lock();
        if state.approved.is_empty() || !numbers_survive_f64(args) {
            return false;
        }
        let hash = args_hash(args);
        state.approved.iter().any(|(t, h, _)| t == tool && *h == hash)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        // The state is two plain values. A panic that held the lock cannot leave them half set.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for RunDeferGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunDeferGate")
            .field("approvals_on", &self.approvals_on)
            .field("resuming", &self.resuming)
            .finish_non_exhaustive()
    }
}

/// A Deny verdict with a fixed text and its code.
fn deny(reason: &'static str, code: &'static str) -> GateVerdict {
    GateVerdict::Deny { reason, code }
}

impl DeferGate for RunDeferGate {
    fn gate(&self, call: &ToolCall) -> GateVerdict {
        let hashable = numbers_survive_f64(&call.args);
        let mut state = self.lock();
        // C4: an approved pair skips the table, once. A number that does not survive `f64` makes
        // the hash lossy, so such a call never matches an approved pair.
        if hashable && !state.approved.is_empty() {
            let hash = args_hash(&call.args);
            if let Some(at) = state.approved.iter().position(|(tool, h, _)| *tool == call.tool && *h == hash) {
                let (_, _, approver_prn) = state.approved.swap_remove(at);
                return GateVerdict::Approved { approver_prn };
            }
        }
        if !self.approvals_on {
            return deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED);
        }
        // C24: only a user can approve. A service account, an unspecified kind and an older IAM
        // fail closed.
        if self.kind != PrincipalKind::User {
            return deny(APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER);
        }
        if !hashable {
            return deny(APPROVAL_UNHASHABLE, code::APPROVAL_UNHASHABLE);
        }
        if !self.has_channel {
            return deny(APPROVAL_NO_CHANNEL, code::APPROVAL_NO_CHANNEL);
        }
        if u64::from(self.open_at_start) + u64::from(state.deferred) >= u64::from(self.max_open) {
            return deny(APPROVAL_LIMIT, code::APPROVAL_LIMIT);
        }
        state.deferred += 1;
        let warning = self.unknown_pairs.contains(&(call.tool.clone(), args_hash(&call.args)));
        GateVerdict::Defer {
            prompt: approval_prompt(&call.tool, warning),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::permission::{Basis, ScreenMessages, ScreenRecord};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;

    const TOOL: &str = "send_email";
    const APPROVER: &str = "prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000009";

    fn call(tool: &str, args: Value) -> ToolCall {
        let org = Uuid::from_u128(1);
        ToolCall {
            agent: AgentId::new(org, Uuid::from_u128(2)),
            principal: PrincipalId::from_uuid(Uuid::from_u128(3)),
            run: RunId::new(org, Uuid::from_u128(4)),
            thread: ThreadId::from_uuid(Uuid::from_u128(5)),
            turn: 1,
            call_index: 0,
            tool: tool.to_owned(),
            tier: None,
            args,
            schema: None,
            messages: Arc::new(ScreenMessages {
                instructions: String::new(),
                first_user: String::new(),
                latest_user: String::new(),
            }),
        }
    }

    fn args() -> Value {
        json!({"to": "a@example.test", "n": 1})
    }

    /// Inputs where every precondition holds: one open request of twenty.
    fn passing() -> DeferInputs {
        DeferInputs {
            approvals_on: true,
            resuming: false,
            max_open: 20,
            kind: PrincipalKind::User,
            has_channel: true,
            open_at_start: 1,
            unknown_pairs: BTreeSet::new(),
            approved: Vec::new(),
        }
    }

    fn code_of(verdict: &GateVerdict) -> &'static str {
        match verdict {
            GateVerdict::Deny { code, .. } => code,
            GateVerdict::Defer { .. } => "defer",
            GateVerdict::Approved { .. } => "approved",
        }
    }

    fn defer() -> GateVerdict {
        GateVerdict::Defer { prompt: approval_prompt(TOOL, false) }
    }

    /// The table order of §6.3: all inputs fail, then each fix moves the verdict to the next row.
    #[test]
    fn the_gate_checks_in_the_table_order() {
        let big = json!({"n": 9_007_199_254_740_993_u64});
        let mut inputs = DeferInputs {
            approvals_on: false,
            resuming: false,
            max_open: 1,
            kind: PrincipalKind::ServiceAccount,
            has_channel: false,
            open_at_start: 1,
            unknown_pairs: BTreeSet::new(),
            approved: Vec::new(),
        };
        let verdict = |inputs: &DeferInputs, args: &Value| RunDeferGate::new(inputs.clone()).gate(&call(TOOL, args.clone()));
        assert_eq!(verdict(&inputs, &big), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
        inputs.approvals_on = true;
        assert_eq!(verdict(&inputs, &big), deny(APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER));
        inputs.kind = PrincipalKind::User;
        assert_eq!(verdict(&inputs, &big), deny(APPROVAL_UNHASHABLE, code::APPROVAL_UNHASHABLE));
        assert_eq!(verdict(&inputs, &args()), deny(APPROVAL_NO_CHANNEL, code::APPROVAL_NO_CHANNEL));
        inputs.has_channel = true;
        assert_eq!(verdict(&inputs, &args()), deny(APPROVAL_LIMIT, code::APPROVAL_LIMIT));
        inputs.max_open = 2;
        assert_eq!(verdict(&inputs, &args()), defer());
    }

    #[test]
    fn a_service_account_inbox_gets_no_approver() {
        let gate = RunDeferGate::new(DeferInputs {
            kind: PrincipalKind::ServiceAccount,
            ..passing()
        });
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER));
    }

    /// C24: an older IAM sends no kind. It reads as `Unspecified` and fails closed.
    #[test]
    fn an_unspecified_kind_gets_no_approver() {
        let gate = RunDeferGate::new(DeferInputs {
            kind: PrincipalKind::Unspecified,
            ..passing()
        });
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NO_APPROVER, code::APPROVAL_NO_APPROVER));
    }

    #[test]
    fn a_big_integer_is_unhashable() {
        let gate = RunDeferGate::new(passing());
        for big in [json!({"n": 9_007_199_254_740_993_u64}), json!([1, {"n": -9_007_199_254_740_993_i64}])] {
            assert_eq!(gate.gate(&call(TOOL, big)), deny(APPROVAL_UNHASHABLE, code::APPROVAL_UNHASHABLE));
        }
        // Control: 2^53 survives, and a float always survives.
        assert_eq!(gate.gate(&call(TOOL, json!({"n": 9_007_199_254_740_992_u64, "f": 1.5e300}))), defer());
    }

    /// `max_open = 2` and one open request at the start: the first call defers, the second meets
    /// the limit.
    #[test]
    fn the_limit_counts_this_runs_deferrals() {
        let gate = RunDeferGate::new(DeferInputs { max_open: 2, ..passing() });
        assert_eq!(gate.gate(&call(TOOL, args())), defer());
        assert_eq!(gate.gate(&call(TOOL, json!({"other": true}))), deny(APPROVAL_LIMIT, code::APPROVAL_LIMIT));
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_LIMIT, code::APPROVAL_LIMIT));
    }

    /// C4: two calls of one approved pair. The first uses up the entry, the second meets the
    /// preconditions like a new call.
    #[test]
    fn the_multiset_bypass_is_one_shot() {
        let gate = RunDeferGate::new(DeferInputs {
            approved: vec![(TOOL.to_owned(), args_hash(&args()), APPROVER.to_owned())],
            has_channel: false,
            ..passing()
        });
        assert_eq!(gate.gate(&call(TOOL, args())), GateVerdict::Approved { approver_prn: APPROVER.to_owned() });
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NO_CHANNEL, code::APPROVAL_NO_CHANNEL));
    }

    /// Two entries of one pair approve two calls, and only the pair of the entry matches.
    #[test]
    fn each_entry_approves_one_call_of_its_own_pair() {
        let approved = |tool: &str| (tool.to_owned(), args_hash(&args()), APPROVER.to_owned());
        let gate = RunDeferGate::new(DeferInputs {
            approvals_on: false,
            approved: vec![approved(TOOL), approved(TOOL)],
            ..passing()
        });
        // Another tool and other arguments do not match.
        assert_eq!(gate.gate(&call("other_tool", args())), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
        assert_eq!(gate.gate(&call(TOOL, json!({"to": "b@example.test", "n": 1}))), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
        assert_eq!(code_of(&gate.gate(&call(TOOL, args()))), "approved");
        assert_eq!(code_of(&gate.gate(&call(TOOL, args()))), "approved");
        assert_eq!(code_of(&gate.gate(&call(TOOL, args()))), code::APPROVAL_NEEDED);
    }

    /// A number beyond 2^53 makes the hash lossy: 2^53 + 1 hashes like 2^53. Such a call must not
    /// use the approval of the other number.
    #[test]
    fn a_lossy_number_does_not_match_an_approved_pair() {
        let approved_args = json!({"n": 9_007_199_254_740_992_u64});
        let lossy = json!({"n": 9_007_199_254_740_993_u64});
        assert_eq!(args_hash(&approved_args), args_hash(&lossy), "precondition: the two hashes collide");
        let gate = RunDeferGate::new(DeferInputs {
            approved: vec![(TOOL.to_owned(), args_hash(&approved_args), APPROVER.to_owned())],
            ..passing()
        });
        assert_eq!(gate.gate(&call(TOOL, lossy)), deny(APPROVAL_UNHASHABLE, code::APPROVAL_UNHASHABLE));
        assert_eq!(code_of(&gate.gate(&call(TOOL, approved_args))), "approved", "control: the entry is still there");
    }

    /// C39: the bypass runs before the `[approvals]` row, so it works on a replica with no
    /// `[approvals]` and for any principal kind.
    #[test]
    fn the_bypass_works_without_approvals() {
        let gate = RunDeferGate::new(DeferInputs {
            approved: vec![(TOOL.to_owned(), args_hash(&args()), APPROVER.to_owned())],
            ..DeferInputs::off()
        });
        assert_eq!(gate.gate(&call(TOOL, args())), GateVerdict::Approved { approver_prn: APPROVER.to_owned() });
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
    }

    /// C39: a resuming run has deferral on, also with no `[approvals]`, so Helikon accepts the
    /// resolutions. A new Defer in that run still gets `APPROVAL_NEEDED`.
    #[test]
    fn a_resuming_run_has_deferral_on_without_approvals() {
        assert!(!RunDeferGate::new(DeferInputs::off()).deferral_on(), "control: no resume, no approvals");
        let gate = RunDeferGate::new(DeferInputs { resuming: true, ..DeferInputs::off() });
        assert!(gate.deferral_on());
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
    }

    /// C53: the prompt gets the warning line only for a pair with an unknown outcome.
    #[test]
    fn the_warning_line_appears_for_an_unknown_pair() {
        let gate = RunDeferGate::new(DeferInputs {
            unknown_pairs: BTreeSet::from([(TOOL.to_owned(), args_hash(&args()))]),
            ..passing()
        });
        assert_eq!(gate.gate(&call(TOOL, args())), GateVerdict::Defer { prompt: approval_prompt(TOOL, true) });
        assert_eq!(gate.gate(&call(TOOL, json!({"to": "b@example.test"}))), defer(), "other arguments: no warning");
        assert_eq!(
            gate.gate(&call("other_tool", args())),
            GateVerdict::Defer {
                prompt: approval_prompt("other_tool", false)
            },
            "another tool: no warning"
        );
    }

    #[test]
    fn the_none_gate_never_defers() {
        let gate = RunDeferGate::none();
        assert!(!gate.deferral_on());
        assert_eq!(gate.gate(&call(TOOL, args())), deny(APPROVAL_NEEDED, code::APPROVAL_NEEDED));
        assert!(RunDeferGate::new(passing()).deferral_on());
    }

    fn record(decision: FinalDecision, approver_prn: Option<&str>) -> ToolCallRecord {
        ToolCallRecord {
            decision,
            basis: if approver_prn.is_some() { Basis::Approval } else { Basis::Policy },
            verdict: None,
            screen: ScreenRecord::NotNeeded,
            reason_code: "",
            approver_prn: approver_prn.map(str::to_owned),
        }
    }

    /// Task 8 review: a verdict whose record was not written gives its entry back. An approved
    /// call that the failure denied can use its approval on a later try, and a deferral that did
    /// not happen does not count toward the limit.
    #[test]
    fn an_unwritten_verdict_is_undone() {
        let gate = RunDeferGate::new(DeferInputs {
            approved: vec![(TOOL.to_owned(), args_hash(&args()), APPROVER.to_owned())],
            max_open: 2,
            ..passing()
        });
        let c = call(TOOL, args());
        assert_eq!(code_of(&gate.gate(&c)), "approved");
        gate.undo(&c, &record(FinalDecision::Allow, Some(APPROVER)));
        assert_eq!(code_of(&gate.gate(&c)), "approved", "the entry came back");

        assert_eq!(gate.gate(&c), defer());
        gate.undo(&c, &record(FinalDecision::Defer, None));
        assert_eq!(gate.gate(&c), defer(), "the count went down");
        assert_eq!(code_of(&gate.gate(&c)), code::APPROVAL_LIMIT);

        // A Deny record changes nothing.
        gate.undo(&c, &record(FinalDecision::Deny, None));
        assert_eq!(code_of(&gate.gate(&c)), code::APPROVAL_LIMIT);
    }

    #[test]
    fn the_debug_form_holds_no_pair() {
        let inputs = DeferInputs {
            approved: vec![(TOOL.to_owned(), args_hash(&args()), APPROVER.to_owned())],
            ..passing()
        };
        let text = format!("{inputs:?} {:?}", RunDeferGate::new(inputs.clone()));
        assert!(!text.contains(TOOL) && !text.contains(APPROVER), "{text}");
    }
}
