// SPDX-License-Identifier: Apache-2.0

//! SMA-1148: an outage of the usage database changes no answer and delays no request. Each record
//! is in the database or in the loss counts, and the database holds the losses.

mod support;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::http::StatusCode;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::adapters::usage_store::{PgUsageWriter, StoreHealth, StoreTaskTimes, UsageRetention, UsageStoreTask};
use paigasus_gateway::application::request_meter::UsageCapture;
use paigasus_gateway::application::usage_fanout::{UsageFanout, UsageQueueSettings, UsageTasks};
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::service_info::Capabilities;
use paigasus_observability::names;
use sea_orm::DatabaseConnection;
use sea_orm::sqlx::postgres::PgConnectOptions;
use support::MockOpenAi;
use support::limits::{FixedClock, NON_STREAM_BODY, NOON, ORG_A_PRN, PRINCIPAL_1, ScopedIam, Sent, USAGE_BODY, at, send};
use support::tcp_gate::{GateMode, TcpGate};
use support::usage_pg::{self, connect, scalar_i64};
use tokio::sync::watch;

const REQUESTS: usize = 50;

fn app(base_url: &str, usage: Option<Arc<UsageCapture>>) -> Router {
    router(AppState {
        decision_trace: None,
        agent_export: None,
        mcp: None,
        agents: None,
        model_routes: support::model_iam::test_routes(),
        secrets: support::model_iam::test_key("sk-real-openai-key"),
        credential_test: None,
        agent_screen: None,
        iam: ScopedIam::arc(PRINCIPAL_1, ORG_A_PRN),
        clients: support::limits::clients(base_url, Duration::from_secs(30)),
        max_request_bytes: 1_048_576,
        max_response_bytes: 33_554_432,
        capabilities: Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        },
        limits: None,
        dpop_enabled: false,
        tool_interception: None,
        tool_policy: None,
        responses: None,
        messages: None,
        usage,
    })
}

/// A gateway with the usage store behind a gate.
struct Setup {
    gate: TcpGate,
    health: Arc<StoreHealth>,
    off: Router,
    on: Router,
    db: DatabaseConnection,
    records: Records,
    _tasks: UsageTasks,
    _stop: watch::Sender<()>,
    _mock: MockOpenAi,
}

/// The sums of the usage counters. A snapshot drains them, so this keeps them.
struct Records {
    snapshotter: Snapshotter,
    dropped: BTreeMap<String, u64>,
}

impl Records {
    fn dropped(&mut self) -> u64 {
        for (key, _, _, value) in self.snapshotter.snapshot().into_vec() {
            let key = key.key();
            if key.name() != names::GATEWAY_USAGE_DROPPED_TOTAL {
                continue;
            }
            let reason = key.labels().find(|l| l.key() == "reason").map(|l| l.value().to_owned()).unwrap_or_default();
            if let DebugValue::Counter(n) = value {
                *self.dropped.entry(reason).or_default() += n;
            }
        }
        self.dropped.values().sum()
    }
}

fn address(url: &str) -> SocketAddr {
    let (_, tail) = url.rsplit_once('@').expect("a user");
    tail.split('/').next().expect("an address").parse().expect("an address")
}

async fn setup(url: &str, mode: GateMode, snapshotter: Snapshotter) -> Setup {
    let gate = TcpGate::new(address(url), mode).await;
    let options: PgConnectOptions = gate.url_of(url).parse().expect("a URL");
    let health = StoreHealth::new();
    let retention = UsageRetention { record_months: 0, rollup_months: 0 };
    let times = StoreTaskTimes {
        ping: Duration::from_millis(100),
        ping_limit: Duration::from_millis(500),
        tick: Duration::from_secs(3600),
        retry: Duration::from_millis(50),
    };
    let task = UsageStoreTask::new(options.clone(), retention, Duration::from_secs(60), Arc::clone(&health), times);
    let (stop, rx) = watch::channel(());
    tokio::spawn(task.run(rx));
    let writer = PgUsageWriter::with_limit(options, Arc::clone(&health), Duration::from_secs(1));
    let settings = UsageQueueSettings {
        capacity: 4,
        batch: 1,
        flush: Duration::from_millis(10),
        max_retry_delay: Duration::from_millis(50),
    };
    let (sink, tasks) = UsageFanout::start(Arc::new(writer), settings);
    let capture = Arc::new(UsageCapture {
        sink,
        clock: Arc::new(FixedClock(at(NOON))),
        entropy: Arc::new(OsEntropy),
    });
    let mock = MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await;
    Setup {
        gate,
        health,
        off: app(&mock.base_url, None),
        on: app(&mock.base_url, Some(capture)),
        db: connect(url).await,
        records: Records {
            snapshotter,
            dropped: BTreeMap::new(),
        },
        _tasks: tasks,
        _stop: stop,
        _mock: mock,
    }
}

/// Sends the requests with usage on. The answers are those with usage off, and no request waits.
async fn traffic(setup: &Setup) {
    let off: Sent = send(&setup.off, NON_STREAM_BODY).await;
    assert_eq!(off.status, StatusCode::OK);
    let mut slowest = Duration::ZERO;
    for _ in 0..REQUESTS {
        let started = Instant::now();
        let on = send(&setup.on, NON_STREAM_BODY).await;
        slowest = slowest.max(started.elapsed());
        assert_eq!((on.status, &on.body), (off.status, &off.body));
        // Lets the worker run between two requests.
        tokio::task::yield_now().await;
    }
    assert!(slowest < Duration::from_secs(2), "a request waited for the store: {slowest:?}");
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until each of the `sent` records is in the database or counted as lost, and the database
/// holds each loss.
async fn accounted(setup: &mut Setup, sent: usize) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let migrated = setup.health.migrated();
        let (written, kept) = if migrated {
            (
                scalar_i64(&setup.db, "SELECT count(*)::bigint AS n FROM usage_record").await,
                scalar_i64(&setup.db, "SELECT coalesce(sum(records), 0)::bigint AS n FROM usage_loss").await,
            )
        } else {
            (0, 0)
        };
        let dropped = i64::try_from(setup.records.dropped()).expect("a small number");
        if written + dropped == sent as i64 && kept == dropped {
            let rolled = scalar_i64(&setup.db, "SELECT coalesce(sum(requests), 0)::bigint AS n FROM usage_hourly").await;
            assert_eq!(rolled, written, "the hourly sums hold each record one time");
            return;
        }
        assert!(Instant::now() < deadline, "sent {sent}, written {written}, dropped {dropped}, losses in the database {kept}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn down_at_boot_then_up() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut setup = setup(&url, GateMode::Closed, snapshotter).await;
    traffic(&setup).await;
    assert!(!setup.health.up());
    assert!(setup.records.dropped() > 0, "a queue of 4 cannot hold {REQUESTS} records");
    setup.gate.set(GateMode::Forward);
    accounted(&mut setup, REQUESTS).await;
    let health = Arc::clone(&setup.health);
    until("up", || health.up()).await;
}

#[tokio::test]
async fn cut_during_traffic() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut setup = setup(&url, GateMode::Forward, snapshotter).await;
    let health = Arc::clone(&setup.health);
    until("up", || health.up()).await;
    traffic(&setup).await;
    setup.gate.set(GateMode::Closed);
    traffic(&setup).await;
    until("down", || !health.up()).await;
    setup.gate.set(GateMode::Forward);
    accounted(&mut setup, 2 * REQUESTS).await;
    until("up again", || health.up()).await;
}

#[tokio::test]
async fn a_silent_database_delays_no_request() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let mut setup = setup(&url, GateMode::Forward, snapshotter).await;
    let health = Arc::clone(&setup.health);
    until("up", || health.up()).await;
    setup.gate.set(GateMode::Silent);
    traffic(&setup).await;
    until("down", || !health.up()).await;
    setup.gate.set(GateMode::Forward);
    accounted(&mut setup, REQUESTS).await;
}
