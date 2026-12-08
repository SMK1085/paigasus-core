// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `DeliveryStore`: the delivery settings, the channels and the dead
//! deliveries of a principal (SMA-792 spec 5.3 and 5.5).
//!
//! Lock order (Global Constraints): the `delivery_settings` row serializes the writers of one
//! principal. Then the `delivery_channel` row. Then the `outbox_delivery` rows. `delete_channel`
//! takes `FOR UPDATE` on the channel, so it waits for a run commit that holds `FOR KEY SHARE` on it.

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::ids::{OutboxMessageId, PrincipalId};
use paigasus_agent_host_core::outbox::{
    ChannelKind, ChannelRecord, ChannelWrite, DeadDelivery, DeliverySettings, DeliveryStore, DeliveryView, PutChannelOutcome, QuietHours, RedriveOutcome, SealedSecret,
};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_agent_host_core::registry::{PAGE_SIZE_DEFAULT, Page, PageRequest};
use sea_orm::{AccessMode, ConnectionTrait, DatabaseBackend, DatabaseConnection, IsolationLevel, QueryResult, Statement, TransactionTrait, Value};
use uuid::Uuid;

use super::time::{from_micros, parse_time};

const HAS_INBOX_SQL: &str = "SELECT EXISTS (SELECT 1 FROM inbox WHERE org_id = $1 AND principal_id = $2) AS v";

const GET_SETTINGS_SQL: &str = "SELECT time_zone, quiet_start::text AS quiet_start, quiet_end::text AS quiet_end, updated_by, \
     (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS updated_us \
     FROM delivery_settings WHERE org_id = $1 AND principal_id = $2";

macro_rules! channel_columns {
    () => {
        "id, kind, target, enabled, rate_limit_per_hour, updated_by, (EXTRACT(EPOCH FROM updated_at) * 1000000)::bigint AS updated_us"
    };
}

const GET_CHANNELS_SQL: &str = concat!("SELECT ", channel_columns!(), " FROM delivery_channel WHERE org_id = $1 AND principal_id = $2 ORDER BY kind");

/// `$1` = org, `$2` = principal, `$3` = time zone, `$4` = quiet start, `$5` = quiet end, `$6` = by.
const UPSERT_SETTINGS_SQL: &str = "INSERT INTO delivery_settings (org_id, principal_id, time_zone, quiet_start, quiet_end, updated_by) \
     VALUES ($1, $2, $3, $4::time, $5::time, $6) \
     ON CONFLICT (org_id, principal_id) DO UPDATE SET time_zone = EXCLUDED.time_zone, quiet_start = EXCLUDED.quiet_start, \
     quiet_end = EXCLUDED.quiet_end, updated_at = now(), updated_by = EXCLUDED.updated_by";

/// `$1` = org, `$2` = principal, `$3` = by. A conflict changes no value, but it takes the row lock
/// that serializes the writers of this principal.
const ENSURE_SETTINGS_SQL: &str = "INSERT INTO delivery_settings (org_id, principal_id, updated_by) VALUES ($1, $2, $3) \
     ON CONFLICT (org_id, principal_id) DO UPDATE SET time_zone = delivery_settings.time_zone";

/// `$1` = org, `$2` = principal. No `paced_until IS NOT NULL` filter: every channel row of the
/// principal matches, so the update waits for a claim that holds the channel row and read the old
/// settings. It then clears the hint that the claim wrote (spec 5.6: a settings change clears the
/// hint).
const CLEAR_PACED_SQL: &str = "UPDATE delivery_channel SET paced_until = NULL WHERE org_id = $1 AND principal_id = $2";

/// `$1` = id, `$2` = org, `$3` = principal, `$4` = kind, `$5` = target, `$6` = enabled, `$7` = rate,
/// `$8` = secret, `$9` = key id, `$10` = by. An update never changes the secret.
const PUT_CHANNEL_SQL: &str = concat!(
    "INSERT INTO delivery_channel (id, org_id, principal_id, kind, target, enabled, rate_limit_per_hour, secret_ciphertext, secret_key_id, updated_by) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
     ON CONFLICT ON CONSTRAINT delivery_channel_one_per_kind DO UPDATE SET target = EXCLUDED.target, enabled = EXCLUDED.enabled, \
     rate_limit_per_hour = EXCLUDED.rate_limit_per_hour, updated_at = now(), updated_by = EXCLUDED.updated_by \
     RETURNING ",
    channel_columns!(),
    ", (xmax = 0) AS created"
);

/// An update that keeps the stored target. `$1` = org, `$2` = principal, `$3` = kind,
/// `$4` = enabled, `$5` = rate, `$6` = by.
const UPDATE_CHANNEL_SQL: &str = concat!(
    "UPDATE delivery_channel SET enabled = $4, rate_limit_per_hour = $5, updated_at = now(), updated_by = $6 \
     WHERE org_id = $1 AND principal_id = $2 AND kind = $3 RETURNING ",
    channel_columns!(),
    ", false AS created"
);

/// `$1` = org, `$2` = principal, `$3` = secret, `$4` = key id, `$5` = by, `$6` = the channel ID
/// that the secret is sealed for. A channel that a delete and a create replaced has another ID, so
/// the rotation writes nothing.
const ROTATE_SQL: &str = "UPDATE delivery_channel SET previous_secret_ciphertext = secret_ciphertext, \
     previous_secret_expires_at = now() + interval '24 hours', secret_ciphertext = $3, secret_key_id = $4, \
     updated_at = now(), updated_by = $5 \
     WHERE org_id = $1 AND principal_id = $2 AND kind = 'webhook' AND id = $6 RETURNING id";

const CHANNEL_ID_SQL: &str = "SELECT id FROM delivery_channel WHERE org_id = $1 AND principal_id = $2 AND kind = $3";

const LOCK_CHANNEL_SQL: &str = "SELECT id FROM delivery_channel WHERE org_id = $1 AND principal_id = $2 AND kind = $3 FOR UPDATE";

/// Every waiting delivery of the channel ends as `dead`, and the claim time is cleared. The rows
/// are locked in `seq` order, as a digest release locks them, so the two cannot deadlock.
const KILL_DELIVERIES_SQL: &str = "UPDATE outbox_delivery SET state = 'dead', last_error = 'channel deleted', claim_expires_at = NULL \
     WHERE state IN ('pending', 'sending') AND id IN (SELECT id FROM outbox_delivery \
     WHERE channel_id = $1 AND state IN ('pending', 'sending') ORDER BY seq, id FOR UPDATE)";

const DELETE_CHANNEL_SQL: &str = "DELETE FROM delivery_channel WHERE id = $1";

/// `$1` = org, `$2` = principal, `$3` = after, `$4` = limit. The owner is the owner of the message,
/// so a delivery of a deleted channel (`channel_id` NULL) is found too.
const LIST_DEAD_SQL: &str = "SELECT d.id, d.message_id, d.attempts, d.last_error, c.kind AS channel_kind, m.subject, \
     (EXTRACT(EPOCH FROM m.created_at) * 1000000)::bigint AS created_us \
     FROM outbox_delivery d \
     JOIN outbox_message m ON m.id = d.message_id \
     LEFT JOIN delivery_channel c ON c.id = d.channel_id \
     WHERE m.org_id = $1 AND m.principal_id = $2 AND d.state = 'dead' AND ($3::uuid IS NULL OR d.id > $3) \
     ORDER BY d.id LIMIT $4";

/// `$1` = org, `$2` = principal, `$3` = delivery.
const REDRIVE_PEEK_SQL: &str = "SELECT d.state, d.channel_id FROM outbox_delivery d JOIN outbox_message m ON m.id = d.message_id \
     WHERE d.id = $3 AND m.org_id = $1 AND m.principal_id = $2";

/// The channel lock comes before the delivery update, as in `delete_channel`. A redrive then cannot
/// commit a pending delivery for a channel that a concurrent delete removes.
const REDRIVE_LOCK_CHANNEL_SQL: &str = "SELECT id FROM delivery_channel WHERE id = $1 FOR NO KEY UPDATE";

const REDRIVE_SQL: &str = "UPDATE outbox_delivery SET state = 'pending', attempts = 0, redriven_at = now(), not_before = now(), \
     digest_id = NULL, last_error = NULL, held = false, claim_expires_at = NULL \
     WHERE id = $1 AND state = 'dead' AND channel_id = $2";

fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

fn store(e: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Store(e.to_string())
}

fn kind_of(s: &str) -> Result<ChannelKind, RepositoryError> {
    ChannelKind::parse(s).ok_or_else(|| RepositoryError::Store(format!("unknown channel kind {s:?}")))
}

fn ts(us: i64) -> Result<Timestamp, RepositoryError> {
    from_micros(us).map_err(store)
}

fn row_to_channel(row: &QueryResult) -> Result<ChannelRecord, RepositoryError> {
    let rate: i32 = row.try_get("", "rate_limit_per_hour").map_err(store)?;
    Ok(ChannelRecord {
        id: row.try_get("", "id").map_err(store)?,
        kind: kind_of(&row.try_get::<String>("", "kind").map_err(store)?)?,
        target: row.try_get("", "target").map_err(store)?,
        enabled: row.try_get("", "enabled").map_err(store)?,
        rate_limit_per_hour: u32::try_from(rate).map_err(store)?,
        updated_at: ts(row.try_get("", "updated_us").map_err(store)?)?,
        updated_by: row.try_get("", "updated_by").map_err(store)?,
    })
}

/// The Postgres delivery store.
#[derive(Clone)]
pub struct PgDeliveryStore {
    db: DatabaseConnection,
}

impl PgDeliveryStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

#[async_trait]
impl DeliveryStore for PgDeliveryStore {
    async fn has_inbox(&self, org: Uuid, principal: &PrincipalId) -> Result<bool, RepositoryError> {
        let row = self.db.query_one_raw(stmt(HAS_INBOX_SQL, vec![org.into(), principal.uuid().into()])).await.map_err(store)?;
        row.ok_or(RepositoryError::NotFound)?.try_get("", "v").map_err(store)
    }

    async fn get(&self, org: Uuid, principal: &PrincipalId) -> Result<DeliveryView, RepositoryError> {
        let values = || vec![org.into(), principal.uuid().into()];
        // One snapshot for both reads: a channel create commits its default settings with it, so
        // the view must not show the channel without the settings.
        let tx = self.db.begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly)).await.map_err(store)?;
        let settings = match tx.query_one_raw(stmt(GET_SETTINGS_SQL, values())).await.map_err(store)? {
            None => None,
            Some(row) => {
                let start: Option<String> = row.try_get("", "quiet_start").map_err(store)?;
                let end: Option<String> = row.try_get("", "quiet_end").map_err(store)?;
                let quiet = match (start, end) {
                    (Some(s), Some(e)) => Some(QuietHours {
                        start: parse_time(&s).map_err(store)?,
                        end: parse_time(&e).map_err(store)?,
                    }),
                    _ => None,
                };
                let s = DeliverySettings {
                    time_zone: row.try_get("", "time_zone").map_err(store)?,
                    quiet,
                };
                Some((s, ts(row.try_get("", "updated_us").map_err(store)?)?, row.try_get("", "updated_by").map_err(store)?))
            }
        };
        let rows = tx.query_all_raw(stmt(GET_CHANNELS_SQL, values())).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        let channels = rows.iter().map(row_to_channel).collect::<Result<Vec<_>, _>>()?;
        Ok(DeliveryView { settings, channels })
    }

    async fn put_settings(&self, org: Uuid, principal: &PrincipalId, s: &DeliverySettings, by: &str) -> Result<(), RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let values = vec![
            org.into(),
            principal.uuid().into(),
            s.time_zone.clone().into(),
            s.quiet.map(|q| q.start.to_string()).into(),
            s.quiet.map(|q| q.end.to_string()).into(),
            by.into(),
        ];
        tx.execute_raw(stmt(UPSERT_SETTINGS_SQL, values)).await.map_err(store)?;
        tx.execute_raw(stmt(CLEAR_PACED_SQL, vec![org.into(), principal.uuid().into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)
    }

    async fn put_channel(&self, org: Uuid, principal: &PrincipalId, w: &ChannelWrite, by: &str) -> Result<PutChannelOutcome, RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        tx.execute_raw(stmt(ENSURE_SETTINGS_SQL, vec![org.into(), principal.uuid().into(), by.into()])).await.map_err(store)?;
        let rate = i32::try_from(w.rate_limit_per_hour).map_err(store)?;
        let Some(target) = &w.target else {
            // No target: an update only, which keeps the stored target.
            let values = vec![org.into(), principal.uuid().into(), w.kind.as_str().into(), w.enabled.into(), rate.into(), by.into()];
            let row = tx.query_one_raw(stmt(UPDATE_CHANNEL_SQL, values)).await.map_err(store)?.ok_or(RepositoryError::NotFound)?;
            let record = row_to_channel(&row)?;
            tx.execute_raw(stmt(CLEAR_PACED_SQL, vec![org.into(), principal.uuid().into()])).await.map_err(store)?;
            tx.commit().await.map_err(store)?;
            return Ok(PutChannelOutcome::Updated(record));
        };
        let values = vec![
            w.new_id.into(),
            org.into(),
            principal.uuid().into(),
            w.kind.as_str().into(),
            target.clone().into(),
            w.enabled.into(),
            rate.into(),
            w.new_secret.as_ref().map(|s| s.ciphertext.clone()).into(),
            w.new_secret.as_ref().map(|s| s.key_id.clone()).into(),
            by.into(),
        ];
        let row = tx
            .query_one_raw(stmt(PUT_CHANNEL_SQL, values))
            .await
            .map_err(store)?
            .ok_or_else(|| RepositoryError::Store("the channel upsert returned no row".to_string()))?;
        let record = row_to_channel(&row)?;
        let created: bool = row.try_get("", "created").map_err(store)?;
        tx.execute_raw(stmt(CLEAR_PACED_SQL, vec![org.into(), principal.uuid().into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(if created { PutChannelOutcome::Created(record) } else { PutChannelOutcome::Updated(record) })
    }

    async fn delete_channel(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<bool, RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let Some(row) = tx
            .query_one_raw(stmt(LOCK_CHANNEL_SQL, vec![org.into(), principal.uuid().into(), kind.as_str().into()]))
            .await
            .map_err(store)?
        else {
            return Ok(false);
        };
        let id: Uuid = row.try_get("", "id").map_err(store)?;
        tx.execute_raw(stmt(KILL_DELIVERIES_SQL, vec![id.into()])).await.map_err(store)?;
        tx.execute_raw(stmt(DELETE_CHANNEL_SQL, vec![id.into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(true)
    }

    async fn rotate_secret(&self, org: Uuid, principal: &PrincipalId, channel: Uuid, sealed: &SealedSecret, by: &str) -> Result<bool, RepositoryError> {
        let values = vec![
            org.into(),
            principal.uuid().into(),
            sealed.ciphertext.clone().into(),
            sealed.key_id.clone().into(),
            by.into(),
            channel.into(),
        ];
        let row = self.db.query_one_raw(stmt(ROTATE_SQL, values)).await.map_err(store)?;
        Ok(row.is_some())
    }

    async fn channel_id(&self, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<Option<Uuid>, RepositoryError> {
        let row = self
            .db
            .query_one_raw(stmt(CHANNEL_ID_SQL, vec![org.into(), principal.uuid().into(), kind.as_str().into()]))
            .await
            .map_err(store)?;
        row.map(|r| r.try_get("", "id").map_err(store)).transpose()
    }

    async fn list_dead(&self, org: Uuid, principal: &PrincipalId, page: PageRequest) -> Result<Page<DeadDelivery>, RepositoryError> {
        let size = if page.size == 0 { PAGE_SIZE_DEFAULT } else { page.size };
        let values = vec![org.into(), principal.uuid().into(), page.after.into(), (i64::from(size) + 1).into()];
        let rows = self.db.query_all_raw(stmt(LIST_DEAD_SQL, values)).await.map_err(store)?;
        let mut items = rows
            .iter()
            .map(|row| {
                let kind: Option<String> = row.try_get("", "channel_kind").map_err(store)?;
                Ok(DeadDelivery {
                    id: row.try_get("", "id").map_err(store)?,
                    message: OutboxMessageId::from_uuid(row.try_get("", "message_id").map_err(store)?),
                    channel_kind: kind.as_deref().map(kind_of).transpose()?,
                    subject: row.try_get("", "subject").map_err(store)?,
                    last_error: row.try_get("", "last_error").map_err(store)?,
                    created_at: ts(row.try_get("", "created_us").map_err(store)?)?,
                    attempts: row.try_get("", "attempts").map_err(store)?,
                })
            })
            .collect::<Result<Vec<_>, RepositoryError>>()?;
        let size = size as usize;
        let next_after = if items.len() > size {
            items.truncate(size);
            items.last().map(|d| d.id)
        } else {
            None
        };
        Ok(Page { items, next_after })
    }

    async fn redrive(&self, org: Uuid, principal: &PrincipalId, delivery: Uuid) -> Result<RedriveOutcome, RepositoryError> {
        let tx = self.db.begin().await.map_err(store)?;
        let Some(row) = tx
            .query_one_raw(stmt(REDRIVE_PEEK_SQL, vec![org.into(), principal.uuid().into(), delivery.into()]))
            .await
            .map_err(store)?
        else {
            return Ok(RedriveOutcome::NotFound);
        };
        let state: String = row.try_get("", "state").map_err(store)?;
        if state != "dead" {
            return Ok(RedriveOutcome::NotDead);
        }
        let Some(channel) = row.try_get::<Option<Uuid>>("", "channel_id").map_err(store)? else {
            return Ok(RedriveOutcome::ChannelDeleted);
        };
        if tx.query_one_raw(stmt(REDRIVE_LOCK_CHANNEL_SQL, vec![channel.into()])).await.map_err(store)?.is_none() {
            return Ok(RedriveOutcome::ChannelDeleted);
        }
        let changed = tx.execute_raw(stmt(REDRIVE_SQL, vec![delivery.into(), channel.into()])).await.map_err(store)?.rows_affected();
        if changed == 1 {
            tx.commit().await.map_err(store)?;
            return Ok(RedriveOutcome::Redriven);
        }
        // The row changed while the redrive waited for the channel lock. A new statement reads
        // the committed state: retention deleted it, or another request redrove it.
        let now = tx
            .query_one_raw(stmt(REDRIVE_PEEK_SQL, vec![org.into(), principal.uuid().into(), delivery.into()]))
            .await
            .map_err(store)?;
        tx.rollback().await.map_err(store)?;
        Ok(if now.is_none() { RedriveOutcome::NotFound } else { RedriveOutcome::NotDead })
    }
}
