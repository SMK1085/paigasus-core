// SPDX-License-Identifier: Apache-2.0

//! The description of a log lane (SMA-1044 spec § 8.1). The writer, the relay, the connect loop and the supervisor
//! are the same code for each lane. A [`Lane`] gives them the names and the two modes that differ. Each lane has its
//! own queue, tasks, Redis handle and NATS connection.

use async_nats::jetstream;
use bytes::Bytes;
use metrics::counter;
use paigasus_observability::names;
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use secrecy::SecretString;

use super::DropReason;
use super::jetstream::{CLIENT_NAME, INBOX_PREFIX, STREAM, SUBJECT_PREFIX, subject_for};
use super::redis_conn::DECISION_LOG_BREAKER_ROLE;

/// The names and the modes of one lane.
#[derive(Debug)]
pub struct Lane {
    /// The word in front of `-log`, `stream` and `subject` in the log lines, for example `decision`.
    pub adjective: &'static str,
    /// `adjective` with its article, for a log line that starts with it, for example `a decision`.
    pub with_article: &'static str,
    /// The settings block, for example `decision_log`. Errors and log fields name it.
    pub setting: &'static str,
    /// The `role` label of the Redis breaker series.
    pub breaker_role: &'static str,
    pub metrics: LaneMetrics,
    /// The JetStream stream. It is also the `Nats-Expected-Stream` of each publish.
    pub stream: &'static str,
    /// The subject prefix, with no dot at the end.
    pub subject_prefix: &'static str,
    pub inbox_prefix: &'static str,
    pub client_name: &'static str,
    /// Read the subject and the message id from the bytes of an event. `None` rejects the event.
    pub route: fn(&Bytes) -> Option<LaneRoute>,
    pub stream_mode: StreamMode,
    pub loss: LossCheck,
}

/// Where an event goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRoute {
    pub subject: String,
    /// The `Nats-Msg-Id`. `None` sends no id.
    pub message_id: Option<String>,
}

/// The metric names of a lane.
#[derive(Debug)]
pub struct LaneMetrics {
    pub recorded: &'static str,
    pub written: &'static str,
    /// Label `reason`: [`DropReason::as_label`].
    pub dropped: &'static str,
    /// Label `task`: `writer` or `relay`.
    pub task_restarts: &'static str,
    pub published: &'static str,
    pub publish_seconds: &'static str,
    pub backlog: &'static str,
}

/// What the relay does when the stream is absent.
#[derive(Debug, Clone, Copy)]
pub enum StreamMode {
    /// Make the decision stream (`jetstream::stream_config`), with a `max_bytes` from the account limits.
    Create,
    /// Never make the stream: wait until another tool makes it. The function gives the config that the relay compares
    /// with the live stream. The relay does not read the account limits, so it does not compare `max_bytes`.
    WaitFor(fn() -> jetstream::stream::Config),
}

/// How the lane finds the loss of its Redis data.
#[derive(Debug, Clone, Copy)]
pub enum LossCheck {
    /// The generation record in the NATS KV bucket (SMA-821).
    GenerationRecord,
    /// Add 1 to this counter when the relay makes the consumer group again after a `NOGROUP`.
    CountNoGroup(&'static str),
}

impl Lane {
    /// Count `n` dropped events for `reason`.
    pub fn count_dropped(&self, reason: DropReason, n: u64) {
        if n > 0 {
            counter!(self.metrics.dropped, "reason" => reason.as_label()).increment(n);
        }
    }
}

/// The NATS settings of a lane.
#[derive(Debug, Clone, Copy)]
pub struct LaneNats<'a> {
    pub url: &'a SecretString,
    pub creds_file: Option<&'a str>,
    pub ca_file: Option<&'a str>,
}

/// The lane of the tool decisions (SMA-755).
pub static DECISIONS: Lane = Lane {
    adjective: "decision",
    with_article: "a decision",
    setting: "decision_log",
    breaker_role: DECISION_LOG_BREAKER_ROLE,
    metrics: LaneMetrics {
        recorded: names::GATEWAY_DECISION_LOG_RECORDED_TOTAL,
        written: names::GATEWAY_DECISION_LOG_WRITTEN_TOTAL,
        dropped: names::GATEWAY_DECISION_LOG_DROPPED_TOTAL,
        task_restarts: names::GATEWAY_DECISION_LOG_TASK_RESTARTS_TOTAL,
        published: names::GATEWAY_DECISION_LOG_PUBLISHED_TOTAL,
        publish_seconds: names::GATEWAY_DECISION_LOG_PUBLISH_SECONDS,
        backlog: names::GATEWAY_DECISION_LOG_BACKLOG,
    },
    stream: STREAM,
    subject_prefix: SUBJECT_PREFIX,
    inbox_prefix: INBOX_PREFIX,
    client_name: CLIENT_NAME,
    route: route_decision,
    stream_mode: StreamMode::Create,
    loss: LossCheck::GenerationRecord,
};

/// The event is decoded only to read `org_id` and `decision_id`.
fn route_decision(bytes: &Bytes) -> Option<LaneRoute> {
    let event = pb::ToolDecisionEvent::decode(bytes.clone()).ok()?;
    Some(LaneRoute {
        subject: subject_for(&event.org_id)?,
        message_id: (!event.decision_id.is_empty()).then_some(event.decision_id),
    })
}

#[cfg(test)]
mod tests {
    use super::super::LaneQueue;
    use super::super::jetstream::{ViolationRoute, Violations, connect_lane, route_lane_violation};
    use super::super::supervised::run_lane_supervised;
    use super::*;
    use crate::test_support::counter as read_counter;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use std::sync::atomic::Ordering;
    use tokio::sync::watch;

    static TEST_LANE: Lane = Lane {
        adjective: "test",
        with_article: "a test",
        setting: "test.lane_log",
        breaker_role: "test_lane_log",
        metrics: LaneMetrics {
            recorded: "test_lane_recorded_total",
            written: "test_lane_written_total",
            dropped: "test_lane_dropped_total",
            task_restarts: "test_lane_task_restarts_total",
            published: "test_lane_published_total",
            publish_seconds: "test_lane_publish_seconds",
            backlog: "test_lane_backlog",
        },
        stream: "TEST_LANE",
        subject_prefix: "gateway.test_lane",
        inbox_prefix: "_INBOX_TEST_LANE",
        client_name: "paigasus-gateway-test-lane-relay",
        route: |_| None,
        stream_mode: StreamMode::WaitFor(jetstream::stream::Config::default),
        loss: LossCheck::CountNoGroup("test_lane_redis_resets_total"),
    };

    #[test]
    fn a_lane_counts_on_its_own_metrics_only() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let (queue, _rx) = LaneQueue::new(&TEST_LANE, 1);
            queue.push(Bytes::from_static(b"a"));
            queue.push(Bytes::from_static(b"b"));
        });
        let mut counters: Vec<(String, u64)> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                DebugValue::Counter(n) => Some((key.key().to_string(), n)),
                _ => None,
            })
            .collect();
        counters.sort();
        assert_eq!(counters.len(), 2, "no other series, so no `gateway_decision_log_dropped_total`: {counters:?}");
        assert!(counters[0].0.contains("test_lane_dropped_total") && counters[0].0.contains("queue_full"), "{counters:?}");
        assert_eq!(counters[0].1, 1);
        assert!(counters[1].0.contains("test_lane_recorded_total"), "{counters:?}");
        assert_eq!(counters[1].1, 2);
    }

    #[test]
    fn a_refusal_on_the_prefix_of_a_lane_is_a_publish_violation_of_that_lane_only() {
        for (lane, other) in [(&DECISIONS, &TEST_LANE), (&TEST_LANE, &DECISIONS)] {
            let v = Violations::default();
            let refused = |prefix: &str| format!(r#"nats: Permissions Violation for Publish to "{prefix}.x""#);
            assert_eq!(route_lane_violation(lane, &refused(other.subject_prefix), &v), ViolationRoute::Kv);
            assert_eq!(v.publish.load(Ordering::SeqCst), 0, "{}: the prefix of the other lane", lane.setting);
            assert_eq!(route_lane_violation(lane, &refused(lane.subject_prefix), &v), ViolationRoute::Publish);
            assert_eq!(v.publish.load(Ordering::SeqCst), 1, "{}: its own prefix", lane.setting);
            assert_eq!(v.kv.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn a_nats_error_names_the_setting_of_the_lane() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let missing = dir.path().join("missing.creds");
        let url = SecretString::from("nats://user:canary@127.0.0.1:1".to_owned());
        for lane in [&DECISIONS, &TEST_LANE] {
            let nats = LaneNats {
                url: &url,
                creds_file: missing.to_str(),
                ca_file: None,
            };
            let err = connect_lane(lane, nats, Violations::default()).await.expect_err("the file does not exist");
            let text = format!("{err} {err:?}");
            assert!(err.to_string().starts_with(&format!("{}.nats.creds_file ", lane.setting)), "{text}");
            assert!(!text.contains("canary") && !text.contains("127.0.0.1"), "the error holds the URL: {text}");
        }
    }

    #[tokio::test]
    async fn a_restart_of_a_lane_task_counts_on_the_lane() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let (tx, rx) = watch::channel(());
        let mut tx = Some(tx);
        run_lane_supervised(&TEST_LANE, "writer", rx, move || {
            // The sender goes away, so the loop ends after this one panic.
            drop(tx.take());
            async { panic!("the iteration panics") }
        })
        .await;
        assert_eq!(read_counter(&snapshotter, "test_lane_task_restarts_total", &[("task", "writer")]), Some(1));
    }
}
