// SPDX-License-Identifier: Apache-2.0

//! The text rules of `/messages/recent.md`.

use super::QueuedMessage;

/// The most lines in the file.
pub const RECENT_MAX_LINES: usize = 20;
/// The most bytes in the file.
pub const RECENT_MAX_BYTES: usize = 4096;
/// The most bytes in one line.
pub const RECENT_LINE_MAX_BYTES: usize = 256;

const SUMMARY_MAX_CHARS: usize = 80;

/// Cut `line` to `RECENT_LINE_MAX_BYTES` bytes, on a char boundary.
fn cut_line(mut line: String) -> String {
    if line.len() > RECENT_LINE_MAX_BYTES {
        let mut end = RECENT_LINE_MAX_BYTES;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    line
}

/// One line of the file for one queued message.
pub fn recent_line(m: &QueuedMessage) -> String {
    let source: String = match &m.subject {
        Some(subject) => subject.clone(),
        None => m.body.chars().take(SUMMARY_MAX_CHARS).collect(),
    };
    // A control character or a Unicode line separator would start a new line in the file.
    let summary: String = source.chars().map(|c| if c.is_control() || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c }).collect();
    let line = format!("- {} · {}", m.queued_at.strftime("%Y-%m-%dT%H:%M:%SZ"), summary);
    cut_line(line)
}

/// Put the lines of `messages` (newest last) before `base`, newest first, then trim from the bottom.
pub fn prepend_recent(base: &str, messages: &[QueuedMessage]) -> String {
    let mut lines: Vec<String> = messages.iter().rev().map(recent_line).collect();
    lines.extend(base.lines().map(|l| cut_line(l.to_owned())));
    lines.truncate(RECENT_MAX_LINES);
    while !lines.is_empty() && lines.iter().map(String::len).sum::<usize>() + lines.len() - 1 > RECENT_MAX_BYTES {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::OutboxMessageId;
    use jiff::Timestamp;
    use uuid::Uuid;

    fn msg(subject: Option<&str>, body: &str) -> QueuedMessage {
        QueuedMessage {
            id: OutboxMessageId::from_uuid(Uuid::nil()),
            subject: subject.map(str::to_owned),
            body: body.to_owned(),
            queued_at: "2026-12-07T21:00:00Z".parse::<Timestamp>().unwrap(),
        }
    }

    #[test]
    fn a_line_uses_the_subject_or_80_chars_of_the_body() {
        assert_eq!(recent_line(&msg(Some("Weekly report"), "x")), "- 2026-12-07T21:00:00Z · Weekly report");
        assert_eq!(recent_line(&msg(None, &format!("{}\nmore", "b".repeat(100)))), format!("- 2026-12-07T21:00:00Z · {}", "b".repeat(80)));
        assert_eq!(recent_line(&msg(None, "a\tb\r\nc")), "- 2026-12-07T21:00:00Z · a b  c");
        // PR review: the Unicode line and paragraph separators are not control characters.
        assert_eq!(recent_line(&msg(None, "a\u{2028}b\u{2029}c")), "- 2026-12-07T21:00:00Z · a b c");
    }

    #[test]
    fn a_line_is_cut_on_a_char_boundary() {
        // The prefix is 26 bytes. A 3-byte char then puts byte 256 inside a char (230 = 76 * 3 + 2).
        let l = recent_line(&msg(Some(&"€".repeat(100)), "x"));
        assert_eq!(l.len(), 254);
        assert_eq!(l.matches('€').count(), 76);
        assert!(std::str::from_utf8(l.as_bytes()).is_ok());
        // A cut that already falls on a boundary keeps all 256 bytes.
        assert_eq!(recent_line(&msg(Some(&"a".repeat(300)), "x")).len(), 256);
    }

    #[test]
    fn an_overlong_base_line_is_cut_on_a_char_boundary() {
        // 100 ASCII bytes, then 3-byte chars: byte 256 falls inside a char (156 = 52 * 3).
        let long = format!("{}{}", "a".repeat(100), "€".repeat(60));
        let out = prepend_recent(&format!("{long}\n- short"), &[msg(Some("new"), "x")]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].len(), 100 + 52 * 3);
        assert_eq!(lines[1].matches('€').count(), 52);
        assert_eq!(lines[2], "- short");
    }

    #[test]
    fn newest_first() {
        let out = prepend_recent("- old", &[msg(Some("first"), "x"), msg(Some("second"), "x")]);
        assert_eq!(out.lines().collect::<Vec<_>>(), ["- 2026-12-07T21:00:00Z · second", "- 2026-12-07T21:00:00Z · first", "- old"]);
    }

    #[test]
    fn prepend_trims_an_oversized_base() {
        let base: String = (0..30).map(|i| format!("- {i} {}\n", "z".repeat(190))).collect();
        let out = prepend_recent(&base, &[msg(Some("new"), "x")]);
        assert_eq!(out.lines().count(), RECENT_MAX_LINES);
        assert!(out.len() <= RECENT_MAX_BYTES);
        assert!(out.starts_with("- 2026-12-07T21:00:00Z · new"));
        assert!(out.contains("- 0 "));
        assert!(!out.contains("- 29 "));
    }

    /// A new line, then 19 base lines. The last base line takes up the rest, so the total is `total` bytes.
    fn base_with_total(total: usize) -> (String, usize) {
        let new_len = recent_line(&msg(Some("new"), "x")).len();
        let n = 19;
        let last = total - new_len - n - (n - 1) * 215;
        let mut lines: Vec<String> = (0..n - 1).map(|i| format!("{i:<215}")).collect();
        lines.push(format!("{:<last$}", "last"));
        (lines.join("\n"), last)
    }

    #[test]
    fn the_byte_cap_binds_at_exactly_4096() {
        let (base, _) = base_with_total(RECENT_MAX_BYTES);
        let out = prepend_recent(&base, &[msg(Some("new"), "x")]);
        assert_eq!(out.len(), RECENT_MAX_BYTES);
        assert_eq!(out.lines().count(), 20);
    }

    #[test]
    fn one_byte_over_the_cap_drops_a_line() {
        let (base, last) = base_with_total(RECENT_MAX_BYTES + 1);
        let out = prepend_recent(&base, &[msg(Some("new"), "x")]);
        assert_eq!(out.lines().count(), 19);
        assert_eq!(out.len(), RECENT_MAX_BYTES + 1 - last - 1);
        assert!(out.len() <= RECENT_MAX_BYTES);
    }

    #[test]
    fn an_empty_base_gives_only_the_new_lines() {
        assert_eq!(prepend_recent("", &[msg(Some("a"), "x")]).lines().count(), 1);
    }
}
