// SPDX-License-Identifier: Apache-2.0

//! The per-run buffer of messages that `send_message` queues.

use std::sync::Arc;

use jiff::Timestamp;

use super::QueuedMessage;
use crate::ids::OutboxMessageId;
use crate::ports::IdSource;
use crate::run::replace_nul;

/// The name of the `send_message` tool.
pub const SEND_MESSAGE_TOOL_NAME: &str = "send_message";
/// The most bytes in a body.
pub const BODY_MAX_BYTES: usize = 16 * 1024;
/// The most characters in a subject.
pub const SUBJECT_MAX_CHARS: usize = 200;
/// The text for a principal without a delivery channel.
pub const NO_CHANNEL_TEXT: &str = "No delivery channel is set for this principal. The message was not queued.";

/// Why `queue` refused a message. The model reads the text, so a refusal is not an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueRefusal {
    NoChannel,
    LimitReached { limit: u32 },
    BodyTooLong,
    BodyEmpty,
    SubjectTooLong,
    SubjectNotOneLine,
}

impl QueueRefusal {
    /// The text that the model reads.
    pub fn model_text(&self) -> String {
        match self {
            QueueRefusal::NoChannel => NO_CHANNEL_TEXT.to_owned(),
            QueueRefusal::LimitReached { limit } => {
                format!("This run already queued {limit} messages. The message was not queued.")
            }
            QueueRefusal::BodyTooLong => {
                format!("The body is longer than {BODY_MAX_BYTES} bytes. The message was not queued.")
            }
            QueueRefusal::BodyEmpty => "The body is empty. The message was not queued.".to_owned(),
            QueueRefusal::SubjectTooLong => {
                format!("The subject is longer than {SUBJECT_MAX_CHARS} characters. The message was not queued.")
            }
            QueueRefusal::SubjectNotOneLine => "The subject must be one line. The message was not queued.".to_owned(),
        }
    }
}

struct NoIds;

impl IdSource for NoIds {
    fn new_uuid(&self) -> uuid::Uuid {
        uuid::Uuid::nil()
    }
}

/// The messages that one run queued.
pub struct OutboxWorkspace {
    limit: u32,
    open: bool,
    sealed: bool,
    ids: Arc<dyn IdSource>,
    buffer: Vec<QueuedMessage>,
}

impl OutboxWorkspace {
    /// Make a workspace that takes at most `limit` messages. Without a channel it takes none.
    pub fn new(limit: u32, has_channel: bool, ids: Arc<dyn IdSource>) -> Self {
        OutboxWorkspace {
            limit,
            open: has_channel,
            sealed: false,
            ids,
            buffer: Vec::new(),
        }
    }

    /// Make a workspace that refuses every call with `NoChannel`.
    pub fn closed() -> Self {
        OutboxWorkspace::new(0, false, Arc::new(NoIds))
    }

    /// Queue one message, or say why not.
    pub fn queue(&mut self, subject: Option<String>, body: String, now: Timestamp) -> Result<QueuedMessage, QueueRefusal> {
        if !self.open {
            return Err(QueueRefusal::NoChannel);
        }
        // NUL becomes U+FFFD in the subject and the body (spec §5.2). The subject becomes a mail
        // header, so any other control character, a tab included, and the Unicode line
        // separators break the one-line rule.
        let subject = subject.map(|s| replace_nul(&s));
        if subject.as_deref().is_some_and(|s| s.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')) {
            return Err(QueueRefusal::SubjectNotOneLine);
        }
        let body = replace_nul(&body);
        if self.sealed || self.buffer.len() >= self.limit as usize {
            return Err(QueueRefusal::LimitReached { limit: self.limit });
        }
        if body.is_empty() {
            return Err(QueueRefusal::BodyEmpty);
        }
        if body.len() > BODY_MAX_BYTES {
            return Err(QueueRefusal::BodyTooLong);
        }
        if let Some(s) = &subject
            && s.chars().count() > SUBJECT_MAX_CHARS
        {
            return Err(QueueRefusal::SubjectTooLong);
        }
        let message = QueuedMessage {
            id: OutboxMessageId::from_uuid(self.ids.new_uuid()),
            subject,
            body,
            queued_at: now,
        };
        self.buffer.push(message.clone());
        Ok(message)
    }

    /// The number of queued messages.
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    /// True when nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Take the messages and seal the workspace. A later `queue` refuses with `LimitReached`.
    pub fn take(&mut self) -> Vec<QueuedMessage> {
        self.sealed = true;
        std::mem::take(&mut self.buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timer::fake::SeqIds;

    fn ids() -> Arc<dyn IdSource> {
        Arc::new(SeqIds::default())
    }

    fn t() -> Timestamp {
        "2026-12-07T21:00:00Z".parse().unwrap()
    }

    #[test]
    fn the_sixth_message_is_refused_with_a_text() {
        let mut ws = OutboxWorkspace::new(5, true, ids());
        for i in 0..5 {
            ws.queue(None, format!("m{i}"), t()).unwrap();
        }
        let r = ws.queue(None, "m5".into(), t()).unwrap_err();
        assert_eq!(r, QueueRefusal::LimitReached { limit: 5 });
        assert_eq!(ws.len(), 5);
    }

    #[test]
    fn no_channel_buffers_nothing() {
        let mut ws = OutboxWorkspace::new(5, false, ids());
        assert_eq!(ws.queue(None, "x".into(), t()).unwrap_err().model_text(), NO_CHANNEL_TEXT);
        assert!(ws.take().is_empty());
        assert_eq!(OutboxWorkspace::closed().queue(None, "x".into(), t()).unwrap_err(), QueueRefusal::NoChannel);
    }

    #[test]
    fn body_limit_is_in_bytes() {
        let mut ws = OutboxWorkspace::new(5, true, ids());
        assert!(ws.queue(None, "a".repeat(16_384), t()).is_ok());
        assert_eq!(ws.queue(None, "a".repeat(16_385), t()).unwrap_err(), QueueRefusal::BodyTooLong);
        assert_eq!(ws.queue(None, "é".repeat(8_193), t()).unwrap_err(), QueueRefusal::BodyTooLong);
        assert_eq!(ws.queue(None, String::new(), t()).unwrap_err(), QueueRefusal::BodyEmpty);
    }

    #[test]
    fn subject_rules() {
        let mut ws = OutboxWorkspace::new(5, true, ids());
        assert!(ws.queue(Some("é".repeat(200)), "b".into(), t()).is_ok());
        assert_eq!(ws.queue(Some("a".repeat(201)), "b".into(), t()).unwrap_err(), QueueRefusal::SubjectTooLong);
        assert_eq!(ws.queue(Some("a\nb".into()), "b".into(), t()).unwrap_err(), QueueRefusal::SubjectNotOneLine);
        assert_eq!(ws.queue(Some("a\r".into()), "b".into(), t()).unwrap_err(), QueueRefusal::SubjectNotOneLine);
    }

    #[test]
    fn nul_becomes_replacement_char() {
        let mut ws = OutboxWorkspace::new(5, true, ids());
        let m = ws.queue(Some("s".into()), "b\0".into(), t()).unwrap();
        assert_eq!((m.subject.as_deref(), m.body.as_str()), (Some("s"), "b\u{FFFD}"));
        // PR review: a NUL in the subject is replaced too, not refused.
        let m = ws.queue(Some("s\0".into()), "b".into(), t()).unwrap();
        assert_eq!(m.subject.as_deref(), Some("s\u{FFFD}"));
    }

    #[test]
    fn a_subject_with_a_control_or_line_separator_char_is_refused() {
        for (name, c) in [
            ("U+2028", '\u{2028}'),
            ("U+2029", '\u{2029}'),
            ("U+0085", '\u{0085}'),
            ("VT", '\u{000B}'),
            ("FF", '\u{000C}'),
            ("TAB", '\t'),
        ] {
            let mut ws = OutboxWorkspace::new(5, true, ids());
            let r = ws.queue(Some(format!("a{c}b")), "b".into(), t());
            assert_eq!(r.unwrap_err(), QueueRefusal::SubjectNotOneLine, "{name}");
            assert!(ws.is_empty(), "{name}");
        }
    }

    #[test]
    fn take_seals() {
        let mut ws = OutboxWorkspace::new(5, true, ids());
        ws.queue(None, "a".into(), t()).unwrap();
        assert_eq!(ws.take().len(), 1);
        assert_eq!(ws.queue(None, "b".into(), t()).unwrap_err(), QueueRefusal::LimitReached { limit: 5 });
        let text = ws.queue(None, "b".into(), t()).unwrap_err().model_text();
        assert!(text.contains("5 messages"), "{text}");
    }

    #[test]
    fn model_texts_name_the_cause() {
        assert!(QueueRefusal::LimitReached { limit: 5 }.model_text().contains('5'));
        for r in [QueueRefusal::BodyTooLong, QueueRefusal::BodyEmpty, QueueRefusal::SubjectTooLong, QueueRefusal::SubjectNotOneLine] {
            assert!(r.model_text().ends_with("The message was not queued."));
        }
    }
}
