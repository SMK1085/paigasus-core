// SPDX-License-Identifier: Apache-2.0

//! The boot sequence of the built binary against a real Postgres (spec §6.8). The tests start the
//! binary as a child process, because the boot order lives in `main.rs`. A test that rebuilt the
//! order in the test process would not test it.
//!
//! The migration lock is held from a second session in the tests that need an open "migrating"
//! phase, so they do not race a fast migration.

mod support;

use std::time::Duration;

use paigasus_agent_host::adapters::http::error;
use paigasus_agent_host::adapters::persistence::migration_lock::MIGRATION_LOCK_KEY;
use paigasus_agent_host::adapters::persistence::{MIGRATION_TABLE, Migrator};
use paigasus_proto::paigasus::common::v1::ErrorReason;
use sea_orm::{ConnectionTrait, SqlErr};
use sea_orm_migration::MigratorTrait;

const READY_BUDGET: Duration = Duration::from_secs(90);

/// A test that runs the worker turns it on here. The harness starts every child with it off, and the
/// worker needs `[permissions]` (SMA-793), so the test also writes the config of a
/// `support::permissions::PermissionsStack`.
fn worker_on() -> (&'static str, String) {
    ("AGENT_HOST_WORKER__ENABLED", "true".to_owned())
}

async fn applied(db: &sea_orm::DatabaseConnection) -> i64 {
    support::scalar_i64(db, &format!("SELECT count(*)::bigint AS n FROM {MIGRATION_TABLE}")).await
}

/// The number of migrations of this crate.
fn migrations() -> i64 {
    i64::try_from(Migrator::migrations().len()).expect("a small count")
}

#[tokio::test]
async fn a_fresh_database_boots_and_applies_every_migration_once() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    assert_eq!(applied(&db).await, migrations(), "every migration must be recorded exactly once");
    assert!(support::scalar_bool(&db, "SELECT to_regclass('inbox') IS NOT NULL AS v").await, "m0001 must create the inbox table");
}

#[tokio::test]
async fn a_second_boot_applies_nothing() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    {
        let (mut first, port) = support::spawn_service(&url);
        support::wait_for_status(&mut first, port, "/readyz", 200, READY_BUDGET).await;
    }
    assert_eq!(applied(&db).await, migrations());

    let (mut second, port) = support::spawn_service(&url);
    support::wait_for_status(&mut second, port, "/readyz", 200, READY_BUDGET).await;
    assert_eq!(applied(&db).await, migrations(), "a second boot must not apply a migration again");
}

#[tokio::test]
async fn the_inbox_unique_constraint_holds() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let insert = "INSERT INTO inbox (id, org_id, agent_id, principal_id) VALUES \
                  (gen_random_uuid(), '33333333-3333-3333-3333-333333333333', '11111111-1111-1111-1111-111111111111', \
                  '22222222-2222-2222-2222-222222222222')";
    // Without an agent row the foreign key refuses the inbox (SQLSTATE 23503).
    let err = db.execute_unprepared(insert).await.expect_err("an inbox without an agent must fail");
    assert!(matches!(err.sql_err(), Some(SqlErr::ForeignKeyConstraintViolation(_))), "expected SQLSTATE 23503, got {err:?}");
    db.execute_unprepared(
        "INSERT INTO agent (id, org_id, name, model, instructions) VALUES \
         ('11111111-1111-1111-1111-111111111111', '33333333-3333-3333-3333-333333333333', 'a', 'scripted', 'test')",
    )
    .await
    .expect("insert the agent");
    db.execute_unprepared(insert).await.expect("the first insert");
    let err = db.execute_unprepared(insert).await.expect_err("the second insert must fail");
    // `sql_err` maps SQLSTATE 23505 (unique_violation) to this variant.
    assert!(matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))), "expected SQLSTATE 23505, got {err:?}");
}

#[tokio::test]
async fn a_held_lock_reports_migrating() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let holder = support::connect_pinned(&url).await;
    // `pg_try_advisory_lock` returns a boolean, so the test can check its own set-up.
    assert!(
        support::scalar_bool(&holder, &format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must acquire the lock"
    );

    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/healthz", 200, Duration::from_secs(30)).await;

    let (status, body) = support::http_status(port, "/readyz").await.expect("readyz");
    assert_eq!(status, 503, "/readyz is 503 while migrating");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body).expect("json"), serde_json::json!({ "status": "migrating" }));

    let (status, body) = support::http_status(port, "/v1/x").await.expect("app route while migrating");
    assert_eq!(status, 503, "an app route is 503 while migrating");
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(parsed["error"]["code"], ErrorReason::ServiceMigrating.as_wire_reason().expect("registered reason"));

    assert!(
        support::scalar_bool(&holder, &format!("SELECT pg_advisory_unlock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must release the lock"
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let (status, body) = support::http_status(port, "/v1/x").await.expect("app route when ready");
    assert_eq!(status, 404);
    let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
    let (code, _message) = error::NOT_FOUND;
    assert_eq!(parsed["error"]["code"], code);
}

#[tokio::test]
async fn sigterm_during_the_lock_wait_exits_promptly() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let holder = support::connect_pinned(&url).await;
    assert!(
        support::scalar_bool(&holder, &format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must acquire the lock"
    );

    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/healthz", 200, Duration::from_secs(30)).await;

    let pid = child.child.id();
    let status = std::process::Command::new("kill").arg("-TERM").arg(pid.to_string()).status().expect("run kill(1)");
    assert!(status.success(), "kill -TERM {pid} failed: {status:?}");

    // The lock wait is 60 seconds. The service must not wait for it.
    let started = std::time::Instant::now();
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        assert!(started.elapsed() < Duration::from_secs(15), "SIGTERM must end the lock wait; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(exit.success(), "the service must exit with status 0 after SIGTERM, got {exit}; log:\n{}", child.tail());
}

/// The agent-host sample lines of a Prometheus text exposition. Header lines (`# HELP`,
/// `# TYPE`) are skipped: a header can exist with no series, so a match on one proves nothing.
fn agent_host_samples(exposition: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = exposition.lines().filter(|l| !l.starts_with('#') && l.starts_with("agent_host_")).collect();
    lines.sort_unstable();
    lines
}

/// The sum of the values of the `agent_host_http_requests_total` sample lines.
fn request_total(exposition: &str) -> f64 {
    agent_host_samples(exposition)
        .into_iter()
        .filter(|l| l.starts_with("agent_host_http_requests_total{"))
        .map(|l| l.rsplit_once(' ').expect("a value").1.trim().parse::<f64>().expect("a number"))
        .sum()
}

#[tokio::test]
async fn metrics_count_requests_with_the_agent_host_prefix() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    // `/metrics` is on the HTTP port, because `metrics.addr` is unset.
    let (status, before) = support::http_status(port, "/metrics").await.expect("metrics");
    assert_eq!(status, 200);

    // The probes stay outside the metrics layer: they add no agent-host sample.
    for _ in 0..3 {
        support::http_status(port, "/healthz").await.expect("healthz");
        support::http_status(port, "/readyz").await.expect("readyz");
    }
    let (_, after_probes) = support::http_status(port, "/metrics").await.expect("metrics");
    // Compare only the series of the HTTP metrics layer. The background tasks start after
    // `/readyz` answers 200 and set their own series on their first pass, which can end between
    // the snapshots: the scheduler, and the inbox sampler with `agent_host_inbox_lag_seconds` and
    // `agent_host_archived_pending_events`.
    let probe_samples = |text: &str| -> Vec<String> { agent_host_samples(text).into_iter().filter(|l| l.starts_with("agent_host_http_")).map(str::to_owned).collect() };
    assert_eq!(probe_samples(&before), probe_samples(&after_probes), "probes must not add an agent_host_http_* sample");

    let base = request_total(&after_probes);
    let (status, _) = support::http_status(port, "/v1/x").await.expect("app route");
    assert_eq!(status, 404);
    let (_, after_route) = support::http_status(port, "/metrics").await.expect("metrics");
    let total = request_total(&after_route);
    assert!(total >= 1.0, "one request on /v1/x must give a sample >= 1; /metrics:\n{after_route}");
    assert!((total - (base + 1.0)).abs() < f64::EPSILON, "the count must grow by exactly 1 (from {base} to {total})");
}

/// The value of the one sample line that starts with `name` and holds every part of `parts`.
fn sample_value(exposition: &str, name: &str, parts: &[&str]) -> f64 {
    let hits: Vec<&str> = agent_host_samples(exposition)
        .into_iter()
        .filter(|l| l.starts_with(name) && parts.iter().all(|p| l.contains(p)))
        .collect();
    assert_eq!(hits.len(), 1, "expected one `{name}` sample with {parts:?}; /metrics:\n{exposition}");
    hits[0].rsplit_once(' ').expect("a value").1.trim().parse::<f64>().expect("a number")
}

/// A booted host renders every counter that an alert reads with `increase()` at 0. This tests the
/// prime calls of `main`: a counter that starts at 1 hides its first event from `increase()`.
#[tokio::test]
async fn a_booted_host_renders_the_primed_alert_counters_at_zero() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (mut child, port) = support::spawn_service(&url);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    let (status, text) = support::http_status(port, "/metrics").await.expect("metrics");
    assert_eq!(status, 200);
    assert!(sample_value(&text, "agent_host_lease_takeovers_total", &[]).abs() < f64::EPSILON);
    assert!(sample_value(&text, "agent_host_inbox_events_dead_total{", &["reason=\"max_attempts\""]).abs() < f64::EPSILON);
    assert!(sample_value(&text, "agent_host_outbox_deliveries_total{", &["kind=\"webhook\"", "result=\"dead\""]).abs() < f64::EPSILON);
}

/// The inbox of a timer boot test, with one due follow-up. Its `next_fire_at` is a minute old.
async fn insert_due_follow_up(db: &sea_orm::DatabaseConnection) -> uuid::Uuid {
    let inbox = uuid::Uuid::new_v4();
    support::inbox::insert_inbox(db, uuid::Uuid::new_v4(), inbox, uuid::Uuid::new_v4(), uuid::Uuid::new_v4()).await;
    support::timer::insert_follow_up_row(db, inbox, uuid::Uuid::new_v4(), "agent", "date_trunc('second', now() - interval '1 minute')", "check the build").await;
    inbox
}

#[tokio::test]
async fn a_boot_with_timers_fires_a_due_row() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    let (mut child, port) = support::spawn_service_with(&url, &[("AGENT_HOST_TIMERS__POLL_INTERVAL_SECS", "1".to_string())]);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let inbox = insert_due_follow_up(&db).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let events = support::timer::timer_events(&db, inbox).await;
        if let Some(event) = events.first() {
            assert_eq!(event.source, "urn:paigasus:agents:timer:agent");
            assert_eq!(event.status, "pending");
            // Two more poll intervals pass. The follow-up fired once, so no second event may appear.
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(support::timer::timer_events(&db, inbox).await.len(), 1, "exactly one event for the timer");
            return;
        }
        assert!(std::time::Instant::now() < deadline, "no timer event within 10 s; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
async fn a_boot_with_timers_off_fires_nothing() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let db = support::connect(&url).await;
    let (mut child, port) = support::spawn_service_with(
        &url,
        &[
            ("AGENT_HOST_TIMERS__POLL_INTERVAL_SECS", "1".to_string()),
            ("AGENT_HOST_TIMERS__ENABLED", "false".to_string()),
            // Keep the log short: the harness keeps only its first 16 KiB, and the SQL logs fill it.
            ("RUST_LOG", "paigasus_agent_host=info,warn".to_string()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    // The control that does not depend on the database: the boot built no scheduler task. `serve`
    // logs "the scheduler loop started" where it spawns the task, before it logs "started". So
    // once "started" is in the log, the absence of the first line is final.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !child.tail().contains("paigasus-agent-host started") {
        assert!(std::time::Instant::now() < deadline, "the service did not log that it started; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = child.tail();
    assert!(
        log.contains("timers.enabled is false; the scheduler loop is off"),
        "boot must report that the scheduler is off; log:\n{log}"
    );
    assert!(!log.contains("the scheduler loop started"), "a disabled boot must build no scheduler task; log:\n{log}");

    // The second control: a due row fires no event.
    let inbox = insert_due_follow_up(&db).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        support::timer::timer_events(&db, inbox).await.is_empty(),
        "a disabled scheduler must fire nothing; log:\n{}",
        child.tail()
    );
}

/// Polls the log of `child` until it holds `line`, for at most 10 seconds.
async fn wait_for_log(child: &support::Child, line: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !child.tail().contains(line) {
        assert!(std::time::Instant::now() < deadline, "the log does not hold {line:?}; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn with_no_agents_the_pool_starts_and_takes_nothing() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let Some(stack) = support::permissions::PermissionsStack::start("with_no_agents_the_pool_starts_and_takes_nothing", &db).await else {
        return;
    };
    // The worker is on and needs `[permissions]`. The database holds no agent row but the one of the channel inbox.
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    let (mut child, port) = support::spawn_service_in(&url, Some(&dir), &[worker_on(), ("RUST_LOG", "paigasus_agent_host=info,warn".to_string())]);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "paigasus-agent-host started").await;
    let log = child.tail();
    assert!(log.contains("the worker pool started"), "boot must start the pool with no agent; log:\n{log}");
    assert!(!log.contains("the worker pool does not start"), "the old warning is gone; log:\n{log}");
    let db = support::connect(&url).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM run").await, 0, "the pool took nothing");
}

/// The agent is in the database with a model that this host does not serve. The boot warns once
/// for it and goes on, and the event of its inbox waits.
#[tokio::test]
async fn an_active_agent_with_an_unknown_model_logs_a_warning_and_boots() {
    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (org, inbox, agent, event) = (support::fake_iam::HOST_ORG, uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_agent(&db, org, agent, "gpt-x", "Sort the request.", &[]).await;
    support::inbox::insert_inbox(&db, org, inbox, agent, uuid::Uuid::new_v4()).await;
    support::lease::insert_pending_event(&db, inbox, event, 1).await;

    let Some(stack) = support::permissions::PermissionsStack::start("an_active_agent_with_an_unknown_model_logs_a_warning_and_boots", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    let (mut child, port) = support::spawn_service_in(&url, Some(&dir), &[worker_on(), ("RUST_LOG", "paigasus_agent_host=info,warn".to_string())]);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "paigasus-agent-host started").await;
    let log = child.tail();
    let prn = paigasus_agent_host_core::ids::AgentId::new(org, agent).as_prn().canonical();
    assert!(log.contains("an active agent names a model that this host does not serve"), "boot must warn; log:\n{log}");
    assert!(log.contains("gpt-x") && log.contains(&prn), "the warning names the model and the agent; log:\n{log}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        support::scalar_bool(&db, &format!("SELECT status = 'pending' AS v FROM inbox_event WHERE id = '{event}'")).await,
        "the event of an unserved agent waits"
    );
}

/// The worker cannot commit an external memory store yet, so the S3 store with the worker on stops
/// the boot before the database is touched. No agent is needed (the agents live in the database).
#[tokio::test]
async fn the_s3_memory_store_with_the_worker_on_fails_the_boot() {
    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    std::fs::write(dir.join("agent-host.toml"), "[memory]\nbackend = \"s3\"\n[memory.s3]\nbucket = \"paigasus-mem\"\nprefix = \"mem\"\n").expect("write agent-host.toml");

    let (mut child, _port) = support::spawn_service_in(&url, Some(&dir), &[worker_on()]);
    let started = std::time::Instant::now();
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the S3 store with the worker on must stop the boot; log:\n{}",
            child.tail()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!exit.success(), "the boot must fail, got {exit}; log:\n{}", child.tail());
    // The reader threads can lag the exit by a moment.
    wait_for_log(&child, "the worker supports only the Postgres memory store for now").await;
}

/// The composition root end to end: with one agent row on the file-scripted model, the pool starts
/// and a run moves a pending event to `done`.
#[cfg(feature = "test-model")]
#[tokio::test]
async fn with_an_agent_the_pool_serves_a_pending_event() {
    use paigasus_agent_host::adapters::test_model::SCRIPT_ENV;

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (org, inbox, agent, event) = (support::fake_iam::HOST_ORG, uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_inbox(&db, org, inbox, agent, uuid::Uuid::new_v4()).await;
    support::lease::insert_pending_event(&db, inbox, event, 1).await;

    let Some(stack) = support::permissions::PermissionsStack::start("with_an_agent_the_pool_serves_a_pending_event", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    // The run-start check asks IAM about the inbox principal (SMA-793 spec §5.10). The fake answers
    // "an active member".
    let (iam, _iam_server) = support::fake_iam::serve_grpc(support::fake_iam::FakeIam::new("boot-run-token", uuid::Uuid::new_v4())).await;
    // The agent is the row that `insert_inbox` made. No tool call: the model answers `done` at once.
    let script = dir.join("script.json");
    std::fs::write(&script, "[]").expect("write the script");

    let (mut child, port) = support::spawn_service_in(
        &url,
        Some(&dir),
        &[
            (SCRIPT_ENV, script.display().to_string()),
            worker_on(),
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_WORKER__POLL_INTERVAL_MS", "100".to_string()),
            ("RUST_LOG", "paigasus_agent_host=info,warn".to_string()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "the worker pool started").await;

    let done = format!("SELECT status = 'done' AS v FROM inbox_event WHERE id = '{event}'");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !support::scalar_bool(&db, &done).await {
        assert!(std::time::Instant::now() < deadline, "the pool did not finish the event; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        support::scalar_bool(&db, &format!("SELECT count(*) = 1 AS v FROM run WHERE inbox_id = '{inbox}' AND status = 'completed'")).await,
        "one completed run must serve the event; log:\n{}",
        child.tail()
    );
}

/// SMA-852 hard condition at the binary level (SMA-793 spec §5.10): the real wiring of `main.rs`
/// asks IAM about the INBOX principal and the org of the agent. A denied principal ends the run
/// before the memory read and before the model.
#[cfg(feature = "test-model")]
#[tokio::test]
async fn a_denied_inbox_principal_ends_the_run_in_the_real_binary() {
    use paigasus_agent_host::adapters::test_model::SCRIPT_ENV;
    use paigasus_agent_host::application::worker::run::PRINCIPAL_NOT_ALLOWED;

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (org, inbox, agent, principal, event) = (support::fake_iam::HOST_ORG, uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_inbox(&db, org, inbox, agent, principal).await;
    support::lease::insert_pending_event(&db, inbox, event, 1).await;

    let Some(stack) = support::permissions::PermissionsStack::start("a_denied_inbox_principal_ends_the_run_in_the_real_binary", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    // The script answers `done` at once. A run that reaches the model would complete.
    let script = dir.join("script.json");
    std::fs::write(&script, "[]").expect("write the script");
    let fake = support::fake_iam::FakeIam::new("boot-denied-token", uuid::Uuid::new_v4());
    fake.set_standing(false, false);
    let (iam, _iam_server) = support::fake_iam::serve_grpc(fake.clone()).await;

    let (mut child, port) = support::spawn_service_in(
        &url,
        Some(&dir),
        &[
            (SCRIPT_ENV, script.display().to_string()),
            worker_on(),
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_WORKER__POLL_INTERVAL_MS", "100".to_string()),
            ("RUST_LOG", "paigasus_agent_host=info,warn".to_string()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    // The reason holds an apostrophe, so the SQL literal doubles it.
    let reason = PRINCIPAL_NOT_ALLOWED.replace('\'', "''");
    let ended = format!("SELECT count(*) = 1 AS v FROM inbox_event WHERE id = '{event}' AND last_error = '{reason}'");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !support::scalar_bool(&db, &ended).await {
        assert!(std::time::Instant::now() < deadline, "the event did not get the principal reason; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let log = child.tail();
    // No model call: no run completed, and the run wrote no session row.
    assert_eq!(
        support::scalar_i64(&db, &format!("SELECT count(*) AS n FROM run WHERE inbox_id = '{inbox}' AND status = 'completed'")).await,
        0,
        "no completed run; log:\n{log}"
    );
    assert_eq!(support::scalar_i64(&db, "SELECT count(*) AS n FROM session_event").await, 0, "no session row; log:\n{log}");
    // The check names the inbox principal and the org of the agent.
    let checks = fake.principal_checks();
    assert!(!checks.is_empty(), "IAM got a check; log:\n{log}");
    let want = (format!("prn:pgs:iam:::principal/{principal}"), format!("prn:pgs:iam:::organization/{org}"));
    assert!(checks.iter().all(|c| *c == want), "every check is {want:?}, got {checks:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// SMA-1064: the binary with `[grpc_tls]` answers a client that has the CA, refuses a plain-text
/// client, and ends on SIGTERM with exit code 0.
#[tokio::test]
async fn a_boot_with_grpc_tls_serves_agent_service_over_tls() {
    use paigasus_proto::paigasus::agents::v1::ListAgentsRequest;
    use paigasus_proto::paigasus::agents::v1::agent_service_client::AgentServiceClient;
    use support::fake_iam::{FakeIam, serve_grpc};
    use tonic::transport::{Certificate, ClientTlsConfig, Endpoint};

    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    const TOKEN: &str = "boot-grpc-tls-token";
    let (iam, _server) = serve_grpc(FakeIam::new(TOKEN, uuid::Uuid::from_u128(4))).await;
    let pair = support::tls_files::Pair::new();
    let dir = tempfile::tempdir().expect("a directory for the certificate");
    support::tls_files::write(dir.path(), &pair);
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_with(
        &url,
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_GRPC_TLS__CERT_PATH", dir.path().join("tls.crt").display().to_string()),
            ("AGENT_HOST_GRPC_TLS__KEY_PATH", dir.path().join("tls.key").display().to_string()),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let request = || {
        let mut request = tonic::Request::new(ListAgentsRequest {
            org_prn: format!("prn:pgs:iam:::organization/{}", uuid::Uuid::from_u128(5)),
            ..Default::default()
        });
        request.metadata_mut().insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
        request
    };
    let plain = Endpoint::from_shared(format!("http://127.0.0.1:{grpc_port}")).expect("an endpoint").connect_lazy();
    let refused = AgentServiceClient::new(plain).list_agents(request()).await.expect_err("a plain-text client must be refused");
    // Only a transport failure has a source. The code depends on what the client reads first.
    assert!(std::error::Error::source(&refused).is_some(), "the service answered: {refused:?}");

    let channel = Endpoint::from_shared(format!("https://localhost:{grpc_port}"))
        .expect("an endpoint")
        .tls_config(ClientTlsConfig::new().ca_certificate(Certificate::from_pem(&pair.cert)))
        .expect("a TLS client")
        .connect()
        .await
        .unwrap_or_else(|e| panic!("connect with TLS: {e:?}; log:\n{}", child.tail()));
    let answer = AgentServiceClient::new(channel)
        .list_agents(request())
        .await
        .unwrap_or_else(|e| panic!("ListAgents must get a verdict, not {e:?}; log:\n{}", child.tail()));
    assert!(answer.into_inner().agents.is_empty());

    let (_, metrics) = support::http_status(port, "/metrics").await.expect("/metrics");
    for name in ["agent_host_grpc_tls_certificate_expiry_timestamp_seconds", "agent_host_grpc_tls_reload_failures_total"] {
        assert!(metrics.lines().any(|l| l.starts_with(name)), "/metrics has no {name}");
    }

    let killed = std::process::Command::new("kill").arg("-TERM").arg(child.child.id().to_string()).status().expect("run kill(1)");
    assert!(killed.success());
    let started = std::time::Instant::now();
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        // Below `DRAIN_TIMEOUT` (10 s): a TLS task that ignores the shutdown is aborted then, and the
        // process still exits 0.
        assert!(started.elapsed() < Duration::from_secs(9), "the drain must end the TLS tasks; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(exit.success(), "exit {exit:?}; log:\n{}", child.tail());
    assert!(!child.tail().contains("drain timed out"), "the drain must not time out; log:\n{}", child.tail());
}

/// SMA-1064: a certificate that cannot be read stops the boot before the database connection, so the
/// test needs no Docker. The listener must never fall back to plain text.
#[tokio::test]
async fn a_boot_with_a_missing_certificate_file_fails() {
    let dir = tempfile::tempdir().expect("an empty directory");
    let (mut child, _port) = support::spawn_service_with(
        "postgres://u:p@127.0.0.1:1/none",
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", "http://127.0.0.1:1".to_owned()),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{}", support::free_port())),
            ("AGENT_HOST_GRPC_TLS__CERT_PATH", dir.path().join("tls.crt").display().to_string()),
            ("AGENT_HOST_GRPC_TLS__KEY_PATH", dir.path().join("tls.key").display().to_string()),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        assert!(std::time::Instant::now() < deadline, "the process did not end; log:\n{}", child.tail());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert!(!exit.success());
    // The reader threads of the child can lag behind its exit.
    let log_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !child.tail().contains("tls.crt") && std::time::Instant::now() < log_deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(child.tail().contains("tls.crt"), "the error names the file; log:\n{}", child.tail());
}

/// SMA-1064: a misspelt TLS variable gives a plain-text listener. The log must name it, and must not
/// hold its value. The database does not exist, so the test needs no Docker.
#[tokio::test]
async fn a_boot_with_a_misspelt_tls_variable_logs_its_name() {
    let (mut child, _port) = support::spawn_service_with(
        "postgres://u:p@127.0.0.1:1/none",
        &[("AGENT_HOST_GRPC_TLS_CERT_PATH", "/the-value.crt".to_owned()), ("AGENT_HOST_WORKER__ENABLED", "false".to_owned())],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !child.tail().contains("grpc_tls_cert_path") {
        assert!(std::time::Instant::now() < deadline, "no warning; log:\n{}", child.tail());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let log = child.tail();
    assert!(log.contains("unknown configuration key"), "log:\n{log}");
    assert!(!log.contains("the-value.crt"), "log:\n{log}");
    let _ = child.child.kill();
}

/// SMA-852: the binary binds `grpc_addr`, serves `AgentService` after the boot, and drains the
/// listener on SIGTERM within the drain timeout.
#[tokio::test]
async fn a_boot_with_grpc_addr_serves_agent_service() {
    use paigasus_proto::paigasus::agents::v1::ListAgentsRequest;
    use paigasus_proto::paigasus::agents::v1::agent_service_client::AgentServiceClient;
    use support::fake_iam::{FakeIam, serve_grpc};

    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    const TOKEN: &str = "boot-grpc-token";
    let (iam, _server) = serve_grpc(FakeIam::new(TOKEN, uuid::Uuid::from_u128(4))).await;
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_with(
        &url,
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let mut client = AgentServiceClient::connect(format!("http://127.0.0.1:{grpc_port}")).await.expect("connect to grpc_addr");
    let mut request = tonic::Request::new(ListAgentsRequest {
        org_prn: format!("prn:pgs:iam:::organization/{}", uuid::Uuid::from_u128(5)),
        ..Default::default()
    });
    request.metadata_mut().insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let answer = client
        .list_agents(request)
        .await
        .unwrap_or_else(|e| panic!("ListAgents must get a verdict, not {e:?}; log:\n{}", child.tail()));
    // The answer carries the correlation id: the process wires the `CorrelationLayer` on this listener.
    let correlation = answer
        .metadata()
        .get(paigasus_observability::correlation::CORRELATION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    assert!(correlation.is_some_and(|v| uuid::Uuid::parse_str(&v).is_ok()), "the gRPC answer has a correlation id header");
    assert!(answer.into_inner().agents.is_empty());

    // A call without a credential is a verdict too: UNAUTHENTICATED.
    let status = client.list_agents(ListAgentsRequest::default()).await.unwrap_err();
    assert_eq!(status.code(), tonic::Code::Unauthenticated);

    // SIGTERM: the listener stops accepting and the process ends inside the drain timeout.
    let pid = child.child.id();
    let killed = std::process::Command::new("kill").arg("-TERM").arg(pid.to_string()).status().expect("run kill(1)");
    assert!(killed.success());
    let started = std::time::Instant::now();
    let exit = loop {
        if let Some(exit) = child.child.try_wait().expect("try_wait") {
            break exit;
        }
        // `DRAIN_TIMEOUT` is 10 s. A listener that ignores the shutdown watch is aborted then, and the
        // process still exits 0. So the bound is below it.
        assert!(started.elapsed() < Duration::from_secs(9), "the drain must end the gRPC listener; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(exit.success(), "exit after SIGTERM: {exit}; log:\n{}", child.tail());
    assert!(!child.tail().contains("drain timed out"), "the drain must not time out; log:\n{}", child.tail());
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", grpc_port)).await.is_err(),
        "the gRPC listener must be closed after the drain"
    );
}

/// SMA-799: with `[iam]` and a gRPC listener but no `[approvals]`, the binary mounts the
/// `OperatorService` and reports `agents.registry`, `agents.operations`, `agents.memory` (the
/// default backend is Postgres), `agents.timers`, `agents.authoring` and `agents.external`. It does not report `agents.approvals`. A mount that `main` forgets
/// answers `UNIMPLEMENTED`, so this test reds. A memory call must get a verdict too: an unknown
/// inbox gives `PERMISSION_DENIED`, not `UNIMPLEMENTED`.
#[tokio::test]
async fn a_boot_without_approvals_serves_the_operator_service_and_reports_its_capabilities() {
    use paigasus_proto::paigasus::agents::v1::ListOperatedInboxesRequest;
    use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
    use support::fake_iam::{FakeIam, serve_grpc};

    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    const TOKEN: &str = "boot-operator-token";
    let org = uuid::Uuid::from_u128(5);
    let fake = FakeIam::new("boot-operator-key", uuid::Uuid::from_u128(4));
    fake.add_oidc_user(TOKEN, uuid::Uuid::from_u128(6), &[org]);
    let (iam, _server) = serve_grpc(fake).await;
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_with(
        &url,
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let mut client = OperatorServiceClient::connect(format!("http://127.0.0.1:{grpc_port}")).await.expect("connect to grpc_addr");
    let mut request = tonic::Request::new(ListOperatedInboxesRequest {
        org_prn: format!("prn:pgs:iam:::organization/{org}"),
        ..Default::default()
    });
    request.metadata_mut().insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let answer = client
        .list_operated_inboxes(request)
        .await
        .unwrap_or_else(|e| panic!("ListOperatedInboxes must get a verdict, not {e:?}; log:\n{}", child.tail()));
    assert!(answer.into_inner().inboxes.is_empty());

    let info = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/v1/service-info"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .expect("service-info")
        .text()
        .await
        .expect("service-info body");
    let json: serde_json::Value = serde_json::from_str(&info).expect("service-info JSON");
    assert_eq!(
        json["capabilities"],
        serde_json::json!(["agents.registry", "agents.operations", "agents.memory", "agents.timers", "agents.authoring", "agents.external"]),
        "log:\n{}",
        child.tail()
    );

    let mut request = tonic::Request::new(paigasus_proto::paigasus::agents::v1::ListMemoryFilesRequest {
        inbox_prn: paigasus_agent_host_core::ids::InboxId::new(org, uuid::Uuid::from_u128(0x2999)).as_prn().canonical(),
    });
    request.metadata_mut().insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let status = client.list_memory_files(request).await.expect_err("an unknown inbox is refused");
    assert_eq!(status.code(), tonic::Code::PermissionDenied, "ListMemoryFiles must be served; log:\n{}", child.tail());
}

/// The TOML of `[approvals]` for the boot tests, with its key file written into `dir`.
fn approvals_toml(dir: &std::path::Path) -> String {
    let key = dir.join("approvals.key");
    std::fs::write(&key, "k".repeat(32)).expect("write the approval key");
    format!(
        "\n[approvals]\ntoken_key_file = \"{}\"\nlink_base_url = \"https://console.example.test/approvals\"\napprover_clients = [{{ issuer = \"{}\", client_id = \"{}\" }}]\n",
        key.display(),
        support::fake_iam::FAKE_ISSUER,
        support::fake_iam::APPROVER_CLIENT
    )
}

async fn service_info_capabilities(port: u16, token: &str) -> serde_json::Value {
    let body = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/v1/service-info"))
        .bearer_auth(token)
        .send()
        .await
        .expect("service-info")
        .text()
        .await
        .expect("service-info body");
    serde_json::from_str::<serde_json::Value>(&body).expect("service-info JSON")["capabilities"].clone()
}

/// SMA-799: with `[iam]`, `[approvals]` and a gRPC listener, the binary reports every
/// capability and mounts `ApprovalService`. A host that mounts it for the wrong value, or that
/// reports it wrongly, answers `UNIMPLEMENTED` or misses a capability, so this test reds.
#[tokio::test]
async fn a_boot_with_approvals_reports_its_capabilities_and_serves_the_queue() {
    use paigasus_proto::paigasus::agents::v1::ListPendingApprovalsRequest;
    use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
    use support::fake_iam::{FakeIam, serve_grpc};

    let Some((_node, url)) = support::empty_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    const TOKEN: &str = "boot-approvals-token";
    let org = uuid::Uuid::from_u128(5);
    let fake = FakeIam::new("boot-approvals-key", uuid::Uuid::from_u128(4));
    fake.add_oidc_user(TOKEN, uuid::Uuid::from_u128(6), &[org]);
    let (iam, _server) = serve_grpc(fake).await;
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    std::fs::write(dir.join("agent-host.toml"), approvals_toml(&dir)).expect("write agent-host.toml");
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_in(
        &url,
        Some(&dir),
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    assert_eq!(
        service_info_capabilities(port, TOKEN).await,
        serde_json::json!([
            "agents.registry",
            "agents.operations",
            "agents.approvals",
            "agents.memory",
            "agents.timers",
            "agents.authoring",
            "agents.external"
        ]),
        "log:\n{}",
        child.tail()
    );
    let mut client = ApprovalServiceClient::connect(format!("http://127.0.0.1:{grpc_port}")).await.expect("connect to grpc_addr");
    let mut request = tonic::Request::new(ListPendingApprovalsRequest {
        org_prn: format!("prn:pgs:iam:::organization/{org}"),
        ..Default::default()
    });
    request.metadata_mut().insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let answer = client
        .list_pending_approvals(request)
        .await
        .unwrap_or_else(|e| panic!("ListPendingApprovals must get a verdict, not {e:?}; log:\n{}", child.tail()));
    assert!(answer.into_inner().approvals.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// SMA-799: the worker's principal check goes to BOTH access rules, the operator API and the
/// approval queue. The inbox principal is a service account, and the caller is an admin of the
/// org. Each rule must answer `ADMIN_SERVICE_ACCOUNT`. A rule that got no check answers `ADMIN`.
#[cfg(feature = "test-model")]
#[tokio::test]
async fn a_boot_with_the_worker_gives_the_principal_check_to_both_access_rules() {
    use paigasus_agent_host::adapters::test_model::SCRIPT_ENV;
    use paigasus_proto::paigasus::agents::v1::approval_service_client::ApprovalServiceClient;
    use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
    use paigasus_proto::paigasus::agents::v1::{GetOperatedInboxRequest, InboxAccess, ListPendingApprovalsRequest, PendingApprovalHidden};

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (org, inbox, agent, principal) = (support::fake_iam::HOST_ORG, uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_inbox(&db, org, inbox, agent, principal).await;
    let (thread, run, call) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    for sql in [
        format!("INSERT INTO thread (id, inbox_id) VALUES ('{thread}', '{inbox}')"),
        format!("INSERT INTO run (id, inbox_id, thread_id, lease_token, status) VALUES ('{run}', '{inbox}', '{thread}', 1, 'deferred')"),
        format!(
            "INSERT INTO pending_tool_call (id, inbox_id, thread_id, run_id, deferral_id, call_id, tool, handoff_path, prompt, display_args, display_truncated, args_hash, token_nonce, state, expires_at) \
             VALUES ('{call}', '{inbox}', '{thread}', '{run}', 'def', 'call', 'tool', ARRAY[]::text[], 'p', 'a', false, decode(repeat('00', 32), 'hex'), decode(repeat('00', 16), 'hex'), 'open', date_trunc('second', now() + interval '1 hour'))"
        ),
    ] {
        db.execute_unprepared(&sql).await.expect("seed the approval");
    }

    let Some(stack) = support::permissions::PermissionsStack::start("a_boot_with_the_worker_gives_the_principal_check_to_both_access_rules", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, &approvals_toml(&dir));
    let script = dir.join("script.json");
    std::fs::write(&script, "[]").expect("write the script");
    const TOKEN: &str = "boot-both-rules-token";
    let fake = support::fake_iam::FakeIam::new("boot-both-rules-key", uuid::Uuid::new_v4());
    fake.add_oidc_user(TOKEN, uuid::Uuid::new_v4(), &[org]);
    // The principal of the inbox is a service account, in the org and active.
    fake.set_principal_kind(paigasus_proto::paigasus::iam::v1::PrincipalKind::ServiceAccount);
    let (iam, _iam_server) = support::fake_iam::serve_grpc(fake.clone()).await;
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_in(
        &url,
        Some(&dir),
        &[
            (SCRIPT_ENV, script.display().to_string()),
            worker_on(),
            ("AGENT_HOST_TIMERS__ENABLED", "true".to_owned()),
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_WORKER__POLL_INTERVAL_MS", "100".to_string()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let bearer = |m: &mut tonic::metadata::MetadataMap| m.insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let inbox_prn = paigasus_agent_host_core::ids::InboxId::new(org, inbox).as_prn().canonical();
    let mut operator = OperatorServiceClient::connect(format!("http://127.0.0.1:{grpc_port}")).await.expect("connect");
    let mut request = tonic::Request::new(GetOperatedInboxRequest { inbox_prn: inbox_prn.clone() });
    bearer(request.metadata_mut());
    let got = operator
        .get_operated_inbox(request)
        .await
        .unwrap_or_else(|e| panic!("GetOperatedInbox: {e:?}; log:\n{}", child.tail()))
        .into_inner();
    assert_eq!(
        got.inbox.expect("an inbox").access(),
        InboxAccess::AdminServiceAccount,
        "the operator rule has no principal check; log:\n{}",
        child.tail()
    );

    let mut queue = ApprovalServiceClient::connect(format!("http://127.0.0.1:{grpc_port}")).await.expect("connect");
    let mut request = tonic::Request::new(ListPendingApprovalsRequest {
        org_prn: format!("prn:pgs:iam:::organization/{org}"),
        inbox_prn: Some(inbox_prn),
        ..Default::default()
    });
    bearer(request.metadata_mut());
    let page = queue
        .list_pending_approvals(request)
        .await
        .unwrap_or_else(|e| panic!("ListPendingApprovals: {e:?}; log:\n{}", child.tail()))
        .into_inner();
    assert_eq!(page.approvals.len(), 1);
    assert_eq!(
        page.approvals[0].access(),
        InboxAccess::AdminServiceAccount,
        "the approval rule has no principal check; log:\n{}",
        child.tail()
    );
    assert_eq!(page.approvals[0].hidden(), PendingApprovalHidden::NotOwner);
    let _ = std::fs::remove_dir_all(&dir);
}

/// SMA-986 C13: the host boots with an empty model list. When IAM lists the model, the next
/// refresh adds it, and the next take of the lease store takes the inbox of its agent. The store
/// reads the registry at each take, so no restart is needed.
#[tokio::test]
async fn the_lease_store_takes_an_inbox_after_the_model_appears() {
    use std::sync::Arc;

    use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
    use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
    use paigasus_agent_host::adapters::iam::AvailableProvider;
    use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
    use paigasus_agent_host_core::ports::LeaseRepository;
    use support::stub_iam::{StubIam, available, catalog_gateway};

    let Some((_node, _url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (org, inbox, agent, event) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_agent(&db, org, agent, "fast", "Sort the request.", &[]).await;
    support::inbox::insert_inbox(&db, org, inbox, agent, uuid::Uuid::new_v4()).await;
    support::lease::insert_pending_event(&db, inbox, event, 1).await;

    let dir = tempfile::tempdir().unwrap();
    let iam = Arc::new(StubIam::api_key(uuid::Uuid::from_u128(0x10)).with_catalog(org, Vec::new()));
    let registry = Arc::new(ModelRegistry::default());
    let catalog = ModelCatalog::new(iam.clone(), Arc::clone(&registry), &catalog_gateway(dir.path())).unwrap();
    catalog.refresh_once().await.unwrap();
    let store = PgLeaseStore::new(db.clone(), Duration::from_millis(500)).serving_models(registry);
    let ttl = Duration::from_secs(30);
    assert!(store.acquire_next("w", ttl).await.unwrap().is_none(), "an empty list takes nothing");

    iam.set_catalog_models(vec![available("fast", AvailableProvider::Anthropic)]);
    catalog.refresh_once().await.unwrap();
    let lease = store.acquire_next("w", ttl).await.unwrap().expect("the inbox of the new model is taken");
    assert_eq!(lease.inbox().uuid(), inbox);
}

/// The served set of the catalog with `models` listed by IAM for `host_org`. The registry holds
/// `fixed` as a fixed model before the catalog starts.
async fn catalog_rig(
    host_org: uuid::Uuid,
    models: Vec<paigasus_agent_host::adapters::iam::AvailableModel>,
    fixed: Option<&str>,
    dir: &std::path::Path,
) -> std::sync::Arc<paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog> {
    use std::sync::Arc;

    use paigasus_agent_host::adapters::helikon::model_catalog::ModelCatalog;
    use paigasus_agent_host::adapters::helikon::model_registry::{ModelRegistry, SharedModel};
    use paigasus_agent_host::adapters::helikon::scripted::ScriptedModel;
    use support::stub_iam::{StubIam, catalog_gateway};

    let mut registry = ModelRegistry::default();
    if let Some(name) = fixed {
        registry.register(name, SharedModel::new(ScriptedModel::new(vec![])));
    }
    let iam = Arc::new(StubIam::api_key(uuid::Uuid::from_u128(0x10)).with_catalog(host_org, models));
    Arc::new(ModelCatalog::new(iam, Arc::new(registry), &catalog_gateway(dir)).unwrap())
}

/// One agent with one inbox and one due event, in `org` on `model`. It returns the inbox.
async fn inbox_with_event(db: &sea_orm::DatabaseConnection, org: uuid::Uuid, model: &str) -> uuid::Uuid {
    let (inbox, agent) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    support::inbox::insert_agent(db, org, agent, model, "Sort the request.", &[]).await;
    support::inbox::insert_inbox(db, org, inbox, agent, uuid::Uuid::new_v4()).await;
    support::lease::insert_pending_event(db, inbox, uuid::Uuid::new_v4(), 1).await;
    inbox
}

/// SMA-986 C13: the catalog serves the agents of the host org only. An agent of another org on
/// a served model name waits, because its run would spend the host org's key.
#[tokio::test]
async fn an_agent_of_another_org_with_a_served_model_name_is_not_taken() {
    use paigasus_agent_host::adapters::iam::AvailableProvider;
    use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
    use paigasus_agent_host_core::ports::LeaseRepository;
    use support::stub_iam::available;

    let Some((_node, _url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let (host, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    // The other org's event is older, so a take without the org filter takes it first.
    let foreign = inbox_with_event(&db, other, "fast").await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let own = inbox_with_event(&db, host, "fast").await;
    let dir = tempfile::tempdir().unwrap();
    let catalog = catalog_rig(host, vec![available("fast", AvailableProvider::Anthropic)], None, dir.path()).await;
    catalog.refresh_once().await.unwrap();
    let store = PgLeaseStore::new(db.clone(), Duration::from_millis(500)).serving_models(catalog.serving());
    let ttl = Duration::from_secs(30);
    let first = store.acquire_next("w", ttl).await.unwrap().expect("the inbox of the host org is taken");
    assert_eq!(first.inbox().uuid(), own);
    let second = store.acquire_next("w2", ttl).await.unwrap();
    assert!(second.is_none(), "the inbox of another org ({foreign}) must not be taken: {second:?}");
}

/// SMA-986 C13: while the catalog does not know the org of its key, the store takes nothing,
/// also on a registered model name.
#[tokio::test]
async fn nothing_is_taken_while_the_host_org_is_unknown() {
    use paigasus_agent_host::adapters::persistence::lease_store::PgLeaseStore;
    use paigasus_agent_host_core::ports::LeaseRepository;

    let Some((_node, _url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let host = uuid::Uuid::new_v4();
    let inbox = inbox_with_event(&db, host, "fixed").await;
    let dir = tempfile::tempdir().unwrap();
    let catalog = catalog_rig(host, Vec::new(), Some("fixed"), dir.path()).await;
    let store = PgLeaseStore::new(db.clone(), Duration::from_millis(500)).serving_models(catalog.serving());
    let ttl = Duration::from_secs(30);
    assert!(store.acquire_next("w", ttl).await.unwrap().is_none(), "the org is unknown, so nothing is taken");
    // Positive control: once the org is known, the same inbox is taken.
    catalog.refresh_once().await.unwrap();
    let lease = store.acquire_next("w", ttl).await.unwrap().expect("taken after the org is known");
    assert_eq!(lease.inbox().uuid(), inbox);
}

/// SMA-986 C13 at the binary level: `[gateway]` and `[iam]` start the live
/// model catalog. The boot reads the list of the fake IAM, the poll starts, and the worker takes
/// the inbox of a host-org agent on the listed model. The agent of another org on the same model
/// name gets no run.
#[tokio::test]
async fn the_catalog_boot_path_serves_a_listed_model_of_the_host_org() {
    use paigasus_proto::paigasus::iam::v1::ModelProvider;
    use support::fake_iam::{FakeIam, HOST_ORG, serve_grpc};

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let own = inbox_with_event(&db, HOST_ORG, "fast").await;
    let foreign = inbox_with_event(&db, uuid::Uuid::new_v4(), "fast").await;

    let Some(stack) = support::permissions::PermissionsStack::start("the_catalog_boot_path_serves_a_listed_model_of_the_host_org", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    let iam = FakeIam::new("catalog-boot-token", uuid::Uuid::new_v4());
    iam.set_available_models(&[("fast", ModelProvider::Anthropic), ("gpt-4o", ModelProvider::Openai)]);
    let (iam_addr, _iam_server) = serve_grpc(iam).await;

    let (mut child, port) = support::spawn_service_in(
        &url,
        Some(&dir),
        &[
            worker_on(),
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam_addr}")),
            ("AGENT_HOST_WORKER__POLL_INTERVAL_MS", "100".to_string()),
            ("RUST_LOG", "paigasus_agent_host=info,warn".to_string()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "the model catalog poll started").await;
    let log = child.tail();
    assert!(log.contains("the model catalog changed") && log.contains("fast"), "the boot read the list; log:\n{log}");
    assert!(!log.contains("could not read the model list at boot"), "the boot read did not fail; log:\n{log}");

    let taken = format!("SELECT count(*) > 0 AS v FROM run WHERE inbox_id = '{own}'");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !support::scalar_bool(&db, &taken).await {
        assert!(std::time::Instant::now() < deadline, "the pool did not take the host-org inbox; log:\n{}", child.tail());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        support::scalar_bool(&db, &format!("SELECT count(*) = 0 AS v FROM run WHERE inbox_id = '{foreign}'")).await,
        "the inbox of another org must get no run; log:\n{}",
        child.tail()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// SMA-1039, criterion 11: a host with no worker answers the two services of the external agents.
#[tokio::test]
async fn a_host_with_no_worker_serves_the_external_agents() {
    use paigasus_agent_host_core::ids::AgentId;
    use paigasus_proto::paigasus::agents::v1::agent_route_service_client::AgentRouteServiceClient;
    use paigasus_proto::paigasus::agents::v1::external_agent_service_client::ExternalAgentServiceClient;
    use paigasus_proto::paigasus::agents::v1::{ListAgentRoutesRequest, ListExternalAgentsRequest};
    use support::fake_iam::{FakeIam, serve_grpc};

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let org = uuid::Uuid::from_u128(5);
    for (n, org) in [org, uuid::Uuid::from_u128(0x600), uuid::Uuid::from_u128(0x601)].into_iter().enumerate() {
        support::external::register(&db, &AgentId::new(org, uuid::Uuid::from_u128(0x700 + n as u128)), "ext").await;
    }
    const TOKEN: &str = "boot-external-token";
    let fake = FakeIam::new("boot-external-key", uuid::Uuid::from_u128(4));
    fake.add_oidc_user(TOKEN, uuid::Uuid::from_u128(6), &[org]);
    let (iam, _server) = serve_grpc(fake).await;
    let grpc_port = support::free_port();
    let (mut child, port) = support::spawn_service_with(
        &url,
        &[
            ("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{iam}")),
            ("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure".to_owned()),
            ("AGENT_HOST_GRPC_ADDR", format!("127.0.0.1:{grpc_port}")),
            ("AGENT_HOST_WORKER__ENABLED", "false".to_owned()),
        ],
    );
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;

    let org_prn = format!("prn:pgs:iam:::organization/{org}");
    let auth = |request: &mut tonic::metadata::MetadataMap| {
        request.insert("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    };
    let addr = format!("http://127.0.0.1:{grpc_port}");
    let mut client = ExternalAgentServiceClient::connect(addr.clone()).await.expect("connect to grpc_addr");
    let mut request = tonic::Request::new(ListExternalAgentsRequest {
        org_prn: org_prn.clone(),
        ..Default::default()
    });
    auth(request.metadata_mut());
    let agents = client
        .list_external_agents(request)
        .await
        .unwrap_or_else(|e| panic!("{e:?}; log:\n{}", child.tail()))
        .into_inner()
        .agents;
    assert_eq!(agents.len(), 1);
    let mut client = AgentRouteServiceClient::connect(addr).await.expect("connect to grpc_addr");
    let mut request = tonic::Request::new(ListAgentRoutesRequest {
        org_prn,
        accepts_sealed_credentials: false,
    });
    auth(request.metadata_mut());
    let routes = client.list_agent_routes(request).await.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", child.tail())).into_inner().routes;
    assert_eq!(routes.len(), 1);
}

/// SMA-1039, criterion 9: with the worker on, the boot reads the models and the orgs of the active
/// agents. External agents of the host org and of another org give no warning and no error there.
#[tokio::test]
async fn external_agents_of_other_orgs_give_no_message_at_the_start_of_a_worker() {
    use paigasus_agent_host_core::ids::AgentId;

    let Some((_node, url, db)) = support::inbox::migrated_postgres().await else {
        eprintln!("skipping boot test: Docker unavailable");
        return;
    };
    let external = [support::fake_iam::HOST_ORG, uuid::Uuid::from_u128(0x600)].map(|org| AgentId::new(org, uuid::Uuid::new_v4()));
    for id in &external {
        support::external::register(&db, id, "ext").await;
    }
    let Some(stack) = support::permissions::PermissionsStack::start("external_agents_of_other_orgs_give_no_message_at_the_start_of_a_worker", &db).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("agent-host-boot-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create the config dir");
    stack.write_config(&dir, true, "");
    let (mut child, port) = support::spawn_service_in(&url, Some(&dir), &[worker_on(), ("RUST_LOG", "paigasus_agent_host=info,warn".to_string())]);
    support::wait_for_status(&mut child, port, "/readyz", 200, READY_BUDGET).await;
    wait_for_log(&child, "paigasus-agent-host started").await;
    let log = child.tail();
    assert!(log.contains("the worker pool started"), "the boot ran the checks of a worker; log:\n{log}");
    // The hosted agent of the stack is the control: the two checks ran and name it.
    assert!(
        log.contains("an active agent is in another org") && log.contains("an active agent names a model"),
        "the checks of the agents ran; log:\n{log}"
    );
    for id in &external {
        assert!(!log.contains(&id.uuid().to_string()), "a message about an external agent; log:\n{log}");
    }
}
