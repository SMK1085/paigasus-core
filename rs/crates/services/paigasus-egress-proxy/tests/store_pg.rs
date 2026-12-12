// SPDX-License-Identifier: Apache-2.0

//! The run predicate and the credential rows of `PgEgressStore`, on a real Postgres with the
//! real agent-host migrations.

mod support;

use paigasus_egress_core::CredentialState;
use paigasus_egress_proxy::store::{EgressStore as _, PgEgressStore, RunQuery};
use sea_orm::ConnectionTrait as _;
use support::schema::{Seed, credential_state, seed_credential, seed_run};
use uuid::Uuid;

fn query(s: &Seed, token: i64, prefix: &str) -> RunQuery {
    RunQuery {
        run_id: s.run,
        inbox_id: s.inbox,
        lease_token: token,
        holder_prefix: prefix.to_owned(),
    }
}

#[tokio::test]
async fn a_running_run_with_a_live_lease_passes() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db);
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_some());
}

#[tokio::test]
async fn the_context_comes_from_inbox_and_agent() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &["api.test", "*.cdn.test"], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db);
    let ctx = store.check_run(&query(&s, 7, "podA/")).await.unwrap().expect("context");
    assert_eq!((ctx.org, ctx.principal, ctx.agent), (s.org, s.principal, s.agent));
    assert_eq!(ctx.egress_domains, vec!["api.test".to_owned(), "*.cdn.test".to_owned()]);
    assert!((chrono::Utc::now() - ctx.started_at).num_seconds().abs() < 120);
}

#[tokio::test]
async fn a_wrong_inbox_id_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db);
    let mut q = query(&s, 7, "podA/");
    q.inbox_id = Uuid::from_u128(77);
    assert!(store.check_run(&q).await.unwrap().is_none());
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_some(), "positive control");
}

#[tokio::test]
async fn a_wrong_run_id_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db);
    let mut q = query(&s, 7, "podA/");
    q.run_id = Uuid::from_u128(78);
    assert!(store.check_run(&q).await.unwrap().is_none());
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_some(), "positive control");
}

#[tokio::test]
async fn a_finished_run_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "succeeded", 7).await;
    assert!(PgEgressStore::new(db).check_run(&query(&s, 7, "podA/")).await.unwrap().is_none());
}

#[tokio::test]
async fn a_wrong_lease_token_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db);
    assert!(store.check_run(&query(&s, 8, "podA/")).await.unwrap().is_none());
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_some(), "positive control");
}

#[tokio::test]
async fn a_run_token_that_differs_from_the_lease_token_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    // The lease holds 7, the run holds 6. The caller presents 7, then 6: each half must fail.
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 6).await;
    let store = PgEgressStore::new(db);
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_none(), "run.lease_token differs");
    assert!(store.check_run(&query(&s, 6, "podA/")).await.unwrap().is_none(), "inbox_lease.token differs");
}

#[tokio::test]
async fn an_expired_lease_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, -5, "running", 7).await;
    assert!(PgEgressStore::new(db).check_run(&query(&s, 7, "podA/")).await.unwrap().is_none());
}

#[tokio::test]
async fn a_released_lease_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db.clone());
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_some(), "positive control");
    // The shape of `RELEASE_SQL`: the expiry moves into the past.
    db.execute_unprepared("UPDATE inbox_lease SET expires_at = clock_timestamp() - interval '1 microsecond', released = true")
        .await
        .unwrap();
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_none());
}

#[tokio::test]
async fn another_holder_prefix_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed_run(&db, &[], "podA/1/0", 7, 60, "running", 7).await;
    let store = PgEgressStore::new(db.clone());
    assert!(store.check_run(&query(&s, 7, "podB/")).await.unwrap().is_none());
    db.execute_unprepared("UPDATE inbox_lease SET holder = 'podA2/1/0'").await.unwrap();
    assert!(store.check_run(&query(&s, 7, "podA/")).await.unwrap().is_none(), "podA2 is not podA");
    assert!(store.check_run(&query(&s, 7, "podA2/")).await.unwrap().is_some(), "positive control");
}

#[tokio::test]
async fn load_credentials_returns_every_state() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let (org, principal) = (Uuid::from_u128(1), Uuid::from_u128(2));
    for (i, st) in ["active", "disabled", "needs_reauthorization", "unreadable"].into_iter().enumerate() {
        seed_credential(&db, 100 + i as u128, (org, principal), st, 3, st, &[&format!("h{i}.test:443")]).await;
    }
    // Another principal's row must not appear.
    seed_credential(&db, 200, (org, Uuid::from_u128(99)), "other", 1, "active", &["x.test:443"]).await;
    let store = PgEgressStore::new(db);
    let mut rows = store.load_credentials(org, principal).await.unwrap();
    rows.sort_by_key(|r| r.id);
    assert_eq!(rows.len(), 4);
    let states: Vec<_> = rows.iter().map(|r| r.state).collect();
    assert_eq!(
        states,
        vec![CredentialState::Active, CredentialState::Disabled, CredentialState::NeedsReauthorization, CredentialState::Unreadable]
    );
    assert_eq!(rows[0].generation, 3);
    assert_eq!(rows[0].key_id, "kid");
    assert_eq!(&rows[0].sealed[..], &[1u8, 2, 3]);
    assert_eq!(rows[0].display_hosts, vec!["h0.test:443".to_owned()]);
    let versions = store.credential_versions(org, principal).await.unwrap();
    assert_eq!(versions.len(), 4);
    assert!(versions.iter().all(|v| v.generation == 3));
}

#[tokio::test]
async fn mark_state_needs_the_seen_generation_and_active() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let (org, principal) = (Uuid::from_u128(1), Uuid::from_u128(2));
    seed_credential(&db, 1, (org, principal), "a", 4, "active", &["a.test:443"]).await;
    seed_credential(&db, 2, (org, principal), "b", 4, "disabled", &["b.test:443"]).await;
    let store = PgEgressStore::new(db.clone());
    // A stale generation changes nothing.
    assert!(!store.mark_state(Uuid::from_u128(1), 3, CredentialState::Unreadable).await.unwrap());
    assert_eq!(credential_state(&db, 1).await.0, "active");
    // A concurrent disable stays disabled.
    assert!(!store.mark_state(Uuid::from_u128(2), 4, CredentialState::Unreadable).await.unwrap());
    assert_eq!(credential_state(&db, 2).await.0, "disabled");
    // Positive control: the seen generation on an active row.
    assert!(store.mark_state(Uuid::from_u128(1), 4, CredentialState::NeedsReauthorization).await.unwrap());
    assert_eq!(credential_state(&db, 1).await, ("needs_reauthorization".to_owned(), "paigasus-egress-proxy".to_owned()));
    // The row is no longer active, so a second write is refused.
    assert!(!store.mark_state(Uuid::from_u128(1), 4, CredentialState::Unreadable).await.unwrap());
}

#[tokio::test]
async fn count_by_state_groups_the_rows() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let (org, principal) = (Uuid::from_u128(1), Uuid::from_u128(2));
    for (i, st) in ["active", "active", "disabled"].into_iter().enumerate() {
        seed_credential(&db, 10 + i as u128, (org, principal), &format!("c{i}"), 1, st, &[&format!("h{i}.test:443")]).await;
    }
    let mut counts = PgEgressStore::new(db).count_by_state().await.unwrap();
    counts.sort_by_key(|(s, _)| s.as_str());
    assert_eq!(counts, vec![(CredentialState::Active, 2), (CredentialState::Disabled, 1)]);
}
