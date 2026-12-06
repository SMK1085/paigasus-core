// SPDX-License-Identifier: Apache-2.0

//! The boot probe of the permission check (SMA-793 spec §5.14), on the built binary. The probe
//! runs before the worker pool starts, and a failed step stops the boot. Each test makes one
//! dependency fail through `support::permissions::PermissionsStack` and reads the exit status and
//! the log of the child.

mod support;

use std::time::Duration;

use support::permissions::PermissionsStack;

const READY_BUDGET: Duration = Duration::from_secs(90);
const EXIT_BUDGET: Duration = Duration::from_secs(60);

fn worker_on() -> (&'static str, String) {
    ("AGENT_HOST_WORKER__ENABLED", "true".to_owned())
}

/// Polls the log of `child` until it holds `line`, for at most 10 seconds. The reader threads can
/// lag the exit of the child by a moment.
async fn wait_for_log(child: &support::Child, line: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !child.tail().contains(line) {
        assert!(std::time::Instant::now() < deadline, "the log does not hold {line:?}; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until the child exits, and returns its status.
async fn wait_for_exit(child: &mut support::Child, what: &str) -> std::process::ExitStatus {
    let started = std::time::Instant::now();
    loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            return exit;
        }
        assert!(started.elapsed() < EXIT_BUDGET, "{what}; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Starts the binary with the worker on and the config of `stack`, and returns it with its port
/// and its config directory.
fn start(url: &str, stack: &PermissionsStack) -> (support::Child, u16, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("agent-host-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    let (child, port) = support::spawn_service_in(url, Some(&dir), &[worker_on(), ("RUST_LOG", "paigasus_agent_host=info,warn".to_owned())]);
    (child, port, dir)
}

/// Runs the binary until it exits, and checks that the boot failed with `message` in the log, with
/// no secret in the log, and that the pool never started.
async fn assert_boot_stops(url: &str, stack: &PermissionsStack, message: &str) {
    let (mut child, _port, dir) = start(url, stack);
    let exit = wait_for_exit(&mut child, &format!("a failed probe step must stop the boot ({message})")).await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!exit.success(), "the boot must fail, got {exit}; log:\n{}", child.tail());
    wait_for_log(&child, message).await;
    let log = child.tail();
    assert!(!log.contains("the worker pool started"), "the pool must not start; log:\n{log}");
    for secret in [support::fake_iam::HOST_KEY, "sk-gw-test-0123456789abcdef"] {
        assert!(!log.contains(secret), "the log must hold no secret; log:\n{log}");
    }
}

/// Ruling P11: this is a pin of the validation of Task 14, not a red-first test. It needs no Docker:
/// the config fails before the database is touched.
#[tokio::test]
async fn a_worker_without_permissions_does_not_start() {
    let dir = std::env::temp_dir().join(format!("agent-host-probe-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    let (mut child, _port) = support::spawn_service_in("postgres://nobody@127.0.0.1:1/none", Some(&dir), &[worker_on()]);
    let exit = wait_for_exit(&mut child, "a worker with no [permissions] must stop the boot").await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!exit.success(), "the boot must fail, got {exit}; log:\n{}", child.tail());
    wait_for_log(&child, "the worker needs a [permissions] section (SMA-793)").await;
}

#[tokio::test]
async fn all_probes_pass() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("all_probes_pass", &db).await else {
        return;
    };
    let (mut child, port, dir) = start(&url, &stack);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "the worker pool started").await;
    let _ = std::fs::remove_dir_all(&dir);
    let log = child.tail();
    // The probe asks IAM for the three rights, in this order, and reads the policies once.
    assert_eq!(stack.iam.actions(), ["CheckAgentPrincipals", "ScreenToolCalls", "ReadCompiledToolPolicies"], "log:\n{log}");
    let host = format!("prn:pgs:iam:::principal/{}", support::fake_iam::HOST_PRINCIPAL);
    assert_eq!(
        stack.iam.self_query_principals(),
        [host.clone(), host.clone(), host.clone()],
        "the self-queries name the introspected principal; log:\n{log}"
    );
    assert_eq!(stack.iam.agent_policy_loads(), 1, "the probe reads the policies once; log:\n{log}");
    // The boot logs the identity that the probe found, and never the key.
    assert!(log.contains(&support::fake_iam::HOST_ORG.to_string()), "the log names the org of the host key; log:\n{log}");
    assert!(log.contains("the permission probe passed"), "log:\n{log}");
    // The agent of the channel inbox is in another org than the host key: an error line, no stop.
    assert!(log.contains("an active agent is in another org than the host key"), "log:\n{log}");
    assert!(!log.contains(support::fake_iam::HOST_KEY), "the log must hold no key; log:\n{log}");
}

/// CodeRabbit T7: the gateway key must be of the org of the IAM key. The gateway screens a call
/// with the settings of the org of its key, so a key of another org stops the boot.
#[tokio::test]
async fn a_gateway_key_of_another_org_stops_the_boot() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("a_gateway_key_of_another_org_stops_the_boot", &db).await else {
        return;
    };
    let other = uuid::Uuid::from_u128(0x4057_0999);
    stack.iam.set_gateway_key_org(other);
    let message = format!(
        "the gateway key is scoped to organization {other}, but the IAM key is scoped to organization {}",
        support::fake_iam::HOST_ORG
    );
    assert_boot_stops(&url, &stack, &message).await;
}

#[tokio::test]
async fn a_missing_action_stops_the_boot() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("a_missing_action_stops_the_boot", &db).await else {
        return;
    };
    stack.iam.deny_action("ScreenToolCalls");
    assert_boot_stops(&url, &stack, "the IAM self-check did not allow the action ScreenToolCalls").await;
}

#[tokio::test]
async fn a_failed_policy_read_stops_the_boot() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("a_failed_policy_read_stops_the_boot", &db).await else {
        return;
    };
    stack.iam.fail_policy_reads();
    assert_boot_stops(&url, &stack, "the read of the agent policies failed").await;
}

#[tokio::test]
async fn a_failed_screen_health_stops_the_boot() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("a_failed_screen_health_stops_the_boot", &db).await else {
        return;
    };
    stack.screen_status.store(403, std::sync::atomic::Ordering::SeqCst);
    assert_boot_stops(&url, &stack, "the health call to the screen route failed").await;
}

#[tokio::test]
async fn a_failed_pub_ack_stops_the_boot() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping the probe test: Docker unavailable");
        return;
    };
    let Some(stack) = PermissionsStack::start("a_failed_pub_ack_stops_the_boot", &db).await else {
        return;
    };
    stack.delete_decision_stream().await;
    assert_boot_stops(&url, &stack, "the probe message on the decision stream failed").await;
}
