// SPDX-License-Identifier: Apache-2.0

//! One Postgres server for a whole nextest run, and one database for each test.
//!
//! The migrations and the names come from a [`Suite`], one for each crate.
//!
//! nextest runs each test in its own process, so a `static` cannot share a container. The
//! processes of one run share a directory instead, keyed by `NEXTEST_RUN_ID`. The first test
//! takes a file lock, starts the server, migrates a template database and writes the server URL to
//! a file. Each test then makes its own database with `CREATE DATABASE … TEMPLATE …`.
//!
//! - Without `NEXTEST_RUN_ID` (`cargo test`, an IDE), or with `PAIGASUS_TEST_POSTGRES=own`, each
//!   test starts its own container.
//! - The server starts through [`start_or_skip`]. A missing Docker is thus a hard error in
//!   CI, as for a container of one test. A failed start writes no URL, so the next test tries again.
//! - No process outlives the run, so nothing can stop the server at the end. The container stops
//!   itself after [`IDLE_STOP_SECS`] without a client, and Docker then removes it. This also
//!   covers a run that was killed.
//! - If the server is gone, or another server has its port, the next test starts a new one. The
//!   template name holds the crate and the run id, so a test never uses the server of something
//!   else. One run of the workspace has one run id for all crates, and each crate has its server.
//!
//! Roles, settings, `pg_stat_activity` and `pg_locks` belong to the whole server. A test that reads
//! those views must filter on `current_database()`; each crate checks its tests with
//! [`crate::server_wide_sql`]. A test that changes the server, or that stops or pauses it, must
//! start its own container.

use crate::{StartFailure, start_or_skip, start_with_retry, try_mapped_port};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, DbErr, RuntimeErr, SqlxError, Statement};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;
use testcontainers::{ContainerAsync, ContainerRequest, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The most containers that one [`start_container`] starts.
const PG_START_ATTEMPTS: usize = 3;

/// How long one start waits for the host port. Three of these are 90 s, the budget of
/// [`crate::mapped_port`], so the port waits take no longer than one wait without a retry. The
/// container starts and the connect waits come on top.
const PG_PORT_BUDGET: Duration = Duration::from_secs(30);

/// How long [`connect_when_ready`] waits for a freshly-started Postgres to accept connections.
/// A LOAD BUDGET, not an expectation — it returns on the first successful connect, which on an
/// idle machine is immediate.
pub const PG_READY_BUDGET: Duration = Duration::from_secs(60);

/// The most databases that [`Suite::connected`] makes for one test. A connect waits up to 30 s.
const CONNECT_ATTEMPTS: usize = 3;

/// How long the first try waits for the server. A slow server gets [`ADMIN_LIMIT`] on the second try.
const FIRST_LIMIT: Duration = Duration::from_secs(2);

/// How long a connection to a server that must answer can take.
const ADMIN_LIMIT: Duration = Duration::from_secs(10);

/// How long one `CREATE DATABASE` can take. It normally takes less than a second.
const CREATE_LIMIT: Duration = Duration::from_secs(30);

/// How long the removal of a test database can take.
const DROP_LIMIT: Duration = Duration::from_secs(30);

/// How long the server runs without a client before it stops itself.
const IDLE_STOP_SECS: u32 = 180;

/// How long the container of a crashed server stays, so that `docker logs` still works.
const CRASH_LOG_SECS: u32 = 600;

/// The connection limit of the server. The `docker-containers` group runs at most 8 tests at one
/// time, and a pool holds at most 10 connections.
const MAX_CONNECTIONS: u32 = 500;

/// Brings an empty database to the schema of the tests. It panics on an error.
pub type Migrate = for<'a> fn(&'a DatabaseConnection) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// The shared server of the tests of one crate.
pub struct Suite {
    /// The name of the crate, from the characters a-z, 0-9 and `_`, at most 12. It is a part of the
    /// directory and of the template name.
    pub name: &'static str,
    /// The migrations of the template database.
    pub migrate: Migrate,
}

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
    /// The database of a container that serves this test only.
    pub fn own(node: ContainerAsync<Postgres>, url: String) -> Self {
        Self {
            url,
            server: Server::Own { _node: Box::new(node) },
        }
    }

    /// The `postgres://` URL of the database of this test.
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
            let remove = async {
                let admin = admin(&admin_url, ADMIN_LIMIT).await.map_err(|e| e.to_string())?;
                // FORCE ends the sessions that the pools of the test still hold.
                admin.execute_unprepared(&format!("DROP DATABASE {database} WITH (FORCE)")).await.map_err(|e| e.to_string())
            };
            runtime.block_on(async { tokio::time::timeout(DROP_LIMIT, remove).await.map_err(|e| e.to_string())? })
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

/// Whether a Postgres server answers at `address`. The port of a crashed server can stay open while
/// its container waits, so a TCP connect is not enough. The request is the `SSLRequest` of the
/// Postgres protocol, and the answer is one byte.
async fn answers(address: &str) -> std::io::Result<bool> {
    let mut stream = tokio::net::TcpStream::connect(address).await?;
    stream.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).await?;
    Ok(matches!(stream.read_u8().await?, b'N' | b'S'))
}

/// One connection to the `postgres` database of the server. sqlx tries again on a refused or a
/// closed connection until `limit` ends, so [`answers`] first finds a server that is gone at once.
async fn admin(url: &str, limit: Duration) -> Result<DatabaseConnection, DbErr> {
    let address = url.split(['@', '/']).nth(3).expect("a database URL has an address");
    let probe = tokio::time::timeout(limit, answers(address)).await;
    if !matches!(probe, Ok(Ok(true))) {
        return Err(DbErr::Custom(format!("no Postgres server at {address}: {probe:?}")));
    }
    let mut opts = ConnectOptions::new(url);
    opts.max_connections(1).acquire_timeout(limit);
    Database::connect(opts).await
}

impl Suite {
    /// A new database on the server of this run, copied from the migrated template. The outer `None`
    /// means that no server is shared here. The inner `None` means that Docker is missing and the
    /// policy of [`start_or_skip`] allows a skip.
    pub async fn database(&self) -> Option<Option<TestPostgres>> {
        let run = run_id()?;
        Some(self.database_of_run(&run, &self.run_dir()).await)
    }

    /// As [`Self::database`], but the database is empty: no migration ran in it.
    pub async fn empty_database(&self) -> Option<Option<TestPostgres>> {
        let run = run_id()?;
        Some(self.new_database(&run, &self.run_dir(), true).await)
    }

    /// [`Self::database`] and a pool on it. If the server goes away between the copy and the
    /// connect, the test gets a new database, so a test without a retry also survives this.
    pub async fn connected(&self) -> Option<Option<(TestPostgres, DatabaseConnection)>> {
        let mut causes = Vec::new();
        while causes.len() < CONNECT_ATTEMPTS {
            let Some(pg) = self.database().await? else { return Some(None) };
            match Database::connect(pg.url()).await {
                Ok(db) => return Some(Some((pg, db))),
                Err(e) => causes.push(format!("connect to the test database: {e}")),
            }
            eprintln!("{}", causes[causes.len() - 1]);
        }
        panic!("{}", causes.join("\n"))
    }

    /// [`Self::database`] for the run `run`, with the run files in `dir`. The tests of this module
    /// call it with a run of their own.
    pub async fn database_of_run(&self, run: &str, dir: &Path) -> Option<TestPostgres> {
        self.new_database(run, dir, false).await
    }

    async fn new_database(&self, run: &str, dir: &Path, empty: bool) -> Option<TestPostgres> {
        std::fs::create_dir_all(dir).expect("create the directory of the shared Postgres");
        let url_file = dir.join(format!("{run}.url"));
        let template = self.template_name(run);

        // The fast path takes no lock.
        if let Some(pg) = create(&url_file, &template, empty, FIRST_LIMIT).await {
            return Some(pg);
        }
        let _lock = lock(dir.join(format!("{run}.lock"))).await;
        // Another test can have started the server while this one waited for the lock.
        if let Some(pg) = create(&url_file, &template, empty, ADMIN_LIMIT).await {
            return Some(pg);
        }
        remove_old_files(dir);
        start_server(&url_file, &template, self.migrate).await?;
        Some(create(&url_file, &template, empty, ADMIN_LIMIT).await.expect("the shared Postgres stopped right after its start"))
    }

    /// The directory of the run files. The user name keeps two users of one host apart.
    fn run_dir(&self) -> PathBuf {
        let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
        let user: String = user.chars().filter(char::is_ascii_alphanumeric).collect();
        std::env::temp_dir().join(format!("paigasus-{}-test-postgres-{user}", self.name))
    }

    /// The migrated database that each test database is a copy of. The name holds the crate and the
    /// run id, so a copy succeeds only on the server of this suite in this run. Postgres cuts a name
    /// after 63 bytes.
    fn template_name(&self, run: &str) -> String {
        let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        assert!(self.name.len() <= 12 && self.name.chars().all(ok), "the suite name {:?} is not a short SQL name", self.name);
        let id: String = run.chars().filter(char::is_ascii_alphanumeric).take(40).collect();
        format!("{}_template_{}", self.name, id.to_ascii_lowercase())
    }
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

/// Removes the files of runs that are older than one day. An error does not matter: the next start
/// of a server tries again.
fn remove_old_files(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|age| age > Duration::from_secs(24 * 60 * 60)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Makes a database on the server that `url_file` names: a copy of the template, or an empty one.
/// `None` means that a new server is needed: there is no URL, the server is gone, or another server
/// answers on its port.
async fn create(url_file: &Path, template: &str, empty: bool, limit: Duration) -> Option<TestPostgres> {
    let admin_url = std::fs::read_to_string(url_file).ok()?;
    let admin = match admin(&admin_url, limit).await {
        Ok(admin) => admin,
        Err(e) => {
            eprintln!("the shared Postgres does not answer: {e}");
            return None;
        }
    };
    // The process id alone is not unique: the system uses an id again.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("the clock").as_nanos();
    let database = format!("t_{}_{nanos}", std::process::id());
    // An empty database has no template to miss, so a separate query finds a server of another run.
    let source = if empty { "template0" } else { template };
    let create = async {
        let known = Statement::from_string(DbBackend::Postgres, format!("SELECT 1 FROM pg_database WHERE datname = '{template}'"));
        if empty && admin.query_one_raw(known).await?.is_none() {
            return Ok(false);
        }
        admin.execute_unprepared(&format!("CREATE DATABASE {database} TEMPLATE {source}")).await.map(|_| true)
    };
    let Ok(created) = tokio::time::timeout(CREATE_LIMIT, create).await else {
        eprintln!("the shared Postgres made no database in {CREATE_LIMIT:?}");
        return None;
    };
    match created {
        Ok(true) => {}
        Ok(false) => {
            eprintln!("the shared Postgres is the server of another run");
            return None;
        }
        Err(e) => {
            assert!(needs_new_server(&e), "create the test database: {e}");
            eprintln!("the shared Postgres is not usable: {e}");
            return None;
        }
    }
    Some(TestPostgres {
        url: database_url(&admin_url, &database),
        server: Server::Shared { admin_url, database },
    })
}

/// Whether a failed copy means "not the server of this run" or "the server is gone". Any other
/// answer of the server, for example a full disk, is a real failure: a new server does not help.
fn needs_new_server(e: &DbErr) -> bool {
    // The pool got no connection: the server went away after the first connect.
    if matches!(e, DbErr::ConnectionAcquire(_)) {
        return true;
    }
    let (DbErr::Exec(RuntimeErr::SqlxError(cause)) | DbErr::Query(RuntimeErr::SqlxError(cause)) | DbErr::Conn(RuntimeErr::SqlxError(cause))) = e else {
        return false;
    };
    match &**cause {
        // 3D000: the template does not exist. 57P01 to 57P03: the server stops or starts.
        SqlxError::Database(e) => matches!(e.code().as_deref(), Some("3D000" | "57P01" | "57P02" | "57P03")),
        _ => true,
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
async fn start_server(url_file: &Path, template: &str, migrate: Migrate) -> Option<()> {
    let (node, admin_url, db) = start_container("the shared Postgres", server_image, ConnectOptions::new).await?;
    tokio::time::timeout(CREATE_LIMIT, db.execute_unprepared(&format!("CREATE DATABASE {template}")))
        .await
        .expect("create the template database in time")
        .expect("create the template database");
    let pool = connect_when_ready(ConnectOptions::new(database_url(&admin_url, template)), PG_READY_BUDGET)
        .await
        .expect("connect to the template database");
    migrate(&pool).await;
    pool.close().await.expect("close the template pool");
    // A copy fails while a session is connected to the template. This refuses every new session.
    db.execute_unprepared(&format!("ALTER DATABASE {template} WITH ALLOW_CONNECTIONS false"))
        .await
        .expect("close the template database");

    // A rename is atomic, so no test reads a half-written URL.
    let tmp = url_file.with_extension("tmp");
    std::fs::write(&tmp, &admin_url).expect("write the URL of the shared Postgres");
    std::fs::rename(&tmp, url_file).expect("publish the URL of the shared Postgres");
    // The server must live longer than this process. See the module comment for its end.
    std::mem::forget(node);
    Some(())
}

/// The image of the server. PID 1 is a small loop beside Postgres that stops an idle server. Only a
/// good answer of `psql` counts as idle: a busy server can refuse the query. After a crash the
/// container stays for [`CRASH_LOG_SECS`], because its removal also deletes the log. A server that was
/// never ready ends at once, so that the start fails at once. The query uses TCP: the server of the
/// init phase listens only on the Unix socket, so it does not count as ready.
fn server_image() -> ContainerRequest<Postgres> {
    let script = format!(
        r#"docker-entrypoint.sh postgres -c fsync=off -c max_connections={MAX_CONNECTIONS} &
server=$!
idle=0
ready=0
while kill -0 $server 2>/dev/null; do
  sleep 5
  clients=$(psql -h 127.0.0.1 -U postgres -Atc "SELECT count(*) FROM pg_stat_activity WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()" 2>/dev/null)
  if [ -n "$clients" ]; then ready=1; fi
  if [ "$clients" = 0 ]; then idle=$((idle + 5)); else idle=0; fi
  if [ $idle -ge {IDLE_STOP_SECS} ]; then kill -INT $server; break; fi
done
wait $server || [ $ready = 0 ] || sleep {CRASH_LOG_SECS}"#
    );
    postgres_image()
        .with_cmd(["sh", "-c", &script])
        .with_label("dev.paigasus.test", "shared-postgres")
        .with_shm_size(256 * 1024 * 1024)
        .with_host_config_modifier(|host| host.auto_remove = Some(true))
}

/// The tag of the Postgres image of the tests.
pub const POSTGRES_TAG: &str = "16-alpine";

/// The environment variable that gives another tag for one run, for example `18-alpine`, to run a
/// suite against the version of a deployment. CI does not set it.
const POSTGRES_TAG_VAR: &str = "PAIGASUS_TEST_POSTGRES_TAG";

/// The Postgres image of the tests.
pub fn postgres_image() -> ContainerRequest<Postgres> {
    let tag = std::env::var(POSTGRES_TAG_VAR).ok().filter(|tag| !tag.is_empty());
    Postgres::default().with_tag(tag.as_deref().unwrap_or(POSTGRES_TAG))
}

/// Starts a Postgres container of `image` and connects with the options that `options` makes from
/// its URL. It also returns that URL. [`StartFailure`] tells which failures get a new container. Each
/// failed container is removed before the next start. Panics with every cause when no start succeeds.
pub async fn start_container(what: &str, image: impl Fn() -> ContainerRequest<Postgres>, options: impl Fn(String) -> ConnectOptions) -> Option<(ContainerAsync<Postgres>, String, DatabaseConnection)> {
    let start = || async {
        let Some(node) = start_or_skip(image(), what).await else {
            return Ok(None);
        };
        let failure = match try_mapped_port(&node, 5432, "postgres", PG_PORT_BUDGET).await {
            Ok(port) => match connect_when_ready(options(url_of_port(port)), PG_READY_BUDGET).await {
                Ok(db) => return Ok(Some((node, url_of_port(port), db))),
                Err(failure) => failure,
            },
            Err(cause) => StartFailure::PortNotPublished(cause),
        };
        if let Err(e) = node.rm().await {
            eprintln!("{what}: the failed container was not removed: {e}");
        }
        Err(failure)
    };
    start_with_retry(what, PG_START_ATTEMPTS, start).await.unwrap_or_else(|causes| panic!("{causes}"))
}

/// The URL of the `postgres` database behind the host port `port`.
pub fn url_of_port(port: u16) -> String {
    format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres")
}

/// Connects to a just-started Postgres container, retrying until it actually accepts.
///
/// **Why this is not a bare `Database::connect(..).unwrap()`** (which is what it replaced): the
/// `testcontainers` Postgres ready-condition is log-based, and the official image logs
/// "ready to accept connections" *twice* — once at the end of its `initdb`/init-scripts phase,
/// then again after the real startup that follows. A container matched on the first line is
/// therefore reported ready while the server is still about to restart, so an immediate connect
/// races that restart and fails with a connection-refused/reset.
///
/// The race is old and pre-existing, but it is load-sensitive: it fires when many containers
/// start concurrently, and SMA-471 added twelve more Docker-backed tests to `paigasus-iam`, which
/// makes it fire measurably more often (observed here: `api_key_auth` failing 1 run in 3 at
/// `Database::connect`). Retrying is the standard fix and costs nothing on the happy path.
///
/// A protocol error means that another server answers on the host port, for example an HTTP server
/// of another process. A wait does not help then, so the function returns at once.
pub async fn connect_when_ready(opts: ConnectOptions, budget: Duration) -> Result<DatabaseConnection, StartFailure> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let e = match Database::connect(opts.clone()).await {
            Ok(db) => return Ok(db),
            Err(e) => e,
        };
        if matches!(&e, DbErr::Conn(RuntimeErr::SqlxError(cause)) if matches!(**cause, SqlxError::Protocol(_))) {
            return Err(StartFailure::WrongServer(e.to_string()));
        }
        if std::time::Instant::now() >= deadline {
            return Err(StartFailure::NotReady(format!("postgres did not accept connections within {budget:?}: {e}")));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_without_a_connection_needs_a_new_server() {
        assert!(needs_new_server(&DbErr::ConnectionAcquire(sea_orm::ConnAcquireErr::Timeout)));
        assert!(!needs_new_server(&DbErr::Custom("a full disk".to_owned())));
    }
}
