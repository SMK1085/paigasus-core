// SPDX-License-Identifier: Apache-2.0

//! Tests of the domain value objects.

use jiff::Timestamp;
use uuid::Uuid;

use crate::deferral::PendingToolCallState::{self, *};
use crate::deferral::{ArgsHash, CallStatus, Decision, ResolutionOutcome};
use crate::error::DomainError;
use crate::ids::{AgentId, DeferralId, InboxId, PrincipalId, TimerId};
use crate::inbox::Inbox;
use crate::outbox::OutboxPayload;
use crate::ports::{IdSource, RunClock, TimerRepository, TzResolver};
use crate::timer::fake::{FakeClock, InMemoryTimerRepository, MapTzResolver, SeqIds};
use crate::timer::{ApplyError, Note, NoteError, Timer, TimerCaps, TimerChanges, TimerKind, TimerOrigin, TimerParts, TimerStatus, TimerView};

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[test]
fn inbox_new_rejects_an_agent_of_another_org() {
    let r = Inbox::new(InboxId::new(u(1), u(2)), AgentId::new(u(9), u(3)), PrincipalId::from_uuid(u(4)), Timestamp::UNIX_EPOCH);
    assert_eq!(r, Err(DomainError::OrgMismatch { inbox_org: u(1), agent_org: u(9) }));
}

#[test]
fn inbox_new_takes_its_org_from_the_inbox_prn() {
    let inbox = Inbox::new(InboxId::new(u(1), u(2)), AgentId::new(u(1), u(3)), PrincipalId::from_uuid(u(4)), Timestamp::UNIX_EPOCH).unwrap();
    assert_eq!(inbox.org(), u(1));
}

fn ts(raw: &str) -> Timestamp {
    raw.parse().unwrap()
}

fn follow_up(id: u128, inbox: &InboxId, origin: TimerOrigin, next: Timestamp) -> Timer {
    Timer::new(TimerParts {
        id: TimerId::from_uuid(u(id)),
        inbox: inbox.clone(),
        kind: TimerKind::FollowUp,
        thread: None,
        note: Note::parse("n").unwrap(),
        origin,
        status: TimerStatus::Active,
        scheduled_at: next,
        next_fire_at: next,
        deferral_id: None,
    })
}

fn view(timer: Timer, created_at: Timestamp) -> TimerView {
    TimerView {
        timer,
        fire_count: 0,
        last_fired_at: None,
        created_at,
    }
}

#[test]
fn timer_fire_event_id_is_deterministic() {
    let inbox = InboxId::new(u(1), u(2));
    let timer = follow_up(1, &inbox, TimerOrigin::Agent, ts("2026-03-29T01:00:00Z"));
    let id = timer.fire_event_id(ts("2026-03-29T01:00:00Z"));
    assert_eq!(id, "timer:00000000-0000-0000-0000-000000000001:2026-03-29T01:00:00Z");
    assert_eq!(id.len(), 63);
}

#[test]
fn next_fire_at_is_rounded_up() {
    let inbox = InboxId::new(u(1), u(2));
    let t = follow_up(1, &inbox, TimerOrigin::Agent, ts("2026-03-29T01:00:00.000001Z"));
    assert_eq!(t.next_fire_at(), ts("2026-03-29T01:00:01Z"));
    let t = follow_up(1, &inbox, TimerOrigin::Agent, ts("2026-03-29T01:00:00Z"));
    assert_eq!(t.next_fire_at(), ts("2026-03-29T01:00:00Z"));
}

#[test]
fn note_rules() {
    assert!(Note::parse(&"\u{e9}".repeat(1000)).is_ok());
    assert_eq!(Note::parse(&"\u{e9}".repeat(1001)), Err(NoteError::TooLong { chars: 1001 }));
    assert_eq!(Note::parse("a\0b"), Err(NoteError::Nul));
    assert_eq!(Note::parse("").unwrap().as_str(), "");
}

#[test]
fn status_and_origin_round_trip() {
    for s in [TimerStatus::Active, TimerStatus::Done, TimerStatus::Cancelled, TimerStatus::Failed] {
        assert_eq!(TimerStatus::parse(s.as_str()), Some(s));
    }
    for o in [TimerOrigin::Agent, TimerOrigin::System] {
        assert_eq!(TimerOrigin::parse(o.as_str()), Some(o));
    }
    assert_eq!(TimerStatus::parse("x"), None);
    assert_eq!(TimerOrigin::parse("x"), None);
}

#[test]
fn kind_names() {
    assert_eq!(TimerKind::FollowUp.as_str(), "follow_up");
}

#[test]
fn caps_defaults() {
    let c = TimerCaps::default();
    assert_eq!(
        (
            c.min_schedule_interval_secs,
            c.max_active_per_inbox,
            c.max_horizon_days,
            c.min_follow_up_delay_secs,
            c.max_agent_timers_created_per_day
        ),
        (900, 50, 366, 60, 100)
    );
}

#[test]
fn timer_changes_is_empty() {
    let inbox = InboxId::new(u(1), u(2));
    assert!(TimerChanges::default().is_empty());
    let with_insert = TimerChanges {
        inserts: vec![follow_up(1, &inbox, TimerOrigin::Agent, Timestamp::UNIX_EPOCH)],
        cancels: vec![],
    };
    assert!(!with_insert.is_empty());
    let with_cancel = TimerChanges {
        inserts: vec![],
        cancels: vec![(TimerId::from_uuid(u(1)), TimerOrigin::Agent)],
    };
    assert!(!with_cancel.is_empty());
}

#[tokio::test]
async fn the_fake_repository_scopes_by_inbox() {
    let x = InboxId::new(u(1), u(2));
    let y = InboxId::new(u(1), u(3));
    let repo = InMemoryTimerRepository::default();
    let t0 = ts("2026-03-29T00:00:00Z");
    repo.seed(view(follow_up(10, &x, TimerOrigin::Agent, ts("2026-03-30T00:00:00Z")), ts("2026-03-29T10:00:00Z")));
    repo.seed(view(follow_up(11, &x, TimerOrigin::Agent, ts("2026-03-29T12:00:00Z")), ts("2026-03-29T11:00:00Z")));
    repo.seed(view(follow_up(12, &x, TimerOrigin::System, ts("2026-03-29T12:00:00Z")), ts("2026-03-29T11:00:00Z")));
    repo.seed(view(follow_up(13, &y, TimerOrigin::Agent, ts("2026-03-29T12:00:00Z")), ts("2026-03-29T11:00:00Z")));
    let listed = repo.list_live(&x, TimerOrigin::Agent).await.unwrap();
    let ids: Vec<_> = listed.iter().map(|v| v.timer.id()).collect();
    assert_eq!(ids, [TimerId::from_uuid(u(11)), TimerId::from_uuid(u(10))]);
    assert_eq!(repo.get(&y, TimerId::from_uuid(u(10))).await.unwrap(), None);
    assert!(repo.get(&x, TimerId::from_uuid(u(10))).await.unwrap().is_some());
    assert_eq!(repo.count_agent_created_since(&x, t0).await.unwrap(), 2);
    assert_eq!(repo.count_agent_created_since(&x, ts("2026-03-29T10:00:00Z")).await.unwrap(), 1);
    assert_eq!(repo.live_agent_ids(&x).await.unwrap().len(), 2);
    repo.set_status(TimerId::from_uuid(u(10)), TimerStatus::Cancelled);
    assert_eq!(repo.live_agent_ids(&x).await.unwrap(), [TimerId::from_uuid(u(11))]);
    assert_eq!(repo.get(&x, TimerId::from_uuid(u(10))).await.unwrap().unwrap().timer.status(), TimerStatus::Cancelled);
}

#[test]
fn paused_round_trips() {
    assert_eq!(TimerStatus::parse("paused"), Some(TimerStatus::Paused));
    assert_eq!(TimerStatus::Paused.as_str(), "paused");
    assert!(TimerStatus::Paused.is_live());
    assert!(TimerStatus::Active.is_live());
    assert!(!TimerStatus::Done.is_live());
    assert!(!TimerStatus::Cancelled.is_live());
    assert!(!TimerStatus::Failed.is_live());
}

#[test]
fn apply_error_display_pins_the_text() {
    let id = TimerId::from_uuid(u(1));
    let cases = [
        (ApplyError::InboxMismatch { id }, format!("timer {} belongs to another inbox", id.uuid())),
        (ApplyError::InvalidInsert { id }, format!("timer {} is not a valid insert", id.uuid())),
        (
            ApplyError::CapExceeded { before: 49, after: 51, limit: 50 },
            "active timer limit exceeded: 49 before, 51 after, limit 50".to_string(),
        ),
        (ApplyError::BudgetExceeded { created: 101, limit: 100 }, "daily timer budget exceeded: 101 made, limit 100".to_string()),
        (ApplyError::LeaseMissing, "the inbox has no lease row".to_string()),
        (ApplyError::Store("db down".to_string()), "store error: db down".to_string()),
    ];
    for (err, text) in cases {
        assert_eq!(err.to_string(), text);
    }
}

#[test]
fn the_fakes_clock_ids_and_zones() {
    let clock = FakeClock::new(ts("2026-03-29T00:00:00Z"));
    clock.advance(jiff::SignedDuration::from_secs(90));
    assert_eq!(clock.now(), ts("2026-03-29T00:01:30Z"));
    let ids = SeqIds::default();
    assert_eq!(ids.new_uuid(), u(0x1000));
    assert_eq!(ids.new_uuid(), u(0x1001));
    let tz = MapTzResolver::new(&[("UTC", jiff::tz::TimeZone::UTC)]);
    assert!(tz.resolve("UTC").is_ok());
    assert!(tz.resolve("Europe/Berlin").is_err());
}

/// Every status that the six states, two decisions and no-decision can make.
fn every_status() -> Vec<CallStatus> {
    let mut all = Vec::new();
    for state in [Open, Decided, Expired, Superseded, Executing, Resolved] {
        for decision in [None, Some(Decision::Approve), Some(Decision::Deny)] {
            let outcome = (state == Resolved).then_some(ResolutionOutcome::Executed);
            all.push(CallStatus { state, decision, outcome });
        }
    }
    all
}

const OUTCOMES: [ResolutionOutcome; 7] = [
    ResolutionOutcome::Executed,
    ResolutionOutcome::Denied,
    ResolutionOutcome::Expired,
    ResolutionOutcome::Superseded,
    ResolutionOutcome::OutcomeUnknown,
    ResolutionOutcome::Refused,
    ResolutionOutcome::Abandoned,
];

fn is_invalid(r: Result<CallStatus, DomainError>) -> bool {
    matches!(r, Err(DomainError::InvalidTransition { .. }))
}

#[test]
fn pending_tool_call_state_allows_only_the_table_transitions() {
    for s in every_status() {
        let live_decision = s.decision.is_some();
        // open -> decided
        for d in [Decision::Approve, Decision::Deny] {
            let got = s.decide(d);
            if s.state == Open && !live_decision {
                assert_eq!(
                    got,
                    Ok(CallStatus {
                        state: Decided,
                        decision: Some(d),
                        outcome: None
                    }),
                    "{s:?}.decide"
                );
            } else {
                assert!(is_invalid(got), "{s:?}.decide({d:?})");
            }
        }
        // open -> expired, open -> superseded
        for (name, got, to) in [("expire", s.expire(), Expired), ("supersede", s.supersede(), Superseded)] {
            if s.state == Open {
                assert_eq!(got, Ok(CallStatus { state: to, ..s }), "{s:?}.{name}");
            } else {
                assert!(is_invalid(got), "{s:?}.{name}");
            }
        }
        // decided + approve -> executing
        let got = s.start_executing();
        if s.state == Decided && s.decision == Some(Decision::Approve) {
            assert_eq!(got, Ok(CallStatus { state: Executing, ..s }));
        } else {
            assert!(is_invalid(got), "{s:?}.start_executing");
        }
        // executing | decided + deny | expired | superseded -> resolved
        let may_resolve = matches!(s.state, Executing | Expired | Superseded) || (s.state == Decided && s.decision == Some(Decision::Deny));
        for o in OUTCOMES {
            let got = s.resolve(o);
            if may_resolve {
                assert_eq!(
                    got,
                    Ok(CallStatus {
                        state: Resolved,
                        decision: s.decision,
                        outcome: Some(o)
                    }),
                    "{s:?}.resolve({o:?})"
                );
            } else {
                assert!(is_invalid(got), "{s:?}.resolve({o:?})");
            }
        }
        // any but resolved -> resolved, with abandoned or refused
        for o in OUTCOMES {
            let got = s.abandon(o);
            if s.state != Resolved && matches!(o, ResolutionOutcome::Abandoned | ResolutionOutcome::Refused) {
                assert_eq!(
                    got,
                    Ok(CallStatus {
                        state: Resolved,
                        decision: s.decision,
                        outcome: Some(o)
                    }),
                    "{s:?}.abandon({o:?})"
                );
            } else {
                assert_eq!(got, Err(DomainError::InvalidTransition { from: s.state, to: Resolved }), "{s:?}.abandon({o:?})");
            }
        }
    }
}

#[test]
fn a_decision_is_written_once() {
    let decided = CallStatus::open().decide(Decision::Approve).unwrap();
    assert!(is_invalid(decided.decide(Decision::Deny)));
    let expired = CallStatus::open().expire().unwrap();
    assert!(is_invalid(expired.decide(Decision::Approve)));
}

#[test]
fn start_executing_needs_an_approval() {
    let denied = CallStatus::open().decide(Decision::Deny).unwrap();
    assert!(is_invalid(denied.start_executing()));
}

#[test]
fn resolve_rejects_an_approved_row_that_did_not_execute() {
    let approved = CallStatus::open().decide(Decision::Approve).unwrap();
    assert!(is_invalid(approved.resolve(ResolutionOutcome::Executed)));
}

#[test]
fn abandon_takes_only_abandoned_or_refused() {
    let executing = CallStatus::open().decide(Decision::Approve).unwrap().start_executing().unwrap();
    assert!(is_invalid(executing.abandon(ResolutionOutcome::Executed)));
    assert_eq!(executing.abandon(ResolutionOutcome::Refused).unwrap().state, Resolved);
    let resolved = executing.resolve(ResolutionOutcome::Executed).unwrap();
    assert!(is_invalid(resolved.abandon(ResolutionOutcome::Abandoned)));
}

#[test]
fn no_transition_changes_the_decision() {
    for d in [Decision::Approve, Decision::Deny] {
        let decided = CallStatus::open().decide(d).unwrap();
        let mut next = vec![decided.abandon(ResolutionOutcome::Abandoned)];
        next.push(decided.start_executing().and_then(|e| e.resolve(ResolutionOutcome::Executed)));
        next.push(decided.resolve(ResolutionOutcome::Denied));
        for r in next.into_iter().flatten() {
            assert_eq!(r.decision, Some(d));
        }
        assert_eq!(decided.decision, Some(d));
    }
}

#[test]
fn the_state_words_match_the_m0013_check() {
    let states = [Open, Decided, Expired, Superseded, Executing, Resolved];
    let words = ["open", "decided", "expired", "superseded", "executing", "resolved"];
    for (s, w) in states.into_iter().zip(words) {
        assert_eq!(s.as_str(), w);
        assert_eq!(PendingToolCallState::parse(w), Some(s));
        assert_eq!(serde_json::to_string(&s).unwrap(), format!("\"{w}\""));
    }
    for (d, w) in [(Decision::Approve, "approve"), (Decision::Deny, "deny")] {
        assert_eq!(d.as_str(), w);
        assert_eq!(Decision::parse(w), Some(d));
    }
    let outcome_words = ["executed", "denied", "expired", "superseded", "outcome_unknown", "refused", "abandoned"];
    for (o, w) in OUTCOMES.into_iter().zip(outcome_words) {
        assert_eq!(o.as_str(), w);
        assert_eq!(ResolutionOutcome::parse(w), Some(o));
    }
    assert_eq!(PendingToolCallState::parse("approved"), None);
    assert_eq!(Decision::parse("Approve"), None);
    assert_eq!(ResolutionOutcome::parse(""), None);
}

#[test]
fn args_hash_hex_round_trips() {
    let hash = ArgsHash::from_bytes(core::array::from_fn(|i| (i * 9) as u8));
    let hex = hash.to_hex();
    assert_eq!(hex.len(), 64);
    assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_eq!(ArgsHash::from_hex(&hex), Some(hash));
    assert_eq!(hash.as_bytes()[1], 9);
    assert_eq!(ArgsHash::from_hex(&hex[..63]), None);
    assert_eq!(ArgsHash::from_hex(&hex.to_uppercase()), None);
    assert_eq!(ArgsHash::from_hex(&"g".repeat(64)), None);
}

#[test]
fn pending_tool_call_state_serializes_in_snake_case() {
    assert_eq!(serde_json::to_string(&Open).unwrap(), "\"open\"");
    assert_eq!(serde_json::to_string(&Superseded).unwrap(), "\"superseded\"");
    assert_eq!(serde_json::to_string(&ResolutionOutcome::OutcomeUnknown).unwrap(), "\"outcome_unknown\"");
}

#[test]
fn outbox_payload_message_serializes_with_a_kind_tag() {
    let payload = OutboxPayload::Message {
        subject: None,
        body: "hi".to_string(),
    };
    assert_eq!(serde_json::to_string(&payload).unwrap(), r#"{"kind":"message","subject":null,"body":"hi"}"#);
}

#[test]
fn a_deferral_id_needs_a_system_follow_up() {
    let inbox = InboxId::new(u(1), u(2));
    let parts = |origin, kind| TimerParts {
        id: TimerId::from_uuid(u(5)),
        inbox: inbox.clone(),
        kind,
        thread: None,
        note: Note::parse("approval expiry").unwrap(),
        origin,
        status: TimerStatus::Active,
        scheduled_at: ts("2026-03-29T01:00:00Z"),
        next_fire_at: ts("2026-03-29T01:00:00Z"),
        deferral_id: Some(DeferralId::parse("d1").unwrap()),
    };
    assert!(matches!(Timer::try_new(parts(TimerOrigin::Agent, TimerKind::FollowUp)), Err(DomainError::InvalidTimer { .. })));
    let timer = Timer::try_new(parts(TimerOrigin::System, TimerKind::FollowUp)).unwrap();
    assert_eq!(timer.deferral_id().map(DeferralId::as_str), Some("d1"));
    assert_eq!(follow_up(1, &inbox, TimerOrigin::System, ts("2026-03-29T01:00:00Z")).deferral_id(), None);
}
