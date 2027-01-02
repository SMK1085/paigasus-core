// SPDX-License-Identifier: Apache-2.0

//! The routes of the external agents (SMA-1063, ADR-0034): what the gateway knows of one registered
//! agent, and the port that supplies the routes of one organization. The agent host holds the
//! registry.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use uuid::Uuid;

use crate::domain::model_routes::SealedSecret;

/// The protocol of an external agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentProtocol {
    AgUi,
    /// A value that this gateway does not know. The gateway must not call the agent.
    Unknown,
}

/// How a run of an agent starts.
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
    /// The value of the context key `entry_path` in IAM (spec SMA-1038 § 6.4).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::AgentCall => "agent_call",
            Self::Inbox => "inbox",
        }
    }
}

/// The credential of an external agent, as the agent host stores it: a blob that only the gateway can
/// open (SMA-1045). The bytes can be empty or wrong. That is a credential that does not open, never
/// "no credential".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedAgentCredential {
    pub blob: SealedSecret,
    /// It increases with each write of a blob.
    pub generation: i64,
}

/// What a real call showed about the credential of an agent (SMA-1047).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialResult {
    /// No call gave a result, or the agent host sent a value that this gateway does not know.
    #[default]
    NotKnown,
    /// The agent accepted the call, with or without a credential.
    Accepted,
    Refused,
}

/// The route of one external agent. Its `Debug` output does not show the URL, because the path of a
/// URL can say something about the deployment of the tenant. It does not show the credential.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentRoute {
    pub agent_id: Uuid,
    /// The label with the letter case of the registry.
    pub label: String,
    pub description: String,
    /// The full endpoint. The agent host checked its syntax only: the caller checks the address.
    pub url: String,
    pub protocol: AgentProtocol,
    pub protocol_version: String,
    /// It increases with each change of the route.
    pub generation: i64,
    /// The permitted entry paths that this gateway knows. An empty set permits no call.
    pub entry_paths: BTreeSet<EntryPath>,
    pub allow_system_messages: bool,
    /// `None` for an agent with no credential.
    pub sealed_credential: Option<SealedAgentCredential>,
    /// The stored result of the last real call. A change of it does not change `generation`.
    pub credential_result: CredentialResult,
}

impl AgentRoute {
    /// May the gateway call this agent on `path`? The gateway must know the protocol, and the
    /// registry must permit the path.
    #[must_use]
    pub fn permits(&self, path: EntryPath) -> bool {
        self.protocol != AgentProtocol::Unknown && self.entry_paths.contains(&path)
    }

    /// Equal for an open stream: each field, but not the credential result. The pattern names each
    /// field, so that a new field is a compile error here and its author decides.
    fn same_for_streams(&self, other: &Self) -> bool {
        let AgentRoute {
            agent_id,
            label,
            description,
            url,
            protocol,
            protocol_version,
            generation,
            entry_paths,
            allow_system_messages,
            sealed_credential,
            credential_result: _,
        } = self;
        *agent_id == other.agent_id
            && *label == other.label
            && *description == other.description
            && *url == other.url
            && *protocol == other.protocol
            && *protocol_version == other.protocol_version
            && *generation == other.generation
            && *entry_paths == other.entry_paths
            && *allow_system_messages == other.allow_system_messages
            && *sealed_credential == other.sealed_credential
    }
}

impl fmt::Debug for AgentRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentRoute")
            .field("agent_id", &self.agent_id)
            .field("label", &self.label)
            .field("protocol", &self.protocol)
            .field("generation", &self.generation)
            .field("entry_paths", &self.entry_paths)
            .finish_non_exhaustive()
    }
}

/// The active and enabled external agents of one organization, by label. The lookup ignores the case
/// of ASCII letters, as the registry does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgAgentRoutes(BTreeMap<String, Arc<AgentRoute>>);

impl OrgAgentRoutes {
    /// Add a route. `false` when the set holds the label already.
    pub fn insert(&mut self, route: AgentRoute) -> bool {
        let key = route.label.to_ascii_lowercase();
        if self.0.contains_key(&key) {
            return false;
        }
        self.0.insert(key, Arc::new(route));
        true
    }

    #[must_use]
    pub fn get(&self, label: &str) -> Option<&Arc<AgentRoute>> {
        self.0.get(&label.to_ascii_lowercase())
    }

    /// The routes in the order of the labels.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<AgentRoute>> {
        self.0.values()
    }

    /// Equal for an open stream: the same labels, and each route equal but for the credential result.
    #[must_use]
    pub fn same_for_streams(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&other.0).all(|((a, x), (b, y))| a == b && x.same_for_streams(y))
    }
}

/// Why the routes of an organization could not be read. No text holds a credential or an address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentSourceError {
    /// The link to the agent host does not work, so each call fails: no connection, the agent host is not ready, or
    /// it refuses the credential. The agent host can also give these codes for one organization only.
    #[error("the agent host is unavailable: {0}")]
    Unavailable(String),
    /// The agent host failed this call, or the gateway could not take the answer. A call for a different
    /// organization can work. The text is the name of the gRPC code.
    #[error("the agent host failed the call: {0}")]
    Rejected(&'static str),
    /// The agent host gave no answer in the time limit of the link. It can be slow for one organization only.
    #[error("the agent host gave no answer in time")]
    Timeout,
    /// The name of the agent host did not resolve yet, so the gateway made no call.
    #[error("the name of the agent host did not resolve yet")]
    Unresolved,
    /// The agent host answered, but the answer has a wrong shape.
    #[error("the answer of the agent host is malformed: {0}")]
    Decode(&'static str),
    /// The agent host does not know the call (gRPC `UNIMPLEMENTED`): it is older than the gateway.
    #[error("the agent host does not support the call")]
    Unsupported,
}

/// The routes of one organization, with the place of the answer in the change numbers of the agent host
/// (SMA-1175).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgRouteLoad {
    pub routes: OrgAgentRoutes,
    /// An empty `epoch`: the agent host has no change numbers.
    pub epoch: String,
    /// The head number of the snapshot of this answer.
    pub as_of_seq: i64,
}

/// A place in the change feed: the numbers of two epochs do not compare.
#[derive(Clone, PartialEq, Eq)]
pub struct RouteCursor {
    pub epoch: String,
    pub seq: i64,
}

/// One organization whose routes changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgRouteChange {
    pub org: Uuid,
    pub seq: i64,
    /// The number of the last change of a route. 0: the routes of the org have no change with a number.
    pub route_seq: i64,
}

/// One page of the change feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteChanges {
    pub epoch: String,
    /// The number of the cursor for the next call.
    pub next_seq: i64,
    /// In the order of `seq`.
    pub changes: Vec<OrgRouteChange>,
    /// `false`: more changes exist, so call again now.
    pub complete: bool,
    /// The cursor did not fit the numbers of the agent host. The page has no changes.
    pub reset: bool,
}

/// Supplies the routes of the external agents and the changes of those routes.
#[async_trait]
pub trait AgentRouteSource: Send + Sync {
    /// The routes of `org`.
    async fn routes(&self, org: Uuid) -> Result<OrgRouteLoad, AgentSourceError>;
    /// The organizations whose routes changed after `cursor`. `None`: the caller has no cursor yet.
    async fn changes(&self, cursor: Option<&RouteCursor>) -> Result<RouteChanges, AgentSourceError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(label: &str, protocol: AgentProtocol, paths: &[EntryPath]) -> AgentRoute {
        AgentRoute {
            agent_id: Uuid::from_u128(1),
            label: label.to_owned(),
            description: String::new(),
            url: "https://agent.example.test/private-name".to_owned(),
            protocol,
            protocol_version: String::new(),
            generation: 1,
            entry_paths: paths.iter().copied().collect(),
            allow_system_messages: false,
            sealed_credential: None,
            credential_result: CredentialResult::NotKnown,
        }
    }

    #[test]
    fn a_route_permits_only_a_listed_path_of_a_known_protocol() {
        let all = [EntryPath::Interactive, EntryPath::AgentCall, EntryPath::Inbox];
        let interactive = route("a", AgentProtocol::AgUi, &[EntryPath::Interactive]);
        assert!(interactive.permits(EntryPath::Interactive));
        assert!(!interactive.permits(EntryPath::Inbox));
        for path in all {
            assert!(!route("a", AgentProtocol::AgUi, &[]).permits(path), "an empty list permits no call");
            assert!(!route("a", AgentProtocol::Unknown, &all).permits(path), "an unknown protocol permits no call");
        }
    }

    #[test]
    fn the_label_lookup_ignores_case_and_a_second_label_is_refused() {
        let mut routes = OrgAgentRoutes::default();
        assert!(routes.insert(route("Support-Bot", AgentProtocol::AgUi, &[])));
        assert!(!routes.insert(route("support-bot", AgentProtocol::AgUi, &[])));
        assert_eq!(routes.get("SUPPORT-BOT").expect("a route").label, "Support-Bot");
        assert!(routes.get("other").is_none());
    }

    #[test]
    fn debug_shows_no_blob() {
        let sealed = SealedAgentCredential {
            blob: SealedSecret::new(b"canary-blob".to_vec()),
            generation: 3,
        };
        let mut with_credential = route("a", AgentProtocol::AgUi, &[]);
        with_credential.sealed_credential = Some(sealed.clone());
        let bytes = format!("{:?}", sealed.blob.as_bytes());
        for text in [format!("{:?}", sealed.blob), format!("{sealed:?}"), format!("{with_credential:?}")] {
            assert!(!text.contains("canary") && !text.contains(&bytes), "{text}");
        }
        assert!(format!("{sealed:?}").contains("generation: 3"));
    }

    #[test]
    fn the_debug_output_does_not_show_the_url() {
        let text = format!("{:?}", route("a", AgentProtocol::AgUi, &[]));
        assert!(!text.contains("private-name"), "{text}");
    }
}
