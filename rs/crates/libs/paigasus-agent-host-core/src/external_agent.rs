// SPDX-License-Identifier: Apache-2.0

//! The core types of the external agent registry (SMA-1039). An external agent runs outside the
//! platform, and the gateway calls it at its URL. The port is
//! [`ExternalAgentRegistry`](crate::ports::ExternalAgentRegistry).

use std::time::Duration;

use jiff::Timestamp;
use uuid::Uuid;

use crate::framework::FrameworkDetection;
use crate::ids::{AgentId, PrincipalId};

/// The protocol that an external agent serves at its URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAgentProtocol {
    AgUi,
}

impl ExternalAgentProtocol {
    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgUi => "ag_ui",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        (raw == Self::AgUi.as_str()).then_some(Self::AgUi)
    }

    /// Does the protocol know `version`? AG-UI has no version, so only the empty text is valid.
    #[must_use]
    pub fn accepts_version(self, version: &str) -> bool {
        match self {
            Self::AgUi => version.is_empty(),
        }
    }
}

/// How a run of an agent starts. The order of the variants is the order of a stored set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntryPath {
    /// A live call through the gateway.
    Interactive,
    /// A call of a different agent.
    AgentCall,
    /// An event of an inbox.
    Inbox,
}

impl EntryPath {
    /// Every entry path.
    pub const ALL: [Self; 3] = [Self::Interactive, Self::AgentCall, Self::Inbox];

    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::AgentCall => "agent_call",
            Self::Inbox => "inbox",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == raw)
    }
}

/// The values of an external agent that an admin can change. The label is not here: it never
/// changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAgentFields {
    pub description: String,
    /// The full endpoint of the protocol, in its parsed form.
    pub url: String,
    pub protocol: ExternalAgentProtocol,
    pub protocol_version: String,
    pub enabled: bool,
    /// Sorted, with no repeat. An empty set permits no call.
    pub entry_paths: Vec<EntryPath>,
    pub allow_system_messages: bool,
    pub health_path: Option<String>,
}

/// A change of an external agent. `None` keeps the stored value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalAgentPatch {
    pub description: Option<String>,
    pub url: Option<String>,
    pub protocol: Option<ExternalAgentProtocol>,
    pub protocol_version: Option<String>,
    pub enabled: Option<bool>,
    pub entry_paths: Option<Vec<EntryPath>>,
    pub allow_system_messages: Option<bool>,
    /// `Some(None)` clears the path.
    pub health_path: Option<Option<String>>,
}

impl ExternalAgentPatch {
    /// The stored values with this patch on top.
    #[must_use]
    pub fn apply_to(self, stored: &ExternalAgentFields) -> ExternalAgentFields {
        let stored = stored.clone();
        ExternalAgentFields {
            description: self.description.unwrap_or(stored.description),
            url: self.url.unwrap_or(stored.url),
            protocol: self.protocol.unwrap_or(stored.protocol),
            protocol_version: self.protocol_version.unwrap_or(stored.protocol_version),
            enabled: self.enabled.unwrap_or(stored.enabled),
            entry_paths: self.entry_paths.unwrap_or(stored.entry_paths),
            allow_system_messages: self.allow_system_messages.unwrap_or(stored.allow_system_messages),
            health_path: self.health_path.unwrap_or(stored.health_path),
        }
    }
}

/// What differs between two versions of an external agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldsDiff {
    /// The names of the changed fields, sorted.
    pub changed: Vec<&'static str>,
    /// True when a change has an effect on the route, so `route_generation` increases.
    pub route: bool,
}

impl ExternalAgentFields {
    /// Compare the stored values with the new values.
    #[must_use]
    pub fn diff(&self, new: &Self) -> FieldsDiff {
        // The rows are in the order of the names. The last value says if the field is a part of the route.
        let rows = [
            ("allow_system_messages", self.allow_system_messages != new.allow_system_messages, true),
            ("description", self.description != new.description, false),
            ("enabled", self.enabled != new.enabled, true),
            ("entry_paths", self.entry_paths != new.entry_paths, true),
            ("health_path", self.health_path != new.health_path, false),
            ("protocol", self.protocol != new.protocol, true),
            ("protocol_version", self.protocol_version != new.protocol_version, true),
            ("url", self.url != new.url, true),
        ];
        FieldsDiff {
            changed: rows.iter().filter(|(_, changed, _)| *changed).map(|(name, _, _)| *name).collect(),
            route: rows.iter().any(|(_, changed, route)| *changed && *route),
        }
    }
}

/// A sealed credential. Only the gateway can open it. `Debug` shows the length only.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedBlob(Vec<u8>);

impl SealedBlob {
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for SealedBlob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SealedBlob({} bytes)", self.0.len())
    }
}

/// A sealed credential to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCredential {
    /// The blob. Its seal holds the generation `expected_generation + 1`.
    pub blob: SealedBlob,
    /// The stored `credential_generation` that the caller read.
    pub expected_generation: i64,
}

/// A stored blob that the gateway must seal again, with the values to which the blob is bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealCandidate {
    pub agent: AgentId,
    pub url: String,
    pub blob: SealedBlob,
    pub generation: i64,
}

/// A blob that the gateway sealed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealWrite {
    pub agent: AgentId,
    /// The generation of the blob that the gateway opened. The seal of `blob` holds the next one.
    pub expected_generation: i64,
    /// The key id of the blob that the gateway opened.
    pub expected_key_id: [u8; 8],
    pub blob: SealedBlob,
}

/// What an update does with the stored credential.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CredentialChange {
    /// The request says nothing about the credential.
    #[default]
    Keep,
    Set(NewCredential),
    Remove,
}

/// The result of the last health probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reachability {
    NotChecked,
    Reachable,
    NotReachable,
}

impl Reachability {
    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotChecked => "not_checked",
            Self::Reachable => "reachable",
            Self::NotReachable => "not_reachable",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::NotChecked, Self::Reachable, Self::NotReachable].into_iter().find(|r| r.as_str() == raw)
    }
}

/// What the agent did with the credential at the last real call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialResult {
    NotKnown,
    Accepted,
    Refused,
}

impl CredentialResult {
    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotKnown => "not_known",
            Self::Accepted => "accepted",
            Self::Refused => "refused",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::NotKnown, Self::Accepted, Self::Refused].into_iter().find(|r| r.as_str() == raw)
    }
}

/// The times of a probe kind. The config permits only 10 s and more. A test can use each value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeTiming {
    /// The time from a claim to the next due time, before the jitter.
    pub period: Duration,
    /// The length of a claim.
    pub claim: Duration,
}

/// What a probe looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    /// Does the agent answer?
    Health,
    /// Which framework does the agent use (SMA-1052)?
    Detection,
}

/// An agent whose probe the caller must make now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedProbe {
    pub kind: ProbeKind,
    pub agent: AgentId,
    pub url: String,
    pub health_path: Option<String>,
    pub protocol: ExternalAgentProtocol,
    pub protocol_version: String,
    pub route_generation: u64,
    /// The claim. A report must name it.
    pub claim_seq: i64,
}

/// The result of one claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeClaim {
    pub probes: Vec<ClaimedProbe>,
    /// The age of the oldest due time of the locked rows. `None` when no row was due.
    pub oldest_due_age: Option<Duration>,
}

/// Why a probe did not reach the agent. The list is closed, so no caller can store free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The gateway does not permit the address.
    AddressRefused,
    Dns,
    Connect,
    Tls,
    Timeout,
    Redirect,
    /// The agent answered with this HTTP status. Make it with [`ProbeFailure::http`].
    HttpStatus(u16),
}

impl ProbeFailure {
    /// The failure for an HTTP status. `None` outside 100 to 599.
    #[must_use]
    pub fn http(status: u32) -> Option<Self> {
        u16::try_from(status).ok().filter(|s| (100..=599).contains(s)).map(Self::HttpStatus)
    }

    /// The stored code.
    #[must_use]
    pub fn code(self) -> String {
        match self {
            Self::AddressRefused => "address-refused".to_owned(),
            Self::Dns => "dns-failed".to_owned(),
            Self::Connect => "connect-failed".to_owned(),
            Self::Tls => "tls-failed".to_owned(),
            Self::Timeout => "timeout".to_owned(),
            Self::Redirect => "redirect".to_owned(),
            Self::HttpStatus(status) => format!("http-{status}"),
        }
    }
}

/// The result of one health probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthResult {
    Reachable,
    NotReachable(ProbeFailure),
}

/// The report of a claimed health probe. The two numbers are the values of the claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub agent: AgentId,
    pub route_generation: i64,
    pub claim_seq: i64,
    pub result: HealthResult,
}

/// The report of what an agent did with its credential at a real call. `accepted` is a `bool`, so no
/// caller can report "not known".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialReport {
    pub agent: AgentId,
    /// The value of the route that the call used.
    pub route_generation: i64,
    pub accepted: bool,
}

/// What the gateway observed. No admin writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub reachability: Reachability,
    /// A code. Empty when there is none.
    pub reason: String,
    pub last_check_at: Option<Timestamp>,
    pub last_success_at: Option<Timestamp>,
    pub credential_result: CredentialResult,
    /// The time of the call that gave `credential_result`. `None` when there is none.
    pub credential_checked_at: Option<Timestamp>,
    /// The detected framework (SMA-1050). It is for display only.
    pub framework: FrameworkDetection,
}

/// A stored external agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAgentRecord {
    pub id: AgentId,
    pub label: String,
    pub fields: ExternalAgentFields,
    pub version: u64,
    pub route_generation: u64,
    /// The sealed credential. `None` when the agent has no credential.
    pub credential_blob: Option<SealedBlob>,
    /// It increases with each write of a blob. A removal keeps it. 0 before the first blob.
    pub credential_generation: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived_at: Option<Timestamp>,
    /// The framework that an admin declared (SMA-1050). It is for display only.
    pub declared_framework: Option<String>,
    pub observation: Observation,
}

/// An external agent as the gateway needs it for a route. It has no field for the health state or for
/// a framework value, so no route answer can hold one (SMA-1038 spec 10.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRecord {
    pub id: AgentId,
    pub label: String,
    pub fields: ExternalAgentFields,
    pub route_generation: u64,
    /// The sealed credential. `None` when the agent has no credential.
    pub credential_blob: Option<SealedBlob>,
    pub credential_generation: i64,
    pub credential_result: CredentialResult,
}

/// The answer of a write of an external agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenAgent {
    /// The stored agent after the write.
    pub record: ExternalAgentRecord,
    /// The change numbers of this write. `None` when the write changed no value: then it wrote no
    /// change row and took no number.
    pub stamp: Option<RouteStamp>,
}

/// The answer of a credential report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredCredentialReport {
    /// `false`: the report is ignored, and nothing is stored.
    pub applied: bool,
    /// The change numbers of this report. `None` when the stored result is the same as before: then
    /// the report took no number.
    pub stamp: Option<RouteStamp>,
}

/// The most rows of one page of [`RouteChanges`].
pub const ROUTE_CHANGES_PAGE: u32 = 5000;

/// The change numbers of an organization after a write (SMA-1175 spec 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteStamp {
    pub org: Uuid,
    /// The life of the counter. Numbers of two epochs have no order.
    pub epoch: Uuid,
    /// The number of this write.
    pub seq: i64,
    /// The number of the last change of the organization that is not only a reseal. 0 when this epoch
    /// has no such change.
    pub route_seq: i64,
}

/// The routes of an organization and the last change number, from one snapshot. The routes hold each
/// change with a number up to `as_of_seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSnapshot {
    pub routes: Vec<RouteRecord>,
    pub epoch: Uuid,
    pub as_of_seq: i64,
}

/// The place of a reader in the changes: it knows each change of `epoch` up to `after_seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteCursor {
    pub epoch: Uuid,
    pub after_seq: i64,
}

/// An organization that changed, with its last numbers. See [`RouteStamp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrgRouteChange {
    pub org: Uuid,
    pub seq: i64,
    pub route_seq: i64,
}

/// One page of the organizations that changed after a cursor, in order of `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteChanges {
    pub epoch: Uuid,
    /// The `after_seq` of the next call. On a complete page it is the last change number.
    pub next_seq: i64,
    pub changes: Vec<OrgRouteChange>,
    /// `false` when more changes follow.
    pub complete: bool,
    /// There was no cursor, or the cursor is not valid. The answer then has no changes: the reader
    /// does not know what changed before `next_seq`.
    pub reset: bool,
}

/// The credential that made a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeCredential {
    /// An API key, with the id of the key. It is never the key.
    ApiKey {
        key_id: String,
    },
    Oidc,
}

/// Who makes a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeAuthor {
    pub principal: PrincipalId,
    pub credential: ChangeCredential,
}

/// What a change does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAction {
    Register,
    Update,
    Enable,
    Disable,
    Archive,
    SetCredential,
    ClearCredential,
    /// The gateway operator sealed the same credential for a new key.
    ResealCredential,
    SetDeclaredFramework,
    ClearDeclaredFramework,
}

impl ChangeAction {
    /// Every action.
    pub const ALL: [Self; 10] = [
        Self::Register,
        Self::Update,
        Self::Enable,
        Self::Disable,
        Self::Archive,
        Self::SetCredential,
        Self::ClearCredential,
        Self::ResealCredential,
        Self::SetDeclaredFramework,
        Self::ClearDeclaredFramework,
    ];

    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Register => "register",
            Self::Update => "update",
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Archive => "archive",
            Self::SetCredential => "set_credential",
            Self::ClearCredential => "clear_credential",
            Self::ResealCredential => "reseal_credential",
            Self::SetDeclaredFramework => "set_declared_framework",
            Self::ClearDeclaredFramework => "clear_declared_framework",
        }
    }

    /// Read a stored word.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == raw)
    }
}

/// The mark of a URL in the change record. It holds no path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlMark {
    /// The scheme, the host and the port.
    pub origin: String,
    /// The SHA-256 digest of the full URL, in lower-case hex.
    pub sha256: String,
}

/// The old and the new URL of a change. A registration has no old URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlChange {
    pub old: Option<UrlMark>,
    pub new: UrlMark,
}

/// One row of the change record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRecord {
    pub id: Uuid,
    pub agent: AgentId,
    pub at: Timestamp,
    pub action: ChangeAction,
    pub author: ChangeAuthor,
    /// The version of the agent after the change.
    pub version: u64,
    /// The names of the changed fields, sorted. A registration names only `credential`, and only when
    /// it stores one. Empty for an archive and for the three credential actions.
    pub changed_fields: Vec<String>,
    pub url: Option<UrlChange>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> ExternalAgentFields {
        ExternalAgentFields {
            description: "d".to_owned(),
            url: "https://agent.example.com/run".to_owned(),
            protocol: ExternalAgentProtocol::AgUi,
            protocol_version: String::new(),
            enabled: true,
            entry_paths: Vec::new(),
            allow_system_messages: false,
            health_path: Some("/ping".to_owned()),
        }
    }

    #[test]
    fn an_empty_patch_changes_nothing() {
        let stored = fields();
        let new = ExternalAgentPatch::default().apply_to(&stored);
        assert_eq!(new, stored);
        assert_eq!(stored.diff(&new), FieldsDiff { changed: Vec::new(), route: false });
    }

    /// One row for each field: the patch, the name in the change record, and the effect on the route.
    #[test]
    fn each_field_has_its_name_and_its_effect_on_the_route() {
        let none = ExternalAgentPatch::default;
        let rows = [
            (
                ExternalAgentPatch {
                    description: Some("x".into()),
                    ..none()
                },
                "description",
                false,
            ),
            (
                ExternalAgentPatch {
                    url: Some("https://b.example.com/".into()),
                    ..none()
                },
                "url",
                true,
            ),
            (
                ExternalAgentPatch {
                    protocol_version: Some("1.0".into()),
                    ..none()
                },
                "protocol_version",
                true,
            ),
            (ExternalAgentPatch { enabled: Some(false), ..none() }, "enabled", true),
            (
                ExternalAgentPatch {
                    entry_paths: Some(vec![EntryPath::Interactive]),
                    ..none()
                },
                "entry_paths",
                true,
            ),
            (
                ExternalAgentPatch {
                    allow_system_messages: Some(true),
                    ..none()
                },
                "allow_system_messages",
                true,
            ),
            (ExternalAgentPatch { health_path: Some(None), ..none() }, "health_path", false),
        ];
        for (patch, name, route) in rows {
            let stored = fields();
            let new = patch.apply_to(&stored);
            assert_eq!(stored.diff(&new), FieldsDiff { changed: vec![name], route }, "{name}");
        }
    }

    #[test]
    fn the_changed_fields_are_sorted() {
        let stored = fields();
        let new = ExternalAgentPatch {
            url: Some("https://b.example.com/".into()),
            description: Some("x".into()),
            allow_system_messages: Some(true),
            ..Default::default()
        }
        .apply_to(&stored);
        assert_eq!(stored.diff(&new).changed, ["allow_system_messages", "description", "url"]);
    }

    #[test]
    fn each_word_reads_back() {
        for p in EntryPath::ALL {
            assert_eq!(EntryPath::parse(p.as_str()), Some(p));
        }
        for a in ChangeAction::ALL {
            assert_eq!(ChangeAction::parse(a.as_str()), Some(a));
        }
        for r in [Reachability::NotChecked, Reachability::Reachable, Reachability::NotReachable] {
            assert_eq!(Reachability::parse(r.as_str()), Some(r));
        }
        for c in [CredentialResult::NotKnown, CredentialResult::Accepted, CredentialResult::Refused] {
            assert_eq!(CredentialResult::parse(c.as_str()), Some(c));
        }
        assert_eq!(ExternalAgentProtocol::parse("ag_ui"), Some(ExternalAgentProtocol::AgUi));
        assert_eq!(ExternalAgentProtocol::parse("a2a"), None);
        assert_eq!(EntryPath::parse(""), None);
    }

    #[test]
    fn the_words_of_the_credential_actions() {
        let words = ChangeAction::ALL.map(ChangeAction::as_str);
        assert_eq!(
            words,
            [
                "register",
                "update",
                "enable",
                "disable",
                "archive",
                "set_credential",
                "clear_credential",
                "reseal_credential",
                "set_declared_framework",
                "clear_declared_framework"
            ]
        );
    }

    /// SMA-1045. The blob is a part of several types that derive `Debug`.
    #[test]
    fn the_debug_text_of_a_blob_shows_the_length_only() {
        let blob = SealedBlob::new(vec![171; 58]);
        assert_eq!(blob.as_bytes(), [171; 58]);
        assert_eq!(format!("{blob:?}"), "SealedBlob(58 bytes)");
        let change = CredentialChange::Set(NewCredential { blob, expected_generation: 3 });
        let text = format!("{change:?}");
        assert!(text.contains("SealedBlob(58 bytes)") && !text.contains("171"), "{text}");
    }

    #[test]
    fn each_failure_has_its_code() {
        let rows = [
            (ProbeFailure::AddressRefused, "address-refused"),
            (ProbeFailure::Dns, "dns-failed"),
            (ProbeFailure::Connect, "connect-failed"),
            (ProbeFailure::Tls, "tls-failed"),
            (ProbeFailure::Timeout, "timeout"),
            (ProbeFailure::Redirect, "redirect"),
            (ProbeFailure::http(503).expect("a status"), "http-503"),
        ];
        for (failure, code) in rows {
            assert_eq!(failure.code(), code);
        }
        // 65636 is 100 after a cast to `u16`.
        for status in [0, 99, 600, 65_636] {
            assert_eq!(ProbeFailure::http(status), None, "{status}");
        }
        for status in [100, 599] {
            assert!(ProbeFailure::http(status).is_some(), "{status}");
        }
    }

    #[test]
    fn ag_ui_has_no_version() {
        assert!(ExternalAgentProtocol::AgUi.accepts_version(""));
        assert!(!ExternalAgentProtocol::AgUi.accepts_version("1.0"));
    }
}
