// SPDX-License-Identifier: Apache-2.0

//! The run commit writes the outbox messages and deliveries in its own transaction, and records
//! `run.report`, against a real Postgres.

mod support;

use std::sync::Arc;
use std::time::Duration;

use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host_core::claim::{Claim, ClaimConfig};
use paigasus_agent_host_core::ids::{InboxId, OutboxMessageId};
use paigasus_agent_host_core::lease::LeaseHandle;
use paigasus_agent_host_core::outbox::QueuedMessage;
use paigasus_agent_host_core::ports::LeaseRepository;
use paigasus_agent_host_core::run::{CommitError, RunClass, RunUsage};
use paigasus_observability::names;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use support::commit::{committer, completed_record, inbox_scope};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{counter, expire, insert_pending_event};
use support::outbox::insert_channel;
use support::{scalar_bool, scalar_i64};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(30);
const HB_TIMEOUT: Duration = Duration::from_secs(5);
const ORG: u128 = 1;
const INBOX: u128 = 2;
const AGENT: u128 = 3;
const PRINCIPAL: u128 = 4;

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

/// One test: a migrated database, one inbox, one claimed event and a committer.
struct Setup {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    handle: LeaseHandle,
    claim: Claim,
    committer: Arc<PgRunCommitter>,
}

async fn setup() -> Option<Setup> {
    let (node, _url, db) = migrated_postgres().await?;
    insert_inbox(&db, u(ORG), u(INBOX), u(AGENT), u(PRINCIPAL)).await;
    insert_pending_event(&db, u(INBOX), u(10), 20).await;
    let store = PgLeaseStore::new(db.clone(), HB_TIMEOUT);
    let mut handle = store.acquire(&InboxId::new(u(ORG), u(INBOX)), "w1", TTL).await.expect("acquire").expect("some");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    let claim = store.claim_events(&mut handle, &cfg).await.expect("claim").expect("some");
    let committer = committer(&db);
    Some(Setup {
        _node: node,
        db,
        handle,
        claim,
        committer,
    })
}

fn message(n: u128, subject: Option<&str>, body: &str) -> QueuedMessage {
    QueuedMessage {
        id: OutboxMessageId::from_uuid(u(1000 + n)),
        subject: subject.map(str::to_owned),
        body: body.to_owned(),
        queued_at: jiff::Timestamp::now(),
    }
}

/// Every counter of the recorder as (name, value of the `report` label or empty, count).
fn snapshot(recorder: &DebuggingRecorder) -> Vec<(String, String, u64)> {
    recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, v)| {
            let DebugValue::Counter(n) = v else { return None };
            let label = key.key().labels().find(|l| l.key() == "report").map(|l| l.value().to_owned()).unwrap_or_default();
            Some((key.key().name().to_owned(), label, n))
        })
        .collect()
}

async fn n(db: &DatabaseConnection, sql: &str) -> i64 {
    scalar_i64(db, sql).await
}

async fn text(db: &DatabaseConnection, sql: &str) -> Option<String> {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<Option<String>>("", "s")
        .expect("text column named s")
}

async fn both_channels(s: &Setup) {
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", true).await;
}

async fn record_of(s: &Setup) -> paigasus_agent_host_core::run::RunRecord {
    completed_record(&s.claim, inbox_scope(&s.db, &InboxId::new(u(ORG), u(INBOX))).await)
}

#[tokio::test]
async fn a_completed_run_with_two_messages_writes_rows_and_report_message() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, Some("first"), "body one"), message(2, None, "body two")];
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message WHERE run_id = (SELECT id FROM run)").await, 2);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery WHERE state = 'pending'").await, 4);
    assert_eq!(text(&s.db, "SELECT report AS s FROM run").await.as_deref(), Some("message"));
    assert!(
        scalar_bool(
            &s.db,
            "SELECT (SELECT seq FROM outbox_message WHERE body = 'body two') > (SELECT seq FROM outbox_message WHERE body = 'body one') AS v"
        )
        .await
    );
    // Every delivery copies seq, inbox_id and exempt of its message.
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM outbox_delivery d JOIN outbox_message m ON m.id = d.message_id \
             WHERE d.seq = m.seq AND d.inbox_id = m.inbox_id AND d.exempt = m.pacing_exempt AND NOT d.exempt"
        )
        .await,
        4
    );
    assert_eq!(
        n(
            &s.db,
            &format!(
                "SELECT count(*) AS n FROM outbox_message m JOIN run r ON r.id = m.run_id \
                 WHERE m.thread_id = r.thread_id AND m.kind = 'message' AND m.org_id = '{}' AND m.principal_id = '{}' AND m.inbox_id = '{}'",
                u(ORG),
                u(PRINCIPAL),
                u(INBOX)
            )
        )
        .await,
        2
    );
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM outbox_message WHERE body = 'body one' AND payload = '{\"kind\":\"message\",\"subject\":\"first\",\"body\":\"body one\"}'::jsonb"
        )
        .await,
        1
    );
    // A snapshot drains the counters: take one, and read every series from it.
    let series = snapshot(&recorder);
    assert_eq!(series.iter().filter(|(k, _, _)| k == names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL).map(|s| s.2).sum::<u64>(), 2);
    assert_eq!(series.iter().filter(|(k, _, _)| k == names::AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL).map(|s| s.2).sum::<u64>(), 0);
    assert!(series.iter().any(|(k, l, v)| k == names::AGENT_HOST_RUN_REPORTS_TOTAL && l == "message" && *v == 1), "{series:?}");
}

#[tokio::test]
async fn a_run_with_no_message_is_silent() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let record = record_of(&s).await;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(text(&s.db, "SELECT report AS s FROM run").await.as_deref(), Some("silent"));
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 0);
    assert_eq!(counter(&recorder, names::AGENT_HOST_RUN_REPORTS_TOTAL, Some(("report", "silent"))), 1);
}

#[tokio::test]
async fn a_stopped_run_writes_its_messages() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.class = RunClass::Stopped {
        output: None,
        reason: "max_turns".into(),
        usage: RunUsage::default(),
    };
    record.outbox = vec![message(1, None, "stopped body")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 1);
    assert_eq!(text(&s.db, "SELECT report AS s FROM run").await.as_deref(), Some("message"));
}

#[tokio::test]
async fn a_deterministic_run_writes_no_outbox_row() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.class = RunClass::Deterministic {
        error: "boom".into(),
        retry: Vec::new(),
        usage: None,
    };
    record.outbox = vec![message(1, None, "never written")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 0);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 0);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM run WHERE report IS NULL AND status = 'failed'").await, 1);
}

#[tokio::test]
async fn a_lease_lost_commit_writes_no_outbox_row() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, None, "lost")];
    expire(&s.db, u(INBOX)).await;
    let res = s.committer.commit_record(&mut s.handle, record).await;
    assert_eq!(res, Err(CommitError::LeaseLost));
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 0);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 0);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM run WHERE report IS NULL AND status = 'running'").await, 1);
}

#[tokio::test]
async fn only_enabled_channels_get_a_delivery() {
    let Some(mut s) = setup().await else { return };
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", false).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, None, "one"), message(2, None, "two")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 2);
    assert_eq!(
        n(
            &s.db,
            "SELECT count(*) AS n FROM outbox_delivery d JOIN delivery_channel c ON c.id = d.channel_id WHERE c.kind = 'webhook'"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn a_message_with_no_enabled_channel_stays_undeliverable() {
    let Some(mut s) = setup().await else { return };
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", false).await;
    insert_channel(&s.db, u(ORG), u(PRINCIPAL), "email", false).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, None, "nobody")];
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_message").await, 1);
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 0);
    assert_eq!(counter(&recorder, names::AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL, None), 1);
}

#[tokio::test]
async fn nul_in_a_message_is_replaced() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, Some("s\0t"), "a\0b")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(text(&s.db, "SELECT body AS s FROM outbox_message").await.as_deref(), Some("a\u{FFFD}b"));
    assert_eq!(text(&s.db, "SELECT subject AS s FROM outbox_message").await.as_deref(), Some("s\u{FFFD}t"));
    assert_eq!(text(&s.db, "SELECT payload->>'body' AS s FROM outbox_message").await.as_deref(), Some("a\u{FFFD}b"));
}

#[tokio::test]
async fn a_send_message_message_is_never_exempt() {
    let Some(mut s) = setup().await else { return };
    both_channels(&s).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, None, "plain")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert!(!scalar_bool(&s.db, "SELECT bool_or(pacing_exempt) AS v FROM outbox_message").await);
    assert!(!scalar_bool(&s.db, "SELECT bool_or(exempt) AS v FROM outbox_delivery").await);
}

#[tokio::test]
async fn a_channel_of_another_principal_or_another_org_gets_no_delivery() {
    let Some(mut s) = setup().await else { return };
    let own = insert_channel(&s.db, u(ORG), u(PRINCIPAL), "webhook", true).await;
    // Another principal in the same org, and the same principal id in another org.
    insert_channel(&s.db, u(ORG), u(PRINCIPAL + 1), "webhook", true).await;
    insert_channel(&s.db, u(ORG), u(PRINCIPAL + 1), "email", true).await;
    insert_channel(&s.db, u(ORG + 1), u(PRINCIPAL), "webhook", true).await;
    insert_channel(&s.db, u(ORG + 1), u(PRINCIPAL), "email", true).await;
    let mut record = record_of(&s).await;
    record.outbox = vec![message(1, None, "mine")];
    s.committer.commit_record(&mut s.handle, record).await.expect("commit");
    assert_eq!(n(&s.db, "SELECT count(*) AS n FROM outbox_delivery").await, 1);
    assert_eq!(n(&s.db, &format!("SELECT count(*) AS n FROM outbox_delivery WHERE channel_id = '{own}'")).await, 1);
}
