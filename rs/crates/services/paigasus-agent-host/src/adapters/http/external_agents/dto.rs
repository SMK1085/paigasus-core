// SPDX-License-Identifier: Apache-2.0

//! The bodies and the answers of the REST routes of the external agents (SMA-1039 spec 6.1).

use std::fmt;

use paigasus_agent_host_core::external_agent::{ChangeCredential, ChangeRecord, EntryPath, ExternalAgentFields, ExternalAgentPatch, ExternalAgentProtocol};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::adapters::http::agents::dto::org_prn;
use crate::application::agents::AdminError;
use crate::application::external_agents::ExternalAgentView;

/// The body of `POST /v1/external-agents`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterBody {
    pub org: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub url: String,
    pub protocol: String,
    #[serde(default)]
    pub protocol_version: String,
    /// Absent means true.
    pub enabled: Option<bool>,
    #[serde(default)]
    pub entry_paths: Vec<String>,
    #[serde(default)]
    pub allow_system_messages: bool,
    #[serde(default)]
    pub health_path: String,
}

impl RegisterBody {
    /// The values of the new agent.
    pub fn fields(&self) -> Result<ExternalAgentFields, AdminError> {
        Ok(ExternalAgentFields {
            description: self.description.clone(),
            url: self.url.clone(),
            protocol: protocol_of(&self.protocol)?,
            protocol_version: self.protocol_version.clone(),
            enabled: self.enabled.unwrap_or(true),
            entry_paths: entry_paths_of(&self.entry_paths)?,
            allow_system_messages: self.allow_system_messages,
            health_path: health_path_of(&self.health_path),
        })
    }
}

/// The body of `PATCH /v1/external-agents/{agent}`. An absent field keeps the stored value.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    pub version: u64,
    pub description: Option<String>,
    pub url: Option<String>,
    pub protocol: Option<String>,
    pub protocol_version: Option<String>,
    /// `[]` clears the set.
    pub entry_paths: Option<Vec<String>>,
    pub allow_system_messages: Option<bool>,
    /// An empty text clears the path.
    pub health_path: Option<String>,
}

impl UpdateBody {
    /// The changes that the caller asks for.
    pub fn patch(&self) -> Result<ExternalAgentPatch, AdminError> {
        Ok(ExternalAgentPatch {
            description: self.description.clone(),
            url: self.url.clone(),
            protocol: self.protocol.as_deref().map(protocol_of).transpose()?,
            protocol_version: self.protocol_version.clone(),
            enabled: None,
            entry_paths: self.entry_paths.as_deref().map(entry_paths_of).transpose()?,
            allow_system_messages: self.allow_system_messages,
            health_path: self.health_path.as_deref().map(health_path_of),
        })
    }
}

/// The body of `PUT /v1/external-agents/{agent}/enabled`. With no `version` there is no version check.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnabledBody {
    pub enabled: bool,
    pub version: Option<u64>,
}

/// The body of `PUT /v1/external-agents/{agent}/credential`. `Debug` shows no value.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialBody {
    pub version: u64,
    pub credential: String,
}

impl fmt::Debug for CredentialBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialBody").field("version", &self.version).field("credential", &"[REDACTED]").finish()
    }
}

/// The query of `DELETE /v1/external-agents/{agent}/credential`. The version is necessary.
#[derive(Debug, Deserialize)]
pub struct VersionQuery {
    pub version: u64,
}

fn protocol_of(raw: &str) -> Result<ExternalAgentProtocol, AdminError> {
    ExternalAgentProtocol::parse(raw).ok_or(AdminError::InvalidField("protocol"))
}

fn entry_paths_of(raw: &[String]) -> Result<Vec<EntryPath>, AdminError> {
    raw.iter().map(|p| EntryPath::parse(p).ok_or(AdminError::InvalidField("entry_paths"))).collect()
}

fn health_path_of(raw: &str) -> Option<String> {
    (!raw.is_empty()).then(|| raw.to_owned())
}

/// The JSON answer of an external agent.
pub fn agent_json(view: &ExternalAgentView) -> Value {
    let record = &view.record;
    let fields = &record.fields;
    json!({
        "agent": record.id.as_prn().canonical(),
        "org": org_prn(record.id.org()),
        "label": record.label,
        "description": fields.description,
        "url": fields.url,
        "address_redacted": view.address_redacted,
        "protocol": fields.protocol.as_str(),
        "protocol_version": fields.protocol_version,
        "enabled": fields.enabled,
        "entry_paths": fields.entry_paths.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
        "allow_system_messages": fields.allow_system_messages,
        "health_path": fields.health_path,
        "version": record.version,
        "route_generation": record.route_generation,
        "credential_set": view.credential_set,
        "created_at": record.created_at.to_string(),
        "updated_at": record.updated_at.to_string(),
        "archived_at": record.archived_at.map(|t| t.to_string()),
        "observation": {
            "reachability": record.observation.reachability.as_str(),
            "reachability_reason": record.observation.reason,
            "last_check_at": record.observation.last_check_at.map(|t| t.to_string()),
            "last_success_at": record.observation.last_success_at.map(|t| t.to_string()),
        },
    })
}

/// The JSON answer of one row of the change record. An empty digest is one that the caller may not
/// see.
pub fn change_json(change: &ChangeRecord) -> Value {
    let (credential_type, api_key) = match &change.author.credential {
        ChangeCredential::ApiKey { key_id } => ("api_key", Some(key_id)),
        ChangeCredential::Oidc => ("oidc", None),
    };
    json!({
        "change": change.id,
        "agent": change.agent.as_prn().canonical(),
        "created_at": change.at.to_string(),
        "action": change.action.as_str(),
        "caller": change.author.principal.as_prn().canonical(),
        "credential_type": credential_type,
        "api_key_id": api_key,
        "version": change.version,
        "changed_fields": change.changed_fields,
        "url_change": change.url.as_ref().map(|url| json!({
            "old_origin": url.old.as_ref().map(|m| &m.origin),
            "old_url_sha256": url.old.as_ref().map(|m| &m.sha256),
            "new_origin": url.new.origin,
            "new_url_sha256": url.new.sha256,
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_debug_text_of_a_credential_body_holds_no_value() {
        let body: CredentialBody = serde_json::from_value(json!({ "version": 3, "credential": "CANARY" })).expect("a body");
        let text = format!("{body:?}");
        assert!(text.contains('3') && !text.contains("CANARY"), "{text}");
    }
}
