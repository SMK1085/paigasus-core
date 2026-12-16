// SPDX-License-Identifier: Apache-2.0

//! The `data` of the approval events: the proto3 JSON of `paigasus.agents.v1.ApprovalRequest`
//! and `paigasus.agents.v1.ApprovalDecision`, written by hand with `serde_json` (spec 6.7). A unit
//! test checks every key and every enum value against the `FILE_DESCRIPTOR_SET` descriptor.
//!
//! The request data holds the token and the approval URL. Never put it into a log line, a metric
//! label, a span attribute or an error text. The decision data and its event hold no token.

use jiff::Timestamp;
use paigasus_agent_host_core::deferral::Decision;
use paigasus_agent_host_core::ids::{DeferralId, EventId, InboxId, PendingCallId, ThreadId};
use paigasus_agent_host_core::inbox::NewInboxEvent;
use paigasus_agent_host_core::outbox::OutboxPayload;
use paigasus_cloudevents::{CloudEvent, ExtensionValue, SchemaError};
use serde_json::{Value, json};

use crate::adapters::outbox::event::proto_timestamp;

/// The `source` of a decision event. Only the reply endpoint writes it, so the worker trusts a
/// decision event on its `source` alone (spec 6.10).
pub const DECISION_SOURCE: &str = "urn:paigasus:agents:approval";

/// The CloudEvents `type` of a decision event.
pub const DECISION_TYPE: &str = "agents.approval.decision";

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

/// The proto3 JSON of `ApprovalDecision`: the deferral id and the enum name of the decision.
#[must_use]
pub fn approval_decision_data(deferral_id: &DeferralId, decision: Decision) -> Value {
    let kind = match decision {
        Decision::Approve => "APPROVAL_DECISION_KIND_APPROVE",
        Decision::Deny => "APPROVAL_DECISION_KIND_DENY",
    };
    json!({ "deferralId": deferral_id.as_str(), "kind": kind })
}

/// The facts of one recorded decision, for its inbox event.
#[derive(Debug, Clone, Copy)]
pub struct DecisionFacts<'a> {
    /// The row of the decision. It names the event: `ce_id` is `approval:<row id>`.
    pub row: PendingCallId,
    pub inbox: &'a InboxId,
    pub thread: ThreadId,
    pub deferral_id: &'a DeferralId,
    pub decision: Decision,
    /// The PRN of the approver: the `actorprn` extension.
    pub approver_prn: &'a str,
    /// The time of the decision: the `now()` of the transaction that records it.
    pub decided_at: Timestamp,
}

/// Build the inbox event of a decision (spec 6.10). The `ce_id` is fixed per row, so a retry
/// never inserts a second event.
///
/// # Errors
/// Returns an error when `paigasus-cloudevents` refuses an attribute. The values of a stored row
/// never cause this.
pub fn build_decision_event(f: &DecisionFacts<'_>, event_id: EventId) -> Result<NewInboxEvent, SchemaError> {
    let ce_id = format!("approval:{}", f.row.uuid().hyphenated());
    let mut event = CloudEvent::new_text_id(&ce_id, DECISION_SOURCE, DECISION_TYPE, f.decided_at)?
        .with_datacontenttype("application/json")?
        .with_data(approval_decision_data(f.deferral_id, f.decision));
    event.set_extension("schemaversion", ExtensionValue::Integer(1))?;
    event.set_extension("threadid", ExtensionValue::String(f.thread.uuid().hyphenated().to_string()))?;
    event.set_extension("actorprn", ExtensionValue::String(f.approver_prn.to_owned()))?;
    Ok(NewInboxEvent {
        id: event_id,
        inbox: f.inbox.clone(),
        source: event.source().to_owned(),
        ce_id: event.id().to_owned(),
        ce_type: event.ty().to_owned(),
        thread: Some(f.thread),
        envelope: event.to_json(),
    })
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

    #[test]
    fn the_decision_data_matches_the_approval_decision_descriptor() {
        let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).unwrap();
        let file = set.file.iter().find(|f| f.package() == "paigasus.agents.v1").unwrap();
        let message = file.message_type.iter().find(|m| m.name() == "ApprovalDecision").unwrap();
        let kinds: Vec<&str> = file.enum_type.iter().find(|e| e.name() == "ApprovalDecisionKind").unwrap().value.iter().map(|v| v.name()).collect();
        let mut names: Vec<&str> = message.field.iter().map(|f| f.json_name()).collect();
        names.sort_unstable();
        let deferral = DeferralId::parse("def-1").unwrap();
        for (decision, kind) in [(Decision::Approve, "APPROVAL_DECISION_KIND_APPROVE"), (Decision::Deny, "APPROVAL_DECISION_KIND_DENY")] {
            let data = approval_decision_data(&deferral, decision);
            let object = data.as_object().unwrap();
            let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, names, "the keys are the json_name values of ApprovalDecision");
            assert_eq!(object["deferralId"], "def-1");
            assert_eq!(object["kind"], kind);
            assert!(kinds.contains(&kind), "{kind} is a value of ApprovalDecisionKind");
        }
    }

    #[test]
    fn the_decision_envelope_round_trips() {
        let inbox = InboxId::new(Uuid::from_u128(1), Uuid::from_u128(2));
        let deferral = DeferralId::parse("def-1").unwrap();
        let at: Timestamp = "2026-12-18T10:00:01.123456Z".parse().unwrap();
        let approver = "prn:pgs:iam:::principal/00000000-0000-0000-0000-000000000004";
        let facts = DecisionFacts {
            row: PendingCallId::from_uuid(Uuid::from_u128(7)),
            inbox: &inbox,
            thread: ThreadId::from_uuid(Uuid::from_u128(3)),
            deferral_id: &deferral,
            decision: Decision::Deny,
            approver_prn: approver,
            decided_at: at,
        };
        let event = build_decision_event(&facts, EventId::from_uuid(Uuid::from_u128(9))).unwrap();
        assert_eq!(event.id, EventId::from_uuid(Uuid::from_u128(9)));
        assert_eq!(event.inbox, inbox);
        assert_eq!(event.source, "urn:paigasus:agents:approval");
        assert_eq!(event.ce_type, "agents.approval.decision");
        assert_eq!(event.ce_id, "approval:00000000-0000-0000-0000-000000000007");
        assert_eq!(event.thread, Some(ThreadId::from_uuid(Uuid::from_u128(3))));
        let parsed = paigasus_cloudevents::parse(&serde_json::to_vec(&event.envelope).unwrap()).unwrap();
        assert_eq!(parsed.id(), "approval:00000000-0000-0000-0000-000000000007");
        assert_eq!(parsed.source(), "urn:paigasus:agents:approval");
        assert_eq!(parsed.ty(), "agents.approval.decision");
        assert_eq!(parsed.time(), Some(at));
        assert_eq!(parsed.schemaversion(), Some(1));
        assert_eq!(parsed.actorprn(), Some(approver));
        assert_eq!(parsed.threadid(), Some("00000000-0000-0000-0000-000000000003"));
        assert_eq!(parsed.data(), Some(&json!({ "deferralId": "def-1", "kind": "APPROVAL_DECISION_KIND_DENY" })));
    }
}
