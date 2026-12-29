// SPDX-License-Identifier: Apache-2.0

//! The core types of the external agent registry (SMA-1039). An external agent runs outside the
//! platform, and the gateway calls it at its URL. The port is
//! [`ExternalAgentRegistry`](crate::ports::ExternalAgentRegistry).

use jiff::Timestamp;
use uuid::Uuid;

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

/// What the gateway observed. No admin writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub reachability: Reachability,
    /// A code. Empty when there is none.
    pub reason: String,
    pub last_check_at: Option<Timestamp>,
    pub last_success_at: Option<Timestamp>,
}

/// A stored external agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalAgentRecord {
    pub id: AgentId,
    pub label: String,
    pub fields: ExternalAgentFields,
    pub version: u64,
    pub route_generation: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived_at: Option<Timestamp>,
    pub observation: Observation,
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
}

impl ChangeAction {
    /// Every action.
    pub const ALL: [Self; 5] = [Self::Register, Self::Update, Self::Enable, Self::Disable, Self::Archive];

    /// The stored word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Register => "register",
            Self::Update => "update",
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Archive => "archive",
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
    /// The names of the changed fields, sorted. Empty for a registration and an archive.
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
        assert_eq!(ExternalAgentProtocol::parse("ag_ui"), Some(ExternalAgentProtocol::AgUi));
        assert_eq!(ExternalAgentProtocol::parse("a2a"), None);
        assert_eq!(EntryPath::parse(""), None);
    }

    #[test]
    fn ag_ui_has_no_version() {
        assert!(ExternalAgentProtocol::AgUi.accepts_version(""));
        assert!(!ExternalAgentProtocol::AgUi.accepts_version("1.0"));
    }
}
