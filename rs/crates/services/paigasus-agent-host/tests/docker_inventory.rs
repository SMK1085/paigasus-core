// SPDX-License-Identifier: Apache-2.0

//! The inventory of the Docker-backed test binaries of this crate. It needs no Docker.
//!
//! `rs/.config/nextest.toml` names each Docker-backed binary of this crate in one `filter`. That
//! filter gives the binaries their retry budget and their `docker-containers` group. A new Docker
//! test file that is not in the filter runs with no retry and outside the group. The canary in
//! `docker_preflight.rs` is in the filter too. So this test fails when a test file is neither in
//! the filter nor in `NON_DOCKER`, and when a name in the filter has no test file.

use std::collections::BTreeSet;
use std::path::Path;

/// The test files that do not need Docker. Each one was checked by reading the file.
const NON_DOCKER: &[&str] = &[
    // The stores hold a disconnected connection and the test reads nothing from them.
    "access_rule_wiring",
    // It reads `src/main.rs` as text.
    "main_init_first",
    // The gRPC routes run on a loopback port with an in-memory registry and a stub IAM.
    "agents_grpc",
    // The TLS listener runs on a loopback port with an in-memory registry and a stub IAM.
    "grpc_tls",
    // The REST routes run in process with an in-memory registry and a stub IAM.
    "agents_http",
    // The approval routes run in process with an in-memory approval store and a fake gRPC IAM
    // on a loopback port.
    "approvals_http",
    // The approval gRPC service runs on a loopback port with an in-memory approval store and a
    // fake gRPC IAM.
    "approvals_grpc",
    // The ingress routes run in process with a fake inbox store and a stub IAM.
    "ingress_http",
    // The screen contract test runs a fake gateway on a loopback port.
    "agent_screen_contract",
    // The prompt cache simulator self-tests need no Postgres.
    "cache_sim_selftest",
    // The caller-email test runs the adapter against a fake gRPC IAM on a loopback port.
    "iam_caller_email",
    // The webhook channel sends to a local HTTPS receiver on a loopback port (`support::tls_receiver`).
    "outbox_webhook",
    // The email error classes run against a scripted SMTP responder on a loopback port.
    "outbox_email_relay",
    // The retry helper test of the Docker support code starts no container.
    "support_retry",
    // The log stack with the trace layer runs in process, with a capturing exporter.
    "trace_log_stack",
    // The `.enter()` ban reads the source files of `src/`.
    "no_span_enter",
    // The seal library test reads the source files of `src/`.
    "no_credential_open",
    // It reads the test files as text.
    "server_wide_sql",
    // The scanner proof runs in memory.
    "leak_scan",
    // This file.
    "docker_inventory",
];

/// Docker-backed test files with a nextest profile of their own. Each one is left out of both
/// sides of the comparison, and it must not be in the general block.
///
/// `sandbox_done_when_pg` is Docker-backed, but it runs only in the `sandbox-e2e` profile of
/// `ci/sandbox-e2e/run.sh`, with no retry. It must stay out of the general agent-host block.
const OWN_PROFILE: &[&str] = &["sandbox_done_when_pg"];

/// The `binary(...)` names in the agent-host block of `nextest.toml` that lists Postgres binaries.
fn nextest_agent_host_binaries(nextest: &str) -> BTreeSet<String> {
    const PREFIX: &str = "filter = 'package(=paigasus-agent-host) and (binary(";
    let mut blocks = nextest.lines().filter(|l| l.starts_with(PREFIX));
    let line = blocks.next().expect("nextest.toml has no agent-host filter block that lists binaries");
    assert!(blocks.next().is_none(), "nextest.toml has two agent-host filter blocks that list binaries");
    line.split("binary(").skip(1).map(|rest| rest.split(')').next().unwrap().to_owned()).collect()
}

fn test_files(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .expect("read the tests directory")
        .map(|e| e.expect("read a directory entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn every_docker_test_binary_is_in_the_nextest_agent_host_block() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let nextest_path = manifest.join("../../../.config/nextest.toml");
    let nextest = std::fs::read_to_string(&nextest_path).unwrap_or_else(|e| panic!("read {}: {e}", nextest_path.display()));

    let mut listed = nextest_agent_host_binaries(&nextest);
    for name in OWN_PROFILE {
        assert!(
            !listed.contains(*name),
            "{name} has a nextest profile of its own; it must not be in the general agent-host block (a retry would hide an intermittent leak)"
        );
        listed.remove(*name);
    }
    let docker: BTreeSet<String> = test_files(&manifest.join("tests"))
        .into_iter()
        .filter(|n| !NON_DOCKER.contains(&n.as_str()) && !OWN_PROFILE.contains(&n.as_str()))
        .collect();

    let not_listed: Vec<_> = docker.difference(&listed).collect();
    let no_file: Vec<_> = listed.difference(&docker).collect();
    assert!(
        not_listed.is_empty() && no_file.is_empty(),
        "the agent-host block of rs/.config/nextest.toml and tests/*.rs disagree.\n  \
         Test files that are not in the block (add each one, or add it to NON_DOCKER with the \
         reason): {not_listed:?}\n  Names in the block that have no test file: {no_file:?}"
    );
}
