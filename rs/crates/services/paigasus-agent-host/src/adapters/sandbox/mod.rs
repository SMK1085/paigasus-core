// SPDX-License-Identifier: Apache-2.0

//! The sandbox adapter of the bash tool (SMA-925).
//!
//! `SidecarSandboxProvider::open` registers the run at the egress sidecar, makes the run
//! directory, writes the CA bundle, reads the description data and builds the backend (spec §5.5).
//! A guard exists from the moment the registration succeeds. So every later failure, a dropped
//! future or a panic also unregisters the run and deletes its directory (anti-goal A7).
//!
//! A smaller guard covers the register call itself. If the result of the call is unknown (a time
//! limit, a lost or broken answer, a dropped future), the sidecar can hold the registration. Then
//! the guard starts one unregister in the background. `open` does not wait for it. If that
//! unregister also fails, or the sidecar handles it before the register, the re-check of the
//! sidecar removes the run when the lease is gone or the deadline passed.

#[cfg(unix)]
pub mod fs;

pub mod backend;
pub mod connector;
pub mod description;
pub mod env;
pub mod probe;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_egress_core::ControlErrorCode;
use paigasus_helikon::tools::ExecutionBackend;
use uuid::Uuid;

use self::backend::{BackendFactory, BackendSpec, SandboxLimits};
use self::connector::RunSocketConnector;
use self::description::{DescriptionSource, bash_description};
use crate::adapters::egress::{ControlCallError, RunRegistrar, RunRegistration};
use crate::application::sandbox::{SandboxOpen, SandboxOpenError, SandboxProvider, SandboxRun};

/// The `warn` line of the guard. A normal run never logs it.
pub const GUARD_WARNING: &str = "the sandbox guard ran: a run ended with no close";

/// The read-only value that the Bash tool of one run uses. The adapter keeps no copy of it after
/// the run ends.
#[derive(Clone)]
pub struct SandboxTooling {
    pub backend: Arc<dyn ExecutionBackend>,
    pub description: Arc<str>,
}

/// The settings of the provider.
#[derive(Debug, Clone)]
pub struct SandboxSettings {
    pub workspace_dir: PathBuf,
    pub rootfs_dir: PathBuf,
    pub limits: SandboxLimits,
    /// The time limit of `RegisterRun` and `UnregisterRun` (`[egress].seal_timeout_secs`).
    pub control_limit: Duration,
    /// More fixed variables of the sandbox env. Only the test model sets one.
    pub extra_env: Vec<(String, String)>,
}

/// The provider that registers each run at the egress sidecar.
pub struct SidecarSandboxProvider {
    registrar: Arc<dyn RunRegistrar>,
    description: Arc<dyn DescriptionSource>,
    backend: Arc<dyn BackendFactory>,
    /// The WebPKI roots of the root file system, read once at boot.
    roots: Arc<[u8]>,
    settings: SandboxSettings,
}

impl SidecarSandboxProvider {
    #[must_use]
    pub fn new(registrar: Arc<dyn RunRegistrar>, description: Arc<dyn DescriptionSource>, backend: Arc<dyn BackendFactory>, roots: Arc<[u8]>, settings: SandboxSettings) -> Self {
        SidecarSandboxProvider {
            registrar,
            description,
            backend,
            roots,
            settings,
        }
    }

    /// Steps 2 to 7 of `open`. The guard of the caller cleans up after an error.
    async fn prepare(&self, req: &SandboxOpen, ca_pem: String, connector: &RunSocketConnector, setup: &SetupLock) -> Result<SandboxTooling, SandboxOpenError> {
        let run_id = req.run.uuid();
        let workspace_dir = self.settings.workspace_dir.clone();
        let run_dir = setup_step(setup, move || fs::make_run_dir(&workspace_dir, run_id))
            .await
            .map_err(|e| SandboxOpenError::LocalIo(format!("the run directory: {e}")))?;
        let (root, roots) = (run_dir.root.clone(), Arc::clone(&self.roots));
        setup_step(setup, move || fs::write_bundle(&root, &ca_pem, &roots))
            .await
            .map_err(|e| SandboxOpenError::LocalIo(format!("the CA bundle: {e}")))?;
        let data = self.description.read(req.org, req.principal.uuid(), &req.agent).await.map_err(SandboxOpenError::DescriptionRead)?;
        let placeholders: Vec<String> = data.credentials.iter().filter_map(|c| c.placeholder_env.clone()).collect();
        let spec = BackendSpec {
            work_dir: run_dir.work,
            rootfs_dir: self.settings.rootfs_dir.clone(),
            bundle: run_dir.bundle,
            env: env::sandbox_env(&placeholders, &self.settings.extra_env),
            limits: self.settings.limits,
        };
        let (factory, connector) = (Arc::clone(&self.backend), connector.clone());
        let backend = match tokio::task::spawn_blocking(move || factory.build(spec, connector)).await {
            Ok(result) => result.map_err(SandboxOpenError::Build)?,
            Err(e) => return Err(SandboxOpenError::Build(format!("the build task did not end: {e}"))),
        };
        Ok(SandboxTooling {
            backend,
            description: bash_description(&data).into(),
        })
    }
}

/// Run a blocking file system step on the blocking pool.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(format!("the blocking task did not end: {e}"))))
}

/// The lock of the file system steps of `open`. A step holds it until the step ends, also when the
/// future of `open` is dropped. The guard takes it before it deletes the run directory, so a
/// detached step cannot make the directory again after the delete (anti-goal A7).
type SetupLock = Arc<tokio::sync::Mutex<()>>;

/// Run one file system step of `open` on the blocking pool, under the setup lock.
async fn setup_step<T: Send + 'static>(setup: &SetupLock, f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> std::io::Result<T> {
    let held = Arc::clone(setup).lock_owned().await;
    blocking(move || {
        let _held = held;
        f()
    })
    .await
}

/// The open error of a failed `RegisterRun` (ruling R14).
fn register_error(e: ControlCallError) -> SandboxOpenError {
    match e {
        ControlCallError::Unreachable => SandboxOpenError::Unreachable,
        ControlCallError::Protocol => SandboxOpenError::Protocol,
        ControlCallError::Code(ControlErrorCode::Refused) => SandboxOpenError::Refused,
        ControlCallError::Code(ControlErrorCode::BadRequest) => SandboxOpenError::BadRequest,
        ControlCallError::Code(code) => SandboxOpenError::Sidecar(code),
    }
}

#[async_trait]
impl SandboxProvider for SidecarSandboxProvider {
    async fn open(&self, req: &SandboxOpen) -> Result<Box<dyn SandboxRun>, SandboxOpenError> {
        let reg = RunRegistration {
            run_id: req.run.uuid(),
            inbox_id: req.inbox.uuid(),
            lease_token: req.lease_token.0,
            deadline: req.deadline,
        };
        let limit = self.settings.control_limit;
        // From here to the disarm, the sidecar can hold a registration that `open` does not know of.
        let mut pending = RegisterGuard {
            armed: Some((Arc::clone(&self.registrar), reg.run_id, limit)),
        };
        // The registrar applies the limit too. This bound holds also for a registrar that does not.
        let reply = match tokio::time::timeout(limit, self.registrar.register(&reg, limit)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(e)) => {
                // A code is a definite refusal: the sidecar holds no registration.
                if matches!(e, ControlCallError::Code(_)) {
                    pending.disarm();
                }
                return Err(register_error(e));
            }
            Err(_) => return Err(SandboxOpenError::Unreachable),
        };
        // Step 1 ends here. The guard exists before the next `await`.
        let root = self.settings.workspace_dir.join(reg.run_id.to_string());
        let connector = RunSocketConnector::new(Arc::clone(&self.registrar), reg, PathBuf::from(reply.socket_path), root.clone(), Arc::clone(&self.roots));
        let setup = SetupLock::default();
        let guard = RunGuard {
            armed: Some(Armed {
                connector: connector.clone(),
                setup: Arc::clone(&setup),
                registrar: Arc::clone(&self.registrar),
                run_id: req.run.uuid(),
                root,
                control_limit: limit,
            }),
        };
        // `guard` owns the cleanup now. There is no `await` between the reply and this line.
        pending.disarm();
        match self.prepare(req, reply.ca_pem, &connector, &setup).await {
            Ok(tooling) => Ok(Box::new(SidecarSandboxRun { tooling, guard })),
            Err(e) => {
                // Close the half-open run with the code of `close`, then return the error.
                guard.close().await;
                Err(e)
            }
        }
    }
}

/// Covers the register call of `open`. If it drops while it is armed, the result of the call is
/// unknown, and it starts one unregister in the background. A `run_id` is new for each claim, so a
/// late unregister cannot remove the registration of a retry.
struct RegisterGuard {
    armed: Option<(Arc<dyn RunRegistrar>, Uuid, Duration)>,
}

impl RegisterGuard {
    /// The result of the register call is known, or `RunGuard` owns the cleanup.
    fn disarm(&mut self) {
        self.armed = None;
    }
}

impl Drop for RegisterGuard {
    fn drop(&mut self) {
        let Some((registrar, run_id, limit)) = self.armed.take() else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(run = %run_id, "the sandbox sent no unregister after a register call with no known result, because there is no runtime. The sidecar removes the run when the lease is gone");
            return;
        };
        handle.spawn(async move {
            // The registrar applies the limit too. This bound holds also for one that does not.
            let result = tokio::time::timeout(limit, registrar.unregister(run_id, limit)).await.unwrap_or(Err(ControlCallError::Unreachable));
            if let Err(e) = result {
                tracing::warn!(run = %run_id, error = ?e, "the sandbox could not unregister the run after a register call with no known result. The sidecar removes the run when the lease is gone");
            }
        });
    }
}

/// One open run of the sidecar provider.
struct SidecarSandboxRun {
    tooling: SandboxTooling,
    guard: RunGuard,
}

#[async_trait]
impl SandboxRun for SidecarSandboxRun {
    fn tooling(&self) -> SandboxTooling {
        self.tooling.clone()
    }

    async fn close(self: Box<Self>) {
        let SidecarSandboxRun { tooling, guard } = *self;
        drop(tooling);
        guard.close().await;
    }
}

/// What the guard must clean up.
struct Armed {
    connector: RunSocketConnector,
    /// The lock of the file system steps of `open`.
    setup: SetupLock,
    registrar: Arc<dyn RunRegistrar>,
    run_id: Uuid,
    /// `<workspace_dir>/<run_id>`.
    root: PathBuf,
    control_limit: Duration,
}

/// Cleans up a run that ends with no `close`. `close` disarms it only at its end: if the future
/// of `close` is dropped, the guard still runs.
struct RunGuard {
    armed: Option<Armed>,
}

impl RunGuard {
    /// Spec §5.5 `close`: set `closed`, unregister, delete the run directory, disarm.
    async fn close(mut self) {
        if let Some(a) = &self.armed {
            a.connector.close();
            // No re-registration can register the run again or write a bundle after this.
            a.connector.settle().await;
            drop(a.setup.lock().await);
            if let Err(e) = a.registrar.unregister(a.run_id, a.control_limit).await {
                tracing::warn!(run = %a.run_id, error = ?e, "the sandbox could not unregister the run. The sidecar removes it when the lease is gone");
            }
            let root = a.root.clone();
            if let Err(e) = blocking(move || fs::remove_tree(&root)).await {
                tracing::warn!(run = %a.run_id, error = %e, "the sandbox could not delete the run directory");
            }
        }
        self.armed = None;
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        let Some(a) = self.armed.take() else {
            return;
        };
        a.connector.close();
        tracing::warn!(run = %a.run_id, "{GUARD_WARNING}");
        let run_id = a.run_id;
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            // No runtime: delete on a thread of its own. The unregister needs a runtime, so it
            // does not run. The sidecar removes the run when the lease is gone.
            let (root, setup) = (a.root, a.setup);
            std::thread::spawn(move || {
                drop(setup.blocking_lock());
                remove_or_warn(&root, run_id);
            });
            return;
        };
        if a.connector.is_settled() && a.setup.try_lock().is_ok() {
            let root = a.root.clone();
            drop(handle.spawn_blocking(move || remove_or_warn(&root, run_id)));
            handle.spawn(async move { unregister_or_warn(&a).await });
        } else {
            // A re-registration or a file system step of `open` runs now. Wait for its end, so
            // that it cannot make the directory or write a bundle after the delete, or register
            // the run after the unregister.
            handle.spawn(async move {
                a.connector.settle().await;
                drop(a.setup.lock().await);
                let root = a.root.clone();
                let _ = tokio::task::spawn_blocking(move || remove_or_warn(&root, run_id)).await;
                unregister_or_warn(&a).await;
            });
        }
    }
}

fn remove_or_warn(root: &std::path::Path, run_id: Uuid) {
    if let Err(e) = fs::remove_tree(root) {
        tracing::warn!(run = %run_id, error = %e, "the sandbox guard could not delete the run directory");
    }
}

async fn unregister_or_warn(a: &Armed) {
    if let Err(e) = a.registrar.unregister(a.run_id, a.control_limit).await {
        tracing::warn!(run = %a.run_id, error = ?e, "the sandbox guard could not unregister the run");
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId, RunId};
    use paigasus_agent_host_core::run::LeaseToken;
    use paigasus_helikon::core::ToolError;
    use paigasus_helikon::tools::{ExecOutput, ExecRequest, Isolation, SandboxGuarantees};
    use paigasus_logging::test_support::capture_logs;
    use tokio::sync::Semaphore;

    use super::connector::fake::{FakeRegistrar, registered};
    use super::description::{CredentialLine, DescriptionData};
    use super::*;
    use crate::adapters::egress::{ControlClient, SidecarRunRegistrar};

    const ROOTS: &[u8] = b"-----ROOTS-----\n";
    const CA: &str = "-----RUN CA-----\n";
    const SOCKET: &str = "/run/paigasus-egress/runs/r.sock";

    struct StubBackend;

    #[async_trait]
    impl ExecutionBackend for StubBackend {
        async fn run(&self, _req: ExecRequest) -> Result<ExecOutput, ToolError> {
            Err(ToolError::Denied { reason: "stub".to_owned() })
        }
        fn guarantees(&self) -> SandboxGuarantees {
            SandboxGuarantees::new(Isolation::None, Isolation::None, Isolation::None, "stub")
        }
    }

    /// Records each spec. Fails when `fail` is set.
    #[derive(Default)]
    struct FakeFactory {
        specs: Mutex<Vec<BackendSpec>>,
        fail: Option<String>,
    }

    impl BackendFactory for FakeFactory {
        fn build(&self, spec: BackendSpec, _connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String> {
            self.specs.lock().unwrap().push(spec);
            match &self.fail {
                Some(e) => Err(e.clone()),
                None => Ok(Arc::new(StubBackend)),
            }
        }
    }

    /// Answers `data`, or `error`. With a gate, a read waits for a permit that never comes.
    struct FakeDescription {
        reads: AtomicUsize,
        gate: Option<Semaphore>,
        error: Option<String>,
    }

    impl FakeDescription {
        fn new() -> Self {
            FakeDescription {
                reads: AtomicUsize::new(0),
                gate: None,
                error: None,
            }
        }
    }

    #[async_trait]
    impl DescriptionSource for FakeDescription {
        async fn read(&self, _org: Uuid, _principal: Uuid, _agent: &AgentId) -> Result<DescriptionData, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                let _permit = gate.acquire().await;
            }
            if let Some(e) = &self.error {
                return Err(e.clone());
            }
            Ok(DescriptionData {
                credentials: vec![CredentialLine {
                    name: "github".to_owned(),
                    hosts: vec!["api.github.com:443".to_owned()],
                    placeholder_env: Some("GITHUB_TOKEN".to_owned()),
                }],
                egress_domains: vec!["pypi.org".to_owned()],
            })
        }
    }

    struct Fixture {
        ws: tempfile::TempDir,
        registrar: Arc<FakeRegistrar>,
        description: Arc<FakeDescription>,
        factory: Arc<FakeFactory>,
        provider: SidecarSandboxProvider,
    }

    impl Fixture {
        fn run_root(&self) -> PathBuf {
            self.ws.path().join(request().run.uuid().to_string())
        }
    }

    fn limits() -> SandboxLimits {
        SandboxLimits {
            timeout: Duration::from_secs(30),
            max_output_bytes: 65536,
            cpu_seconds: None,
            file_size_bytes: None,
            address_space_bytes: None,
            tmp_size_bytes: 1 << 24,
            max_processes: 64,
            max_open_files: 256,
            max_relay_connections: 8,
        }
    }

    fn settings(ws: &std::path::Path) -> SandboxSettings {
        SandboxSettings {
            workspace_dir: ws.to_path_buf(),
            rootfs_dir: PathBuf::from("/opt/paigasus/rootfs"),
            limits: limits(),
            control_limit: Duration::from_secs(1),
            extra_env: Vec::new(),
        }
    }

    /// A fixture over any registrar. Its `registrar` field is a fresh fake that the provider does
    /// not use; `fixture` replaces it with the one that the provider uses.
    fn fixture_with(registrar: Arc<dyn RunRegistrar>, description: FakeDescription, factory: FakeFactory) -> Fixture {
        let ws = tempfile::tempdir().unwrap();
        let description = Arc::new(description);
        let factory = Arc::new(factory);
        let provider = SidecarSandboxProvider::new(
            Arc::clone(&registrar),
            Arc::clone(&description) as Arc<dyn DescriptionSource>,
            Arc::clone(&factory) as Arc<dyn BackendFactory>,
            Arc::from(ROOTS),
            settings(ws.path()),
        );
        Fixture {
            ws,
            registrar: Arc::new(FakeRegistrar::new()),
            description,
            factory,
            provider,
        }
    }

    fn fixture(registrar: FakeRegistrar, description: FakeDescription, factory: FakeFactory) -> Fixture {
        let registrar = Arc::new(registrar.reply(registered(std::path::Path::new(SOCKET), CA)));
        let mut f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, description, factory);
        *registrar.watch.lock().unwrap() = Some(f.run_root());
        f.registrar = registrar;
        f
    }

    fn request() -> SandboxOpen {
        let org = Uuid::from_u128(0x0a);
        SandboxOpen {
            run: RunId::new(org, Uuid::from_u128(0x925)),
            inbox: InboxId::new(org, Uuid::from_u128(0x926)),
            lease_token: LeaseToken(41),
            deadline: chrono::DateTime::parse_from_rfc3339("2026-12-17T12:00:00Z").unwrap().with_timezone(&chrono::Utc),
            org,
            principal: PrincipalId::from_uuid(Uuid::from_u128(0x77)),
            agent: AgentId::new(org, Uuid::from_u128(0x88)),
        }
    }

    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    async fn open_err(f: &Fixture) -> SandboxOpenError {
        match f.provider.open(&request()).await {
            Ok(_) => panic!("the open did not fail"),
            Err(e) => e,
        }
    }

    async fn eventually(what: &str, cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(5), "{what} did not happen");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn guard_lines(logs: &str) -> usize {
        logs.lines().filter(|l| l.contains(GUARD_WARNING)).count()
    }

    #[tokio::test]
    async fn open_registers_makes_the_dirs_writes_the_bundle_and_builds() {
        let f = fixture(FakeRegistrar::new(), FakeDescription::new(), FakeFactory::default());
        let run = f.provider.open(&request()).await.unwrap_or_else(|e| panic!("open: {e:?}"));

        assert_eq!(f.registrar.registers(), 1);
        let req = request();
        let seen = f.registrar.seen.lock().unwrap()[0].clone();
        assert_eq!(
            seen,
            RunRegistration {
                run_id: req.run.uuid(),
                inbox_id: req.inbox.uuid(),
                lease_token: 41,
                deadline: req.deadline,
            }
        );

        let root = f.run_root();
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&root.join("work")), 0o700);
        let mut want = CA.as_bytes().to_vec();
        want.extend_from_slice(ROOTS);
        assert_eq!(std::fs::read(root.join("ca-bundle.pem")).unwrap(), want);

        let specs = f.factory.specs.lock().unwrap().clone();
        assert_eq!(specs.len(), 1);
        assert_eq!(
            specs[0],
            BackendSpec {
                work_dir: root.join("work"),
                rootfs_dir: PathBuf::from("/opt/paigasus/rootfs"),
                bundle: root.join("ca-bundle.pem"),
                env: env::sandbox_env(&["GITHUB_TOKEN".to_owned()], &[]),
                limits: limits(),
            }
        );

        let description = run.tooling().description;
        for want in ["github", "api.github.com:443", "GITHUB_TOKEN", "pypi.org"] {
            assert!(description.contains(want), "{want}: {description}");
        }
        let ws = f.ws.path().to_string_lossy().into_owned();
        assert!(!description.contains(&ws), "{description}");
        assert!(!description.contains(SOCKET) && !description.contains(".sock"), "{description}");
        assert_eq!(f.registrar.unregisters(), 0);
        run.close().await;
    }

    #[tokio::test]
    async fn a_failed_step_after_register_unregisters_and_deletes() {
        // The store read of step 4.
        let (logs, _guard) = capture_logs();
        let f = fixture(
            FakeRegistrar::new(),
            FakeDescription {
                error: Some("pg down".to_owned()),
                ..FakeDescription::new()
            },
            FakeFactory::default(),
        );
        assert_eq!(open_err(&f).await, SandboxOpenError::DescriptionRead("pg down".to_owned()));
        assert_eq!(f.registrar.unregisters(), 1);
        assert!(!f.run_root().exists());

        // The backend build of step 6.
        let f = fixture(
            FakeRegistrar::new(),
            FakeDescription::new(),
            FakeFactory {
                fail: Some("no landlock".to_owned()),
                ..FakeFactory::default()
            },
        );
        assert_eq!(open_err(&f).await, SandboxOpenError::Build("no landlock".to_owned()));
        assert_eq!(f.registrar.unregisters(), 1);
        assert!(!f.run_root().exists());

        // A local I/O error: the run directory cannot be made. A file in its place fails the
        // `mkdir` also for uid 0, which ignores the mode bits.
        let f = fixture(FakeRegistrar::new(), FakeDescription::new(), FakeFactory::default());
        std::fs::write(f.run_root(), b"x").unwrap();
        let SandboxOpenError::LocalIo(text) = open_err(&f).await else {
            panic!("not a local I/O error");
        };
        assert!(text.contains("run directory"), "{text}");
        assert_eq!(f.registrar.unregisters(), 1);
        assert!(!f.run_root().exists());
        assert_eq!(f.description.reads.load(Ordering::SeqCst), 0);
        // A closed half-open run is not a guard case.
        assert_eq!(guard_lines(&logs.text()), 0, "{}", logs.text());
    }

    /// Step 3. The workspace path is so long that the run directory and `work/` fit in `PATH_MAX`,
    /// but the temporary file of the bundle does not.
    #[tokio::test]
    async fn a_failed_bundle_write_unregisters_and_deletes() {
        let tmp = tempfile::tempdir().unwrap();
        let run_id = request().run.uuid().to_string();
        // The length of `<workspace_dir>/<run_id>`.
        let root_len = usize::try_from(nix::libc::PATH_MAX).unwrap() - 15;
        let mut ws = tmp.path().canonicalize().unwrap();
        loop {
            let left = root_len - run_id.len() - 1 - ws.as_os_str().len();
            if left == 0 {
                break;
            }
            // One `/` and the name. No step leaves a rest of 1, which is too short for a name.
            let name = if left <= 200 { left - 1 } else { 100 };
            ws.push("d".repeat(name));
        }
        std::fs::create_dir_all(&ws).unwrap();
        let registrar = Arc::new(FakeRegistrar::new().reply(registered(std::path::Path::new(SOCKET), CA)));
        let description = Arc::new(FakeDescription::new());
        let provider = SidecarSandboxProvider::new(
            Arc::clone(&registrar) as Arc<dyn RunRegistrar>,
            Arc::clone(&description) as Arc<dyn DescriptionSource>,
            Arc::new(FakeFactory::default()),
            Arc::from(ROOTS),
            settings(&ws),
        );
        let Err(SandboxOpenError::LocalIo(text)) = provider.open(&request()).await else {
            panic!("not a local I/O error");
        };
        assert!(text.contains("the CA bundle"), "{text}");
        assert_eq!(registrar.unregisters(), 1);
        assert_eq!(std::fs::read_dir(&ws).unwrap().count(), 0, "the run directory is gone");
        assert_eq!(description.reads.load(Ordering::SeqCst), 0);
    }

    /// Let the spawned tasks run. The fake unregister has no wait, so a spawned unregister ends here.
    async fn run_spawned_tasks() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// An unknown result (`Unreachable`, `Protocol`) gives one background unregister. A code is a
    /// definite refusal and gives none.
    #[tokio::test]
    async fn the_register_errors_map_to_open_errors() {
        use ControlErrorCode as C;
        let (logs, _guard) = capture_logs();
        let rows = [
            (ControlCallError::Unreachable, SandboxOpenError::Unreachable, 1),
            (ControlCallError::Protocol, SandboxOpenError::Protocol, 1),
            (ControlCallError::Code(C::Refused), SandboxOpenError::Refused, 0),
            (ControlCallError::Code(C::BadRequest), SandboxOpenError::BadRequest, 0),
            (ControlCallError::Code(C::Capacity), SandboxOpenError::Sidecar(C::Capacity), 0),
            (ControlCallError::Code(C::StoreUnavailable), SandboxOpenError::Sidecar(C::StoreUnavailable), 0),
            (ControlCallError::Code(C::Internal), SandboxOpenError::Sidecar(C::Internal), 0),
        ];
        for (reply, want, unregisters) in rows {
            let registrar = Arc::new(FakeRegistrar::new().reply(Err(reply)));
            let f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, FakeDescription::new(), FakeFactory::default());
            assert_eq!(open_err(&f).await, want);
            run_spawned_tasks().await;
            assert_eq!(registrar.unregisters(), unregisters, "{reply:?}");
            assert!(!f.run_root().exists());
        }
        assert_eq!(guard_lines(&logs.text()), 0, "{}", logs.text());
    }

    #[tokio::test]
    async fn a_failed_background_unregister_is_one_warn_line() {
        let (logs, _guard) = capture_logs();
        let registrar = Arc::new(FakeRegistrar::new().reply(Err(ControlCallError::Unreachable)).failing_unregister());
        let f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, FakeDescription::new(), FakeFactory::default());
        assert_eq!(open_err(&f).await, SandboxOpenError::Unreachable);
        run_spawned_tasks().await;
        assert_eq!(registrar.unregisters(), 1);
        let text = logs.text();
        let lines: Vec<&str> = text.lines().filter(|l| l.contains(" WARN ") || l.contains(" ERROR ")).collect();
        assert_eq!(lines.len(), 1, "{text}");
        assert!(lines[0].contains("WARN") && lines[0].contains("after a register call with no known result"), "{text}");
        assert_eq!(guard_lines(&text), 0, "{text}");
    }

    /// A lost lease or a shutdown drops the `open` future while the register call is in flight.
    #[tokio::test]
    async fn a_dropped_open_during_the_register_unregisters_once() {
        let (logs, _guard) = capture_logs();
        let registrar = Arc::new(FakeRegistrar::new().silent());
        let f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, FakeDescription::new(), FakeFactory::default());
        let req = request();
        let mut open = f.provider.open(&req);
        assert!(futures::poll!(&mut open).is_pending());
        assert_eq!(registrar.registers(), 1, "the register call is in flight");
        run_spawned_tasks().await;
        assert_eq!(registrar.unregisters(), 0, "no unregister before the drop");
        drop(open);
        run_spawned_tasks().await;
        assert_eq!(registrar.unregisters(), 1);
        assert_eq!(*registrar.calls.lock().unwrap(), vec!["register", "unregister"]);
        assert!(!f.run_root().exists());
        assert_eq!(guard_lines(&logs.text()), 0, "{}", logs.text());
    }

    #[tokio::test]
    async fn a_silent_sidecar_ends_the_open_at_the_control_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::adapters::egress::control_client::test_sidecar::sidecar(&dir, |_| None);
        let registrar: Arc<dyn RunRegistrar> = Arc::new(SidecarRunRegistrar::new(ControlClient::new(path, Duration::from_secs(30))));
        let f = fixture_with(registrar, FakeDescription::new(), FakeFactory::default());
        let start = Instant::now();
        assert_eq!(open_err(&f).await, SandboxOpenError::Unreachable);
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        assert!(!f.run_root().exists());
        assert_eq!(std::fs::read_dir(f.ws.path()).unwrap().count(), 0);
    }

    /// A silent registrar that ignores its limit: the provider still ends the open at the limit.
    #[tokio::test(start_paused = true)]
    async fn the_open_bounds_a_registrar_that_ignores_the_limit() {
        let registrar = Arc::new(FakeRegistrar::new().silent());
        let f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, FakeDescription::new(), FakeFactory::default());
        let start = tokio::time::Instant::now();
        assert_eq!(open_err(&f).await, SandboxOpenError::Unreachable);
        assert!(start.elapsed() >= Duration::from_secs(1) && start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        run_spawned_tasks().await;
        assert_eq!(registrar.unregisters(), 1, "the sidecar can hold the registration");
    }

    /// The background unregister never answers. The failed open does not wait for it.
    #[tokio::test(start_paused = true)]
    async fn a_timed_out_open_does_not_wait_for_the_unregister() {
        let registrar = Arc::new(FakeRegistrar::new().silent().silent_unregister());
        let f = fixture_with(Arc::clone(&registrar) as Arc<dyn RunRegistrar>, FakeDescription::new(), FakeFactory::default());
        let start = tokio::time::Instant::now();
        assert_eq!(open_err(&f).await, SandboxOpenError::Unreachable);
        assert!(start.elapsed() < Duration::from_millis(1100), "the register limit only: {:?}", start.elapsed());
        run_spawned_tasks().await;
        assert_eq!(registrar.unregisters(), 1, "the unregister started");
    }

    #[tokio::test]
    async fn close_unregisters_then_deletes_and_logs_no_guard_line() {
        let (logs, _guard) = capture_logs();
        let f = fixture(FakeRegistrar::new(), FakeDescription::new(), FakeFactory::default());
        let run = f.provider.open(&request()).await.unwrap_or_else(|e| panic!("open: {e:?}"));
        std::fs::write(f.run_root().join("work").join("out.txt"), b"data").unwrap();
        run.close().await;
        // A guard that is still armed after the success would unregister a second time.
        run_spawned_tasks().await;
        assert_eq!(*f.registrar.calls.lock().unwrap(), vec!["register", "unregister"]);
        // The directory still existed at the unregister: the delete comes after it.
        assert_eq!(*f.registrar.saw_dir.lock().unwrap(), vec![true]);
        assert!(!f.run_root().exists());
        assert_eq!(guard_lines(&logs.text()), 0, "{}", logs.text());
    }

    #[tokio::test]
    async fn a_failed_unregister_is_a_warn_and_the_dir_still_goes() {
        let (logs, _guard) = capture_logs();
        let f = fixture(FakeRegistrar::new().failing_unregister(), FakeDescription::new(), FakeFactory::default());
        let run = f.provider.open(&request()).await.unwrap_or_else(|e| panic!("open: {e:?}"));
        run.close().await;
        assert_eq!(f.registrar.unregisters(), 1);
        assert!(!f.run_root().exists());
        let text = logs.text();
        assert_eq!(text.lines().filter(|l| l.contains("WARN") && l.contains("could not unregister")).count(), 1, "{text}");
        assert_eq!(guard_lines(&text), 0, "{text}");
    }

    #[tokio::test]
    async fn a_dropped_run_runs_the_guard() {
        let (logs, _guard) = capture_logs();
        let f = fixture(FakeRegistrar::new(), FakeDescription::new(), FakeFactory::default());
        let run = f.provider.open(&request()).await.unwrap_or_else(|e| panic!("open: {e:?}"));
        drop(run);
        let root = f.run_root();
        eventually("the guard delete", || !root.exists()).await;
        let registrar = Arc::clone(&f.registrar);
        eventually("the guard unregister", || registrar.unregisters() == 1).await;
        let text = logs.text();
        assert_eq!(text.lines().filter(|l| l.contains("WARN") && l.contains(GUARD_WARNING)).count(), 1, "{text}");
        assert_eq!(f.registrar.registers(), 1);
    }

    #[tokio::test]
    async fn a_dropped_open_future_after_register_cleans_up() {
        let (logs, _guard) = capture_logs();
        let f = fixture(
            FakeRegistrar::new(),
            FakeDescription {
                gate: Some(Semaphore::new(0)),
                ..FakeDescription::new()
            },
            FakeFactory::default(),
        );
        let req = request();
        let mut open = f.provider.open(&req);
        while f.description.reads.load(Ordering::SeqCst) == 0 {
            assert!(tokio::time::timeout(Duration::from_millis(5), &mut open).await.is_err(), "the open ended");
        }
        // The register ran, and steps 2 and 3 made the directory.
        assert_eq!(f.registrar.registers(), 1);
        assert!(f.run_root().join("ca-bundle.pem").exists());
        drop(open);
        let root = f.run_root();
        eventually("the guard delete", || !root.exists()).await;
        let registrar = Arc::clone(&f.registrar);
        eventually("the guard unregister", || registrar.unregisters() == 1).await;
        assert_eq!(guard_lines(&logs.text()), 1, "{}", logs.text());
    }

    /// A dropped open future detaches its `spawn_blocking` step. If the guard drops while that
    /// step runs, the guard deletes only after the step ends, so the step cannot make the run
    /// directory again after the delete (anti-goal A7).
    #[tokio::test]
    async fn the_guard_waits_for_a_running_setup_step() {
        let ws = tempfile::tempdir().unwrap();
        let root = ws.path().join(request().run.uuid().to_string());
        let registrar = Arc::new(FakeRegistrar::new());
        let setup = SetupLock::default();
        // The step of `open` holds the lock and has not made the directory yet.
        let step = Arc::clone(&setup).lock_owned().await;
        let connector = RunSocketConnector::new(
            Arc::clone(&registrar) as Arc<dyn RunRegistrar>,
            super::connector::fake::registration(),
            PathBuf::from(SOCKET),
            root.clone(),
            Arc::from(ROOTS),
        );
        drop(RunGuard {
            armed: Some(Armed {
                connector,
                setup: Arc::clone(&setup),
                registrar: Arc::clone(&registrar) as Arc<dyn RunRegistrar>,
                run_id: request().run.uuid(),
                root: root.clone(),
                control_limit: Duration::from_secs(1),
            }),
        });
        // Give a guard that does not wait the time to delete.
        tokio::time::sleep(Duration::from_millis(100)).await;
        // The step makes the directory late, then ends.
        std::fs::create_dir_all(root.join("work")).unwrap();
        drop(step);
        eventually("the guard delete after the step", || !root.exists()).await;
        let seen = Arc::clone(&registrar);
        eventually("the guard unregister", || seen.unregisters() == 1).await;
    }

    /// With no runtime, the guard deletes the directory on a thread of its own and makes no
    /// unregister call.
    #[test]
    fn a_guard_with_no_runtime_still_deletes() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let f = fixture(FakeRegistrar::new(), FakeDescription::new(), FakeFactory::default());
        let run = rt.block_on(f.provider.open(&request())).unwrap_or_else(|e| panic!("open: {e:?}"));
        drop(rt);
        drop(run);
        let root = f.run_root();
        let start = Instant::now();
        while root.exists() {
            assert!(start.elapsed() < Duration::from_secs(5), "the guard delete did not happen");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(f.registrar.unregisters(), 0);
    }
}
