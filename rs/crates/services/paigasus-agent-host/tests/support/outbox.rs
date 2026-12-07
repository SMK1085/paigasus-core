// SPDX-License-Identifier: Apache-2.0

//! Helpers for the tests of the outbox.

use sea_orm::{ConnectionTrait, DatabaseConnection};
use uuid::Uuid;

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
