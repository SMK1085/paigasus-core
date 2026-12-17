// SPDX-License-Identifier: Apache-2.0

//! The build of the execution backend of one sandbox run (SMA-925, spec §5.5 step 6).
//!
//! Only Linux on x86_64 and aarch64 has the namespace sandbox of Helikon. On every other
//! platform the factory refuses the build with `unsupported_platform`, and the run ends as a
//! `HostFault`. The probe of the boot normally stops a run before this point.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use paigasus_helikon::tools::ExecutionBackend;

use super::connector::RunSocketConnector;
use crate::config::SandboxConfig;

/// The limits of one command, from `[sandbox]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxLimits {
    pub timeout: Duration,
    pub max_output_bytes: usize,
    pub cpu_seconds: Option<u64>,
    pub file_size_bytes: Option<u64>,
    pub address_space_bytes: Option<u64>,
    pub tmp_size_bytes: u64,
    pub max_processes: u64,
    pub max_open_files: u64,
    pub max_relay_connections: usize,
}

impl SandboxLimits {
    /// The limits of the config. The config check keeps each value in its range, so a value
    /// that does not fit in `usize` cannot occur. It becomes `usize::MAX`, and the backend build
    /// then refuses it.
    #[must_use]
    pub fn from_config(c: &SandboxConfig) -> Self {
        SandboxLimits {
            timeout: Duration::from_secs(c.timeout_secs),
            max_output_bytes: usize::try_from(c.max_output_bytes).unwrap_or(usize::MAX),
            cpu_seconds: c.cpu_seconds,
            file_size_bytes: c.file_size_bytes,
            address_space_bytes: c.address_space_bytes,
            tmp_size_bytes: c.tmp_size_bytes,
            max_processes: c.max_processes,
            max_open_files: c.max_open_files,
            max_relay_connections: usize::try_from(c.max_relay_connections).unwrap_or(usize::MAX),
        }
    }
}

/// The values of one backend build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendSpec {
    /// `<workspace_dir>/<run_id>/work`. The command sees it as `/workspace`.
    pub work_dir: PathBuf,
    pub rootfs_dir: PathBuf,
    /// `<workspace_dir>/<run_id>/ca-bundle.pem`.
    pub bundle: PathBuf,
    pub env: Vec<(String, String)>,
    pub limits: SandboxLimits,
}

/// Builds the backend of one run.
pub trait BackendFactory: Send + Sync {
    /// Build the backend. The error text is the detail of `SandboxOpenError::Build`. It can hold
    /// host paths, so only a `debug` line holds it.
    fn build(&self, spec: BackendSpec, connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String>;
}

/// The factory of the Helikon namespace sandbox.
#[derive(Debug, Clone, Copy, Default)]
pub struct NamespaceBackendFactory;

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
impl BackendFactory for NamespaceBackendFactory {
    fn build(&self, spec: BackendSpec, connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String> {
        use paigasus_helikon::tools::{OsSandboxBackend, ResourceLimits, Sandbox};

        use super::env::{BUNDLE_IN_SANDBOX, SYSTEM_BUNDLE_IN_SANDBOX};

        let workspace = Sandbox::open(&spec.work_dir).map_err(|e| e.to_string())?;
        let limits = spec.limits;
        // The listener port stays at the Helikon default (3128), the port of `PROXY_URL`.
        OsSandboxBackend::namespaced(workspace, &spec.rootfs_dir)
            .connector(Arc::new(connector))
            .fixed_env(spec.env)
            .bind_ro_file(&spec.bundle, BUNDLE_IN_SANDBOX)
            .bind_ro_file(&spec.bundle, SYSTEM_BUNDLE_IN_SANDBOX)
            .timeout(limits.timeout)
            .max_output_bytes(limits.max_output_bytes)
            .rlimits(ResourceLimits {
                cpu_seconds: limits.cpu_seconds,
                file_size_bytes: limits.file_size_bytes,
                address_space_bytes: limits.address_space_bytes,
            })
            .tmp_size_bytes(limits.tmp_size_bytes)
            .max_processes(limits.max_processes)
            .max_open_files(limits.max_open_files)
            .max_relay_connections(limits.max_relay_connections)
            .build()
            .map_err(|e| e.to_string())
    }
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
impl BackendFactory for NamespaceBackendFactory {
    fn build(&self, _spec: BackendSpec, _connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String> {
        Err("unsupported_platform".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_come_from_the_config() {
        let c = SandboxConfig {
            rootfs_dir: "/opt/rootfs".into(),
            workspace_dir: "/var/ws".into(),
            timeout_secs: 30,
            max_output_bytes: 65536,
            cpu_seconds: Some(5),
            file_size_bytes: Some(1 << 20),
            address_space_bytes: None,
            tmp_size_bytes: 1 << 24,
            max_processes: 64,
            max_open_files: 256,
            max_relay_connections: 8,
        };
        assert_eq!(
            SandboxLimits::from_config(&c),
            SandboxLimits {
                timeout: Duration::from_secs(30),
                max_output_bytes: 65536,
                cpu_seconds: Some(5),
                file_size_bytes: Some(1 << 20),
                address_space_bytes: None,
                tmp_size_bytes: 1 << 24,
                max_processes: 64,
                max_open_files: 256,
                max_relay_connections: 8,
            }
        );
    }
}
