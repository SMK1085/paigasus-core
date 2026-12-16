// SPDX-License-Identifier: Apache-2.0

//! The CloudEvent of an outbox send (spec §5.7), and its `data`: the proto3 JSON of
//! `paigasus.agents.v1.OutboxMessage`. A digest (spec §5.6) is one event of type
//! `agents.outbox.digest` with an item per held message. An approval request is one event of type
//! `agents.outbox.approval_request`, and its `data` is the proto3 JSON of
//! `paigasus.agents.v1.ApprovalRequest` (`approval_request_data`).

use std::fmt::Write as _;

use jiff::Timestamp;
use paigasus_agent_host_core::outbox::{ClaimedItem, ClaimedSend, DIGEST_EVENT_TYPE, OutboxKind, OutboxPayload};
use paigasus_cloudevents::{CloudEvent, ExtensionValue};
use serde_json::{Value, json};

use crate::adapters::approvals::decision_data::approval_request_data;

/// The payload of an approval request is not a valid approval request. The text names no part
/// of the payload, because the payload holds the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the payload of an approval request is not valid")]
pub struct BadPayload;

/// The `source` of every outbox event.
pub const OUTBOX_SOURCE: &str = "urn:paigasus:agents:outbox";

/// Build the event of a claim. A single send: `id` is the outbox message id, so a retry of the
/// same message has the same id, and `time` is the message's `created_at`. A digest (a claim
/// with a `digest_id`): `id` is the digest id, so a retry has the same id, the type is
/// `agents.outbox.digest`, `time` and the extensions come from the newest item, and `data.items`
/// holds one item per message in `seq` order, each body cut to `item_max_chars` characters. A
/// single approval request has the data of its payload. Approval requests are exempt from pacing,
/// so they are never in a digest.
///
/// # Errors
///
/// [`BadPayload`] when the payload of an approval request is not an approval request.
///
/// # Secrets
///
/// The `data` of an approval request event holds the approval token and the approval URL.
/// `CloudEvent` derives `Debug`, so never print the event with `Debug`, and never put the event,
/// its data or its bytes into a log line, a span attribute or an error text.
///
/// # Panics
///
/// When the claim has no item. The channels refuse such a claim before they call this.
pub fn outbox_event(claim: &ClaimedSend, item_max_chars: usize) -> Result<CloudEvent, BadPayload> {
    let item = claim.items.last().expect("a claim holds at least its head message");
    let (id, ty, data) = match claim.digest_id {
        Some(digest) => (digest.hyphenated().to_string(), DIGEST_EVENT_TYPE, digest_data(claim, item_max_chars)),
        None => {
            let data = match item.kind {
                OutboxKind::Message => message_data(item),
                OutboxKind::ApprovalRequest => approval_data(item)?,
            };
            (item.message.uuid().hyphenated().to_string(), item.kind.event_type(), data)
        }
    };
    let mut event = CloudEvent::new_text_id(&id, OUTBOX_SOURCE, ty, item.created_at)
        .and_then(|e| e.with_datacontenttype("application/json"))
        .expect("a UUID id, a static source and a static type are valid")
        .with_data(data);
    for (name, value) in [
        ("schemaversion", ExtensionValue::Integer(1)),
        ("actorprn", ExtensionValue::String(item.agent.as_prn().canonical())),
        ("correlationid", ExtensionValue::String(item.run.as_prn().canonical())),
        ("threadid", ExtensionValue::String(item.thread.uuid().hyphenated().to_string())),
    ] {
        event.set_extension(name, value).expect("static names and PRN or UUID values are valid");
    }
    Ok(event)
}

/// The proto3 JSON of `ApprovalRequest` from the payload of the item.
fn approval_data(item: &ClaimedItem) -> Result<Value, BadPayload> {
    let payload: OutboxPayload = serde_json::from_value(item.payload.clone()).map_err(|_| BadPayload)?;
    approval_request_data(&payload).ok_or(BadPayload)
}

/// The plain text of a digest: a heading line, then each message in `seq` order with its time
/// (UTC), its subject and its thread, and its body cut to `item_max_chars` characters. It is the
/// email body and the `body` of the digest event.
#[must_use]
pub fn digest_text(claim: &ClaimedSend, item_max_chars: usize) -> String {
    let agent = claim.items.last().map_or("", |i| i.agent_name.as_str());
    let mut text = format!("{} messages from {agent}.\n", claim.items.len());
    for (n, item) in claim.items.iter().enumerate() {
        let _ = write!(
            text,
            "\n{}. {} · {} · thread {}\n{}\n",
            n + 1,
            item.created_at.strftime("%Y-%m-%d %H:%M:%S UTC"),
            item.subject.as_deref().unwrap_or("(no subject)"),
            item.thread.uuid().hyphenated(),
            cut(&item.body, item_max_chars),
        );
    }
    text
}

/// The first `max` characters of `s`. The cut is at a char boundary, never inside a char.
fn cut(s: &str, max: usize) -> &str {
    s.char_indices().nth(max).map_or(s, |(at, _)| &s[..at])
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

/// The proto3 JSON of `OutboxMessage` for a digest: an empty `subject`, the digest text as
/// `body`, the inbox, the agent and the time of the newest item, and one `OutboxItem` per message.
fn digest_data(claim: &ClaimedSend, item_max_chars: usize) -> Value {
    let newest = claim.items.last().expect("a digest holds its head message");
    let items: Vec<Value> = claim
        .items
        .iter()
        .map(|i| {
            json!({
                "messageId": i.message.uuid().hyphenated().to_string(),
                "threadId": i.thread.uuid().hyphenated().to_string(),
                "subject": i.subject.as_deref().unwrap_or(""),
                "body": cut(&i.body, item_max_chars),
                "createdAt": proto_timestamp(i.created_at),
            })
        })
        .collect();
    json!({
        "subject": "",
        "body": digest_text(claim, item_max_chars),
        "inboxPrn": newest.inbox.as_prn().canonical(),
        "agentId": newest.agent.as_prn().canonical(),
        "createdAt": proto_timestamp(newest.created_at),
        "items": items,
    })
}

/// A timestamp in the proto3 JSON form: RFC 3339 in UTC with `Z`, and 0, 3, 6 or 9 fraction
/// digits.
pub(crate) fn proto_timestamp(t: Timestamp) -> String {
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
                payload: json!({"kind": "message", "subject": subject, "body": "the body"}),
                created_at: "2026-12-07T10:00:00.123456Z".parse().unwrap(),
            }],
        }
    }

    #[test]
    fn the_event_has_the_spec_fields() {
        let c = claim_one(Some("hi"));
        let e = outbox_event(&c, 2000).unwrap();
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

    fn approval_payload() -> OutboxPayload {
        use paigasus_agent_host_core::deferral::ArgsHash;
        use paigasus_agent_host_core::ids::{CallId, DeferralId, PendingCallId};
        use paigasus_agent_host_core::outbox::ApprovalRequestPayload;
        OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
            pending_call: PendingCallId::from_uuid(Uuid::from_u128(9)),
            deferral_id: DeferralId::parse("def-1").unwrap(),
            call_id: CallId::parse("call_1").unwrap(),
            tool: "send_mail".into(),
            prompt: "p".into(),
            display_args: "{}".into(),
            display_truncated: false,
            args_hash: ArgsHash::from_bytes([1; 32]),
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            approval_url: "https://x.test/a/v1.t.m".into(),
            token: "v1.t.m".into(),
            inbox_prn: "prn:pgs:agents::org:inbox/i".into(),
            agent_id: AgentId::new(ORG, Uuid::from_u128(6)),
            agent_name: "helper".into(),
        }))
    }

    #[test]
    fn an_approval_request_has_its_own_type_and_the_request_data() {
        let mut c = claim_one(None);
        c.items[0].kind = OutboxKind::ApprovalRequest;
        c.items[0].payload = serde_json::to_value(approval_payload()).unwrap();
        let e = outbox_event(&c, 2000).unwrap();
        assert_eq!(e.ty(), "agents.outbox.approval_request");
        assert_eq!(e.id(), MESSAGE_ID);
        assert_eq!(e.data(), approval_request_data(&approval_payload()).as_ref());
    }

    #[test]
    fn an_approval_request_with_a_message_payload_is_refused() {
        let mut c = claim_one(None);
        c.items[0].kind = OutboxKind::ApprovalRequest;
        assert_eq!(outbox_event(&c, 2000).err(), Some(BadPayload));
        c.items[0].payload = json!({"kind": "approval_request"});
        assert_eq!(outbox_event(&c, 2000).err(), Some(BadPayload));
    }

    const DIGEST_ID: &str = "00000000-0000-0000-0000-0000000000d1";
    const NEWEST_THREAD: &str = "00000000-0000-0000-0000-000000000073";

    /// A digest of `n` items in `seq` order. Item `i` (from 1) has thread `0x70 + i`, message
    /// `0x40 + i`, and a time `i` minutes after 10:00. The last item has no subject.
    fn digest_claim(n: u128) -> ClaimedSend {
        let mut c = claim_one(Some("first"));
        c.digest_id = Some(Uuid::from_u128(0xd1));
        let template = c.items[0].clone();
        c.items = (1..=n)
            .map(|i| ClaimedItem {
                delivery: Uuid::from_u128(0x10 + i),
                message: OutboxMessageId::from_uuid(Uuid::from_u128(0x40 + i)),
                seq: i64::try_from(i).unwrap(),
                thread: ThreadId::from_uuid(Uuid::from_u128(0x70 + i)),
                run: RunId::new(ORG, Uuid::from_u128(0x80 + i)),
                subject: (i < n).then(|| format!("subject {i}")),
                body: format!("body {i}"),
                created_at: format!("2026-12-07T10:0{i}:00Z").parse().unwrap(),
                ..template.clone()
            })
            .collect();
        c
    }

    #[test]
    fn the_digest_event() {
        let c = digest_claim(3);
        let e = outbox_event(&c, 2000).unwrap();
        assert_eq!((e.ty(), e.id()), ("agents.outbox.digest", DIGEST_ID));
        assert_eq!(e.threadid(), Some(NEWEST_THREAD));
        // The time and the extensions are those of the newest item.
        assert_eq!(e.time(), Some(c.items[2].created_at));
        assert_eq!(e.correlationid(), Some(c.items[2].run.as_prn().canonical().as_str()));
        let d = e.data().unwrap();
        let items = d["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        for (i, item) in items.iter().enumerate() {
            let src = &c.items[i];
            assert_eq!(item["messageId"], src.message.uuid().hyphenated().to_string());
            assert_eq!(item["threadId"], src.thread.uuid().hyphenated().to_string());
            assert_eq!(item["subject"], src.subject.clone().unwrap_or_default());
            assert_eq!(item["body"], src.body);
            assert_eq!(item["createdAt"], format!("2026-12-07T10:0{}:00Z", i + 1));
        }
        assert_eq!(d["subject"], "");
        assert_eq!(d["body"], digest_text(&c, 2000));
        assert_eq!(d["createdAt"], "2026-12-07T10:03:00Z");
        assert_eq!(d["inboxPrn"], c.items[2].inbox.as_prn().canonical());
        // A single send with no digest id keeps the message event.
        assert_eq!(outbox_event(&claim_one(None), 2000).unwrap().ty(), "agents.outbox.message");
    }

    #[test]
    fn digest_items_are_cut_to_2000_chars() {
        let mut c = digest_claim(2);
        // A multi-byte char: the cut counts chars, not bytes.
        c.items[0].body = "é".repeat(5000);
        let e = outbox_event(&c, 2000).unwrap();
        let body = e.data().unwrap()["items"][0]["body"].as_str().unwrap().to_string();
        assert_eq!(body.chars().count(), 2000);
        assert_eq!(body, "é".repeat(2000));
        assert_eq!(e.data().unwrap()["items"][1]["body"], "body 2");
        assert!(digest_text(&c, 2000).contains(&"é".repeat(2000)));
        assert!(!digest_text(&c, 2000).contains(&"é".repeat(2001)));
    }

    #[test]
    fn the_digest_text_lists_time_subject_and_thread_in_seq_order() {
        let text = digest_text(&digest_claim(3), 2000);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "3 messages from helper.",
                "",
                "1. 2026-12-07 10:01:00 UTC · subject 1 · thread 00000000-0000-0000-0000-000000000071",
                "body 1",
                "",
                "2. 2026-12-07 10:02:00 UTC · subject 2 · thread 00000000-0000-0000-0000-000000000072",
                "body 2",
                "",
                "3. 2026-12-07 10:03:00 UTC · (no subject) · thread 00000000-0000-0000-0000-000000000073",
                "body 3",
            ]
        );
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
        let e = outbox_event(&claim_one(Some("hi")), 2000).unwrap();
        let data = e.data().unwrap().as_object().unwrap();
        assert_eq!(data.len(), 5, "{data:?}");
        for key in data.keys() {
            assert!(names.contains(&key.as_str()), "`{key}` is not a json_name of OutboxMessage");
        }
        // A digest adds `items`, and each item has the fields of `OutboxItem`.
        let item = file.message_type.iter().find(|m| m.name() == "OutboxItem").unwrap();
        let item_names: Vec<&str> = item.field.iter().map(|f| f.json_name()).collect();
        let e = outbox_event(&digest_claim(2), 2000).unwrap();
        let data = e.data().unwrap().as_object().unwrap();
        assert_eq!(data.len(), 6, "{data:?}");
        for key in data.keys() {
            assert!(names.contains(&key.as_str()), "`{key}` is not a json_name of OutboxMessage");
        }
        let first = data["items"][0].as_object().unwrap();
        assert_eq!(first.len(), item_names.len(), "{first:?}");
        for key in first.keys() {
            assert!(item_names.contains(&key.as_str()), "`{key}` is not a json_name of OutboxItem");
        }
    }
}
