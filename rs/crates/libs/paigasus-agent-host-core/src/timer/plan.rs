// SPDX-License-Identifier: Apache-2.0

//! The plan of one firing: the time of the event and the next state of the timer.

use jiff::Timestamp;

use super::{Slot, Timer, TimerKind, WalkError};

/// What follows a firing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// The timer has no next firing.
    Done,
    /// The timer fires again at `at`, for the slot `slot`.
    Advance {
        /// The slot of the next firing.
        slot: Slot,
        /// The instant of the next firing.
        at: Timestamp,
    },
}

/// The plan of one firing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirePlan {
    /// The time that the event carries. It is always the stored `scheduled_at` of the timer, also after a back-off.
    pub fire_at: Timestamp,
    /// The state of the timer after the firing.
    pub next: Next,
}

/// The reason that a firing cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// The walk to the next slot failed.
    #[error("the walk to the next slot failed: {0}")]
    Walk(#[from] WalkError),
}

/// Plan the firing of a due timer. The caller passes only due timers, so `now` is at or after
/// `timer.next_fire_at()`.
///
/// The walk starts at the stored slot and not at the stored instant. So a change of the zone rules
/// cannot make a slot fire twice.
///
/// # Errors
/// `Walk` when the walk to the next slot fails.
pub fn plan_fire(timer: &Timer, now: Timestamp, bound: u32) -> Result<FirePlan, PlanError> {
    let fire_at = timer.scheduled_at();
    let next = match timer.kind() {
        TimerKind::FollowUp => Next::Done,
        TimerKind::Schedule { schedule, next_slot } => {
            let (slot, at) = schedule.next_after(*next_slot, now, bound)?;
            Next::Advance { slot, at }
        }
    };
    Ok(FirePlan { fire_at, next })
}

/// The times of a timer that an operator resumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResumePlan {
    /// The new stored `scheduled_at` of the timer.
    pub scheduled_at: Timestamp,
    /// The new stored `next_fire_at` of the timer.
    pub next_fire_at: Timestamp,
    /// `Some` for a schedule: the new stored slot.
    pub next_slot: Option<Slot>,
}

/// The reason that a resume cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeError {
    /// The walk to the next slot failed.
    #[error("the walk to the next slot failed: {0}")]
    Walk(#[from] WalkError),
}

/// Plan the resume of a paused timer.
///
/// A follow-up keeps its `scheduled_at`. A schedule keeps its stored slot when the instant of that
/// slot is after `now`, because the slot has not fired. Else the walk starts at the stored slot and
/// finds the first slot after `now`. The plan has no horizon check.
///
/// # Errors
/// `Walk` when the instant of the slot or the walk to the next slot fails.
pub fn plan_resume(timer: &Timer, now: Timestamp, bound: u32) -> Result<ResumePlan, ResumeError> {
    match timer.kind() {
        TimerKind::FollowUp => Ok(ResumePlan {
            scheduled_at: timer.scheduled_at(),
            next_fire_at: timer.scheduled_at(),
            next_slot: None,
        }),
        TimerKind::Schedule { schedule, next_slot } => {
            let kept = schedule.instant(*next_slot)?;
            let (slot, at) = if kept > now { (*next_slot, kept) } else { schedule.next_after(*next_slot, now, bound)? };
            Ok(ResumePlan {
                scheduled_at: at,
                next_fire_at: at,
                next_slot: Some(slot),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{InboxId, TimerId};
    use crate::timer::{BundledTzResolver, CronSchedule, Note, TimerOrigin, TimerParts, TimerStatus, WALK_BOUND};

    fn ts(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    fn timer(kind: TimerKind, scheduled_at: Timestamp, next_fire_at: Timestamp) -> Timer {
        Timer::new(TimerParts {
            id: TimerId::from_uuid(uuid::Uuid::from_u128(7)),
            inbox: InboxId::new(uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)),
            kind,
            thread: None,
            note: Note::parse("").unwrap(),
            origin: TimerOrigin::Agent,
            status: TimerStatus::Active,
            scheduled_at,
            next_fire_at,
            deferral_id: None,
        })
    }

    #[test]
    fn a_follow_up_after_a_back_off_fires_at_its_scheduled_instant() {
        let t = timer(TimerKind::FollowUp, ts("2026-03-29T01:00:00Z"), ts("2026-03-29T01:01:00Z"));
        let plan = plan_fire(&t, ts("2026-03-29T01:02:00Z"), WALK_BOUND).unwrap();
        assert_eq!(plan.fire_at, ts("2026-03-29T01:00:00Z"));
        assert_eq!(t.fire_event_id(plan.fire_at), "timer:00000000-0000-0000-0000-000000000007:2026-03-29T01:00:00Z");
    }

    #[test]
    fn a_schedule_after_a_back_off_fires_at_its_slot_and_advances_both_times() {
        let schedule = CronSchedule::parse("0 * * * *", "UTC", &BundledTzResolver::new()).unwrap();
        let (slot, at) = schedule.first_slot(ts("2026-03-29T00:30:00Z"), WALK_BOUND).unwrap();
        let t = timer(TimerKind::Schedule { schedule, next_slot: slot }, at, at + jiff::SignedDuration::from_secs(60));
        let now = at + jiff::SignedDuration::from_secs(61);
        let plan = plan_fire(&t, now, WALK_BOUND).unwrap();
        assert_eq!(plan.fire_at, at, "the event carries the slot and not the retry time");
        let Next::Advance { at: next_at, .. } = plan.next else { panic!("a schedule advances") };
        assert!(next_at > now);
    }

    fn slot(raw: &str) -> Slot {
        Slot {
            civil: raw.parse().unwrap(),
            second: false,
        }
    }

    #[test]
    fn a_follow_up_keeps_its_time() {
        let at = ts("2026-12-20T10:00:00Z");
        let t = timer(TimerKind::FollowUp, at, at);
        let plan = plan_resume(&t, ts("2026-12-21T09:00:00Z"), WALK_BOUND).unwrap();
        assert_eq!(plan.scheduled_at, at);
        assert_eq!(plan.next_fire_at, at);
        assert_eq!(plan.next_slot, None);
    }

    fn utc_schedule(stored: &str) -> Timer {
        let schedule = CronSchedule::parse("0 9 * * *", "UTC", &BundledTzResolver::new()).unwrap();
        let next_slot = slot(stored);
        let at = schedule.instant(next_slot).unwrap();
        timer(TimerKind::Schedule { schedule, next_slot }, at, at)
    }

    #[test]
    fn a_schedule_skips_the_missed_slots() {
        let t = utc_schedule("2026-12-18T09:00:00");
        let plan = plan_resume(&t, ts("2026-12-21T12:00:00Z"), WALK_BOUND).unwrap();
        assert_eq!(plan.next_slot.unwrap().civil, "2026-12-22T09:00:00".parse().unwrap());
        assert_eq!(plan.next_fire_at, ts("2026-12-22T09:00:00Z"));
        assert_eq!(plan.scheduled_at, ts("2026-12-22T09:00:00Z"));
    }

    #[test]
    fn a_schedule_paused_before_its_slot_keeps_that_slot() {
        let t = utc_schedule("2026-12-22T09:00:00");
        let plan = plan_resume(&t, ts("2026-12-21T12:00:00Z"), WALK_BOUND).unwrap();
        assert_eq!(plan.next_slot, Some(slot("2026-12-22T09:00:00")));
        assert_eq!(plan.next_fire_at, ts("2026-12-22T09:00:00Z"));
        assert_eq!(plan.scheduled_at, ts("2026-12-22T09:00:00Z"));
    }

    #[test]
    fn a_schedule_over_a_dst_change() {
        let schedule = CronSchedule::parse("30 2 * * *", "Europe/Berlin", &BundledTzResolver::new()).unwrap();
        let stored = slot("2026-03-27T02:30:00");
        let at = schedule.instant(stored).unwrap();
        let t = timer(
            TimerKind::Schedule {
                schedule: schedule.clone(),
                next_slot: stored,
            },
            at,
            at,
        );
        let now = ts("2026-03-29T00:00:00Z");
        let plan = plan_resume(&t, now, WALK_BOUND).unwrap();
        // The 29 March slot 02:30 is in the spring gap (02:00 to 03:00). It resolves to the end of
        // the gap: 03:00 CEST, which is 01:00Z. The 28 March slot is at 01:30Z, before `now`.
        assert_eq!(plan.next_fire_at, ts("2026-03-29T01:00:00Z"));
        assert_eq!(plan.scheduled_at, ts("2026-03-29T01:00:00Z"));
        assert_eq!(plan.next_slot, Some(slot("2026-03-29T02:30:00")));
        assert!(plan.next_fire_at > now);
    }

    #[test]
    fn a_walk_error_is_resume_error_walk() {
        let t = utc_schedule("2026-12-18T09:00:00");
        let err = plan_resume(&t, ts("2026-12-21T12:00:00Z"), 0).unwrap_err();
        assert_eq!(err, ResumeError::Walk(WalkError::BoundExceeded { bound: 0 }));
    }

    #[test]
    fn the_constructor_keeps_the_due_time_at_or_after_the_scheduled_instant() {
        let t = timer(TimerKind::FollowUp, ts("2026-03-29T01:00:05.5Z"), ts("2026-03-29T01:00:00Z"));
        assert_eq!(t.scheduled_at(), ts("2026-03-29T01:00:06Z"));
        assert_eq!(t.next_fire_at(), ts("2026-03-29T01:00:06Z"));
    }
}
