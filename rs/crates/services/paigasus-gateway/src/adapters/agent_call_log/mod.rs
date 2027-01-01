// SPDX-License-Identifier: Apache-2.0

//! The log adapters of the call record (SMA-1044 spec § 7.3, § 8). `RedisAgentCallLog` puts the encoded
//! `AgentCallEvent` into the queue of the call lane. `TracingAgentCallLog` writes the record as one log line, when
//! the record path is off.

pub mod proto;

use std::time::{Duration, SystemTime};

use async_nats::jetstream;
use bytes::Bytes;
use chrono::{DateTime, SecondsFormat, Utc};
use metrics::counter;
use paigasus_observability::names;
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::adapters::decision_log::jetstream::NO_ORG_TOKEN;
use crate::adapters::decision_log::lane::{Lane, LaneMetrics, LaneRoute, LossCheck, StreamMode};
use crate::adapters::decision_log::{DropReason, LaneQueue};
use crate::domain::agent_call::{AgentCallLog, AgentCallRecord};

/// The name of the stream. An operator tool makes it; the gateway never does.
pub const STREAM: &str = "GATEWAY_AGENT_CALLS";
/// The subject prefix. The stream takes `gateway.agent_call.>`.
pub const SUBJECT_PREFIX: &str = "gateway.agent_call";
/// The inbox prefix of `gateway-agent-call-publisher`.
pub const INBOX_PREFIX: &str = "_INBOX_GW_CALL";
/// 30 days.
pub const MAX_AGE_SECS: u64 = 2_592_000;
/// The limit of each subject. It decreases the harm that one org can do to the others. It is not an isolation.
pub const MAX_MSGS_PER_SUBJECT: i64 = 500_000;
/// The duplicate window, 2 minutes.
pub const DUPLICATE_WINDOW_SECS: u64 = 120;
/// The largest message, 16 KiB.
pub const MAX_MESSAGE_SIZE: i32 = 16_384;
/// The `role` label of the Redis breaker series of the lane.
pub const AGENT_CALL_LOG_BREAKER_ROLE: &str = "agent_call_log";
const CLIENT_NAME: &str = "paigasus-gateway-agent-call-relay";

/// The lane of the call records.
pub static AGENT_CALLS: Lane = Lane {
    adjective: "agent-call",
    setting: "agents.call_log",
    breaker_role: AGENT_CALL_LOG_BREAKER_ROLE,
    metrics: LaneMetrics {
        recorded: names::GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL,
        written: names::GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL,
        dropped: names::GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL,
        task_restarts: names::GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL,
        published: names::GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL,
        publish_seconds: names::GATEWAY_AGENT_CALL_LOG_PUBLISH_SECONDS,
        backlog: names::GATEWAY_AGENT_CALL_LOG_BACKLOG,
    },
    stream: STREAM,
    subject_prefix: SUBJECT_PREFIX,
    inbox_prefix: INBOX_PREFIX,
    client_name: CLIENT_NAME,
    route: route_agent_call,
    stream_mode: StreamMode::WaitFor(stream_config),
    loss: LossCheck::CountNoGroup(names::GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL),
};

/// The config that the relay compares with the live stream. It has no `max_bytes`: that value comes from the account
/// disk, and the user of the lane cannot read the account.
#[must_use]
pub fn stream_config() -> jetstream::stream::Config {
    jetstream::stream::Config {
        name: STREAM.to_owned(),
        subjects: vec![format!("{SUBJECT_PREFIX}.>")],
        retention: jetstream::stream::RetentionPolicy::Limits,
        storage: jetstream::stream::StorageType::File,
        max_age: Duration::from_secs(MAX_AGE_SECS),
        max_messages_per_subject: MAX_MSGS_PER_SUBJECT,
        discard: jetstream::stream::DiscardPolicy::Old,
        duplicate_window: Duration::from_secs(DUPLICATE_WINDOW_SECS),
        max_message_size: MAX_MESSAGE_SIZE,
        num_replicas: 1,
        ..Default::default()
    }
}

/// The event is decoded only to read `org_id` and `call_id`. `claimed_org_id` never selects a subject. An `org_id`
/// that is not a canonical lower-case UUID gives no route: it could carry a wildcard or a dot.
fn route_agent_call(bytes: &Bytes) -> Option<LaneRoute> {
    let event = pb::AgentCallEvent::decode(bytes.clone()).ok()?;
    let token = if event.org_id.is_empty() {
        NO_ORG_TOKEN
    } else {
        let canonical = Uuid::parse_str(&event.org_id).is_ok_and(|id| id.hyphenated().to_string() == event.org_id);
        canonical.then_some(event.org_id.as_str())?
    };
    Some(LaneRoute {
        subject: format!("{SUBJECT_PREFIX}.{token}"),
        message_id: (!event.call_id.is_empty()).then_some(event.call_id),
    })
}

/// Register each counter of the lane at zero, so that `increase()` sees the first event.
pub fn prime_agent_call_log_metrics() {
    counter!(names::GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL).increment(0);
    counter!(names::GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL).increment(0);
    counter!(names::GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL).increment(0);
    counter!(names::GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL).increment(0);
    for reason in DropReason::ALL {
        counter!(names::GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL, "reason" => reason.as_label()).increment(0);
    }
    for task in ["writer", "relay"] {
        counter!(names::GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL, "task" => task).increment(0);
    }
}

/// The log of `[agents.call_log] enabled = true`: an encoded event in a bounded queue.
#[derive(Debug, Clone)]
pub struct RedisAgentCallLog {
    queue: LaneQueue,
}

impl RedisAgentCallLog {
    /// Make the log and the receiver of its queue. The receiver goes to `run_lane_writer`.
    #[must_use]
    pub fn new(queue_capacity: usize) -> (Self, mpsc::Receiver<Bytes>) {
        let (queue, rx) = LaneQueue::new(&AGENT_CALLS, queue_capacity);
        (Self { queue }, rx)
    }
}

impl AgentCallLog for RedisAgentCallLog {
    fn record(&self, record: AgentCallRecord) {
        self.queue.push(Bytes::from(proto::to_event(&record).encode_to_vec()));
    }
}

fn rfc3339(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The log of `[agents.call_log] enabled = false`: one line `agent call record` with each field of the record.
/// The line holds `client_run_id` and an unconfirmed `label`, which the caller selects.
#[derive(Debug, Clone, Copy, Default)]
pub struct TracingAgentCallLog;

impl AgentCallLog for TracingAgentCallLog {
    fn record(&self, r: AgentCallRecord) {
        let id = |id: Option<Uuid>| id.map(|id| id.to_string());
        // `tracing` leaves a field with `None` out of the line.
        tracing::info!(
            call_id = %r.call_id,
            created_at = %rfc3339(r.ended_at),
            started_at = %rfc3339(r.started_at),
            org_id = id(r.org_id).as_deref(),
            claimed_org_id = id(r.claimed_org_id).as_deref(),
            principal = r.principal_prn.as_str(),
            credential_type = r.credential_type.as_str(),
            api_key_id = r.api_key_id.as_deref(),
            scope_prn = r.scope_prn.as_str(),
            agent_id = id(r.agent_id).as_deref(),
            label = r.label.as_str(),
            protocol = r.protocol.as_str(),
            route_generation = r.route_generation,
            entry_path = r.entry_path.as_str(),
            agent_run_id = id(r.agent_run_id).as_deref(),
            operation = r.operation,
            resume = r.resume,
            approval_id = r.approval_id.as_deref(),
            dropped_fields = serde_json::Value::from(r.dropped_fields).to_string().as_str(),
            dropped_fields_omitted = r.dropped_fields_omitted,
            status = r.status,
            reason = r.reason.map(|reason| reason.as_str()),
            stream = r.stream,
            stream_end = r.stream_end.map(|end| end.as_str()),
            first_byte_ms = r.first_byte_ms,
            duration_ms = r.duration_ms,
            request_bytes = r.request_bytes,
            response_bytes = r.response_bytes,
            events = r.events,
            dropped_events = r.dropped_events,
            client_run_id = r.client_run_id.as_str(),
            bound_thread_id = r.bound_thread_id.as_str(),
            request_id = id(r.request_id).as_deref(),
            correlation_id = id(r.correlation_id).as_deref(),
            instance_id = %r.instance_id,
            sequence = r.sequence,
            "agent call record"
        );
    }
}

/// The records that the tests of this adapter use.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::time::{Duration, SystemTime};

    use uuid::Uuid;

    use crate::domain::agent_call::{AgentCallRecord, CallProtocol, CallReason, CredentialType, StreamEnd};
    use crate::domain::agent_routes::EntryPath;

    pub(crate) const ORG: Uuid = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00a1);

    fn id(last: u128) -> Uuid {
        Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_0000 + last)
    }

    /// Each optional field is present. A real record does not hold both org fields, a reason and a stream end.
    pub(crate) fn full_record() -> AgentCallRecord {
        AgentCallRecord {
            call_id: id(1),
            ended_at: SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_001_500),
            started_at: SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000),
            org_id: Some(ORG),
            claimed_org_id: Some(id(2)),
            principal_prn: "prn:pgs:iam:::principal/p".to_owned(),
            credential_type: CredentialType::ApiKey,
            api_key_id: Some("key-1".to_owned()),
            scope_prn: "prn:pgs:iam:::organization/o".to_owned(),
            agent_id: Some(id(3)),
            label: "weather".to_owned(),
            protocol: CallProtocol::AgUi,
            route_generation: Some(7),
            entry_path: EntryPath::Interactive,
            agent_run_id: Some(id(4)),
            operation: "run",
            resume: true,
            approval_id: Some("approval-1".to_owned()),
            dropped_fields: vec!["a".to_owned(), "b.c".to_owned()],
            dropped_fields_omitted: 1,
            status: 200,
            reason: Some(CallReason::NoRight),
            stream: true,
            stream_end: Some(StreamEnd::Completed),
            first_byte_ms: Some(12),
            duration_ms: 1500,
            request_bytes: Some(100),
            response_bytes: 200,
            events: 5,
            dropped_events: 1,
            client_run_id: "r1".to_owned(),
            bound_thread_id: "thread-1".to_owned(),
            request_id: Some(id(5)),
            correlation_id: Some(id(6)),
            instance_id: id(7),
            sequence: 3,
        }
    }

    /// Each text field at its limit and each integer at its maximum.
    pub(crate) fn limit_record() -> AgentCallRecord {
        AgentCallRecord {
            principal_prn: "p".repeat(512),
            scope_prn: "s".repeat(512),
            api_key_id: Some("k".repeat(128)),
            label: "l".repeat(64),
            approval_id: Some(id(8).to_string()),
            dropped_fields: vec!["d".repeat(64); 16],
            dropped_fields_omitted: u32::MAX,
            status: u16::MAX,
            reason: Some(CallReason::Unclassified),
            stream_end: Some(StreamEnd::RegistryUnavailable),
            route_generation: Some(i64::MAX),
            first_byte_ms: Some(u64::MAX),
            duration_ms: u64::MAX,
            request_bytes: Some(u64::MAX),
            response_bytes: u64::MAX,
            events: u64::MAX,
            dropped_events: u64::MAX,
            client_run_id: "r".repeat(256),
            bound_thread_id: id(9).to_string(),
            sequence: u64::MAX,
            ..full_record()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{ORG, full_record};
    use super::*;
    use std::collections::BTreeSet;
    use std::time::{Duration, SystemTime};

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_logging::test_support::capture_json;
    use paigasus_proto::paigasus::gateway::v1 as pb;
    use prost::Message;
    use uuid::Uuid;

    fn encoded(record: AgentCallRecord) -> Bytes {
        let (log, mut rx) = RedisAgentCallLog::new(4);
        log.record(record);
        rx.try_recv().expect("one event in the queue")
    }

    fn subject_of(bytes: &Bytes) -> Option<String> {
        (AGENT_CALLS.route)(bytes).map(|route| route.subject)
    }

    #[test]
    fn a_record_goes_to_the_subject_of_its_confirmed_org() {
        let mut record = full_record();
        record.claimed_org_id = None;
        let route = (AGENT_CALLS.route)(&encoded(record.clone())).expect("a route");
        assert_eq!(route.subject, format!("gateway.agent_call.{ORG}"));
        assert_eq!(route.message_id, Some(record.call_id.to_string()));
    }

    #[test]
    fn a_claim_goes_to_none() {
        let mut record = full_record();
        record.org_id = None;
        assert_eq!(subject_of(&encoded(record)).as_deref(), Some("gateway.agent_call._none"));
    }

    #[test]
    fn a_claimed_org_never_selects_the_subject() {
        let mut record = full_record();
        record.org_id = None;
        record.claimed_org_id = Some(ORG);
        let bytes = encoded(record);
        let event = pb::AgentCallEvent::decode(bytes.clone()).expect("the event decodes");
        assert_eq!((event.org_id.as_str(), event.claimed_org_id), ("", ORG.to_string()));
        assert_eq!(subject_of(&bytes).as_deref(), Some("gateway.agent_call._none"));
    }

    #[test]
    fn a_bad_event_has_no_route() {
        assert_eq!(subject_of(&Bytes::from_static(&[0xff, 0xff, 0xff])), None);
        for org_id in [ORG.to_string().to_uppercase(), ORG.simple().to_string(), "a.>".to_owned()] {
            let event = pb::AgentCallEvent {
                org_id: org_id.clone(),
                ..Default::default()
            };
            assert_eq!(subject_of(&Bytes::from(event.encode_to_vec())), None, "{org_id}");
        }
    }

    /// The name, the labels and the value of one counter.
    type Series = (String, Vec<(String, String)>, u64);

    fn counters(snapshotter: &Snapshotter) -> Vec<Series> {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                let DebugValue::Counter(n) = value else { return None };
                let labels = key.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
                Some((key.key().name().to_owned(), labels, n))
            })
            .collect()
    }

    /// The counters after `run`, sorted by name.
    fn counted(run: impl FnOnce()) -> Vec<Series> {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, run);
        let mut all = counters(&snapshotter);
        all.sort();
        all
    }

    fn dropped(reason: &str) -> Vec<Series> {
        vec![
            ("gateway_agent_call_log_dropped_total".to_owned(), vec![("reason".to_owned(), reason.to_owned())], 1),
            ("gateway_agent_call_log_recorded_total".to_owned(), vec![], if reason == "queue_full" { 2 } else { 1 }),
        ]
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let got = counted(|| {
            let (log, _rx) = RedisAgentCallLog::new(1);
            log.record(full_record());
            log.record(full_record());
        });
        assert_eq!(got, dropped("queue_full"));
    }

    #[test]
    fn a_closed_queue_drops_and_counts() {
        let got = counted(|| {
            let (log, rx) = RedisAgentCallLog::new(4);
            drop(rx);
            log.record(full_record());
        });
        assert_eq!(got, dropped("closed"));
    }

    #[test]
    fn each_series_starts_at_zero() {
        let got = counted(prime_agent_call_log_metrics);
        assert!(got.iter().all(|(_, _, n)| *n == 0), "{got:?}");
        let series: BTreeSet<(&str, Vec<&str>)> = got.iter().map(|(name, labels, _)| (name.as_str(), labels.iter().map(|(_, v)| v.as_str()).collect())).collect();
        let mut want: BTreeSet<(&str, Vec<&str>)> = DropReason::ALL.iter().map(|r| ("gateway_agent_call_log_dropped_total", vec![r.as_label()])).collect();
        want.extend(["writer", "relay"].map(|t| ("gateway_agent_call_log_task_restarts_total", vec![t])));
        want.extend(
            [
                "gateway_agent_call_log_recorded_total",
                "gateway_agent_call_log_written_total",
                "gateway_agent_call_log_published_total",
                "gateway_agent_call_log_redis_resets_total",
            ]
            .map(|name| (name, vec![])),
        );
        assert_eq!(series, want);
        assert_eq!(got.len(), 15);
    }

    /// The `fields` object of the one line `agent call record` that `record` gives.
    fn line_of(record: AgentCallRecord) -> serde_json::Map<String, serde_json::Value> {
        let (logs, _guard) = capture_json("info", None);
        TracingAgentCallLog.record(record);
        let lines: Vec<serde_json::Value> = logs
            .text()
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .filter(|line: &serde_json::Value| line["fields"]["message"] == "agent call record")
            .collect();
        assert_eq!(lines.len(), 1, "exactly one line: {}", logs.text());
        assert_eq!(lines[0]["level"], "INFO");
        lines[0]["fields"].as_object().expect("the fields").clone()
    }

    #[test]
    fn the_line_has_each_field() {
        let fields = line_of(full_record());
        let keys: BTreeSet<&str> = fields.keys().map(String::as_str).collect();
        let want: BTreeSet<&str> = [
            "message",
            "call_id",
            "created_at",
            "started_at",
            "org_id",
            "claimed_org_id",
            "principal",
            "credential_type",
            "api_key_id",
            "scope_prn",
            "agent_id",
            "label",
            "protocol",
            "route_generation",
            "entry_path",
            "agent_run_id",
            "operation",
            "resume",
            "approval_id",
            "dropped_fields",
            "dropped_fields_omitted",
            "status",
            "reason",
            "stream",
            "stream_end",
            "first_byte_ms",
            "duration_ms",
            "request_bytes",
            "response_bytes",
            "events",
            "dropped_events",
            "client_run_id",
            "bound_thread_id",
            "request_id",
            "correlation_id",
            "instance_id",
            "sequence",
        ]
        .into();
        assert_eq!(keys, want);
        let record = full_record();
        let text = |key: &str| fields[key].as_str().unwrap_or_else(|| panic!("{key} is a string")).to_owned();
        assert_eq!(text("call_id"), record.call_id.to_string());
        assert_eq!(text("org_id"), ORG.to_string());
        assert_eq!(text("principal"), record.principal_prn);
        assert_eq!(text("credential_type"), "api_key");
        assert_eq!(text("protocol"), "ag_ui");
        assert_eq!(text("entry_path"), "interactive");
        assert_eq!(text("reason"), "no_right");
        assert_eq!(text("stream_end"), "completed");
        assert_eq!(
            (fields["status"].as_u64(), fields["sequence"].as_u64(), fields["route_generation"].as_i64()),
            (Some(200), Some(3), Some(7))
        );
        assert_eq!((fields["resume"].as_bool(), fields["stream"].as_bool()), (Some(true), Some(true)));
    }

    #[test]
    fn a_run_id_with_special_characters_stays_the_same() {
        let mut record = full_record();
        record.client_run_id = r#"a "b" \ c=d"#.to_owned();
        assert_eq!(line_of(record)["client_run_id"], r#"a "b" \ c=d"#);
    }

    #[test]
    fn an_absent_value_is_not_in_the_line() {
        let mut record = full_record();
        record.org_id = None;
        record.claimed_org_id = None;
        record.api_key_id = None;
        record.agent_id = None;
        record.route_generation = None;
        record.agent_run_id = None;
        record.approval_id = None;
        record.reason = None;
        record.stream_end = None;
        record.first_byte_ms = None;
        record.request_bytes = None;
        record.request_id = None;
        record.correlation_id = None;
        let fields = line_of(record);
        for key in [
            "org_id",
            "claimed_org_id",
            "api_key_id",
            "agent_id",
            "route_generation",
            "agent_run_id",
            "approval_id",
            "reason",
            "stream_end",
            "first_byte_ms",
            "request_bytes",
            "request_id",
            "correlation_id",
        ] {
            assert!(!fields.contains_key(key), "{key} is in the line: {fields:?}");
        }
        assert_eq!(fields.len(), 37 - 13);
    }

    #[test]
    fn the_dropped_names_are_one_json_array() {
        assert_eq!(line_of(full_record())["dropped_fields"], r#"["a","b.c"]"#);
        let mut record = full_record();
        record.dropped_fields = Vec::new();
        record.call_id = Uuid::from_u128(2);
        assert_eq!(line_of(record)["dropped_fields"], "[]");
    }

    #[test]
    fn the_times_are_rfc_3339() {
        let mut record = full_record();
        record.started_at = SystemTime::UNIX_EPOCH;
        record.ended_at = SystemTime::UNIX_EPOCH + Duration::from_millis(86_400_042);
        let fields = line_of(record);
        assert_eq!(fields["started_at"], "1970-01-01T00:00:00.000Z");
        assert_eq!(fields["created_at"], "1970-01-02T00:00:00.042Z");
    }

    #[test]
    fn the_stream_config_has_the_values_of_the_spec() {
        use async_nats::jetstream::stream::{DiscardPolicy, RetentionPolicy, StorageType};
        let config = stream_config();
        assert_eq!(config.name, "GATEWAY_AGENT_CALLS");
        assert_eq!(config.subjects, ["gateway.agent_call.>"]);
        assert_eq!((config.retention, config.storage, config.discard), (RetentionPolicy::Limits, StorageType::File, DiscardPolicy::Old));
        assert_eq!((config.max_age, config.duplicate_window), (Duration::from_secs(2_592_000), Duration::from_secs(120)));
        assert_eq!((config.max_message_size, config.max_messages_per_subject, config.num_replicas), (16_384, 500_000, 1));
        assert_eq!(AGENT_CALLS.inbox_prefix, "_INBOX_GW_CALL");
    }
}
