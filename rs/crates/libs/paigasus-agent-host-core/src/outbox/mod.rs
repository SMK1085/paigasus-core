// SPDX-License-Identifier: Apache-2.0

//! Outbox domain types and the dispatcher ports.

pub use paigasus_net_guard::address;
pub mod pacing;
mod ports;
pub mod recent;
mod retry;
pub mod secrets;
pub mod settings;
pub mod workspace;

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};

pub use ports::{Channel, DeliveryQueue};
pub use retry::{BACKOFF_CAP, backoff};
pub use secrets::{SecretError, WebhookSecrets};
pub use settings::{ChannelRecord, ChannelWrite, DeadDelivery, DeliverySettings, DeliveryStore, DeliveryView, PutChannelOutcome, QuietHours, RedriveOutcome, SealedSecret};

/// The payload of an outbox message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutboxPayload {
    Message {
        subject: Option<String>,
        body: String,
    },
    /// A placeholder for SMA-795 (spec 5.13).
    ApprovalRequest {},
}

/// The event type of a digest: the held messages of one lane in one send (spec 5.6).
pub const DIGEST_EVENT_TYPE: &str = "agents.outbox.digest";

/// The kind of an outbox message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutboxKind {
    Message,
    ApprovalRequest,
}

impl OutboxKind {
    pub fn as_str(self) -> &'static str {
        match self {
            OutboxKind::Message => "message",
            OutboxKind::ApprovalRequest => "approval_request",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "message" => Some(OutboxKind::Message),
            "approval_request" => Some(OutboxKind::ApprovalRequest),
            _ => None,
        }
    }
    /// An approval request skips the pacing rules.
    pub fn pacing_exempt(self) -> bool {
        matches!(self, OutboxKind::ApprovalRequest)
    }
    /// The event type of the webhook body.
    pub fn event_type(self) -> &'static str {
        match self {
            OutboxKind::Message => "agents.outbox.message",
            OutboxKind::ApprovalRequest => "agents.outbox.approval_request",
        }
    }
}

/// A message that a run queues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMessage {
    pub id: OutboxMessageId,
    pub subject: Option<String>,
    pub body: String,
    pub queued_at: Timestamp,
}

/// The kind of a delivery channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelKind {
    Webhook,
    Email,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelKind::Webhook => "webhook",
            ChannelKind::Email => "email",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "webhook" => Some(ChannelKind::Webhook),
            "email" => Some(ChannelKind::Email),
            _ => None,
        }
    }
}

/// The state of a delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryState {
    Pending,
    Sending,
    Sent,
    Dead,
    Digested,
}

impl DeliveryState {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryState::Pending => "pending",
            DeliveryState::Sending => "sending",
            DeliveryState::Sent => "sent",
            DeliveryState::Dead => "dead",
            DeliveryState::Digested => "digested",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(DeliveryState::Pending),
            "sending" => Some(DeliveryState::Sending),
            "sent" => Some(DeliveryState::Sent),
            "dead" => Some(DeliveryState::Dead),
            "digested" => Some(DeliveryState::Digested),
            _ => None,
        }
    }
    /// A final state never changes again.
    pub fn is_final(self) -> bool {
        matches!(self, DeliveryState::Sent | DeliveryState::Dead | DeliveryState::Digested)
    }
}

/// An open webhook signing secret. It never prints its bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookSecret(Vec<u8>);

impl WebhookSecret {
    pub fn new(bytes: Vec<u8>) -> Self {
        WebhookSecret(bytes)
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebhookSecret(..)")
    }
}

/// A channel as the dispatcher reads it. The secrets are sealed bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct ChannelSnapshot {
    pub id: Uuid,
    pub kind: ChannelKind,
    pub target: String,
    pub org: Uuid,
    pub principal: PrincipalId,
    pub secret: Option<Vec<u8>>,
    pub previous_secret: Option<Vec<u8>>,
}

impl fmt::Debug for ChannelSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = match self.kind {
            ChannelKind::Webhook => address::redact_url(&self.target),
            ChannelKind::Email => self.target.clone(),
        };
        let mark = |o: &Option<Vec<u8>>| if o.is_some() { "Some(..)" } else { "None" };
        write!(
            f,
            "ChannelSnapshot {{ id: {:?}, kind: {:?}, target: {:?}, org: {:?}, principal: {:?}, secret: {}, previous_secret: {} }}",
            self.id,
            self.kind,
            target,
            self.org,
            self.principal,
            mark(&self.secret),
            mark(&self.previous_secret)
        )
    }
}

/// One message in a claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedItem {
    pub delivery: Uuid,
    pub message: OutboxMessageId,
    pub seq: i64,
    pub kind: OutboxKind,
    pub inbox: InboxId,
    pub agent: AgentId,
    pub agent_name: String,
    pub thread: ThreadId,
    pub run: RunId,
    pub subject: Option<String>,
    pub body: String,
    pub created_at: Timestamp,
}

/// One send: a head delivery, with its digest items when it is a digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedSend {
    pub head: Uuid,
    /// The attempt count after this claim. It sets the back-off. A redrive resets it.
    pub attempts: i32,
    /// The claim token. Every claim of the delivery gets a higher one, and a redrive does not
    /// reset it. The record of this claim is guarded on it.
    pub claim_seq: i64,
    pub digest_id: Option<Uuid>,
    pub channel: ChannelSnapshot,
    pub items: Vec<ClaimedItem>,
}

/// Why a channel faulted. The text is the metric label `reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultReason {
    Auth,
    Target,
    Secret,
    Tls,
    Connect,
    Redirect,
}

impl FaultReason {
    pub fn as_str(self) -> &'static str {
        match self {
            FaultReason::Auth => "auth",
            FaultReason::Target => "target",
            FaultReason::Secret => "secret",
            FaultReason::Tls => "tls",
            FaultReason::Connect => "connect",
            FaultReason::Redirect => "redirect",
        }
    }
}

/// The result of one send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendResult {
    Sent { provider_id: Option<String> },
    Transient(String),
    Permanent(String),
    ChannelFault { reason: FaultReason, host_wide: bool, detail: String },
}

/// A claim request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRequest {
    pub kinds: Vec<ChannelKind>,
    pub busy: Vec<Uuid>,
}

/// The outcome of `record`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    Applied,
    Superseded,
}

/// The result of a housekeeping pass.
#[derive(Debug, Clone, PartialEq)]
pub struct Housekept {
    pub expired: u64,
    pub deleted: u64,
    pub oldest_pending_secs: Vec<(ChannelKind, f64)>,
    pub dead: u64,
    /// Every delivery that the age rule made `dead` since the last housekeeping pass, per channel
    /// kind: the expiries of this pass and the claim-time expiries in between. A kind with no
    /// expiry is left out. The dispatcher counts these as `dead` deliveries.
    pub expired_by_kind: Vec<(ChannelKind, u64)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_snapshot() -> ChannelSnapshot {
        ChannelSnapshot {
            id: Uuid::nil(),
            kind: ChannelKind::Webhook,
            target: "https://example.test/hook".into(),
            org: Uuid::nil(),
            principal: PrincipalId::from_uuid(Uuid::nil()),
            secret: None,
            previous_secret: None,
        }
    }

    #[test]
    fn a_message_is_never_pacing_exempt() {
        assert!(!OutboxKind::Message.pacing_exempt());
        assert!(OutboxKind::ApprovalRequest.pacing_exempt());
    }

    #[test]
    fn final_states() {
        for (s, f) in [
            (DeliveryState::Pending, false),
            (DeliveryState::Sending, false),
            (DeliveryState::Sent, true),
            (DeliveryState::Dead, true),
            (DeliveryState::Digested, true),
        ] {
            assert_eq!(s.is_final(), f);
            assert_eq!(DeliveryState::parse(s.as_str()), Some(s));
        }
    }

    #[test]
    fn secrets_are_redacted_in_debug() {
        assert_eq!(format!("{:?}", WebhookSecret(vec![1, 2, 3])), "WebhookSecret(..)");
        let snap = ChannelSnapshot {
            secret: Some(vec![0xAB; 40]),
            previous_secret: Some(vec![0xCD; 40]),
            ..test_snapshot()
        };
        let text = format!("{snap:?}");
        assert!(text.contains("secret: Some(..)"));
        assert!(text.contains("previous_secret: Some(..)"));
        assert!(!text.contains("171") && !text.contains("205"));
    }

    #[test]
    fn a_webhook_target_is_redacted_in_debug() {
        let snap = ChannelSnapshot {
            target: "https://user:pw@hooks.example.test:8443/a/tok123?key=sek#f".into(),
            ..test_snapshot()
        };
        let text = format!("{snap:?}");
        assert!(text.contains(r#"target: "https://hooks.example.test:8443""#), "{text}");
        for leak in ["tok123", "key=sek", "user", "pw@", "/a/"] {
            assert!(!text.contains(leak), "{leak} leaked: {text}");
        }
        let email = ChannelSnapshot {
            kind: ChannelKind::Email,
            target: "a@b.test".into(),
            ..test_snapshot()
        };
        assert!(format!("{email:?}").contains("a@b.test"));
    }

    #[test]
    fn the_payload_wire_form() {
        let p = OutboxPayload::Message {
            subject: Some("s".into()),
            body: "b".into(),
        };
        assert_eq!(serde_json::to_value(&p).unwrap(), serde_json::json!({"kind": "message", "subject": "s", "body": "b"}));
    }

    #[test]
    fn kinds_round_trip() {
        for k in [OutboxKind::Message, OutboxKind::ApprovalRequest] {
            assert_eq!(OutboxKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(OutboxKind::Message.event_type(), "agents.outbox.message");
        assert_eq!(OutboxKind::ApprovalRequest.event_type(), "agents.outbox.approval_request");
        for k in [ChannelKind::Webhook, ChannelKind::Email] {
            assert_eq!(ChannelKind::parse(k.as_str()), Some(k));
        }
    }
}
