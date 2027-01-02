// SPDX-License-Identifier: Apache-2.0

//! SMA-571 AC 1 + AC 2 end to end, through the real composition root.
//!
//! `serve()` lives in `src/main.rs` and integration tests link the LIB, so this spawns the built
//! binary as a subprocess — the only suite in the crate that does. The alternative, re-creating
//! the boot ordering in-process, would be vacuous: the ordering IS what is under test.
//!
//! The deferred phase is pinned open by holding SMA-559's migration advisory lock from a second
//! session, so this does not race a fast migration.
//!
//! This is also where SMA-571 Task 3's review gap gets closed: `boot_deferred.rs`'s Docker-free
//! `grpc_health_answers_not_serving_while_the_slot_is_empty` only asserts `grpc-status != "14"`,
//! which proves health isn't swallowed by the migrating fallback but never decodes
//! `HealthCheckResponse.status` to confirm it is actually `NOT_SERVING`. This suite decodes it on
//! both sides of the migrate -> ready transition, via a real `tonic_health` client against the
//! spawned process, and additionally proves the UNAVAILABLE -> UNAUTHENTICATED flip on a real
//! `TenancyService` RPC that is the delegation evidence Task 4's implementer only checked by hand.

mod support;

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use paigasus_iam::adapters::persistence::migration_lock::MIGRATION_LOCK_KEY;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1::CreateOrganizationRequest;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use tonic::Code;
use tonic_health::pb::health_check_response::ServingStatus;
use tonic_health::pb::{HealthCheckRequest, health_client::HealthClient};

/// Kills the child on drop, so a failing assertion cannot leave a service holding a port.
struct Child {
    child: std::process::Child,
    /// BOTH the child's stdout AND stderr, drained on background threads into one buffer and
    /// capped at 512KiB (the migration's SQL logs alone fill 16KiB, which hid the SMA-937 lines) — surfaced in panic messages below. `Stdio::piped()` with nobody reading
    /// it is a real deadlock risk (a full OS pipe buffer blocks the child's next write, which
    /// during the migration wait would silently hang the very boot sequence this test is
    /// timing), not merely a missed diagnostic — draining it is load-bearing, the capture is the
    /// bonus.
    ///
    /// **Both streams, not stderr alone (SMA-571 final review fix).** `paigasus_logging::init`
    /// installs `tracing_subscriber::fmt::layer()` with no `.with_writer` override, and that
    /// layer's default `MakeWriter` is `io::stdout` — so EVERY structured log line this process
    /// emits, including `"shutdown signal received during boot"`/`"drain timed out"`, goes to
    /// STDOUT. A stderr-only capture (this struct's original shape) observes only bare Rust
    /// panics and never a single `tracing::info!`/`warn!` line — measured directly: before this
    /// fix, `sigterm_during_the_deferred_phase_exits_promptly`'s new log assertions failed with
    /// an EMPTY `child.tail()`, not a not-found substring, which is what exposed this.
    log: Arc<Mutex<String>>,
    /// The two draining threads, taken by [`Child::drain`] — joining them is how a caller that
    /// has already observed the child exit proves the pipes are FULLY drained (EOF reached and
    /// every line pushed into `log`) before reading `tail()`, rather than racing a
    /// still-draining background thread the instant after `try_wait` returns `Some`.
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Child {
    fn tail(&self) -> String {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Blocks until both reader threads have hit EOF on their pipe. Only meaningful to call
    /// AFTER the child process itself has been confirmed exited (otherwise this simply blocks
    /// for the process's remaining lifetime) — see [`Child::readers`]'s doc.
    fn drain(&mut self) {
        for handle in self.readers.drain(..) {
            let _ = handle.join();
        }
    }
}

async fn scalar_bool(db: &DatabaseConnection, sql: &str) -> bool {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_string()))
        .await
        .expect("query")
        .expect("row")
        .try_get::<bool>("", "v")
        .expect("bool column")
}

/// A pool pinned to ONE physical connection, so the session-level advisory lock taken on it
/// stays held across the later `pg_advisory_unlock` call. Mirrors `migration_lock_pg.rs`'s
/// `connect_pinned` (`tests/migration_lock_pg.rs:109-114`) — a plain `Database::connect` (a
/// multi-connection pool by default) hands out connections round-robin, so the lock and the
/// unlock could land on two DIFFERENT physical sessions. Postgres session-level advisory locks
/// are per-session, so that unlock would return `false` (an assertable failure, not a silent
/// one) while the lock stayed held on the abandoned session — wedging the migrator for the rest
/// of the test run instead of merely failing loudly.
async fn connect_pinned(url: &str) -> DatabaseConnection {
    let mut opts = ConnectOptions::new(url.to_string());
    opts.max_connections(1).min_connections(1);
    Database::connect(opts).await.expect("connect pinned")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
}

async fn http_status(port: u16, path: &str) -> Option<(u16, String)> {
    let resp = reqwest::Client::new().get(format!("http://127.0.0.1:{port}{path}")).timeout(Duration::from_secs(2)).send().await.ok()?;
    let status = resp.status().as_u16();
    Some((status, resp.text().await.ok()?))
}

/// The value of the UNLABELLED sample `name` in a Prometheus text exposition, or `None`.
///
/// Reads sample lines only. A `# HELP`/`# TYPE` line is skipped: `describe_iam_metrics()` can
/// write those with no series, so a `contains(name)` would pass with the SMA-713 prime deleted.
/// The name must match exactly, so `<name>_created` or a labelled `<name>{…}` does not count.
fn sample_value<'a>(exposition: &'a str, name: &str) -> Option<&'a str> {
    exposition.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
        let (metric, value) = line.split_once(' ')?;
        (metric == name).then(|| value.trim())
    })
}

#[test]
fn sample_value_reads_only_the_exact_unlabelled_sample() {
    let body = "# HELP iam_outbox_relay_publish_failures_total Outbox rows.\n\
                # TYPE iam_outbox_relay_publish_failures_total counter\n\
                iam_outbox_relay_publish_failures_total_created 17\n\
                iam_outbox_relay_publish_failures_total 0\n";
    assert_eq!(sample_value(body, "iam_outbox_relay_publish_failures_total"), Some("0"));

    let header_only = "# HELP iam_outbox_relay_publish_failures_total Outbox rows.\n\
                       # TYPE iam_outbox_relay_publish_failures_total counter\n";
    assert_eq!(sample_value(header_only, "iam_outbox_relay_publish_failures_total"), None);

    let other = "iam_outbox_relay_publish_failures_total_created 0\n";
    assert_eq!(sample_value(other, "iam_outbox_relay_publish_failures_total"), None);
}

/// Dials the gRPC port, retrying briefly. The HTTP and gRPC listeners are bound back-to-back in
/// `main.rs` but not atomically, so a caller that has only confirmed `/healthz` might still beat
/// the gRPC `bind` by a few microseconds.
async fn connect_grpc(port: u16) -> tonic::transport::Channel {
    let mut last_err = None;
    for _ in 0..50 {
        match tonic::transport::Endpoint::new(format!("http://127.0.0.1:{port}")).expect("endpoint").connect().await {
            Ok(channel) => return channel,
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    panic!("gRPC port {port} never accepted a connection: {last_err:?}");
}

/// Polls `/healthz` until the listener answers 200. Panics with the child log otherwise.
async fn wait_for_healthz(port: u16, child: &Child) {
    for _ in 0..100 {
        if let Some((200, _)) = http_status(port, "/healthz").await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the listener must bind while the migration lock is held; log:\n{}", child.tail());
}

fn spawn_iam(db_url: &str, http_port: u16, grpc_port: u16) -> Child {
    spawn_iam_with(db_url, http_port, grpc_port, &[])
}

/// [`spawn_iam`] with extra `IAM_*` environment entries, for example
/// `("IAM_OUTBOX__RELAY_ENABLED", "false")` (`Env::prefixed("IAM_").split("__")`, config.rs:998).
fn spawn_iam_with(db_url: &str, http_port: u16, grpc_port: u16, extra_env: &[(&str, &str)]) -> Child {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-iam"));
    cmd.env("IAM_DATABASE_URL", db_url)
        .env("IAM_HTTP_ADDR", format!("127.0.0.1:{http_port}"))
        .env("IAM_GRPC_ADDR", format!("127.0.0.1:{grpc_port}"))
        .env("IAM_AUTHN__ISSUERS", r#"[{issuer="https://idp.example.com",audiences=["paigasus"]}]"#)
        .env("IAM_API_KEYS__PEPPER", "cGFpZ2FzdXMtc21va2UtcGVwcGVyLW5vdC1hLXJlYWwtc2VjcmV0LTAwMA==")
        .env("IAM_MIGRATION__LOCK_WAIT_SECS", "60")
        .envs(extra_env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn paigasus-iam");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let log = Arc::new(Mutex::new(String::new()));
    // Two draining threads into the SAME buffer: `tracing_subscriber`'s JSON layer writes to
    // stdout (see this struct's doc), but stderr still carries bare Rust panics, so both are
    // captured rather than picking one.
    let readers = [("stdout", Box::new(stdout) as Box<dyn std::io::Read + Send>), ("stderr", Box::new(stderr))]
        .into_iter()
        .map(|(name, reader)| {
            let writer = log.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(reader).lines().map_while(Result::ok) {
                    let mut buf = writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if buf.len() < 512 * 1024 {
                        buf.push_str(&format!("[{name}] {line}\n"));
                    }
                }
            })
        })
        .collect();
    Child { child, log, readers }
}

/// The warning comes before IAM connects to the database, so this test needs no database.
#[tokio::test]
async fn limits_that_can_go_over_the_decode_limit_log_a_warning_at_start_up() {
    let env = [("IAM_TOOL_POLICIES__ENABLED", "true"), ("IAM_TOOL_POLICIES__MAX_MCP_SERVERS", "1000")];
    let child = spawn_iam_with("postgres://u:p@127.0.0.1:1/none", free_port(), free_port(), &env);
    for _ in 0..300 {
        if child.tail().lines().any(|line| line.contains("WARN") && line.contains("tool_policies.max_mcp_servers (1000)")) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no warning in the log:\n{}", child.tail());
}

/// AC 1 and AC 2: while the migration lock is held elsewhere, the replica is BOUND and visibly
/// unready — not absent. Before SMA-571 every HTTP request below would be connection-refused.
///
/// The three HTTP probes are deliberately not interchangeable: `/healthz` is 200, `/readyz` is
/// 503 with its `{"status":"migrating"}` body (AC 1's distinguishability requirement), and an
/// app route is 503 with the registered `service-migrating` error envelope (the SMA-587 contract
/// every `/v1/*` error obeys).
///
/// Also proves the D7 gRPC contract end to end: `HealthCheckResponse.status` is decoded (not
/// merely "not UNAVAILABLE") on both sides of the transition, and a real, unauthenticated
/// `TenancyService` RPC over the same connection flips from UNAVAILABLE (14, the boot slot's
/// catch-all) to UNAUTHENTICATED (16, `AuthLayer` rejecting the missing bearer) once the slot
/// installs — that flip is what proves the real router took over, not merely that SOME response
/// came back.
#[tokio::test]
async fn a_lock_blocked_replica_is_bound_and_reports_migrating() {
    let Some((node, _pinned)) = support::start_raw_postgres().await else {
        eprintln!("skipping boot lifecycle test: Docker unavailable");
        return;
    };
    let url = support::connection_url(&node).await;

    // `pg_try_advisory_lock`, not the blocking form: the latter returns void and cannot assert
    // its own setup, so a holder that silently failed would make this whole test vacuous.
    let holder = connect_pinned(&url).await;
    assert!(
        scalar_bool(&holder, &format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must actually acquire the lock"
    );

    let (http_port, grpc_port) = (free_port(), free_port());
    let child = spawn_iam(&url, http_port, grpc_port);

    // Poll for the bind — the process still has to load config and connect to Postgres.
    let mut healthz = None;
    for _ in 0..100 {
        if let Some(r) = http_status(http_port, "/healthz").await {
            healthz = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (status, _) = healthz.unwrap_or_else(|| panic!("the listener must bind while the migration lock is held; stderr:\n{}", child.tail()));
    assert_eq!(status, 200, "AC 1: /healthz answers 200 while migrating");

    let (status, body) = http_status(http_port, "/readyz").await.expect("readyz");
    assert_eq!(status, 503, "AC 1: /readyz is 503 while migrating");
    assert!(body.contains("migrating"), "AC 1: the body distinguishes migrating from a failed ping, got {body}");

    // SMA-713 T1: the publish-failure counter is primed at zero BEFORE the migration. The lock is
    // held, so no relay tick has run and only the prime in `serve()` can make this sample.
    // `/metrics` is on the HTTP port because `metrics.addr` is unset (the default).
    let (status, metrics) = http_status(http_port, "/metrics").await.expect("metrics while migrating");
    assert_eq!(status, 200, "SMA-713: /metrics answers while migrating");
    assert_eq!(
        sample_value(&metrics, "iam_outbox_relay_publish_failures_total"),
        Some("0"),
        "SMA-713 T1: main must prime the publish-failure counter at zero when the relay is enabled; /metrics:\n{metrics}"
    );
    assert_eq!(
        sample_value(&metrics, "iam_outbox_relay_parked_total"),
        Some("0"),
        "SMA-490: main must prime the parked counter at zero when the relay is enabled; /metrics:\n{metrics}"
    );

    // An APP route, through the real binary. `/readyz` above keeps its `{"status":…}` body — it
    // is a probe, outside CorrelationLayer, and its three values ARE AC 1 — but `/v1/*` is the
    // API surface, so its 503 must speak the SMA-587 envelope with a registered reason. Asserted
    // end to end here (not only in the in-process suites) because the binary is what an operator
    // and the gateway actually talk to.
    let (status, body) = http_status(http_port, "/v1/organizations").await.expect("app route while migrating");
    assert_eq!(status, 503, "AC 2: an app route is 503 while migrating — not 404 and not 401");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_else(|e| panic!("the app-route 503 must be JSON ({e}), got {body}"));
    assert_eq!(
        parsed["error"]["code"],
        ErrorReason::ServiceMigrating.as_wire_reason().expect("not the Unspecified sentinel"),
        "the app-route 503 must carry the registered reason, got {body}"
    );

    // One channel, reused across the whole migrate -> ready transition below — the same
    // connection experiencing both halves, mirroring the manual run in the task-4 report.
    let channel = connect_grpc(grpc_port).await;
    let mut health_client = HealthClient::new(channel.clone());
    let mut tenancy_client = TenancyServiceClient::new(channel);

    let resp = health_client
        .check(HealthCheckRequest { service: String::new() })
        .await
        .expect("gRPC health check while migrating")
        .into_inner();
    assert_eq!(
        resp.status,
        ServingStatus::NotServing as i32,
        "AC 2: gRPC health must report NOT_SERVING while migrating — not merely avoid UNAVAILABLE"
    );

    // SMA-937: the gauge follows the same state as the service "": 0 before the migration.
    assert_eq!(
        sample_value(&metrics, "iam_grpc_health_serving"),
        Some("0"),
        "SMA-937: the gRPC health gauge is 0 while migrating; /metrics:\n{metrics}"
    );

    let err = tenancy_client
        .create_organization(CreateOrganizationRequest {
            slug: "sma-571-migrating".to_string(),
            name: "SMA-571".to_string(),
        })
        .await
        .expect_err("the deferred slot must reject every app RPC while migrating");
    assert_eq!(err.code(), Code::Unavailable, "AC 2: a live app RPC must be UNAVAILABLE, not absent or UNIMPLEMENTED, while migrating");

    assert!(
        scalar_bool(&holder, &format!("SELECT pg_advisory_unlock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must actually release the lock"
    );

    // Once the lock is free the replica migrates and flips to ready. Budget is 90s (900 x
    // 100ms), not the bind-wait loop's tight 10s: SMA-571's migration path (`migrate_under_lock`
    // in `migration_lock.rs`) polls the advisory lock on `lock_wait_secs` but imposes no fixed
    // ceiling of its own on the migration itself, so a slow-but-CORRECT run under loaded CI must
    // not exhaust this loop and report a false failure — unlike the bind-wait and SIGTERM
    // budgets, which stay tight deliberately because that tightness is what makes their
    // respective regressions detectable.
    let mut ready = false;
    for _ in 0..900 {
        if let Some((200, _)) = http_status(http_port, "/readyz").await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the replica must become ready once the migration lock is released; stderr:\n{}", child.tail());

    let resp = health_client
        .check(HealthCheckRequest { service: String::new() })
        .await
        .expect("gRPC health check once installed")
        .into_inner();
    assert_eq!(resp.status, ServingStatus::Serving as i32, "gRPC health must flip to SERVING once the boot slot is installed");
    let (_, metrics) = http_status(http_port, "/metrics").await.expect("metrics once installed");
    assert_eq!(
        sample_value(&metrics, "iam_grpc_health_serving"),
        Some("1"),
        "SMA-937: the gRPC health gauge is 1 once installed; /metrics:\n{metrics}"
    );

    let err = tenancy_client
        .create_organization(CreateOrganizationRequest {
            slug: "sma-571-ready".to_string(),
            name: "SMA-571".to_string(),
        })
        .await
        .expect_err("an unauthenticated RPC must still be rejected once installed — by AuthLayer, not the boot slot");
    assert_eq!(
        err.code(),
        Code::Unauthenticated,
        "the UNAVAILABLE -> UNAUTHENTICATED transition IS the proof that the real, AuthLayer-wrapped router took over"
    );
}

/// SMA-713 T2: the prime is gated like the relay. With `outbox.relay_enabled = false` no relay
/// runs, so `main` must not make the publish-failure or the parked series. The lock is held, as in
/// T1, so the assertions read the state before any migration.
#[tokio::test]
async fn a_relay_disabled_replica_does_not_prime_the_relay_counters() {
    let Some((node, _pinned)) = support::start_raw_postgres().await else {
        eprintln!("skipping boot lifecycle test: Docker unavailable");
        return;
    };
    let url = support::connection_url(&node).await;
    let holder = connect_pinned(&url).await;
    assert!(
        scalar_bool(&holder, &format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must actually acquire the lock"
    );

    let (http_port, grpc_port) = (free_port(), free_port());
    let child = spawn_iam_with(&url, http_port, grpc_port, &[("IAM_OUTBOX__RELAY_ENABLED", "false")]);
    wait_for_healthz(http_port, &child).await;

    let (status, metrics) = http_status(http_port, "/metrics").await.expect("metrics while migrating");
    assert_eq!(status, 200, "SMA-713: /metrics answers while migrating");
    // A control in the same body: the JIT defect series is primed unconditionally
    // (`prime_jit_provisioning_failures`), so an empty or wrong body cannot pass this test.
    assert!(
        metrics.lines().any(|l| !l.starts_with('#') && l.starts_with("iam_jit_provisioning_failures_total{")),
        "control: the unconditional JIT prime must be visible; /metrics:\n{metrics}"
    );
    assert_eq!(
        sample_value(&metrics, "iam_outbox_relay_publish_failures_total"),
        None,
        "SMA-713 T2: with the relay disabled, main must not prime the publish-failure counter; /metrics:\n{metrics}"
    );
    assert_eq!(
        sample_value(&metrics, "iam_outbox_relay_parked_total"),
        None,
        "SMA-490: with the relay disabled, main must not prime the parked counter; /metrics:\n{metrics}"
    );

    assert!(
        scalar_bool(&holder, &format!("SELECT pg_advisory_unlock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must actually release the lock"
    );
}

/// §4.6: SIGTERM during the deferred phase must drain promptly, not be ignored until the lock
/// wait expires and SIGKILL arrives — which is the stranded-backend scenario in the RUNBOOK.
///
/// Sent via the `kill(1)` binary rather than `libc::kill`: POSIX and present on both macOS and
/// Linux CI, and avoids adding `libc` as a new workspace dependency for one assertion.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_during_the_deferred_phase_exits_promptly() {
    let Some((node, _pinned)) = support::start_raw_postgres().await else {
        eprintln!("skipping boot lifecycle test: Docker unavailable");
        return;
    };
    let url = support::connection_url(&node).await;
    let holder = connect_pinned(&url).await;
    assert!(
        scalar_bool(&holder, &format!("SELECT pg_try_advisory_lock({MIGRATION_LOCK_KEY}) AS v")).await,
        "the holder must actually acquire the lock"
    );

    let (http_port, grpc_port) = (free_port(), free_port());
    let mut child = spawn_iam(&url, http_port, grpc_port);

    // Require the precondition, not merely attempt it (CodeRabbit, PR 167): this test is titled
    // "during the deferred phase", i.e. while the listener is live and answering — so if the bind
    // never happens, the SIGTERM handler (installed before the boot `select!`, see below) would
    // still catch the signal and the process would still exit 0 promptly with NO listener ever
    // having come up, and every assertion after this point would pass having proven nothing about
    // "SIGTERM while listeners are live". Mirrors
    // `a_lock_blocked_replica_is_bound_and_reports_migrating`'s own bind-wait assertion above.
    let mut bound = None;
    for _ in 0..100 {
        if let Some(r) = http_status(http_port, "/healthz").await {
            bound = Some(r);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (status, _) = bound.unwrap_or_else(|| panic!("the listener must bind while the migration lock is held; stderr:\n{}", child.tail()));
    assert_eq!(status, 200, "the precondition for this test — a live /healthz — must hold before SIGTERM is sent");

    let pid = child.child.id();
    let status = std::process::Command::new("kill").arg("-TERM").arg(pid.to_string()).status().expect("run kill(1)");
    assert!(status.success(), "kill -TERM {pid} failed: {status:?}");

    let started = std::time::Instant::now();
    let exit_status = loop {
        if let Some(exit_status) = child.child.try_wait().expect("try_wait") {
            break exit_status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "SIGTERM must be honoured during the deferred phase, not after lock_wait_secs; stderr:\n{}",
            child.tail()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    // The 20s bound above only proves the process died PROMPTLY — it does not prove it died
    // GRACEFULLY, and those are not the same thing. `shutdown_signal()`'s
    // `tokio::signal::unix::signal(SignalKind::terminate())` registration (the call that installs
    // our own SIGTERM handler) only runs once its future is first polled; if a future regression
    // ever dropped `shutdown` from the boot-phase `select!`'s branch list, that handler would
    // never be installed during the deferred phase, and the OS's DEFAULT disposition for SIGTERM
    // (terminate immediately) would kill the process instead — which also happens well inside
    // this 20s window. Measured directly on that exact mutation (SMA-571 task 6 fix round 1):
    // `ExitStatus(unix_wait_status(15))` at ~102ms — a signal-terminated exit, not a normal
    // return from `main()` — yet a bare "exited within 20s" check passed anyway. `code()` is
    // `Some(_)` only for a normal exit (`ExitStatusExt::signal()` would report `Some(15)` for the
    // regression above); asserting it is `Some(0)` is what actually distinguishes "caught SIGTERM
    // and drained gracefully" from "nothing was listening and the kernel killed it". Do not
    // "simplify" this back to a bare promptness check — that is precisely the check that already
    // passed for the wrong reason once.
    assert_eq!(
        exit_status.code(),
        Some(0),
        "the process must exit NORMALLY (via main()'s own Ok return), not be signal-terminated by \
         an unhandled default SIGTERM disposition; status = {exit_status:?}, stderr:\n{}",
        child.tail()
    );

    // Neither `elapsed < 20s` nor `code() == Some(0)` above can see a REGRESSION that still exits
    // cleanly but slowly: SIGTERM caught -> `tx.send(())` -> a server task stops observing the
    // shutdown watch -> `drain_bounded` times out at its 10s `DRAIN_TIMEOUT` -> logs "drain timed
    // out with tasks not yet joined" -> `main` still returns `Ok(())` -> exit 0, well inside the
    // 20s budget. That sequence would pass every assertion above unchanged. The child's stdout
    // AND stderr are already captured (see `Child::log`'s doc — the structured log lines below
    // are on STDOUT, not stderr); use it to pin the boot-phase shutdown arm's own log line and
    // rule out the drain-timeout line, matching `main.rs`'s exact strings verbatim
    // (`"shutdown signal received during boot"` / `"drain timed out"`). `drain()` first: the
    // process is confirmed exited above, but the reader threads race their own EOF against this
    // assertion, so block until both pipes are FULLY drained rather than reading `tail()` the
    // instant `try_wait` returns.
    child.drain();
    let log = child.tail();
    assert!(
        log.contains("shutdown signal received during boot"),
        "the boot-phase select! arm must have observed the signal; stderr:\n{log}"
    );
    assert!(
        !log.contains("drain timed out"),
        "a clean SIGTERM-during-boot exit must not need the drain's timeout budget at all; stderr:\n{log}"
    );
}

/// Polls `check("")` every 200 ms until the status is `want` or the budget ends.
async fn wait_for_health(client: &mut HealthClient<tonic::transport::Channel>, want: ServingStatus, budget: Duration) -> bool {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if let Ok(resp) = client.check(HealthCheckRequest { service: String::new() }).await
            && resp.into_inner().status == want as i32
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

const FAST_PING_ENV: [(&str, &str); 3] = [
    ("IAM_HEALTH__DB_PING_INTERVAL_MS", "1000"),
    ("IAM_HEALTH__DB_PING_TIMEOUT_MS", "500"),
    ("IAM_HEALTH__DB_FAILURE_THRESHOLD", "2"),
];

async fn gauge(http_port: u16) -> Option<String> {
    let (_, metrics) = http_status(http_port, "/metrics").await?;
    sample_value(&metrics, "iam_grpc_health_serving").map(str::to_owned)
}

/// SMA-937: a database outage sets the gRPC health `NOT_SERVING`. A recovery sets it `SERVING`.
/// The container is paused, not stopped, so the mapped port stays the same.
#[tokio::test]
async fn a_database_outage_sets_grpc_health_not_serving_and_recovery_sets_serving() {
    let Some((node, _pinned)) = support::start_raw_postgres().await else {
        eprintln!("skipping boot lifecycle test: Docker unavailable");
        return;
    };
    let url = support::connection_url(&node).await;
    let (http_port, grpc_port) = (free_port(), free_port());
    let child = spawn_iam_with(&url, http_port, grpc_port, &FAST_PING_ENV);
    wait_for_healthz(http_port, &child).await;
    let mut client = HealthClient::new(connect_grpc(grpc_port).await);

    assert!(
        wait_for_health(&mut client, ServingStatus::Serving, Duration::from_secs(60)).await,
        "health must be SERVING after the boot; log:\n{}",
        child.tail()
    );

    node.pause().await.expect("pause the database");
    assert!(
        wait_for_health(&mut client, ServingStatus::NotServing, Duration::from_secs(20)).await,
        "health must be NOT_SERVING after the database stops answering; log:\n{}",
        child.tail()
    );
    assert_eq!(gauge(http_port).await.as_deref(), Some("0"), "the gauge is 0 during the outage");

    node.unpause().await.expect("unpause the database");
    assert!(
        wait_for_health(&mut client, ServingStatus::Serving, Duration::from_secs(20)).await,
        "health must be SERVING again after the database answers; log:\n{}",
        child.tail()
    );
    assert_eq!(gauge(http_port).await.as_deref(), Some("1"), "the gauge is 1 after the recovery");

    // The monitor logs the recovery after it sets the status, and the pipe reader adds a delay.
    let transitions = |log: &str| log.contains("gRPC health is NOT_SERVING") && log.contains("gRPC health is SERVING again");
    for _ in 0..25 {
        if transitions(&child.tail()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let log = child.tail();
    assert!(log.contains("gRPC health is NOT_SERVING"), "the transition to NOT_SERVING must be logged; log:\n{log}");
    assert!(log.contains("gRPC health is SERVING again"), "the recovery must be logged; log:\n{log}");
    assert!(!log.contains("postgres://"), "no log line may carry the database URL; log:\n{log}");
}

/// SMA-937: with `health.db_monitor_enabled = false` the gRPC health ignores the database.
#[tokio::test]
async fn the_switch_off_keeps_grpc_health_serving_through_an_outage() {
    let Some((node, _pinned)) = support::start_raw_postgres().await else {
        eprintln!("skipping boot lifecycle test: Docker unavailable");
        return;
    };
    let url = support::connection_url(&node).await;
    let (http_port, grpc_port) = (free_port(), free_port());
    let mut env = FAST_PING_ENV.to_vec();
    env.push(("IAM_HEALTH__DB_MONITOR_ENABLED", "false"));
    let child = spawn_iam_with(&url, http_port, grpc_port, &env);
    wait_for_healthz(http_port, &child).await;
    let mut client = HealthClient::new(connect_grpc(grpc_port).await);

    assert!(
        wait_for_health(&mut client, ServingStatus::Serving, Duration::from_secs(60)).await,
        "health must be SERVING after the boot; log:\n{}",
        child.tail()
    );
    // The warning follows the install by a few microseconds, and the pipe reader adds a delay.
    for _ in 0..25 {
        if child.tail().contains("health.db_monitor_enabled = false") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        child.tail().contains("health.db_monitor_enabled = false"),
        "the switch-off warning must be logged; log:\n{}",
        child.tail()
    );

    node.pause().await.expect("pause the database");
    tokio::time::sleep(Duration::from_secs(6)).await;
    let status = client.check(HealthCheckRequest { service: String::new() }).await.expect("health check").into_inner().status;
    assert_eq!(status, ServingStatus::Serving as i32, "health must stay SERVING with the monitor off; log:\n{}", child.tail());
    assert_eq!(gauge(http_port).await.as_deref(), Some("1"), "the gauge stays 1 with the monitor off");
    node.unpause().await.expect("unpause the database");
}
