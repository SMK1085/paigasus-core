// SPDX-License-Identifier: Apache-2.0

//! The resolution step of a deferred thread at claim time (spec §6.11, C34).
//!
//! The worker classifies the `passed` events of every claim before it renders anything. A trigger
//! never goes to the model (A8). The [`ResolutionStore`](super::ports::ResolutionStore) then
//! resolves the live rows of the thread in one fenced transaction: the run waits, is skipped,
//! closes the thread or goes on with the approved calls marked `executing`.

use paigasus_agent_host_core::deferral::classify::{APPROVAL_SOURCE, EventClass, EventFacts, classify_event};
use paigasus_agent_host_core::deferral::plan::{ResumeResolution, SessionFacts};
use paigasus_agent_host_core::deferral::{ArgsHash, PendingToolCallState, ResolutionOutcome};
use paigasus_agent_host_core::ids::{DeferralId, EventId, PendingCallId, RunId, ThreadId};
use paigasus_agent_host_core::inbox::InboxEvent;
use paigasus_agent_host_core::run::LeaseToken;
use paigasus_agent_host_core::timer::TIMER_SOURCE_SYSTEM;

/// What the resolution step did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionStep {
    /// The thread has no live row (or no open deferral), and the batch holds an event that is not
    /// a trigger. The run goes on as a normal run, with the triggers removed. Nothing was written.
    NotDeferred,
    /// A row is still open. The run is `waiting`, the triggers are `done` and the other events
    /// are parked again. The claim is finished, and no model call runs.
    Waited,
    /// The batch held only triggers, and the thread has no live row. The run is `skipped` and the
    /// triggers are `done`. The claim is finished, and no model call runs.
    Skipped,
    /// The marker commit landed: every approved call of the turn is `executing` by this run. The
    /// run goes on with one resolution for each row of the deferred turn, in id order.
    Resume { calls: Vec<ResumeCall> },
    /// The rows do not agree with the session (§6.11 step 7). The step closed the thread with the
    /// thread-close cleanup, with the outcome `refused` for `refused` and `abandoned` for every
    /// other live row. The claim is still open: the worker ends the run as a deterministic
    /// failure that closes the thread, and the events back off. No tool runs (A9).
    Close { refused: Vec<PendingCallId> },
}

/// One row of the deferred turn after the marker commit, and its resolution in the resume input
/// (spec §6.11, the table of the resume input).
#[derive(Clone, PartialEq, Eq)]
pub struct ResumeCall {
    pub id: PendingCallId,
    pub deferral_id: DeferralId,
    pub tool: String,
    pub args_hash: ArgsHash,
    /// The PRN of the approver. Only a row with the resolution `Approved` needs it (C41).
    pub approver_prn: Option<String>,
    /// The state of the row after the marker commit.
    pub state: PendingToolCallState,
    pub resolution: ResumeResolution,
    /// The outcome at the run commit. For `Approved`, `Executed` is provisional: the tool wrapper
    /// decides between `executed` and `refused` (C54).
    pub outcome: ResolutionOutcome,
}

impl std::fmt::Debug for ResumeCall {
    // The args hash and the approver PRN stay out of `Debug` output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResumeCall")
            .field("id", &self.id)
            .field("deferral_id", &self.deferral_id)
            .field("state", &self.state)
            .field("resolution", &self.resolution)
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

/// The input of one resolution step.
#[derive(Debug, Clone, Copy)]
pub struct ResolutionRequest<'a> {
    /// The thread of the claim.
    pub thread: ThreadId,
    /// The run of the claim.
    pub run: &'a RunId,
    /// The lease token of the claim. The step refuses a handle with another token.
    pub token: LeaseToken,
    /// The class of each `passed` event.
    pub batch: &'a [EventClass],
    /// Step 0 of §6.11. `None` when the thread had no open deferral at step 0: the session was
    /// not read.
    pub session: Option<&'a SessionFacts>,
    /// The `passed` events of the class trigger. They go `done` with the run.
    pub triggers: &'a [EventId],
    /// Every other `passed` event. A waiting run parks them again.
    pub others: &'a [EventId],
}

/// The class of one claimed event on the thread `thread` of its claim (spec §6.11, C15, C34).
///
/// The claim gives the event the thread of the run, so the own `threadid` of the event comes from
/// its envelope only. An event with no `threadid` in its envelope is normal: it never supersedes,
/// also when an earlier claim set its `thread_id` (spec §6.11). The worker does not know if the
/// thread has an open deferral. So the class assumes one: on a thread
/// with no open deferral the store treats a superseding or a parked event as a normal event. A
/// trigger is a trigger on every thread.
#[must_use]
pub fn classify(event: &InboxEvent, thread: ThreadId) -> EventClass {
    let deferral = || event.data.get("deferralId").and_then(serde_json::Value::as_str).and_then(|d| DeferralId::parse(d).ok());
    let own = event.envelope.get("threadid").and_then(serde_json::Value::as_str).and_then(|raw| ThreadId::parse(raw).ok());
    classify_event(&EventFacts {
        source: &event.source,
        timer_deferral: (event.source == TIMER_SOURCE_SYSTEM).then(deferral).flatten(),
        decision_deferral: (event.source == APPROVAL_SOURCE).then(deferral).flatten(),
        own_thread: own,
        resolved_thread: Some(thread),
        resolved_open_deferral: true,
        resolved_overdue: false,
    })
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use paigasus_agent_host_core::deferral::classify::Trigger;
    use paigasus_agent_host_core::ids::InboxId;
    use paigasus_agent_host_core::inbox::EventStatus;
    use paigasus_agent_host_core::timer::TIMER_SOURCE_AGENT;
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;

    /// The redaction rule: `{:?}` of a resume call holds no tool name, no args hash and no
    /// approver PRN.
    #[test]
    fn the_debug_output_of_a_resume_call_holds_no_call_facts() {
        let hash = ArgsHash::from_bytes([0xab; 32]);
        let call = ResumeCall {
            id: PendingCallId::from_uuid(Uuid::from_u128(1)),
            deferral_id: DeferralId::parse("d1").expect("a deferral id"),
            tool: "send_secret_mail".to_owned(),
            args_hash: hash,
            approver_prn: Some("prn:approver-7".to_owned()),
            state: PendingToolCallState::Executing,
            resolution: ResumeResolution::Approved,
            outcome: ResolutionOutcome::Executed,
        };
        let text = format!("{call:?}");
        assert!(text.contains("ResumeCall"), "{text}");
        for secret in ["send_secret_mail", "prn:approver-7", &hash.to_hex(), "ArgsHash", "171"] {
            assert!(!text.contains(secret), "{secret} is in {text}");
        }
    }

    fn thread(n: u128) -> ThreadId {
        ThreadId::from_uuid(Uuid::from_u128(n))
    }

    fn event(source: &str, envelope: Value) -> InboxEvent {
        InboxEvent {
            id: EventId::from_uuid(Uuid::from_u128(9)),
            inbox: InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2)),
            source: source.to_owned(),
            ce_id: "e".to_owned(),
            ce_type: "t".to_owned(),
            thread: Some(thread(1)),
            received_at: Timestamp::UNIX_EPOCH,
            status: EventStatus::Pending,
            attempts: 1,
            not_before: Timestamp::UNIX_EPOCH,
            claimed_run: None,
            data: envelope.get("data").cloned().unwrap_or(Value::Null),
            envelope,
        }
    }

    fn d(s: &str) -> DeferralId {
        DeferralId::parse(s).unwrap()
    }

    #[test]
    fn a_decision_event_is_a_trigger_with_its_deferral() {
        let e = event(APPROVAL_SOURCE, json!({"data": {"deferralId": "d1"}}));
        assert_eq!(classify(&e, thread(1)), EventClass::Trigger(Trigger::Decision { deferral: Some(d("d1")) }));
    }

    #[test]
    fn a_system_timer_with_a_deferral_is_an_expiry_trigger() {
        let e = event(TIMER_SOURCE_SYSTEM, json!({"data": {"deferralId": "d2"}}));
        assert_eq!(classify(&e, thread(1)), EventClass::Trigger(Trigger::Expiry { deferral: d("d2") }));
    }

    #[test]
    fn an_event_that_names_the_thread_supersedes() {
        let named = event("urn:paigasus:agents:http", json!({"threadid": Uuid::from_u128(1).to_string()}));
        assert_eq!(classify(&named, thread(1)), EventClass::Superseding);
    }

    /// An event with no `threadid` in its envelope never supersedes. An earlier claim set its
    /// `thread_id` to the deferred thread (a back-off after a failed run), but that does not make
    /// it name the thread.
    #[test]
    fn an_event_with_no_envelope_threadid_is_normal() {
        let bare = event("urn:paigasus:agents:http", json!({}));
        assert_eq!(bare.thread, Some(thread(1)), "control: the claim set the thread of the event");
        assert_eq!(classify(&bare, thread(1)), EventClass::Normal);
    }

    /// ADR (f): the claim gave the event the thread of the run, but its envelope names a
    /// predecessor. It does not supersede.
    #[test]
    fn an_event_that_names_a_predecessor_is_parked() {
        let e = event("urn:paigasus:agents:http", json!({"threadid": Uuid::from_u128(7).to_string()}));
        assert_eq!(classify(&e, thread(1)), EventClass::Parked);
    }

    #[test]
    fn an_agent_timer_is_parked() {
        let timer = event(TIMER_SOURCE_AGENT, json!({"threadid": Uuid::from_u128(1).to_string()}));
        assert_eq!(classify(&timer, thread(1)), EventClass::Parked);
    }

    /// A deferral id of an event that is not a decision or a system timer is not read.
    #[test]
    fn a_deferral_id_of_another_source_makes_no_trigger() {
        let e = event("urn:paigasus:agents:http", json!({"threadid": Uuid::from_u128(1).to_string(), "data": {"deferralId": "d1"}}));
        assert_eq!(classify(&e, thread(1)), EventClass::Superseding);
    }
}
