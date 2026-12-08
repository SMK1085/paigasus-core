// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the outbox.

use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

/// Insert one `outbox_message` of the inbox, and return its `seq`. The run and the thread must
/// exist (`support::lease::insert_run`).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[allow(clippy::too_many_arguments, reason = "a row of eight columns")]
pub async fn insert_message(db: &DatabaseConnection, org: Uuid, inbox: Uuid, principal: Uuid, run: Uuid, thread: Uuid, id: Uuid, subject: &str) -> i64 {
    db.execute_unprepared(&format!(
        "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, subject, body, payload, pacing_exempt) \
         VALUES ('{id}', '{org}', '{inbox}', '{thread}', '{run}', '{principal}', 'message', '{subject}', 'body', \
         '{{\"kind\":\"message\",\"subject\":\"{subject}\",\"body\":\"body\"}}'::jsonb, false)"
    ))
    .await
    .expect("insert outbox_message");
    super::scalar_i64(db, &format!("SELECT seq AS n FROM outbox_message WHERE id = '{id}'")).await
}

/// Insert one `outbox_delivery` in `state`. A `sending` delivery gets a claim time, as the schema
/// requires. `channel` is `None` for a delivery of a deleted channel.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn insert_delivery(db: &DatabaseConnection, message: Uuid, channel: Option<Uuid>, inbox: Uuid, seq: i64, state: &str, attempts: i32) -> Uuid {
    let id = Uuid::new_v4();
    let channel = channel.map_or_else(|| "NULL".to_string(), |c| format!("'{c}'"));
    let claim = if state == "sending" { "now() + interval '1 hour'" } else { "NULL" };
    db.execute_unprepared(&format!(
        "INSERT INTO outbox_delivery (id, message_id, channel_id, inbox_id, exempt, seq, state, attempts, claim_expires_at, last_error) \
         VALUES ('{id}', '{message}', {channel}, '{inbox}', false, {seq}, '{state}', {attempts}, {claim}, CASE WHEN '{state}' = 'dead' THEN 'boom' END)"
    ))
    .await
    .expect("insert outbox_delivery");
    id
}

/// Insert one delivery channel of `kind` (`webhook` or `email`) for the principal, and the
/// `delivery_settings` row that it needs. A webhook channel gets a dummy secret, as the schema
/// requires one.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn insert_channel(db: &DatabaseConnection, org: Uuid, principal: Uuid, kind: &str, enabled: bool) -> Uuid {
    let id = Uuid::new_v4();
    db.execute_unprepared(&format!(
        "INSERT INTO delivery_settings (org_id, principal_id, updated_by) VALUES ('{org}', '{principal}', 'test') ON CONFLICT DO NOTHING"
    ))
    .await
    .expect("insert delivery_settings");
    let (target, secret) = match kind {
        "webhook" => ("https://example.com/hook", "'\\x00'::bytea"),
        _ => ("a@example.com", "NULL"),
    };
    db.execute_unprepared(&format!(
        "INSERT INTO delivery_channel (id, org_id, principal_id, kind, target, enabled, secret_ciphertext, updated_by) \
         VALUES ('{id}', '{org}', '{principal}', '{kind}', '{target}', {enabled}, {secret}, 'test')"
    ))
    .await
    .expect("insert delivery_channel");
    id
}

/// Queue one message of the inbox as a run commit does: the message row, then one `pending`
/// delivery for each enabled channel of the inbox's principal. An `exempt` message is an
/// `approval_request` (a `message` cannot be exempt). Returns the message id.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn queue_message(db: &DatabaseConnection, inbox: Uuid, run: Uuid, exempt: bool) -> Uuid {
    let id = Uuid::new_v4();
    let kind = if exempt { "approval_request" } else { "message" };
    db.execute_unprepared(&format!(
        "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, subject, body, payload, pacing_exempt) \
         SELECT '{id}', i.org_id, i.id, r.thread_id, r.id, i.principal_id, '{kind}', 'subj', 'body', '{{\"kind\":\"{kind}\"}}'::jsonb, {exempt} \
         FROM inbox i JOIN run r ON r.inbox_id = i.id WHERE i.id = '{inbox}' AND r.id = '{run}'"
    ))
    .await
    .expect("insert outbox_message");
    db.execute_unprepared(&format!(
        "INSERT INTO outbox_delivery (message_id, channel_id, inbox_id, exempt, seq) \
         SELECT m.id, c.id, m.inbox_id, m.pacing_exempt, m.seq FROM outbox_message m \
         JOIN delivery_channel c ON c.org_id = m.org_id AND c.principal_id = m.principal_id AND c.enabled \
         WHERE m.id = '{id}' ORDER BY c.id"
    ))
    .await
    .expect("insert outbox_delivery");
    id
}

/// One delivery row as the queue tests read it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRow {
    pub state: String,
    pub attempts: i32,
    pub last_error: Option<String>,
    /// `claim_expires_at` is set.
    pub claimed: bool,
}

/// The state, the attempts, the last error and whether a claim time is set, of one delivery.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn delivery_state(db: &DatabaseConnection, id: Uuid) -> DeliveryRow {
    let row = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            format!("SELECT state, attempts, last_error, claim_expires_at IS NOT NULL AS claimed FROM outbox_delivery WHERE id = '{id}'"),
        ))
        .await
        .expect("query")
        .expect("the delivery row");
    DeliveryRow {
        state: row.try_get("", "state").expect("state"),
        attempts: row.try_get("", "attempts").expect("attempts"),
        last_error: row.try_get("", "last_error").expect("last_error"),
        claimed: row.try_get("", "claimed").expect("claimed"),
    }
}

/// Move the `created_at` of a message into the past by `interval` (a Postgres interval text,
/// for example `169 hours`).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn age_message(db: &DatabaseConnection, id: Uuid, interval: &str) {
    db.execute_unprepared(&format!("UPDATE outbox_message SET created_at = now() - interval '{interval}' WHERE id = '{id}'"))
        .await
        .expect("age outbox_message");
}
