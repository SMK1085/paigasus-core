// SPDX-License-Identifier: Apache-2.0

//! Helpers for the Postgres-backed test binaries of this crate. Each binary compiles this file
//! on its own, so every item carries `#[allow(dead_code)]`: with `warnings = deny`, an item that
//! one binary does not use would fail that binary.
//!
//! The decision to skip or to fail when Docker is missing lives once, in
//! `paigasus_test_docker::start_or_skip`.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use testcontainers::ContainerAsync;
use testcontainers::ImageExt;
use testcontainers_modules::postgres::Postgres;

#[allow(unused_imports, reason = "each test binary compiles this file and uses a part of it")]
pub use paigasus_test_docker::postgres::TestPostgres;

/// The Postgres server that the tests of this crate share in a nextest run. Each test gets a
/// database of its own. `inbox::migrated_postgres` and [`empty_postgres`] use it.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const SHARED_POSTGRES: paigasus_test_docker::postgres::Suite = paigasus_test_docker::postgres::Suite {
    name: "agent_host",
    migrate: |db| {
        Box::pin(async move {
            use paigasus_agent_host::adapters::persistence::Migrator;
            use sea_orm_migration::MigratorTrait;
            Migrator::up(db, None).await.expect("migrate the template database");
        })
    },
};

/// How long a fresh Postgres container has to accept connections (as in `paigasus-test-docker`).
const PG_READY_BUDGET: Duration = Duration::from_secs(90);

/// How many times the container start is tried in all. A start that hits the ready budget under
/// load is tried again with a new container.
const PG_START_ATTEMPTS: usize = 3;

/// Run `attempt` until it gives `Ok`, at most `attempts` times. `Err` is a start error that may
/// pass on the next try. The last error is the answer when every try fails. `Ok(None)` (Docker
/// skipped) ends at once. The closure only starts a container, so no seed runs twice.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn retry_start<T, F, Fut>(attempts: usize, mut attempt: F) -> Result<Option<T>, String>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<Option<T>, String>>,
{
    let mut last = String::new();
    for n in 1..=attempts {
        match attempt(n).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                eprintln!("container start, try {n} of {attempts}, failed: {e}");
                last = e;
            }
        }
    }
    Err(last)
}

/// How long one container start waits for the host port of Postgres. A start that does not get a
/// port in this time gives `Err`, and `retry_start` starts a new container.
const PG_PORT_BUDGET: Duration = Duration::from_secs(30);

/// The connection URL of a Postgres container. `Err` (not a panic) when the runtime publishes no
/// host port: the container stopped, or the port budget ended. `retry_start` then tries a new
/// container.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn postgres_url(src: &impl paigasus_test_docker::PortSource) -> Result<String, String> {
    let port = paigasus_test_docker::try_mapped_port(src, 5432, "postgres", PG_PORT_BUDGET).await?;
    Ok(format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres"))
}

/// One start of an empty Postgres container. `Err` means the container published no port, or the
/// server did not accept a connection in the ready budget. The container is dropped then.
///
/// It prints the time of each phase (container start, port, ready) to stderr. nextest shows the
/// stderr of a failed test, a timed-out test included. For a test that passes, run nextest with
/// `--no-capture` or `--success-output immediate` to see the phases.
async fn try_start_raw_postgres() -> Result<Option<(ContainerAsync<Postgres>, String)>, String> {
    let t0 = std::time::Instant::now();
    let Some(node) = paigasus_test_docker::start_or_skip(Postgres::default().with_tag("16-alpine"), "start_raw_postgres").await else {
        return Ok(None);
    };
    let start = t0.elapsed();
    let t1 = std::time::Instant::now();
    let url = postgres_url(&node).await.map_err(|e| format!("{e} (container start {start:?}, port {:?})", t1.elapsed()))?;
    let port = t1.elapsed();
    let t2 = std::time::Instant::now();
    let deadline = t2 + PG_READY_BUDGET;
    loop {
        match Database::connect(url.clone()).await {
            Ok(_) => {
                eprintln!("postgres start phases: container start {start:?}, port {port:?}, ready {:?}", t2.elapsed());
                return Ok(Some((node, url)));
            }
            Err(e) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "postgres did not accept connections within {PG_READY_BUDGET:?}: {e} (container start {start:?}, port {port:?})"
                    ));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Starts an empty Postgres container. It runs no migration. It returns once the server accepts
/// a connection, because the image logs "ready" twice and the first log line comes before a
/// restart of the server. A start that does not get ready is tried again with a new container,
/// at most `PG_START_ATTEMPTS` times in all. The caller seeds only after this returns.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn start_raw_postgres() -> Option<(ContainerAsync<Postgres>, String)> {
    match retry_start(PG_START_ATTEMPTS, |_| try_start_raw_postgres()).await {
        Ok(v) => v,
        Err(e) => panic!("{e}"),
    }
}

/// An empty database for a test that runs the migrations itself. In a nextest run it is on the shared
/// server. Outside nextest it is a container of its own.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn empty_postgres() -> Option<(TestPostgres, String)> {
    if let Some(shared) = SHARED_POSTGRES.empty_database().await {
        let pg = shared?;
        let url = pg.url().to_owned();
        return Some((pg, url));
    }
    let (node, url) = start_raw_postgres().await?;
    Some((TestPostgres::own(node, url.clone()), url))
}

/// A multi-connection pool on the database.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn connect(url: &str) -> DatabaseConnection {
    Database::connect(url.to_string()).await.expect("connect")
}

/// A pool pinned to ONE physical connection. A session-level advisory lock taken on it stays held
/// until the same connection unlocks. A default pool could send the unlock to another session.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn connect_pinned(url: &str) -> DatabaseConnection {
    let mut opts = ConnectOptions::new(url.to_string());
    opts.max_connections(1).min_connections(1);
    Database::connect(opts).await.expect("connect pinned")
}

/// The column `v` of a query that returns one boolean.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn scalar_bool(db: &DatabaseConnection, sql: &str) -> bool {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<bool>("", "v")
        .expect("bool column named v")
}

/// The column `n` of a query that returns one bigint.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn scalar_i64(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<i64>("", "n")
        .expect("bigint column named n")
}

/// A free local port. Another process could take it before the service binds it. The window is
/// short, and the IAM tests accept the same risk.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
}

/// The status and the body of a GET, or `None` when nothing answers.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn http_status(port: u16, path: &str) -> Option<(u16, String)> {
    let resp = reqwest::Client::new().get(format!("http://127.0.0.1:{port}{path}")).timeout(Duration::from_secs(2)).send().await.ok()?;
    let status = resp.status().as_u16();
    Some((status, resp.text().await.ok()?))
}

/// A running service process. It is killed when it drops, so a failed assertion cannot leave a
/// service on a port.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct Child {
    pub child: std::process::Child,
    /// Stdout and stderr of the child, up to the cap: 16 KiB, or [`DEFAULT_LOG_CAP`]. The reader
    /// threads must run: a full pipe blocks the child on its next write.
    log: Arc<Mutex<String>>,
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Child {
    /// The captured output of the child. Use it in panic messages.
    #[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
    pub fn tail(&self) -> String {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// Starts the built service on a free port. The lock wait is 60 seconds.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn spawn_service(url: &str) -> (Child, u16) {
    spawn_service_with(url, &[])
}

/// Like [`spawn_service`], with extra environment variables for the child.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn spawn_service_with(url: &str, extra_env: &[(&str, String)]) -> (Child, u16) {
    spawn_service_in(url, None, extra_env)
}

/// Like [`spawn_service_with`], with `dir` as the working directory of the child. The service
/// reads `agent-host.toml` from its working directory, so a test puts its config file there.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn spawn_service_in(url: &str, dir: Option<&std::path::Path>, extra_env: &[(&str, String)]) -> (Child, u16) {
    let (cmd, port) = service_command(url, dir, extra_env);
    (start(cmd, 16 * 1024), port)
}

/// The log cap of [`spawn_service_with_default_log`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const DEFAULT_LOG_CAP: usize = 4 * 1024 * 1024;

/// Like [`spawn_service_with`], for a test that reads the whole log of the default filter. The child
/// does not get a `RUST_LOG` of the shell, and the cap is [`DEFAULT_LOG_CAP`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn spawn_service_with_default_log(url: &str, extra_env: &[(&str, String)]) -> (Child, u16) {
    let (mut cmd, port) = service_command(url, None, extra_env);
    cmd.env_remove("RUST_LOG");
    (start(cmd, DEFAULT_LOG_CAP), port)
}

/// The command of the built service, and its HTTP port.
fn service_command(url: &str, dir: Option<&std::path::Path>, extra_env: &[(&str, String)]) -> (std::process::Command, u16) {
    let port = free_port();
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-agent-host"));
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    // The worker needs `[permissions]` (SMA-793). A test that runs the worker sets
    // `AGENT_HOST_WORKER__ENABLED=true` in `extra_env`; the loop below replaces this value.
    cmd.env("AGENT_HOST_WORKER__ENABLED", "false")
        .env("AGENT_HOST_DATABASE_URL", url)
        .env("AGENT_HOST_HTTP_ADDR", format!("127.0.0.1:{port}"))
        .env("AGENT_HOST_MIGRATION__LOCK_WAIT_SECS", "60");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    (cmd, port)
}

/// Starts `cmd` and keeps its output up to `cap` bytes.
fn start(mut cmd: std::process::Command, cap: usize) -> Child {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn paigasus-agent-host");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let log = Arc::new(Mutex::new(String::new()));
    for (name, reader) in [("stdout", Box::new(stdout) as Box<dyn std::io::Read + Send>), ("stderr", Box::new(stderr))] {
        let writer = log.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(reader).lines().map_while(Result::ok) {
                let mut buf = writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if buf.len() < cap {
                    buf.push_str(&format!("[{name}] {line}\n"));
                }
            }
        });
    }
    Child { child, log }
}

/// Polls `path` until it answers `want`. It panics with the log of the child when the child
/// exits first, or when the budget ends.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub async fn wait_for_status(child: &mut Child, port: u16, path: &str, want: u16, budget: Duration) -> String {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if let Some((status, body)) = http_status(port, path).await
            && status == want
        {
            return body;
        }
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            panic!("the service exited ({exit}) before {path} answered {want}; log:\n{}", child.tail());
        }
        assert!(std::time::Instant::now() < deadline, "{path} did not answer {want} within {budget:?}; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub mod approvals;
pub mod cache_sim;
pub mod commit;
pub mod delivery;
pub mod external;
pub mod fake_gateway;
pub mod fake_iam;
pub mod fake_inbox;
pub mod fake_sealer;
pub mod inbox;
pub mod leak_scan;
pub mod lease;
pub mod memory_registry;
pub mod operator_memory;
pub mod outbox;
pub mod permissions;
pub mod session;
pub mod soak;
pub mod stub_iam;
pub mod timer;
pub mod tls_files;
pub mod tls_receiver;
pub mod wire;
