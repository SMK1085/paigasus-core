// SPDX-License-Identifier: Apache-2.0

//! The outbox dispatcher against a real Postgres queue and a fake channel (SMA-792 spec 5.5):
//! an outage loses nothing and keeps the order, the age rule ends a long outage, a channel fault
//! pauses only its channel, at-least-once after a crash, and no double send while two
//! dispatchers are alive.
//!
//! `make_due` moves the back-off, the channel pause and the claim lease of every row to `now()`
//! between two passes, so days of back-off run in seconds. It never moves a time into the future,
//! so a delivery that never failed keeps its older `not_before`.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::persistence::delivery_queue::{PgDeliveryQueue, QueueSettings};
use paigasus_agent_host::application::outbox_loop::{ChannelSet, Dispatcher, OutboxLoopSettings};
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, PendingCallId};
use paigasus_agent_host_core::outbox::{
    ApprovalRequestPayload, Channel, ChannelKind, ClaimedSend, FaultReason, OutboxKind, OutboxPayload, SealedSecret, SecretError, SendResult, WebhookSecret, WebhookSecrets,
};
use paigasus_agent_host_core::timer::BundledTzResolver;
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::insert_run;
use support::outbox::{delivery_state, insert_channel, queue_message};
use support::{connect, scalar_bool, scalar_i64};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

const ORG: u128 = 1;
const PRINCIPAL: u128 = 4;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// One send that the fake channel saw.
#[derive(Debug, Clone)]
struct Call {
    message: Uuid,
    inbox: Uuid,
    seq: i64,
    secrets: usize,
    result: SendResult,
    /// The messages of the send: one, or the members of a digest.
    messages: Vec<Uuid>,
    digest_id: Option<Uuid>,
    /// The kind and the payload of the head item.
    kind: OutboxKind,
    payload: serde_json::Value,
}

type Answer = Box<dyn Fn(&ClaimedSend) -> SendResult + Send + Sync>;

/// A channel with a behaviour that the test can change, and a log of every call.
struct FakeChannel {
    kind: ChannelKind,
    answer: Mutex<Answer>,
    calls: Mutex<Vec<Call>>,
    /// When set, the next call sends on it and then never ends (a crash before the record).
    hold: Mutex<Option<oneshot::Sender<()>>>,
}

impl FakeChannel {
    fn new(kind: ChannelKind, answer: Answer) -> Arc<Self> {
        Arc::new(FakeChannel {
            kind,
            answer: Mutex::new(answer),
            calls: Mutex::new(Vec::new()),
            hold: Mutex::new(None),
        })
    }
    fn set(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
    /// The seqs of the sends of one inbox that answered `Sent`, in call order.
    fn sent_seqs(&self, inbox: Uuid) -> Vec<i64> {
        self.calls()
            .into_iter()
            .filter(|c| c.inbox == inbox && matches!(c.result, SendResult::Sent { .. }))
            .map(|c| c.seq)
            .collect()
    }
    /// The seqs of every send of one inbox, in call order.
    fn tried_seqs(&self, inbox: Uuid) -> Vec<i64> {
        self.calls().into_iter().filter(|c| c.inbox == inbox).map(|c| c.seq).collect()
    }
}

#[async_trait]
impl Channel for FakeChannel {
    fn kind(&self) -> ChannelKind {
        self.kind
    }
    async fn send(&self, claim: &ClaimedSend, secrets: &[WebhookSecret]) -> SendResult {
        let item = &claim.items[0];
        let hold = self.hold.lock().unwrap().take();
        let result = (self.answer.lock().unwrap())(claim);
        self.calls.lock().unwrap().push(Call {
            message: item.message.uuid(),
            inbox: item.inbox.uuid(),
            seq: item.seq,
            secrets: secrets.len(),
            result: result.clone(),
            messages: claim.items.iter().map(|i| i.message.uuid()).collect(),
            digest_id: claim.digest_id,
            kind: item.kind,
            payload: item.payload.clone(),
        });
        if let Some(tx) = hold {
            let _ = tx.send(());
            std::future::pending::<()>().await;
        }
        result
    }
}

/// Opens every sealed secret as its own bytes (the test channels hold a dummy secret).
struct OpenAll;

impl WebhookSecrets for OpenAll {
    fn generate(&self) -> Result<WebhookSecret, SecretError> {
        Ok(WebhookSecret::new(vec![1; 32]))
    }
    fn seal(&self, _channel: Uuid, _secret: &WebhookSecret) -> Result<SealedSecret, SecretError> {
        Err(SecretError::NoKey)
    }
    fn open(&self, _channel: Uuid, sealed: &[u8]) -> Result<WebhookSecret, SecretError> {
        Ok(WebhookSecret::new(sealed.to_vec()))
    }
}

fn sent() -> Answer {
    Box::new(|_| SendResult::Sent { provider_id: None })
}

fn transient() -> Answer {
    Box::new(|_| SendResult::Transient("http 503".into()))
}

fn queue_settings() -> QueueSettings {
    QueueSettings {
        claim_ttl: Duration::from_secs(120),
        max_age: Duration::from_secs(168 * 3600),
        backoff_base: Duration::from_secs(30),
        retention_days: 30,
        batch: 100,
        exempt_rate_limit_per_hour: 30,
        digest_max_items: 50,
    }
}

fn dispatcher(db: &DatabaseConnection, webhook: Option<&Arc<FakeChannel>>, email: Option<&Arc<FakeChannel>>) -> Dispatcher {
    dispatcher_with(db, webhook, email, queue_settings())
}

fn dispatcher_with(db: &DatabaseConnection, webhook: Option<&Arc<FakeChannel>>, email: Option<&Arc<FakeChannel>>, queue: QueueSettings) -> Dispatcher {
    let channels = ChannelSet {
        webhook: webhook.map(|c| c.clone() as Arc<dyn Channel>),
        email: email.map(|c| c.clone() as Arc<dyn Channel>),
    };
    let settings = OutboxLoopSettings {
        poll_interval: Duration::from_secs(1),
        concurrency: 8,
        send_timeout: Duration::from_secs(5),
        fault_backoff_base: Duration::from_secs(30),
        housekeeping_batch: 100,
        claim_ttl: queue.claim_ttl,
    };
    Dispatcher::new(
        Arc::new(PgDeliveryQueue::new(db.clone(), queue, Arc::new(BundledTzResolver::new()))),
        channels,
        Some(Arc::new(OpenAll)),
        settings,
    )
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.expect(sql);
}

/// Make every back-off, channel pause and claim lease due now. A time in the past stays.
async fn make_due(db: &DatabaseConnection) {
    exec(db, "UPDATE outbox_delivery SET not_before = least(not_before, now()) WHERE state = 'pending'").await;
    exec(db, "UPDATE outbox_delivery SET claim_expires_at = least(claim_expires_at, now()) WHERE state = 'sending'").await;
    exec(db, "UPDATE delivery_channel SET fault_until = least(fault_until, now()) WHERE fault_until IS NOT NULL").await;
}

/// Move every message `interval` into the past: the simulated clock moves on.
async fn age_all(db: &DatabaseConnection, interval: &str) {
    exec(db, &format!("UPDATE outbox_message SET created_at = created_at - interval '{interval}'")).await;
}

/// `(state, count)` of every delivery, sorted by state.
async fn state_counts(db: &DatabaseConnection) -> Vec<(String, i64)> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT state, count(*) AS n FROM outbox_delivery GROUP BY state ORDER BY state",
    ))
    .await
    .expect("state counts")
    .into_iter()
    .map(|r| (r.try_get("", "state").expect("state"), r.try_get("", "n").expect("n")))
    .collect()
}

/// `(state, count)` of the deliveries of one channel kind, sorted by state.
async fn kind_state_counts(db: &DatabaseConnection, kind: &str) -> Vec<(String, i64)> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        format!(
            "SELECT d.state, count(*) AS n FROM outbox_delivery d JOIN delivery_channel c ON c.id = d.channel_id \
             WHERE c.kind = '{kind}' GROUP BY d.state ORDER BY d.state"
        ),
    ))
    .await
    .expect("state counts")
    .into_iter()
    .map(|r| (r.try_get("", "state").expect("state"), r.try_get("", "n").expect("n")))
    .collect()
}

/// The one delivery of a message on a channel.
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

/// Add an inbox of the principal with a running run. Returns `(inbox, run)`.
async fn add_inbox(db: &DatabaseConnection, principal: Uuid, n: u128) -> (Uuid, Uuid) {
    let (inbox, agent, run, thread) = (u(0x100 + n), u(0x200 + n), u(0x300 + n), u(0x400 + n));
    insert_inbox(db, u(ORG), inbox, agent, principal).await;
    insert_run(db, inbox, run, thread, 1).await;
    (inbox, run)
}

/// The sum of the counter `name` over the series that carry every label of `labels`, from one
/// snapshot (a snapshot drains the counters).
fn counters(recorder: &DebuggingRecorder, name: &str, wants: &[&[(&str, &str)]]) -> Vec<u64> {
    let named: Vec<(&str, &[(&str, &str)])> = wants.iter().map(|labels| (name, *labels)).collect();
    named_counters(recorder, &named)
}

/// As [`counters`], with a name per series, from one snapshot.
fn named_counters(recorder: &DebuggingRecorder, wants: &[(&str, &[(&str, &str)])]) -> Vec<u64> {
    let snapshot = recorder.snapshotter().snapshot().into_vec();
    wants
        .iter()
        .map(|(name, labels)| {
            snapshot
                .iter()
                .filter_map(|(key, _, _, v)| {
                    let DebugValue::Counter(n) = v else { return None };
                    let key = key.key();
                    (key.name() == *name && labels.iter().all(|(k, want)| key.labels().any(|l| l.key() == *k && l.value() == *want))).then_some(*n)
                })
                .sum()
        })
        .collect()
}

fn is_sorted(seqs: &[i64]) -> bool {
    seqs.windows(2).all(|w| w[0] <= w[1])
}

#[tokio::test]
async fn a_two_day_outage_loses_nothing_and_keeps_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    // F1: 12 sends in one real hour. This test is about order and outage, not the rate limit.
    exec(&db, "UPDATE delivery_channel SET rate_limit_per_hour = 120").await;
    let mut inboxes = Vec::new();
    for n in 0..3 {
        inboxes.push(add_inbox(&db, u(PRINCIPAL), n).await);
    }
    // Interleave the inboxes, so the seqs of one inbox are not adjacent.
    for _ in 0..4 {
        for (inbox, run) in &inboxes {
            queue_message(&db, *inbox, *run, false).await;
        }
    }
    let channel = FakeChannel::new(ChannelKind::Webhook, transient());
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    // One pass is one simulated hour. The channel fails for 48 hours, then recovers.
    let mut hours = 0;
    while state_counts(&db).await != [("sent".to_string(), 12)] {
        assert!(hours < 200, "not done after {hours} passes: {:?}", state_counts(&db).await);
        d.run_pass(&rx).await;
        if hours < 48 {
            assert!(channel.calls().iter().all(|c| !matches!(c.result, SendResult::Sent { .. })));
            let states = state_counts(&db).await;
            assert_eq!(states, [("pending".to_string(), 12)], "nothing is lost or dead during the outage");
        }
        age_all(&db, "1 hour").await;
        hours += 1;
        if hours == 48 {
            channel.set(sent());
        }
        make_due(&db).await;
    }
    assert!(channel.calls().len() > 40, "{} calls: more attempts than a count limit allows", channel.calls().len());
    for (inbox, _) in &inboxes {
        let sent = channel.sent_seqs(*inbox);
        assert_eq!(sent.len(), 4);
        assert!(is_sorted(&sent), "inbox {inbox} sent out of order: {sent:?}");
        let tried = channel.tried_seqs(*inbox);
        assert!(is_sorted(&tried), "a later message of inbox {inbox} was tried before an earlier one was done: {tried:?}");
    }
}

/// Final review I2: the outage with pacing on (the default limit of 10 sends an hour). One pass
/// claims one send per channel, so a pass is 5 simulated minutes: 12 passes an hour reach the
/// limit. The time moves by SQL: every stored time, the hint included, moves 5 minutes into the
/// past after each pass. A hint therefore ends when the oldest send leaves the hour, and the claim
/// then marks the messages that were queued during the hold (final review I1).
#[tokio::test]
async fn an_outage_with_the_default_rate_limit_loses_nothing_and_keeps_order() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    assert_eq!(scalar_i64(&db, "SELECT rate_limit_per_hour::bigint AS n FROM delivery_channel").await, 10, "the default limit");
    let mut inboxes = Vec::new();
    for n in 0..3 {
        inboxes.push(add_inbox(&db, u(PRINCIPAL), n).await);
    }
    let mut queued: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    // Interleave the inboxes, so the seqs of one inbox are not adjacent.
    for _ in 0..15 {
        for (inbox, run) in &inboxes {
            queued.entry(*inbox).or_default().push(queue_message(&db, *inbox, *run, false).await);
        }
    }
    let channel = FakeChannel::new(ChannelKind::Webhook, transient());
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    let not_final = "SELECT count(*) AS n FROM outbox_delivery WHERE state IN ('pending', 'sending')";
    let mut late = Vec::new();
    let mut passes = 0;
    while scalar_i64(&db, not_final).await > 0 {
        assert!(passes < 400, "not done after {passes} passes: {:?}", state_counts(&db).await);
        d.run_pass(&rx).await;
        if passes < 24 {
            assert!(channel.calls().iter().all(|c| !matches!(c.result, SendResult::Sent { .. })));
            assert_eq!(scalar_i64(&db, not_final).await, 45, "nothing is lost or dead during the outage");
        }
        passes += 1;
        if passes == 24 {
            channel.set(sent());
        }
        // Queue more messages once, during the first hold.
        let holding = scalar_i64(&db, "SELECT count(*) AS n FROM delivery_channel WHERE paced_until > now()").await > 0;
        if holding && late.is_empty() {
            for (inbox, run) in &inboxes {
                let m = queue_message(&db, *inbox, *run, false).await;
                queued.entry(*inbox).or_default().push(m);
                late.push(m);
            }
        }
        age_all(&db, "5 minutes").await;
        exec(&db, "UPDATE outbox_delivery SET sent_at = sent_at - interval '5 minutes' WHERE sent_at IS NOT NULL").await;
        exec(&db, "UPDATE delivery_channel SET paced_until = paced_until - interval '5 minutes' WHERE paced_until IS NOT NULL").await;
        make_due(&db).await;
    }
    assert!(!late.is_empty(), "pacing held the channel");
    let calls = channel.calls();
    let sent: Vec<&Call> = calls.iter().filter(|c| matches!(c.result, SendResult::Sent { .. })).collect();
    let mut seen: HashMap<Uuid, usize> = HashMap::new();
    for m in sent.iter().flat_map(|c| &c.messages) {
        *seen.entry(*m).or_default() += 1;
    }
    assert_eq!(seen.len(), 48, "every message is sent");
    assert!(seen.values().all(|n| *n == 1), "a message was sent twice: {seen:?}");
    for (inbox, _) in &inboxes {
        let order: Vec<Uuid> = sent.iter().filter(|c| c.inbox == *inbox).flat_map(|c| c.messages.clone()).collect();
        assert_eq!(&order, &queued[inbox], "inbox {inbox} sent out of seq order");
    }
    let states: Vec<String> = state_counts(&db).await.into_iter().map(|(state, _)| state).collect();
    assert!(states.iter().all(|s| s == "sent" || s == "digested"), "final states: {states:?}");
    assert!(sent.iter().any(|c| c.digest_id.is_some()), "at least one digest");
    for m in &late {
        assert!(
            sent.iter().any(|c| c.digest_id.is_some() && c.messages.contains(m)),
            "the message {m} that was queued during the hold went out in a digest"
        );
    }
}

#[tokio::test]
async fn an_outage_longer_than_max_age_ends_expired() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    for _ in 0..3 {
        queue_message(&db, inbox, run, false).await;
    }
    let channel = FakeChannel::new(ChannelKind::Webhook, transient());
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut passes = 0;
    while state_counts(&db).await != [("dead".to_string(), 3)] {
        assert!(passes < 30, "not done: {:?}", state_counts(&db).await);
        d.run_pass(&rx).await;
        age_all(&db, "24 hours").await;
        make_due(&db).await;
        passes += 1;
    }
    // One more pass reports the expiries since the last housekeeping.
    d.run_pass(&rx).await;
    let last_errors = scalar_i64(&db, "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'dead' AND last_error = 'expired'").await;
    assert_eq!(last_errors, 3);
    assert!(channel.calls().len() >= 7, "the head was retried for 7 days: {}", channel.calls().len());
    let [dead, retry] = counters(
        &recorder,
        names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL,
        &[&[("kind", "webhook"), ("result", "dead")], &[("kind", "webhook"), ("result", "retry")]],
    )[..] else {
        unreachable!()
    };
    assert_eq!(dead, 3, "every expiry counts as dead");
    assert_eq!(usize::try_from(retry).unwrap(), channel.calls().len());
}

#[tokio::test]
async fn a_401_pauses_the_channel_and_keeps_every_delivery_pending() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    let webhook = insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    for _ in 0..3 {
        queue_message(&db, inbox, run, false).await;
    }
    let channel = FakeChannel::new(
        ChannelKind::Webhook,
        Box::new(|_| SendResult::ChannelFault {
            reason: FaultReason::Auth,
            host_wide: false,
            detail: "http 401".into(),
        }),
    );
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    assert_eq!(d.run_pass(&rx).await, 1);
    // The channel is paused: the next pass claims nothing.
    assert_eq!(d.run_pass(&rx).await, 0);
    assert_eq!(channel.calls().len(), 1);
    assert_eq!(state_counts(&db).await, [("pending".to_string(), 3)]);
    assert_eq!(scalar_i64(&db, "SELECT coalesce(sum(attempts), 0)::bigint AS n FROM outbox_delivery").await, 0);
    assert_eq!(
        scalar_i64(&db, &format!("SELECT count(*) AS n FROM delivery_channel WHERE id = '{webhook}' AND fault_until > now()")).await,
        1
    );
    let faults = counters(&recorder, names::AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL, &[&[("kind", "webhook"), ("reason", "auth")], &[]]);
    assert_eq!(faults, [1, 1]);
}

#[tokio::test]
async fn a_400_makes_only_that_delivery_dead() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    let m1 = queue_message(&db, inbox, run, false).await;
    let m2 = queue_message(&db, inbox, run, false).await;
    let m3 = queue_message(&db, inbox, run, false).await;
    let channel = FakeChannel::new(
        ChannelKind::Webhook,
        Box::new(move |c| {
            if c.items[0].message.uuid() == m1 {
                SendResult::Permanent("http 400".into())
            } else {
                SendResult::Sent { provider_id: None }
            }
        }),
    );
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    for _ in 0..5 {
        d.run_pass(&rx).await;
    }
    let row = delivery_state(&db, delivery_of(&db, m1).await).await;
    assert_eq!((row.state.as_str(), row.last_error.as_deref()), ("dead", Some("http 400")));
    for m in [m2, m3] {
        assert_eq!(delivery_state(&db, delivery_of(&db, m).await).await.state, "sent");
    }
    assert_eq!(channel.calls().len(), 3, "a permanent error is not retried");
}

#[tokio::test]
async fn a_channel_outage_does_not_delay_another_channel_of_the_principal() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    insert_channel(&db, u(ORG), u(PRINCIPAL), "email", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    for _ in 0..3 {
        queue_message(&db, inbox, run, false).await;
    }
    let webhook = FakeChannel::new(ChannelKind::Webhook, transient());
    let email = FakeChannel::new(ChannelKind::Email, sent());
    let d = dispatcher(&db, Some(&webhook), Some(&email));
    let (_tx, rx) = watch::channel(());
    // F27: one pass sends one head per channel, so the 3 email deliveries take 3 passes. The
    // webhook channel stays down for the whole test.
    let mut passes = 0;
    tokio::time::timeout(Duration::from_secs(60), async {
        while kind_state_counts(&db, "email").await != [("sent".to_string(), 3)] {
            assert!(passes < 5, "email is not done after {passes} passes");
            d.run_pass(&rx).await;
            make_due(&db).await;
            passes += 1;
        }
    })
    .await
    .expect("the email deliveries are sent in time");
    assert_eq!(kind_state_counts(&db, "webhook").await, [("pending".to_string(), 3)], "the webhook channel never recovered");
    assert!(email.calls().iter().all(|c| c.secrets == 0), "an email send gets no secret");
    assert!(webhook.calls().iter().all(|c| c.secrets == 1));
}

#[tokio::test]
async fn a_crash_between_send_and_record_resends_with_the_same_key() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    let m1 = queue_message(&db, inbox, run, false).await;
    let channel = FakeChannel::new(ChannelKind::Webhook, sent());
    let (held_tx, held_rx) = oneshot::channel();
    *channel.hold.lock().unwrap() = Some(held_tx);
    let a = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    let crashed = tokio::spawn(async move { a.run_pass(&rx).await });
    tokio::time::timeout(Duration::from_secs(30), held_rx).await.expect("A sends").expect("the hold");
    crashed.abort();
    assert!(crashed.await.expect_err("aborted").is_cancelled());
    let d = delivery_of(&db, m1).await;
    assert_eq!(delivery_state(&db, d).await.state, "sending", "A never recorded");
    exec(&db, &format!("UPDATE outbox_delivery SET claim_expires_at = now() - interval '1 second' WHERE id = '{d}'")).await;
    let b = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    assert_eq!(b.run_pass(&rx).await, 1);
    let calls = channel.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|c| c.message == m1), "both sends carry the same message id: {calls:?}");
    let row = delivery_state(&db, d).await;
    assert_eq!((row.state.as_str(), row.attempts), ("sent", 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_dispatchers_never_send_one_delivery_twice_while_alive() {
    let Some((_node, url, db)) = migrated_postgres().await else { return };
    // 10 principals, each with one webhook channel and one inbox of 3 messages.
    for n in 0..10u128 {
        let principal = u(0x900 + n);
        insert_channel(&db, u(ORG), principal, "webhook", true).await;
        let (inbox, run) = add_inbox(&db, principal, n).await;
        for _ in 0..3 {
            queue_message(&db, inbox, run, false).await;
        }
    }
    let channel = FakeChannel::new(ChannelKind::Webhook, sent());
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let d = dispatcher(&connect(&url).await, Some(&channel), None);
        let check = connect(&url).await;
        tasks.push(tokio::spawn(async move {
            let (_tx, rx) = watch::channel(());
            for _ in 0..40 {
                d.run_pass(&rx).await;
                if scalar_i64(&check, "SELECT count(*) AS n FROM outbox_delivery WHERE state <> 'sent'").await == 0 {
                    return;
                }
            }
            panic!("not done after 40 passes");
        }));
    }
    tokio::time::timeout(Duration::from_secs(120), async {
        for t in tasks {
            t.await.expect("a dispatcher");
        }
    })
    .await
    .expect("both dispatchers end");
    let mut seen: HashMap<Uuid, usize> = HashMap::new();
    for c in channel.calls() {
        *seen.entry(c.message).or_default() += 1;
    }
    assert_eq!(seen.len(), 30);
    assert!(seen.values().all(|n| *n == 1), "a message was sent twice: {seen:?}");
    assert_eq!(state_counts(&db).await, [("sent".to_string(), 30)]);
}

/// F2: a paced lane that quiet hours hold does not hide the exempt lane of the same channel.
#[tokio::test]
async fn an_exempt_lane_is_not_blocked_by_a_paced_lane_in_quiet_hours() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    exec(
        &db,
        "UPDATE delivery_settings SET time_zone = 'UTC', quiet_start = (now() AT TIME ZONE 'UTC' - interval '1 hour')::time, \
         quiet_end = (now() AT TIME ZONE 'UTC' + interval '1 hour')::time",
    )
    .await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    let paced = queue_message(&db, inbox, run, false).await;
    let exempt = queue_message(&db, inbox, run, true).await;
    let channel = FakeChannel::new(ChannelKind::Webhook, sent());
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    assert_eq!(d.run_pass(&rx).await, 1, "one send in the pass");
    let calls = channel.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].message, exempt, "the exempt message is sent in the same pass");
    assert_eq!(delivery_state(&db, delivery_of(&db, exempt).await).await.state, "sent");
    let p = delivery_of(&db, paced).await;
    assert_eq!(delivery_state(&db, p).await.state, "pending");
    assert!(scalar_bool(&db, &format!("SELECT held AS v FROM outbox_delivery WHERE id = '{p}'")).await, "the paced message is held");
}

/// The payload of an approval request, as the defer commit writes it. The token is fake.
fn approval_payload(deferral: &str) -> serde_json::Value {
    serde_json::to_value(OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
        pending_call: PendingCallId::from_uuid(Uuid::new_v4()),
        deferral_id: DeferralId::parse(deferral).expect("a deferral id"),
        call_id: CallId::parse("call_1").expect("a call id"),
        tool: "send_mail".into(),
        prompt: "p".into(),
        display_args: "{}".into(),
        display_truncated: false,
        args_hash: ArgsHash::from_bytes([1; 32]),
        expires_at: "2026-12-18T10:00:01Z".parse().expect("a time"),
        approval_url: "https://approve.example.test/approvals/v1.T.M".into(),
        token: "v1.T.M".into(),
        inbox_prn: "prn:pgs:agents::org:inbox/i".into(),
        agent_id: AgentId::new(u(ORG), u(0x200)),
        agent_name: "agent".into(),
    })))
    .expect("the payload as JSON")
}

/// An approval request skips quiet hours: a channel in quiet hours still sends it, with its
/// payload, in the first pass, while a paced message of the same channel is held. It goes through the exempt rate limit: with a limit of one per
/// hour, the second request waits.
#[tokio::test]
async fn an_approval_request_skips_quiet_hours() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    exec(
        &db,
        "UPDATE delivery_settings SET time_zone = 'UTC', quiet_start = (now() AT TIME ZONE 'UTC' - interval '1 hour')::time, \
         quiet_end = (now() AT TIME ZONE 'UTC' + interval '1 hour')::time",
    )
    .await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    // The control: a paced message of the same channel, which the quiet hours hold. It is the
    // oldest, so the pass claims its lane first.
    let paced = queue_message(&db, inbox, run, false).await;
    let first = queue_message(&db, inbox, run, true).await;
    let second = queue_message(&db, inbox, run, true).await;
    for (message, deferral) in [(first, "def-1"), (second, "def-2")] {
        exec(&db, &format!("UPDATE outbox_message SET payload = '{}'::jsonb WHERE id = '{message}'", approval_payload(deferral))).await;
    }
    let channel = FakeChannel::new(ChannelKind::Webhook, sent());
    let d = dispatcher_with(
        &db,
        Some(&channel),
        None,
        QueueSettings {
            exempt_rate_limit_per_hour: 1,
            ..queue_settings()
        },
    );
    let (_tx, rx) = watch::channel(());
    assert_eq!(d.run_pass(&rx).await, 1, "the request is sent in quiet hours");
    let calls = channel.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].message, first);
    assert_eq!(calls[0].kind, OutboxKind::ApprovalRequest);
    assert_eq!(calls[0].payload, approval_payload_of(&db, first).await, "the claim holds the payload");
    let OutboxPayload::ApprovalRequest(p) = serde_json::from_value::<OutboxPayload>(calls[0].payload.clone()).expect("an outbox payload") else {
        panic!("not an approval request");
    };
    assert_eq!(p.deferral_id.as_str(), "def-1");
    assert_eq!(delivery_state(&db, delivery_of(&db, first).await).await.state, "sent");
    let p = delivery_of(&db, paced).await;
    assert_eq!(delivery_state(&db, p).await.state, "pending");
    assert!(
        scalar_bool(&db, &format!("SELECT held AS v FROM outbox_delivery WHERE id = '{p}'")).await,
        "the quiet hours are on: the paced message is held"
    );

    // The exempt rate limit holds the second request.
    assert_eq!(d.run_pass(&rx).await, 0, "the exempt rate limit holds the second request");
    assert_eq!(channel.calls().len(), 1);
    let held = delivery_of(&db, second).await;
    assert_eq!(delivery_state(&db, held).await.state, "pending");
    assert!(
        !scalar_bool(&db, &format!("SELECT held AS v FROM outbox_delivery WHERE id = '{held}'")).await,
        "an exempt delivery is never held for a digest"
    );
}

/// The `payload` column of a message.
async fn approval_payload_of(db: &DatabaseConnection, message: Uuid) -> serde_json::Value {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT payload::text AS p FROM outbox_message WHERE id = '{message}'"),
        ))
        .await
        .expect("query")
        .expect("one message");
    serde_json::from_str(&row.try_get::<String>("", "p").expect("p")).expect("JSON")
}

/// Spec 5.6 and F11: the held messages of a lane go out in one send. The send counts once in
/// `deliveries_total`, and once in `digests_total`.
#[tokio::test]
async fn a_digest_is_one_send_and_counts_once() {
    let Some((_node, _url, db)) = migrated_postgres().await else { return };
    insert_channel(&db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    let (inbox, run) = add_inbox(&db, u(PRINCIPAL), 0).await;
    let mut messages = Vec::new();
    for _ in 0..3 {
        messages.push(queue_message(&db, inbox, run, false).await);
    }
    exec(&db, "UPDATE outbox_delivery SET held = true").await;
    let channel = FakeChannel::new(ChannelKind::Webhook, sent());
    let d = dispatcher(&db, Some(&channel), None);
    let (_tx, rx) = watch::channel(());
    let recorder = DebuggingRecorder::new();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    assert_eq!(d.run_pass(&rx).await, 1, "one send");
    let calls = channel.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].messages, messages, "every held message, in seq order");
    assert!(calls[0].digest_id.is_some());
    assert_eq!(state_counts(&db).await, [("digested".to_string(), 2), ("sent".to_string(), 1)]);
    let got = named_counters(
        &recorder,
        &[
            (names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "webhook"), ("result", "sent")]),
            (names::AGENT_HOST_OUTBOX_DIGESTS_TOTAL, &[("kind", "webhook")]),
        ],
    );
    let [sent, digests] = got[..] else { unreachable!() };
    assert_eq!((sent, digests), (1, 1));
}
