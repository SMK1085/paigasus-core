// SPDX-License-Identifier: Apache-2.0

//! The connector of the sandbox relay (SMA-925, spec §5.5 "The connector").
//!
//! The relay in the sandbox calls `connect` once for each connection of a command. The connector
//! connects to the proxy socket of the run. When the sidecar restarted, that socket is gone
//! (`ENOENT`) or nobody listens on it (`ECONNREFUSED`). Then the connector registers the run
//! again, writes the new CA bundle and connects to the new socket.
//!
//! Only one re-registration runs at a time, and at most one starts each second. Each has a fixed
//! 5 s limit. After `refused` the connector stops for good. After `close` it makes no new
//! registration. It never makes the run directory again.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::time::Instant;

use super::fs::write_bundle;
use crate::adapters::egress::{ControlCallError, RunRegistrar, RunRegistration};
use paigasus_egress_core::ControlErrorCode;

/// The fixed time limit of one re-registration. It is below the 10 s connect limit of the relay.
pub const REREGISTER_LIMIT: Duration = Duration::from_secs(5);
/// The shortest time between two re-registrations.
pub const REREGISTER_INTERVAL: Duration = Duration::from_secs(1);

/// The state that only the holder of the single-flight lock changes.
#[derive(Default)]
struct Flight {
    /// The time and the result of the last re-registration.
    last: Option<(Instant, Result<PathBuf, String>)>,
}

struct Shared {
    registrar: Arc<dyn RunRegistrar>,
    reg: RunRegistration,
    run_dir: PathBuf,
    roots: Arc<[u8]>,
    /// The current proxy socket of the run.
    socket: Mutex<PathBuf>,
    /// Set by `close`. No new registration starts after it.
    closed: AtomicBool,
    /// Set after `refused`. Every later connection fails at once.
    stopped: AtomicBool,
    /// The single-flight lock of the re-registration. Waiters queue on it.
    flight: tokio::sync::Mutex<Flight>,
}

impl Shared {
    fn current(&self) -> PathBuf {
        self.socket.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn halted(&self) -> Option<io::Error> {
        if self.closed.load(Ordering::SeqCst) {
            Some(io::Error::other("the sandbox run is closed"))
        } else if self.stopped.load(Ordering::SeqCst) {
            Some(io::Error::other("the egress sidecar refused the sandbox run"))
        } else {
            None
        }
    }
}

/// The connector of one run. A clone shares the state.
#[derive(Clone)]
pub struct RunSocketConnector {
    shared: Arc<Shared>,
}

impl RunSocketConnector {
    /// `socket` is the proxy socket of the first registration. `run_dir` is the directory that
    /// holds the CA bundle. It must exist: the connector never makes it.
    #[must_use]
    pub fn new(registrar: Arc<dyn RunRegistrar>, reg: RunRegistration, socket: PathBuf, run_dir: PathBuf, roots: Arc<[u8]>) -> Self {
        RunSocketConnector {
            shared: Arc::new(Shared {
                registrar,
                reg,
                run_dir,
                roots,
                socket: Mutex::new(socket),
                closed: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
                flight: tokio::sync::Mutex::new(Flight::default()),
            }),
        }
    }

    /// Open a stream to the proxy socket of the run. Re-register once if the socket is gone.
    pub async fn connect(&self) -> io::Result<UnixStream> {
        if let Some(e) = self.shared.halted() {
            return Err(e);
        }
        let seen = self.shared.current();
        match UnixStream::connect(&seen).await {
            Ok(stream) => Ok(stream),
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                let path = self.reregister(&seen).await?;
                // One more try only. A second failure is the connect error.
                UnixStream::connect(path).await
            }
            Err(e) => Err(e),
        }
    }

    /// Set `closed`. From now on the connector makes no new registration.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::SeqCst);
    }

    /// True after the sidecar answered `refused` to a re-registration.
    #[cfg(test)]
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.shared.stopped.load(Ordering::SeqCst)
    }

    /// Wait until no re-registration runs. Call it after `close`: then no re-registration can
    /// start, and none can register the run again or write a bundle after this returns.
    pub(super) async fn settle(&self) {
        drop(self.shared.flight.lock().await);
    }

    /// True when no re-registration runs now. Call it after `close`.
    pub(super) fn is_settled(&self) -> bool {
        self.shared.flight.try_lock().is_ok()
    }

    async fn reregister(&self, seen: &Path) -> io::Result<PathBuf> {
        let s = &self.shared;
        let mut flight = s.flight.lock().await;
        // First: a closed or stopped connector returns no path, also not the path of another caller.
        if let Some(e) = s.halted() {
            return Err(e);
        }
        let current = s.current();
        if current != seen {
            // Another caller registered again while this one waited.
            return Ok(current);
        }
        if let Some((at, result)) = &flight.last
            && at.elapsed() < REREGISTER_INTERVAL
        {
            return result.clone().map_err(io::Error::other);
        }
        let reply = match tokio::time::timeout(REREGISTER_LIMIT, s.registrar.register(&s.reg, REREGISTER_LIMIT)).await {
            Ok(reply) => reply,
            Err(_) => Err(ControlCallError::Unreachable),
        };
        let result = match reply {
            Ok(reply) => self.store(reply.socket_path.into(), reply.ca_pem).await,
            Err(ControlCallError::Code(ControlErrorCode::Refused)) => {
                s.stopped.store(true, Ordering::SeqCst);
                Err("the egress sidecar refused the sandbox run".to_owned())
            }
            Err(e) => Err(format!("the re-registration of the sandbox run failed: {e:?}")),
        };
        flight.last = Some((Instant::now(), result.clone()));
        result.map_err(io::Error::other)
    }

    /// Write the new bundle, then make the new socket the current one. Each step checks `closed`
    /// first. The caller holds the single-flight lock.
    async fn store(&self, socket: PathBuf, ca_pem: String) -> Result<PathBuf, String> {
        let s = &self.shared;
        if let Some(e) = s.halted() {
            return Err(e.to_string());
        }
        let (dir, roots) = (s.run_dir.clone(), Arc::clone(&s.roots));
        match tokio::task::spawn_blocking(move || write_bundle(&dir, &ca_pem, &roots)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("the CA bundle write failed: {e}")),
            Err(e) => return Err(format!("the CA bundle write did not end: {e}")),
        }
        if let Some(e) = s.halted() {
            return Err(e.to_string());
        }
        *s.socket.lock().unwrap_or_else(PoisonError::into_inner) = socket.clone();
        Ok(socket)
    }

    #[cfg(test)]
    pub(crate) fn socket_path(&self) -> PathBuf {
        self.shared.current()
    }
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
impl paigasus_helikon::tools::RelayConnector for RunSocketConnector {
    fn connect(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = io::Result<UnixStream>> + Send>> {
        let me = self.clone();
        Box::pin(async move { me.connect().await })
    }
}

/// A scripted registrar for the tests of the sandbox adapter.
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
    use paigasus_egress_core::RegisteredReply;
    use tokio::sync::Semaphore;
    use uuid::Uuid;

    use crate::adapters::egress::{ControlCallError, RunRegistrar, RunRegistration};

    /// A registrar with call counters, a gate and scripted replies.
    pub(crate) struct FakeRegistrar {
        pub(crate) registers: AtomicUsize,
        pub(crate) unregisters: AtomicUsize,
        /// The calls in order: `register` or `unregister`.
        pub(crate) calls: Mutex<Vec<&'static str>>,
        /// The arguments of each register call.
        pub(crate) seen: Mutex<Vec<RunRegistration>>,
        /// An unregister call records whether this path exists at that time.
        pub(crate) watch: Mutex<Option<std::path::PathBuf>>,
        pub(crate) saw_dir: Mutex<Vec<bool>>,
        /// A register call waits for one permit. `None` means no gate.
        gate: Option<Semaphore>,
        /// A register call never answers.
        silent: bool,
        /// An unregister call never answers.
        silent_unregister: bool,
        replies: Mutex<VecDeque<Result<RegisteredReply, ControlCallError>>>,
        unregister_reply: Result<(), ControlCallError>,
    }

    impl FakeRegistrar {
        pub(crate) fn new() -> Self {
            FakeRegistrar {
                registers: AtomicUsize::new(0),
                unregisters: AtomicUsize::new(0),
                calls: Mutex::new(Vec::new()),
                seen: Mutex::new(Vec::new()),
                watch: Mutex::new(None),
                saw_dir: Mutex::new(Vec::new()),
                gate: None,
                silent: false,
                silent_unregister: false,
                replies: Mutex::new(VecDeque::new()),
                unregister_reply: Ok(()),
            }
        }

        /// Register calls wait until `open_gate`.
        pub(crate) fn gated(mut self) -> Self {
            self.gate = Some(Semaphore::new(0));
            self
        }

        pub(crate) fn silent(mut self) -> Self {
            self.silent = true;
            self
        }

        pub(crate) fn silent_unregister(mut self) -> Self {
            self.silent_unregister = true;
            self
        }

        pub(crate) fn failing_unregister(mut self) -> Self {
            self.unregister_reply = Err(ControlCallError::Unreachable);
            self
        }

        /// Add a reply. With no reply left, a register call answers `Unreachable`.
        pub(crate) fn reply(self, reply: Result<RegisteredReply, ControlCallError>) -> Self {
            self.replies.lock().unwrap().push_back(reply);
            self
        }

        pub(crate) fn open_gate(&self) {
            if let Some(gate) = &self.gate {
                gate.add_permits(Semaphore::MAX_PERMITS / 2);
            }
        }

        pub(crate) fn registers(&self) -> usize {
            self.registers.load(Ordering::SeqCst)
        }

        pub(crate) fn unregisters(&self) -> usize {
            self.unregisters.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl RunRegistrar for FakeRegistrar {
        async fn register(&self, reg: &RunRegistration, _limit: Duration) -> Result<RegisteredReply, ControlCallError> {
            self.registers.fetch_add(1, Ordering::SeqCst);
            self.calls.lock().unwrap().push("register");
            self.seen.lock().unwrap().push(reg.clone());
            if let Some(gate) = &self.gate {
                gate.acquire().await.expect("the gate is open").forget();
            }
            if self.silent {
                std::future::pending::<()>().await;
            }
            self.replies.lock().unwrap().pop_front().unwrap_or(Err(ControlCallError::Unreachable))
        }

        async fn unregister(&self, _run_id: Uuid, _limit: Duration) -> Result<(), ControlCallError> {
            self.unregisters.fetch_add(1, Ordering::SeqCst);
            self.calls.lock().unwrap().push("unregister");
            if let Some(path) = self.watch.lock().unwrap().as_ref() {
                self.saw_dir.lock().unwrap().push(path.exists());
            }
            if self.silent_unregister {
                std::future::pending::<()>().await;
            }
            self.unregister_reply
        }
    }

    pub(crate) fn registration() -> RunRegistration {
        RunRegistration {
            run_id: Uuid::from_u128(0x925),
            inbox_id: Uuid::from_u128(0x926),
            lease_token: 7,
            deadline: DateTime::parse_from_rfc3339("2026-12-17T10:00:00Z").unwrap().with_timezone(&Utc),
        }
    }

    pub(crate) fn registered(socket: &std::path::Path, ca_pem: &str) -> Result<RegisteredReply, ControlCallError> {
        Ok(RegisteredReply {
            socket_path: socket.to_string_lossy().into_owned(),
            ca_pem: ca_pem.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use tokio::net::UnixListener;

    use super::fake::{FakeRegistrar, registered, registration};
    use super::*;

    const ROOTS: &[u8] = b"-----ROOTS-----\n";

    struct Fixture {
        dir: tempfile::TempDir,
        registrar: Arc<FakeRegistrar>,
        connector: RunSocketConnector,
    }

    impl Fixture {
        fn run_dir(&self) -> PathBuf {
            self.dir.path().join("run")
        }
        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }
    }

    /// A connector whose first socket is `first` in a new temporary directory.
    fn fixture(registrar: FakeRegistrar, first: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("run")).unwrap();
        let registrar = Arc::new(registrar);
        let connector = RunSocketConnector::new(
            Arc::clone(&registrar) as Arc<dyn RunRegistrar>,
            registration(),
            dir.path().join(first),
            dir.path().join("run"),
            Arc::from(ROOTS),
        );
        Fixture { dir, registrar, connector }
    }

    /// A listener that accepts every connection and keeps it.
    fn listen(path: &Path) {
        let listener = UnixListener::bind(path).expect("bind");
        tokio::spawn(async move {
            let mut kept = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                kept.push(stream);
            }
        });
    }

    async fn wait_for(cond: impl Fn() -> bool) {
        for _ in 0..1000 {
            if cond() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the condition did not hold");
    }

    #[tokio::test]
    async fn a_live_socket_connects_with_no_register() {
        let f = fixture(FakeRegistrar::new(), "first.sock");
        listen(&f.path("first.sock"));
        f.connector.connect().await.expect("a stream");
        assert_eq!(f.registrar.registers(), 0);
    }

    #[tokio::test]
    async fn a_missing_socket_reregisters_once_and_connects() {
        let dir = tempfile::tempdir().unwrap();
        let new_sock = dir.path().join("new.sock");
        let f = fixture(FakeRegistrar::new().reply(registered(&new_sock, "NEW-CA\n")), "gone.sock");
        listen(&new_sock);
        f.connector.connect().await.expect("a stream");
        assert_eq!(f.registrar.registers(), 1);
        assert_eq!(f.registrar.seen.lock().unwrap()[0], registration());
        assert_eq!(f.connector.socket_path(), new_sock);
        let bundle = std::fs::read(f.run_dir().join("ca-bundle.pem")).unwrap();
        assert!(bundle.starts_with(b"NEW-CA\n"), "{}", String::from_utf8_lossy(&bundle));
        assert!(bundle.ends_with(ROOTS));
        // The next connection uses the new socket with no register.
        f.connector.connect().await.expect("a stream");
        assert_eq!(f.registrar.registers(), 1);
    }

    #[tokio::test]
    async fn concurrent_connections_share_one_reregister() {
        let dir = tempfile::tempdir().unwrap();
        let new_sock = dir.path().join("new.sock");
        let f = fixture(FakeRegistrar::new().gated().reply(registered(&new_sock, "CA\n")), "gone.sock");
        listen(&new_sock);
        let mut tasks = Vec::new();
        for _ in 0..20 {
            let c = f.connector.clone();
            tasks.push(tokio::spawn(async move { c.connect().await }));
        }
        let registrar = Arc::clone(&f.registrar);
        wait_for(|| registrar.registers() == 1).await;
        // Let the other 19 reach the lock.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        f.registrar.open_gate();
        for task in tasks {
            task.await.unwrap().expect("a stream");
        }
        assert_eq!(f.registrar.registers(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_failure_inside_one_second_uses_the_last_result() {
        let f = fixture(FakeRegistrar::new().reply(Err(ControlCallError::Unreachable)), "gone.sock");
        assert!(f.connector.connect().await.is_err());
        tokio::time::advance(Duration::from_millis(500)).await;
        assert!(f.connector.connect().await.is_err());
        assert_eq!(f.registrar.registers(), 1);
        // After the interval a new re-registration starts.
        tokio::time::advance(Duration::from_millis(600)).await;
        assert!(f.connector.connect().await.is_err());
        assert_eq!(f.registrar.registers(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_reregister_has_a_five_second_limit() {
        let f = fixture(FakeRegistrar::new().silent(), "gone.sock");
        let start = Instant::now();
        assert!(f.connector.connect().await.is_err());
        assert!(start.elapsed() >= REREGISTER_LIMIT, "{:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
        assert_eq!(f.registrar.registers(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn refused_stops_the_connector_for_good() {
        let f = fixture(FakeRegistrar::new().reply(Err(ControlCallError::Code(ControlErrorCode::Refused))), "gone.sock");
        assert!(f.connector.connect().await.is_err());
        assert!(f.connector.is_stopped());
        // Also after the interval, and also with a live socket: the connector fails at once.
        tokio::time::advance(Duration::from_secs(5)).await;
        listen(&f.path("gone.sock"));
        let e = f.connector.connect().await.expect_err("stopped");
        assert!(e.to_string().contains("refused"), "{e}");
        assert_eq!(f.registrar.registers(), 1);
    }

    #[tokio::test]
    async fn closed_makes_no_new_registration() {
        let f = fixture(FakeRegistrar::new(), "gone.sock");
        f.connector.close();
        assert!(f.connector.connect().await.is_err());
        assert_eq!(f.registrar.registers(), 0);
        assert!(!f.connector.is_stopped());

        // A close during a register: the result is not stored.
        let dir = tempfile::tempdir().unwrap();
        let new_sock = dir.path().join("new.sock");
        let f = fixture(FakeRegistrar::new().gated().reply(registered(&new_sock, "CA\n")), "gone.sock");
        listen(&new_sock);
        let c = f.connector.clone();
        let task = tokio::spawn(async move { c.connect().await });
        let registrar = Arc::clone(&f.registrar);
        wait_for(|| registrar.registers() == 1).await;
        assert!(!f.connector.is_settled());
        f.connector.close();
        f.registrar.open_gate();
        assert!(task.await.unwrap().is_err());
        f.connector.settle().await;
        assert_eq!(f.connector.socket_path(), f.path("gone.sock"));
        assert!(!f.run_dir().join("ca-bundle.pem").exists());
    }

    /// A caller that waited on the flight lock finds a new socket or a cached result. If the
    /// connector closed or stopped meanwhile, the caller gets the error and no path.
    #[tokio::test]
    async fn a_halted_connector_returns_no_path_from_the_reregister() {
        for stop in [false, true] {
            let f = fixture(FakeRegistrar::new(), "new.sock");
            let gone = f.path("gone.sock");
            assert_eq!(f.connector.reregister(&gone).await.expect("the path of another caller"), f.path("new.sock"));
            // A cached good result of the last second.
            let same = f.path("new.sock");
            f.connector.shared.flight.lock().await.last = Some((Instant::now(), Ok(same.clone())));
            assert_eq!(f.connector.reregister(&same).await.expect("the cached path"), same);
            if stop {
                f.connector.shared.stopped.store(true, Ordering::SeqCst);
            } else {
                f.connector.close();
            }
            assert!(f.connector.reregister(&gone).await.is_err(), "stop={stop}: the path of another caller");
            assert!(f.connector.reregister(&same).await.is_err(), "stop={stop}: the cached path");
            assert_eq!(f.registrar.registers(), 0);
        }
    }

    #[tokio::test]
    async fn a_missing_run_dir_fails_the_reregister() {
        let dir = tempfile::tempdir().unwrap();
        let new_sock = dir.path().join("new.sock");
        let f = fixture(FakeRegistrar::new().reply(registered(&new_sock, "CA\n")), "gone.sock");
        listen(&new_sock);
        std::fs::remove_dir(f.run_dir()).unwrap();
        let e = f.connector.connect().await.expect_err("no run dir");
        assert!(e.to_string().contains("bundle"), "{e}");
        assert!(!f.run_dir().exists());
        assert_eq!(f.connector.socket_path(), f.path("gone.sock"));
        assert_eq!(f.registrar.registers(), 1);
    }

    /// A path under a regular file fails with `ENOTDIR`. A regular file itself is not used: Linux
    /// answers `ECONNREFUSED` for a connect to a file that is not a socket.
    #[tokio::test]
    async fn another_connect_error_is_returned_as_is() {
        let f = fixture(FakeRegistrar::new(), "file/run.sock");
        std::fs::write(f.path("file"), b"x").unwrap();
        let e = f.connector.connect().await.expect_err("not a directory");
        assert_eq!(e.raw_os_error(), Some(nix::errno::Errno::ENOTDIR as i32), "{e}");
        assert_eq!(f.registrar.registers(), 0);
        assert!(!f.registrar.calls.lock().unwrap().contains(&"register"));
        assert_eq!(f.registrar.unregisters.load(Ordering::SeqCst), 0);
    }
}
