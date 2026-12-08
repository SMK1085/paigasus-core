// SPDX-License-Identifier: Apache-2.0

//! The pure pacing decision of the outbox: quiet hours and the hourly rate limit (spec §5.6).

use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{Timestamp, civil};

use crate::timer::instant_after;

const HOUR: Duration = Duration::from_secs(3600);

/// The quiet hours of a principal in its time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quiet {
    pub tz: TimeZone,
    pub start: civil::Time,
    pub end: civil::Time,
}

/// The inputs of one pacing decision.
#[derive(Debug, Clone)]
pub struct PacingInput {
    pub now: Timestamp,
    pub exempt: bool,
    pub quiet: Option<Quiet>,
    pub limit_per_hour: u32,
    pub sent_last_hour: u32,
    pub sending: u32,
    pub oldest_sent_in_hour: Option<Timestamp>,
}

/// The result of a pacing decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pacing {
    Send,
    /// Do not send now. `hint` is the earliest time that the decision can change.
    /// `None` means that the caller rechecks after a short delay. A hold that only in-flight
    /// sends cause has no hint, because a failed send frees a slot at any time.
    Hold {
        hint: Option<Timestamp>,
    },
}

/// True when `now` is inside the quiet window. An equal start and end is an empty window.
#[must_use]
pub fn in_quiet(q: &Quiet, now: Timestamp) -> bool {
    if q.start == q.end {
        return false;
    }
    let local = q.tz.to_datetime(now).time();
    if q.start < q.end { q.start <= local && local < q.end } else { local >= q.start || local < q.end }
}

/// The end of the quiet window that follows `now`. An end in a gap resolves to the transition. An
/// end in a fold resolves to the first occurrence after `now`. The result is always after `now`. `None` when the zone math fails.
#[must_use]
pub fn quiet_end_after(q: &Quiet, now: Timestamp) -> Option<Timestamp> {
    let zoned = q.tz.to_datetime(now);
    let local = zoned.time();
    let mut d = zoned.date();
    // The end of the window is on the next day when today's end has passed, or when the window
    // crosses midnight and `now` is in its evening part.
    let evening = q.start > q.end && local >= q.start;
    if local >= q.end || evening {
        d = d.tomorrow().ok()?;
    }
    instant_after(&q.tz, d.to_datetime(q.end), now).ok()
}

/// Decide whether a message may go now.
#[must_use]
pub fn decide(input: &PacingInput) -> Pacing {
    if !input.exempt
        && let Some(q) = input.quiet.as_ref()
        && in_quiet(q, input.now)
    {
        return Pacing::Hold { hint: quiet_end_after(q, input.now) };
    }
    if input.sent_last_hour.saturating_add(input.sending) >= input.limit_per_hour {
        // The sent count alone is under the limit: only in-flight sends fill it. A failed
        // send frees a slot at once, so give no hint and let the caller recheck soon.
        if input.sent_last_hour < input.limit_per_hour {
            return Pacing::Hold { hint: None };
        }
        return Pacing::Hold {
            hint: input.oldest_sent_in_hour.and_then(|t| t.checked_add(HOUR).ok()),
        };
    }
    Pacing::Send
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }
    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }
    fn t(s: &str) -> civil::Time {
        s.parse().unwrap()
    }
    fn quiet(tz: &str, start: &str, end: &str) -> Quiet {
        Quiet {
            tz: TimeZone::get(tz).unwrap(),
            start: t(start),
            end: t(end),
        }
    }
    fn input(now: Timestamp, exempt: bool, quiet: Option<Quiet>) -> PacingInput {
        PacingInput {
            now,
            exempt,
            quiet,
            limit_per_hour: 10,
            sent_last_hour: 0,
            sending: 0,
            oldest_sent_in_hour: None,
        }
    }
    fn exempt_input(now: Timestamp, q: Quiet, limit: u32, sent: u32) -> PacingInput {
        PacingInput {
            limit_per_hour: limit,
            sent_last_hour: sent,
            ..input(now, true, Some(q))
        }
    }

    #[test]
    fn a_message_at_23_00_is_held_after_a_send_at_21_00() {
        let q = quiet("Europe/Berlin", "22:00", "07:00");
        assert_eq!(decide(&input(at("2026-12-07T21:00:00+01:00"), false, Some(q.clone()))), Pacing::Send);
        let h = decide(&input(at("2026-12-07T23:00:00+01:00"), false, Some(q)));
        assert_eq!(
            h,
            Pacing::Hold {
                hint: Some(ts("2026-12-08T06:00:00Z"))
            }
        );
    }

    /// The exact edges of a window that crosses midnight: the start is inside, the end is outside.
    #[test]
    fn a_midnight_crossing_window_includes_its_start_and_excludes_its_end() {
        let q = quiet("Europe/Berlin", "22:00", "07:00");
        assert!(in_quiet(&q, at("2026-12-07T22:00:00+01:00")), "22:00 is quiet");
        assert!(!in_quiet(&q, at("2026-12-08T07:00:00+01:00")), "07:00 is not quiet");
    }

    #[test]
    fn an_in_flight_hold_has_no_hint() {
        let input = PacingInput {
            limit_per_hour: 10,
            sent_last_hour: 9,
            sending: 1,
            oldest_sent_in_hour: Some(ts("2026-12-07T10:05:00Z")),
            ..input(ts("2026-12-07T10:30:00Z"), false, None)
        };
        assert_eq!(decide(&input), Pacing::Hold { hint: None });
    }

    #[test]
    fn the_eleventh_message_in_an_hour_is_held() {
        let now = ts("2026-12-07T10:30:00Z");
        let mk = |sent, sending| PacingInput {
            sent_last_hour: sent,
            sending,
            oldest_sent_in_hour: Some(ts("2026-12-07T10:05:00Z")),
            ..input(now, false, None)
        };
        assert_eq!(
            decide(&mk(10, 0)),
            Pacing::Hold {
                hint: Some(ts("2026-12-07T11:05:00Z"))
            }
        );
        assert_eq!(decide(&mk(9, 0)), Pacing::Send);
        assert!(matches!(decide(&mk(9, 1)), Pacing::Hold { .. }));
    }

    #[test]
    fn quiet_hours_across_midnight_on_a_dst_day() {
        let q = quiet("America/New_York", "22:00", "07:00");
        let fall = ts("2026-11-01T11:30:00Z"); // 06:30 EST
        assert!(in_quiet(&q, fall));
        assert_eq!(quiet_end_after(&q, fall), Some(ts("2026-11-01T12:00:00Z")));
        let spring = ts("2026-03-08T10:59:00Z"); // 06:59 EDT
        assert!(in_quiet(&q, spring));
        assert_eq!(quiet_end_after(&q, spring), Some(ts("2026-03-08T11:00:00Z")));
    }

    #[test]
    fn a_window_end_in_the_spring_gap_moves_to_the_next_valid_instant() {
        let q = quiet("Europe/Berlin", "22:00", "02:30");
        assert_eq!(quiet_end_after(&q, ts("2026-03-28T23:30:00Z")), Some(ts("2026-03-29T01:00:00Z")));
    }

    #[test]
    fn a_window_end_in_the_autumn_fold_takes_the_first_occurrence() {
        let q = quiet("Europe/Berlin", "22:00", "02:30");
        // 02:30 occurs at 00:30Z (CEST) and at 01:30Z (CET) on 2026-10-25. The first one wins.
        assert_eq!(quiet_end_after(&q, ts("2026-10-24T22:30:00Z")), Some(ts("2026-10-25T00:30:00Z")));
    }

    #[test]
    fn in_the_second_pass_of_a_fold_the_end_is_the_second_occurrence() {
        let q = quiet("Europe/Berlin", "22:00", "02:30");
        // 01:10Z is 02:10 CET, the second pass of the fold. The first 02:30 (00:30Z) is past.
        let now = ts("2026-10-25T01:10:00Z");
        assert!(in_quiet(&q, now));
        let end = quiet_end_after(&q, now).unwrap();
        assert!(end > now);
        assert_eq!(end, ts("2026-10-25T01:30:00Z"));
    }

    #[test]
    fn a_new_york_window_before_the_spring_transition() {
        let q = quiet("America/New_York", "22:00", "07:00");
        let now = ts("2026-03-08T04:00:00Z"); // 23:00 EST on 03-07
        assert!(in_quiet(&q, now));
        assert_eq!(quiet_end_after(&q, now), Some(ts("2026-03-08T11:00:00Z")));
    }

    #[test]
    fn an_equal_window_is_empty() {
        let q = quiet("UTC", "07:00", "07:00");
        assert!(!in_quiet(&q, ts("2026-12-07T07:00:00Z")));
        assert!(!in_quiet(&q, ts("2026-12-07T12:00:00Z")));
        assert_eq!(decide(&input(ts("2026-12-07T07:00:00Z"), false, Some(q))), Pacing::Send);
    }

    #[test]
    fn an_exempt_message_passes_quiet_hours_but_obeys_its_limit() {
        let q = quiet("UTC", "22:00", "07:00");
        assert_eq!(decide(&exempt_input(ts("2026-12-07T23:00:00Z"), q.clone(), 30, 5)), Pacing::Send);
        assert!(matches!(decide(&exempt_input(ts("2026-12-07T23:00:00Z"), q, 30, 30)), Pacing::Hold { .. }));
    }

    #[test]
    fn a_window_that_does_not_cross_midnight() {
        let q = quiet("UTC", "12:00", "13:00");
        assert!(in_quiet(&q, ts("2026-12-07T12:30:00Z")));
        assert!(!in_quiet(&q, ts("2026-12-07T13:00:00Z")));
        assert!(!in_quiet(&q, ts("2026-12-07T11:59:00Z")));
        assert_eq!(quiet_end_after(&q, ts("2026-12-07T12:30:00Z")), Some(ts("2026-12-07T13:00:00Z")));
    }

    #[test]
    fn no_quiet_hours_and_room_sends() {
        assert_eq!(decide(&input(ts("2026-12-07T03:00:00Z"), false, None)), Pacing::Send);
    }
}
