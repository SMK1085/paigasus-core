// SPDX-License-Identifier: Apache-2.0
//! The bounded message text for the judge model (SMA-857 § 6.2, D40): the system and developer
//! text, the first user text and the latest user text of a request, cut to one byte bound. No I/O.
//!
//! The text is never logged. `Debug` prints the lengths only.

use std::fmt;
use std::sync::Arc;

/// The role of a seen message text (§ 6.2). Only these roles give text to the screen sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRole {
    System,
    Developer,
    User,
}

/// The marker that replaces cut or dropped text. It counts inside the bound.
pub const CUT_MARKER: &str = "[…cut]";

/// The minimum share of the first user text, when it has that much text.
const FIRST_USER_MIN: usize = 4096;
/// The minimum share of the latest user text, when it has that much text.
const LATEST_USER_MIN: usize = 2048;

/// The bounded copy of the system and user text of one request (§ 6.2).
#[derive(Clone)]
pub struct MessageText {
    /// Every system and developer text, joined with `"\n"`, cut in the middle when it does not fit.
    pub system: Arc<str>,
    /// The first user message that has a text part, cut at its end when it does not fit.
    pub first_user: Arc<str>,
    /// The last user message that has a text part. `None` when it is the first one. It starts
    /// with `"[…cut]\n"` when user messages between the first and the latest were dropped.
    pub latest_user: Option<Arc<str>>,
    /// Whether any text was cut or dropped.
    pub cut: bool,
}

impl fmt::Debug for MessageText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageText")
            .field("system_len", &self.system.len())
            .field("first_user_len", &self.first_user.len())
            .field("latest_user_len", &self.latest_user.as_ref().map(|t| t.len()))
            .field("cut", &self.cut)
            .finish()
    }
}

impl MessageText {
    /// Make the bounded copy (§ 6.2, plan PD8 as corrected by ruling C7).
    ///
    /// `system` holds the system and developer texts in order. `users` holds the text parts of
    /// each user message that has at least one text part, in order. The parts of one message, and
    /// the system texts, are joined with `"\n"`.
    ///
    /// The total byte length of the three fields is never more than `max_bytes`. The first user
    /// text gets at least 4096 bytes and the latest user text at least 2048 bytes, when they have
    /// that much text. The system text gets the rest. The space that is left goes to the first
    /// user text, then to the latest. The `"[…cut]\n"` prefix of a latest text after dropped
    /// messages counts inside the latest share. Every cut is on a UTF-8 character boundary.
    #[must_use]
    pub fn bounded(system: &[&str], users: &[Vec<&str>], max_bytes: usize) -> MessageText {
        let system_segs = joined(system, None);
        let first_segs = users.first().map(|u| joined(u, None)).unwrap_or_default();
        let dropped = users.len() > 2;
        let latest_segs = if users.len() >= 2 {
            let prefix = if dropped { Some(LATEST_PREFIX) } else { None };
            users.last().map(|u| joined(u, prefix))
        } else {
            None
        };

        let s_len = total(&system_segs);
        let f_len = total(&first_segs);
        let l_len = latest_segs.as_deref().map_or(0, total);

        let rf = f_len.min(FIRST_USER_MIN).min(max_bytes);
        let rl = l_len.min(LATEST_USER_MIN).min(max_bytes - rf);
        let s_budget = s_len.min(max_bytes - rf - rl);
        let mut left = max_bytes - rf - rl - s_budget;
        let f_extra = (f_len - rf).min(left);
        left -= f_extra;
        let l_extra = (l_len - rl).min(left);

        let (system, s_cut) = cut_middle(&system_segs, s_budget);
        let (first_user, f_cut) = cut_end(&first_segs, rf + f_extra);
        let latest = latest_segs.as_deref().map(|segs| cut_end(segs, rl + l_extra));
        let l_cut = latest.as_ref().is_some_and(|(_, c)| *c);

        MessageText {
            system: Arc::from(system),
            first_user: Arc::from(first_user),
            latest_user: latest.map(|(t, _)| Arc::from(t)),
            cut: dropped || s_cut || f_cut || l_cut,
        }
    }
}

/// The prefix of a latest user text after dropped messages.
const LATEST_PREFIX: &str = "[…cut]\n";

/// The segments of `parts` joined with `"\n"`, after an optional prefix. No text is copied.
fn joined<'a>(parts: &[&'a str], prefix: Option<&'a str>) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(parts.len() * 2 + 1);
    out.extend(prefix);
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push("\n");
        }
        out.push(p);
    }
    out
}

fn total(segs: &[&str]) -> usize {
    segs.iter().map(|s| s.len()).sum()
}

/// Copy at most `n` bytes from the start of the segments, ending on a character boundary.
fn push_head(segs: &[&str], n: usize, out: &mut String) {
    let mut rem = n;
    for s in segs {
        if s.len() <= rem {
            out.push_str(s);
            rem -= s.len();
        } else {
            out.push_str(&s[..s.floor_char_boundary(rem)]);
            return;
        }
    }
}

/// Copy at most `n` bytes from the end of the segments, starting on a character boundary.
fn push_tail(segs: &[&str], n: usize, out: &mut String) {
    let mut rem = n;
    let mut first = segs.len();
    let mut start = 0;
    for (i, s) in segs.iter().enumerate().rev() {
        if s.len() <= rem {
            rem -= s.len();
            first = i;
        } else {
            first = i;
            start = s.ceil_char_boundary(s.len() - rem);
            break;
        }
    }
    for (i, s) in segs.iter().enumerate().skip(first) {
        out.push_str(if i == first { &s[start..] } else { s });
    }
}

/// The text cut at its end to at most `budget` bytes, with the marker, and whether it was cut.
/// When the marker does not fit, the cut text is only the start that fits.
fn cut_end(segs: &[&str], budget: usize) -> (String, bool) {
    let len = total(segs);
    let mut out = String::with_capacity(len.min(budget));
    if len <= budget {
        push_head(segs, len, &mut out);
        return (out, false);
    }
    match budget.checked_sub(CUT_MARKER.len()) {
        Some(keep) => {
            push_head(segs, keep, &mut out);
            out.push_str(CUT_MARKER);
        }
        None => push_head(segs, budget, &mut out),
    }
    (out, true)
}

/// The text cut in the middle to at most `budget` bytes: its start, the marker, its end. When the
/// marker does not fit, the cut text is empty.
fn cut_middle(segs: &[&str], budget: usize) -> (String, bool) {
    let len = total(segs);
    let mut out = String::with_capacity(len.min(budget));
    if len <= budget {
        push_head(segs, len, &mut out);
        return (out, false);
    }
    if let Some(keep) = budget.checked_sub(CUT_MARKER.len()) {
        let tail = keep / 2;
        push_head(segs, keep - tail, &mut out);
        out.push_str(CUT_MARKER);
        push_tail(segs, tail, &mut out);
    }
    (out, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(t: &MessageText) -> usize {
        t.system.len() + t.first_user.len() + t.latest_user.as_ref().map_or(0, |l| l.len())
    }

    #[test]
    fn the_marker_is_eight_bytes() {
        assert_eq!(CUT_MARKER.len(), 8, "`…` is 3 bytes in UTF-8 (ruling C7)");
        assert_eq!(LATEST_PREFIX, format!("{CUT_MARKER}\n"));
    }

    #[test]
    fn short_text_keeps_the_ends_and_marks_the_dropped_middle() {
        let t = MessageText::bounded(&["sys"], &[vec!["first"], vec!["mid"], vec!["last"]], 16384);
        assert_eq!((&*t.system, &*t.first_user, t.latest_user.as_deref()), ("sys", "first", Some("[…cut]\nlast")));
        assert!(t.cut, "the middle message is dropped");
    }

    #[test]
    fn short_text_with_two_user_messages_is_kept_whole() {
        let t = MessageText::bounded(&["s1", "s2"], &[vec!["first"], vec!["l1", "l2"]], 16384);
        assert_eq!((&*t.system, &*t.first_user, t.latest_user.as_deref(), t.cut), ("s1\ns2", "first", Some("l1\nl2"), false));
    }

    #[test]
    fn one_user_message_has_no_latest() {
        let t = MessageText::bounded(&[], &[vec!["a", "b"]], 16384);
        assert_eq!((&*t.first_user, t.latest_user.as_deref(), t.cut), ("a\nb", None, false));
    }

    #[test]
    fn no_text_gives_empty_fields() {
        let t = MessageText::bounded(&[], &[], 16384);
        assert_eq!((&*t.system, &*t.first_user, t.latest_user.as_deref(), t.cut), ("", "", None, false));
    }

    #[test]
    fn the_minimum_shares_hold_and_the_system_text_is_cut_in_the_middle() {
        let sys = format!("{}{}", "S".repeat(20_000), "E".repeat(20_000));
        let t = MessageText::bounded(&[&sys], &[vec![&"f".repeat(9000)], vec![&"l".repeat(9000)]], 16384);
        // rf = 4096, rl = 2048, system = 16384 - 6144 = 10240, nothing left over.
        assert_eq!(t.first_user.len(), 4096, "the first user text gets its minimum, with the marker inside");
        assert!(t.first_user.ends_with(CUT_MARKER));
        assert_eq!(t.latest_user.as_ref().unwrap().len(), 2048);
        assert_eq!(t.system.len(), 10240);
        assert!(t.system.starts_with('S') && t.system.ends_with('E') && t.system.contains(CUT_MARKER));
        assert!(size(&t) <= 16384);
        assert!(t.cut);
    }

    #[test]
    fn the_left_over_space_goes_to_the_first_user_text_then_the_latest() {
        let t = MessageText::bounded(&["sys"], &[vec![&"f".repeat(9000)], vec![&"l".repeat(9000)]], 16384);
        assert_eq!(t.system.len(), 3);
        assert_eq!(t.first_user.len(), 9000, "the first user text is whole");
        assert_eq!(t.latest_user.as_ref().unwrap().len(), 16384 - 3 - 9000);
        assert!(t.latest_user.as_ref().unwrap().ends_with(CUT_MARKER));
    }

    #[test]
    fn the_dropped_prefix_counts_inside_the_latest_share() {
        // Ruling C7: the latest text is 2048 bytes before the prefix, so the prefix must take
        // space from it, not from outside the bound.
        let sys = "s".repeat(20_000);
        let latest = "l".repeat(2048);
        let t = MessageText::bounded(&[&sys], &[vec![&"f".repeat(4096)], vec!["mid"], vec![&latest]], 16384);
        let l = t.latest_user.as_deref().unwrap();
        assert!(l.starts_with("[…cut]\n") && l.ends_with(CUT_MARKER), "{}", l.len());
        assert_eq!(l.len(), 2048);
        assert_eq!(size(&t), 16384);
    }

    #[test]
    fn unused_minimum_space_goes_to_the_system_text() {
        let t = MessageText::bounded(&[&"s".repeat(20_000)], &[vec!["short"]], 16384);
        assert_eq!(t.system.len(), 16384 - "short".len());
    }

    #[test]
    fn a_tiny_bound_still_holds() {
        for max in 0..40 {
            let t = MessageText::bounded(&["system text"], &[vec!["first user text"], vec!["m"], vec!["latest user text"]], max);
            assert!(size(&t) <= max, "max {max}: {}", size(&t));
            assert!(t.cut);
        }
    }

    #[test]
    fn every_cut_lands_on_a_char_boundary_and_respects_the_bound() {
        // Review Focus 3. "é" is 2 bytes, "日" 3 bytes, "🦀" 4 bytes. The prefix length 0..4 moves
        // the nominal cut to each byte inside each character.
        let maxes = [8192, 8193, 8194, 8195, 16384];
        for ch in ["é", "日", "🦀"] {
            for pad in 0..4 {
                let text = |n: usize| format!("{}{}", "a".repeat(pad), ch.repeat(n));
                let sys = text(10_000);
                let first = text(5_000);
                let mid = text(10);
                let latest = text(3_000);
                for max in maxes {
                    for (label, users) in [
                        ("two users", vec![vec![first.as_str()], vec![latest.as_str()]]),
                        ("a dropped middle", vec![vec![first.as_str()], vec![mid.as_str()], vec![latest.as_str()]]),
                        ("two parts", vec![vec![first.as_str(), "x"], vec![latest.as_str(), "y"]]),
                    ] {
                        let t = MessageText::bounded(&[&sys], &users, max);
                        let ctx = format!("{ch} pad {pad} max {max} {label}");
                        assert!(size(&t) <= max, "{ctx}: {}", size(&t));
                        // Each of the 4 cut points (2 in the system text) wastes at most 3 bytes.
                        assert!(max - size(&t) <= 12, "{ctx}: {}", size(&t));
                        assert!(t.cut, "{ctx}");
                        assert!(t.system.contains(CUT_MARKER) && t.first_user.ends_with(CUT_MARKER), "{ctx}");
                        let l = t.latest_user.as_deref().unwrap();
                        assert!(l.ends_with(CUT_MARKER), "{ctx}");
                        assert_eq!(l.starts_with("[…cut]\n"), users.len() == 3, "{ctx}");
                        // Only whole characters are kept: no replacement and no partial bytes.
                        for field in [&*t.system, &*t.first_user, l] {
                            let body = field.replace("[…cut]", "");
                            assert!(body.chars().all(|c| c == 'a' || c == '\n' || c.to_string() == ch), "{ctx}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn debug_prints_lengths_only() {
        let t = MessageText::bounded(&["canary-sys-77"], &[vec!["canary-user-77"]], 16384);
        let d = format!("{t:?}");
        assert!(!d.contains("canary"), "{d}");
        assert_eq!(d, "MessageText { system_len: 13, first_user_len: 14, latest_user_len: None, cut: false }");
    }
}
