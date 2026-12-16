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

use crate::deferral::ArgsHash;
use crate::ids::{AgentId, CallId, DeferralId, InboxId, OutboxMessageId, PendingCallId, PrincipalId, RunId, ThreadId};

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
    /// The approval request of one deferred tool call.
    ApprovalRequest(Box<ApprovalRequestPayload>),
}

/// The approval request of one deferred tool call. The fields are those of the proto message
/// `ApprovalRequest`, plus the inbox PRN and the agent, so the dispatcher reads the payload only.
/// It holds no raw argument: `display_args` is the redacted copy.
///
/// It holds the token and the approval URL, which are a bearer link. So `Debug` does not show
/// them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequestPayload {
    #[serde(with = "text_form")]
    pub pending_call: PendingCallId,
    #[serde(with = "text_form")]
    pub deferral_id: DeferralId,
    #[serde(with = "text_form")]
    pub call_id: CallId,
    pub tool: String,
    pub prompt: String,
    pub display_args: String,
    pub display_truncated: bool,
    #[serde(with = "text_form")]
    pub args_hash: ArgsHash,
    #[serde(with = "text_form")]
    pub expires_at: Timestamp,
    pub approval_url: String,
    pub token: String,
    pub inbox_prn: String,
    #[serde(with = "text_form")]
    pub agent_id: AgentId,
    pub agent_name: String,
}

impl fmt::Debug for ApprovalRequestPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRequestPayload")
            .field("pending_call", &self.pending_call)
            .field("deferral_id", &self.deferral_id)
            .field("call_id", &self.call_id)
            .field("tool", &self.tool)
            .field("prompt", &self.prompt)
            .field("display_args", &self.display_args)
            .field("display_truncated", &self.display_truncated)
            .field("args_hash", &self.args_hash)
            .field("expires_at", &self.expires_at)
            .field("approval_url", &"<redacted>")
            .field("token", &"<redacted>")
            .field("inbox_prn", &self.inbox_prn)
            .field("agent_id", &self.agent_id)
            .field("agent_name", &self.agent_name)
            .finish()
    }
}

/// The text form of a typed field of [`OutboxPayload`]. The core types have no serde form of
/// their own, so each field names its text here.
mod text_form {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::deferral::ArgsHash;
    use crate::ids::{AgentId, CallId, DeferralId, PendingCallId};

    /// A value with one text form.
    pub(super) trait TextForm: Sized {
        fn to_text(&self) -> String;
        fn from_text(s: &str) -> Option<Self>;
    }

    impl TextForm for PendingCallId {
        fn to_text(&self) -> String {
            self.uuid().as_hyphenated().to_string()
        }
        fn from_text(s: &str) -> Option<Self> {
            Self::parse(s).ok()
        }
    }

    impl TextForm for DeferralId {
        fn to_text(&self) -> String {
            self.as_str().to_owned()
        }
        fn from_text(s: &str) -> Option<Self> {
            Self::parse(s).ok()
        }
    }

    impl TextForm for CallId {
        fn to_text(&self) -> String {
            self.as_str().to_owned()
        }
        fn from_text(s: &str) -> Option<Self> {
            Self::parse(s).ok()
        }
    }

    impl TextForm for ArgsHash {
        fn to_text(&self) -> String {
            self.to_hex()
        }
        fn from_text(s: &str) -> Option<Self> {
            Self::from_hex(s)
        }
    }

    impl TextForm for Timestamp {
        fn to_text(&self) -> String {
            self.to_string()
        }
        fn from_text(s: &str) -> Option<Self> {
            s.parse().ok()
        }
    }

    impl TextForm for AgentId {
        fn to_text(&self) -> String {
            self.as_prn().canonical()
        }
        fn from_text(s: &str) -> Option<Self> {
            Self::parse(s).ok()
        }
    }

    pub(super) fn serialize<T: TextForm, S: Serializer>(value: &T, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&value.to_text())
    }

    pub(super) fn deserialize<'de, T: TextForm, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
        let text = String::deserialize(d)?;
        T::from_text(&text).ok_or_else(|| D::Error::custom("a field of the approval request has no valid text form"))
    }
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
///
/// The body and the payload of an approval request hold the token and the approval URL, which
/// are a bearer link. So `Debug` shows neither, and the type has no `PartialEq`: an `assert_eq!`
/// failure would print both sides.
#[derive(Clone)]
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
    /// The `payload` column of the message: the JSON form of [`OutboxPayload`].
    pub payload: serde_json::Value,
    pub created_at: Timestamp,
}

impl fmt::Debug for ClaimedItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaimedItem")
            .field("delivery", &self.delivery)
            .field("message", &self.message)
            .field("seq", &self.seq)
            .field("kind", &self.kind)
            .field("inbox", &self.inbox)
            .field("agent", &self.agent)
            .field("agent_name", &self.agent_name)
            .field("thread", &self.thread)
            .field("run", &self.run)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .field("payload", &"<redacted>")
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// One send: a head delivery, with its digest items when it is a digest. Its items hold bearer
/// links, so it has no `PartialEq` (see [`ClaimedItem`]).
#[derive(Debug, Clone)]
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
    /// The approval rows in the state `open`.
    pub approvals_open: u64,
    /// The age in seconds of the oldest open approval row, by the database clock. It is 0 when no
    /// row is open.
    pub approvals_oldest_open_secs: f64,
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

    fn approval_request() -> OutboxPayload {
        OutboxPayload::ApprovalRequest(Box::new(ApprovalRequestPayload {
            pending_call: PendingCallId::from_uuid(Uuid::from_u128(7)),
            deferral_id: DeferralId::parse("def-1").unwrap(),
            call_id: CallId::parse("call_1").unwrap(),
            tool: "send_mail".into(),
            prompt: "p".into(),
            display_args: "{\"to\":\"x\"}".into(),
            display_truncated: false,
            args_hash: ArgsHash::from_bytes([0xab; 32]),
            expires_at: "2026-12-18T10:00:01Z".parse().unwrap(),
            approval_url: "https://x.test/a/v1.t.m".into(),
            token: "v1.t.m".into(),
            inbox_prn: "prn:pgs:agents::org:inbox/i".into(),
            agent_id: AgentId::new(Uuid::from_u128(1), Uuid::from_u128(3)),
            agent_name: "Helper".into(),
        }))
    }

    #[test]
    fn the_debug_output_of_an_approval_request_holds_no_token_and_no_url() {
        let text = format!("{:?}", approval_request());
        assert!(!text.contains("v1.t.m"), "{text}");
        assert!(!text.contains("x.test"), "{text}");
        assert!(text.contains("send_mail") && text.contains("def-1"), "{text}");
    }

    #[test]
    fn the_debug_output_of_a_claimed_item_holds_no_payload_and_no_body() {
        let org = Uuid::from_u128(1);
        let item = ClaimedItem {
            delivery: Uuid::from_u128(2),
            message: OutboxMessageId::from_uuid(Uuid::from_u128(3)),
            seq: 1,
            kind: OutboxKind::ApprovalRequest,
            inbox: InboxId::new(org, Uuid::from_u128(4)),
            agent: AgentId::new(org, Uuid::from_u128(5)),
            agent_name: "Helper".into(),
            thread: ThreadId::from_uuid(Uuid::from_u128(6)),
            run: RunId::new(org, Uuid::from_u128(7)),
            subject: Some("Approval needed: Helper wants to run send_mail".into()),
            body: "open this link:\nhttps://x.test/a/v1.t.m\n".into(),
            payload: serde_json::to_value(approval_request()).unwrap(),
            created_at: "2026-12-15T10:00:00Z".parse().unwrap(),
        };
        let send = ClaimedSend {
            head: Uuid::from_u128(2),
            attempts: 1,
            claim_seq: 1,
            digest_id: None,
            channel: test_snapshot(),
            items: vec![item],
        };
        let text = format!("{send:?}");
        assert!(!text.contains("v1.t.m"), "{text}");
        assert!(!text.contains("x.test/a"), "{text}");
        assert!(!text.contains("to\\\":"), "the display args show: {text}");
        assert!(text.contains("ApprovalRequest") && text.contains("Approval needed"), "{text}");
    }

    #[test]
    fn the_approval_request_wire_form() {
        let value = serde_json::to_value(approval_request()).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "approval_request",
                "pending_call": "00000000-0000-0000-0000-000000000007",
                "deferral_id": "def-1",
                "call_id": "call_1",
                "tool": "send_mail",
                "prompt": "p",
                "display_args": "{\"to\":\"x\"}",
                "display_truncated": false,
                "args_hash": "ab".repeat(32),
                "expires_at": "2026-12-18T10:00:01Z",
                "approval_url": "https://x.test/a/v1.t.m",
                "token": "v1.t.m",
                "inbox_prn": "prn:pgs:agents::org:inbox/i",
                "agent_id": AgentId::new(Uuid::from_u128(1), Uuid::from_u128(3)).as_prn().canonical(),
                "agent_name": "Helper",
            })
        );
        assert_eq!(serde_json::from_value::<OutboxPayload>(value.clone()).unwrap(), approval_request());
        let mut bad = value;
        bad["args_hash"] = serde_json::json!("AB");
        assert!(serde_json::from_value::<OutboxPayload>(bad).is_err());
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
