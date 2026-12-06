// SPDX-License-Identifier: Apache-2.0

//! The canary that makes a Docker-less run of this crate impossible to miss. The Docker-backed
//! test binaries of this crate (the agent-host block of `rs/.config/nextest.toml` lists them; the
//! test `docker_inventory` keeps that list complete) return early when Docker is unavailable and
//! report PASS having run nothing. Nextest and Moon both discard the output of a passing test. So
//! this test FAILS instead: one red result, named for the actual problem.

mod support;

#[tokio::test]
async fn docker_backed_suites_can_actually_run() {
    if paigasus_test_docker::skip_docker() {
        eprintln!("SKIP[docker-unavailable] docker_preflight: PAIGASUS_SKIP_DOCKER is set");
        return;
    }
    assert!(
        support::start_raw_postgres().await.is_some(),
        "Docker is unreachable, so the Docker-backed test binaries of this crate (see the agent-host \
         block of rs/.config/nextest.toml) will report PASS having run nothing.\n  \
         Start the daemon, or run again with PAIGASUS_SKIP_DOCKER=1 to accept the skips."
    );
}
