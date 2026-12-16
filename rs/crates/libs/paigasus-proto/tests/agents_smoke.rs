// SPDX-License-Identifier: Apache-2.0
use paigasus_proto::paigasus::agents::v1::OutboxMessage;

#[test]
fn outbox_message_carries_the_webhook_fields() {
    let msg = OutboxMessage {
        subject: "Report".into(),
        body: "done".into(),
        inbox_prn: "prn:pgs:agents::<org>:inbox/<id>".into(),
        agent_id: "agent-1".into(),
        created_at: None,
        items: Vec::new(),
    };
    assert_eq!(msg.subject, "Report");
    assert_eq!(msg.body, "done");
    assert_eq!(msg.inbox_prn, "prn:pgs:agents::<org>:inbox/<id>");
}

#[test]
fn outbox_message_json_names() {
    use paigasus_proto::paigasus::agents::v1::FILE_DESCRIPTOR_SET;
    use prost::Message;
    use prost_types::FileDescriptorSet;

    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    let file = set.file.iter().find(|f| f.package() == "paigasus.agents.v1").expect("the agents file is in the set");
    let message = file.message_type.iter().find(|m| m.name() == "OutboxMessage").expect("OutboxMessage is in the file");
    let names: Vec<&str> = message.field.iter().map(|f| f.json_name()).collect();
    assert_eq!(names, ["subject", "body", "inboxPrn", "agentId", "createdAt", "items"]);
    let reserved: Vec<(i32, i32)> = message.reserved_range.iter().map(|r| (r.start(), r.end())).collect();
    assert_eq!(reserved, [(1, 2), (2, 3)]);
    assert_eq!(message.reserved_name, ["run_prn", "text"]);
}

#[test]
fn timer_fired_json_names() {
    use paigasus_proto::paigasus::agents::v1::FILE_DESCRIPTOR_SET;
    use prost::Message;
    use prost_types::FileDescriptorSet;

    let set = FileDescriptorSet::decode(FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    let file = set.file.iter().find(|f| f.package() == "paigasus.agents.v1").expect("the agents file is in the set");
    let message = file.message_type.iter().find(|m| m.name() == "TimerFired").expect("TimerFired is in the file");
    let names: Vec<&str> = message.field.iter().map(|f| f.json_name()).collect();
    assert_eq!(names, ["timerId", "kind", "origin", "fireAt", "note", "cron", "tz", "deferralId"]);

    let values = |name: &str| -> Vec<(String, i32)> {
        file.enum_type
            .iter()
            .find(|e| e.name() == name)
            .unwrap_or_else(|| panic!("{name} is in the file"))
            .value
            .iter()
            .map(|v| (v.name().to_string(), v.number()))
            .collect()
    };
    assert_eq!(
        values("TimerKind"),
        [
            ("TIMER_KIND_UNSPECIFIED".to_string(), 0),
            ("TIMER_KIND_FOLLOW_UP".to_string(), 1),
            ("TIMER_KIND_SCHEDULE".to_string(), 2),
        ]
    );
    assert_eq!(
        values("TimerOrigin"),
        [
            ("TIMER_ORIGIN_UNSPECIFIED".to_string(), 0),
            ("TIMER_ORIGIN_AGENT".to_string(), 1),
            ("TIMER_ORIGIN_SYSTEM".to_string(), 2),
        ]
    );
}

#[test]
fn credential_secret_debug_is_redacted() {
    use paigasus_proto::paigasus::agents::v1::{CreateCredentialRequest, CredentialSecret, ReplaceCredentialSecretRequest};
    use prost::bytes::Bytes;

    let secret = CredentialSecret {
        value: Bytes::from_static(b"s3cr3t-s3cr3t-s3cr3t"),
        client_secret: Bytes::from_static(b"s3cr3t-s3cr3t-s3cr3t"),
    };
    let create = CreateCredentialRequest {
        secret: Some(secret.clone()),
        ..Default::default()
    };
    let replace = ReplaceCredentialSecretRequest {
        secret: Some(secret.clone()),
        ..Default::default()
    };
    for text in [
        format!("{secret:?}"),
        format!("{secret:#?}"),
        format!("{create:?}"),
        format!("{create:#?}"),
        format!("{replace:?}"),
        format!("{replace:#?}"),
    ] {
        assert!(text.contains("[REDACTED]"), "no redaction marker in {text}");
        assert!(!text.contains("s3cr3t"), "the text form leaks: {text}");
        assert!(!text.contains("115, 51"), "the byte-list form leaks: {text}");
        // The base64 form of the secret starts with this text.
        assert!(!text.contains("czNjcjN0"), "the base64 form leaks: {text}");
    }
}

#[test]
fn every_new_reason_round_trips() {
    use paigasus_proto::paigasus::common::v1::ErrorReason;

    let cases = [
        ("credential-conflict", ErrorReason::CredentialConflict),
        ("credential-limit-reached", ErrorReason::CredentialLimitReached),
        ("invalid-credential-field", ErrorReason::InvalidCredentialField),
        ("credential-changed", ErrorReason::CredentialChanged),
        ("vault-unavailable", ErrorReason::VaultUnavailable),
        ("approval-not-found", ErrorReason::ApprovalNotFound),
        ("approval-forbidden", ErrorReason::ApprovalForbidden),
        ("approval-expired", ErrorReason::ApprovalExpired),
        ("approval-closed", ErrorReason::ApprovalClosed),
    ];
    for (wire, reason) in cases {
        assert_eq!(ErrorReason::from_wire_reason(wire), Some(reason), "{wire}");
        assert_eq!(reason.as_wire_reason().as_deref(), Some(wire));
    }
}
