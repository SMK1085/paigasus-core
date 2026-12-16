// SPDX-License-Identifier: Apache-2.0

//! `PgRunSession`: the Helikon `Session` of one run (spec §6.6).
//!
//! The session reads the committed events of the thread from `session_event` and keeps the
//! events of this run in a buffer. `append` only buffers and never fails (spec §5): the run commit
//! takes the buffer with `take_buffer` and writes it with `write_session` in its transaction.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use paigasus_agent_host_core::ids::ThreadId;
use paigasus_agent_host_core::run::SessionRow;
use paigasus_helikon::core::{ContentPart, ConversationSnapshot, SequenceId, Session, SessionError, SessionEvent, project};
use sea_orm::DatabaseConnection;
use tokio::sync::OnceCell;

use crate::adapters::persistence::session_store::read_session;

/// The committed events of a thread, as the model reads them.
struct Committed {
    events: Vec<SessionEvent>,
    /// The first event is the synthetic user message of the stored summary.
    summary: bool,
}

/// The user turns of the history that the model reads (SMA-793 spec §5.5, T15-7, T15-8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserTurns {
    /// The text of the first user message: the stored summary when one exists. `None` when the
    /// history has no user message (a fresh thread).
    pub first: Option<String>,
    /// The text of the last user message, as for `first`. A resume with no rendered event adds
    /// no user message, so its re-check screens this text (spec §6.3, C55).
    pub latest: Option<String>,
    /// The number of user messages, without the synthetic summary message.
    pub count: usize,
}

/// The text of a stored user message: its last text part. A run message holds the memory text
/// first (when present) and the events last, so this is the events text. A summary message has
/// one part.
fn user_text(content: &[ContentPart]) -> Option<String> {
    content.iter().rev().find_map(|part| match part {
        ContentPart::Text { text } => Some(text.clone()),
        _ => None,
    })
}

/// The session of one run: the committed events of the thread, then the buffer of this run.
pub struct PgRunSession {
    db: DatabaseConnection,
    thread: ThreadId,
    /// A fresh thread has no committed events, so the read is skipped.
    fresh: bool,
    /// The history up to and with this sequence (the summary call), or all of it.
    until: Option<i64>,
    /// The committed events, read once. `events`, `snapshot`, `history_len` and `user_turns`
    /// share this read.
    committed: OnceCell<Committed>,
    buffer: Mutex<Vec<SessionEvent>>,
}

impl PgRunSession {
    pub fn new(db: DatabaseConnection, thread: ThreadId, fresh_thread: bool) -> Self {
        Self {
            db,
            thread,
            fresh: fresh_thread,
            until: None,
            committed: OnceCell::new(),
            buffer: Mutex::new(Vec::new()),
        }
    }

    /// A session over the history up to and with `covers_through` (the summary call).
    pub fn bounded(db: DatabaseConnection, thread: ThreadId, covers_through: i64) -> Self {
        Self {
            until: Some(covers_through),
            ..Self::new(db, thread, false)
        }
    }

    /// Give the buffered events to the caller and leave the buffer empty.
    pub fn take_buffer(&self) -> Vec<SessionEvent> {
        std::mem::take(&mut *self.lock())
    }

    /// A panic while the lock is held cannot leave the vector half-changed (`extend_from_slice`
    /// and `take` do not panic in the middle), so a poisoned lock is still usable.
    fn lock(&self) -> MutexGuard<'_, Vec<SessionEvent>> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The committed events. The first call reads them; a later call returns the same list.
    /// A failed read is not kept, so the next call tries again.
    async fn committed(&self) -> Result<&[SessionEvent], SessionError> {
        Ok(&self.read().await?.events)
    }

    /// The committed read, with the summary flag.
    async fn read(&self) -> Result<&Committed, SessionError> {
        let committed = self
            .committed
            .get_or_try_init(|| async {
                if self.fresh {
                    return Ok::<_, SessionError>(Committed { events: Vec::new(), summary: false });
                }
                let read = read_session(&self.db, self.thread.uuid(), self.until).await.map_err(SessionError::backend)?;
                // The summary is one user message, first. A `compacted` row never goes to `project`:
                // it would make a system item.
                let mut events = Vec::with_capacity(read.rows.len() + 1);
                let mut summary = false;
                if let (Some(text), Some((_, _, _, payload))) = (&read.summary, &read.summary_row) {
                    summary = true;
                    let ts = payload.get("ts").cloned().unwrap_or(serde_json::Value::Null);
                    let event = serde_json::json!({"type": "user_message", "content": [{"type": "text", "text": text}], "ts": ts});
                    events.push(serde_json::from_value::<SessionEvent>(event).map_err(SessionError::backend)?);
                }
                for (_, _, _, payload) in read.rows {
                    events.push(serde_json::from_value::<SessionEvent>(payload).map_err(SessionError::backend)?);
                }
                Ok(Committed { events, summary })
            })
            .await?;
        Ok(committed)
    }

    /// The user turns of the committed history. It reuses the read of `history_len`.
    pub async fn user_turns(&self) -> Result<UserTurns, SessionError> {
        let committed = self.read().await?;
        let users: Vec<&Vec<ContentPart>> = committed
            .events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::UserMessage { content, .. } => Some(content),
                _ => None,
            })
            .collect();
        Ok(UserTurns {
            first: users.first().and_then(|content| user_text(content)),
            latest: users.last().and_then(|content| user_text(content)),
            count: users.len().saturating_sub(usize::from(committed.summary)),
        })
    }

    /// The number of items that `project` makes from the committed events. It reads the
    /// committed events once; `events` and `snapshot` reuse that read.
    ///
    /// Call it BEFORE the run starts (before `build_agent`). The value is the length of the
    /// stored history only: the run appends to the buffer, and the buffer is not counted. The
    /// cache hint of the run uses it to mark the end of the stored history.
    pub async fn history_len(&self) -> Result<usize, SessionError> {
        Ok(project(self.committed().await?).messages.len())
    }
}

#[async_trait]
impl Session for PgRunSession {
    async fn append(&self, events: &[SessionEvent]) -> Result<(), SessionError> {
        self.lock().extend_from_slice(events);
        Ok(())
    }

    /// The committed events, then the buffer. Positions start at 0 over the combined list, and
    /// `since` is exclusive.
    async fn events(&self, since: Option<SequenceId>) -> Result<Vec<SessionEvent>, SessionError> {
        let mut all = self.committed().await?.to_vec();
        all.extend(self.lock().iter().cloned());
        let skip = match since {
            None => 0,
            Some(SequenceId(n)) => usize::try_from(n).map_or(usize::MAX, |n| n.saturating_add(1)),
        };
        Ok(all.into_iter().skip(skip).collect())
    }

    async fn snapshot(&self) -> Result<ConversationSnapshot, SessionError> {
        Ok(project(&self.events(None).await?))
    }
}

/// The stored form of an event: `kind` is the serde tag, `payload` is the whole event.
pub fn to_session_row(event: &SessionEvent) -> Result<SessionRow, serde_json::Error> {
    Ok(SessionRow {
        kind: event.kind().to_owned(),
        payload: serde_json::to_value(event)?,
    })
}

/// The `compacted` row of a rendered summary (SMA-884): a Helikon `SessionEvent::Compacted` in its
/// stored form. The composition root gives this function to the worker as
/// `WorkerPorts::compacted_row`, so the application layer names no adapter.
#[must_use]
pub fn compacted_row(summary: String, original_count: u64) -> SessionRow {
    // A `Compacted` event holds a string, an integer and a timestamp, so it always serializes.
    to_session_row(&SessionEvent::compacted(summary, original_count)).expect("a compacted event always serializes")
}

#[cfg(test)]
mod tests {
    use paigasus_helikon::core::SessionEvent;

    use super::{compacted_row, to_session_row};

    #[test]
    fn a_compacted_row_holds_the_summary_and_the_count() {
        let row = compacted_row("<summary-N>text</summary-N>".to_owned(), 7);
        assert_eq!(row.kind, "compacted");
        assert_eq!(row.payload["type"], "compacted");
        assert_eq!(row.payload["summary"], "<summary-N>text</summary-N>");
        assert_eq!(row.payload["original_count"], 7);
        let event: SessionEvent = serde_json::from_value(row.payload).expect("the row reads back as an event");
        assert!(matches!(event, SessionEvent::Compacted { original_count: 7, .. }), "{event:?}");
    }

    /// A row that Helikon core 0.6.0 wrote (SMA-851 Task 1 Step 1). The new core must read it
    /// unchanged.
    const CORE_0_6_ROW: &str = r#"{"type":"user_message","content":[{"type":"text","text":"hi"}],"ts":"2025-11-24T16:00:00.123456789Z"}"#;

    #[test]
    fn a_core_0_6_row_with_a_fractional_ts_reads_with_the_new_core() {
        let event: SessionEvent = serde_json::from_str(CORE_0_6_ROW).expect("the new core reads the 0.6 row");
        let SessionEvent::UserMessage { ts, .. } = &event else { panic!("{event:?}") };
        assert_eq!(ts.as_nanosecond(), 1_764_000_000_123_456_789);
        let back = to_session_row(&event).expect("row").payload;
        assert_eq!(back, serde_json::from_str::<serde_json::Value>(CORE_0_6_ROW).expect("json"), "the new core writes the same ts text");
    }
}
