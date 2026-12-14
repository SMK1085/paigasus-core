// SPDX-License-Identifier: Apache-2.0

//! The 30-second re-check (spec §7.3) on a real Postgres with the real agent-host migrations. Each
//! test changes the database as the management API or the worker does, calls `recheck_all` once
//! and reads the route of the run.

mod support;

use std::sync::Arc;

use chrono::{Duration, Utc};
use paigasus_egress_proxy::bindings::Route;
use paigasus_egress_proxy::control::clear_runs_dir;
use paigasus_egress_proxy::registry::{RecheckReport, RegisterRunArgs, RunEntry, RunRegistry, recheck_pool_options};
use paigasus_egress_proxy::store::{EgressStore as _, PgEgressStore, StoreError};
use sea_orm::{ConnectOptions, Database, DatabaseConnection, TransactionTrait as _};
use support::credentials::{plaintext, sealed_for};
use support::schema::{Seed, reseal_credential, seed_run, seed_sealed_credential, sql};
use uuid::Uuid;

/// A run with egress domains `api.test`, `a.cdn.test` and `open.test`; the operator list of
/// `support::test_limits` covers the first two. Holder `podA/1/0`, token 7.
async fn seed(db: &DatabaseConnection) -> Seed {
    seed_run(db, &["api.test", "a.cdn.test", "open.test"], "podA/1/0", 7, 60, "running", 7).await
}

/// A registry over `db`, and the directory of its run sockets.
fn registry(db: &DatabaseConnection) -> (tempfile::TempDir, Arc<RunRegistry>) {
    let dir = support::short_tempdir();
    let runs = dir.path().join("runs");
    clear_runs_dir(&runs).unwrap();
    let registry = RunRegistry::new(support::test_deps(Arc::new(PgEgressStore::new(db.clone())), runs));
    (dir, registry)
}

async fn register(registry: &RunRegistry, s: &Seed) -> Arc<RunEntry> {
    registry
        .register(RegisterRunArgs {
            run_id: s.run,
            inbox_id: s.inbox,
            lease_token: 7,
            deadline: Utc::now() + Duration::minutes(10),
        })
        .await
        .expect("registered");
    registry.get(s.run).expect("the run is registered")
}

/// A correctly sealed credential row `id` of generation 1 for `hosts`.
async fn seed_good(db: &DatabaseConnection, s: &Seed, id: u128, state: &str, hosts: &[&str]) {
    let id = Uuid::from_u128(id);
    let (key_id, blob) = sealed_for(&support::ring_of(9), s, id, 1, &plaintext(hosts, false));
    seed_sealed_credential(db, id, (s.org, s.principal), &id.to_string(), 1, state, hosts, (&key_id, &blob)).await;
}

/// Re-seal credential `id` for `hosts` with `generation`, as the API's replace does.
async fn reseal(db: &DatabaseConnection, s: &Seed, id: u128, generation: i64, hosts: &[&str]) {
    let id = Uuid::from_u128(id);
    let (key_id, blob) = sealed_for(&support::ring_of(9), s, id, generation, &plaintext(hosts, false));
    reseal_credential(db, id, generation, hosts, (&key_id, &blob)).await;
}

fn route(entry: &RunEntry, host: &str) -> String {
    route_at(entry, host, 443)
}

fn route_at(entry: &RunEntry, host: &str, port: u16) -> String {
    match entry.current_bindings().route(host, port) {
        Route::Inject(c) => format!("inject {} gen {}", c.id.as_u128(), c.generation),
        Route::Ambiguous => "ambiguous".into(),
        Route::Unusable => "unusable".into(),
        Route::Pass => "pass".into(),
        Route::Deny => "deny".into(),
    }
}

const RELOADED_ONE: RecheckReport = RecheckReport {
    removed: 0,
    reloaded: 1,
    skipped: 0,
    store_failed: false,
};

#[tokio::test]
async fn a_disabled_credential_stops_within_one_check() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    assert_eq!(route(&entry, "cred.test"), "inject 100 gen 1");
    // Positive control: nothing changed, nothing is loaded.
    assert_eq!(registry.recheck_all().await, RecheckReport::default());
    sql(&db, "UPDATE credential SET state = 'disabled'").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    // The display host and the sealed host of the disabled row still block.
    assert_eq!(route(&entry, "cred.test"), "unusable");
}

#[tokio::test]
async fn a_deleted_credential_stops_within_one_check() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    assert_eq!(route(&entry, "cred.test"), "inject 100 gen 1");
    sql(&db, "DELETE FROM credential").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    // No row names the host any more, but a host of the registration stays blocked for the run.
    assert_eq!(route(&entry, "cred.test"), "unusable");
}

#[tokio::test]
async fn a_replaced_binding_with_other_hosts_moves_the_route() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    reseal(&db, &s, 100, 2, &["other.test:443"]).await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    // The old host: no row names it any more (the API updates the hosts column too), but a host
    // of the registration stays blocked for the run.
    assert_eq!(route(&entry, "cred.test"), "unusable");
    // The new host: the run CA does not permit it, so the credential does not inject there.
    assert_eq!(route(&entry, "other.test"), "unusable");
    // A replace back to the registered host does not bring it back in this run (sticky rule).
    reseal(&db, &s, 100, 3, &["cred.test:443"]).await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route(&entry, "cred.test"), "unusable");
    assert_eq!(route(&entry, "other.test"), "deny");
    // The next run uses the new binding.
    registry.unregister(s.run).await;
    assert_eq!(route(&*register(&registry, &s).await, "cred.test"), "inject 100 gen 3");
}

#[tokio::test]
async fn a_binding_moved_to_an_egress_domain_stops_at_once() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    assert_eq!(route(&entry, "a.cdn.test"), "pass");
    // The run CA permits `a.cdn.test` (an egress domain), but the host set changed.
    reseal(&db, &s, 100, 2, &["a.cdn.test:443"]).await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route(&entry, "cred.test"), "unusable", "a host of the registration stays blocked");
    assert_eq!(route(&entry, "a.cdn.test"), "unusable");
}

#[tokio::test]
async fn a_binding_moved_to_another_port_stops_at_once() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    // The same host on another allowed port: the CA permits the host, the host set changed.
    reseal(&db, &s, 100, 2, &["cred.test:8443"]).await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route_at(&entry, "cred.test", 8443), "unusable");
    assert_eq!(route_at(&entry, "cred.test", 443), "unusable", "a host of the registration stays blocked");
}

#[tokio::test]
async fn a_same_host_replace_keeps_injecting_the_new_generation() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    reseal(&db, &s, 100, 2, &["cred.test:443"]).await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route(&entry, "cred.test"), "inject 100 gen 2");
}

#[tokio::test]
async fn a_credential_disabled_and_turned_on_again_stays_off_for_the_run() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    sql(&db, "UPDATE credential SET state = 'disabled'").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route(&entry, "cred.test"), "unusable");
    sql(&db, "UPDATE credential SET state = 'active'").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    assert_eq!(route(&entry, "cred.test"), "unusable", "turned on during the run: from the next run");
    registry.unregister(s.run).await;
    assert_eq!(route(&*register(&registry, &s).await, "cred.test"), "inject 100 gen 1");
}

#[tokio::test]
async fn a_credential_created_during_the_run_applies_from_the_next_run() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    // Disabled at registration, on an egress domain that the run CA permits.
    seed_good(&db, &s, 102, "disabled", &["a.cdn.test:443"]).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    assert_eq!(route(&entry, "api.test"), "pass");
    assert_eq!(route(&entry, "a.cdn.test"), "unusable");
    // Created during the run, on an egress domain that the run CA permits; and turned on.
    seed_good(&db, &s, 101, "active", &["api.test:443"]).await;
    sql(&db, "UPDATE credential SET state = 'active' WHERE state = 'disabled'").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE);
    // Neither injects in this run. The new host now blocks the egress path.
    assert_eq!(route(&entry, "api.test"), "unusable");
    assert_eq!(route(&entry, "a.cdn.test"), "unusable");
    // The next run uses both.
    registry.unregister(s.run).await;
    let next = register(&registry, &s).await;
    assert_eq!(route(&next, "api.test"), "inject 101 gen 1");
    assert_eq!(route(&next, "a.cdn.test"), "inject 102 gen 1");
}

#[tokio::test]
async fn a_finished_run_is_removed_and_its_socket_deleted() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let (_dir, registry) = registry(&db);
    let entry = register(&registry, &s).await;
    assert!(entry.socket_path.exists());
    sql(&db, "UPDATE run SET status = 'succeeded'").await;
    assert_eq!(
        registry.recheck_all().await,
        RecheckReport {
            removed: 1,
            reloaded: 0,
            skipped: 0,
            store_failed: false
        }
    );
    assert!(registry.get(s.run).is_none());
    assert!(registry.is_empty());
    assert!(entry.cancel.is_cancelled());
    assert!(!entry.socket_path.exists(), "the socket file is deleted");
}

#[tokio::test]
async fn a_recheck_does_not_wait_for_a_connection_of_the_main_pool() {
    let Some((_node, db, url)) = support::migrated_postgres_with_url().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["cred.test:443"]).await;
    // The main pool of this sidecar has one connection. The re-check has its own pool.
    let mut options = ConnectOptions::new(url.clone());
    options.max_connections(1).acquire_timeout(std::time::Duration::from_secs(1));
    let main = Database::connect(options).await.expect("the main pool");
    let recheck = Database::connect(recheck_pool_options(&url)).await.expect("the re-check pool");
    let dir = support::short_tempdir();
    let runs = dir.path().join("runs");
    clear_runs_dir(&runs).unwrap();
    let mut deps = support::test_deps(Arc::new(PgEgressStore::new(main.clone())), runs);
    deps.recheck_store = Arc::new(PgEgressStore::new(recheck));
    let registry = RunRegistry::new(deps);
    let entry = register(&registry, &s).await;
    // A token refresh holds the only connection of the main pool.
    let refresh = main.begin().await.expect("a transaction");
    // The control: a call on the main pool cannot get a connection.
    let blocked = PgEgressStore::new(main.clone()).count_by_state().await;
    assert_eq!(blocked.err(), Some(StoreError::Unavailable), "the main pool is exhausted");
    // The re-check still reads the database.
    assert_eq!(registry.recheck_all().await, RecheckReport::default(), "the check does not fail");
    sql(&db, "UPDATE credential SET state = 'disabled'").await;
    assert_eq!(registry.recheck_all().await, RELOADED_ONE, "the check sees the change");
    assert_eq!(route(&entry, "cred.test"), "unusable");
    drop(refresh);
}
