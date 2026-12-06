// SPDX-License-Identifier: Apache-2.0

//! The retry helper of the Docker test support. It needs no Docker.

mod support;

use std::cell::Cell;

use paigasus_test_docker::{ContainerRunState, PortSource};

#[tokio::test]
async fn a_start_that_fails_once_is_tried_again() {
    let tries = Cell::new(0usize);
    let out = support::retry_start(3, |n| {
        tries.set(n);
        async move { if n == 1 { Err("not ready".to_string()) } else { Ok(Some(n)) } }
    })
    .await;
    assert_eq!(out, Ok(Some(2)));
    assert_eq!(tries.get(), 2, "the start stops at the first success");
}

#[tokio::test]
async fn a_start_that_always_fails_gives_the_last_error_after_the_limit() {
    let out: Result<Option<usize>, String> = support::retry_start(3, |n| async move { Err(format!("fail {n}")) }).await;
    assert_eq!(out, Err("fail 3".to_string()));
}

/// A container port source for the start retry: the first container is not running, the second
/// publishes `port`.
struct Container {
    running: bool,
    port: u16,
}

impl PortSource for Container {
    fn host_port(&self, _port: u16) -> impl std::future::Future<Output = Result<u16, String>> + Send {
        let out = if self.running { Ok(self.port) } else { Err("PortNotExposed".to_string()) };
        async move { out }
    }

    fn run_state(&self) -> impl std::future::Future<Output = Option<ContainerRunState>> + Send {
        let state = ContainerRunState {
            id: format!("pg-{}", self.port),
            running: self.running,
            exit_code: (!self.running).then_some(1),
        };
        async move { Some(state) }
    }
}

#[tokio::test]
async fn a_port_error_starts_a_new_container() {
    let tries = Cell::new(0usize);
    let out = support::retry_start(3, |n| {
        tries.set(n);
        async move {
            let container = Container {
                running: n > 1,
                port: 40000 + n as u16,
            };
            support::postgres_url(&container).await.map(Some)
        }
    })
    .await;
    assert_eq!(out, Ok(Some("postgres://postgres:postgres@127.0.0.1:40002/postgres".to_string())));
    assert_eq!(tries.get(), 2, "a port error of the first container must lead to a second start");
}

#[tokio::test]
async fn a_skip_ends_at_once() {
    let tries = Cell::new(0usize);
    let out: Result<Option<usize>, String> = support::retry_start(3, |n| {
        tries.set(n);
        async { Ok(None) }
    })
    .await;
    assert_eq!(out, Ok(None));
    assert_eq!(tries.get(), 1);
}
