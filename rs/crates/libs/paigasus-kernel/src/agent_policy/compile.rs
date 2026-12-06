// SPDX-License-Identifier: Apache-2.0
//! Compile and load the agent policy set.

use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use cedar_policy::{Effect, PolicyId, PolicySet, Schema, ValidationMode, Validator};

use super::schema::{AGENT_SCHEMA_REVISION, AGENT_SCHEMA_SRC};

/// A compiled agent policy set: the canonical Cedar text and the schema revision it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledAgentPolicies {
    /// The canonical Cedar text.
    pub cedar: String,
    /// The schema revision that the text was validated against.
    pub schema_revision: u32,
}

/// The reasons why a source does not compile.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AgentCompileError {
    /// The source is not valid Cedar.
    #[error("the policy text does not parse: {0}")]
    Parse(String),
    /// A policy has no `@id` annotation.
    #[error("a policy has no @id annotation")]
    MissingId,
    /// Two policies have the same `@id`.
    #[error("the @id {0:?} is used two times")]
    DuplicateId(String),
    /// The source holds a template.
    #[error("the template {0:?} is not allowed")]
    Template(String),
    /// The policies do not pass the validation against the agent schema.
    #[error("the policies are not valid: {0:?}")]
    Invalid(Vec<String>),
}

/// The reasons why a compiled set does not load.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AgentLoadError {
    /// The Cedar text does not parse.
    #[error("the policy text does not parse: {0}")]
    Parse(String),
    /// A policy has no `@id` annotation.
    #[error("a policy has no @id annotation")]
    MissingId,
    /// The set needs a newer schema revision than this build knows.
    #[error("the schema revision {got} is newer than the known revision {known}")]
    UnknownRevision {
        /// The revision of the set.
        got: u32,
        /// The newest revision that this build knows.
        known: u32,
    },
}

/// Parse a set and check what both `compile` and `load` need: no template, a unique `@id`.
fn parse(text: &str) -> Result<PolicySet, AgentCompileError> {
    let set = PolicySet::from_str(text).map_err(|e| AgentCompileError::Parse(e.to_string()))?;
    if let Some(t) = set.templates().next() {
        return Err(AgentCompileError::Template(t.annotation("id").map_or_else(|| t.id().to_string(), str::to_owned)));
    }
    let mut seen = HashSet::new();
    for p in set.policies() {
        let id = p.annotation("id").ok_or(AgentCompileError::MissingId)?;
        if !seen.insert(id.to_owned()) {
            return Err(AgentCompileError::DuplicateId(id.to_owned()));
        }
    }
    Ok(set)
}

/// Compile a source: parse it, refuse templates, require a unique `@id` for each policy, and
/// validate it in strict mode against the agent schema.
pub fn compile(source: &str) -> Result<CompiledAgentPolicies, AgentCompileError> {
    let set = parse(source)?;
    let (schema, _) = Schema::from_cedarschema_str(AGENT_SCHEMA_SRC).expect("the agent schema is valid");
    let result = Validator::new(schema).validate(&set, ValidationMode::Strict);
    if !result.validation_passed() {
        return Err(AgentCompileError::Invalid(result.validation_errors().map(ToString::to_string).collect()));
    }
    let cedar = set.to_cedar().ok_or_else(|| AgentCompileError::Parse("the set has no Cedar text".to_owned()))?;
    Ok(CompiledAgentPolicies {
        cedar,
        schema_revision: AGENT_SCHEMA_REVISION,
    })
}

/// A loaded agent policy set, ready for `decide_agent_call`.
#[derive(Debug, Clone)]
pub struct AgentPolicies {
    pub(crate) set: PolicySet,
    /// Cedar policy id -> (`@id`, effect).
    pub(crate) meta: BTreeMap<PolicyId, (String, Effect)>,
}

impl AgentPolicies {
    /// Load a compiled set. The revision is checked first. The text is parsed without validation.
    pub fn load(cedar: &str, schema_revision: u32) -> Result<Self, AgentLoadError> {
        if schema_revision > AGENT_SCHEMA_REVISION {
            return Err(AgentLoadError::UnknownRevision {
                got: schema_revision,
                known: AGENT_SCHEMA_REVISION,
            });
        }
        let set = parse(cedar).map_err(|e| match e {
            AgentCompileError::MissingId => AgentLoadError::MissingId,
            other => AgentLoadError::Parse(other.to_string()),
        })?;
        let meta = set.policies().map(|p| (p.id().clone(), (p.annotation("id").unwrap_or_default().to_owned(), p.effect()))).collect();
        Ok(Self { set, meta })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_policy::DEFAULT_AGENT_POLICY;

    #[test]
    fn the_default_text_compiles() {
        let c = compile(DEFAULT_AGENT_POLICY).expect("the default compiles");
        assert_eq!(c.schema_revision, 1);
        assert!(AgentPolicies::load(&c.cedar, c.schema_revision).is_ok());
    }

    #[test]
    fn a_missing_id_is_a_compile_error() {
        assert_eq!(compile("permit(principal, action, resource);"), Err(AgentCompileError::MissingId));
    }

    #[test]
    fn a_duplicate_id_is_a_compile_error() {
        let text = format!("{DEFAULT_AGENT_POLICY}\n@id(\"default-invoke\")\npermit(principal, action, resource);\n");
        assert_eq!(compile(&text), Err(AgentCompileError::DuplicateId("default-invoke".to_owned())));
    }

    #[test]
    fn a_template_is_a_compile_error() {
        let text = "@id(\"t\")\npermit(principal == ?principal, action, resource);";
        assert!(matches!(compile(text), Err(AgentCompileError::Template(_))));
    }

    #[test]
    fn an_unknown_context_attribute_is_invalid() {
        let text = "@id(\"p\")\npermit(principal, action == Pgs::Agents::Action::\"InvokeTool\", resource) when { context.tool_risks == \"x\" };";
        assert!(matches!(compile(text), Err(AgentCompileError::Invalid(_))));
    }
}
