// SPDX-License-Identifier: Apache-2.0

//! The inbox sampler on Postgres (SMA-910 spec §5.3): the lag, the pending count and the
//! archived-pending count of one statement.

mod support;

use std::time::Duration;

use paigasus_agent_host::adapters::persistence::lease_store::{PgInboxSampler, PgLeaseStore};
use paigasus_agent_host::application::inbox_sampler::{InboxSample, InboxSampler, PENDING_CAP};
use paigasus_agent_host_core::ports::LeaseRepository;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::insert_pending_event;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(5);

/// The sampler of the tests: it serves the model `scripted`.
fn sampler_of(db: &DatabaseConnection) -> PgInboxSampler {
    PgInboxSampler::new(db.clone(), std::sync::Arc::new(vec!["scripted".to_owned()]), TIMEOUT)
}

async fn sample(sampler: &PgInboxSampler) -> InboxSample {
    sampler.sample().await.expect("sample")
}

/// An inbox of a new agent (model `scripted`) in `org`. Returns (inbox, agent).
async fn an_inbox(db: &DatabaseConnection, org: Uuid) -> (Uuid, Uuid) {
    let (inbox, agent) = (Uuid::new_v4(), Uuid::new_v4());
    insert_inbox(db, org, inbox, agent, Uuid::new_v4()).await;
    (inbox, agent)
}

async fn set_model(db: &DatabaseConnection, agent: Uuid, model: &str) {
    db.execute_unprepared(&format!("UPDATE agent SET model = '{model}' WHERE id = '{agent}'")).await.expect("set the model");
}

async fn archive(db: &DatabaseConnection, agent: Uuid) {
    db.execute_unprepared(&format!("UPDATE agent SET archived_at = now() WHERE id = '{agent}'")).await.expect("archive");
}

fn assert_lag_near_30(lag: f64) {
    assert!((29.0..120.0).contains(&lag), "the lag of the 30 s event only: {lag}");
}

#[tokio::test]
async fn the_lag_reads_the_oldest_due_event_of_a_served_model() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let org = Uuid::new_v4();
    let (x, _) = an_inbox(&db, org).await;
    let (y, y_agent) = an_inbox(&db, org).await;
    insert_pending_event(&db, x, Uuid::new_v4(), 30).await;
    // X also has an event that is not due yet: it counts as pending, not in the lag.
    db.execute_unprepared(&format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope, received_at, not_before) \
         VALUES (gen_random_uuid(), '{x}', 'urn:test', 'later', 'agents.x', '{{}}'::jsonb, now() - interval '900 seconds', now() + interval '1 hour')"
    ))
    .await
    .expect("insert a later event");
    // Y has an agent with a model that the sampler does not serve: its older event does not count.
    insert_pending_event(&db, y, Uuid::new_v4(), 300).await;
    set_model(&db, y_agent, "other").await;

    let s = sample(&sampler_of(&db)).await;
    assert_lag_near_30(s.lag_secs);
    assert_eq!(s.pending, 2, "both pending events of X, due or not; none of Y");
    assert_eq!(s.archived_pending, 0);

    // A sampler that serves a model with no agent reads 0.
    let idle = PgInboxSampler::new(db.clone(), std::sync::Arc::new(vec!["no-such-model".to_owned()]), TIMEOUT);
    let s = sample(&idle).await;
    assert_eq!((s.lag_secs, s.pending), (0.0, 0));
}

#[tokio::test]
async fn the_lag_counts_from_not_before_when_it_is_later() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let (x, _) = an_inbox(&db, Uuid::new_v4()).await;
    // The event came back after a retry delay: it was received 600 s ago and became due 30 s ago.
    db.execute_unprepared(&format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope, received_at, not_before) \
         VALUES (gen_random_uuid(), '{x}', 'urn:test', 'retried', 'agents.x', '{{}}'::jsonb, now() - interval '600 seconds', now() - interval '30 seconds')"
    ))
    .await
    .expect("insert a retried event");

    let s = sample(&sampler_of(&db)).await;
    assert_lag_near_30(s.lag_secs);
    assert_eq!(s.pending, 1);
}

#[tokio::test]
async fn an_event_in_a_leased_inbox_counts() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let (x, _) = an_inbox(&db, Uuid::new_v4()).await;
    insert_pending_event(&db, x, Uuid::new_v4(), 30).await;
    let store = PgLeaseStore::new(db.clone(), Duration::from_millis(500)).serving_models(std::sync::Arc::new(vec!["scripted".to_owned()]));
    let handle = store.acquire_next("w", Duration::from_secs(30)).await.expect("acquire_next").expect("X is a candidate");
    assert_eq!(handle.inbox().uuid(), x);

    // X is leased, so no worker takes it. Its event is still pending and due, so the backlog shows.
    let s = sample(&sampler_of(&db)).await;
    assert_lag_near_30(s.lag_secs);
    assert_eq!(s.pending, 1);
}

/// The takeable event is 30 s old. An archived agent holds a 300 s old event, and an agent with an
/// unserved model holds a 600 s old one. Neither counts in the lag or the pending count, with the
/// takeable inbox free and with it leased.
#[tokio::test]
async fn archived_and_unbound_inboxes_are_left_out_of_the_lag() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let org = Uuid::new_v4();
    let (x, _) = an_inbox(&db, org).await;
    let (y, y_agent) = an_inbox(&db, org).await;
    let (z, z_agent) = an_inbox(&db, org).await;
    insert_pending_event(&db, x, Uuid::new_v4(), 30).await;
    insert_pending_event(&db, y, Uuid::new_v4(), 300).await;
    insert_pending_event(&db, z, Uuid::new_v4(), 600).await;
    archive(&db, y_agent).await;
    set_model(&db, z_agent, "other").await;
    let sampler = sampler_of(&db);

    let s = sample(&sampler).await;
    assert_lag_near_30(s.lag_secs);
    assert_eq!(s.pending, 1, "the event of X only");
    assert_eq!(s.archived_pending, 1, "the event of the archived Y");

    let store = PgLeaseStore::new(db.clone(), Duration::from_millis(500)).serving_models(std::sync::Arc::new(vec!["scripted".to_owned()]));
    store.acquire_next("w", Duration::from_secs(30)).await.expect("acquire_next").expect("X is a candidate");
    assert!(store.acquire_next("w", Duration::from_secs(30)).await.expect("acquire_next").is_none(), "Y and Z are filtered");
    let s = sample(&sampler).await;
    assert_lag_near_30(s.lag_secs);
    assert_eq!(s.pending, 1, "the event of the leased X only");
}

#[tokio::test]
async fn the_archived_pending_count_reads_the_archived_agents_only() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let org = Uuid::new_v4();
    let (x, _) = an_inbox(&db, org).await;
    let (y, y_agent) = an_inbox(&db, org).await;
    insert_pending_event(&db, x, Uuid::new_v4(), 30).await;
    for age in [300, 200, 100] {
        insert_pending_event(&db, y, Uuid::new_v4(), age).await;
    }
    let done = Uuid::new_v4();
    insert_pending_event(&db, y, done, 400).await;
    db.execute_unprepared(&format!("UPDATE inbox_event SET status = 'done' WHERE id = '{done}'"))
        .await
        .expect("close an event");
    let sampler = sampler_of(&db);

    let s = sample(&sampler).await;
    assert_eq!(s.archived_pending, 0, "no agent is archived");
    assert_eq!(s.pending, 4, "the pending events of X and Y");

    archive(&db, y_agent).await;
    let s = sample(&sampler).await;
    assert_eq!(s.archived_pending, 3, "the three pending events of Y; the done one does not count");
    assert_eq!(s.pending, 1, "the archived Y leaves the pending count");
    assert_lag_near_30(s.lag_secs);
}

#[tokio::test]
async fn the_pending_count_stops_at_the_cap() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let (x, _) = an_inbox(&db, Uuid::new_v4()).await;
    db.execute_unprepared(&format!(
        "INSERT INTO inbox_event (id, inbox_id, source, ce_id, ce_type, envelope) \
         SELECT gen_random_uuid(), '{x}', 'urn:test', g::text, 'agents.x', '{{}}'::jsonb FROM generate_series(1, 100005) g"
    ))
    .await
    .expect("insert the events");

    let s = sample(&sampler_of(&db)).await;
    assert_eq!(PENDING_CAP, 100_001);
    assert_eq!(s.pending, PENDING_CAP, "the count stops at the cap");
}

#[tokio::test]
async fn an_empty_model_list_reads_lag_0_and_the_archived_count() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping inbox_sampler_pg: Docker unavailable");
        return;
    };
    let org = Uuid::new_v4();
    let (x, _) = an_inbox(&db, org).await;
    let (y, y_agent) = an_inbox(&db, org).await;
    insert_pending_event(&db, x, Uuid::new_v4(), 30).await;
    insert_pending_event(&db, y, Uuid::new_v4(), 5).await;
    archive(&db, y_agent).await;

    // A binary that serves no model still reads the archived-pending count.
    let s = sample(&PgInboxSampler::new(db.clone(), std::sync::Arc::new(Vec::new()), TIMEOUT)).await;
    assert_eq!(s.lag_secs, 0.0);
    assert_eq!(s.pending, 0);
    assert_eq!(s.archived_pending, 1);
}
