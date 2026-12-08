// SPDX-License-Identifier: Apache-2.0

//! The delivery settings store against a real Postgres: settings, channels, the secret grace,
//! channel delete, dead deliveries and redrive (SMA-792 spec 5.3 and 5.5).

mod support;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_agent_host::adapters::persistence::delivery_store::PgDeliveryStore;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::fault::{FaultPoint, FaultStage};
use paigasus_agent_host_core::ids::{InboxId, OutboxMessageId, PrincipalId};
use paigasus_agent_host_core::outbox::{ChannelKind, ChannelWrite, DeliverySettings, DeliveryStore, PutChannelOutcome, QueuedMessage, QuietHours, RedriveOutcome, SealedSecret};
use paigasus_agent_host_core::ports::{LeaseRepository, RepositoryError};
use paigasus_agent_host_core::registry::PageRequest;
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use support::commit::{committer_with_faults, completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{insert_pending_event, insert_run};
use support::outbox::{insert_channel, insert_delivery, insert_message};
use support::{connect, scalar_bool, scalar_i64};
use tokio::sync::Notify;
use uuid::Uuid;

const ORG: u128 = 1;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const PRINCIPAL: u128 = 4;
const RUN: u128 = 5;
const THREAD: u128 = 6;
const OTHER_INBOX: u128 = 12;
const OTHER_AGENT: u128 = 13;
const OTHER_PRINCIPAL: u128 = 14;
const OTHER_RUN: u128 = 15;
const OTHER_THREAD: u128 = 16;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn me() -> PrincipalId {
    PrincipalId::from_uuid(u(PRINCIPAL))
}

fn other() -> PrincipalId {
    PrincipalId::from_uuid(u(OTHER_PRINCIPAL))
}

struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    url: String,
    db: DatabaseConnection,
    store: PgDeliveryStore,
}

/// A migrated database with two inboxes (two principals of org 1), each with a run and a thread.
async fn setup() -> Option<Setup> {
    let (node, url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_run(&db, u(INBOX), u(RUN), u(THREAD), 1).await;
    insert_inbox(&db, u(ORG), u(OTHER_INBOX), u(OTHER_AGENT), u(OTHER_PRINCIPAL)).await;
    insert_run(&db, u(OTHER_INBOX), u(OTHER_RUN), u(OTHER_THREAD), 1).await;
    let store = PgDeliveryStore::new(db.clone());
    Some(Setup { _node: node, url, db, store })
}

async fn n(db: &DatabaseConnection, sql: &str) -> i64 {
    scalar_i64(db, sql).await
}

/// One message of the first principal and the sequence of it.
async fn message(s: &Setup, id: u128) -> i64 {
    insert_message(&s.db, u(ORG), u(INBOX), u(PRINCIPAL), u(RUN), u(THREAD), u(id), "subj").await
}

fn email_write(id: u128) -> ChannelWrite {
    ChannelWrite {
        new_id: u(id),
        kind: ChannelKind::Email,
        target: Some("a@example.com".to_string()),
        enabled: true,
        rate_limit_per_hour: 10,
        new_secret: None,
    }
}

fn webhook_write(id: u128, secret: &[u8]) -> ChannelWrite {
    ChannelWrite {
        new_id: u(id),
        kind: ChannelKind::Webhook,
        target: Some("https://example.com/hook".to_string()),
        enabled: true,
        rate_limit_per_hour: 10,
        new_secret: Some(SealedSecret {
            ciphertext: secret.to_vec(),
            key_id: "k1".to_string(),
        }),
    }
}

#[tokio::test]
async fn put_get_round_trip_and_updated_by() {
    let Some(s) = setup().await else { return };
    assert!(s.store.get(u(ORG), &me()).await.expect("get").settings.is_none());
    let settings = DeliverySettings {
        time_zone: "Europe/Berlin".to_string(),
        quiet: Some(QuietHours {
            start: jiff::civil::time(22, 0, 0, 0),
            end: jiff::civil::time(7, 0, 0, 0),
        }),
    };
    s.store.put_settings(u(ORG), &me(), &settings, "prn:caller").await.expect("put");
    let view = s.store.get(u(ORG), &me()).await.expect("get");
    let (got, _at, by) = view.settings.expect("settings");
    assert_eq!(got, settings);
    assert_eq!(by, "prn:caller");
    // Quiet hours can be cleared again.
    let plain = DeliverySettings {
        time_zone: "UTC".to_string(),
        quiet: None,
    };
    s.store.put_settings(u(ORG), &me(), &plain, "prn:caller").await.expect("put");
    assert_eq!(s.store.get(u(ORG), &me()).await.expect("get").settings.expect("settings").0, plain);
}

#[tokio::test]
async fn put_channel_creates_then_updates_and_keeps_the_secret() {
    let Some(s) = setup().await else { return };
    let first = s.store.put_channel(u(ORG), &me(), &webhook_write(100, b"s1"), "prn:a").await.expect("put");
    let PutChannelOutcome::Created(rec) = first else { panic!("{first:?}") };
    assert_eq!(rec.id, u(100));
    assert_eq!(rec.updated_by, "prn:a");
    let mut again = webhook_write(101, b"s2");
    again.target = Some("https://example.com/other".to_string());
    again.enabled = false;
    let second = s.store.put_channel(u(ORG), &me(), &again, "prn:b").await.expect("put");
    let PutChannelOutcome::Updated(rec) = second else { panic!("{second:?}") };
    assert_eq!(rec.id, u(100), "an update keeps the first id");
    assert_eq!(rec.target, "https://example.com/other");
    assert!(!rec.enabled);
    assert_eq!(rec.updated_by, "prn:b");
    assert!(scalar_bool(&s.db, "SELECT secret_ciphertext = '\\x7331'::bytea AS v FROM delivery_channel").await);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM delivery_settings").await, 1);
    // A put of a channel does not change the settings that exist.
    let settings = DeliverySettings {
        time_zone: "Europe/Berlin".to_string(),
        quiet: None,
    };
    s.store.put_settings(u(ORG), &me(), &settings, "prn:a").await.expect("put");
    s.store.put_channel(u(ORG), &me(), &email_write(102), "prn:a").await.expect("put");
    assert_eq!(s.store.get(u(ORG), &me()).await.expect("get").settings.expect("settings").0, settings);
    assert_eq!(s.store.get(u(ORG), &me()).await.expect("get").channels.len(), 2);
}

#[tokio::test]
async fn a_settings_change_clears_paced_until() {
    let Some(s) = setup().await else { return };
    s.store.put_channel(u(ORG), &me(), &email_write(100), "prn:a").await.expect("put");
    let set = "UPDATE delivery_channel SET paced_until = now() + interval '1 hour'";
    s.db.execute_unprepared(set).await.expect("set");
    let plain = DeliverySettings {
        time_zone: "UTC".to_string(),
        quiet: None,
    };
    s.store.put_settings(u(ORG), &me(), &plain, "prn:a").await.expect("put");
    assert!(scalar_bool(&s.db, "SELECT paced_until IS NULL AS v FROM delivery_channel").await);
    // A put of a channel clears it as well, on the channels of the same principal.
    s.db.execute_unprepared(set).await.expect("set");
    let mut hook = webhook_write(101, b"s1");
    hook.enabled = false;
    s.store.put_channel(u(ORG), &me(), &hook, "prn:a").await.expect("put");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM delivery_channel WHERE paced_until IS NOT NULL").await, 0);
}

/// Task 20 review: a claim that read the old settings holds the channel row and writes a hint.
/// The settings change waits for that row lock, so it clears the hint after the claim commits.
#[tokio::test]
async fn a_settings_change_clears_a_hint_that_a_concurrent_claim_writes() {
    let Some(s) = setup().await else { return };
    s.store.put_channel(u(ORG), &me(), &email_write(100), "prn:a").await.expect("put");
    // The claim: the channel row lock, then the hint of the old quiet hours, not yet committed.
    let holder = connect(&s.url).await;
    let tx = holder.begin().await.expect("begin");
    tx.execute_unprepared("SELECT id FROM delivery_channel FOR NO KEY UPDATE").await.expect("lock");
    tx.execute_unprepared("UPDATE delivery_channel SET paced_until = now() + interval '1 hour'").await.expect("hint");
    let holder_pid = {
        let row = tx
            .query_one_raw(sea_orm::Statement::from_string(sea_orm::DatabaseBackend::Postgres, "SELECT pg_backend_pid()::bigint AS n".to_string()))
            .await
            .expect("pid")
            .expect("row");
        row.try_get::<i64>("", "n").expect("n")
    };
    let store = PgDeliveryStore::new(connect(&s.url).await);
    let put = tokio::spawn(async move {
        let plain = DeliverySettings {
            time_zone: "UTC".to_string(),
            quiet: None,
        };
        store.put_settings(u(ORG), &me(), &plain, "prn:a").await
    });
    // Wait until the settings change waits for the claim, or ends without a wait.
    let blocked = format!("SELECT count(*) AS n FROM pg_stat_activity WHERE {holder_pid} = ANY(pg_blocking_pids(pid))");
    let started = tokio::time::Instant::now();
    while n(&s.db, &blocked).await == 0 && !put.is_finished() {
        assert!(started.elapsed() < Duration::from_secs(10), "the settings change neither waited nor ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tx.commit().await.expect("commit the claim");
    put.await.expect("join").expect("put settings");
    assert!(
        scalar_bool(&s.db, "SELECT paced_until IS NULL AS v FROM delivery_channel").await,
        "the hint of the old settings survived the settings change"
    );
}

#[tokio::test]
async fn rotate_keeps_the_previous_secret_for_24_hours() {
    let Some(s) = setup().await else { return };
    s.store.put_channel(u(ORG), &me(), &webhook_write(100, b"s1"), "prn:a").await.expect("put");
    let sealed = SealedSecret {
        ciphertext: b"s2".to_vec(),
        key_id: "k2".to_string(),
    };
    assert!(s.store.rotate_secret(u(ORG), &me(), u(100), &sealed, "prn:b").await.expect("rotate"));
    assert!(
        scalar_bool(
            &s.db,
            "SELECT previous_secret_ciphertext = '\\x7331'::bytea AND secret_ciphertext = '\\x7332'::bytea AND secret_key_id = 'k2' AS v FROM delivery_channel"
        )
        .await
    );
    assert!(
        scalar_bool(
            &s.db,
            "SELECT previous_secret_expires_at - now() BETWEEN interval '23 hours 59 minutes' AND interval '24 hours' AS v FROM delivery_channel"
        )
        .await
    );
    // No webhook channel: nothing to rotate.
    assert!(!s.store.rotate_secret(u(ORG), &other(), u(100), &sealed, "prn:b").await.expect("rotate"));
}

#[tokio::test]
async fn rotate_writes_nothing_when_the_channel_id_changed() {
    let Some(s) = setup().await else { return };
    s.store.put_channel(u(ORG), &me(), &webhook_write(100, b"s1"), "prn:a").await.expect("put");
    let sealed = SealedSecret {
        ciphertext: b"s2".to_vec(),
        key_id: "k2".to_string(),
    };
    // The secret is sealed for channel 99, which a delete and a create replaced with 100.
    assert!(!s.store.rotate_secret(u(ORG), &me(), u(99), &sealed, "prn:b").await.expect("rotate"));
    assert!(
        scalar_bool(
            &s.db,
            "SELECT secret_ciphertext = '\\x7331'::bytea AND previous_secret_ciphertext IS NULL AND updated_by = 'prn:a' AS v FROM delivery_channel"
        )
        .await
    );
}

#[tokio::test]
async fn put_channel_with_no_target_keeps_the_stored_target() {
    let Some(s) = setup().await else { return };
    // No channel yet: an update with no target writes nothing.
    let mut keep = webhook_write(101, b"s2");
    keep.target = None;
    keep.new_secret = None;
    let err = s.store.put_channel(u(ORG), &me(), &keep, "prn:b").await.expect_err("no channel to update");
    assert!(matches!(err, RepositoryError::NotFound), "{err:?}");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM delivery_channel").await, 0);

    s.store.put_channel(u(ORG), &me(), &webhook_write(100, b"s1"), "prn:a").await.expect("put");
    keep.enabled = false;
    keep.rate_limit_per_hour = 7;
    let out = s.store.put_channel(u(ORG), &me(), &keep, "prn:b").await.expect("put");
    let PutChannelOutcome::Updated(rec) = out else { panic!("{out:?}") };
    assert_eq!(rec.id, u(100));
    assert_eq!(rec.target, "https://example.com/hook", "the stored target stays");
    assert!(!rec.enabled);
    assert_eq!(rec.rate_limit_per_hour, 7);
    assert_eq!(rec.updated_by, "prn:b");
    assert!(scalar_bool(&s.db, "SELECT secret_ciphertext = '\\x7331'::bytea AS v FROM delivery_channel").await);
}

#[tokio::test]
async fn delete_marks_waiting_deliveries_dead_and_keeps_rows() {
    let Some(s) = setup().await else { return };
    let chan = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let (m1, m2, m3) = (message(&s, 1001).await, message(&s, 1002).await, message(&s, 1003).await);
    insert_delivery(&s.db, u(1001), Some(chan), u(INBOX), m1, "pending", 0).await;
    insert_delivery(&s.db, u(1002), Some(chan), u(INBOX), m2, "sending", 1).await;
    let sent = insert_delivery(&s.db, u(1003), Some(chan), u(INBOX), m3, "sent", 1).await;
    assert!(s.store.delete_channel(u(ORG), &me(), ChannelKind::Email).await.expect("delete"));
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM delivery_channel").await, 0);
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'dead' AND last_error = 'channel deleted' AND channel_id IS NULL AND claim_expires_at IS NULL"
        )
        .await,
        2
    );
    assert!(scalar_bool(&s.db, &format!("SELECT state = 'sent' AND channel_id IS NULL AS v FROM outbox_delivery WHERE id = '{sent}'")).await);
    assert!(!s.store.delete_channel(u(ORG), &me(), ChannelKind::Email).await.expect("delete again"));
}

/// A fault point that stops a commit before its COMMIT until the test lets it go.
struct Gate {
    reached: Notify,
    release: Notify,
}

#[async_trait]
impl FaultPoint for Gate {
    async fn reach(&self, stage: FaultStage) {
        if stage == FaultStage::BeforeCommit {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }
}

#[tokio::test]
async fn a_run_commit_after_a_delete_started_writes_the_message_and_no_delivery() {
    let Some(s) = setup().await else { return };
    insert_pending_event(&s.db, u(INBOX), u(10), 20).await;
    let lease = PgLeaseStore::new(s.db.clone(), Duration::from_secs(5));
    let mut handle = lease.acquire(&InboxId::new(u(ORG), u(INBOX)), "w1", Duration::from_secs(30)).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = lease.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    let channel = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let mut record = completed_record(&claim, inbox_scope(&s.db, &InboxId::new(u(ORG), u(INBOX))).await);
    record.outbox = vec![QueuedMessage {
        id: OutboxMessageId::from_uuid(u(2000)),
        subject: Some("s".to_string()),
        body: "b".to_string(),
        queued_at: jiff::Timestamp::now(),
    }];
    // The delete order of `delete_channel`, held open: FOR UPDATE on the channel, then DELETE.
    let tx = s.db.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT id FROM delivery_channel WHERE id = '{channel}' FOR UPDATE"))
        .await
        .expect("lock");
    tx.execute_unprepared(&format!("DELETE FROM delivery_channel WHERE id = '{channel}'")).await.expect("delete");
    // A rolled-back attempt burns a sequence value. The commit retries a `Store` error, so a retry
    // would hide an FK error: the seq of the message shows how many attempts the commit needed.
    let last_seq = n(
        &s.db,
        "SELECT COALESCE(pg_sequence_last_value(pg_get_serial_sequence('outbox_message', 'seq')::regclass), 0)::bigint AS n",
    )
    .await;
    let committer = committer_with_faults(&s.db, Arc::new(paigasus_agent_host_core::fault::NoFaults));
    let a = tokio::spawn(async move { committer.commit_record(&mut handle, record).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!a.is_finished(), "the run commit must wait for the delete");
    tx.commit().await.expect("commit the delete");
    a.await.expect("join").expect("the run commit succeeds");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message WHERE id = '00000000-0000-0000-0000-0000000007d0'").await, 1);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 0);
    assert_eq!(
        n(&s.db, "SELECT seq AS n FROM outbox_message WHERE id = '00000000-0000-0000-0000-0000000007d0'").await,
        last_seq + 1,
        "the commit needed one attempt"
    );
}

#[tokio::test]
async fn delete_channel_racing_a_run_commit_leaves_no_pending_null_row() {
    let Some(s) = setup().await else { return };
    insert_pending_event(&s.db, u(INBOX), u(10), 20).await;
    let lease = PgLeaseStore::new(s.db.clone(), Duration::from_secs(5));
    let mut handle = lease.acquire(&InboxId::new(u(ORG), u(INBOX)), "w1", Duration::from_secs(30)).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = lease.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let mut record = completed_record(&claim, inbox_scope(&s.db, &InboxId::new(u(ORG), u(INBOX))).await);
    record.outbox = vec![QueuedMessage {
        id: OutboxMessageId::from_uuid(u(2000)),
        subject: Some("s".to_string()),
        body: "b".to_string(),
        queued_at: jiff::Timestamp::now(),
    }];
    let gate = Arc::new(Gate {
        reached: Notify::new(),
        release: Notify::new(),
    });
    let committer = committer_with_faults(&s.db, gate.clone());
    // A writes the message and its delivery, then waits before COMMIT, with FOR KEY SHARE on the channel.
    let a = tokio::spawn(async move { committer.commit_record(&mut handle, record).await });
    gate.reached.notified().await;
    let store = Arc::new(s.store.clone());
    let b = tokio::spawn({
        let store = store.clone();
        async move { store.delete_channel(u(ORG), &me(), ChannelKind::Email).await }
    });
    // B waits on FOR UPDATE for the whole time that A holds the transaction open.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!b.is_finished(), "the delete must wait for the run commit");
    gate.release.notify_one();
    a.await.expect("join a").expect("commit");
    assert!(b.await.expect("join b").expect("delete"));
    assert_eq!(
        n(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE channel_id IS NULL AND state NOT IN ('sent','dead','digested')").await,
        0
    );
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'dead' AND last_error = 'channel deleted'").await, 1);
}

#[tokio::test]
async fn redrive_resets_a_dead_delivery() {
    let Some(s) = setup().await else { return };
    let chan = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let seq = message(&s, 1001).await;
    let d = insert_delivery(&s.db, u(1001), Some(chan), u(INBOX), seq, "dead", 7).await;
    s.db.execute_unprepared(&format!("UPDATE outbox_delivery SET digest_id = gen_random_uuid(), held = true WHERE id = '{d}'"))
        .await
        .expect("set");
    assert_eq!(s.store.redrive(u(ORG), &me(), d).await.expect("redrive"), RedriveOutcome::Redriven);
    assert!(
        scalar_bool(
            &s.db,
            &format!(
                "SELECT state = 'pending' AND attempts = 0 AND redriven_at IS NOT NULL AND digest_id IS NULL AND last_error IS NULL AND NOT held \
                 AND claim_expires_at IS NULL AND seq = {seq} AND not_before <= now() AS v FROM outbox_delivery WHERE id = '{d}'"
            )
        )
        .await
    );
    // A pending delivery is not dead.
    assert_eq!(s.store.redrive(u(ORG), &me(), d).await.expect("redrive"), RedriveOutcome::NotDead);
    assert_eq!(s.store.redrive(u(ORG), &me(), Uuid::new_v4()).await.expect("redrive"), RedriveOutcome::NotFound);
}

/// Local review: retention can delete the dead delivery while the redrive waits for the channel
/// lock. The redrive then answers `NotFound`, not `NotDead`.
#[tokio::test]
async fn redrive_of_a_delivery_deleted_during_the_channel_wait_is_not_found() {
    let Some(s) = setup().await else { return };
    let chan = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let seq = message(&s, 1001).await;
    let d = insert_delivery(&s.db, u(1001), Some(chan), u(INBOX), seq, "dead", 1).await;
    let other = connect(&s.url).await;
    let tx = other.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT id FROM delivery_channel WHERE id = '{chan}' FOR UPDATE")).await.expect("lock");
    let store = s.store.clone();
    let redrive = tokio::spawn(async move { store.redrive(u(ORG), &me(), d).await });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!redrive.is_finished(), "the redrive waits for the channel lock");
    s.db.execute_unprepared(&format!("DELETE FROM outbox_delivery WHERE id = '{d}'")).await.expect("delete");
    tx.commit().await.expect("commit");
    assert_eq!(redrive.await.expect("join").expect("redrive"), RedriveOutcome::NotFound);
}

#[tokio::test]
async fn redrive_of_a_deleted_channel_is_channel_deleted() {
    let Some(s) = setup().await else { return };
    let chan = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let seq = message(&s, 1001).await;
    insert_delivery(&s.db, u(1001), Some(chan), u(INBOX), seq, "pending", 0).await;
    s.store.delete_channel(u(ORG), &me(), ChannelKind::Email).await.expect("delete");
    let dead = s.store.list_dead(u(ORG), &me(), PageRequest { size: 10, after: None }).await.expect("list");
    assert_eq!(dead.items.len(), 1, "a dead delivery of a deleted channel is listed");
    assert_eq!(dead.items[0].channel_kind, None);
    assert_eq!(dead.items[0].last_error.as_deref(), Some("channel deleted"));
    assert_eq!(s.store.redrive(u(ORG), &me(), dead.items[0].id).await.expect("redrive"), RedriveOutcome::ChannelDeleted);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'dead'").await, 1);
}

#[tokio::test]
async fn redrive_of_another_principals_delivery_is_not_found() {
    let Some(s) = setup().await else { return };
    // The delivery and the message belong to principal B (OTHER); the scope is principal A.
    let chan = insert_channel(&s.db, u(ORG), u(OTHER_PRINCIPAL), "email", true).await;
    let seq = insert_message(&s.db, u(ORG), u(OTHER_INBOX), u(OTHER_PRINCIPAL), u(OTHER_RUN), u(OTHER_THREAD), u(3001), "theirs").await;
    let d = insert_delivery(&s.db, u(3001), Some(chan), u(OTHER_INBOX), seq, "dead", 3).await;
    let before = scalar_i64(&s.db, "SELECT attempts::bigint AS n FROM outbox_delivery").await;
    assert_eq!(s.store.redrive(u(ORG), &me(), d).await.expect("redrive"), RedriveOutcome::NotFound);
    assert!(s.store.list_dead(u(ORG), &me(), PageRequest { size: 10, after: None }).await.expect("list").items.is_empty());
    // Another org with the same principal is also not found.
    assert_eq!(s.store.redrive(u(99), &other(), d).await.expect("redrive"), RedriveOutcome::NotFound);
    assert!(
        scalar_bool(
            &s.db,
            &format!("SELECT state = 'dead' AND attempts = {before} AND redriven_at IS NULL AND last_error = 'boom' AS v FROM outbox_delivery WHERE id = '{d}'")
        )
        .await
    );
    // The owner sees and redrives it.
    assert_eq!(s.store.list_dead(u(ORG), &other(), PageRequest { size: 10, after: None }).await.expect("list").items.len(), 1);
    assert_eq!(s.store.redrive(u(ORG), &other(), d).await.expect("redrive"), RedriveOutcome::Redriven);
}

#[tokio::test]
async fn list_dead_pages_in_id_order() {
    let Some(s) = setup().await else { return };
    let chan = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let mut ids = Vec::new();
    for i in 0..3u128 {
        let seq = message(&s, 1001 + i).await;
        // A live delivery for each channel and message is unique, so the dead ones use NULL.
        ids.push(insert_delivery(&s.db, u(1001 + i), if i == 0 { Some(chan) } else { None }, u(INBOX), seq, "dead", 1).await);
    }
    // A pending delivery is not listed.
    let seq = message(&s, 1010).await;
    insert_delivery(&s.db, u(1010), Some(chan), u(INBOX), seq, "pending", 0).await;
    ids.sort();
    let p1 = s.store.list_dead(u(ORG), &me(), PageRequest { size: 2, after: None }).await.expect("page 1");
    assert_eq!(p1.items.iter().map(|d| d.id).collect::<Vec<_>>(), ids[..2]);
    assert_eq!(p1.next_after, Some(ids[1]));
    let p2 = s.store.list_dead(u(ORG), &me(), PageRequest { size: 2, after: p1.next_after }).await.expect("page 2");
    assert_eq!(p2.items.iter().map(|d| d.id).collect::<Vec<_>>(), ids[2..]);
    assert_eq!(p2.next_after, None);
    assert_eq!(p2.items[0].subject.as_deref(), Some("subj"));
}

#[tokio::test]
async fn has_inbox_is_per_org() {
    let Some(s) = setup().await else { return };
    assert!(s.store.has_inbox(u(ORG), &me()).await.expect("has"));
    assert!(!s.store.has_inbox(u(99), &me()).await.expect("has"));
    assert!(!s.store.has_inbox(u(ORG), &PrincipalId::from_uuid(u(77))).await.expect("has"));
}
