// SPDX-License-Identifier: Apache-2.0

//! The shape of the record of a call to an external agent (SMA-1044).

use paigasus_proto::paigasus::common::v1::AuditMetadata;
use paigasus_proto::paigasus::gateway::v1::{AgentCallEvent, FILE_DESCRIPTOR_SET};
use prost::Message;
use prost_types::{FileDescriptorSet, Timestamp};

/// Each field of the record, in the order of the field numbers. A new field fails the test until a person adds it here
/// on purpose. Before you add one: the record holds no message text, tool argument, state, credential, agent URL or
/// address, framework, agent error text, input rule text or client `threadId` (spec § 6.2).
const FIELDS: [&str; 36] = [
    "call_id",
    "audit",
    "started_at",
    "org_id",
    "claimed_org_id",
    "principal_prn",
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
];

/// The literal has each field and no `..`, so a new field also stops the compile of this test.
fn full_event() -> AgentCallEvent {
    let text = || "x".to_owned();
    AgentCallEvent {
        call_id: text(),
        audit: Some(AuditMetadata::default()),
        started_at: Some(Timestamp::default()),
        org_id: text(),
        claimed_org_id: text(),
        principal_prn: text(),
        credential_type: 1,
        api_key_id: text(),
        scope_prn: text(),
        agent_id: Some(text()),
        label: text(),
        protocol: 1,
        route_generation: Some(1),
        entry_path: 1,
        agent_run_id: Some(text()),
        operation: text(),
        resume: true,
        approval_id: Some(text()),
        dropped_fields: vec![text()],
        dropped_fields_omitted: 1,
        status: 1,
        reason: 1,
        stream: true,
        stream_end: 1,
        first_byte_ms: Some(1),
        duration_ms: 1,
        request_bytes: Some(1),
        response_bytes: 1,
        events: 1,
        dropped_events: 1,
        client_run_id: text(),
        bound_thread_id: text(),
        request_id: text(),
        correlation_id: text(),
        instance_id: text(),
        sequence: 1,
    }
}

#[test]
fn the_message_has_exactly_these_fields() {
    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    let message = set
        .file
        .iter()
        .filter(|f| f.package() == "paigasus.gateway.v1")
        .flat_map(|f| &f.message_type)
        .find(|m| m.name() == "AgentCallEvent")
        .expect("AgentCallEvent is in the package");
    let mut fields: Vec<_> = message.field.iter().collect();
    fields.sort_by_key(|f| f.number());
    let names: Vec<&str> = fields.iter().map(|f| f.name()).collect();
    assert_eq!(names, FIELDS);
    let decoded = AgentCallEvent::decode(full_event().encode_to_vec().as_slice()).expect("the event decodes");
    assert_eq!(decoded, full_event());
}
