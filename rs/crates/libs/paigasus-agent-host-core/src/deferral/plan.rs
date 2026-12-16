// SPDX-License-Identifier: Apache-2.0

//! The pure resolution planner of a deferred thread (spec §6.2 C44, §6.11 steps 4 to 8).
//!
//! The planner reads no clock and no database. It uses only the state methods of
//! [`CallStatus`] for a transition. The adapter applies each [`RowChange`] with
//! `WHERE id = $1 AND state = <expected>`.
//!
//! At most once (D4): the planner gives [`ResumeResolution::Approved`] only for a row that this
//! plan moves from `decided` to `executing`. Every row that is already `executing` when the
//! planner starts gets "outcome unknown", whatever its `executing_run`. So no plan can start an
//! approved call a second time, and this holds without any rule outside the planner.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;

use super::classify::{EventClass, Trigger};
use super::{ArgsHash, CallStatus, Decision, PendingToolCallState, ResolutionOutcome};
use crate::ids::{DeferralId, PendingCallId, RunId};

/// The Helikon reason of a call that the approver denied.
pub const DENIED_BY_APPROVER: &str = "the approver denied this call";
/// The Helikon reason of a call whose approval expired.
pub const APPROVAL_EXPIRED: &str = "approval expired";
/// The Helikon reason of a call that a new message superseded.
pub const SUPERSEDED: &str = "superseded by a new user message";
/// The Helikon reason of an approved call that an earlier run marked `executing`.
pub const OUTCOME_UNKNOWN: &str = "outcome unknown: the approved call may or may not have run";

/// One live row (`state <> 'resolved'`) of the deferred thread, locked by the resolution step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRow {
    pub id: PendingCallId,
    pub deferral_id: DeferralId,
    pub tool: String,
    pub args_hash: ArgsHash,
    pub status: CallStatus,
    pub expires_at: Timestamp,
    /// The run that marked the row `executing`.
    pub executing_run: Option<RunId>,
}

/// Step 0 of §6.11: read before the transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionFacts {
    /// Helikon's `open_deferrals(events)` of the stored session.
    pub open_deferrals: BTreeSet<DeferralId>,
    /// The hash of the raw args of each `ToolDeferred` event, in the stored form.
    pub stored_hashes: BTreeMap<DeferralId, ArgsHash>,
}

/// One guarded row update. `expected` is the state of the row before the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub id: PendingCallId,
    pub expected: PendingToolCallState,
    pub to: CallStatus,
}

/// The Helikon resolution of one row in the resume input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeResolution {
    Approved,
    Denied(&'static str),
}

/// What the resolution step does after the changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanVerdict {
    /// A row is still open. The run waits.
    Wait,
    /// The expected resolution and outcome of each row, in the order of the rows.
    /// `Executed` is provisional: see [`executed_or_refused`] (C54).
    Resume(Vec<(DeferralId, ResumeResolution, ResolutionOutcome)>),
    /// A step-7 mismatch. The changes hold `Refused` or `Abandoned` for every live row.
    CloseThread,
}

/// The result of the planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionPlan {
    /// At most one change per row, in the order of the rows.
    pub changes: Vec<RowChange>,
    pub verdict: PlanVerdict,
    /// The deferrals whose expiry timers the plan cancels. Only [`PlanVerdict::CloseThread`]
    /// fills it. For a resume, the run commit cancels the timers (§6.11).
    pub cancel_timers: Vec<DeferralId>,
}

/// Plan the resolution step of a deferred thread (§6.11 steps 4 to 8, in that order).
///
/// Preconditions (the caller makes sure of them):
/// - `rows` holds at least one row, and each row has a state other than `resolved`. The store
///   decides before it calls the planner: no live row and only triggers gives `skipped`, and no
///   live row with other events gives a normal run (C34, C21).
/// - `now` is the one `SELECT now()` of the transaction.
///
/// A row that breaks the second precondition, or a `decided` row with no decision, is a
/// defect of the thread. The plan then closes the thread, and no tool runs.
///
/// The planner does not read `_run`. The adapter writes it as `executing_run_id` of each row
/// that the marker changes. A row that is `executing` before the plan gets "outcome unknown",
/// also when its `executing_run` is this run.
#[must_use]
pub fn plan_resolution(rows: &[LiveRow], batch: &[EventClass], session: &SessionFacts, now: Timestamp, _run: RunId) -> ResolutionPlan {
    debug_assert!(!rows.is_empty(), "the planner needs at least one live row");

    // Step 4: expiry. A named row, or an open row that is overdue (C16).
    let named: BTreeSet<&DeferralId> = batch
        .iter()
        .filter_map(|c| match c {
            EventClass::Trigger(Trigger::Expiry { deferral }) => Some(deferral),
            _ => None,
        })
        .collect();
    let mut next: Vec<CallStatus> = rows
        .iter()
        .map(|r| {
            let open = r.status.state == PendingToolCallState::Open;
            if open && (named.contains(&r.deferral_id) || r.expires_at <= now) {
                let to = r.status.expire();
                debug_assert!(to.is_ok(), "an open row can expire");
                to.unwrap_or(r.status)
            } else {
                r.status
            }
        })
        .collect();

    // Step 5: supersede every row that is still open.
    if batch.contains(&EventClass::Superseding) {
        for s in &mut next {
            if s.state == PendingToolCallState::Open {
                let to = s.supersede();
                debug_assert!(to.is_ok(), "an open row can be superseded");
                *s = to.unwrap_or(*s);
            }
        }
    }

    // Step 6: wait while a row is open.
    if next.iter().any(|s| s.state == PendingToolCallState::Open) {
        return ResolutionPlan {
            changes: changes_of(rows, &next),
            verdict: PlanVerdict::Wait,
            cancel_timers: Vec::new(),
        };
    }

    // Step 7: check the rows against the session.
    let row_ids: BTreeSet<DeferralId> = rows.iter().map(|r| r.deferral_id.clone()).collect();
    let refused: Vec<bool> = rows
        .iter()
        .map(|r| r.status.decision == Some(Decision::Approve) && session.stored_hashes.get(&r.deferral_id) != Some(&r.args_hash))
        .collect();
    let defect = rows
        .iter()
        .any(|r| r.status.state == PendingToolCallState::Resolved || (r.status.state == PendingToolCallState::Decided && r.status.decision.is_none()));
    if defect || row_ids != session.open_deferrals || refused.iter().any(|&x| x) {
        return close_thread(rows, &refused);
    }

    // Step 8: the marker. Every approved, decided row goes to executing in this commit.
    for s in &mut next {
        if s.state == PendingToolCallState::Decided && s.decision == Some(Decision::Approve) {
            let to = s.start_executing();
            debug_assert!(to.is_ok(), "an approved, decided row can start executing");
            *s = to.unwrap_or(*s);
        }
    }

    let changes = changes_of(rows, &next);
    let resume = rows
        .iter()
        .zip(&next)
        .map(|(r, s)| {
            // Only a row that this plan marks is approved. A row that was `executing` before
            // the plan may have run already.
            let marked_now = r.status.state != PendingToolCallState::Executing;
            let (resolution, outcome) = resolution_of(*s, marked_now);
            (r.deferral_id.clone(), resolution, outcome)
        })
        .collect();
    ResolutionPlan {
        changes,
        verdict: PlanVerdict::Resume(resume),
        cancel_timers: Vec::new(),
    }
}

/// The resolved outcome at the resuming run commit, for an `Executing` row of this run.
/// `invoked` is true when the tool wrapper saw a real invoke of the call (C54).
#[must_use]
pub fn executed_or_refused(invoked: bool) -> ResolutionOutcome {
    if invoked { ResolutionOutcome::Executed } else { ResolutionOutcome::Refused }
}

/// The resume table of §6.11 for one row after the plan. `marked_now` is true when this plan
/// moved the row to `executing`.
fn resolution_of(s: CallStatus, marked_now: bool) -> (ResumeResolution, ResolutionOutcome) {
    use PendingToolCallState::{Decided, Executing, Expired, Superseded};
    match (s.state, s.decision) {
        (Executing, _) if marked_now => (ResumeResolution::Approved, ResolutionOutcome::Executed),
        (Executing, _) => (ResumeResolution::Denied(OUTCOME_UNKNOWN), ResolutionOutcome::OutcomeUnknown),
        (Decided, Some(Decision::Deny)) => (ResumeResolution::Denied(DENIED_BY_APPROVER), ResolutionOutcome::Denied),
        (Expired, _) => (ResumeResolution::Denied(APPROVAL_EXPIRED), ResolutionOutcome::Expired),
        (Superseded, _) => (ResumeResolution::Denied(SUPERSEDED), ResolutionOutcome::Superseded),
        // Step 6 excludes `open`. Step 7 excludes `resolved` and a `decided` row with no
        // decision. Step 8 moves every approved `decided` row to `executing`. So this arm is
        // not reached. Deny is the safe answer: no tool runs.
        _ => (ResumeResolution::Denied(OUTCOME_UNKNOWN), ResolutionOutcome::OutcomeUnknown),
    }
}

/// The thread-close cleanup of §6.12: `refused` for a row whose hash differs, `abandoned` for
/// every other live row, and a cancel of every timer.
fn close_thread(rows: &[LiveRow], refused: &[bool]) -> ResolutionPlan {
    let changes = rows
        .iter()
        .zip(refused)
        .filter_map(|(r, &bad)| {
            let outcome = if bad { ResolutionOutcome::Refused } else { ResolutionOutcome::Abandoned };
            let to = r.status.abandon(outcome).ok()?;
            Some(RowChange {
                id: r.id,
                expected: r.status.state,
                to,
            })
        })
        .collect();
    ResolutionPlan {
        changes,
        verdict: PlanVerdict::CloseThread,
        cancel_timers: rows.iter().map(|r| r.deferral_id.clone()).collect(),
    }
}

/// One change for each row whose status the plan changed.
fn changes_of(rows: &[LiveRow], next: &[CallStatus]) -> Vec<RowChange> {
    rows.iter()
        .zip(next)
        .filter(|(r, s)| r.status != **s)
        .map(|(r, s)| RowChange {
            id: r.id,
            expected: r.status.state,
            to: *s,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use uuid::Uuid;

    use PendingToolCallState::{Decided, Executing, Expired, Open, Superseded};

    fn d(n: usize) -> DeferralId {
        DeferralId::parse(&format!("d{n}")).unwrap()
    }

    fn h(n: u8) -> ArgsHash {
        ArgsHash::from_bytes([n; 32])
    }

    fn run(n: u128) -> RunId {
        RunId::new(Uuid::from_u128(1), Uuid::from_u128(n))
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    const NOW: i64 = 1_000_000;

    fn status(state: PendingToolCallState, decision: Option<Decision>) -> CallStatus {
        CallStatus { state, decision, outcome: None }
    }

    fn approved() -> CallStatus {
        status(Decided, Some(Decision::Approve))
    }

    fn row(n: usize, status: CallStatus) -> LiveRow {
        LiveRow {
            id: PendingCallId::from_uuid(Uuid::from_u128(n as u128 + 100)),
            deferral_id: d(n),
            tool: "send".to_string(),
            args_hash: h(n as u8),
            status,
            expires_at: ts(NOW + 3600),
            executing_run: None,
        }
    }

    /// The session that matches the rows.
    fn session(rows: &[LiveRow]) -> SessionFacts {
        SessionFacts {
            open_deferrals: rows.iter().map(|r| r.deferral_id.clone()).collect(),
            stored_hashes: rows.iter().map(|r| (r.deferral_id.clone(), r.args_hash)).collect(),
        }
    }

    fn plan(rows: &[LiveRow], batch: &[EventClass]) -> ResolutionPlan {
        plan_resolution(rows, batch, &session(rows), ts(NOW), run(9))
    }

    fn decision() -> EventClass {
        EventClass::Trigger(Trigger::Decision { deferral: None })
    }

    #[test]
    fn one_open_row_waits() {
        let rows = [row(0, CallStatus::open())];
        let p = plan(&rows, &[EventClass::Parked]);
        assert_eq!(p.verdict, PlanVerdict::Wait);
        assert!(p.changes.is_empty());
        assert!(p.cancel_timers.is_empty());
    }

    #[test]
    fn two_calls_one_approved_waits_and_marks_nothing() {
        let rows = [row(0, approved()), row(1, CallStatus::open())];
        let p = plan(&rows, &[decision()]);
        assert_eq!(p.verdict, PlanVerdict::Wait);
        assert!(p.changes.is_empty());
    }

    #[test]
    fn all_decided_marks_every_approval_executing() {
        let rows = [row(0, approved()), row(1, approved())];
        let p = plan(&rows, &[decision()]);
        assert_eq!(p.changes.len(), 2);
        for (c, r) in p.changes.iter().zip(&rows) {
            assert_eq!(c.id, r.id);
            assert_eq!(c.expected, Decided);
            assert_eq!(c.to, status(Executing, Some(Decision::Approve)));
        }
        assert_eq!(
            p.verdict,
            PlanVerdict::Resume(vec![
                (d(0), ResumeResolution::Approved, ResolutionOutcome::Executed),
                (d(1), ResumeResolution::Approved, ResolutionOutcome::Executed),
            ])
        );
        assert!(p.cancel_timers.is_empty());
    }

    #[test]
    fn an_overdue_row_expires_without_a_timer_event() {
        let mut late = row(0, CallStatus::open());
        late.expires_at = ts(NOW);
        let rows = [late];
        let p = plan(&rows, &[EventClass::Parked]);
        assert_eq!(
            p.changes,
            vec![RowChange {
                id: rows[0].id,
                expected: Open,
                to: status(Expired, None)
            }]
        );
        assert_eq!(p.verdict, PlanVerdict::Resume(vec![(d(0), ResumeResolution::Denied(APPROVAL_EXPIRED), ResolutionOutcome::Expired)]));
    }

    #[test]
    fn a_named_expiry_expires_only_that_row() {
        let rows = [row(0, CallStatus::open()), row(1, CallStatus::open())];
        let p = plan(&rows, &[EventClass::Trigger(Trigger::Expiry { deferral: d(1) })]);
        assert_eq!(
            p.changes,
            vec![RowChange {
                id: rows[1].id,
                expected: Open,
                to: status(Expired, None)
            }]
        );
        assert_eq!(p.verdict, PlanVerdict::Wait);
    }

    #[test]
    fn an_approval_and_a_superseding_event_in_one_batch_keep_the_approval() {
        let rows = [row(0, approved()), row(1, CallStatus::open())];
        let p = plan(&rows, &[decision(), EventClass::Superseding]);
        assert_eq!(
            p.changes,
            vec![
                RowChange {
                    id: rows[0].id,
                    expected: Decided,
                    to: status(Executing, Some(Decision::Approve))
                },
                RowChange {
                    id: rows[1].id,
                    expected: Open,
                    to: status(Superseded, None)
                },
            ]
        );
        assert_eq!(
            p.verdict,
            PlanVerdict::Resume(vec![
                (d(0), ResumeResolution::Approved, ResolutionOutcome::Executed),
                (d(1), ResumeResolution::Denied(SUPERSEDED), ResolutionOutcome::Superseded),
            ])
        );
    }

    #[test]
    fn an_earlier_executing_row_gives_outcome_unknown() {
        let mut earlier = row(0, status(Executing, Some(Decision::Approve)));
        earlier.executing_run = Some(run(1));
        let rows = [earlier, row(1, status(Decided, Some(Decision::Deny)))];
        let p = plan(&rows, &[decision()]);
        assert!(p.changes.is_empty(), "no change to an executing row: {:?}", p.changes);
        assert_eq!(
            p.verdict,
            PlanVerdict::Resume(vec![
                (d(0), ResumeResolution::Denied(OUTCOME_UNKNOWN), ResolutionOutcome::OutcomeUnknown),
                (d(1), ResumeResolution::Denied(DENIED_BY_APPROVER), ResolutionOutcome::Denied),
            ])
        );
    }

    #[test]
    fn an_executing_row_of_this_run_gives_outcome_unknown() {
        // A row that is `executing` before the plan may have run already, also when the
        // marker names this run. The plan never approves it again.
        let mut mine = row(0, status(Executing, Some(Decision::Approve)));
        mine.executing_run = Some(run(9));
        let p = plan(&[mine], &[]);
        assert!(p.changes.is_empty());
        assert_eq!(
            p.verdict,
            PlanVerdict::Resume(vec![(d(0), ResumeResolution::Denied(OUTCOME_UNKNOWN), ResolutionOutcome::OutcomeUnknown)])
        );
    }

    #[test]
    fn a_hash_mismatch_closes_the_thread_with_refused_and_abandoned() {
        let rows = [row(0, approved()), row(1, status(Expired, None)), row(2, status(Decided, Some(Decision::Deny)))];
        let mut s = session(&rows);
        s.stored_hashes.insert(d(0), h(77));
        let p = plan_resolution(&rows, &[decision()], &s, ts(NOW), run(9));
        assert_eq!(p.verdict, PlanVerdict::CloseThread);
        let outcomes: Vec<_> = p.changes.iter().map(|c| (c.id, c.expected, c.to.state, c.to.outcome)).collect();
        assert_eq!(
            outcomes,
            vec![
                (rows[0].id, Decided, PendingToolCallState::Resolved, Some(ResolutionOutcome::Refused)),
                (rows[1].id, Expired, PendingToolCallState::Resolved, Some(ResolutionOutcome::Abandoned)),
                (rows[2].id, Decided, PendingToolCallState::Resolved, Some(ResolutionOutcome::Abandoned)),
            ]
        );
        assert_eq!(p.cancel_timers, vec![d(0), d(1), d(2)]);
    }

    #[test]
    fn a_missing_open_deferral_closes_the_thread() {
        let rows = [row(0, approved()), row(1, status(Expired, None))];
        let mut s = session(&rows);
        s.open_deferrals.remove(&d(1));
        let p = plan_resolution(&rows, &[decision()], &s, ts(NOW), run(9));
        assert_eq!(p.verdict, PlanVerdict::CloseThread);
        assert!(p.changes.iter().all(|c| c.to.outcome == Some(ResolutionOutcome::Abandoned)));
        assert_eq!(p.changes.len(), 2);
        assert_eq!(p.cancel_timers, vec![d(0), d(1)]);

        // An extra session deferral with no row is a mismatch too.
        let mut s = session(&rows);
        s.open_deferrals.insert(d(5));
        assert_eq!(plan_resolution(&rows, &[], &s, ts(NOW), run(9)).verdict, PlanVerdict::CloseThread);
    }

    #[test]
    fn a_broken_row_closes_the_thread() {
        let mut done = row(1, status(PendingToolCallState::Resolved, None));
        done.status.outcome = Some(ResolutionOutcome::Expired);
        let rows = [row(0, approved()), done];
        let p = plan(&rows, &[decision()]);
        assert_eq!(p.verdict, PlanVerdict::CloseThread);
        assert_eq!(p.changes.len(), 1, "a resolved row gets no change");
        assert_eq!(p.changes[0].to.outcome, Some(ResolutionOutcome::Abandoned));

        let rows = [row(0, approved()), row(1, status(Decided, None))];
        assert_eq!(plan(&rows, &[decision()]).verdict, PlanVerdict::CloseThread);
    }

    #[test]
    fn the_resolution_texts_are_fixed() {
        assert_eq!(DENIED_BY_APPROVER, "the approver denied this call");
        assert_eq!(APPROVAL_EXPIRED, "approval expired");
        assert_eq!(SUPERSEDED, "superseded by a new user message");
        assert_eq!(OUTCOME_UNKNOWN, "outcome unknown: the approved call may or may not have run");
    }

    #[test]
    fn executed_or_refused_follows_the_invoke() {
        assert_eq!(executed_or_refused(true), ResolutionOutcome::Executed);
        assert_eq!(executed_or_refused(false), ResolutionOutcome::Refused);
    }

    // ---- Property tests ----

    fn arb_status() -> impl Strategy<Value = (CallStatus, Option<u128>)> {
        prop_oneof![
            Just((CallStatus::open(), None)),
            Just((approved(), None)),
            Just((status(Decided, Some(Decision::Deny)), None)),
            Just((status(Expired, None), None)),
            Just((status(Superseded, None), None)),
            Just((status(Executing, Some(Decision::Approve)), Some(9))),
            Just((status(Executing, Some(Decision::Approve)), Some(1))),
        ]
    }

    fn arb_rows() -> impl Strategy<Value = Vec<LiveRow>> {
        prop::collection::vec((arb_status(), -5i64..5), 1..=6).prop_map(|v| {
            v.into_iter()
                .enumerate()
                .map(|(i, ((s, exec), off))| {
                    let mut r = row(i, s);
                    r.expires_at = ts(NOW + off);
                    r.executing_run = exec.map(run);
                    r
                })
                .collect()
        })
    }

    fn arb_batch() -> impl Strategy<Value = Vec<EventClass>> {
        prop::collection::vec(
            prop_oneof![
                Just(decision()),
                (0usize..7).prop_map(|n| EventClass::Trigger(Trigger::Expiry { deferral: d(n) })),
                Just(EventClass::Superseding),
                Just(EventClass::Parked),
            ],
            0..4,
        )
    }

    /// A session that matches, or one with a wrong hash, a missing or an extra deferral.
    fn arb_session(rows: &[LiveRow], kind: u8, pick: usize) -> SessionFacts {
        let mut s = session(rows);
        let k = d(pick % rows.len());
        match kind {
            1 => {
                s.stored_hashes.insert(k, h(200));
            }
            2 => {
                s.open_deferrals.remove(&k);
            }
            3 => {
                s.open_deferrals.insert(d(6));
            }
            _ => {}
        }
        s
    }

    /// Apply `to` from the row's status with the state method of the transition table.
    fn apply(from: CallStatus, to: CallStatus) -> Result<CallStatus, crate::error::DomainError> {
        match to.state {
            Expired => from.expire(),
            Superseded => from.supersede(),
            Executing => from.start_executing(),
            PendingToolCallState::Resolved => from.abandon(to.outcome.unwrap_or(ResolutionOutcome::Executed)),
            other => panic!("the planner never moves a row to {other:?}"),
        }
    }

    fn after(rows: &[LiveRow], p: &ResolutionPlan) -> Vec<CallStatus> {
        rows.iter().map(|r| p.changes.iter().find(|c| c.id == r.id).map_or(r.status, |c| c.to)).collect()
    }

    proptest! {
        #[test]
        fn planned_changes_follow_the_transition_table(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            for c in &p.changes {
                let r = rows.iter().find(|r| r.id == c.id).unwrap();
                prop_assert_eq!(apply(r.status, c.to), Ok(c.to));
            }
            let mut ids: Vec<_> = p.changes.iter().map(|c| c.id).collect();
            ids.dedup();
            prop_assert_eq!(ids.len(), p.changes.len(), "one change per row");
        }

        #[test]
        fn the_planner_never_changes_a_decision(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            for c in &p.changes {
                let r = rows.iter().find(|r| r.id == c.id).unwrap();
                prop_assert_eq!(c.to.decision, r.status.decision);
            }
        }

        #[test]
        fn a_superseding_batch_leaves_no_open_row(
            rows in arb_rows(), mut batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            batch.push(EventClass::Superseding);
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            prop_assert_ne!(&p.verdict, &PlanVerdict::Wait);
            prop_assert!(after(&rows, &p).iter().all(|st| st.state != Open));
        }

        #[test]
        fn every_change_expects_the_current_state(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            for c in &p.changes {
                let r = rows.iter().find(|r| r.id == c.id).unwrap();
                prop_assert_eq!(c.expected, r.status.state);
            }
        }

        /// The resume outcomes fit the row state, so `resolve(outcome)` at the run commit is a
        /// fitting transition (`resolve` itself does not check the fit).
        #[test]
        fn the_resume_outcomes_fit_the_row_state(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            if let PlanVerdict::Resume(list) = &p.verdict {
                prop_assert_eq!(list.len(), rows.len());
                for ((r, st), (id, res, out)) in rows.iter().zip(after(&rows, &p)).zip(list) {
                    prop_assert_eq!(id, &r.deferral_id);
                    let fits = matches!(
                        (st.state, st.decision, res, out),
                        (Executing, _, ResumeResolution::Approved, ResolutionOutcome::Executed)
                            | (Executing, _, ResumeResolution::Denied(OUTCOME_UNKNOWN), ResolutionOutcome::OutcomeUnknown)
                            | (Decided, Some(Decision::Deny), ResumeResolution::Denied(DENIED_BY_APPROVER), ResolutionOutcome::Denied)
                            | (Expired, _, ResumeResolution::Denied(APPROVAL_EXPIRED), ResolutionOutcome::Expired)
                            | (Superseded, _, ResumeResolution::Denied(SUPERSEDED), ResolutionOutcome::Superseded)
                    );
                    prop_assert!(fits, "{:?} {:?} {:?}", st, res, out);
                    prop_assert!(st.resolve(*out).is_ok());
                    if *out == ResolutionOutcome::Executed {
                        prop_assert!(st.resolve(executed_or_refused(false)).is_ok());
                    }
                }
            }
        }

        /// Step 7 ties the verdict to the check. A plan that does not wait closes the thread
        /// exactly when the session does not agree with the rows: a missing or an extra open
        /// deferral, or a wrong hash of an approved row. A wrong hash of a row that is not
        /// approved is not a mismatch: that call never runs.
        #[test]
        fn the_verdict_follows_the_session_check(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            let picked = &rows[pick % rows.len()];
            let mismatch = match kind {
                1 => picked.status.decision == Some(Decision::Approve),
                2 | 3 => true,
                _ => false,
            };
            if p.verdict != PlanVerdict::Wait {
                prop_assert_eq!(p.verdict == PlanVerdict::CloseThread, mismatch, "kind {} verdict {:?}", kind, p.verdict);
            }
        }

        /// At most once: a row that was `executing` before the plan is never approved again,
        /// and a plan that waits or closes the thread marks nothing.
        #[test]
        fn an_earlier_marker_is_never_approved_again(
            rows in arb_rows(), batch in arb_batch(), kind in 0u8..6, pick in 0usize..6, now in -6i64..6,
        ) {
            let s = arb_session(&rows, kind, pick);
            let p = plan_resolution(&rows, &batch, &s, ts(NOW + now), run(9));
            match &p.verdict {
                PlanVerdict::Resume(list) => {
                    for (r, (_, res, _)) in rows.iter().zip(list) {
                        if *res == ResumeResolution::Approved {
                            prop_assert_eq!(r.status, approved(), "only a row that this plan marks");
                        }
                    }
                }
                PlanVerdict::Wait | PlanVerdict::CloseThread => {
                    prop_assert!(p.changes.iter().all(|c| c.to.state != Executing));
                }
            }
        }
    }
}
