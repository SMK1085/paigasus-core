// SPDX-License-Identifier: Apache-2.0

//! The class of an inbox event on an inbox with deferred tool calls.
//!
//! The claim and the worker put each event into one class before they render anything. A
//! trigger only wakes a deferred thread. A superseding event ends the open calls of its thread.
//! A parked event waits until its deferred thread resolves. Every other event is normal.

use crate::ids::{DeferralId, ThreadId};
use crate::timer::TIMER_SOURCE_SYSTEM;

/// The `source` of a decision event.
pub const APPROVAL_SOURCE: &str = "urn:paigasus:agents:approval";
/// The CloudEvents `type` of a decision event.
pub const APPROVAL_DECISION_TYPE: &str = "agents.approval.decision";

/// The common start of the `source` of every timer event.
const TIMER_SOURCE_PREFIX: &str = "urn:paigasus:agents:timer:";

/// An event that exists only to wake a deferred thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// A decision event. `deferral` is its `data.deferralId`, when the event holds one.
    Decision { deferral: Option<DeferralId> },
    /// An expiry event of a system timer. `deferral` names the call that expires.
    Expiry { deferral: DeferralId },
}

/// The class of one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventClass {
    Trigger(Trigger),
    Superseding,
    Parked,
    Normal,
}

/// The facts about one event that the classification reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFacts<'a> {
    /// The CloudEvents `source`.
    pub source: &'a str,
    /// `data.deferralId`. The caller reads it only when `source` is [`TIMER_SOURCE_SYSTEM`].
    pub timer_deferral: Option<DeferralId>,
    /// `data.deferralId` of a decision event.
    pub decision_deferral: Option<DeferralId>,
    /// The `threadid` of the event itself.
    pub own_thread: Option<ThreadId>,
    /// The thread after `resolve()`. An event with no `threadid` has none.
    pub resolved_thread: Option<ThreadId>,
    /// True when the resolved thread has `open_deferral = true`.
    pub resolved_open_deferral: bool,
    /// True when the resolved thread has an `open` row with `expires_at <= now`. The claim
    /// supplies this fact. The classification does not read it, see [`parks_at_claim`].
    pub resolved_overdue: bool,
}

/// The class of one event (spec §6.11, C15, C34).
///
/// The order of the rules:
/// 1. A decision event, or a system timer event with a deferral id, is a trigger.
/// 2. An event with no `threadid`, or with no resolved thread, is normal. It starts a new
///    thread and never supersedes.
/// 3. On a resolved thread with an open deferral: a timer event is parked; an event whose own
///    thread is the deferred thread supersedes; an event of a predecessor thread is parked.
/// 4. Every other event is normal.
#[must_use]
pub fn classify_event(f: &EventFacts<'_>) -> EventClass {
    if f.source == APPROVAL_SOURCE {
        return EventClass::Trigger(Trigger::Decision {
            deferral: f.decision_deferral.clone(),
        });
    }
    if f.source == TIMER_SOURCE_SYSTEM
        && let Some(deferral) = &f.timer_deferral
    {
        return EventClass::Trigger(Trigger::Expiry { deferral: deferral.clone() });
    }
    let (Some(own), Some(resolved)) = (f.own_thread, f.resolved_thread) else {
        return EventClass::Normal;
    };
    if !f.resolved_open_deferral {
        return EventClass::Normal;
    }
    if f.source.starts_with(TIMER_SOURCE_PREFIX) {
        return EventClass::Parked;
    }
    if own == resolved { EventClass::Superseding } else { EventClass::Parked }
}

/// True when the claim must park this event (spec §6.11, Parking items 2 and 5).
///
/// A parked event of a thread with an overdue open row is not parked again. The claim takes
/// it, and the resolution step then expires the overdue rows (C16). So a lost expiry timer
/// delays the end of a call, but it does not stop it. The worker still classifies the event
/// as [`EventClass::Parked`].
#[must_use]
pub fn parks_at_claim(f: &EventFacts<'_>) -> bool {
    classify_event(f) == EventClass::Parked && !f.resolved_overdue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::TIMER_SOURCE_AGENT;
    use uuid::Uuid;

    const HTTP: &str = "urn:paigasus:agents:http";

    fn t(n: u128) -> ThreadId {
        ThreadId::from_uuid(Uuid::from_u128(n))
    }

    fn d(s: &str) -> DeferralId {
        DeferralId::parse(s).unwrap()
    }

    /// An event of thread 1 on the deferred thread 1.
    fn facts(source: &str) -> EventFacts<'_> {
        EventFacts {
            source,
            timer_deferral: None,
            decision_deferral: None,
            own_thread: Some(t(1)),
            resolved_thread: Some(t(1)),
            resolved_open_deferral: true,
            resolved_overdue: false,
        }
    }

    #[test]
    fn the_sources_are_fixed() {
        assert_eq!(APPROVAL_SOURCE, "urn:paigasus:agents:approval");
        assert_eq!(APPROVAL_DECISION_TYPE, "agents.approval.decision");
        assert!(TIMER_SOURCE_SYSTEM.starts_with(TIMER_SOURCE_PREFIX));
        assert!(TIMER_SOURCE_AGENT.starts_with(TIMER_SOURCE_PREFIX));
    }

    #[test]
    fn a_decision_event_is_a_trigger_on_any_thread() {
        for open in [true, false] {
            for (own, resolved) in [(Some(t(1)), Some(t(1))), (Some(t(2)), Some(t(1))), (None, None)] {
                let f = EventFacts {
                    decision_deferral: Some(d("x")),
                    own_thread: own,
                    resolved_thread: resolved,
                    resolved_open_deferral: open,
                    ..facts(APPROVAL_SOURCE)
                };
                assert_eq!(classify_event(&f), EventClass::Trigger(Trigger::Decision { deferral: Some(d("x")) }));
            }
        }
        let f = EventFacts {
            decision_deferral: None,
            ..facts(APPROVAL_SOURCE)
        };
        assert_eq!(classify_event(&f), EventClass::Trigger(Trigger::Decision { deferral: None }));
    }

    #[test]
    fn a_system_timer_with_a_deferral_is_a_trigger() {
        for open in [true, false] {
            let f = EventFacts {
                timer_deferral: Some(d("x")),
                resolved_open_deferral: open,
                ..facts(TIMER_SOURCE_SYSTEM)
            };
            assert_eq!(classify_event(&f), EventClass::Trigger(Trigger::Expiry { deferral: d("x") }));
        }
    }

    #[test]
    fn a_system_timer_without_a_deferral_is_parked_on_a_deferred_thread() {
        assert_eq!(classify_event(&facts(TIMER_SOURCE_SYSTEM)), EventClass::Parked);
    }

    #[test]
    fn an_agent_timer_is_parked_on_a_deferred_thread() {
        assert_eq!(classify_event(&facts(TIMER_SOURCE_AGENT)), EventClass::Parked);
        // The timer data is read only for the system source.
        let f = EventFacts {
            timer_deferral: Some(d("x")),
            ..facts(TIMER_SOURCE_AGENT)
        };
        assert_eq!(classify_event(&f), EventClass::Parked);
    }

    #[test]
    fn an_event_naming_the_deferred_thread_supersedes() {
        assert_eq!(classify_event(&facts(HTTP)), EventClass::Superseding);
    }

    #[test]
    fn an_event_of_a_predecessor_thread_is_parked() {
        let f = EventFacts {
            own_thread: Some(t(2)),
            ..facts(HTTP)
        };
        assert_eq!(classify_event(&f), EventClass::Parked);
    }

    #[test]
    fn an_event_with_no_threadid_is_normal() {
        for source in [HTTP, TIMER_SOURCE_AGENT, TIMER_SOURCE_SYSTEM] {
            for open in [true, false] {
                let f = EventFacts {
                    own_thread: None,
                    resolved_thread: None,
                    resolved_open_deferral: open,
                    ..facts(source)
                };
                assert_eq!(classify_event(&f), EventClass::Normal, "{source} {open}");
            }
        }
        // Also when a caller gives the open-deferral fact of some other thread.
        let f = EventFacts {
            own_thread: None,
            resolved_thread: Some(t(1)),
            ..facts(HTTP)
        };
        assert_eq!(classify_event(&f), EventClass::Normal);
    }

    #[test]
    fn every_event_on_a_thread_with_no_deferral_is_normal_or_a_trigger() {
        for source in [HTTP, TIMER_SOURCE_AGENT, TIMER_SOURCE_SYSTEM, APPROVAL_SOURCE] {
            for timer in [None, Some(d("x"))] {
                for own in [None, Some(t(1)), Some(t(2))] {
                    let f = EventFacts {
                        timer_deferral: timer.clone(),
                        own_thread: own,
                        resolved_open_deferral: false,
                        ..facts(source)
                    };
                    let c = classify_event(&f);
                    assert!(matches!(c, EventClass::Normal | EventClass::Trigger(_)), "{source} {c:?}");
                }
            }
        }
    }

    #[test]
    fn an_overdue_thread_does_not_park_its_event() {
        let predecessor = EventFacts {
            own_thread: Some(t(2)),
            ..facts(HTTP)
        };
        assert!(parks_at_claim(&predecessor));
        assert!(parks_at_claim(&facts(TIMER_SOURCE_AGENT)));
        let overdue = EventFacts {
            resolved_overdue: true,
            ..predecessor
        };
        assert!(!parks_at_claim(&overdue));
        // The worker still sees a parked event.
        assert_eq!(classify_event(&overdue), EventClass::Parked);
        // Only a parked event parks.
        assert!(!parks_at_claim(&facts(HTTP)));
        assert!(!parks_at_claim(&facts(APPROVAL_SOURCE)));
    }
}
