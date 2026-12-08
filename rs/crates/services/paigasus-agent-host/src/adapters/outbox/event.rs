// SPDX-License-Identifier: Apache-2.0

//! The CloudEvent of an outbox send (spec §5.7), and its `data`: the proto3 JSON of
//! `paigasus.agents.v1.OutboxMessage`.

use jiff::Timestamp;
use paigasus_agent_host_core::outbox::{ClaimedItem, ClaimedSend};
use paigasus_cloudevents::{CloudEvent, ExtensionValue};
use serde_json::{Value, json};

/// The `source` of every outbox event.
pub const OUTBOX_SOURCE: &str = "urn:paigasus:agents:outbox";

/// Build the event of a claim with one message. `id` is the outbox message id, so a retry of the
/// same message has the same id. `time` is the message's `created_at`.
///
/// # Panics
///
/// When the claim has no item. The webhook channel refuses such a claim before it calls this.
#[must_use]
pub fn outbox_event(claim: &ClaimedSend) -> CloudEvent {
    let item = claim.items.first().expect("a claim holds at least its head message");
    let id = item.message.uuid().hyphenated().to_string();
    let mut event = CloudEvent::new_text_id(&id, OUTBOX_SOURCE, item.kind.event_type(), item.created_at)
        .and_then(|e| e.with_datacontenttype("application/json"))
        .expect("a UUID id, a static source and a static type are valid")
        .with_data(message_data(item));
    for (name, value) in [
        ("schemaversion", ExtensionValue::Integer(1)),
        ("actorprn", ExtensionValue::String(item.agent.as_prn().canonical())),
        ("correlationid", ExtensionValue::String(item.run.as_prn().canonical())),
        ("threadid", ExtensionValue::String(item.thread.uuid().hyphenated().to_string())),
    ] {
        event.set_extension(name, value).expect("static names and PRN or UUID values are valid");
    }
    event
}

/// The proto3 JSON of `OutboxMessage` for one message. `subject` is always present: an empty
/// string when the sender gave none. `items` is empty, so proto3 JSON leaves it out.
fn message_data(item: &ClaimedItem) -> Value {
    json!({
        "subject": item.subject.as_deref().unwrap_or(""),
        "body": item.body,
        "inboxPrn": item.inbox.as_prn().canonical(),
        "agentId": item.agent.as_prn().canonical(),
        "createdAt": proto_timestamp(item.created_at),
    })
}

/// A timestamp in the proto3 JSON form: RFC 3339 in UTC with `Z`, and 0, 3, 6 or 9 fraction
/// digits.
fn proto_timestamp(t: Timestamp) -> String {
    prost_types::Timestamp {
        seconds: t.as_second(),
        nanos: t.subsec_nanosecond(),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::outbox::{ChannelKind, ChannelSnapshot, OutboxKind};
    use paigasus_proto::paigasus::agents::v1::FILE_DESCRIPTOR_SET;
    use prost::Message;
    use prost_types::FileDescriptorSet;
    use uuid::Uuid;

    const ORG: Uuid = Uuid::from_u128(0x0a);
    const MESSAGE_ID: &str = "00000000-0000-0000-0000-000000000004";
    const THREAD: &str = "00000000-0000-0000-0000-000000000007";

    fn claim_one(subject: Option<&str>) -> ClaimedSend {
        ClaimedSend {
            head: Uuid::from_u128(1),
            attempts: 1,
            claim_seq: 1,
            digest_id: None,
            channel: ChannelSnapshot {
                id: Uuid::from_u128(2),
                kind: ChannelKind::Webhook,
                target: "https://hooks.example.test/a".into(),
                org: ORG,
                principal: PrincipalId::from_uuid(Uuid::from_u128(3)),
                secret: None,
                previous_secret: None,
            },
            items: vec![ClaimedItem {
                delivery: Uuid::from_u128(1),
                message: OutboxMessageId::from_uuid(Uuid::from_u128(4)),
                seq: 1,
                kind: OutboxKind::Message,
                inbox: InboxId::new(ORG, Uuid::from_u128(5)),
                agent: AgentId::new(ORG, Uuid::from_u128(6)),
                agent_name: "helper".into(),
                thread: ThreadId::from_uuid(Uuid::from_u128(7)),
                run: RunId::new(ORG, Uuid::from_u128(8)),
                subject: subject.map(str::to_string),
                body: "the body".into(),
                created_at: "2026-12-07T10:00:00.123456Z".parse().unwrap(),
            }],
        }
    }

    #[test]
    fn the_event_has_the_spec_fields() {
        let c = claim_one(Some("hi"));
        let e = outbox_event(&c);
        assert_eq!((e.source(), e.ty()), ("urn:paigasus:agents:outbox", "agents.outbox.message"));
        assert_eq!(e.id(), MESSAGE_ID);
        assert_eq!(e.threadid(), Some(THREAD));
        assert_eq!(e.correlationid(), Some(c.items[0].run.as_prn().canonical().as_str()));
        assert_eq!(e.actorprn(), Some(c.items[0].agent.as_prn().canonical().as_str()));
        assert_eq!(e.schemaversion(), Some(1));
        assert_eq!(e.datacontenttype(), Some("application/json"));
        let d = e.data().unwrap();
        for k in ["subject", "body", "inboxPrn", "agentId", "createdAt"] {
            assert!(d.get(k).is_some(), "{k}");
        }
        assert_eq!(d["subject"], "hi");
        assert_eq!(d["body"], "the body");
        assert_eq!(d["inboxPrn"], c.items[0].inbox.as_prn().canonical());
        assert_eq!(d["createdAt"], "2026-12-07T10:00:00.123456Z");
        // The bytes parse back as a CloudEvent.
        let parsed = paigasus_cloudevents::parse(&e.to_bytes()).unwrap();
        assert_eq!(parsed.id(), MESSAGE_ID);
    }

    #[test]
    fn an_approval_request_has_its_own_type_and_no_subject_is_empty() {
        let mut c = claim_one(None);
        c.items[0].kind = OutboxKind::ApprovalRequest;
        let e = outbox_event(&c);
        assert_eq!(e.ty(), "agents.outbox.approval_request");
        assert_eq!(e.data().unwrap()["subject"], "");
    }

    #[test]
    fn the_json_keys_match_the_proto_fields() {
        let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).unwrap();
        let file = set.file.iter().find(|f| f.package() == "paigasus.agents.v1").unwrap();
        let message = file.message_type.iter().find(|m| m.name() == "OutboxMessage").unwrap();
        let names: Vec<&str> = message.field.iter().map(|f| f.json_name()).collect();
        for key in ["subject", "body", "inboxPrn", "agentId", "createdAt"] {
            assert!(names.contains(&key), "`{key}` is not a json_name of OutboxMessage: {names:?}");
        }
        let e = outbox_event(&claim_one(Some("hi")));
        let data = e.data().unwrap().as_object().unwrap();
        assert_eq!(data.len(), 5, "{data:?}");
        for key in data.keys() {
            assert!(names.contains(&key.as_str()), "`{key}` is not a json_name of OutboxMessage");
        }
    }
}
