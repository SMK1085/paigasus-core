// SPDX-License-Identifier: Apache-2.0

//! The mapping from an `AgentCallRecord` to the generated `AgentCallEvent` (SMA-1044 spec § 6.2). It never fails.
//! The match of each enum has no default arm, so a new value does not compile until this file knows it.

use paigasus_proto::paigasus::common::v1::{Actor, AuditMetadata};
use paigasus_proto::paigasus::gateway::v1 as pb;
use uuid::Uuid;

use crate::domain::agent_call::{AgentCallRecord, CallProtocol, CallReason, CredentialType, StreamEnd};
use crate::domain::agent_routes::EntryPath;

fn reason(value: CallReason) -> pb::AgentCallReason {
    use pb::AgentCallReason as Pb;
    match value {
        CallReason::NoOrg => Pb::NoOrg,
        CallReason::RateLimit => Pb::RateLimit,
        CallReason::StreamCap => Pb::StreamCap,
        CallReason::RegistryUnavailable => Pb::RegistryUnavailable,
        CallReason::IamUnavailable => Pb::IamUnavailable,
        CallReason::IamRateLimit => Pb::IamRateLimit,
        CallReason::CallerRefused => Pb::CallerRefused,
        CallReason::OrgRefused => Pb::OrgRefused,
        CallReason::NoRoute => Pb::NoRoute,
        CallReason::Protocol => Pb::Protocol,
        CallReason::EntryPath => Pb::EntryPath,
        CallReason::NoRight => Pb::NoRight,
        CallReason::BodyTooLarge => Pb::BodyTooLarge,
        CallReason::InputRefused => Pb::InputRefused,
        CallReason::CredentialUnavailable => Pb::CredentialUnavailable,
        CallReason::AddressRefused => Pb::AddressRefused,
        CallReason::Connect => Pb::Connect,
        CallReason::Timeout => Pb::Timeout,
        CallReason::Redirect => Pb::Redirect,
        CallReason::UpstreamStatus => Pb::UpstreamStatus,
        CallReason::NotSse => Pb::NotSse,
        CallReason::CredentialRefused => Pb::CredentialRefused,
        CallReason::ClientClosed => Pb::ClientClosed,
        CallReason::Internal => Pb::Internal,
        CallReason::Unclassified => Pb::Unclassified,
    }
}

fn stream_end(value: StreamEnd) -> pb::AgentCallStreamEnd {
    use pb::AgentCallStreamEnd as Pb;
    match value {
        StreamEnd::Completed => Pb::Completed,
        StreamEnd::AgentError => Pb::AgentError,
        StreamEnd::StreamLimit => Pb::StreamLimit,
        StreamEnd::IdleLimit => Pb::IdleLimit,
        StreamEnd::EventRefused => Pb::EventRefused,
        StreamEnd::Broken => Pb::Broken,
        StreamEnd::RouteChanged => Pb::RouteChanged,
        StreamEnd::RegistryUnavailable => Pb::RegistryUnavailable,
        StreamEnd::ClientClosed => Pb::ClientClosed,
    }
}

fn credential_type(value: CredentialType) -> pb::AgentCallCredentialType {
    use pb::AgentCallCredentialType as Pb;
    match value {
        CredentialType::ApiKey => Pb::ApiKey,
        CredentialType::OidcBearer => Pb::OidcBearer,
        CredentialType::OidcDpop => Pb::OidcDpop,
    }
}

fn protocol(value: CallProtocol) -> pb::AgentCallProtocol {
    match value {
        CallProtocol::AgUi => pb::AgentCallProtocol::AgUi,
        CallProtocol::A2a => pb::AgentCallProtocol::A2a,
    }
}

fn entry_path(value: EntryPath) -> pb::AgentCallEntryPath {
    use pb::AgentCallEntryPath as Pb;
    match value {
        EntryPath::Interactive => Pb::Interactive,
        EntryPath::AgentCall => Pb::AgentCall,
        EntryPath::Inbox => Pb::Inbox,
    }
}

fn text(id: Option<Uuid>) -> String {
    id.map(|id| id.to_string()).unwrap_or_default()
}

/// Map a record to the event. The audit block holds `created_at` (the end of the call) and the creator (the
/// principal PRN) only.
#[must_use]
pub fn to_event(r: &AgentCallRecord) -> pb::AgentCallEvent {
    pb::AgentCallEvent {
        call_id: r.call_id.to_string(),
        audit: Some(AuditMetadata {
            created_at: Some(prost_types::Timestamp::from(r.ended_at)),
            modified_at: None,
            creator: Some(Actor { prn: r.principal_prn.clone() }),
            modifier: None,
        }),
        started_at: Some(prost_types::Timestamp::from(r.started_at)),
        org_id: text(r.org_id),
        claimed_org_id: text(r.claimed_org_id),
        principal_prn: r.principal_prn.clone(),
        credential_type: credential_type(r.credential_type).into(),
        api_key_id: r.api_key_id.clone().unwrap_or_default(),
        scope_prn: r.scope_prn.clone(),
        agent_id: r.agent_id.map(|id| id.to_string()),
        label: r.label.clone(),
        protocol: protocol(r.protocol).into(),
        route_generation: r.route_generation,
        entry_path: entry_path(r.entry_path).into(),
        agent_run_id: r.agent_run_id.map(|id| id.to_string()),
        operation: r.operation.to_owned(),
        resume: r.resume,
        approval_id: r.approval_id.clone(),
        dropped_fields: r.dropped_fields.clone(),
        dropped_fields_omitted: r.dropped_fields_omitted,
        status: u32::from(r.status),
        reason: r.reason.map_or(pb::AgentCallReason::Unspecified, reason).into(),
        stream: r.stream,
        stream_end: r.stream_end.map_or(pb::AgentCallStreamEnd::Unspecified, stream_end).into(),
        first_byte_ms: r.first_byte_ms,
        duration_ms: r.duration_ms,
        request_bytes: r.request_bytes,
        response_bytes: r.response_bytes,
        events: r.events,
        dropped_events: r.dropped_events,
        client_run_id: r.client_run_id.clone(),
        bound_thread_id: r.bound_thread_id.clone(),
        request_id: text(r.request_id),
        correlation_id: text(r.correlation_id),
        instance_id: r.instance_id.to_string(),
        sequence: r.sequence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::agent_call_log::fixtures::{full_record, limit_record};
    use prost::Message;

    /// The proto name of a value without `prefix`, in lower case.
    fn short(name: &str, prefix: &str) -> String {
        name.strip_prefix(prefix).unwrap_or_else(|| panic!("{name} has no prefix {prefix}")).to_ascii_lowercase()
    }

    fn check(pairs: Vec<(String, &str)>) {
        for (proto, domain) in &pairs {
            assert_eq!(proto, domain);
            assert_ne!(proto, "unspecified");
        }
        let distinct: std::collections::BTreeSet<&String> = pairs.iter().map(|(p, _)| p).collect();
        assert_eq!(distinct.len(), pairs.len(), "two values are equal: {pairs:?}");
    }

    #[test]
    fn each_reason_and_each_end_has_a_proto_value() {
        check(CallReason::ALL.map(|v| (short(reason(v).as_str_name(), "AGENT_CALL_REASON_"), v.as_str())).to_vec());
        check(StreamEnd::ALL.map(|v| (short(stream_end(v).as_str_name(), "AGENT_CALL_STREAM_END_"), v.as_str())).to_vec());
        check(
            CredentialType::ALL
                .map(|v| (short(credential_type(v).as_str_name(), "AGENT_CALL_CREDENTIAL_TYPE_"), v.as_str()))
                .to_vec(),
        );
        check(CallProtocol::ALL.map(|v| (short(protocol(v).as_str_name(), "AGENT_CALL_PROTOCOL_"), v.as_str())).to_vec());
        check(
            [EntryPath::Interactive, EntryPath::AgentCall, EntryPath::Inbox]
                .map(|v| (short(entry_path(v).as_str_name(), "AGENT_CALL_ENTRY_PATH_"), v.as_str()))
                .to_vec(),
        );
    }

    /// Spec § 6.2: the encoded record has a maximum size. The values are those of the M3 measurement.
    #[test]
    fn a_record_at_its_limits_is_smaller_than_8_kib() {
        let size = to_event(&limit_record()).encoded_len();
        println!("the encoded record at its limits: {size} bytes");
        assert!(size > 3000, "the fixture does not reach the limits: {size} bytes");
        assert!(size < 8192, "{size} bytes");
    }

    /// Each field of the record has a different value, so a field in the place of another field fails.
    #[test]
    fn each_field_of_the_record_goes_to_its_field_of_the_event() {
        let mut record = full_record();
        record.stream = false;
        record.response_bytes = 201;
        record.dropped_events = 2;
        let id = |last: u8| format!("0190a100-0000-7000-8000-0000000000{last:02x}");
        let time = |seconds, nanos| Some(prost_types::Timestamp { seconds, nanos });
        let principal = "prn:pgs:iam:::principal/p".to_owned();
        let want = pb::AgentCallEvent {
            call_id: id(1),
            audit: Some(AuditMetadata {
                created_at: time(1_700_000_001, 500_000_000),
                modified_at: None,
                creator: Some(Actor { prn: principal.clone() }),
                modifier: None,
            }),
            started_at: time(1_700_000_000, 0),
            org_id: id(0xa1),
            claimed_org_id: id(2),
            principal_prn: principal,
            credential_type: pb::AgentCallCredentialType::ApiKey.into(),
            api_key_id: "key-1".to_owned(),
            scope_prn: "prn:pgs:iam:::organization/o".to_owned(),
            agent_id: Some(id(3)),
            label: "weather".to_owned(),
            protocol: pb::AgentCallProtocol::AgUi.into(),
            route_generation: Some(7),
            entry_path: pb::AgentCallEntryPath::Interactive.into(),
            agent_run_id: Some(id(4)),
            operation: "run".to_owned(),
            resume: true,
            approval_id: Some("approval-1".to_owned()),
            dropped_fields: vec!["a".to_owned(), "b.c".to_owned()],
            dropped_fields_omitted: 1,
            status: 200,
            reason: pb::AgentCallReason::NoRight.into(),
            stream: false,
            stream_end: pb::AgentCallStreamEnd::Completed.into(),
            first_byte_ms: Some(12),
            duration_ms: 1500,
            request_bytes: Some(100),
            response_bytes: 201,
            events: 5,
            dropped_events: 2,
            client_run_id: "r1".to_owned(),
            bound_thread_id: "thread-1".to_owned(),
            request_id: id(5),
            correlation_id: id(6),
            instance_id: id(7),
            sequence: 3,
        };
        assert_eq!(to_event(&record), want);
    }

    #[test]
    fn an_absent_value_is_absent_on_the_wire() {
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
        let event = pb::AgentCallEvent::decode(to_event(&record).encode_to_vec().as_slice()).expect("the event decodes");
        assert_eq!((event.org_id.as_str(), event.claimed_org_id.as_str(), event.api_key_id.as_str()), ("", "", ""));
        assert_eq!((event.agent_id, event.agent_run_id, event.approval_id), (None, None, None));
        assert_eq!((event.route_generation, event.first_byte_ms, event.request_bytes), (None, None, None));
        assert_eq!((event.reason, event.stream_end), (0, 0));
        assert_eq!((event.request_id.as_str(), event.correlation_id.as_str()), ("", ""));
    }

    #[test]
    fn the_audit_metadata_names_the_principal_and_the_end() {
        let record = full_record();
        let event = to_event(&record);
        let audit = event.audit.expect("the audit block");
        assert_eq!(audit.created_at, Some(prost_types::Timestamp::from(record.ended_at)));
        assert_eq!(audit.creator.map(|a| a.prn), Some(record.principal_prn.clone()));
        assert_eq!((audit.modified_at, audit.modifier), (None, None));
        assert_eq!(event.started_at, Some(prost_types::Timestamp::from(record.started_at)));
    }
}
