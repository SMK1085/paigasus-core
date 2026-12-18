// SPDX-License-Identifier: Apache-2.0

//! The startup identity checks and the process hardening of the sidecar (spec §8.9).

/// Why the sidecar refuses to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartupError {
    #[error("the sidecar must not run as uid 0")]
    RunsAsRoot,
    #[error("the sidecar must not run as the worker uid")]
    RunsAsWorker,
    #[error("HOSTNAME is empty or not set")]
    NoHostname,
}

/// Refuse uid 0, the worker uid and an empty or missing `HOSTNAME`. The caller injects the
/// values, so a test can check each rule without a second process.
pub fn check_identity(uid: u32, worker_uid: u32, hostname: Option<&str>) -> Result<(), StartupError> {
    if uid == 0 {
        return Err(StartupError::RunsAsRoot);
    }
    // The test harness (SMA-925, D4) lets the sidecar share a container with the agent host, so both
    // run as the worker uid. Uid 0 stays refused.
    if !cfg!(feature = "test-harness") && uid == worker_uid {
        return Err(StartupError::RunsAsWorker);
    }
    match hostname {
        Some(name) if !name.is_empty() => Ok(()),
        _ => Err(StartupError::NoHostname),
    }
}

/// Stop core dumps, and on Linux make the process not dumpable, so no other process of the same
/// uid can read its memory through `ptrace` or `/proc/<pid>/mem`.
pub fn harden_process() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    nix::sys::prctl::set_dumpable(false)?;
    nix::sys::resource::setrlimit(nix::sys::resource::Resource::RLIMIT_CORE, 0, 0)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_0_is_refused() {
        assert_eq!(check_identity(0, 65532, Some("pod-1")), Err(StartupError::RunsAsRoot));
    }

    #[test]
    #[cfg(not(feature = "test-harness"))]
    fn the_worker_uid_is_refused() {
        assert_eq!(check_identity(65532, 65532, Some("pod-1")), Err(StartupError::RunsAsWorker));
        assert_eq!(check_identity(1000, 1000, Some("pod-1")), Err(StartupError::RunsAsWorker));
    }

    #[test]
    #[cfg(feature = "test-harness")]
    fn the_harness_allows_the_worker_uid_but_not_root() {
        assert_eq!(check_identity(65532, 65532, Some("pod-1")), Ok(()));
        assert_eq!(check_identity(1000, 1000, Some("pod-1")), Ok(()));
        assert_eq!(check_identity(0, 65532, Some("pod-1")), Err(StartupError::RunsAsRoot));
        assert_eq!(check_identity(0, 0, Some("pod-1")), Err(StartupError::RunsAsRoot));
        assert_eq!(check_identity(65532, 65532, None), Err(StartupError::NoHostname));
    }

    #[test]
    fn root_is_refused_with_or_without_the_feature() {
        assert_eq!(check_identity(0, 65532, Some("pod-1")), Err(StartupError::RunsAsRoot));
    }

    #[test]
    fn an_empty_or_missing_hostname_is_refused() {
        assert_eq!(check_identity(65533, 65532, Some("")), Err(StartupError::NoHostname));
        assert_eq!(check_identity(65533, 65532, None), Err(StartupError::NoHostname));
    }

    #[test]
    fn another_uid_with_a_hostname_passes() {
        assert_eq!(check_identity(65533, 65532, Some("pod-1")), Ok(()));
    }

    #[test]
    fn harden_process_sets_the_core_limit_to_zero() {
        harden_process().expect("harden");
        let (soft, hard) = nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_CORE).expect("getrlimit");
        assert_eq!((soft, hard), (0, 0));
    }
}
