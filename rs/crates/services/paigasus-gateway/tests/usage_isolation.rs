// SPDX-License-Identifier: Apache-2.0

//! SMA-1122: a usage backend that hangs or fails never makes a request wait or fail. The answers
//! are the same as with usage off, and the loss counter moves.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Router;
use axum::http::StatusCode;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use paigasus_gateway::adapters::http::{AppState, router};
use paigasus_gateway::application::request_meter::UsageCapture;
use paigasus_gateway::application::usage_fanout::{UsageFanout, UsageQueueSettings};
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::usage::{UsageBackend, UsageBackendError, UsageLoss, UsageRecord};
use paigasus_gateway::service_info::Capabilities;
use paigasus_observability::names;
use support::MockOpenAi;
use support::limits::{FixedClock, NON_STREAM_BODY, NOON, ORG_A_PRN, PRINCIPAL_1, STREAM_BODY, ScopedIam, Sent, USAGE_BODY, at, send, usage_chunk};

const REQUESTS: usize = 50;

/// A backend that never answers, or that always asks for a retry.
struct BadBackend {
    hang: bool,
    calls: AtomicUsize,
}

#[async_trait]
impl UsageBackend for BadBackend {
    async fn write(&self, _batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.hang {
            std::future::pending::<()>().await;
        }
        Err(UsageBackendError::Retry)
    }

    async fn write_losses(&self, _batch: uuid::Uuid, _losses: &[UsageLoss]) -> Result<(), UsageBackendError> {
        Err(UsageBackendError::Retry)
    }
}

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

/// The records that the queue dropped because it was full. A snapshot drains the counters.
fn dropped_queue_full(snapshotter: &Snapshotter) -> u64 {
    snapshotter
        .snapshot()
        .into_vec()
        .into_iter()
        .filter_map(|(key, _, _, value)| {
            let key = key.key();
            let full = key.name() == names::GATEWAY_USAGE_DROPPED_TOTAL && key.labels().any(|l| l.key() == "reason" && l.value() == "queue_full");
            match value {
                DebugValue::Counter(n) if full => Some(n),
                _ => None,
            }
        })
        .sum()
}

async fn answers(app: &Router, body: &str) -> (Vec<Sent>, Duration) {
    let mut all = Vec::new();
    let mut slowest = Duration::ZERO;
    for _ in 0..REQUESTS {
        let started = Instant::now();
        all.push(send(app, body).await);
        slowest = slowest.max(started.elapsed());
    }
    (all, slowest)
}

async fn isolation(hang: bool, stream: bool) {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _metrics = metrics::set_default_local_recorder(&recorder);
    let (mock, body) = if stream {
        (MockOpenAi::spawn_raw_sse(vec![usage_chunk(5), "data: [DONE]\n\n".to_owned()]).await, STREAM_BODY)
    } else {
        (MockOpenAi::spawn_json(StatusCode::OK, USAGE_BODY).await, NON_STREAM_BODY)
    };

    let (off, _) = answers(&app(&mock.base_url, None), body).await;

    let backend = Arc::new(BadBackend { hang, calls: AtomicUsize::new(0) });
    let settings = UsageQueueSettings {
        capacity: 1,
        batch: 1,
        flush: Duration::from_millis(10),
        max_retry_delay: Duration::from_secs(30),
    };
    let (fanout, _tasks) = UsageFanout::start(backend.clone(), settings);
    let capture = Arc::new(UsageCapture {
        sink: fanout,
        clock: Arc::new(FixedClock(at(NOON))),
        entropy: Arc::new(OsEntropy),
    });
    let (on, slowest) = answers(&app(&mock.base_url, Some(capture)), body).await;

    assert!(on.iter().all(|a| a.status == StatusCode::OK));
    for (a, b) in off.iter().zip(&on) {
        assert_eq!((a.status, &a.body), (b.status, &b.body));
    }
    assert!(slowest < Duration::from_secs(2), "a request waited for the backend: {slowest:?}");
    assert!(backend.calls.load(Ordering::SeqCst) >= 1, "the backend got a batch");
    // One record is in the batch of the worker, and one is in the queue.
    assert_eq!(dropped_queue_full(&snapshotter), (REQUESTS - 2) as u64);
}

#[tokio::test]
async fn a_backend_that_never_answers_changes_no_response() {
    isolation(true, false).await;
    isolation(true, true).await;
}

#[tokio::test]
async fn a_backend_that_fails_changes_no_response() {
    isolation(false, false).await;
    isolation(false, true).await;
}
