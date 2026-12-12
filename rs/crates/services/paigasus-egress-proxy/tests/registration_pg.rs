// SPDX-License-Identifier: Apache-2.0

//! `RegisterRun` and `UnregisterRun` on a real Postgres with the real agent-host migrations, over
//! a real control socket in a temporary directory. The worker uid is the own uid.

mod support;

use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use paigasus_egress_core::seal::{self, SealedCredential};
use paigasus_egress_core::{Binding, ControlErrorCode, ControlOk, ControlResult, CredentialAad, CredentialKind, CredentialSecret, HeaderFormat, KeyRing, RegisteredReply, parse_connect};
use paigasus_egress_proxy::bindings::Route;
use paigasus_egress_proxy::control::{bind_control_socket, clear_runs_dir, serve_control};
use paigasus_egress_proxy::registry::{RegisterRunArgs, RegistryDeps, RunEntry, RunRegistry};
use paigasus_egress_proxy::store::PgEgressStore;
use rustls::RootCertStore;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::ServerCertVerifier as _;
use rustls::pki_types::{ServerName, UnixTime};
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement};
use support::control_client::{register, unregister};
use support::schema::{Seed, credential_state, seed_run, seed_sealed_credential, sql};
use tokio::sync::watch;
use uuid::Uuid;
use zeroize::Zeroizing;

/// A sidecar: the registry, the control socket and the directories.
struct Sidecar {
    dir: tempfile::TempDir,
    control: PathBuf,
    registry: Arc<RunRegistry>,
    _stop: watch::Sender<bool>,
}

impl Sidecar {
    fn runs_dir(&self) -> PathBuf {
        self.dir.path().join("runs")
    }

    fn run_socket(&self, run: Uuid) -> PathBuf {
        self.runs_dir().join(format!("{run}.sock"))
    }

    fn entry(&self, run: Uuid) -> Arc<RunEntry> {
        self.registry.get(run).expect("the run is registered")
    }
}

/// A sidecar over `db`. `edit` changes the deps of `support::test_deps`.
fn sidecar(db: &DatabaseConnection, edit: impl FnOnce(&mut RegistryDeps)) -> Sidecar {
    let dir = support::short_tempdir();
    let runs = dir.path().join("runs");
    clear_runs_dir(&runs).unwrap();
    let mut deps = support::test_deps(Arc::new(PgEgressStore::new(db.clone())), runs);
    edit(&mut deps);
    let registry = RunRegistry::new(deps);
    let control = dir.path().join("control.sock");
    let listener = bind_control_socket(&control).unwrap();
    let (stop, rx) = watch::channel(false);
    tokio::spawn(serve_control(listener, Arc::clone(&registry), rx));
    Sidecar { dir, control, registry, _stop: stop }
}

fn soon() -> DateTime<Utc> {
    Utc::now() + Duration::minutes(10)
}

/// A run with egress domains `api.test`, `a.cdn.test` and `open.test` (the operator list of
/// `support::test_limits` covers the first two), holder `podA/1/0`, token 7.
async fn seed(db: &DatabaseConnection) -> Seed {
    seed_run(db, &["api.test", "a.cdn.test", "open.test"], "podA/1/0", 7, 60, "running", 7).await
}

async fn register_ok(sc: &Sidecar, s: &Seed) -> RegisteredReply {
    match register(&sc.control, s.run, s.inbox, 7, soon()).await {
        ControlResult::Ok(ControlOk::Registered(reply)) => reply,
        other => panic!("not registered: {other:?}"),
    }
}

async fn register_err(sc: &Sidecar, s: &Seed, token: i64, deadline: DateTime<Utc>) -> ControlErrorCode {
    match register(&sc.control, s.run, s.inbox, token, deadline).await {
        ControlResult::Error { code } => code,
        other => panic!("not an error: {other:?}"),
    }
}

/// The plaintext of a static bearer credential bound to `hosts`.
fn plaintext(hosts: &[&str], allow_wildcard: bool) -> Zeroizing<Vec<u8>> {
    SealedCredential {
        v: 1,
        kind: CredentialKind::StaticHeader {
            header: "authorization".into(),
            format: HeaderFormat::Bearer,
        },
        binding: Binding {
            hosts: hosts.iter().map(|h| h.parse().unwrap()).collect(),
            allow_wildcard,
            allow_private_cidrs: Vec::new(),
            upstream_ca_pem: None,
            placeholder_env: None,
        },
        secret: CredentialSecret {
            value: Zeroizing::new(b"a-secret-value-of-24-byte".to_vec()),
            client_secret: None,
        },
    }
    .to_plaintext()
}

/// The blob and key id of `plain`, sealed under `ring` for the row `id` of generation `generation`.
fn sealed_for(ring: &KeyRing, s: &Seed, id: Uuid, generation: i64, plain: &[u8]) -> (String, Vec<u8>) {
    let aad = CredentialAad {
        id,
        org: s.org,
        principal: s.principal,
        generation,
    };
    let blob = seal::seal(ring, &aad.encode(), plain).unwrap();
    (blob.key_id, blob.bytes)
}

/// A correctly sealed credential row `id` for `hosts`.
async fn seed_good(db: &DatabaseConnection, s: &Seed, id: u128, state: &str, hosts: &[&str]) {
    let id = Uuid::from_u128(id);
    let (key_id, blob) = sealed_for(&support::ring_of(9), s, id, 1, &plaintext(hosts, false));
    seed_sealed_credential(db, id, (s.org, s.principal), &id.to_string(), 1, state, hosts, (&key_id, &blob)).await;
}

fn route(entry: &RunEntry, host: &str) -> String {
    match entry.current_bindings().route(host, 443) {
        Route::Inject(c) => format!("inject {}", c.id.as_u128()),
        Route::Ambiguous => "ambiguous".into(),
        Route::Unusable => "unusable".into(),
        Route::Pass => "pass".into(),
        Route::Deny => "deny".into(),
    }
}

/// Verify a leaf of the run CA for `host` against the run CA alone.
fn verify_leaf(entry: &RunEntry, host: &str) -> Result<(), rustls::Error> {
    let leaf = entry.leaf(&parse_connect(&format!("{host}:443")).unwrap()).expect("a leaf is minted");
    let mut roots = RootCertStore::empty();
    roots.add(entry.ca_der().clone()).unwrap();
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), paigasus_tls::provider()).build().unwrap();
    let name = ServerName::try_from(host.to_owned()).unwrap();
    verifier.verify_server_cert(&leaf.cert[0], &leaf.cert[1..], &name, &[], UnixTime::now()).map(|_| ())
}

fn socket_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

#[tokio::test]
async fn register_returns_a_socket_and_a_ca_and_is_idempotent() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let sc = sidecar(&db, |_| {});
    let first = register_ok(&sc, &s).await;
    assert_eq!(PathBuf::from(&first.socket_path), sc.run_socket(s.run));
    assert!(first.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"), "{}", first.ca_pem);
    let meta = std::fs::metadata(&first.socket_path).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.permissions().mode() & 0o777, 0o660);
    let second = register_ok(&sc, &s).await;
    assert_eq!(second, first, "the same socket and the same CA");
    assert_eq!(sc.registry.len(), 1);
    let entry = sc.entry(s.run);
    assert_eq!((entry.ctx.org, entry.ctx.principal, entry.ctx.agent), (s.org, s.principal, s.agent));
}

#[tokio::test]
async fn register_is_refused_for_a_bad_predicate() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let sc = sidecar(&db, |_| {});
    let cases: [(&str, &str, &str, i64); 4] = [
        ("not running", "UPDATE run SET status = 'succeeded'", "UPDATE run SET status = 'running'", 7),
        ("wrong lease token", "SELECT 1", "SELECT 1", 8),
        (
            "expired lease",
            "UPDATE inbox_lease SET expires_at = clock_timestamp() - interval '1 second'",
            "UPDATE inbox_lease SET expires_at = clock_timestamp() + interval '60 seconds'",
            7,
        ),
        ("other holder prefix", "UPDATE inbox_lease SET holder = 'podB/1/0'", "UPDATE inbox_lease SET holder = 'podA/1/0'", 7),
    ];
    for (what, break_it, restore, token) in cases {
        sql(&db, break_it).await;
        assert_eq!(register_err(&sc, &s, token, soon()).await, ControlErrorCode::Refused, "{what}");
        assert!(socket_files(&sc.runs_dir()).is_empty(), "{what}: no socket file");
        assert_eq!(sc.registry.len(), 0, "{what}");
        sql(&db, restore).await;
    }
    register_ok(&sc, &s).await;
}

#[tokio::test]
async fn an_empty_holder_prefix_is_refused() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    // An empty prefix: `starts_with` would match every holder.
    let sc = sidecar(&db, |d| d.holder_prefix = String::new());
    assert_eq!(register_err(&sc, &s, 7, soon()).await, ControlErrorCode::Refused);
    // An empty HOSTNAME: the prefix is "/", and a holder "/1/0" would match it.
    sql(&db, "UPDATE inbox_lease SET holder = '/1/0'").await;
    let sc = sidecar(&db, |d| d.holder_prefix = "/".to_owned());
    assert_eq!(register_err(&sc, &s, 7, soon()).await, ControlErrorCode::Refused);
    assert!(socket_files(&sc.runs_dir()).is_empty());
    sql(&db, "UPDATE inbox_lease SET holder = 'podA/1/0'").await;
    register_ok(&sidecar(&db, |_| {}), &s).await;
}

#[tokio::test]
async fn the_max_runs_cap_gives_capacity() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let sc = sidecar(&db, |d| Arc::make_mut(&mut d.limits).max_runs = 1);
    register_ok(&sc, &s).await;
    // A second run is refused before its predicate is read: it has no row at all.
    let other = Seed { run: Uuid::from_u128(66), ..s };
    assert_eq!(register_err(&sc, &other, 7, soon()).await, ControlErrorCode::Capacity);
    // The registered run does not count against itself.
    register_ok(&sc, &s).await;
    // A free place: the predicate of the other run now decides.
    assert_eq!(unregister(&sc.control, s.run).await, ControlResult::Ok(ControlOk::Unregistered {}));
    assert_eq!(register_err(&sc, &other, 7, soon()).await, ControlErrorCode::Refused);
}

#[tokio::test]
async fn a_past_deadline_is_bad_request() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let sc = sidecar(&db, |_| {});
    assert_eq!(register_err(&sc, &s, 7, Utc::now() - Duration::minutes(1)).await, ControlErrorCode::BadRequest);
    // A future deadline of a run that started more than an hour ago clamps into the past.
    sql(&db, "UPDATE run SET started_at = now() - interval '2 hours'").await;
    assert_eq!(register_err(&sc, &s, 7, soon()).await, ControlErrorCode::BadRequest);
    assert!(socket_files(&sc.runs_dir()).is_empty());
}

async fn started_at(db: &DatabaseConnection) -> DateTime<Utc> {
    let row = db
        .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, "SELECT started_at FROM run"))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "started_at").unwrap()
}

#[tokio::test]
async fn the_deadline_is_clamped_to_one_hour_after_start() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    sql(&db, "UPDATE run SET started_at = now() - interval '50 minutes'").await;
    let start = started_at(&db).await;
    let sc = sidecar(&db, |_| {});
    let asked = Utc::now() + Duration::hours(2);
    assert!(matches!(register(&sc.control, s.run, s.inbox, 7, asked).await, ControlResult::Ok(_)));
    let not_after = sc.entry(s.run).ca_not_after();
    assert_eq!(not_after, start + Duration::seconds(3600 + 300), "clamped to start + 1 h, plus 5 min");

    // Positive control: a deadline inside the hour is kept.
    assert_eq!(unregister(&sc.control, s.run).await, ControlResult::Ok(ControlOk::Unregistered {}));
    let asked = Utc::now() + Duration::minutes(3);
    assert!(matches!(register(&sc.control, s.run, s.inbox, 7, asked).await, ControlResult::Ok(_)));
    assert_eq!(sc.entry(s.run).ca_not_after(), asked + Duration::seconds(300));
}

#[tokio::test]
async fn an_unknown_key_id_skips_the_credential_with_no_state_write() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let id = Uuid::from_u128(100);
    let (key_id, blob) = sealed_for(&support::ring_of(8), &s, id, 1, &plaintext(&["api.test:443"], false));
    seed_sealed_credential(&db, id, (s.org, s.principal), "a", 1, "active", &["api.test:443"], (&key_id, &blob)).await;
    let sc = sidecar(&db, |_| {});
    register_ok(&sc, &s).await;
    assert_eq!(route(&sc.entry(s.run), "api.test"), "unusable");
    assert_eq!(credential_state(&db, 100).await, ("active".to_owned(), "seed".to_owned()));
}

#[tokio::test]
async fn a_moved_sealed_blob_does_not_open() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let (a, b) = (Uuid::from_u128(100), Uuid::from_u128(101));
    let (key_id, blob) = sealed_for(&support::ring_of(9), &s, a, 1, &plaintext(&["api.test:443"], false));
    seed_sealed_credential(&db, a, (s.org, s.principal), "a", 1, "active", &["api.test:443"], (&key_id, &blob)).await;
    // Row B holds the blob of A.
    seed_sealed_credential(&db, b, (s.org, s.principal), "b", 1, "active", &["b.test:443"], (&key_id, &blob)).await;
    let sc = sidecar(&db, |_| {});
    register_ok(&sc, &s).await;
    let entry = sc.entry(s.run);
    assert_eq!(route(&entry, "api.test"), "inject 100");
    assert_eq!(route(&entry, "b.test"), "unusable");
    assert_eq!(credential_state(&db, 101).await, ("unreadable".to_owned(), "paigasus-egress-proxy".to_owned()));
    assert_eq!(credential_state(&db, 100).await.0, "active");
}

#[tokio::test]
async fn an_old_blob_with_a_newer_generation_column_does_not_open() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["api.test:443"]).await;
    sql(&db, "UPDATE credential SET generation = generation + 1").await;
    let sc = sidecar(&db, |_| {});
    register_ok(&sc, &s).await;
    assert_eq!(route(&sc.entry(s.run), "api.test"), "unusable");
    assert_eq!(credential_state(&db, 100).await.0, "unreadable");
}

#[tokio::test]
async fn a_disabled_row_is_not_marked_unreadable() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "disabled", &["api.test:443"]).await;
    sql(&db, "UPDATE credential SET generation = generation + 1").await;
    let sc = sidecar(&db, |_| {});
    register_ok(&sc, &s).await;
    assert_eq!(route(&sc.entry(s.run), "api.test"), "unusable");
    assert_eq!(credential_state(&db, 100).await, ("disabled".to_owned(), "seed".to_owned()));
}

#[tokio::test]
async fn a_tampered_hosts_column_does_not_change_the_binding() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    seed_good(&db, &s, 100, "active", &["api.test:443"]).await;
    sql(&db, "UPDATE credential SET hosts = '{evil.test:443}'").await;
    let sc = sidecar(&db, |_| {});
    register_ok(&sc, &s).await;
    let entry = sc.entry(s.run);
    // The binding comes from the seal.
    assert_eq!(route(&entry, "api.test"), "inject 100");
    // The display host blocks; it never injects.
    assert_eq!(route(&entry, "evil.test"), "unusable");
    // The run CA permits the sealed host and the egress domains, never the display host.
    verify_leaf(&entry, "api.test").expect("the sealed host is permitted");
    verify_leaf(&entry, "a.cdn.test").expect("an egress domain in the operator list is permitted");
    let err = verify_leaf(&entry, "evil.test").expect_err("the display host is not permitted");
    assert!(format!("{err:?}").contains("NameConstraint"), "{err:?}");
    // An agent egress domain outside the operator list is neither permitted nor passed.
    let err = verify_leaf(&entry, "open.test").expect_err("an egress domain outside the operator list");
    assert!(format!("{err:?}").contains("NameConstraint"), "{err:?}");
    assert_eq!(route(&entry, "open.test"), "deny");
    assert_eq!(route(&entry, "a.cdn.test"), "pass");
}

#[tokio::test]
async fn unregister_removes_the_socket_and_is_idempotent() {
    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    let sc = sidecar(&db, |_| {});
    let reply = register_ok(&sc, &s).await;
    let entry = sc.entry(s.run);
    assert!(Path::new(&reply.socket_path).exists());
    assert_eq!(unregister(&sc.control, s.run).await, ControlResult::Ok(ControlOk::Unregistered {}));
    assert!(!Path::new(&reply.socket_path).exists());
    assert!(entry.cancel.is_cancelled());
    assert!(entry.take_listener().is_none(), "the listener is closed");
    assert!(sc.registry.get(s.run).is_none());
    assert_eq!(sc.registry.len(), 0);
    assert_eq!(unregister(&sc.control, s.run).await, ControlResult::Ok(ControlOk::Unregistered {}));
}

/// The value of the counter `name` with the label `key = value`, from a snapshot.
fn counter(snap: &[(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, metrics_util::debugging::DebugValue)], name: &str, key: &str, value: &str) -> Option<u64> {
    snap.iter().find_map(|(k, _, _, v)| match v {
        metrics_util::debugging::DebugValue::Counter(c) if k.key().name() == name && k.key().labels().any(|l| l.key() == key && l.value() == value) => Some(*c),
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_skip_and_failure_counters_move() {
    use paigasus_observability::names::{AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL as SKIPPED, AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL as FAILURES, AGENT_HOST_EGRESS_RUNS_REGISTERED};

    let Some((_node, db)) = support::migrated_postgres().await else { return };
    let s = seed(&db).await;
    // One unknown key, one auth failure (a moved blob), one forged binding.
    let other = support::ring_of(8);
    let ring = support::ring_of(9);
    let (k, blob) = sealed_for(&other, &s, Uuid::from_u128(100), 1, &plaintext(&["a.test:443"], false));
    seed_sealed_credential(&db, Uuid::from_u128(100), (s.org, s.principal), "a", 1, "active", &["a.test:443"], (&k, &blob)).await;
    let (k, blob) = sealed_for(&ring, &s, Uuid::from_u128(999), 1, &plaintext(&["b.test:443"], false));
    seed_sealed_credential(&db, Uuid::from_u128(101), (s.org, s.principal), "b", 1, "active", &["b.test:443"], (&k, &blob)).await;
    let (k, blob) = sealed_for(&ring, &s, Uuid::from_u128(102), 1, &plaintext(&["*.com:443"], true));
    seed_sealed_credential(&db, Uuid::from_u128(102), (s.org, s.principal), "c", 1, "active", &["c.test:443"], (&k, &blob)).await;

    let dir = support::short_tempdir();
    let runs = dir.path().join("runs");
    clear_runs_dir(&runs).unwrap();
    let registry = RunRegistry::new(support::test_deps(Arc::new(PgEgressStore::new(db.clone())), runs));
    let recorder = metrics_util::debugging::DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let args = |token| RegisterRunArgs {
        run_id: s.run,
        inbox_id: s.inbox,
        lease_token: token,
        deadline: soon(),
    };
    // `with_local_recorder` is synchronous; the registration runs on this thread.
    let handle = tokio::runtime::Handle::current();
    let (refused, registered) =
        tokio::task::block_in_place(|| metrics::with_local_recorder(&recorder, || handle.block_on(async { (registry.register(args(8)).await, registry.register(args(7)).await) })));
    assert_eq!(refused, Err(ControlErrorCode::Refused));
    assert!(registered.is_ok(), "{registered:?}");

    let snap = snapshotter.snapshot().into_vec();
    assert_eq!(counter(&snap, SKIPPED, "reason", "unknown_key"), Some(1));
    assert_eq!(counter(&snap, SKIPPED, "reason", "auth_failed"), Some(1));
    assert_eq!(counter(&snap, SKIPPED, "reason", "invalid_binding"), Some(1));
    assert_eq!(counter(&snap, FAILURES, "reason", "refused"), Some(1));
    assert_eq!(counter(&snap, FAILURES, "reason", "capacity"), None, "only the failure that happened");
    let gauge = snap.iter().find(|(k, _, _, _)| k.key().name() == AGENT_HOST_EGRESS_RUNS_REGISTERED).map(|(_, _, _, v)| v);
    assert!(matches!(gauge, Some(metrics_util::debugging::DebugValue::Gauge(v)) if v.into_inner() == 1.0), "{gauge:?}");
}
