// SPDX-License-Identifier: Apache-2.0

//! The boot probe of the Bash tool sandbox (SMA-925, spec §5.7).
//!
//! The probe has two parts. Part 1 is `probe_namespace_mode` of Helikon: it starts a real sandbox
//! and checks it from the inside. Part 2 is a dry build: the real backend build, with the real
//! binds, env and limits, on a scratch workspace. The dry build starts no process. Both parts
//! must pass. On a target that is not Linux x86_64 or aarch64 the probe fails with the step
//! `unsupported_platform`.
//!
//! `record` sets the gauge `agent_host_sandbox_available` and writes the log lines. The `detail`
//! of a failure can hold host paths, so only a `debug` line holds it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use paigasus_egress_core::RegisteredReply;
use paigasus_observability::names;
use uuid::Uuid;

use super::backend::{BackendFactory, BackendSpec, SandboxLimits};
use super::connector::RunSocketConnector;
use super::{env, fs};
use crate::adapters::egress::{ControlCallError, RunRegistrar, RunRegistration};
use crate::config::SandboxConfig;

/// The step of a probe on a target that has no namespace sandbox.
pub const STEP_UNSUPPORTED_PLATFORM: &str = "unsupported_platform";
/// The step of the boot read of the root certificates of the root file system.
pub const STEP_ROOTFS_CA_ROOTS: &str = "rootfs_ca_roots";
/// The step of part 2, the dry build.
pub const STEP_DRY_BUILD: &str = "dry_build";
/// The runbook section that every probe failure names.
pub const RUNBOOK_SANDBOX: &str = "docs/ops/RUNBOOK-agent-host.md#7-the-bash-tool-sandbox";

/// The result of the probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeVerdict {
    Pass {
        proc_available: Option<bool>,
        landlock_abi: Option<u8>,
        tcp_port_rule: bool,
    },
    /// `detail` can hold host paths. Only a `debug` line may hold it.
    Fail { step: String, errno: Option<i32>, detail: String },
}

impl ProbeVerdict {
    fn fail(step: &str, errno: Option<i32>, detail: impl Into<String>) -> Self {
        ProbeVerdict::Fail {
            step: step.to_owned(),
            errno,
            detail: detail.into(),
        }
    }
}

/// The registrar of the dry build. The dry build starts no process, so nothing calls it.
#[derive(Debug, Clone, Copy, Default)]
pub struct DryRegistrar;

#[async_trait]
impl RunRegistrar for DryRegistrar {
    async fn register(&self, _reg: &RunRegistration, _limit: Duration) -> Result<RegisteredReply, ControlCallError> {
        Err(ControlCallError::Unreachable)
    }

    async fn unregister(&self, _run_id: Uuid, _limit: Duration) -> Result<(), ControlCallError> {
        Ok(())
    }
}

/// What part 1 reports when it passes.
struct NamespaceFacts {
    proc_available: Option<bool>,
    landlock_abi: Option<u8>,
    tcp_port_rule: bool,
}

/// Part 1: `probe_namespace_mode` with the root file system and the default port.
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
async fn namespace_part(cfg: &SandboxConfig) -> Result<NamespaceFacts, ProbeVerdict> {
    use paigasus_helikon::tools::{NamespaceProbeParams, probe_namespace_mode};

    let report = probe_namespace_mode(NamespaceProbeParams::new(&cfg.rootfs_dir)).await;
    match report.outcome {
        Ok(()) => Ok(NamespaceFacts {
            proc_available: report.proc_available,
            landlock_abi: report.landlock_abi,
            tcp_port_rule: report.tcp_port_rule,
        }),
        Err(failure) => Err(ProbeVerdict::fail(&failure.step.to_string(), failure.errno, failure.detail)),
    }
}

/// Part 1 has no implementation on this target.
#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
async fn namespace_part(_cfg: &SandboxConfig) -> Result<NamespaceFacts, ProbeVerdict> {
    Err(ProbeVerdict::fail(STEP_UNSUPPORTED_PLATFORM, None, "the sandbox needs Linux on x86_64 or aarch64"))
}

/// Part 2: the real backend build on a scratch run directory under `workspace_dir`. The build
/// starts no process. The scratch directory is deleted at the end, also after a failure.
fn dry_build(cfg: &SandboxConfig, roots: &[u8], registrar: Arc<dyn RunRegistrar>, factory: &dyn BackendFactory) -> Result<(), ProbeVerdict> {
    let at = |what: &str| {
        let what = what.to_owned();
        move |e: std::io::Error| ProbeVerdict::fail(STEP_DRY_BUILD, e.raw_os_error(), format!("{what}: {e}"))
    };
    let id = Uuid::new_v4();
    let dir = fs::make_run_dir(&cfg.workspace_dir, id).map_err(at("the scratch directory"))?;
    let built = (|| {
        fs::write_bundle(&dir.root, "", roots).map_err(at("the scratch CA bundle"))?;
        let spec = BackendSpec {
            work_dir: dir.work.clone(),
            rootfs_dir: cfg.rootfs_dir.clone(),
            bundle: dir.bundle.clone(),
            env: env::sandbox_env(&[], &[]),
            limits: SandboxLimits::from_config(cfg),
        };
        // The connector never connects: the dry build starts no process.
        let reg = RunRegistration {
            run_id: id,
            inbox_id: Uuid::nil(),
            lease_token: 0,
            deadline: Utc::now(),
        };
        let connector = RunSocketConnector::new(registrar, reg, PathBuf::from("/nonexistent/probe.sock"), dir.root.clone(), Arc::from(roots));
        factory.build(spec, connector).map(drop).map_err(|detail| ProbeVerdict::fail(STEP_DRY_BUILD, None, detail))
    })();
    if let Err(e) = fs::remove_tree(&dir.root) {
        // The workspace root is wiped at the next start, so this is not a failure of the probe.
        tracing::warn!(error = %e, "the sandbox probe could not delete its scratch directory");
    }
    built
}

/// `dry_build` on the blocking pool: it makes, syncs and deletes files. A task that does not end
/// is a failure of part 2.
async fn dry_build_step(cfg: &SandboxConfig, roots: Arc<[u8]>, registrar: Arc<dyn RunRegistrar>, factory: Arc<dyn BackendFactory>) -> Result<(), ProbeVerdict> {
    let cfg = cfg.clone();
    tokio::task::spawn_blocking(move || dry_build(&cfg, &roots, registrar, factory.as_ref()))
        .await
        .unwrap_or_else(|e| Err(ProbeVerdict::fail(STEP_DRY_BUILD, None, format!("the dry build task did not end: {e}"))))
}

/// Part 1, then part 2. Both must pass. On a target that is not Linux x86_64 or aarch64 the
/// result is `Fail` with the step `unsupported_platform`. The `registrar` is for the connector of
/// the dry build only. It is never called.
pub async fn probe(cfg: &SandboxConfig, roots: Arc<[u8]>, registrar: Arc<dyn RunRegistrar>, factory: Arc<dyn BackendFactory>) -> ProbeVerdict {
    let facts = match namespace_part(cfg).await {
        Ok(facts) => facts,
        Err(fail) => return fail,
    };
    match dry_build_step(cfg, roots, registrar, factory).await {
        Ok(()) => ProbeVerdict::Pass {
            proc_available: facts.proc_available,
            landlock_abi: facts.landlock_abi,
            tcp_port_rule: facts.tcp_port_rule,
        },
        Err(fail) => fail,
    }
}

/// Set the gauge (1 or 0). Log one `info` line on a pass, or one `error` line and one `debug`
/// line of the `detail` on a failure.
pub fn record(v: &ProbeVerdict) {
    match v {
        ProbeVerdict::Pass {
            proc_available,
            landlock_abi,
            tcp_port_rule,
        } => {
            metrics::gauge!(names::AGENT_HOST_SANDBOX_AVAILABLE).set(1.0);
            tracing::info!(proc_available = ?proc_available, landlock_abi = ?landlock_abi, tcp_port_rule = *tcp_port_rule, "the Bash tool sandbox passed the boot probe");
        }
        ProbeVerdict::Fail { step, errno, detail } => {
            metrics::gauge!(names::AGENT_HOST_SANDBOX_AVAILABLE).set(0.0);
            tracing::error!(step = %step, errno = ?errno, runbook = RUNBOOK_SANDBOX, "the Bash tool sandbox failed the boot probe; every run gets the refused Bash tool");
            tracing::debug!(step = %step, detail = %detail, "the detail of the failed sandbox boot probe");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_helikon::core::ToolError;
    use paigasus_helikon::tools::{ExecOutput, ExecRequest, ExecutionBackend, Isolation, SandboxGuarantees};

    use super::*;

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

    /// What the factory saw at build time.
    #[derive(Debug)]
    struct Seen {
        spec: BackendSpec,
        bundle_existed: bool,
        work_existed: bool,
    }

    #[derive(Default)]
    struct FakeFactory {
        seen: Mutex<Vec<Seen>>,
        fail: Option<String>,
    }

    impl BackendFactory for FakeFactory {
        fn build(&self, spec: BackendSpec, _connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String> {
            let bundle = std::fs::read(&spec.bundle);
            self.seen.lock().unwrap().push(Seen {
                bundle_existed: bundle.is_ok(),
                work_existed: spec.work_dir.is_dir(),
                spec,
            });
            match &self.fail {
                Some(e) => Err(e.clone()),
                None => Ok(Arc::new(StubBackend)),
            }
        }
    }

    fn config(workspace: &std::path::Path) -> SandboxConfig {
        SandboxConfig {
            rootfs_dir: "/opt/rootfs".into(),
            workspace_dir: workspace.to_owned(),
            timeout_secs: 30,
            max_output_bytes: 65536,
            cpu_seconds: Some(5),
            file_size_bytes: None,
            address_space_bytes: None,
            tmp_size_bytes: 1 << 24,
            max_processes: 64,
            max_open_files: 256,
            max_relay_connections: 8,
        }
    }

    fn gauge(recorder: &DebuggingRecorder) -> Vec<f64> {
        recorder
            .snapshotter()
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, ..)| key.key().name() == names::AGENT_HOST_SANDBOX_AVAILABLE)
            .map(|(_, _, _, value)| match value {
                DebugValue::Gauge(g) => g.into_inner(),
                other => panic!("not a gauge: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn record_sets_one_on_pass_and_logs_the_info_fields() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        record(&ProbeVerdict::Pass {
            proc_available: Some(true),
            landlock_abi: Some(4),
            tcp_port_rule: true,
        });
        assert_eq!(gauge(&recorder), vec![1.0]);
        let text = logs.text();
        let info: Vec<&str> = text.lines().filter(|l| l.contains("INFO")).collect();
        assert_eq!(info.len(), 1, "one info line: {text}");
        for field in ["proc_available=Some(true)", "landlock_abi=Some(4)", "tcp_port_rule=true"] {
            assert!(info[0].contains(field), "{field} missing: {}", info[0]);
        }
        assert!(!text.contains("ERROR"), "no error line on a pass: {text}");
    }

    #[test]
    fn record_sets_zero_on_fail_and_keeps_detail_at_debug() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        record(&ProbeVerdict::Fail {
            step: "landlock".to_owned(),
            errno: Some(38),
            detail: "no /srv/secret-host-path/rootfs".to_owned(),
        });
        assert_eq!(gauge(&recorder), vec![0.0]);
        let text = logs.text();
        let errors: Vec<&str> = text.lines().filter(|l| l.contains("ERROR")).collect();
        assert_eq!(errors.len(), 1, "one error line: {text}");
        assert!(errors[0].contains("landlock"), "the step: {}", errors[0]);
        assert!(errors[0].contains("38"), "the errno: {}", errors[0]);
        assert!(errors[0].contains(RUNBOOK_SANDBOX), "the runbook link: {}", errors[0]);
        assert!(!errors[0].contains("secret-host-path"), "no detail in the error line: {}", errors[0]);
        let debug: Vec<&str> = text.lines().filter(|l| l.contains("DEBUG")).collect();
        assert_eq!(debug.len(), 1, "one debug line: {text}");
        assert!(debug[0].contains("secret-host-path"), "the detail is at debug: {}", debug[0]);
        assert!(!text.lines().any(|l| l.contains("INFO")), "no info line on a failure: {text}");
    }

    #[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
    #[tokio::test]
    async fn the_probe_fails_with_unsupported_platform_here() {
        let dir = tempfile::tempdir().unwrap();
        let factory = Arc::new(FakeFactory::default());
        let verdict = probe(
            &config(dir.path()),
            Arc::from(b"roots".as_slice()),
            Arc::new(DryRegistrar),
            Arc::clone(&factory) as Arc<dyn BackendFactory>,
        )
        .await;
        let ProbeVerdict::Fail { step, errno, .. } = verdict else {
            panic!("a pass on an unsupported target");
        };
        assert_eq!(step, STEP_UNSUPPORTED_PLATFORM);
        assert_eq!(errno, None);
        assert!(factory.seen.lock().unwrap().is_empty(), "no dry build after a part 1 failure");
    }

    #[test]
    fn the_dry_build_uses_a_uuid_scratch_dir_and_deletes_it() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        let factory = FakeFactory::default();
        dry_build(&cfg, b"-----ROOTS-----\n", Arc::new(DryRegistrar), &factory).expect("a pass");
        let seen = factory.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let s = &seen[0];
        assert!(s.bundle_existed, "the bundle exists at build time");
        assert!(s.work_existed, "the work directory exists at build time");
        let run_dir = s.spec.work_dir.parent().expect("work has a parent");
        assert_eq!(s.spec.work_dir.file_name().unwrap(), "work");
        assert_eq!(run_dir.parent().unwrap(), dir.path(), "the scratch dir is under workspace_dir");
        let name = run_dir.file_name().unwrap().to_str().unwrap();
        assert!(Uuid::parse_str(name).is_ok(), "the scratch dir name is a UUID: {name}");
        assert_eq!(s.spec.bundle, run_dir.join("ca-bundle.pem"));
        assert_eq!(s.spec.rootfs_dir, cfg.rootfs_dir);
        assert_eq!(s.spec.limits, SandboxLimits::from_config(&cfg));
        assert_eq!(s.spec.env, env::sandbox_env(&[], &[]), "the real env, with no credential placeholder");
        assert!(!run_dir.exists(), "the scratch dir is gone after the build");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "nothing is left in the workspace: {left:?}");
    }

    #[test]
    fn a_factory_error_is_a_dry_build_failure_and_the_scratch_dir_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let factory = FakeFactory {
            fail: Some("bind /etc/paigasus/ca-bundle.pem is not a file".to_owned()),
            ..FakeFactory::default()
        };
        let verdict = dry_build(&config(dir.path()), b"roots", Arc::new(DryRegistrar), &factory).expect_err("a failure");
        let ProbeVerdict::Fail { step, detail, .. } = verdict else {
            panic!("not a failure");
        };
        assert_eq!(step, STEP_DRY_BUILD);
        assert!(detail.contains("not a file"), "the factory text is the detail: {detail}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "the scratch dir is gone after a failure");
    }

    /// A factory that panics: the blocking task does not end, and that is a failed dry build.
    #[tokio::test]
    async fn a_panic_in_the_dry_build_is_a_dry_build_failure() {
        struct PanicFactory;
        impl BackendFactory for PanicFactory {
            fn build(&self, _spec: BackendSpec, _connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String> {
                panic!("a defect in the build")
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let verdict = dry_build_step(&config(dir.path()), Arc::from(b"roots".as_slice()), Arc::new(DryRegistrar), Arc::new(PanicFactory))
            .await
            .expect_err("a failure");
        let ProbeVerdict::Fail { step, detail, .. } = verdict else {
            panic!("not a failure");
        };
        assert_eq!(step, STEP_DRY_BUILD);
        assert!(detail.contains("did not end"), "{detail}");
    }

    #[test]
    fn a_missing_workspace_is_a_dry_build_failure_with_an_errno() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(&dir.path().join("absent"));
        let verdict = dry_build(&cfg, b"roots", Arc::new(DryRegistrar), &FakeFactory::default()).expect_err("a failure");
        let ProbeVerdict::Fail { step, errno, .. } = verdict else {
            panic!("not a failure");
        };
        assert_eq!(step, STEP_DRY_BUILD);
        assert!(errno.is_some(), "the OS error number of the failed mkdir");
    }
}
