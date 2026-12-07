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

/// One line of the file for one queued message.
pub fn recent_line(m: &QueuedMessage) -> String {
    let source: String = match &m.subject {
        Some(subject) => subject.clone(),
        None => m.body.chars().take(SUMMARY_MAX_CHARS).collect(),
    };
    let summary: String = source.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut line = format!("- {} · {}", m.queued_at.strftime("%Y-%m-%dT%H:%M:%SZ"), summary);
    if line.len() > RECENT_LINE_MAX_BYTES {
        let mut end = RECENT_LINE_MAX_BYTES;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    line
}

/// Put the lines of `messages` (newest last) before `base`, newest first, then trim from the bottom.
pub fn prepend_recent(base: &str, messages: &[QueuedMessage]) -> String {
    let mut lines: Vec<String> = messages.iter().rev().map(recent_line).collect();
    lines.extend(base.lines().map(str::to_owned));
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
    }

    #[test]
    fn a_line_is_cut_on_a_char_boundary() {
        let l = recent_line(&msg(Some(&"é".repeat(150)), "x"));
        assert!(l.len() <= 256);
        assert!(l.is_char_boundary(l.len()));
        assert!(l.ends_with('é'));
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
        assert!(out.lines().count() <= RECENT_MAX_LINES);
        assert!(out.len() <= RECENT_MAX_BYTES);
        assert!(out.starts_with("- 2026-12-07T21:00:00Z · new"));
        assert!(out.contains("- 0 "));
        assert!(!out.contains("- 29 "));
    }

    #[test]
    fn an_empty_base_gives_only_the_new_lines() {
        assert_eq!(prepend_recent("", &[msg(Some("a"), "x")]).lines().count(), 1);
    }
}
