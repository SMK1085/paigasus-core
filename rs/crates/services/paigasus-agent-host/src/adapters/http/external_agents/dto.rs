// SPDX-License-Identifier: Apache-2.0

//! The bodies and the answers of the REST routes of the external agents (SMA-1039 spec 6.1).

use std::fmt;

use paigasus_agent_host_core::external_agent::{ChangeCredential, ChangeRecord, EntryPath, ExternalAgentFields, ExternalAgentPatch, ExternalAgentProtocol};
use paigasus_agent_host_core::framework::{DetectedFramework, FrameworkDetection, FrameworkPeriod, effective};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::adapters::http::agents::dto::org_prn;
use crate::application::agents::AdminError;
use crate::application::external_agents::ExternalAgentView;
use crate::application::external_agents::credential::CredentialIntent;

/// The body of `POST /v1/external-agents`. `Debug` shows no credential.
#[derive(Deserialize)]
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
    /// `null` is the same as absent.
    pub credential: Option<String>,
}

impl fmt::Debug for RegisterBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisterBody")
            .field("org", &self.org)
            .field("label", &self.label)
            .field("description", &self.description)
            .field("url", &self.url)
            .field("protocol", &self.protocol)
            .field("protocol_version", &self.protocol_version)
            .field("enabled", &self.enabled)
            .field("entry_paths", &self.entry_paths)
            .field("allow_system_messages", &self.allow_system_messages)
            .field("health_path", &self.health_path)
            .field("credential", &self.credential.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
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

/// The body of `PATCH /v1/external-agents/{agent}`. An absent field keeps the stored value. `Debug`
/// shows no credential.
#[derive(Deserialize)]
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
    /// A string sets the credential, and `null` (`Some(None)`) removes it.
    #[serde(default, deserialize_with = "present")]
    pub credential: Option<Option<String>>,
}

/// A value that is present gives `Some`, also when it is `null`.
fn present<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

impl fmt::Debug for UpdateBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateBody")
            .field("version", &self.version)
            .field("description", &self.description)
            .field("url", &self.url)
            .field("protocol", &self.protocol)
            .field("protocol_version", &self.protocol_version)
            .field("entry_paths", &self.entry_paths)
            .field("allow_system_messages", &self.allow_system_messages)
            .field("health_path", &self.health_path)
            .field("credential", &self.credential.as_ref().map(|c| c.as_ref().map(|_| "[REDACTED]")))
            .finish()
    }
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

    /// What the caller says about the credential. It takes the value out of the body.
    pub fn take_credential(&mut self) -> CredentialIntent {
        match self.credential.take() {
            Some(Some(value)) => CredentialIntent::Set(Zeroizing::new(value)),
            Some(None) => CredentialIntent::Remove,
            None => CredentialIntent::Nothing,
        }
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

/// The body of `PUT /v1/external-agents/{agent}/declared-framework`. An empty text clears the value.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredFrameworkBody {
    pub version: u64,
    pub framework: String,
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

/// A detected value with its times.
fn period_json(period: &FrameworkPeriod) -> Value {
    let FrameworkPeriod {
        detected: DetectedFramework { framework, version, confidence },
        first_at,
        last_at,
    } = period;
    json!({
        "framework": framework,
        "version": version,
        "confidence": confidence.map(|c| c.as_str()),
        "first_at": first_at.to_string(),
        "last_at": last_at.to_string(),
    })
}

/// The last detection result, or `null` before the first report.
fn detection_json(detection: &FrameworkDetection) -> Value {
    let Some(current) = &detection.current else {
        return Value::Null;
    };
    let mut answer = period_json(current);
    answer["evidence"] = detection
        .evidence
        .iter()
        .map(|e| json!({ "signal": e.signal.as_str(), "rule": e.rule_id, "value": e.value, "observed_at": current.last_at.to_string() }))
        .collect();
    answer
}

/// The JSON answer of an external agent.
pub fn agent_json(view: &ExternalAgentView) -> Value {
    let record = &view.record;
    let fields = &record.fields;
    let detection = &record.observation.framework;
    let shown = effective(record.declared_framework.as_deref(), detection);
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
        "declared_framework": record.declared_framework,
        "effective_framework": {
            "framework": shown.framework,
            "source": shown.source.as_str(),
            "unknown_reason": shown.unknown_reason,
        },
        "created_at": record.created_at.to_string(),
        "updated_at": record.updated_at.to_string(),
        "archived_at": record.archived_at.map(|t| t.to_string()),
        "observation": {
            "reachability": record.observation.reachability.as_str(),
            "reachability_reason": record.observation.reason,
            "last_check_at": record.observation.last_check_at.map(|t| t.to_string()),
            "last_success_at": record.observation.last_success_at.map(|t| t.to_string()),
            "credential_result": record.observation.credential_result.as_str(),
            "credential_checked_at": record.observation.credential_checked_at.map(|t| t.to_string()),
            "framework": detection_json(detection),
            "framework_history": detection.history.iter().map(period_json).collect::<Vec<_>>(),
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
    fn the_debug_text_of_a_body_holds_no_credential() {
        let body: CredentialBody = serde_json::from_value(json!({ "version": 3, "credential": "CANARY" })).expect("a body");
        let text = format!("{body:?}");
        assert!(text.contains('3') && !text.contains("CANARY"), "{text}");

        let body: RegisterBody = serde_json::from_value(json!({ "org": "o", "label": "l", "url": "u", "protocol": "p", "credential": "CANARY" })).expect("a body");
        let text = format!("{body:?}");
        assert!(text.contains("[REDACTED]") && !text.contains("CANARY"), "{text}");
        let body: UpdateBody = serde_json::from_value(json!({ "version": 3, "credential": "CANARY" })).expect("a body");
        let text = format!("{body:?}");
        assert!(text.contains("[REDACTED]") && !text.contains("CANARY"), "{text}");
    }
}
