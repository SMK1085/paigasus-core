// SPDX-License-Identifier: Apache-2.0

//! The record of one call to an external agent (SMA-1044) and the port that takes it. The record
//! holds no content of the call.

use std::time::SystemTime;

use uuid::Uuid;

use crate::domain::agent_routes::EntryPath;

/// Why a call got no stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallReason {
    NoOrg,
    RateLimit,
    StreamCap,
    RegistryUnavailable,
    IamUnavailable,
    IamRateLimit,
    CallerRefused,
    OrgRefused,
    NoRoute,
    Protocol,
    EntryPath,
    NoRight,
    BodyTooLarge,
    InputRefused,
    CredentialUnavailable,
    AddressRefused,
    Connect,
    Timeout,
    Redirect,
    UpstreamStatus,
    NotSse,
    CredentialRefused,
    ClientClosed,
    Internal,
    Unclassified,
}

impl CallReason {
    pub const ALL: [Self; 25] = [
        Self::NoOrg,
        Self::RateLimit,
        Self::StreamCap,
        Self::RegistryUnavailable,
        Self::IamUnavailable,
        Self::IamRateLimit,
        Self::CallerRefused,
        Self::OrgRefused,
        Self::NoRoute,
        Self::Protocol,
        Self::EntryPath,
        Self::NoRight,
        Self::BodyTooLarge,
        Self::InputRefused,
        Self::CredentialUnavailable,
        Self::AddressRefused,
        Self::Connect,
        Self::Timeout,
        Self::Redirect,
        Self::UpstreamStatus,
        Self::NotSse,
        Self::CredentialRefused,
        Self::ClientClosed,
        Self::Internal,
        Self::Unclassified,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoOrg => "no_org",
            Self::RateLimit => "rate_limit",
            Self::StreamCap => "stream_cap",
            Self::RegistryUnavailable => "registry_unavailable",
            Self::IamUnavailable => "iam_unavailable",
            Self::IamRateLimit => "iam_rate_limit",
            Self::CallerRefused => "caller_refused",
            Self::OrgRefused => "org_refused",
            Self::NoRoute => "no_route",
            Self::Protocol => "protocol",
            Self::EntryPath => "entry_path",
            Self::NoRight => "no_right",
            Self::BodyTooLarge => "body_too_large",
            Self::InputRefused => "input_refused",
            Self::CredentialUnavailable => "credential_unavailable",
            Self::AddressRefused => "address_refused",
            Self::Connect => "connect",
            Self::Timeout => "timeout",
            Self::Redirect => "redirect",
            Self::UpstreamStatus => "upstream_status",
            Self::NotSse => "not_sse",
            Self::CredentialRefused => "credential_refused",
            Self::ClientClosed => "client_closed",
            Self::Internal => "internal",
            Self::Unclassified => "unclassified",
        }
    }
}

/// How a started stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEnd {
    Completed,
    AgentError,
    StreamLimit,
    IdleLimit,
    EventRefused,
    Broken,
    RouteChanged,
    RegistryUnavailable,
    ClientClosed,
}

impl StreamEnd {
    pub const ALL: [Self; 9] = [
        Self::Completed,
        Self::AgentError,
        Self::StreamLimit,
        Self::IdleLimit,
        Self::EventRefused,
        Self::Broken,
        Self::RouteChanged,
        Self::RegistryUnavailable,
        Self::ClientClosed,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::AgentError => "agent_error",
            Self::StreamLimit => "stream_limit",
            Self::IdleLimit => "idle_limit",
            Self::EventRefused => "event_refused",
            Self::Broken => "broken",
            Self::RouteChanged => "route_changed",
            Self::RegistryUnavailable => "registry_unavailable",
            Self::ClientClosed => "client_closed",
        }
    }
}

/// The type of the credential of the caller. The record never holds the credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialType {
    ApiKey,
    OidcBearer,
    OidcDpop,
}

impl CredentialType {
    pub const ALL: [Self; 3] = [Self::ApiKey, Self::OidcBearer, Self::OidcDpop];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::OidcBearer => "oidc_bearer",
            Self::OidcDpop => "oidc_dpop",
        }
    }
}

/// The protocol of the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallProtocol {
    AgUi,
    A2a,
}

impl CallProtocol {
    pub const ALL: [Self; 2] = [Self::AgUi, Self::A2a];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgUi => "ag_ui",
            Self::A2a => "a2a",
        }
    }
}

/// One call, as spec SMA-1044 § 6.2 defines it. The fields have the order of `AgentCallEvent`.
/// `org_id` and `claimed_org_id` are never both present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCallRecord {
    pub call_id: Uuid,
    /// `audit.created_at` of the event.
    pub ended_at: SystemTime,
    pub started_at: SystemTime,
    /// Only a confirmed org.
    pub org_id: Option<Uuid>,
    /// The org that the caller named, when nothing confirmed it.
    pub claimed_org_id: Option<Uuid>,
    pub principal_prn: String,
    pub credential_type: CredentialType,
    pub api_key_id: Option<String>,
    pub scope_prn: String,
    pub agent_id: Option<Uuid>,
    /// The label of the registry, or a text of the caller that passed [`caller_label`], or empty.
    pub label: String,
    pub protocol: CallProtocol,
    pub route_generation: Option<i64>,
    pub entry_path: EntryPath,
    pub agent_run_id: Option<Uuid>,
    pub operation: &'static str,
    pub resume: bool,
    pub approval_id: Option<String>,
    pub dropped_fields: Vec<String>,
    pub dropped_fields_omitted: u32,
    /// 0 when the client closed the connection before an answer.
    pub status: u16,
    pub reason: Option<CallReason>,
    pub stream: bool,
    pub stream_end: Option<StreamEnd>,
    pub first_byte_ms: Option<u64>,
    pub duration_ms: u64,
    pub request_bytes: Option<u64>,
    pub response_bytes: u64,
    pub events: u64,
    pub dropped_events: u64,
    pub client_run_id: String,
    pub bound_thread_id: String,
    pub request_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub instance_id: Uuid,
    pub sequence: u64,
}

/// Where the call records go.
pub trait AgentCallLog: Send + Sync {
    /// Take one record. It never blocks and never fails.
    fn record(&self, record: AgentCallRecord);
}

/// `text` with no control character, and with no character that changes how a person sees a line.
#[must_use]
pub fn without_control(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

/// The most bytes of a label that the caller gives.
pub(crate) const MAX_LABEL_BYTES: usize = 64;

/// A label that the registry did not confirm stays only when it matches `[A-Za-z0-9_-]{1,64}`.
#[must_use]
pub fn caller_label(text: &str) -> Option<&str> {
    let ok = (1..=MAX_LABEL_BYTES).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ok.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_go() {
        let removed = ['\n', '\u{7f}', '\u{85}', '\u{2028}', '\u{2029}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}'];
        for c in removed {
            assert_eq!(without_control(&format!("a{c}b")), "ab", "U+{:04X}", u32::from(c));
        }
        // The neighbors of each range, and the characters that a log format can read in a wrong way.
        let kept = ['\u{2027}', '\u{202f}', '\u{200d}', '\u{2010}', '\u{2065}', '\u{206a}', '"', '\\', ' ', '=', 'é'];
        for c in kept {
            let text = format!("a{c}b");
            assert_eq!(without_control(&text), text, "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn a_label_of_the_caller_needs_the_pattern() {
        let long = "a".repeat(64);
        for label in ["a", long.as_str(), "A_b-9"] {
            assert_eq!(caller_label(label), Some(label));
        }
        let too_long = "a".repeat(65);
        for label in ["", too_long.as_str(), "a b", "a.b", "é"] {
            assert_eq!(caller_label(label), None, "{label:?}");
        }
    }

    #[test]
    fn each_enum_has_each_value_in_all() {
        fn distinct(names: Vec<&str>, count: usize) {
            assert_eq!(names.len(), count, "{names:?}");
            assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), count, "{names:?}");
        }
        distinct(CallReason::ALL.map(CallReason::as_str).to_vec(), 25);
        distinct(StreamEnd::ALL.map(StreamEnd::as_str).to_vec(), 9);
        distinct(CredentialType::ALL.map(CredentialType::as_str).to_vec(), 3);
        distinct(CallProtocol::ALL.map(CallProtocol::as_str).to_vec(), 2);
    }
}
