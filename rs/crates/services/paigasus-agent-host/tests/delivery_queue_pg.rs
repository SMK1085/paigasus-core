// SPDX-License-Identifier: Apache-2.0

//! The delivery queue against a real Postgres: the lane head rule, the claim lease, the guarded
//! record, the age rule, housekeeping and pacing (SMA-792 spec 5.5, 5.6 and 5.14).

mod support;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_agent_host::adapters::persistence::delivery_queue::{PgDeliveryQueue, QueueSettings};
use paigasus_agent_host::adapters::persistence::delivery_store::PgDeliveryStore;
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::time::{from_micros, parse_time, to_micros};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::ids::{InboxId, OutboxMessageId, PrincipalId};
use paigasus_agent_host_core::outbox::pacing::{Quiet, quiet_end_after};
use paigasus_agent_host_core::outbox::{ChannelKind, ClaimRequest, ClaimedSend, DeliveryQueue, DeliverySettings, DeliveryStore, FaultReason, QueuedMessage, Recorded, RedriveOutcome, SendResult};
use paigasus_agent_host_core::ports::{LeaseRepository, TzResolver};
use paigasus_agent_host_core::timer::BundledTzResolver;
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use support::commit::{committer, completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{insert_pending_event, insert_run};
use support::outbox::{age_message, delivery_state, insert_channel, insert_delivery, queue_message};
use support::{connect, scalar_bool, scalar_i64};
use uuid::Uuid;

const ORG: u128 = 1;
const PRINCIPAL: u128 = 4;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const RUN: u128 = 5;
const THREAD: u128 = 6;
const INBOX_B: u128 = 12;
const AGENT_B: u128 = 13;
const RUN_B: u128 = 15;
const THREAD_B: u128 = 16;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn settings(batch: u32) -> QueueSettings {
    QueueSettings {
        claim_ttl: Duration::from_secs(120),
        max_age: Duration::from_secs(168 * 3600),
        backoff_base: Duration::from_secs(30),
        retention_days: 30,
        batch,
        exempt_rate_limit_per_hour: 30,
        digest_max_items: 50,
    }
}

fn tz() -> Arc<dyn TzResolver> {
    Arc::new(BundledTzResolver::new())
}

struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    url: String,
    db: DatabaseConnection,
    queue: PgDeliveryQueue,
}

/// A migrated database with two inboxes of one principal (two agents), each with a run.
async fn setup() -> Option<Setup> {
    let (node, url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_run(&db, u(INBOX), u(RUN), u(THREAD), 1).await;
    insert_inbox(&db, u(ORG), u(INBOX_B), u(AGENT_B), u(PRINCIPAL)).await;
    insert_run(&db, u(INBOX_B), u(RUN_B), u(THREAD_B), 1).await;
    let queue = PgDeliveryQueue::new(db.clone(), settings(100), tz());
    Some(Setup { _node: node, url, db, queue })
}

fn all() -> ClaimRequest {
    ClaimRequest {
        kinds: vec![ChannelKind::Webhook, ChannelKind::Email],
        busy: vec![],
    }
}

async fn claim(q: &PgDeliveryQueue) -> Option<ClaimedSend> {
    q.claim(&all()).await.expect("claim")
}

/// The one delivery of a message.
async fn delivery_of(db: &DatabaseConnection, message: Uuid) -> Uuid {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT id FROM outbox_delivery WHERE message_id = '{message}'"),
        ))
        .await
        .expect("query")
        .expect("one delivery");
    row.try_get("", "id").expect("id")
}

fn message_of(c: &ClaimedSend) -> Uuid {
    assert_eq!(c.items.len(), 1, "a single send has one item");
    c.items[0].message.uuid()
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.expect(sql);
}

/// The samples of the delivery latency histogram that `snapshot` holds, as `(kind, values)`.
fn latency_samples(snapshot: Snapshotter) -> Vec<(String, Vec<f64>)> {
    snapshot
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, _, _, _)| key.key().name() == names::AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS)
        .map(|(key, _, _, value)| {
            let kind = key.key().labels().find(|l| l.key() == "kind").map(|l| l.value().to_string()).expect("a kind label");
            let DebugValue::Histogram(values) = value else { panic!("not a histogram") };
            (kind, values.into_iter().map(|v| v.into_inner()).collect())
        })
        .collect()
}

#[tokio::test]
async fn a_sent_record_measures_the_latency_from_the_message() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let message = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, message, "120 seconds").await;
    let c = claim(&s.queue).await.expect("the head");
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    assert_eq!(s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Applied);
    let samples = latency_samples(snapshotter);
    assert_eq!(samples.len(), 1, "{samples:?}");
    assert_eq!(samples[0].0, "webhook");
    assert_eq!(samples[0].1.len(), 1, "{samples:?}");
    assert!((119.0..300.0).contains(&samples[0].1[0]), "{samples:?}");
}

#[tokio::test]
async fn a_permanent_record_measures_no_latency() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let message = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, message, "120 seconds").await;
    let c = claim(&s.queue).await.expect("the head");
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    assert_eq!(s.queue.record(&c, &SendResult::Permanent("http 400".into())).await.expect("record"), Recorded::Applied);
    assert!(latency_samples(snapshotter).is_empty());
}

/// The bigint column `n` of `sql`: here, a whole number of seconds from the database `now()`.
async fn secs_from_now(db: &DatabaseConnection, sql: &str) -> i64 {
    scalar_i64(db, sql).await
}

async fn webhook(s: &Setup) -> Uuid {
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", true).await
}

#[tokio::test]
async fn a_claim_takes_only_the_head_of_a_lane() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let _m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("the head is claimed");
    assert_eq!(message_of(&c), m1);
    assert_eq!(c.attempts, 1);
    assert_eq!(c.channel.id, channel);
    assert_eq!(c.channel.kind, ChannelKind::Webhook);
    assert_eq!(c.channel.principal, PrincipalId::from_uuid(u(PRINCIPAL)));
    assert!(c.channel.secret.is_some());
    assert_eq!(c.items[0].agent_name, u(AGENT).to_string());
    assert_eq!(c.items[0].subject.as_deref(), Some("subj"));
    assert_eq!(c.digest_id, None);
    let row = delivery_state(&s.db, c.head).await;
    assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("sending", 1, true));
    // The lease comes from the database clock: about claim_ttl from now.
    let ttl = secs_from_now(
        &s.db,
        &format!("SELECT EXTRACT(EPOCH FROM claim_expires_at - now())::bigint AS n FROM outbox_delivery WHERE id = '{}'", c.head),
    )
    .await;
    assert!((118..=121).contains(&ttl), "{ttl}");
    // The head is in flight, so m2 waits behind it.
    assert!(claim(&s.queue).await.is_none());
}

#[tokio::test]
async fn two_inboxes_have_independent_lanes() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let a1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let _a2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let b1 = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET not_before = now() + interval '1 hour' WHERE message_id = '{a1}'")).await;
    let c = claim(&s.queue).await.expect("B's head");
    assert_eq!(message_of(&c), b1);
    assert!(claim(&s.queue).await.is_none(), "a2 waits behind a1 in back-off");
}

#[tokio::test]
async fn an_exempt_lane_is_not_blocked_by_a_paced_lane() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let paced = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let exempt = queue_message(&s.db, u(INBOX), u(RUN), true).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET not_before = now() + interval '1 hour' WHERE message_id = '{paced}'")).await;
    let c = claim(&s.queue).await.expect("the exempt head");
    assert_eq!(message_of(&c), exempt);
}

#[tokio::test]
async fn two_queues_never_claim_one_delivery_twice() {
    let Some(s) = setup().await else { return };
    // 10 inboxes of one principal, a webhook and an email channel: 20 lanes of 3 messages.
    webhook(&s).await;
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let mut heads = HashSet::new();
    for i in 0..10u128 {
        let (inbox, agent, run, thread) = (u(0x100 + i), u(0x200 + i), u(0x300 + i), u(0x400 + i));
        insert_inbox(&s.db, u(ORG), inbox, agent, u(PRINCIPAL)).await;
        insert_run(&s.db, inbox, run, thread, 1).await;
        let first = queue_message(&s.db, inbox, run, false).await;
        for _ in 0..2 {
            queue_message(&s.db, inbox, run, false).await;
        }
        for row in
            s.db.query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("SELECT id FROM outbox_delivery WHERE message_id = '{first}'"),
            ))
            .await
            .expect("heads")
        {
            heads.insert(row.try_get::<Uuid>("", "id").expect("id"));
        }
    }
    assert_eq!(heads.len(), 20);
    // F1: this test is about the claim race, not the rate limit.
    exec(&s.db, "UPDATE delivery_channel SET rate_limit_per_hour = 120").await;
    let queues = [
        Arc::new(PgDeliveryQueue::new(connect(&s.url).await, settings(100), tz())),
        Arc::new(PgDeliveryQueue::new(connect(&s.url).await, settings(100), tz())),
    ];
    let mut tasks = Vec::new();
    for q in &queues {
        for _ in 0..8 {
            let q = q.clone();
            tasks.push(tokio::spawn(async move {
                let mut got = Vec::new();
                while let Some(c) = q.claim(&all()).await.expect("claim") {
                    got.push((c.head, c.attempts));
                }
                got
            }));
        }
    }
    let mut claimed: Vec<(Uuid, i32)> = Vec::new();
    for t in tasks {
        claimed.extend(t.await.expect("join"));
    }
    // A claimer can see None while another holds a channel lock (SKIP LOCKED). Drain the rest.
    while let Some(c) = claim(&s.queue).await {
        claimed.push((c.head, c.attempts));
    }
    let ids: HashSet<Uuid> = claimed.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), claimed.len(), "a delivery was claimed twice: {claimed:?}");
    assert_eq!(ids, heads, "every lane head is claimed once, and no later delivery");
    assert!(claimed.iter().all(|(_, a)| *a == 1));
}

#[tokio::test]
async fn an_expired_claim_is_claimed_again_with_the_same_id() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let first = claim(&s.queue).await.expect("first claim");
    assert_eq!(first.attempts, 1);
    exec(&s.db, &format!("UPDATE outbox_delivery SET claim_expires_at = now() - interval '1 second' WHERE id = '{}'", first.head)).await;
    let second = claim(&s.queue).await.expect("the expired claim is claimed again");
    assert_eq!(second.head, first.head);
    assert_eq!(message_of(&second), m1);
    assert_eq!(second.attempts, 2);
    let sent = SendResult::Sent { provider_id: Some("p1".into()) };
    // The guard: the stale claim updates no row.
    assert_eq!(s.queue.record(&first, &sent).await.expect("record"), Recorded::Superseded);
    let row = delivery_state(&s.db, first.head).await;
    assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("sending", 2, true));
    assert!(scalar_bool(&s.db, &format!("SELECT sent_at IS NULL AND provider_id IS NULL AS v FROM outbox_delivery WHERE id = '{}'", first.head)).await);
    assert_eq!(s.queue.record(&second, &sent).await.expect("record"), Recorded::Applied);
    let row = delivery_state(&s.db, first.head).await;
    assert_eq!((row.state.as_str(), row.claimed), ("sent", false));
    assert!(
        scalar_bool(
            &s.db,
            &format!("SELECT sent_at IS NOT NULL AND provider_id = 'p1' AS v FROM outbox_delivery WHERE id = '{}'", first.head)
        )
        .await
    );
    // A second record of the same claim is superseded too.
    assert_eq!(s.queue.record(&second, &sent).await.expect("record"), Recorded::Superseded);
}

#[tokio::test]
async fn a_permanent_error_is_dead_at_once_and_unblocks_the_lane() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let _m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("m1");
    assert_eq!(s.queue.record(&c, &SendResult::Permanent("http 400".into())).await.expect("record"), Recorded::Applied);
    let row = delivery_state(&s.db, c.head).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed), ("dead", Some("http 400"), false));
    let next = claim(&s.queue).await.expect("m2 is the head now");
    assert_eq!(message_of(&next), m2);
}

#[tokio::test]
async fn a_transient_error_backs_off() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("m1");
    assert_eq!(s.queue.record(&c, &SendResult::Transient("http 503".into())).await.expect("record"), Recorded::Applied);
    let row = delivery_state(&s.db, c.head).await;
    assert_eq!((row.state.as_str(), row.attempts, row.last_error.as_deref(), row.claimed), ("pending", 1, Some("http 503"), false));
    let wait = secs_from_now(
        &s.db,
        &format!("SELECT EXTRACT(EPOCH FROM not_before - now())::bigint AS n FROM outbox_delivery WHERE id = '{}'", c.head),
    )
    .await;
    assert!((29..=31).contains(&wait), "{wait}");
    assert!(claim(&s.queue).await.is_none(), "in back-off");
    // The second attempt doubles the back-off.
    exec(&s.db, &format!("UPDATE outbox_delivery SET not_before = now() WHERE id = '{}'", c.head)).await;
    let c2 = claim(&s.queue).await.expect("retry");
    assert_eq!(c2.attempts, 2);
    s.queue.record(&c2, &SendResult::Transient("timeout".into())).await.expect("record");
    let wait = secs_from_now(
        &s.db,
        &format!("SELECT EXTRACT(EPOCH FROM not_before - now())::bigint AS n FROM outbox_delivery WHERE id = '{}'", c.head),
    )
    .await;
    assert!((59..=61).contains(&wait), "{wait}");
}

#[tokio::test]
async fn a_channel_fault_keeps_pending_and_gives_the_attempt_back() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let fault = SendResult::ChannelFault {
        reason: FaultReason::Auth,
        host_wide: false,
        detail: "http 401".into(),
    };
    let fault_until = format!("SELECT EXTRACT(EPOCH FROM fault_until - now())::bigint AS n FROM delivery_channel WHERE id = '{channel}'");
    let fault_count = format!("SELECT fault_count::bigint AS n FROM delivery_channel WHERE id = '{channel}'");
    // The back-off uses fault_count before the increment (spec 5.5): 30 s, 30 s, then 60 s.
    for (n, want) in [(1, 30), (2, 30), (3, 60)] {
        let c = claim(&s.queue).await.expect("the head");
        assert_eq!(c.attempts, 1, "the attempt was given back");
        assert_eq!(s.queue.record(&c, &fault).await.expect("record"), Recorded::Applied);
        let row = delivery_state(&s.db, c.head).await;
        assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("pending", 0, false));
        assert_eq!(scalar_i64(&s.db, &fault_count).await, n);
        let wait = secs_from_now(&s.db, &fault_until).await;
        assert!((want - 1..=want + 1).contains(&wait), "fault {n}: {wait}");
        assert!(claim(&s.queue).await.is_none(), "the channel is paused");
        exec(&s.db, &format!("UPDATE delivery_channel SET fault_until = now() - interval '1 second' WHERE id = '{channel}'")).await;
    }
    // A success resets the count.
    let c = claim(&s.queue).await.expect("the head");
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    assert_eq!(scalar_i64(&s.db, &fault_count).await, 0);
}

#[tokio::test]
async fn the_age_limit_makes_a_delivery_dead() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, m1, "169 hours").await;
    assert!(claim(&s.queue).await.is_none());
    let row = delivery_state(&s.db, delivery_of(&s.db, m1).await).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed, row.attempts), ("dead", Some("expired"), false, 0));
    // The dead head unblocks its lane.
    assert_eq!(message_of(&claim(&s.queue).await.expect("m2")), m2);
    // The claim-time expiry is reported once, by the next housekeeping pass.
    let h = s.queue.housekeep().await.expect("housekeep");
    assert_eq!((h.expired, h.expired_by_kind), (0, vec![(ChannelKind::Webhook, 1)]));
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired_by_kind, vec![]);
}

/// A failed approval read in housekeeping must not lose the claim-time expiry counts. The counts
/// are swapped to 0 only after every read succeeded, so the next pass still reports them.
#[tokio::test]
async fn a_failed_approval_read_keeps_the_claim_time_expiry_counts() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, m1, "169 hours").await;
    assert!(claim(&s.queue).await.is_none(), "the claim expires the delivery");
    exec(&s.db, "ALTER TABLE pending_tool_call RENAME TO pending_tool_call_off").await;
    assert!(s.queue.housekeep().await.is_err(), "the approval read fails");
    exec(&s.db, "ALTER TABLE pending_tool_call_off RENAME TO pending_tool_call").await;
    let h = s.queue.housekeep().await.expect("housekeep");
    assert_eq!(h.expired_by_kind, vec![(ChannelKind::Webhook, 1)], "the claim-time count survived the failed pass");
}

#[tokio::test]
async fn a_redrive_restarts_the_age_from_redriven_at() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, m1, "200 hours").await;
    assert!(claim(&s.queue).await.is_none());
    let d = delivery_of(&s.db, m1).await;
    assert_eq!(delivery_state(&s.db, d).await.state, "dead");
    let store = PgDeliveryStore::new(s.db.clone());
    assert_eq!(store.redrive(u(ORG), &PrincipalId::from_uuid(u(PRINCIPAL)), d).await.expect("redrive"), RedriveOutcome::Redriven);
    let c = claim(&s.queue).await.expect("the redriven delivery is not expired");
    assert_eq!((c.head, c.attempts), (d, 1));
}

#[tokio::test]
async fn a_redriven_head_blocks_its_lane_until_sent() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("m1");
    s.queue.record(&c, &SendResult::Permanent("http 422".into())).await.expect("record");
    let store = PgDeliveryStore::new(s.db.clone());
    assert_eq!(store.redrive(u(ORG), &PrincipalId::from_uuid(u(PRINCIPAL)), c.head).await.expect("redrive"), RedriveOutcome::Redriven);
    let again = claim(&s.queue).await.expect("the redriven head");
    assert_eq!(message_of(&again), m1, "m1 is the head again, not m2");
    assert!(claim(&s.queue).await.is_none(), "m2 waits behind the redriven m1");
    s.queue.record(&again, &SendResult::Sent { provider_id: None }).await.expect("record");
    assert_eq!(message_of(&claim(&s.queue).await.expect("m2")), m2);
}

#[tokio::test]
async fn a_disabled_channel_is_not_claimed_and_expires_by_housekeeping() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let d = delivery_of(&s.db, m1).await;
    exec(&s.db, &format!("UPDATE delivery_channel SET enabled = false WHERE id = '{channel}'")).await;
    assert!(claim(&s.queue).await.is_none());
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired, 0);
    assert_eq!(delivery_state(&s.db, d).await.state, "pending");
    age_message(&s.db, m1, "169 hours").await;
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired, 1);
    let row = delivery_state(&s.db, d).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed), ("dead", Some("expired"), false));
}

#[tokio::test]
async fn a_faulted_channel_expires_by_housekeeping() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let d = delivery_of(&s.db, m1).await;
    exec(
        &s.db,
        &format!("UPDATE delivery_channel SET fault_until = now() + interval '1 hour', fault_count = 7 WHERE id = '{channel}'"),
    )
    .await;
    age_message(&s.db, m1, "169 hours").await;
    assert!(claim(&s.queue).await.is_none());
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired, 1);
    assert_eq!(delivery_state(&s.db, d).await.last_error.as_deref(), Some("expired"));
}

#[tokio::test]
async fn a_null_channel_delivery_is_marked_dead_by_housekeeping() {
    let Some(s) = setup().await else { return };
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let seq = scalar_i64(&s.db, &format!("SELECT seq AS n FROM outbox_message WHERE id = '{m1}'")).await;
    let pending = insert_delivery(&s.db, m1, None, u(INBOX), seq, "pending", 0).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let seq2 = scalar_i64(&s.db, &format!("SELECT seq AS n FROM outbox_message WHERE id = '{m2}'")).await;
    let sending = insert_delivery(&s.db, m2, None, u(INBOX), seq2, "sending", 1).await;
    s.queue.housekeep().await.expect("housekeep");
    for d in [pending, sending] {
        let row = delivery_state(&s.db, d).await;
        assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed), ("dead", Some("channel deleted"), false));
    }
}

#[tokio::test]
async fn retention_deletes_old_final_rows_and_orphan_messages() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let mut old_sent = Vec::new();
    for _ in 0..3 {
        let m = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
        age_message(&s.db, m, "31 days").await;
        exec(
            &s.db,
            &format!("UPDATE outbox_delivery SET state = 'sent', sent_at = now() - interval '31 days' WHERE message_id = '{m}'"),
        )
        .await;
        old_sent.push(m);
    }
    // A not-final delivery of the same age that is in flight: the age rule leaves it to its record,
    // and retention never deletes a not-final row.
    let in_flight = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("the in-flight claim");
    assert_eq!(message_of(&c), in_flight);
    age_message(&s.db, in_flight, "31 days").await;
    let recent = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET state = 'dead', last_error = 'x' WHERE message_id = '{recent}'")).await;
    // At most `batch` delivery rows per call.
    let q = PgDeliveryQueue::new(s.db.clone(), settings(2), tz());
    assert_eq!(q.housekeep().await.expect("housekeep").deleted, 2);
    assert_eq!(q.housekeep().await.expect("housekeep").deleted, 1);
    assert_eq!(q.housekeep().await.expect("housekeep").deleted, 0);
    for m in &old_sent {
        let left = scalar_i64(
            &s.db,
            &format!("SELECT (SELECT count(*) FROM outbox_delivery WHERE message_id = '{m}') + (SELECT count(*) FROM outbox_message WHERE id = '{m}') AS n"),
        )
        .await;
        assert_eq!(left, 0, "the old sent delivery and its message are gone");
    }
    // A not-final delivery of the same age stays, and so does a recent final row.
    assert_eq!(delivery_state(&s.db, c.head).await.state, "sending");
    assert_eq!(delivery_state(&s.db, delivery_of(&s.db, recent).await).await.state, "dead");
    assert_eq!(scalar_i64(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 2);
}

#[tokio::test]
async fn retention_counts_from_a_late_redrive() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    // Created 31 days ago, redriven at day 29 (2 days ago), and dead again.
    let redriven = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, redriven, "31 days").await;
    exec(
        &s.db,
        &format!("UPDATE outbox_delivery SET state = 'dead', last_error = 'x', redriven_at = now() - interval '2 days' WHERE message_id = '{redriven}'"),
    )
    .await;
    // The control: the same age with no redrive.
    let plain = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    age_message(&s.db, plain, "31 days").await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET state = 'dead', last_error = 'x' WHERE message_id = '{plain}'")).await;
    assert_eq!(s.queue.housekeep().await.expect("housekeep").deleted, 1);
    assert_eq!(
        delivery_state(&s.db, delivery_of(&s.db, redriven).await).await.state,
        "dead",
        "the redriven row keeps its full retention"
    );
    assert_eq!(scalar_i64(&s.db, &format!("SELECT count(*) AS n FROM outbox_delivery WHERE message_id = '{plain}'")).await, 0);
}

#[tokio::test]
async fn housekeeping_expires_a_kind_that_no_replica_sends() {
    let Some(s) = setup().await else { return };
    // An enabled, healthy email channel, but no replica has `outbox.smtp`: no claim ever asks
    // for `email`.
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let d = delivery_of(&s.db, m1).await;
    let webhook_only = ClaimRequest {
        kinds: vec![ChannelKind::Webhook],
        busy: vec![],
    };
    assert!(s.queue.claim(&webhook_only).await.expect("claim").is_none());
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired, 0, "not old yet");
    age_message(&s.db, m1, "169 hours").await;
    assert!(s.queue.claim(&webhook_only).await.expect("claim").is_none());
    let h = s.queue.housekeep().await.expect("housekeep");
    assert_eq!((h.expired, h.expired_by_kind), (1, vec![(ChannelKind::Email, 1)]));
    let row = delivery_state(&s.db, d).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed), ("dead", Some("expired"), false));
}

#[tokio::test]
async fn housekeeping_leaves_a_claim_in_flight() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("m1");
    age_message(&s.db, m1, "169 hours").await;
    assert_eq!(s.queue.housekeep().await.expect("housekeep").expired, 0);
    assert_eq!(delivery_state(&s.db, c.head).await.state, "sending");
    assert_eq!(s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Applied);
}

#[tokio::test]
async fn housekeeping_reports_the_gauges() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    age_message(&s.db, m1, "1 hour").await;
    let m2 = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET state = 'dead', last_error = 'x' WHERE message_id = '{m2}'")).await;
    let h = s.queue.housekeep().await.expect("housekeep");
    assert_eq!(h.dead, 1);
    let ages: HashMap<ChannelKind, f64> = h.oldest_pending_secs.into_iter().collect();
    assert!((3590.0..3700.0).contains(&ages[&ChannelKind::Webhook]), "{ages:?}");
    assert_eq!(ages[&ChannelKind::Email], 0.0, "a kind with no pending delivery reports 0");
}

#[tokio::test]
async fn a_replica_without_email_skips_email_deliveries() {
    let Some(s) = setup().await else { return };
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let webhook_only = ClaimRequest {
        kinds: vec![ChannelKind::Webhook],
        busy: vec![],
    };
    assert!(s.queue.claim(&webhook_only).await.expect("claim").is_none());
    let c = claim(&s.queue).await.expect("the email head");
    assert_eq!((message_of(&c), c.channel.kind, c.channel.secret.clone()), (m1, ChannelKind::Email, None));
}

#[tokio::test]
async fn a_locked_or_busy_channel_is_skipped_not_waited_for() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    // Another worker holds the channel row: the claim skips it at once (SKIP LOCKED).
    let other = connect(&s.url).await;
    let tx = other.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT id FROM delivery_channel WHERE id = '{channel}' FOR NO KEY UPDATE"))
        .await
        .expect("lock");
    let skipped = tokio::time::timeout(Duration::from_secs(5), s.queue.claim(&all()))
        .await
        .expect("the claim did not wait")
        .expect("claim");
    assert!(skipped.is_none());
    assert_eq!(delivery_state(&s.db, delivery_of(&s.db, m1).await).await.attempts, 0, "the skipped claim wrote nothing");
    let idle_in_tx = "SELECT count(*) AS n FROM pg_stat_activity WHERE state LIKE 'idle in transaction%' AND datname = current_database()";
    assert_eq!(scalar_i64(&s.db, idle_in_tx).await, 1, "only the lock holder; the skipped claim rolled back");
    tx.commit().await.expect("commit");
    // A channel that this replica sends on already is skipped too.
    let busy = ClaimRequest {
        kinds: vec![ChannelKind::Webhook],
        busy: vec![channel],
    };
    assert!(s.queue.claim(&busy).await.expect("claim").is_none());
    assert_eq!(message_of(&claim(&s.queue).await.expect("m1")), m1);
}

/// PR review: many due heads of one held channel do not fill the candidate batch. A claim still
/// finds the head of another channel.
#[tokio::test]
async fn many_heads_of_a_held_channel_do_not_hide_another_channel() {
    let Some(s) = setup().await else { return };
    let held = webhook(&s).await;
    for _ in 0..20 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    // Each delivery its own lane, so each is a due head, and all older than the other channel's.
    exec(&s.db, "UPDATE outbox_delivery SET inbox_id = gen_random_uuid(), not_before = now() - interval '1 hour'").await;
    let other = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
    let m = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    let lock = connect(&s.url).await;
    let tx = lock.begin().await.expect("begin");
    tx.execute_unprepared(&format!("SELECT id FROM delivery_channel WHERE id = '{held}' FOR NO KEY UPDATE"))
        .await
        .expect("lock");
    let c = claim(&s.queue).await.expect("the head of the other channel");
    assert_eq!((c.channel.id, message_of(&c)), (other, m));
    tx.commit().await.expect("commit");
}

/// PR review: a claim that is never sent goes back to `pending` at once, and its attempt does not
/// count. A release with an old claim token changes nothing.
#[tokio::test]
async fn a_release_gives_the_claim_back() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("the head");
    assert_eq!(s.queue.release(&c).await.expect("release"), Recorded::Applied);
    let row = delivery_state(&s.db, c.head).await;
    assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("pending", 0, false));
    let again = claim(&s.queue).await.expect("claimed again at once");
    assert_eq!((again.head, again.attempts), (c.head, 1));
    assert_eq!(s.queue.release(&c).await.expect("release"), Recorded::Superseded, "the old claim token");
    assert_eq!(delivery_state(&s.db, c.head).await.state, "sending");
}

#[tokio::test]
async fn no_transaction_is_open_after_claim_returns() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let idle_in_tx = "SELECT count(*) AS n FROM pg_stat_activity WHERE state LIKE 'idle in transaction%' AND datname = current_database()";
    let c = claim(&s.queue).await.expect("m1");
    assert_eq!(scalar_i64(&s.db, idle_in_tx).await, 0, "after a claim");
    // The skip paths roll back too.
    assert!(claim(&s.queue).await.is_none());
    assert_eq!(scalar_i64(&s.db, idle_in_tx).await, 0, "after an empty claim");
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    assert_eq!(scalar_i64(&s.db, idle_in_tx).await, 0, "after a record");
}

/// Local review: a redrive resets `attempts`, so a claim made before the redrive must not match
/// the claim made after it. The claim token does not restart.
#[tokio::test]
async fn a_claim_from_before_a_redrive_is_superseded() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let stale = claim(&s.queue).await.expect("claim A");
    assert_eq!(stale.attempts, 1);
    exec(&s.db, &format!("UPDATE outbox_delivery SET claim_expires_at = now() - interval '1 second' WHERE id = '{}'", stale.head)).await;
    let second = claim(&s.queue).await.expect("claim B after the lease of A expired");
    assert_eq!(s.queue.record(&second, &SendResult::Permanent("http 400".into())).await.expect("record"), Recorded::Applied);
    let store = PgDeliveryStore::new(s.db.clone());
    assert_eq!(
        store.redrive(u(ORG), &PrincipalId::from_uuid(u(PRINCIPAL)), stale.head).await.expect("redrive"),
        RedriveOutcome::Redriven
    );
    let current = claim(&s.queue).await.expect("claim C after the redrive");
    assert_eq!((current.head, current.attempts), (stale.head, 1), "the redrive restarted the attempts");
    // Claim A records late. It must not change the delivery that claim C holds.
    assert_eq!(s.queue.record(&stale, &SendResult::Permanent("http 400".into())).await.expect("record"), Recorded::Superseded);
    assert_eq!(delivery_state(&s.db, stale.head).await.state, "sending");
    assert_eq!(s.queue.record(&current, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Applied);
    assert_eq!(delivery_state(&s.db, stale.head).await.state, "sent");
}

/// Local review: a record that waits for the channel lock still gets the full back-off. The
/// deadline starts when the record holds the lock, not when its transaction started.
#[tokio::test]
async fn a_record_that_waits_for_the_channel_lock_keeps_the_full_back_off() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let fault = SendResult::ChannelFault {
        reason: FaultReason::Connect,
        host_wide: false,
        detail: "connect".into(),
    };
    for (result, sql) in [
        (
            SendResult::Transient("http 503".into()),
            "SELECT EXTRACT(EPOCH FROM not_before - clock_timestamp())::bigint AS n FROM outbox_delivery",
        ),
        (fault, "SELECT EXTRACT(EPOCH FROM fault_until - clock_timestamp())::bigint AS n FROM delivery_channel"),
    ] {
        exec(&s.db, "UPDATE outbox_delivery SET not_before = now()").await;
        exec(&s.db, "UPDATE delivery_channel SET fault_until = NULL, fault_count = 0").await;
        let c = claim(&s.queue).await.expect("the head");
        let other = connect(&s.url).await;
        let tx = other.begin().await.expect("begin");
        tx.execute_unprepared(&format!("SELECT id FROM delivery_channel WHERE id = '{channel}' FOR NO KEY UPDATE"))
            .await
            .expect("lock");
        let holder = scalar_i64_tx(&tx, "SELECT pg_backend_pid()::bigint AS n").await;
        let queue = s.queue.clone();
        let record = tokio::spawn(async move { queue.record(&c, &result).await });
        // PR review: wait until Postgres reports a session blocked by the lock holder, so the
        // record is known to wait on the lock (not, for example, on a pool connection).
        let blocked = format!("SELECT count(*) AS n FROM pg_stat_activity WHERE {holder} = ANY(pg_blocking_pids(pid))");
        let waited = tokio::time::Instant::now();
        while scalar_i64(&s.db, &blocked).await == 0 {
            assert!(waited.elapsed() < Duration::from_secs(10), "the record never waited for the channel lock");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!record.is_finished(), "the record waits for the channel lock");
        tx.commit().await.expect("commit");
        assert_eq!(record.await.expect("join").expect("record"), Recorded::Applied);
        // The back-off is 30 s from the end of the wait, not 26 s.
        let wait = secs_from_now(&s.db, sql).await;
        assert!((29..=31).contains(&wait), "{sql}: {wait}");
    }
}

/// A bigint column `n` read inside a transaction.
async fn scalar_i64_tx(tx: &sea_orm::DatabaseTransaction, sql: &str) -> i64 {
    let row = tx.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned())).await.expect(sql).expect("one row");
    row.try_get("", "n").expect("n")
}

/// Quiet hours in UTC from one hour before to one hour after the database `now()`. The window
/// can cross midnight.
async fn quiet_now(db: &DatabaseConnection) {
    exec(
        db,
        "UPDATE delivery_settings SET time_zone = 'UTC', quiet_start = (now() AT TIME ZONE 'UTC' - interval '1 hour')::time, \
         quiet_end = (now() AT TIME ZONE 'UTC' + interval '1 hour')::time",
    )
    .await;
}

async fn db_now(db: &DatabaseConnection) -> jiff::Timestamp {
    from_micros(scalar_i64(db, "SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::bigint AS n").await).expect("now")
}

/// The pacing hint of the channel in epoch microseconds.
async fn paced_until(db: &DatabaseConnection, channel: Uuid) -> Option<i64> {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT (EXTRACT(EPOCH FROM paced_until) * 1000000)::bigint AS n FROM delivery_channel WHERE id = '{channel}'"),
        ))
        .await
        .expect("query")
        .expect("the channel row");
    row.try_get("", "n").expect("n")
}

async fn held(db: &DatabaseConnection, delivery: Uuid) -> bool {
    scalar_bool(db, &format!("SELECT held AS v FROM outbox_delivery WHERE id = '{delivery}'")).await
}

/// The end of the stored UTC quiet window after `now`, as `quiet_end_after` computes it.
async fn window_end(db: &DatabaseConnection, now: jiff::Timestamp) -> jiff::Timestamp {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT quiet_start::text AS s, quiet_end::text AS e FROM delivery_settings".to_string(),
        ))
        .await
        .expect("query")
        .expect("the settings row");
    let q = Quiet {
        tz: jiff::tz::TimeZone::UTC,
        start: parse_time(&row.try_get::<String>("", "s").expect("s")).expect("start"),
        end: parse_time(&row.try_get::<String>("", "e").expect("e")).expect("end"),
    };
    quiet_end_after(&q, now).expect("the window end")
}

/// Mark the deliveries of a message `sent` at `now() - ago`.
async fn mark_sent(db: &DatabaseConnection, message: Uuid, ago: &str) {
    exec(
        db,
        &format!("UPDATE outbox_delivery SET state = 'sent', sent_at = now() - interval '{ago}' WHERE message_id = '{message}'"),
    )
    .await;
}

#[tokio::test]
async fn a_message_queued_in_quiet_hours_is_held_and_marked() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    quiet_now(&s.db).await;
    let m = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let other_lane = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    assert!(claim(&s.queue).await.is_none(), "quiet hours hold the paced lane");
    let d = delivery_of(&s.db, m).await;
    let row = delivery_state(&s.db, d).await;
    assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("pending", 0, false));
    assert!(held(&s.db, d).await);
    // F5: the hint holds the whole channel, so every paced lane of it is marked.
    assert!(held(&s.db, delivery_of(&s.db, other_lane).await).await);
    let end = window_end(&s.db, db_now(&s.db).await).await;
    assert_eq!(paced_until(&s.db, channel).await, Some(to_micros(end)), "the hint is the window end");
    assert!(end > db_now(&s.db).await);
    assert!(claim(&s.queue).await.is_none(), "the hint keeps the channel out of the candidates");
}

#[tokio::test]
async fn the_rate_limit_holds_the_eleventh_message_in_an_hour() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    for i in 0..10 {
        let m = queue_message(&s.db, u(INBOX), u(RUN), false).await;
        mark_sent(&s.db, m, &format!("{} minutes", 50 - i)).await;
    }
    let m11 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let d = delivery_of(&s.db, m11).await;
    assert!(claim(&s.queue).await.is_none(), "10 sent in the last hour");
    assert!(held(&s.db, d).await);
    assert_eq!(delivery_state(&s.db, d).await.state, "pending");
    assert!(
        scalar_bool(
            &s.db,
            &format!(
                "SELECT paced_until = (SELECT min(sent_at) FROM outbox_delivery WHERE state = 'sent') + interval '1 hour' AS v \
                 FROM delivery_channel WHERE id = '{channel}'"
            )
        )
        .await,
        "the hint is the oldest send in the hour plus one hour"
    );
    // The control: the oldest send leaves the hour, so 9 are left and the claim sends.
    exec(
        &s.db,
        "UPDATE outbox_delivery SET sent_at = sent_at - interval '1 hour' WHERE sent_at = (SELECT min(sent_at) FROM outbox_delivery)",
    )
    .await;
    exec(&s.db, "UPDATE delivery_channel SET paced_until = NULL").await;
    assert_eq!(message_of(&claim(&s.queue).await.expect("9 in the hour")), m11);
}

/// Both lanes are paced, so the candidate query gives one head for the channel. When the two
/// claims overlap, the second one skips the locked channel (`SKIP LOCKED`) and decides nothing.
/// When it starts after the first one commits, the in-flight count holds it. Either way at most
/// one claim passes; the RED run without `decide` showed two claims in a round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_queues_on_two_lanes_of_one_channel_never_pass_the_limit_together() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    exec(&s.db, "UPDATE delivery_channel SET rate_limit_per_hour = 1").await;
    let queues = [
        Arc::new(PgDeliveryQueue::new(connect(&s.url).await, settings(100), tz())),
        Arc::new(PgDeliveryQueue::new(connect(&s.url).await, settings(100), tz())),
    ];
    for round in 0..50 {
        exec(&s.db, "DELETE FROM outbox_delivery").await;
        exec(&s.db, "DELETE FROM outbox_message").await;
        exec(&s.db, "UPDATE delivery_channel SET paced_until = NULL").await;
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
        queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
        let tasks: Vec<_> = queues
            .iter()
            .map(|q| {
                let q = q.clone();
                tokio::spawn(async move { q.claim(&all()).await.expect("claim") })
            })
            .collect();
        let mut claimed = 0;
        for t in tasks {
            claimed += usize::from(t.await.expect("join").is_some());
        }
        assert_eq!(claimed, 1, "round {round}: a limit of 1 lets exactly one claim through");
    }
}

#[tokio::test]
async fn an_exempt_message_passes_quiet_hours_but_obeys_the_exempt_limit() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    quiet_now(&s.db).await;
    let paced = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let first = queue_message(&s.db, u(INBOX), u(RUN), true).await;
    let c = claim(&s.queue).await.expect("the exempt head in quiet hours");
    assert_eq!(message_of(&c), first);
    assert!(held(&s.db, delivery_of(&s.db, paced).await).await, "the paced head is held");
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    // 10 exempt sends: the channel's own limit (10) does not apply to the exempt lane.
    for _ in 0..9 {
        let m = queue_message(&s.db, u(INBOX), u(RUN), true).await;
        mark_sent(&s.db, m, "1 minute").await;
    }
    let eleventh = queue_message(&s.db, u(INBOX), u(RUN), true).await;
    let c = claim(&s.queue).await.expect("10 exempt sends are below the exempt limit");
    assert_eq!(message_of(&c), eleventh);
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    for _ in 0..19 {
        let m = queue_message(&s.db, u(INBOX), u(RUN), true).await;
        mark_sent(&s.db, m, "1 minute").await;
    }
    let last = queue_message(&s.db, u(INBOX), u(RUN), true).await;
    let hint = paced_until(&s.db, channel).await;
    assert!(claim(&s.queue).await.is_none(), "30 exempt sends in the hour");
    // A hold of the exempt lane writes nothing.
    let d = delivery_of(&s.db, last).await;
    assert!(!held(&s.db, d).await);
    assert_eq!(delivery_state(&s.db, d).await.state, "pending");
    assert_eq!(paced_until(&s.db, channel).await, hint);
}

#[tokio::test]
async fn a_stale_hint_does_not_allow_a_send() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    quiet_now(&s.db).await;
    let m = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    exec(&s.db, "UPDATE delivery_channel SET paced_until = now() - interval '1 minute'").await;
    assert!(claim(&s.queue).await.is_none(), "the claim decides again");
    assert!(held(&s.db, delivery_of(&s.db, m).await).await);
    let end = window_end(&s.db, db_now(&s.db).await).await;
    assert_eq!(paced_until(&s.db, channel).await, Some(to_micros(end)), "a new hint");
}

#[tokio::test]
async fn a_settings_change_clears_the_hint_and_the_claim_decides_again() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    quiet_now(&s.db).await;
    let m = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    assert!(claim(&s.queue).await.is_none());
    assert!(held(&s.db, delivery_of(&s.db, m).await).await);
    assert!(paced_until(&s.db, channel).await.is_some());
    let store = PgDeliveryStore::new(s.db.clone());
    let no_quiet = DeliverySettings {
        time_zone: "UTC".to_string(),
        quiet: None,
    };
    store.put_settings(u(ORG), &PrincipalId::from_uuid(u(PRINCIPAL)), &no_quiet, "test").await.expect("put settings");
    assert_eq!(paced_until(&s.db, channel).await, None);
    assert_eq!(message_of(&claim(&s.queue).await.expect("the held head")), m);
}

/// F14 (spec 9, mutation 2): a message that a run commit queues is a paced delivery.
#[tokio::test]
async fn a_send_message_from_a_run_commit_is_paced() {
    let Some(s) = setup().await else { return };
    const INBOX_C: u128 = 22;
    insert_inbox(&s.db, u(ORG), u(INBOX_C), u(23), u(PRINCIPAL)).await;
    insert_pending_event(&s.db, u(INBOX_C), u(24), 20).await;
    webhook(&s).await;
    quiet_now(&s.db).await;
    let leases = PgLeaseStore::new(s.db.clone(), Duration::from_secs(5));
    let inbox = InboxId::new(u(ORG), u(INBOX_C));
    let mut handle = leases.acquire(&inbox, "w1", Duration::from_secs(30)).await.expect("acquire").expect("a lease");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let events = leases.claim_events(&mut handle, &cfg).await.expect("claim events").expect("a claim");
    let mut record = completed_record(&events, inbox_scope(&s.db, &inbox).await);
    record.outbox = vec![QueuedMessage {
        id: OutboxMessageId::from_uuid(u(25)),
        subject: None,
        body: "hello".to_string(),
        queued_at: jiff::Timestamp::now(),
    }];
    committer(&s.db).commit_record(&mut handle, record).await.expect("commit");
    let d = delivery_of(&s.db, u(25)).await;
    assert!(claim(&s.queue).await.is_none(), "a message of an agent waits in quiet hours");
    assert!(held(&s.db, d).await);
}

/// Task 20 review: an unknown zone holds the paced lanes with a short hint, and the exempt lane
/// of the same channel still goes out.
#[tokio::test]
async fn an_unknown_zone_holds_the_paced_lanes_and_not_the_exempt_lane() {
    let Some(s) = setup().await else { return };
    let channel = webhook(&s).await;
    quiet_now(&s.db).await;
    exec(&s.db, "UPDATE delivery_settings SET time_zone = 'Nowhere/Zone'").await;
    let paced = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let exempt = queue_message(&s.db, u(INBOX), u(RUN), true).await;
    let c = claim(&s.queue).await.expect("the exempt head");
    assert_eq!(message_of(&c), exempt);
    let d = delivery_of(&s.db, paced).await;
    assert!(held(&s.db, d).await);
    assert_eq!(delivery_state(&s.db, d).await.state, "pending");
    let wait = secs_from_now(
        &s.db,
        &format!("SELECT EXTRACT(EPOCH FROM paced_until - now())::bigint AS n FROM delivery_channel WHERE id = '{channel}'"),
    )
    .await;
    assert!((8..=11).contains(&wait), "the short recheck hint: {wait}");
}

// --- The digest (spec 5.6, Task 21) ---

/// A webhook channel with a rate limit that pacing does not reach in a test.
async fn open_webhook(s: &Setup) -> Uuid {
    let channel = webhook(s).await;
    exec(&s.db, "UPDATE delivery_channel SET rate_limit_per_hour = 120").await;
    channel
}

/// Mark every pending paced delivery `held`, as a pacing hold does.
async fn hold_all(db: &DatabaseConnection) {
    exec(db, "UPDATE outbox_delivery SET held = true WHERE state = 'pending' AND NOT exempt").await;
}

/// The deliveries of one inbox in `seq` order: `(id, state, digest_id)`.
async fn lane(db: &DatabaseConnection, inbox: u128) -> Vec<(Uuid, String, Option<Uuid>)> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        format!("SELECT id, state, digest_id FROM outbox_delivery WHERE inbox_id = '{}' ORDER BY seq", u(inbox)),
    ))
    .await
    .expect("lane")
    .into_iter()
    .map(|r| (r.try_get("", "id").expect("id"), r.try_get("", "state").expect("state"), r.try_get("", "digest_id").expect("digest_id")))
    .collect()
}

async fn states(db: &DatabaseConnection, inbox: u128) -> Vec<String> {
    lane(db, inbox).await.into_iter().map(|(_, state, _)| state).collect()
}

fn deliveries(c: &ClaimedSend) -> Vec<Uuid> {
    c.items.iter().map(|i| i.delivery).collect()
}

/// The rows of every member that a digest claim holds: `sending` with a claim lease, and the
/// head only with the counted attempt.
async fn assert_claimed(db: &DatabaseConnection, c: &ClaimedSend, head_attempts: i32) {
    for item in &c.items {
        let row = delivery_state(db, item.delivery).await;
        let attempts = if item.delivery == c.head { head_attempts } else { 0 };
        assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("sending", attempts, true), "{}", item.delivery);
    }
}

#[tokio::test]
async fn a_digest_of_three_held_messages_is_one_send() {
    let Some(s) = setup().await else { return };
    let channel = open_webhook(&s).await;
    quiet_now(&s.db).await;
    let messages = [
        queue_message(&s.db, u(INBOX), u(RUN), false).await,
        queue_message(&s.db, u(INBOX), u(RUN), false).await,
        queue_message(&s.db, u(INBOX), u(RUN), false).await,
    ];
    assert!(claim(&s.queue).await.is_none(), "quiet hours hold and mark the lane");
    // The quiet hours end: pacing allows a send again.
    exec(&s.db, "UPDATE delivery_settings SET quiet_start = NULL, quiet_end = NULL").await;
    exec(&s.db, &format!("UPDATE delivery_channel SET paced_until = NULL WHERE id = '{channel}'")).await;
    let c = claim(&s.queue).await.expect("the digest");
    let digest = c.digest_id.expect("a digest id");
    assert_eq!(c.items.iter().map(|i| i.message.uuid()).collect::<Vec<_>>(), messages, "every member, in seq order");
    assert_eq!((c.head, c.attempts), (c.items[0].delivery, 1));
    assert_claimed(&s.db, &c, 1).await;
    assert!(lane(&s.db, INBOX).await.iter().all(|(_, _, d)| *d == Some(digest)), "one digest id on every member");
    assert_eq!(s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Applied);
    assert_eq!(states(&s.db, INBOX).await, ["sent", "digested", "digested"]);
    assert_eq!(
        scalar_i64(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE claim_expires_at IS NOT NULL").await,
        0,
        "no member keeps a claim lease"
    );
}

#[tokio::test]
async fn a_digest_never_skips_a_delivery_that_is_not_ready() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let _m3 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET not_before = now() + interval '1 hour' WHERE message_id = '{m2}'")).await;
    let c = claim(&s.queue).await.expect("m1");
    assert_eq!((message_of(&c), c.digest_id), (m1, None), "one member is a single send");
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    assert!(claim(&s.queue).await.is_none(), "m3 is not sent before m2");
    assert_eq!(states(&s.db, INBOX).await, ["sent", "pending", "pending"]);
}

#[tokio::test]
async fn a_digest_stops_at_the_first_expired_member() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m3 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    // The head is old, but a redrive gave it a fresh age. The second member is past the age limit.
    age_message(&s.db, m1, "200 hours").await;
    age_message(&s.db, m2, "200 hours").await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET redriven_at = now() WHERE message_id = '{m1}'")).await;
    let c = claim(&s.queue).await.expect("the head");
    assert_eq!((message_of(&c), c.digest_id, c.items.len()), (m1, None, 1), "the expired member does not join");
    assert_eq!(s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Applied);
    // The expired member is the next head: its own claim expires it, and the lane goes on.
    assert!(claim(&s.queue).await.is_none());
    let d2 = delivery_of(&s.db, m2).await;
    let row = delivery_state(&s.db, d2).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref(), row.claimed), ("dead", Some("expired"), false));
    assert_eq!(message_of(&claim(&s.queue).await.expect("m3")), m3);
}

#[tokio::test]
async fn a_burst_that_pacing_did_not_hold_goes_out_as_single_messages() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    for m in [m1, m2] {
        let c = claim(&s.queue).await.expect("a single send");
        assert_eq!((message_of(&c), c.digest_id), (m, None));
        s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    }
    assert_eq!(states(&s.db, INBOX).await, ["sent", "sent"]);
}

#[tokio::test]
async fn a_digest_retry_resends_the_same_members_with_the_same_id() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..3 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let first = claim(&s.queue).await.expect("the digest");
    assert_eq!(first.items.len(), 3);
    s.queue.record(&first, &SendResult::Transient("http 503".into())).await.expect("record");
    // Every member waits for the head's back-off, and keeps the digest id.
    assert_eq!(states(&s.db, INBOX).await, ["pending", "pending", "pending"]);
    assert_eq!(
        scalar_i64(&s.db, "SELECT count(DISTINCT not_before) AS n FROM outbox_delivery").await,
        1,
        "the members have the head's not_before"
    );
    assert_eq!(scalar_i64(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE last_error = 'http 503'").await, 3);
    let late = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    exec(&s.db, "UPDATE outbox_delivery SET not_before = now()").await;
    let again = claim(&s.queue).await.expect("the retry");
    assert_eq!(again.digest_id, first.digest_id);
    assert_eq!(deliveries(&again), deliveries(&first), "the same members, the late message not added");
    assert_eq!(again.attempts, 2);
    assert_claimed(&s.db, &again, 2).await;
    let late = delivery_of(&s.db, late).await;
    assert_eq!(delivery_state(&s.db, late).await.state, "pending");
    s.queue.record(&again, &SendResult::Sent { provider_id: None }).await.expect("record");
    assert_eq!(states(&s.db, INBOX).await, ["sent", "digested", "digested", "pending"]);
    // The late message goes out on its own.
    let next = claim(&s.queue).await.expect("the late message");
    assert_eq!((next.head, next.digest_id), (late, None));
}

#[tokio::test]
async fn a_crash_after_a_digest_send_resends_the_same_members() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..3 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let first = claim(&s.queue).await.expect("the digest");
    assert_eq!(first.items.len(), 3);
    // No record: the claim lease of every member runs out.
    exec(&s.db, "UPDATE outbox_delivery SET claim_expires_at = now() WHERE state = 'sending'").await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    let again = claim(&s.queue).await.expect("the resend");
    assert_eq!((again.digest_id, deliveries(&again)), (first.digest_id, deliveries(&first)));
    assert_claimed(&s.db, &again, 2).await;
    assert_eq!(s.queue.record(&first, &SendResult::Sent { provider_id: None }).await.expect("record"), Recorded::Superseded);
}

/// F7: a held head that crashed in a single send goes out again, alone, with the same message id:
/// it never joins a digest, so the receiver does not get it twice under two ids.
#[tokio::test]
async fn a_crashed_held_single_send_goes_out_alone_again() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    let first = claim(&s.queue).await.expect("m1 alone");
    assert_eq!((message_of(&first), first.digest_id), (m1, None));
    exec(&s.db, "UPDATE outbox_delivery SET claim_expires_at = now() WHERE state = 'sending'").await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    let again = claim(&s.queue).await.expect("m1 again");
    assert_eq!((message_of(&again), again.digest_id, again.attempts), (m1, None, 2));
    s.queue.record(&again, &SendResult::Sent { provider_id: None }).await.expect("record");
    // The two held messages after it form a digest.
    let digest = claim(&s.queue).await.expect("the digest of the rest");
    assert_eq!(digest.items.len(), 2);
    assert!(digest.digest_id.is_some());
}

/// F3: a released digest gives every member back. No member keeps `sending`, and the next claim
/// sends the same digest.
#[tokio::test]
async fn a_released_digest_returns_every_member() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..3 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let c = claim(&s.queue).await.expect("the digest");
    assert_eq!(c.items.len(), 3);
    assert_eq!(s.queue.release(&c).await.expect("release"), Recorded::Applied);
    for d in deliveries(&c) {
        let row = delivery_state(&s.db, d).await;
        assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("pending", 0, false), "{d}");
    }
    let again = claim(&s.queue).await.expect("claimed again at once");
    assert_eq!((again.digest_id, deliveries(&again), again.attempts), (c.digest_id, deliveries(&c), 1));
    assert_eq!(s.queue.release(&c).await.expect("release"), Recorded::Superseded, "the old claim token");
    assert_claimed(&s.db, &again, 1).await;
}

/// Spec 5.5: a channel fault gives every member back, with the attempt of the head; a permanent
/// error makes every member dead.
#[tokio::test]
async fn a_digest_fault_and_a_permanent_error_move_every_member() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..3 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let c = claim(&s.queue).await.expect("the digest");
    let fault = SendResult::ChannelFault {
        reason: FaultReason::Auth,
        host_wide: false,
        detail: "HTTP 401".into(),
    };
    s.queue.record(&c, &fault).await.expect("record");
    for d in deliveries(&c) {
        let row = delivery_state(&s.db, d).await;
        assert_eq!((row.state.as_str(), row.attempts, row.claimed), ("pending", 0, false), "{d}");
    }
    exec(&s.db, "UPDATE delivery_channel SET fault_until = NULL").await;
    let again = claim(&s.queue).await.expect("the same digest");
    assert_eq!((again.digest_id, deliveries(&again)), (c.digest_id, deliveries(&c)));
    s.queue.record(&again, &SendResult::Permanent("HTTP 400".into())).await.expect("record");
    assert_eq!(states(&s.db, INBOX).await, ["dead", "dead", "dead"]);
    assert_eq!(
        scalar_i64(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE last_error = 'HTTP 400' AND claim_expires_at IS NULL").await,
        3
    );
}

/// F8: the head of a digest expires; the members that are left go out with the same digest id.
#[tokio::test]
async fn an_expired_digest_head_leaves_the_members_with_the_same_id() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    for _ in 0..2 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let c = claim(&s.queue).await.expect("the digest");
    s.queue.record(&c, &SendResult::Transient("http 503".into())).await.expect("record");
    age_message(&s.db, m1, "169 hours").await;
    exec(&s.db, "UPDATE outbox_delivery SET not_before = now()").await;
    assert!(claim(&s.queue).await.is_none(), "the claim expires the head");
    let again = claim(&s.queue).await.expect("the rest of the digest");
    assert_eq!(again.digest_id, c.digest_id);
    assert_eq!(deliveries(&again), deliveries(&c)[1..]);
    assert_eq!(states(&s.db, INBOX).await, ["dead", "sending", "sending"]);
}

#[tokio::test]
async fn a_digest_counts_once_against_the_rate_limit() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    exec(&s.db, "UPDATE delivery_channel SET rate_limit_per_hour = 2").await;
    for _ in 0..5 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let digest = claim(&s.queue).await.expect("the digest");
    assert_eq!(digest.items.len(), 5);
    s.queue.record(&digest, &SendResult::Sent { provider_id: None }).await.expect("record");
    let single = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let c = claim(&s.queue).await.expect("one send of 2 in the hour");
    assert_eq!((message_of(&c), c.digest_id), (single, None));
    s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    let third = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    assert!(claim(&s.queue).await.is_none(), "two sends in the hour");
    assert!(held(&s.db, delivery_of(&s.db, third).await).await);
}

#[tokio::test]
async fn digests_are_per_lane() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..2 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
        queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    }
    hold_all(&s.db).await;
    let mut ids = HashSet::new();
    for _ in 0..2 {
        let c = claim(&s.queue).await.expect("a digest");
        assert_eq!(c.items.len(), 2);
        let inboxes: HashSet<Uuid> = c.items.iter().map(|i| i.inbox.uuid()).collect();
        assert_eq!(inboxes.len(), 1, "one lane per digest");
        ids.insert(c.digest_id.expect("a digest id"));
        s.queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    }
    assert_eq!(ids.len(), 2, "no shared digest id");
    assert_eq!(states(&s.db, INBOX).await, ["sent", "digested"]);
    assert_eq!(states(&s.db, INBOX_B).await, ["sent", "digested"]);
}

/// `digest_max_items` bounds a digest; the rest waits for the next claim.
#[tokio::test]
async fn a_digest_holds_at_most_digest_max_items() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..4 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let queue = PgDeliveryQueue::new(s.db.clone(), QueueSettings { digest_max_items: 3, ..settings(100) }, tz());
    let c = claim(&queue).await.expect("the digest");
    assert_eq!(c.items.len(), 3);
    queue.record(&c, &SendResult::Sent { provider_id: None }).await.expect("record");
    let rest = claim(&queue).await.expect("the fourth");
    assert_eq!((rest.items.len(), rest.digest_id), (1, None));
}

// --- Final review of PR 2 ---

/// I1: the hold marks only the rows that are ready at that time. Messages that are queued while
/// the hint holds the channel are marked when the hint ends, so they join the digest.
#[tokio::test]
async fn messages_queued_during_a_hold_join_the_digest_after_the_hint() {
    let Some(s) = setup().await else { return };
    let channel = open_webhook(&s).await;
    quiet_now(&s.db).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    assert!(claim(&s.queue).await.is_none(), "quiet hours hold and mark m1");
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m3 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    assert!(!held(&s.db, delivery_of(&s.db, m2).await).await, "m2 is queued after the hold");
    // The quiet hours end. The hint stays set, but it is in the past.
    exec(&s.db, "UPDATE delivery_settings SET quiet_start = NULL, quiet_end = NULL").await;
    exec(&s.db, &format!("UPDATE delivery_channel SET paced_until = now() - interval '1 second' WHERE id = '{channel}'")).await;
    let c = claim(&s.queue).await.expect("the digest");
    assert!(c.digest_id.is_some(), "one digest, not a single send");
    assert_eq!(c.items.iter().map(|i| i.message.uuid()).collect::<Vec<_>>(), [m1, m2, m3]);
    assert_eq!(paced_until(&s.db, channel).await, None, "the claim clears the hint");
}

/// N2: a follower with a counted attempt went out alone once, so it never joins a digest.
#[tokio::test]
async fn a_follower_with_a_counted_attempt_does_not_join_a_digest() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    let m1 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    let m2 = queue_message(&s.db, u(INBOX), u(RUN), false).await;
    queue_message(&s.db, u(INBOX), u(RUN), false).await;
    hold_all(&s.db).await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET attempts = 1 WHERE message_id = '{m2}'")).await;
    let c = claim(&s.queue).await.expect("m1");
    assert_eq!((message_of(&c), c.digest_id), (m1, None), "m2 stops the digest");
}

/// T21-5: a digest in flight counts as one send for another lane of the channel.
#[tokio::test]
async fn a_digest_in_flight_counts_once_for_another_lane() {
    let Some(s) = setup().await else { return };
    webhook(&s).await;
    for _ in 0..5 {
        let m = queue_message(&s.db, u(INBOX), u(RUN), false).await;
        mark_sent(&s.db, m, "1 minute").await;
    }
    for _ in 0..6 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let digest = claim(&s.queue).await.expect("the digest");
    assert_eq!(digest.items.len(), 6);
    let other = queue_message(&s.db, u(INBOX_B), u(RUN_B), false).await;
    let c = claim(&s.queue).await.expect("5 sent and 1 in flight are below the limit of 10");
    assert_eq!(message_of(&c), other);
}

/// N1: a digest release (head, then members) and `DeleteChannel` lock the rows in the same order,
/// so they do not deadlock. The transaction below runs the statements of `release` by hand, so the
/// test can stop between the head and the members.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_digest_release_and_a_channel_delete_do_not_deadlock() {
    let Some(s) = setup().await else { return };
    open_webhook(&s).await;
    for _ in 0..2 {
        queue_message(&s.db, u(INBOX), u(RUN), false).await;
    }
    hold_all(&s.db).await;
    let c = claim(&s.queue).await.expect("the digest");
    let digest = c.digest_id.expect("a digest id");
    // A sequential scan reads the rows in physical order, not in `seq` order. Make the new
    // connections use one, and put the head row after the member row.
    exec(
        &s.db,
        "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET enable_indexscan = off', current_database()); \
         EXECUTE format('ALTER DATABASE %I SET enable_indexonlyscan = off', current_database()); \
         EXECUTE format('ALTER DATABASE %I SET enable_bitmapscan = off', current_database()); END $$",
    )
    .await;
    exec(&s.db, &format!("UPDATE outbox_delivery SET held = held WHERE id = '{}'", c.head)).await;
    let release = connect(&s.url).await;
    let tx = release.begin().await.expect("begin");
    tx.execute_unprepared(&format!(
        "UPDATE outbox_delivery SET state = 'pending', attempts = attempts - 1, claim_expires_at = NULL WHERE id = '{}'",
        c.head
    ))
    .await
    .expect("the head");
    let store = PgDeliveryStore::new(connect(&s.url).await);
    let delete = tokio::spawn(async move { store.delete_channel(u(ORG), &PrincipalId::from_uuid(u(PRINCIPAL)), ChannelKind::Webhook).await });
    // Wait until the delete waits for a row lock.
    let mut waits = false;
    for _ in 0..500 {
        if scalar_i64(&s.db, "SELECT count(*) AS n FROM pg_stat_activity WHERE wait_event_type = 'Lock'").await > 0 {
            waits = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(waits, "the delete waits for the head");
    let members = tx
        .execute_unprepared(&format!(
            "UPDATE outbox_delivery SET state = 'pending', claim_expires_at = NULL WHERE state = 'sending' AND id IN \
             (SELECT id FROM outbox_delivery WHERE digest_id = '{digest}' AND id <> '{}' AND state = 'sending' ORDER BY seq FOR UPDATE)",
            c.head
        ))
        .await;
    assert!(members.is_ok(), "the release of the members: {members:?}");
    tx.commit().await.expect("commit");
    let deleted = tokio::time::timeout(Duration::from_secs(10), delete).await.expect("the delete ends").expect("join");
    assert!(deleted.expect("the delete"), "the channel existed");
    assert_eq!(states(&s.db, INBOX).await, ["dead", "dead"]);
}

/// The pacing count runs under the channel lock on every claim. With a large `pending` backlog on
/// the channel, its plan must not read the lane index (every non-final row of the channel). It must
/// reach the `sending` rows through the partial index of m0010 (SMA-792). The test runs `EXPLAIN`
/// on the text of `PACING_COUNTS_SQL`, with the two parameters set to literals.
#[tokio::test]
async fn the_pacing_count_reads_sending_rows_by_their_own_index() {
    use paigasus_agent_host::adapters::persistence::delivery_queue::PACING_COUNTS_SQL;

    let Some(s) = setup().await else {
        eprintln!("skipping delivery_queue_pg: Docker unavailable");
        return;
    };
    let channel = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    s.db.execute_unprepared(&format!(
        "INSERT INTO outbox_message (id, org_id, inbox_id, thread_id, run_id, principal_id, kind, subject, body, payload, pacing_exempt) \
         SELECT gen_random_uuid(), '{org}', '{inbox}', '{thread}', '{run}', '{principal}', 'message', 'subj', 'body', '{{\"kind\":\"message\"}}'::jsonb, false \
         FROM generate_series(1, 5000)",
        org = u(ORG),
        inbox = u(INBOX),
        thread = u(THREAD),
        run = u(RUN),
        principal = u(PRINCIPAL),
    ))
    .await
    .expect("insert 5000 messages");
    s.db.execute_unprepared(&format!(
        "INSERT INTO outbox_delivery (message_id, channel_id, inbox_id, exempt, seq) \
         SELECT m.id, '{channel}', m.inbox_id, false, m.seq FROM outbox_message m"
    ))
    .await
    .expect("insert 5000 pending deliveries");
    let done =
        s.db.execute_unprepared(&format!(
            "UPDATE outbox_delivery SET state = 'sending', claim_expires_at = now() + interval '1 hour' \
             WHERE id = (SELECT id FROM outbox_delivery WHERE channel_id = '{channel}' ORDER BY seq LIMIT 1)"
        ))
        .await
        .expect("one delivery goes to sending");
    assert_eq!(done.rows_affected(), 1);
    s.db.execute_unprepared("ANALYZE outbox_delivery").await.expect("analyze");

    let sql = format!("EXPLAIN {}", PACING_COUNTS_SQL.replace("$1", &format!("'{channel}'")).replace("$2", "false"));
    let rows = s.db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("explain");
    let plan: Vec<String> = rows.iter().map(|r| r.try_get_by_index::<String>(0).expect("a plan line")).collect();
    let plan = plan.join("\n");
    eprintln!("{plan}");
    assert!(!plan.contains("outbox_delivery_lane_idx"), "the plan must not read the lane index:\n{plan}");
    assert!(plan.contains("outbox_delivery_sending_idx"), "the plan must use the sending index:\n{plan}");
}
