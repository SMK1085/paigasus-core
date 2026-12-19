// SPDX-License-Identifier: Apache-2.0

//! Docker-free tests for the crate's `mapped_port` and `try_mapped_port` retry loop (SMA-521).
//! Moved from `paigasus-iam`'s `tests/support_docker_retry.rs` by SMA-726.

use paigasus_test_docker::{ContainerRunState, PortSource, StartFailure, mapped_port, start_with_retry, try_mapped_port};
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

/// Fails its first `fails` probes, then reports `port`. Reports `state` after each failed probe.
/// Counts the probes, so a test can check the exact number of retries without a clock.
struct ScriptedPort {
    probes: AtomicU32,
    fails: u32,
    port: u16,
    state: Option<ContainerRunState>,
}

impl PortSource for ScriptedPort {
    fn host_port(&self, _port: u16) -> impl std::future::Future<Output = Result<u16, String>> + Send {
        let n = self.probes.fetch_add(1, Ordering::SeqCst);
        let result = if n < self.fails { Err("PortNotExposed".to_string()) } else { Ok(self.port) };
        async move { result }
    }

    fn run_state(&self) -> impl std::future::Future<Output = Option<ContainerRunState>> + Send {
        let state = self.state.clone();
        async move { state }
    }
}

/// The run state of a container that is still running.
fn running(id: &str) -> Option<ContainerRunState> {
    Some(ContainerRunState {
        id: id.to_string(),
        running: true,
        exit_code: None,
    })
}

#[tokio::test]
async fn try_mapped_port_retries_a_running_container_until_the_port_is_published() {
    let src = ScriptedPort {
        probes: AtomicU32::new(0),
        fails: 3,
        port: 54321,
        state: running("beef"),
    };

    let port = try_mapped_port(&src, 5432, "slow source", Duration::from_secs(30)).await.expect("the port comes after three failures");

    assert_eq!(port, 54321);
    assert_eq!(src.probes.load(Ordering::SeqCst), 4, "three failed probes and one good probe");
}

#[tokio::test]
async fn try_mapped_port_retries_when_the_state_is_unknown_until_the_port_is_published() {
    let src = ScriptedPort {
        probes: AtomicU32::new(0),
        fails: 3,
        port: 54321,
        state: None,
    };

    let port = try_mapped_port(&src, 5432, "unknown source", Duration::from_secs(30))
        .await
        .expect("the port comes after three failures");

    assert_eq!(port, 54321);
    assert_eq!(src.probes.load(Ordering::SeqCst), 4, "an unknown state keeps the retry");
}

#[tokio::test]
async fn try_mapped_port_returns_an_error_for_a_running_container_when_the_budget_ends() {
    let src = NoPort {
        probes: AtomicU32::new(0),
        state: running("beef"),
    };
    let budget = Duration::from_millis(350);
    let started = std::time::Instant::now();

    let err = try_mapped_port(&src, 5432, "slow source", budget).await.expect_err("no port in the budget");

    // The scheduler sets the number of probes, so the test checks the time, not the count.
    assert!(started.elapsed() >= budget, "the error must not come before the budget ends: {err}");
    for part in ["slow source", "beef", "running: true", "within 350ms", "PortNotExposed"] {
        assert!(err.contains(part), "the error must name {part:?}: {err}");
    }
}

#[tokio::test]
async fn try_mapped_port_returns_an_error_for_an_unknown_state_when_the_budget_ends() {
    let src = NoPort {
        probes: AtomicU32::new(0),
        state: None,
    };
    let budget = Duration::from_millis(350);
    let started = std::time::Instant::now();

    let err = try_mapped_port(&src, 5432, "unknown source", budget).await.expect_err("no port in the budget");

    assert!(started.elapsed() >= budget, "an unknown state keeps the retry until the budget ends: {err}");
    assert!(err.contains("state unknown"), "{err}");
}

/// Never publishes a port, and its container inspection never ends: a Docker daemon that accepts
/// the request but does not answer it.
struct HungInspect;

impl PortSource for HungInspect {
    async fn host_port(&self, _port: u16) -> Result<u16, String> {
        Err("PortNotExposed".to_string())
    }

    fn run_state(&self) -> impl std::future::Future<Output = Option<ContainerRunState>> + Send {
        std::future::pending()
    }
}

#[tokio::test]
async fn try_mapped_port_bounds_a_hung_inspection_by_the_budget() {
    let budget = Duration::from_millis(300);

    // The outer timeout makes a regression fail, not hang. It is far above the budget.
    let err = tokio::time::timeout(Duration::from_secs(10), try_mapped_port(&HungInspect, 5432, "hung source", budget))
        .await
        .expect("the remaining budget must bound the inspection")
        .expect_err("no port in the budget");

    assert!(err.contains("state unknown"), "a timed-out inspection is an unknown state: {err}");
    assert!(err.contains("within 300ms"), "{err}");
}

fn no_port() -> StartFailure {
    StartFailure::PortNotPublished("no port".to_string())
}

fn wrong_server() -> StartFailure {
    StartFailure::WrongServer("an HTTP answer".to_string())
}

fn not_ready() -> StartFailure {
    StartFailure::NotReady("still starting".to_string())
}

/// Runs `start_with_retry` with 3 attempts over the given results. Returns its result and the
/// number of starts.
async fn run_starts(results: Vec<Result<u8, StartFailure>>) -> (Result<u8, String>, usize) {
    let starts = std::cell::Cell::new(0);
    let result = start_with_retry("postgres", 3, || {
        let result = results[starts.get()].clone();
        starts.set(starts.get() + 1);
        async move { result }
    })
    .await;
    (result, starts.get())
}

#[tokio::test]
async fn a_start_with_no_port_or_a_wrong_server_gets_a_new_container() {
    assert_eq!(run_starts(vec![Ok(7)]).await, (Ok(7), 1));
    assert_eq!(run_starts(vec![Err(no_port()), Err(wrong_server()), Ok(7)]).await, (Ok(7), 3));
}

#[tokio::test]
async fn a_server_that_is_not_ready_gets_no_new_container() {
    let (result, starts) = run_starts(vec![Err(not_ready()), Ok(7)]).await;
    assert_eq!(starts, 1);
    assert!(result.unwrap_err().contains("server not ready: still starting"));
}

#[tokio::test]
async fn the_start_ends_after_three_failures_and_names_every_cause() {
    let (result, starts) = run_starts(vec![Err(no_port()), Err(wrong_server()), Err(no_port()), Ok(7)]).await;
    assert_eq!(starts, 3);
    let error = result.unwrap_err();
    for cause in [
        "postgres: start 1 of 3 failed: no host port: no port",
        "postgres: start 2 of 3 failed: wrong server on the host port: an HTTP answer",
        "postgres: start 3 of 3 failed: no host port: no port",
    ] {
        assert!(error.contains(cause), "{cause} is missing from: {error}");
    }
}
