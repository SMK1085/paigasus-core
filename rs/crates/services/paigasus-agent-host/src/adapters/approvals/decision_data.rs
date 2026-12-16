// SPDX-License-Identifier: Apache-2.0

//! The `data` of the approval events: the proto3 JSON of `paigasus.agents.v1.ApprovalRequest`,
//! written by hand with `serde_json` (spec 6.7). A unit test checks every key against the
//! `FILE_DESCRIPTOR_SET` descriptor.
//!
//! The request data holds the token and the approval URL. Never put it into a log line, a metric
//! label, a span attribute or an error text.

use paigasus_agent_host_core::outbox::OutboxPayload;
use serde_json::{Value, json};

use crate::adapters::outbox::event::proto_timestamp;

/// The proto3 JSON of `ApprovalRequest` for the payload of an approval request: camelCase keys,
/// `expiresAt` as RFC 3339 in UTC. Every field is present, also a `false` or an empty one. The
/// inbox PRN, the agent id and the agent name come from the payload, which the defer commit
/// wrote. `None` when the payload is not an approval request.
#[must_use]
pub fn approval_request_data(p: &OutboxPayload) -> Option<Value> {
    let OutboxPayload::ApprovalRequest(r) = p else { return None };
    Some(json!({
        "deferralId": r.deferral_id.as_str(),
        "callId": r.call_id.as_str(),
        "tool": r.tool,
        "prompt": r.prompt,
        "displayArgs": r.display_args,
        "displayArgsTruncated": r.display_truncated,
        "argsHash": r.args_hash.to_hex(),
        "expiresAt": proto_timestamp(r.expires_at),
        "approvalUrl": r.approval_url,
        "token": r.token,
        "inboxPrn": r.inbox_prn,
        "agentId": r.agent_id.as_prn().canonical(),
        "agentName": r.agent_name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use paigasus_agent_host_core::deferral::ArgsHash;
    use paigasus_agent_host_core::ids::{AgentId, CallId, DeferralId, PendingCallId};
    use paigasus_agent_host_core::outbox::ApprovalRequestPayload;
    use paigasus_proto::paigasus::agents::v1::FILE_DESCRIPTOR_SET;
    use prost::Message;
    use prost_types::FileDescriptorSet;
    use uuid::Uuid;

    fn payload(truncated: bool) -> OutboxPayload {
        OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
            pending_call: PendingCallId::from_uuid(Uuid::from_u128(7)),
            deferral_id: DeferralId::parse("def-1").unwrap(),
            call_id: CallId::parse("call_1").unwrap(),
            tool: "send_mail".into(),
            prompt: "The prompt.".into(),
            display_args: "{\"to\":\"x\"}".into(),
            display_truncated: truncated,
            args_hash: ArgsHash::from_bytes([0xab; 32]),
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            approval_url: "https://approve.example.test/a/v1.tok.mac".into(),
            token: "v1.tok.mac".into(),
            inbox_prn: "prn:pgs:agents::org:inbox/i".into(),
            agent_id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(3)),
            agent_name: "Helper".into(),
        }))
    }

    #[test]
    fn the_request_data_matches_the_approval_request_descriptor() {
        let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).unwrap();
        let file = set.file.iter().find(|f| f.package() == "paigasus.agents.v1").unwrap();
        let message = file.message_type.iter().find(|m| m.name() == "ApprovalRequest").unwrap();
        let mut names: Vec<&str> = message.field.iter().map(|f| f.json_name()).collect();
        names.sort_unstable();
        // ApprovalRequest has no enum field, so only the keys and the value kinds are checked.
        for truncated in [false, true] {
            let data = approval_request_data(&payload(truncated)).expect("an approval request has data");
            let object = data.as_object().unwrap();
            let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, names, "the keys are the json_name values of ApprovalRequest");
            for field in &message.field {
                let value = &object[field.json_name()];
                match field.r#type() {
                    prost_types::field_descriptor_proto::Type::String => assert!(value.is_string(), "{}", field.json_name()),
                    prost_types::field_descriptor_proto::Type::Bool => assert!(value.is_boolean(), "{}", field.json_name()),
                    prost_types::field_descriptor_proto::Type::Message => {
                        assert_eq!(field.type_name(), ".google.protobuf.Timestamp");
                        assert!(value.is_string(), "{}", field.json_name());
                    }
                    other => panic!("an unexpected field type {other:?} of {}", field.json_name()),
                }
            }
            assert_eq!(object["displayArgsTruncated"], truncated);
        }
    }

    #[test]
    fn the_request_data_holds_the_payload_values() {
        let data = approval_request_data(&payload(false)).unwrap();
        assert_eq!(data["deferralId"], "def-1");
        assert_eq!(data["callId"], "call_1");
        assert_eq!(data["tool"], "send_mail");
        assert_eq!(data["prompt"], "The prompt.");
        assert_eq!(data["displayArgs"], "{\"to\":\"x\"}");
        assert_eq!(data["argsHash"], "ab".repeat(32));
        assert_eq!(data["expiresAt"], "2026-12-18T10:00:01Z");
        assert_eq!(data["expiresAt"].as_str().unwrap().parse::<Timestamp>().unwrap(), "2026-12-18T10:00:01Z".parse::<Timestamp>().unwrap());
        assert_eq!(data["approvalUrl"], "https://approve.example.test/a/v1.tok.mac");
        assert_eq!(data["token"], "v1.tok.mac");
        assert_eq!(data["inboxPrn"], "prn:pgs:agents::org:inbox/i");
        assert_eq!(data["agentId"], AgentId::new(Uuid::from_u128(1), Uuid::from_u128(3)).as_prn().canonical());
        assert_eq!(data["agentName"], "Helper");
    }

    #[test]
    fn a_message_has_no_request_data() {
        let message = OutboxPayload::Message { subject: None, body: "b".into() };
        assert_eq!(approval_request_data(&message), None);
    }
}
