// SPDX-License-Identifier: Apache-2.0

//! Docker-free tests for the crate's `mapped_port` and `try_mapped_port` retry loop (SMA-521).
//! Moved from `paigasus-iam`'s `tests/support_docker_retry.rs` by SMA-726.

use paigasus_test_docker::{ContainerRunState, PortSource, mapped_port, try_mapped_port};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Fails its first `fails` probes, then reports `port` — the shape of a container whose runtime
/// has not yet published the host-side mapping (`PortNotExposed`).
struct FlakyPort {
    remaining_failures: AtomicU32,
    port: u16,
}

impl PortSource for FlakyPort {
    fn host_port(&self, _port: u16) -> impl std::future::Future<Output = Result<u16, String>> + Send {
        let left = self.remaining_failures.load(Ordering::SeqCst);
        let result = if left > 0 {
            self.remaining_failures.store(left - 1, Ordering::SeqCst);
            Err("PortNotExposed".to_string())
        } else {
            Ok(self.port)
        };
        async move { result }
    }
}

#[tokio::test]
async fn mapped_port_retries_until_the_mapping_is_published() {
    let src = FlakyPort {
        remaining_failures: AtomicU32::new(3),
        port: 54321,
    };

    let port = mapped_port(&src, 6379, "flaky test source").await;

    assert_eq!(port, 54321, "must return the port once the source finally reports it");
    assert_eq!(src.remaining_failures.load(Ordering::SeqCst), 0, "must have consumed every simulated failure");
}

#[tokio::test]
async fn mapped_port_returns_immediately_when_the_mapping_is_already_published() {
    let src = FlakyPort {
        remaining_failures: AtomicU32::new(0),
        port: 5432,
    };

    let port = mapped_port(&src, 5432, "ready test source").await;

    assert_eq!(port, 5432);
}

/// Never publishes a port, and reports `state` after each failed probe. Counts the probes.
struct NoPort {
    probes: AtomicU32,
    state: Option<ContainerRunState>,
}

impl PortSource for NoPort {
    fn host_port(&self, _port: u16) -> impl std::future::Future<Output = Result<u16, String>> + Send {
        self.probes.fetch_add(1, Ordering::SeqCst);
        async { Err("PortNotExposed".to_string()) }
    }

    fn run_state(&self) -> impl std::future::Future<Output = Option<ContainerRunState>> + Send {
        let state = self.state.clone();
        async move { state }
    }
}

#[tokio::test]
async fn try_mapped_port_stops_at_once_when_the_container_is_not_running() {
    let src = NoPort {
        probes: AtomicU32::new(0),
        state: Some(ContainerRunState {
            id: "c0ffee".to_string(),
            running: false,
            exit_code: Some(137),
        }),
    };

    let err = try_mapped_port(&src, 5432, "dead source", Duration::from_secs(2)).await.expect_err("a stopped container has no port");

    assert_eq!(src.probes.load(Ordering::SeqCst), 1, "a stopped container must not be probed again; error: {err}");
    for part in ["dead source", "c0ffee", "running: false", "exit code: Some(137)", "PortNotExposed"] {
        assert!(err.contains(part), "the error must name {part:?}: {err}");
    }
}

#[tokio::test]
async fn try_mapped_port_retries_a_running_container_until_the_budget_ends() {
    let src = NoPort {
        probes: AtomicU32::new(0),
        state: Some(ContainerRunState {
            id: "beef".to_string(),
            running: true,
            exit_code: None,
        }),
    };

    let err = try_mapped_port(&src, 5432, "slow source", Duration::from_millis(350)).await.expect_err("no port in the budget");

    assert!(src.probes.load(Ordering::SeqCst) >= 3, "a running container is probed again: {err}");
    for part in ["slow source", "beef", "running: true", "within 350ms", "PortNotExposed"] {
        assert!(err.contains(part), "the error must name {part:?}: {err}");
    }
}

#[tokio::test]
async fn try_mapped_port_retries_when_the_state_is_unknown() {
    let src = NoPort {
        probes: AtomicU32::new(0),
        state: None,
    };

    let err = try_mapped_port(&src, 5432, "unknown source", Duration::from_millis(350)).await.expect_err("no port in the budget");

    assert!(src.probes.load(Ordering::SeqCst) >= 3, "an unknown state keeps the retry: {err}");
    assert!(err.contains("state unknown"), "{err}");
}
