// SPDX-License-Identifier: Apache-2.0

//! The proof of the agent host alerts at the host level (SMA-910 spec §6). Four faults run against
//! a real Postgres, and the test reads the rendered Prometheus text after each one: a stuck inbox,
//! a dead inbox event, a late scheduler and a dead outbox delivery. Then a failed sandbox probe and
//! a paused model set their gauges through the real code, with no database, and so does the
//! certificate of the gRPC listener. Last, it reads
//! `agent-host.rules.yml` and checks that every metric name and every equality label matcher of
//! each alert expression is in the rendered text.
//!
//! The thresholds live only in the rules file. The faults are sized above them (600 s of age
//! against 300 s and 120 s), and the test does not copy them.
//!
//! One test runs the four faults, so they share one recorder. The recorder is the thread-local
//! default of the current-thread runtime of the test, so every metric call of the faults (the
//! spawned tasks included) runs on the test thread and goes to it. nextest runs each test in its
//! own process, so no other test sees this recorder.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use paigasus_agent_host::adapters::grpc::tls::AgentGrpcTls;
use paigasus_agent_host::adapters::persistence::delivery_queue::{PgDeliveryQueue, QueueSettings};
use paigasus_agent_host::adapters::persistence::lease_store::{PgInboxSampler, PgLeaseStore, prime_inbox_metrics};
use paigasus_agent_host::adapters::persistence::scheduler::{AfterInsertHook, PgScheduler, SchedulerSettings};
use paigasus_agent_host::adapters::sandbox::probe::{ProbeVerdict, record as record_probe};
use paigasus_agent_host::application::inbox_sampler::{InboxSampler, record_sample};
use paigasus_agent_host::application::outbox_loop::{ChannelSet, Dispatcher, OutboxLoopSettings, prime_outbox_metrics};
use paigasus_agent_host::application::scheduler_loop::{LoopSettings, run_scheduler_loop};
use paigasus_agent_host::application::worker::breaker::{FaultKey, HostFaultBreaker, HostFaultSettings};
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::ids::InboxId;
use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ClaimedSend, SealedSecret, SecretError, SendResult, WebhookSecret, WebhookSecrets};
use paigasus_agent_host_core::ports::{InsertOutcome, LeaseRepository, Scheduler};
use paigasus_agent_host_core::timer::{BundledTzResolver, WALK_BOUND};
use paigasus_observability::promql::{label_matchers, metric_idents, strip_series_suffix};
use paigasus_tls::listener::GrpcTlsConfig;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction};
use support::inbox::{insert_inbox, migrated_postgres};
use support::lease::{insert_pending_event, insert_run, insert_thread};
use support::outbox::{insert_channel, queue_message};
use tokio::sync::{Notify, oneshot, watch};
use uuid::Uuid;

/// The age of every injected fault: above each age threshold of the rules file.
const FAULT_AGE_SECS: i64 = 600;

/// A timestamp gauge is fresh when it is at most this far from the test's own clock.
const FRESH_SECS: f64 = 60.0;

fn now_unix_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after the epoch").as_secs_f64()
}

/// One rendered sample line, split.
struct Line<'a> {
    name: &'a str,
    labels: Vec<(&'a str, &'a str)>,
    value: f64,
}

/// One rendered sample line, split: the series name, the label pairs and the value. `None` for a
/// comment, a blank line or a line that is not a sample.
fn parse_line(line: &str) -> Option<Line<'_>> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (series, value) = line.rsplit_once(' ')?;
    let value: f64 = value.parse().ok()?;
    let Some((name, labels)) = series.split_once('{') else {
        return Some(Line {
            name: series,
            labels: Vec::new(),
            value,
        });
    };
    let labels = labels.strip_suffix('}')?;
    // The exporter writes `k="v"` pairs joined by `,` and escapes a `"` in a value. The agent host
    // label values hold no `,` or `"`, so a split on `",` is exact here.
    let labels = labels
        .split("\",")
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.split_once("=\"").map(|(k, v)| (k, v.trim_end_matches('"'))))
        .collect();
    Some(Line { name, labels, value })
}

/// The value of the first rendered sample of `name` whose label set holds every pair of `labels`.
fn sample(text: &str, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
    text.lines()
        .filter_map(parse_line)
        .find_map(|l| (l.name == name && labels.iter().all(|want| l.labels.contains(want))).then_some(l.value))
}

/// `sample`, with a panic that prints the whole render when the series is missing.
fn must(text: &str, name: &str, labels: &[(&str, &str)]) -> f64 {
    sample(text, name, labels).unwrap_or_else(|| panic!("no rendered sample {name}{labels:?}:\n{text}"))
}

fn assert_fresh(text: &str, name: &str) {
    let ts = must(text, name, &[]);
    let now = now_unix_secs();
    assert!((ts - now).abs() <= FRESH_SECS, "{name} = {ts} is not within {FRESH_SECS} s of now ({now})");
}

/// Tells the test that the fire inserted its event, then holds the fire transaction (and the row
/// lock of the timer) until the test releases it.
struct HoldHook {
    reached: Mutex<Option<oneshot::Sender<()>>>,
    release: Notify,
}

#[async_trait]
impl AfterInsertHook for HoldHook {
    async fn after_insert(&self, _txn: &DatabaseTransaction, _outcome: &InsertOutcome) {
        if let Some(tx) = self.reached.lock().expect("lock").take() {
            let _ = tx.send(());
        }
        self.release.notified().await;
    }
}

/// A webhook channel that answers every send with a permanent error, as a receiver's 400 does.
struct RejectingWebhook;

#[async_trait]
impl Channel for RejectingWebhook {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Webhook
    }
    async fn send(&self, _claim: &ClaimedSend, _secrets: &[WebhookSecret]) -> SendResult {
        SendResult::Permanent("http 400".into())
    }
}

/// Opens every sealed secret as its own bytes (the test channel holds a dummy secret).
struct OpenAll;

impl WebhookSecrets for OpenAll {
    fn generate(&self) -> Result<WebhookSecret, SecretError> {
        Ok(WebhookSecret::new(vec![1; 32]))
    }
    fn seal(&self, _channel: Uuid, _secret: &WebhookSecret) -> Result<SealedSecret, SecretError> {
        Err(SecretError::NoKey)
    }
    fn open(&self, _channel: Uuid, sealed: &[u8]) -> Result<WebhookSecret, SecretError> {
        Ok(WebhookSecret::new(sealed.to_vec()))
    }
}

fn scheduler(db: &DatabaseConnection) -> PgScheduler {
    let settings = SchedulerSettings {
        statement_timeout: Duration::from_secs(5),
        max_fire_attempts: 3,
        backoff_base: Duration::from_secs(60),
        walk_bound: WALK_BOUND,
    };
    PgScheduler::new(db.clone(), Arc::new(BundledTzResolver::new()), settings)
}

fn dispatcher(db: &DatabaseConnection) -> Dispatcher {
    let queue = QueueSettings {
        claim_ttl: Duration::from_secs(120),
        max_age: Duration::from_secs(168 * 3600),
        backoff_base: Duration::from_secs(30),
        retention_days: 30,
        batch: 100,
        exempt_rate_limit_per_hour: 30,
        digest_max_items: 50,
    };
    let settings = OutboxLoopSettings {
        poll_interval: Duration::from_secs(1),
        concurrency: 8,
        send_timeout: Duration::from_secs(5),
        fault_backoff_base: Duration::from_secs(30),
        housekeeping_batch: 100,
        claim_ttl: queue.claim_ttl,
    };
    let channels = ChannelSet {
        webhook: Some(Arc::new(RejectingWebhook)),
        email: None,
    };
    Dispatcher::new(
        Arc::new(PgDeliveryQueue::new(db.clone(), queue, Arc::new(BundledTzResolver::new()))),
        channels,
        Some(Arc::new(OpenAll)),
        settings,
    )
}

/// A new inbox of a new agent (model `scripted`) of `org` and `principal`.
async fn new_inbox(db: &DatabaseConnection, org: Uuid, principal: Uuid) -> Uuid {
    let inbox = Uuid::new_v4();
    insert_inbox(db, org, inbox, Uuid::new_v4(), principal).await;
    inbox
}

async fn exec(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Every `groups[].rules[]` entry of the rules file with an `alert` key, as `(alert, expr)`.
fn alert_exprs(doc: &serde_norway::Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for group in doc.get("groups").and_then(serde_norway::Value::as_sequence).expect("groups") {
        for rule in group.get("rules").and_then(serde_norway::Value::as_sequence).expect("rules") {
            let Some(alert) = rule.get("alert").and_then(serde_norway::Value::as_str) else { continue };
            let expr = rule.get("expr").and_then(serde_norway::Value::as_str).unwrap_or_else(|| panic!("{alert}: no expr"));
            out.push((alert.to_owned(), expr.to_owned()));
        }
    }
    out
}

/// The four alerts of the egress proxy sidecar. The sidecar process emits their metrics
/// (`agent_host_egress_*`), not the agent host, so this render cannot hold them. The sidecar test
/// `tests/alert_series.rs` of `paigasus-egress-proxy` checks them against the sidecar's own render.
/// `rule_misses` asserts that this list is exactly the alerts that read only `agent_host_egress_*`.
const SIDECAR_ALERTS: [&str; 4] = [
    "AgentHostEgressRegistrationFailures",
    "AgentHostEgressRefreshFailures",
    "AgentHostEgressCredentialsNeedAttention",
    "AgentHostEgressSuspended",
];

/// The rules cross-check: each metric of each alert expression has a rendered sample, and each
/// equality label matcher of the expression is a label pair of a rendered sample of one of the
/// expression's metrics. Returns the misses.
fn rule_misses(rules_text: &str, render: &str) -> Vec<String> {
    let doc: serde_norway::Value = serde_norway::from_str(rules_text).expect("parse agent-host.rules.yml");
    let alerts = alert_exprs(&doc);
    assert_eq!(alerts.len(), 13, "agent-host.rules.yml gave {} alerts, expected 9 agent host and 4 sidecar: {alerts:?}", alerts.len());
    let mut egress_only: Vec<&str> = alerts
        .iter()
        .filter(|(_, expr)| {
            let ids = metric_idents(expr);
            !ids.is_empty() && ids.iter().all(|id| id.starts_with("agent_host_egress_"))
        })
        .map(|(alert, _)| alert.as_str())
        .collect();
    egress_only.sort_unstable();
    let mut named = SIDECAR_ALERTS.to_vec();
    named.sort_unstable();
    assert_eq!(egress_only, named, "SIDECAR_ALERTS must be exactly the alerts that read only agent_host_egress_* metrics");
    let lines: Vec<_> = render.lines().filter_map(parse_line).collect();
    let mut misses = Vec::new();
    for (alert, expr) in alerts.iter().filter(|(alert, _)| !SIDECAR_ALERTS.contains(&alert.as_str())) {
        let families: Vec<String> = metric_idents(expr).iter().map(|id| strip_series_suffix(id).to_owned()).collect();
        assert!(!families.is_empty(), "{alert}: the expression names no agent host metric: {expr}");
        let of_expr = |name: &str| families.iter().any(|f| f == strip_series_suffix(name));
        for family in &families {
            if !lines.iter().any(|l| strip_series_suffix(l.name) == family) {
                misses.push(format!("{alert}: no rendered sample of {family}"));
            }
        }
        for (k, v) in label_matchers(expr) {
            if !lines.iter().any(|l| of_expr(l.name) && l.labels.contains(&(k.as_str(), v.as_str()))) {
                misses.push(format!("{alert}: no rendered sample of {families:?} carries {k}=\"{v}\""));
            }
        }
    }
    misses
}

#[tokio::test]
async fn the_four_faults_render_every_series_that_the_alerts_read() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        eprintln!("skipping alert_signals_pg: Docker unavailable");
        return;
    };
    let recorder = paigasus_observability::configured_builder().build_recorder();
    let handle = recorder.handle();
    let _guard = metrics::set_default_local_recorder(&recorder);
    prime_inbox_metrics();
    prime_outbox_metrics();
    let (org, principal) = (Uuid::new_v4(), Uuid::new_v4());

    // 1. Stuck inbox: one event, due 600 s ago, and no worker. One sampler pass.
    let stuck = new_inbox(&db, org, principal).await;
    insert_pending_event(&db, stuck, Uuid::new_v4(), FAULT_AGE_SECS).await;
    let sampler = PgInboxSampler::new(db.clone(), std::sync::Arc::new(vec!["scripted".to_owned()]), Duration::from_secs(5));
    record_sample(&sampler.sample().await, now_unix_secs());
    let text = handle.render();
    let lag = must(&text, "agent_host_inbox_lag_seconds", &[]);
    assert!(lag >= 590.0, "the inbox lag reads the 600 s event: {lag}");
    assert_eq!(must(&text, "agent_host_inbox_pending_events", &[]), 1.0);
    assert_fresh(&text, "agent_host_inbox_sampler_last_success_timestamp_seconds");

    // 2. Dead event: an event at the last attempt. A claim moves it to dead.
    let dead_reason = [("reason", "max_attempts")];
    assert_eq!(must(&text, "agent_host_inbox_events_dead_total", &dead_reason), 0.0, "the prime renders a 0 first");
    assert_eq!(sample(&text, "agent_host_inbox_last_dead_timestamp_seconds", &[]), None, "no dead event yet");
    let exhausted = new_inbox(&db, org, principal).await;
    let event = Uuid::new_v4();
    insert_pending_event(&db, exhausted, event, 10).await;
    exec(&db, &format!("UPDATE inbox_event SET attempts = 5 WHERE id = '{event}'")).await;
    let store = PgLeaseStore::new(db.clone(), Duration::from_secs(5));
    let mut lease = store.acquire(&InboxId::new(org, exhausted), "w", Duration::from_secs(30)).await.expect("acquire").expect("a lease");
    let cfg = ClaimConfig {
        batch_limit: 20,
        max_attempts: 5,
        thread_ttl: Duration::from_secs(86400),
    };
    assert_eq!(store.claim_events(&mut lease, &cfg).await, Ok(None), "the only event goes dead");
    let status = support::scalar_i64(&db, &format!("SELECT count(*) AS n FROM inbox_event WHERE id = '{event}' AND status = 'dead'")).await;
    assert_eq!(status, 1, "the claim moved the event to dead");
    let text = handle.render();
    assert_eq!(must(&text, "agent_host_inbox_events_dead_total", &dead_reason), 1.0);
    assert_fresh(&text, "agent_host_inbox_last_dead_timestamp_seconds");

    // 3. Late scheduler: a follow-up due 600 s ago. Scheduler B fires it and holds the row lock.
    // The loop of scheduler A skips the locked row, and its lag read still sees the row.
    let timed = new_inbox(&db, org, principal).await;
    insert_thread(&db, timed, Uuid::new_v4()).await;
    let timer = Uuid::new_v4();
    let due = format!("date_trunc('second', now() - interval '{FAULT_AGE_SECS} seconds')");
    support::timer::insert_follow_up_row(&db, timed, timer, "agent", &due, "check the build").await;
    let (reached_tx, reached_rx) = oneshot::channel();
    let hook = Arc::new(HoldHook {
        reached: Mutex::new(Some(reached_tx)),
        release: Notify::new(),
    });
    let b = scheduler(&db).with_after_insert_hook(hook.clone());
    let held = tokio::spawn(async move { b.fire_due(1).await });
    tokio::time::timeout(Duration::from_secs(20), reached_rx).await.expect("the hold hook ran").expect("signal");
    let (stop_tx, stop_rx) = watch::channel(());
    let a: Arc<dyn Scheduler> = Arc::new(scheduler(&db));
    let settings = LoopSettings {
        poll_interval: Duration::from_millis(100),
        pass_limit: 10,
    };
    let looped = tokio::spawn(run_scheduler_loop(a, settings, stop_rx));
    // The loop sets the last-pass timestamp after its first pass and lag read.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while sample(&handle.render(), "agent_host_scheduler_last_pass_timestamp_seconds", &[]).is_none() {
        assert!(tokio::time::Instant::now() < deadline, "the scheduler loop made no pass in 20 s");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    stop_tx.send(()).expect("send the shutdown");
    looped.await.expect("join the loop").expect("the loop ends on shutdown");
    let text = handle.render();
    let lag = must(&text, "agent_host_scheduler_lag_seconds", &[]);
    assert!(lag >= 590.0, "the scheduler lag reads the held 600 s timer: {lag}");
    assert_fresh(&text, "agent_host_scheduler_last_success_timestamp_seconds");
    // The loop also writes the success stamp once at its start, so freshness alone does not prove
    // the pass write. A good lag read writes the success stamp with the same `now` as the last-pass
    // stamp. The start write is an earlier clock read, before the pass's database round trips.
    let success = must(&text, "agent_host_scheduler_last_success_timestamp_seconds", &[]);
    let last_pass = must(&text, "agent_host_scheduler_last_pass_timestamp_seconds", &[]);
    assert_eq!(success, last_pass, "the success stamp is the one of the last pass, not the start value");
    hook.release.notify_one();
    assert_eq!(held.await.expect("join the fire").expect("the held fire"), 1, "B fires the timer after the release");

    // 4. Dead outbox delivery: one pass of a dispatcher whose webhook answers a permanent error.
    let dead_webhook = [("kind", "webhook"), ("result", "dead")];
    assert_eq!(must(&text, "agent_host_outbox_deliveries_total", &dead_webhook), 0.0, "the prime renders a 0 first");
    assert_eq!(sample(&text, "agent_host_outbox_last_dead_timestamp_seconds", &[]), None, "no dead delivery yet");
    insert_channel(&db, org, principal, "webhook", true).await;
    let outbox = new_inbox(&db, org, principal).await;
    let run = Uuid::new_v4();
    insert_run(&db, outbox, run, Uuid::new_v4(), 1).await;
    queue_message(&db, outbox, run, false).await;
    let (_keep, never) = watch::channel(());
    assert_eq!(dispatcher(&db).run_pass(&never).await, 1, "the pass claims the one delivery");
    let text = handle.render();
    assert_eq!(must(&text, "agent_host_outbox_deliveries_total", &dead_webhook), 1.0);
    assert_fresh(&text, "agent_host_outbox_last_dead_timestamp_seconds");

    // 5. The sandbox probe: a failed probe sets the gauge of `AgentHostSandboxUnavailable` to 0.
    record_probe(&ProbeVerdict::Fail {
        step: "dry_build".to_owned(),
        errno: None,
        detail: "not used".to_owned(),
    });
    assert_eq!(must(&handle.render(), "agent_host_sandbox_available", &[]), 0.0, "a failed probe renders 0");

    // 6. A paused model: the breaker of the worker counts model-scoped host faults (a gateway 403
    // or 404) and pauses the runs of that model. That sets the gauge of `AgentHostModelRunsPaused`.
    let settings = HostFaultSettings {
        pause_after: 3,
        pause: Duration::from_secs(30),
    };
    let breaker = HostFaultBreaker::new(settings);
    assert_eq!(must(&handle.render(), "agent_host_worker_models_paused", &[]), 0.0, "the breaker primes the gauge at 0");
    let now = tokio::time::Instant::now();
    for _ in 0..settings.pause_after {
        breaker.record_host_fault(FaultKey::Model("scripted"), now, now);
    }
    assert!(breaker.model_pause_left("scripted", now).is_some(), "the model pauses");
    assert_eq!(must(&handle.render(), "agent_host_worker_models_paused", &[]), 1.0, "one paused model renders 1");

    // 7. The certificate of the gRPC listener: a boot with `[grpc_tls]` sets the expiry gauge and
    // makes the reload counter at 0. Both TLS alerts read them.
    let certificate = tempfile::tempdir().expect("a directory for the certificate");
    support::tls_files::write(certificate.path(), &support::tls_files::Pair::new());
    let tls = GrpcTlsConfig {
        cert_path: certificate.path().join("tls.crt"),
        key_path: certificate.path().join("tls.key"),
    };
    let _tls = AgentGrpcTls::boot(tls).expect("a good certificate");
    assert_eq!(must(&handle.render(), "agent_host_grpc_tls_reload_failures_total", &[]), 0.0, "the boot renders a 0");
    assert!(must(&handle.render(), "agent_host_grpc_tls_certificate_expiry_timestamp_seconds", &[]) > now_unix_secs());

    // Last: the alert expressions read series that the render holds. Render, run the upkeep and
    // render again, so a series that the exporter drops between two scrapes cannot pass.
    let _ = handle.render();
    handle.run_upkeep();
    let text = handle.render();
    let rules_path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../ops/observability/prometheus/rules/agent-host.rules.yml");
    let rules_text = std::fs::read_to_string(rules_path).unwrap_or_else(|e| panic!("read {rules_path}: {e}"));
    let misses = rule_misses(&rules_text, &text);
    assert!(
        misses.is_empty(),
        "the alert expressions read series that the render does not hold:\n{}\n\nrender:\n{text}",
        misses.join("\n")
    );
}
