// SPDX-License-Identifier: Apache-2.0

//! The decision recorder against a real JetStream (SMA-793 spec §5.8). The test makes the stream
//! `GATEWAY_DECISIONS` with the values of `ops/nats/subjects.env`, as `provision-decisions.sh`
//! does. The host never makes it.
//!
//! A2: a failed publish, a missing PubAck and a publish that does not complete in time are each an
//! error. Each test asserts the exact `RecordError` variant.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_nats::jetstream;
use futures::StreamExt;
use paigasus_agent_host::adapters::permissions::recorder::{DECISION_STREAM, NatsDecisionRecorder, RECORD_TIMEOUT, argument_digest};
use paigasus_agent_host::config::DecisionsNatsConfig;
use paigasus_agent_host_core::ids::{AgentId, PrincipalId, RunId, ThreadId};
use paigasus_agent_host_core::permission::{Basis, DecisionRecorder, FinalDecision, RecordError, RiskTier, ScreenMessages, ScreenRecord, ToolCall, ToolCallRecord, code};
use paigasus_gateway_core::decision_log::{AGENT_PROBE_SUBJECT, DigestKey, agent_subject, from_agent_event};
use paigasus_proto::paigasus::gateway::v1 as pb;
use prost::Message;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::nats::{Nats, NatsServerCmd};
use uuid::Uuid;

const ORG: u128 = 0x0190_a100_0000_7000_8000_0000_0000_00a1;
/// A unique marker in the arguments and the messages. The stored bytes must not hold it.
const MARKER: &str = "zq-stored-arg-marker-91d2";

fn key() -> DigestKey {
    DigestKey::new("k1".into(), "k".repeat(32).into()).unwrap()
}

fn org() -> Uuid {
    Uuid::from_u128(ORG)
}

fn call() -> ToolCall {
    ToolCall {
        agent: AgentId::new(org(), Uuid::from_u128(0xa6)),
        principal: PrincipalId::from_uuid(Uuid::from_u128(0xaa)),
        run: RunId::new(org(), Uuid::from_u128(0x77)),
        thread: ThreadId::from_uuid(Uuid::from_u128(0xf1)),
        turn: 1,
        call_index: 0,
        tool: "send_mail".to_owned(),
        tier: Some(RiskTier::ExternalWrite),
        args: serde_json::json!({"to": "a@example.com", "body": MARKER}),
        schema: None,
        messages: Arc::new(ScreenMessages {
            instructions: MARKER.to_owned(),
            first_user: MARKER.to_owned(),
            latest_user: MARKER.to_owned(),
        }),
    }
}

fn denied() -> ToolCallRecord {
    ToolCallRecord {
        decision: FinalDecision::Deny,
        basis: Basis::Failure,
        verdict: None,
        screen: ScreenRecord::NotNeeded,
        reason_code: code::CHECK_FAILED,
        approver_prn: None,
    }
}

/// The stream values of `ops/nats/subjects.env` (and the gateway's `stream_config`).
fn stream_config(name: &str) -> jetstream::stream::Config {
    jetstream::stream::Config {
        name: name.to_owned(),
        subjects: vec!["gateway.decision.>".to_owned()],
        retention: jetstream::stream::RetentionPolicy::Limits,
        storage: jetstream::stream::StorageType::File,
        max_age: Duration::from_secs(2_592_000),
        discard: jetstream::stream::DiscardPolicy::Old,
        duplicate_window: Duration::from_secs(120),
        max_message_size: 65_536,
        num_replicas: 1,
        ..Default::default()
    }
}

struct Broker {
    _nats: ContainerAsync<Nats>,
    url: String,
    js: jetstream::Context,
}

/// A NATS with JetStream. `stream` names the stream to make on `gateway.decision.>`, or `None`.
async fn broker(what: &str, stream: Option<&str>) -> Option<Broker> {
    let cmd = NatsServerCmd::default().with_jetstream();
    let nats = paigasus_test_docker::start_or_skip(Nats::default().with_cmd(&cmd), what).await?;
    let port = paigasus_test_docker::mapped_port(&nats, 4222, what).await;
    let url = format!("nats://127.0.0.1:{port}");
    let js = jetstream::new(async_nats::connect(&url).await.expect("the test client connects"));
    if let Some(name) = stream {
        js.create_stream(stream_config(name)).await.expect("the stream is made");
    }
    Some(Broker { _nats: nats, url, js })
}

async fn recorder(url: &str) -> NatsDecisionRecorder {
    let cfg: DecisionsNatsConfig = serde_json::from_value(serde_json::json!({ "url": url })).expect("config");
    NatsDecisionRecorder::connect(&cfg, key()).await.expect("connects")
}

/// Every message of the stream, in order: the subject, the `Nats-Msg-Id` and the payload.
async fn stored(js: &jetstream::Context) -> Vec<(String, Option<String>, Vec<u8>)> {
    let mut stream = js.get_stream(DECISION_STREAM).await.expect("the stream");
    let info = stream.info().await.expect("info").clone();
    let mut out = Vec::new();
    for seq in info.state.first_sequence..=info.state.last_sequence {
        if info.state.messages == 0 {
            break;
        }
        let m = stream.get_raw_message(seq).await.expect("a message");
        let id = m.headers.get("Nats-Msg-Id").map(|v| v.as_str().to_owned());
        out.push((m.subject.to_string(), id, m.payload.to_vec()));
    }
    out
}

#[tokio::test]
async fn a_record_is_stored_once_on_the_agent_subject() {
    let Some(b) = broker("a_record_is_stored_once_on_the_agent_subject", Some(DECISION_STREAM)).await else {
        return;
    };
    let rec = recorder(&b.url).await;
    let record = rec.record_of(&call(), &denied()).expect("builds");
    rec.publish(&record).await.expect("the first publish");
    rec.publish(&record).await.expect("a retry of the same record");
    let msgs = stored(&b.js).await;
    assert_eq!(msgs.len(), 1, "the duplicate window keeps one copy");
    let (subject, id, payload) = &msgs[0];
    assert_eq!(subject, &agent_subject(org()));
    assert_eq!(subject, &format!("gateway.decision.{}.agent", org().hyphenated()));
    assert_eq!(id.as_deref(), Some(record.decision_id.hyphenated().to_string().as_str()));
    let back = from_agent_event(pb::AgentToolDecisionEvent::decode(payload.as_slice()).unwrap()).unwrap();
    assert_eq!(back, record);
    // A new decision is a new record.
    rec.record(&call(), &denied()).await.expect("the trait path publishes");
    assert_eq!(stored(&b.js).await.len(), 2);
}

#[tokio::test]
async fn the_sequence_is_dense_in_one_process() {
    let Some(b) = broker("the_sequence_is_dense_in_one_process", Some(DECISION_STREAM)).await else {
        return;
    };
    let rec = recorder(&b.url).await;
    for _ in 0..5 {
        rec.record(&call(), &denied()).await.expect("publishes");
    }
    let records: Vec<_> = stored(&b.js)
        .await
        .into_iter()
        .map(|(_, _, p)| from_agent_event(pb::AgentToolDecisionEvent::decode(p.as_slice()).unwrap()).unwrap())
        .collect();
    assert_eq!(records.iter().map(|r| r.sequence).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
    let instance = records[0].instance_id;
    assert!(records.iter().all(|r| r.instance_id == instance), "one instance id for the process");
    let ids: HashSet<Uuid> = records.iter().map(|r| r.decision_id).collect();
    assert_eq!(ids.len(), 5, "each record has its own decision id");
    // Another process has another instance id.
    let other = recorder(&b.url).await;
    other.record(&call(), &denied()).await.expect("publishes");
    let last = stored(&b.js).await.pop().unwrap().2;
    let last = from_agent_event(pb::AgentToolDecisionEvent::decode(last.as_slice()).unwrap()).unwrap();
    assert_ne!(last.instance_id, instance);
    assert_eq!(last.sequence, 0);
}

/// B-I1: one worker serves many orgs. The sequence is per org, so the export of each org (one
/// org's stream) sees a dense sequence, and no org sees the decision volume of another org.
#[tokio::test]
async fn the_sequence_is_dense_per_org_when_two_orgs_interleave() {
    let Some(b) = broker("the_sequence_is_dense_per_org_when_two_orgs_interleave", Some(DECISION_STREAM)).await else {
        return;
    };
    let rec = recorder(&b.url).await;
    let org_b = Uuid::from_u128(0x0190_a100_0000_7000_8000_0000_0000_00b2);
    let call_b = || {
        let mut c = call();
        c.agent = AgentId::new(org_b, Uuid::from_u128(0xb6));
        c.run = RunId::new(org_b, Uuid::from_u128(0xb7));
        c
    };
    // A A B A B B A: the order that one worker can give for two orgs.
    for to_b in [false, false, true, false, true, true, false] {
        let c = if to_b { call_b() } else { call() };
        rec.record(&c, &denied()).await.expect("publishes");
    }
    let records: Vec<_> = stored(&b.js)
        .await
        .into_iter()
        .map(|(_, _, p)| from_agent_event(pb::AgentToolDecisionEvent::decode(p.as_slice()).unwrap()).unwrap())
        .collect();
    let of = |o: Uuid| records.iter().filter(|r| r.org == o).map(|r| r.sequence).collect::<Vec<_>>();
    assert_eq!(of(org()), vec![0, 1, 2, 3], "org A has a dense sequence from the start value");
    assert_eq!(of(org_b), vec![0, 1, 2], "org B has its own dense sequence from the start value");
    assert!(records.iter().all(|r| r.instance_id == records[0].instance_id), "one instance id for the process");
}

#[tokio::test]
async fn the_record_holds_the_digest_not_the_arguments() {
    let Some(b) = broker("the_record_holds_the_digest_not_the_arguments", Some(DECISION_STREAM)).await else {
        return;
    };
    let rec = recorder(&b.url).await;
    rec.record(&call(), &denied()).await.expect("publishes");
    let msgs = stored(&b.js).await;
    let payload = &msgs[0].2;
    assert!(!payload.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()), "the stored bytes hold no argument or message text");
    let back = from_agent_event(pb::AgentToolDecisionEvent::decode(payload.as_slice()).unwrap()).unwrap();
    assert_eq!(back.arguments, Some(argument_digest(&key(), &call().args)));
}

#[tokio::test]
async fn the_probe_gets_a_pub_ack() {
    let Some(b) = broker("the_probe_gets_a_pub_ack", Some(DECISION_STREAM)).await else { return };
    let rec = recorder(&b.url).await;
    rec.probe().await.expect("the probe is acked");
    let msgs = stored(&b.js).await;
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].0, AGENT_PROBE_SUBJECT);
}

/// No stream takes the subject, so the broker answers "no responders" and no PubAck comes.
#[tokio::test]
async fn no_stream_gives_no_ack() {
    let Some(b) = broker("no_stream_gives_no_ack", None).await else { return };
    let rec = recorder(&b.url).await;
    assert_eq!(rec.record(&call(), &denied()).await, Err(RecordError::NoAck));
    assert_eq!(rec.probe().await, Err(RecordError::NoAck));
}

/// Another stream holds the subject. `Nats-Expected-Stream` makes the broker refuse the message,
/// and nothing is stored.
#[tokio::test]
async fn another_stream_on_the_subject_is_a_publish_error() {
    let Some(b) = broker("another_stream_on_the_subject_is_a_publish_error", Some("OTHER_STREAM")).await else {
        return;
    };
    let rec = recorder(&b.url).await;
    let got = rec.record(&call(), &denied()).await;
    assert!(matches!(got, Err(RecordError::Publish(_))), "{got:?}");
    let other = b.js.get_stream("OTHER_STREAM").await.unwrap().info().await.unwrap().state.messages;
    assert_eq!(other, 0, "nothing is stored in the other stream");
}

/// P8: a subscriber takes the message and never answers, so no PubAck comes. The publish ends at
/// `RECORD_TIMEOUT` with `Timeout`.
#[tokio::test]
async fn a_stalled_publish_times_out() {
    let Some(b) = broker("a_stalled_publish_times_out", None).await else { return };
    let client = async_nats::connect(&b.url).await.expect("connects");
    let mut silent = client.subscribe("gateway.decision.>").await.expect("subscribes");
    client.flush().await.expect("flush");
    let rec = recorder(&b.url).await;
    let started = Instant::now();
    let got = rec.record(&call(), &denied()).await;
    let took = started.elapsed();
    assert_eq!(got, Err(RecordError::Timeout));
    assert!(took >= RECORD_TIMEOUT, "{took:?}");
    assert!(took < RECORD_TIMEOUT + Duration::from_secs(1), "the const sets the limit, not the 5 s client default: {took:?}");
    assert!(silent.next().await.is_some(), "the message reached the silent subscriber");
    let started = Instant::now();
    assert_eq!(rec.probe().await, Err(RecordError::Timeout));
    assert!(started.elapsed() < RECORD_TIMEOUT + Duration::from_secs(1));
}

/// A core responder answers each publish with a PubAck that names another stream. The broker did
/// not store the record in `GATEWAY_DECISIONS`, so the publish is an error.
#[tokio::test]
async fn a_pub_ack_from_another_stream_is_a_publish_error() {
    let Some(b) = broker("a_pub_ack_from_another_stream_is_a_publish_error", None).await else {
        return;
    };
    let client = async_nats::connect(&b.url).await.expect("connects");
    let mut forger = client.subscribe("gateway.decision.>").await.expect("subscribes");
    client.flush().await.expect("flush");
    let responder = client.clone();
    let task = tokio::spawn(async move {
        while let Some(msg) = forger.next().await {
            if let Some(reply) = msg.reply {
                responder.publish(reply, r#"{"stream":"FORGED","seq":1}"#.into()).await.expect("replies");
                responder.flush().await.expect("flush");
            }
        }
    });
    let rec = recorder(&b.url).await;
    let got = rec.record(&call(), &denied()).await;
    assert!(matches!(&got, Err(RecordError::Publish(text)) if text.contains("FORGED")), "{got:?}");
    let got = rec.probe().await;
    assert!(matches!(&got, Err(RecordError::Publish(_))), "{got:?}");
    task.abort();
}
