// SPDX-License-Identifier: Apache-2.0

//! The core types of the agent registry (SMA-852). The ports are in `ports.rs`.

use jiff::Timestamp;
use uuid::Uuid;

use crate::agent::AgentDefinition;
use crate::context::{ContextPolicy, ContextPolicyPatch};
use crate::ids::InboxId;
use crate::inbox::Inbox;

/// The maximum length of an agent name, in characters.
pub const AGENT_NAME_MAX_CHARS: usize = 64;
/// The maximum size of the instructions of an agent, in bytes.
pub const INSTRUCTIONS_MAX_BYTES: usize = 32_768;
/// The page size that is used when a request gives none.
pub const PAGE_SIZE_DEFAULT: u32 = 50;
/// The largest page size that a request may ask for.
pub const PAGE_SIZE_MAX: u32 = 100;

/// The fields of an agent that a caller sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFields {
    pub name: String,
    pub model_id: String,
    pub instructions: String,
    pub tool_names: Vec<String>,
    /// The full context policy that the registry stores. A write replaces the stored policy.
    pub context: ContextPolicy,
    /// The domain patterns that the agent may reach through the egress proxy.
    pub egress_domains: Vec<String>,
}

/// The fields that a caller sends. `context` holds only the fields that the caller set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWrite {
    pub name: String,
    pub model_id: String,
    pub instructions: String,
    pub tool_names: Vec<String>,
    pub context: ContextPolicyPatch,
    /// `None` keeps the stored list. `Some(vec![])` clears it.
    pub egress_domains: Option<Vec<String>>,
}

impl AgentWrite {
    /// The stored fields: `context` applied to `base_context`, and `egress_domains` or, when the
    /// caller sent none, `base_egress`.
    #[must_use]
    pub fn resolve(self, base_context: &ContextPolicy, base_egress: &[String]) -> AgentFields {
        AgentFields {
            context: self.context.apply_to(base_context),
            egress_domains: self.egress_domains.unwrap_or_else(|| base_egress.to_vec()),
            name: self.name,
            model_id: self.model_id,
            instructions: self.instructions,
            tool_names: self.tool_names,
        }
    }
}

/// A rule that the registry runs on the merged fields of an update, in the transaction of the
/// write and before the commit. An `Err` rolls the write back.
pub type FieldsCheck<'a> = &'a (dyn Fn(&AgentFields) -> Result<(), RegistryError> + Send + Sync);

/// A stored agent with its version and its times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRecord {
    pub definition: AgentDefinition,
    /// The stored domain patterns of the egress proxy.
    pub egress_domains: Vec<String>,
    pub version: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}

/// An inbox together with the archive time of its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRecord {
    pub inbox: Inbox,
    pub agent_archived_at: Option<Timestamp>,
}

/// A request for one page of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    pub size: u32,
    pub after: Option<Uuid>,
}

/// One page of a list. `next_after` is `None` on the last page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_after: Option<Uuid>,
}

/// The models of the model gateway: the names in `[[models]]` (SMA-851 D3). One gateway key has
/// the scope of one organization. So every active agent on one of these models must be in one
/// organization. An empty set means that the host has no gateway, and the rule never applies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatewayModels(Vec<String>);

impl GatewayModels {
    /// The set of the names. The order is kept, and a duplicate is removed.
    #[must_use]
    pub fn new<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut out: Vec<String> = Vec::new();
        for name in names {
            let name = name.into();
            if !out.contains(&name) {
                out.push(name);
            }
        }
        Self(out)
    }

    /// The names of the gateway models.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.0
    }

    /// The rule that a write must keep when it makes an active agent on `model`. It is `None`
    /// when the rule does not apply: `model` is not a gateway model, or the host has no gateway.
    #[must_use]
    pub fn rule_for(&self, model: &str) -> Option<&Self> {
        self.0.iter().any(|m| m == model).then_some(self)
    }

    /// The one-organization rule (D3). `org` is the organization of the write. `others` holds the
    /// organization of each other active agent on a gateway model. The write is refused when one
    /// of them is not `org`.
    ///
    /// # Errors
    ///
    /// [`RegistryError::GatewayOrgTaken`] when another organization has an active agent on a
    /// gateway model.
    pub fn check_one_org(org: Uuid, others: &[Uuid]) -> Result<(), RegistryError> {
        if others.iter().any(|other| *other != org) {
            return Err(RegistryError::GatewayOrgTaken);
        }
        Ok(())
    }
}

/// The error of the agent registry. The text of each variant is fixed and holds no caller input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("not found")]
    NotFound,
    #[error("agent name taken")]
    NameTaken,
    #[error("inbox exists")]
    InboxExists(InboxId),
    #[error("version mismatch")]
    VersionMismatch { current: u64 },
    #[error("agent archived")]
    Archived,
    #[error("invalid field {0}")]
    Invalid(&'static str),
    #[error("unknown model")]
    UnknownModel(String),
    #[error("unknown tool")]
    UnknownTool(String),
    /// Another organization has an active agent on a gateway model (SMA-851 D3).
    #[error("gateway organization taken")]
    GatewayOrgTaken,
    #[error("store error")]
    Store(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn write(egress_domains: Option<Vec<String>>) -> AgentWrite {
        AgentWrite {
            name: "a".to_owned(),
            model_id: "m".to_owned(),
            instructions: "i".to_owned(),
            tool_names: Vec::new(),
            context: ContextPolicyPatch::default(),
            egress_domains,
        }
    }

    #[test]
    fn resolve_keeps_the_stored_egress_domains_when_the_write_has_none() {
        let stored = vec!["api.example.com".to_owned()];
        assert_eq!(write(None).resolve(&ContextPolicy::default(), &stored).egress_domains, stored);
        assert_eq!(write(Some(Vec::new())).resolve(&ContextPolicy::default(), &stored).egress_domains, Vec::<String>::new());
        let new = vec!["*.example.org".to_owned()];
        assert_eq!(write(Some(new.clone())).resolve(&ContextPolicy::default(), &stored).egress_domains, new);
    }

    #[test]
    fn the_rule_applies_only_to_a_gateway_model() {
        let gateway = GatewayModels::new(["claude", "gpt", "claude"]);
        assert_eq!(gateway.names(), ["claude".to_owned(), "gpt".to_owned()]);
        assert_eq!(gateway.rule_for("claude"), Some(&gateway));
        assert_eq!(gateway.rule_for("scripted"), None);
        assert_eq!(gateway.rule_for(""), None);
    }

    #[test]
    fn with_no_gateway_the_rule_never_applies() {
        let none = GatewayModels::default();
        assert!(none.names().is_empty());
        assert_eq!(none.rule_for("claude"), None);
        assert_eq!(none.rule_for("scripted"), None);
    }

    #[test]
    fn only_another_organization_breaks_the_rule() {
        assert_eq!(GatewayModels::check_one_org(u(1), &[]), Ok(()));
        assert_eq!(GatewayModels::check_one_org(u(1), &[u(1), u(1)]), Ok(()));
        assert_eq!(GatewayModels::check_one_org(u(1), &[u(2)]), Err(RegistryError::GatewayOrgTaken));
        assert_eq!(GatewayModels::check_one_org(u(1), &[u(1), u(2)]), Err(RegistryError::GatewayOrgTaken));
    }
}
