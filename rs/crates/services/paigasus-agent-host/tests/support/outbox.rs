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
