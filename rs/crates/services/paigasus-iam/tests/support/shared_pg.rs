// SPDX-License-Identifier: Apache-2.0

//! One Postgres server for a whole nextest run, and one database for each test.
//!
//! nextest runs each test in its own process, so a `static` cannot share a container. The
//! processes of one run share a directory instead, keyed by `NEXTEST_RUN_ID`. The first test
//! takes a file lock, starts the server, migrates a template database and writes the server URL to
//! a file. Each test then makes its own database with `CREATE DATABASE … TEMPLATE …`.
//!
//! - Without `NEXTEST_RUN_ID` (`cargo test`, an IDE), or with `PAIGASUS_TEST_POSTGRES=own`, each
//!   test starts its own container.
//! - The server starts through `docker::start_or_skip`. A missing Docker is thus a hard error in
//!   CI, as for a container of one test. A failed start writes no URL, so the next test tries again.
//! - No process outlives the run, so nothing can stop the server at the end. The container stops
//!   itself after [`IDLE_STOP_SECS`] without a client, and Docker then removes it. This also
//!   covers a run that was killed.
//! - If the server stopped because the run was idle for that time, the next test starts a new one.
//!
//! Roles, settings, `pg_stat_activity` and `pg_locks` belong to the whole server. A test that reads
//! those views must filter on `current_database()`. A test that changes the server, or that stops
//! or pauses it, must call `start_own_migrated_postgres` or `start_raw_postgres`.

use super::{PG_READY_BUDGET, connect_when_ready, start_container};
use paigasus_iam::adapters::persistence::Migrator;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbErr};
use sea_orm_migration::MigratorTrait;
use std::path::{Path, PathBuf};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::{ContainerAsync, ContainerRequest, ImageExt};

/// The migrated database that each test database is a copy of.
const TEMPLATE: &str = "iam_template";

/// How long the server runs without a client before it stops itself.
const IDLE_STOP_SECS: u32 = 180;

/// The connection limit of the server. The `docker-containers` group runs at most 8 tests at one
/// time, and a pool holds at most 10 connections.
const MAX_CONNECTIONS: u32 = 500;

/// The database of one test. Keep it until the test ends: a drop removes the database or the
/// container.
pub struct TestPostgres {
    url: String,
    server: Server,
}

enum Server {
    /// The container of this test only. The field is never read: its drop removes the container.
    Own { _node: Box<ContainerAsync<Postgres>> },
    /// A database on the server of the run.
    Shared { admin_url: String, database: String },
}

impl TestPostgres {
    pub(super) fn own(node: ContainerAsync<Postgres>, url: String) -> Self {
        Self {
            url,
            server: Server::Own { _node: Box::new(node) },
        }
    }

    /// The `postgres://` URL of the database of this test.
    #[allow(dead_code)]
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for TestPostgres {
    /// Removes the database of the test, so that a run does not fill the disk. A drop cannot
    /// await, so a thread does the work. An error is only printed: the server is removed later.
    fn drop(&mut self) {
        let Server::Shared { admin_url, database } = &self.server else { return };
        let (admin_url, database) = (admin_url.clone(), database.clone());
        let dropped = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
            runtime.block_on(async {
                let admin = admin(&admin_url).await.map_err(|e| e.to_string())?;
                // FORCE ends the sessions that the pools of the test still hold.
                admin.execute_unprepared(&format!("DROP DATABASE {database} WITH (FORCE)")).await.map_err(|e| e.to_string())
            })
        })
        .join();
        match dropped {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!("the test database was not removed: {e}"),
            Err(_) => eprintln!("the test database was not removed: the thread panicked"),
        }
    }
}

/// The id of this nextest run, or `None` when each test starts its own container.
fn run_id() -> Option<String> {
    if std::env::var("PAIGASUS_TEST_POSTGRES").is_ok_and(|v| v == "own") {
        return None;
    }
    std::env::var("NEXTEST_RUN_ID").ok()
}

/// One connection to the `postgres` database of the server. sqlx tries again on a refused
/// connection until the acquire timeout ends (30 s by default), so a server that stopped needs a
/// shorter limit here. A live but slow server only costs a second server then.
async fn admin(url: &str) -> Result<DatabaseConnection, DbErr> {
    let mut opts = ConnectOptions::new(url);
    opts.max_connections(1).acquire_timeout(std::time::Duration::from_secs(10));
    Database::connect(opts).await
}

/// A new database on the server of this run, copied from the migrated template. The outer `None`
/// means that no server is shared here. The inner `None` means that Docker is missing and the
/// policy of `docker::start_or_skip` allows a skip.
pub(super) async fn database() -> Option<Option<TestPostgres>> {
    let run = run_id()?;
    let dir = std::env::temp_dir().join("paigasus-iam-test-postgres");
    std::fs::create_dir_all(&dir).expect("create the directory of the shared Postgres");
    let url_file = dir.join(format!("{run}.url"));

    // The fast path takes no lock.
    if let Ok(admin_url) = std::fs::read_to_string(&url_file)
        && let Ok(db) = admin(&admin_url).await
    {
        return Some(Some(create(&db, admin_url).await));
    }

    let lock = lock(dir.join(format!("{run}.lock"))).await;
    // Another test can have started the server while this one waited for the lock.
    if let Ok(admin_url) = std::fs::read_to_string(&url_file)
        && let Ok(db) = admin(&admin_url).await
    {
        drop(lock);
        return Some(Some(create(&db, admin_url).await));
    }
    let Some(admin_url) = start_server(&url_file).await else { return Some(None) };
    drop(lock);
    let db = admin(&admin_url).await.expect("connect to the shared Postgres");
    Some(Some(create(&db, admin_url).await))
}

/// Takes the file lock of the run. The system releases it when the file closes, also when the
/// process is killed.
async fn lock(path: PathBuf) -> std::fs::File {
    tokio::task::spawn_blocking(move || {
        let file = std::fs::File::create(path).expect("create the lock file of the shared Postgres");
        file.lock().expect("lock the shared Postgres");
        file
    })
    .await
    .expect("the lock task")
}

async fn create(admin: &DatabaseConnection, admin_url: String) -> TestPostgres {
    // The process id alone is not unique: the system uses an id again.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("the clock").as_nanos();
    let database = format!("t_{}_{nanos}", std::process::id());
    admin
        .execute_unprepared(&format!("CREATE DATABASE {database} TEMPLATE {TEMPLATE}"))
        .await
        .expect("copy the template database");
    TestPostgres {
        url: database_url(&admin_url, &database),
        server: Server::Shared { admin_url, database },
    }
}

/// `admin_url` with the database name replaced.
fn database_url(admin_url: &str, database: &str) -> String {
    let (server, _) = admin_url.rsplit_once('/').expect("a database URL has a path");
    format!("{server}/{database}")
}

/// Starts the server, migrates the template and writes the URL to `url_file`. Call it with the
/// lock held. If a migration fails, the panic drops the container, so a broken migration does
/// not leave one server for each test.
async fn start_server(url_file: &Path) -> Option<String> {
    let (node, admin_url, db) = start_container("the shared Postgres", server_image, ConnectOptions::new).await?;
    db.execute_unprepared(&format!("CREATE DATABASE {TEMPLATE}")).await.expect("create the template database");
    let template = connect_when_ready(ConnectOptions::new(database_url(&admin_url, TEMPLATE)), PG_READY_BUDGET)
        .await
        .expect("connect to the template database");
    Migrator::up(&template, None).await.expect("migrate the template database");
    template.close().await.expect("close the template pool");
    // A copy fails while a session is connected to the template. This refuses every new session.
    db.execute_unprepared(&format!("ALTER DATABASE {TEMPLATE} WITH ALLOW_CONNECTIONS false"))
        .await
        .expect("close the template database");

    // A rename is atomic, so no test reads a half-written URL.
    let tmp = url_file.with_extension("tmp");
    std::fs::write(&tmp, &admin_url).expect("write the URL of the shared Postgres");
    std::fs::rename(&tmp, url_file).expect("publish the URL of the shared Postgres");
    // The server must live longer than this process. See the module comment for its end.
    std::mem::forget(node);
    Some(admin_url)
}

/// The image of the server. PID 1 is a small loop beside Postgres that stops an idle server.
fn server_image() -> ContainerRequest<Postgres> {
    let script = format!(
        r#"docker-entrypoint.sh postgres -c fsync=off -c max_connections={MAX_CONNECTIONS} &
server=$!
idle=0
while kill -0 $server 2>/dev/null; do
  sleep 5
  clients=$(psql -U postgres -Atc "SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()" 2>/dev/null)
  if [ "${{clients:-0}}" = 0 ]; then idle=$((idle + 5)); else idle=0; fi
  if [ $idle -ge {IDLE_STOP_SECS} ]; then kill -INT $server; wait $server; fi
done"#
    );
    Postgres::default()
        .with_tag("16-alpine")
        .with_cmd(["sh", "-c", &script])
        .with_label("dev.paigasus.test", "shared-postgres")
        .with_shm_size(256 * 1024 * 1024)
        .with_host_config_modifier(|host| host.auto_remove = Some(true))
}
