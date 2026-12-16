// SPDX-License-Identifier: Apache-2.0

//! Step 5a of the full commit: the outbox messages of the run and their deliveries (SMA-792).
//! Step 5b writes the approval requests of a deferred run through the same function.
//!
//! The messages are written in the transaction of the run commit, so a message exists if and only
//! if the run commits. A delivery is one row for each enabled channel of the principal. The caller
//! counts the metrics after COMMIT, from the counts that `write_outbox` returns.

use paigasus_agent_host_core::ids::OutboxMessageId;
use paigasus_agent_host_core::outbox::{OutboxKind, OutboxPayload, QueuedMessage};
use paigasus_agent_host_core::run::CommitError;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

use super::{db_err, stmt};

/// `$1` = inbox. The org and the principal of the inbox row own the messages.
const OWNER_SQL: &str = "SELECT org_id, principal_id FROM inbox WHERE id = $1";

/// `$1` = id, `$2` = org, `$3` = inbox, `$4` = thread, `$5` = run, `$6` = principal, `$7` = kind,
/// `$8` = subject, `$9` = body, `$10` = payload, `$11` = pacing exempt.
const MESSAGE_SQL: &str = "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, subject, body, payload, pacing_exempt) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11) RETURNING seq";

/// `$1` = message, `$2` = inbox, `$3` = exempt, `$4` = seq, `$5` = org, `$6` = principal. One row
/// for each enabled channel of the principal. The select takes `FOR KEY SHARE` on the channel rows. It then waits
/// for a concurrent `delete_channel` (`FOR UPDATE`) and skips the deleted row, so the insert cannot
/// fail on the foreign key. Without the clause that error maps to a `Store` error and the commit retries.
const DELIVERY_SQL: &str = "INSERT INTO outbox_delivery (message_id, channel_id, inbox_id, exempt, seq) \
     SELECT $1, id, $2, $3, $4 FROM delivery_channel WHERE org_id = $5 AND principal_id = $6 AND enabled ORDER BY id FOR KEY SHARE";

/// What `write_outbox` wrote. The caller counts it after COMMIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct OutboxCounts {
    /// The messages that were written.
    pub messages: u64,
    /// The messages that got no delivery, because the principal has no enabled channel.
    pub undeliverable: u64,
}

/// One outbox message to write: its kind, its texts and its payload.
///
/// The body and the payload of an approval request hold the token, so `Debug` does not show them.
pub(super) struct OutboxWrite<'a> {
    pub id: OutboxMessageId,
    pub kind: OutboxKind,
    pub subject: Option<&'a str>,
    pub body: &'a str,
    pub payload: serde_json::Value,
    pub pacing_exempt: bool,
}

impl std::fmt::Debug for OutboxWrite<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutboxWrite")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .field("payload", &"<redacted>")
            .field("pacing_exempt", &self.pacing_exempt)
            .finish()
    }
}

impl<'a> OutboxWrite<'a> {
    /// The write of a message that the model queued with `send_message`.
    pub(super) fn message(m: &'a QueuedMessage) -> Result<Self, CommitError> {
        let payload = serde_json::to_value(OutboxPayload::Message {
            subject: m.subject.clone(),
            body: m.body.clone(),
        })
        .map_err(|e| CommitError::Store(e.to_string()))?;
        Ok(Self {
            id: m.id,
            kind: OutboxKind::Message,
            subject: m.subject.as_deref(),
            body: &m.body,
            payload,
            pacing_exempt: OutboxKind::Message.pacing_exempt(),
        })
    }
}

/// Write the messages of a run, and one delivery of each message for each enabled channel of the
/// principal. A message with no enabled channel stays as a row with no delivery.
pub(super) async fn write_outbox(txn: &DatabaseTransaction, inbox: Uuid, thread: Uuid, run: Uuid, messages: &[OutboxWrite<'_>]) -> Result<OutboxCounts, CommitError> {
    let mut counts = OutboxCounts::default();
    if messages.is_empty() {
        return Ok(counts);
    }
    let owner = txn
        .query_one_raw(stmt(OWNER_SQL, [inbox.into()]))
        .await
        .map_err(db_err)?
        .ok_or_else(|| CommitError::Store("the inbox row of the run is missing".to_string()))?;
    let org: Uuid = owner.try_get("", "org_id").map_err(db_err)?;
    let principal: Uuid = owner.try_get("", "principal_id").map_err(db_err)?;
    for m in messages {
        let values = [
            m.id.uuid().into(),
            org.into(),
            inbox.into(),
            thread.into(),
            run.into(),
            principal.into(),
            m.kind.as_str().into(),
            m.subject.map(str::to_owned).into(),
            m.body.to_owned().into(),
            m.payload.clone().into(),
            m.pacing_exempt.into(),
        ];
        let row = txn
            .query_one_raw(stmt(MESSAGE_SQL, values))
            .await
            .map_err(db_err)?
            .ok_or_else(|| CommitError::Store("the outbox insert returned no row".to_string()))?;
        let seq: i64 = row.try_get("", "seq").map_err(db_err)?;
        let delivery = [m.id.uuid().into(), inbox.into(), m.pacing_exempt.into(), seq.into(), org.into(), principal.into()];
        let inserted = txn.execute_raw(stmt(DELIVERY_SQL, delivery)).await.map_err(db_err)?.rows_affected();
        counts.messages += 1;
        if inserted == 0 {
            counts.undeliverable += 1;
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::ids::OutboxMessageId;
    use paigasus_agent_host_core::outbox::OutboxKind;
    use uuid::Uuid;

    use super::OutboxWrite;

    #[test]
    fn the_debug_output_of_a_write_holds_no_token_and_no_url() {
        let url = "https://x.test/approvals/v1.TOKENBODY.TOKENMAC";
        let body = format!("open this link:\n{url}\n");
        let write = OutboxWrite {
            id: OutboxMessageId::from_uuid(Uuid::from_u128(1)),
            kind: OutboxKind::ApprovalRequest,
            subject: Some("Approval needed: a wants to run t"),
            body: &body,
            payload: serde_json::json!({"kind": "approval_request", "token": "v1.TOKENBODY.TOKENMAC", "approval_url": url}),
            pacing_exempt: true,
        };
        let text = format!("{write:?}");
        assert!(!text.contains("TOKEN"), "{text}");
        assert!(!text.contains("x.test"), "{text}");
        assert!(text.contains("Approval needed: a wants to run t") && text.contains("ApprovalRequest"), "{text}");
    }
}
