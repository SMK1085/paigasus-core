// SPDX-License-Identifier: Apache-2.0

//! Helpers for the Postgres-backed test binaries of this crate. Each binary compiles this file
//! on its own. The decision to skip or to fail when Docker is missing lives once, in
//! `paigasus_test_docker::start_or_skip`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use paigasus_egress_core::{HeaderPolicy, HostPattern, KeyId, KeyRing};
use paigasus_egress_proxy::config::EgressLimits;
use paigasus_egress_proxy::forward::UPSTREAM_ALPN;
use paigasus_egress_proxy::net::{IanaAddressPolicy, SystemResolver};
use paigasus_egress_proxy::oauth::refresh::RefreshService;
use paigasus_egress_proxy::proxy::ProxyDeps;
use paigasus_egress_proxy::registry::RegistryDeps;
use paigasus_egress_proxy::store::EgressStore;
use paigasus_egress_proxy::upstream::client_tls;
use paigasus_test_docker::postgres::Suite;
#[allow(unused_imports, reason = "used by the binaries that hold a database in a struct")]
pub use paigasus_test_docker::postgres::TestPostgres;
use sea_orm::{Database, DatabaseConnection};
use testcontainers::{ContainerAsync, ImageExt as _};
use testcontainers_modules::postgres::Postgres;
use zeroize::Zeroizing;

// Only some test binaries seed the agent-host schema.
#[allow(dead_code, reason = "used by the binaries that need the agent-host schema")]
pub mod schema;
// Only some test binaries seal credentials.
#[allow(dead_code, reason = "used by the binaries that seed sealed credentials")]
pub mod credentials;
// Only some test binaries send control frames.
#[allow(dead_code, reason = "used by the binaries that talk to the control socket")]
pub mod control_client;
// Only the upstream test binaries start the HTTPS test server.
#[allow(dead_code, reason = "used by the binaries that talk to an HTTPS upstream")]
pub mod https_server;
// Only the run proxy test binary speaks through a run socket.
#[allow(dead_code, reason = "used by the binaries that talk to a run socket")]
pub mod sandbox_client;

/// The key ring of the tests: one key of byte `byte`.
#[allow(dead_code, reason = "used by the binaries that build a registry")]
pub fn ring_of(byte: u8) -> Arc<KeyRing> {
    let key = [byte; 32];
    Arc::new(KeyRing::new(vec![Zeroizing::new(key)], &KeyId::of(&key).to_hex()).expect("a key ring"))
}

/// The limits of the tests: ports 443 and 8443, `10.0.0.0/8`, the operator domains `api.test`
/// and `*.cdn.test`.
#[allow(dead_code, reason = "used by the binaries that build a registry")]
pub fn test_limits() -> EgressLimits {
    EgressLimits {
        allow_domains: ["api.test:443", "*.cdn.test:443"].iter().map(|s| s.parse::<HostPattern>().expect("a pattern")).collect(),
        allowed_ports: vec![443, 8443],
        allow_private_cidrs: vec!["10.0.0.0/8".parse().expect("a network")],
        deny_cidrs: Vec::new(),
        strip_headers: Vec::new(),
        max_runs: 256,
        max_connections_per_run: 64,
    }
}

/// The one builder of `RegistryDeps` for every test binary (ruling F22). The key ring is
/// `ring_of(9)`, the holder prefix `podA/`, the worker uid the own uid. The proxy uses the
/// system resolver and the real address policy; `proxy_pg` and `oauth_pg` build their own
/// [`ProxyDeps`]. Its refresh service has no database: no binary that uses it refreshes a token.
#[allow(dead_code, reason = "used by the binaries that build a registry")]
pub fn test_deps(store: Arc<dyn EgressStore>, runs_dir: PathBuf) -> RegistryDeps {
    let limits = Arc::new(test_limits());
    let suspended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_uid = nix::unistd::getuid().as_raw();
    let proxy = Arc::new(ProxyDeps {
        resolver: Arc::new(SystemResolver),
        addresses: Arc::new(IanaAddressPolicy::default()),
        limits: Arc::clone(&limits),
        worker_uid,
        policy: Arc::new(HeaderPolicy::default()),
        suspended: Arc::clone(&suspended),
        egress_tls: client_tls(None, &UPSTREAM_ALPN).expect("the egress TLS config"),
        refresh: RefreshService::new(
            sea_orm::DatabaseConnection::default(),
            ring_of(9),
            Arc::clone(&limits),
            Arc::new(SystemResolver),
            Arc::new(IanaAddressPolicy::default()),
        ),
    });
    RegistryDeps {
        recheck_store: Arc::clone(&store),
        store,
        ring: ring_of(9),
        limits,
        runs_dir,
        worker_uid,
        holder_prefix: "podA/".to_owned(),
        suspended,
        on_generation_change: Vec::new(),
        proxy,
    }
}

/// A temporary directory under `/tmp`. A Unix socket path holds at most 103 bytes on macOS, and
/// `$TMPDIR` there is already 49 bytes long.
#[allow(dead_code, reason = "used by the binaries that bind run sockets")]
pub fn short_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("eg").tempdir_in("/tmp").expect("a temporary directory")
}

/// How long a fresh Postgres container has to accept connections.
const PG_READY_BUDGET: Duration = Duration::from_secs(90);
/// How long the start waits for the host port of Postgres.
const PG_PORT_BUDGET: Duration = Duration::from_secs(30);

/// The Postgres server that the tests of this crate share in a nextest run. The template has the real
/// agent-host migrations (decision D1, ruling F8). The agent host owns the lock-guarded runner, so
/// the sidecar tests use that and not `Migrator::up`.
#[allow(dead_code, reason = "used by the Postgres-backed binaries")]
const SHARED_POSTGRES: Suite = Suite {
    name: "egress_proxy",
    migrate: |db| {
        Box::pin(async move {
            paigasus_agent_host::adapters::persistence::migration_lock::migrate_under_lock(db, Duration::from_secs(60))
                .await
                .expect("migrate");
        })
    },
};

/// A database with the agent-host schema for this test, and a pool on it. In a nextest run it is a
/// copy of a template on the shared server. Outside nextest it is a container of its own.
#[allow(dead_code, reason = "used by the binaries that need the agent-host schema")]
pub async fn migrated_postgres() -> Option<(TestPostgres, DatabaseConnection)> {
    if let Some(shared) = SHARED_POSTGRES.connected().await {
        return shared;
    }
    let (node, db, url) = start_postgres_with_url().await?;
    (SHARED_POSTGRES.migrate)(&db).await;
    Some((TestPostgres::own(node, url), db))
}

/// As [`migrated_postgres`], with the URL of the database, for a test that opens its own pool.
#[allow(dead_code, reason = "used by the binaries that open a second pool")]
pub async fn migrated_postgres_with_url() -> Option<(TestPostgres, DatabaseConnection, String)> {
    let (pg, db) = migrated_postgres().await?;
    let url = pg.url().to_owned();
    Some((pg, db, url))
}

/// An empty database for this test and a pool on it, on the shared server or in a container as
/// [`migrated_postgres`].
#[allow(dead_code, reason = "used by the binaries that make their own schema")]
pub async fn empty_postgres() -> Option<(TestPostgres, DatabaseConnection)> {
    if let Some(shared) = SHARED_POSTGRES.empty_database().await {
        let pg = shared?;
        let db = Database::connect(pg.url()).await.expect("connect to the empty database");
        return Some((pg, db));
    }
    let (node, db, url) = start_postgres_with_url().await?;
    Some((TestPostgres::own(node, url), db))
}

/// A container with an empty Postgres and a connection to it, or `None` when the Docker policy
/// skips. It returns once the server accepts a connection: the image logs "ready" once before a restart.
#[allow(dead_code, reason = "used by the Postgres-backed binaries")]
pub async fn start_postgres() -> Option<(ContainerAsync<Postgres>, DatabaseConnection)> {
    let (node, db, _) = start_postgres_with_url().await?;
    Some((node, db))
}

/// As [`start_postgres`], with the URL of the database.
async fn start_postgres_with_url() -> Option<(ContainerAsync<Postgres>, DatabaseConnection, String)> {
    let node = paigasus_test_docker::start_or_skip(Postgres::default().with_tag("16-alpine"), "start_postgres").await?;
    let port = paigasus_test_docker::try_mapped_port(&node, 5432, "postgres", PG_PORT_BUDGET).await.expect("postgres port");
    let url = format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres");
    let deadline = tokio::time::Instant::now() + PG_READY_BUDGET;
    loop {
        match Database::connect(url.clone()).await {
            Ok(db) => return Some((node, db, url)),
            Err(e) if tokio::time::Instant::now() >= deadline => panic!("postgres did not accept connections within {PG_READY_BUDGET:?}: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}
