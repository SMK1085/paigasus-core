// SPDX-License-Identifier: Apache-2.0

//! The data and the text of the Bash tool description (SMA-925, spec §5.6).
//!
//! The text never holds a secret, a seal, a socket path or a host path. It holds the names and
//! the host patterns of the active credentials of the principal, and the egress domains of the
//! agent. `/workspace` is the only path that it names.

use async_trait::async_trait;
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::ports::AgentRegistry;
use paigasus_egress_core::{CredentialState, CredentialVault, HostPattern, covered_by, parse_domain_pattern};
use sea_orm::DatabaseConnection;
use uuid::Uuid;

use crate::adapters::persistence::agent_registry::PgAgentRegistry;
use crate::adapters::persistence::credential_store::PgCredentialStore;

/// One active credential, as the description shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CredentialLine {
    pub name: String,
    pub hosts: Vec<String>,
    pub placeholder_env: Option<String>,
}

/// What the description lists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DescriptionData {
    pub credentials: Vec<CredentialLine>,
    pub egress_domains: Vec<String>,
}

/// The source of the description data.
#[async_trait]
pub trait DescriptionSource: Send + Sync {
    /// The active credentials of (`org`, `principal`), and the egress domains of the agent that
    /// the `[egress].allow_domains` limit covers.
    async fn read(&self, org: Uuid, principal: Uuid, agent: &AgentId) -> Result<DescriptionData, String>;
}

/// The description source on the Postgres stores.
#[derive(Debug, Clone)]
pub struct PgDescriptionSource {
    credentials: PgCredentialStore,
    agents: PgAgentRegistry,
    limit: Vec<HostPattern>,
    max_credentials: u32,
}

impl PgDescriptionSource {
    #[must_use]
    pub fn new(db: DatabaseConnection, limit: Vec<HostPattern>, max_credentials: u32) -> Self {
        Self {
            credentials: PgCredentialStore::new(db.clone()),
            agents: PgAgentRegistry::new(db),
            limit,
            max_credentials,
        }
    }
}

#[async_trait]
impl DescriptionSource for PgDescriptionSource {
    async fn read(&self, org: Uuid, principal: Uuid, agent: &AgentId) -> Result<DescriptionData, String> {
        let records = self.credentials.list(org, Some(principal), None, self.max_credentials).await.map_err(|e| e.to_string())?;
        let credentials = records
            .into_iter()
            .filter(|r| r.state == CredentialState::Active)
            .map(|r| CredentialLine {
                name: r.name,
                hosts: r.display.hosts.iter().map(ToString::to_string).collect(),
                placeholder_env: r.display.placeholder_env,
            })
            .collect();
        let record = self.agents.get(agent.uuid()).await.map_err(|e| e.to_string())?;
        // The agent id comes from the claim, so a missing row or another org is not expected. Then the
        // list is empty: the description never shows the domains of another org.
        let domains = match record {
            Some(r) if r.definition.id.org() == org => r.egress_domains,
            Some(_) => {
                tracing::debug!(agent = %agent.uuid(), "the agent of the sandbox description is in another org; the description lists no egress domain");
                Vec::new()
            }
            None => {
                tracing::debug!(agent = %agent.uuid(), "the agent of the sandbox description has no row; the description lists no egress domain");
                Vec::new()
            }
        };
        let egress_domains = domains.into_iter().filter(|d| parse_domain_pattern(d).is_ok_and(|p| covered_by(&p, &self.limit))).collect();
        Ok(DescriptionData { credentials, egress_domains })
    }
}

/// The description of the Bash tool for one run.
#[must_use]
pub fn bash_description(d: &DescriptionData) -> String {
    let mut text = String::from(
        "Run one shell command with `sh -c` in a sandbox. The result holds the output and the exit code.\n\
         \n\
         Network: the sandbox can use HTTPS through the proxy only. The proxy adds the credential to a request. \
         The environment holds a placeholder value for a credential. It never holds the secret.\n\
         \n\
         Files: `/workspace` is the working directory. It is empty at the start of each run. \
         The host deletes it at the end of the run.\n\
         \n\
         Credentials:\n",
    );
    if d.credentials.is_empty() {
        text.push_str("none\n");
    }
    for c in &d.credentials {
        text.push_str(&format!("- {}: {}", c.name, c.hosts.join(", ")));
        if let Some(env) = &c.placeholder_env {
            text.push_str(&format!(" (env {env})"));
        }
        text.push('\n');
    }
    text.push_str("\nOther allowed domains:\n");
    if d.egress_domains.is_empty() {
        text.push_str("none\n");
    }
    for domain in &d.egress_domains {
        text.push_str(&format!("- {domain}\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DescriptionData {
        DescriptionData {
            credentials: vec![
                CredentialLine {
                    name: "github".to_owned(),
                    hosts: vec!["api.github.com:443".to_owned(), "*.githubusercontent.com:443".to_owned()],
                    placeholder_env: Some("GITHUB_TOKEN".to_owned()),
                },
                CredentialLine {
                    name: "plain".to_owned(),
                    hosts: vec!["api.example.com:443".to_owned()],
                    placeholder_env: None,
                },
            ],
            egress_domains: vec!["pypi.org".to_owned(), "*.npmjs.org".to_owned()],
        }
    }

    #[test]
    fn the_description_lists_names_hosts_and_placeholders() {
        let text = bash_description(&data());
        for want in [
            "github",
            "plain",
            "api.github.com:443",
            "*.githubusercontent.com:443",
            "api.example.com:443",
            "GITHUB_TOKEN",
            "pypi.org",
            "*.npmjs.org",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(!text.contains("none"), "{text}");
    }

    #[test]
    fn an_empty_list_says_none() {
        let text = bash_description(&DescriptionData::default());
        assert_eq!(text.matches("none").count(), 2, "{text}");
        let only_domains = bash_description(&DescriptionData {
            credentials: Vec::new(),
            egress_domains: vec!["pypi.org".to_owned()],
        });
        assert_eq!(only_domains.matches("none").count(), 1);
    }

    #[test]
    fn the_description_says_the_workspace_is_new_each_run() {
        let text = bash_description(&data());
        assert!(text.contains("`/workspace`"));
        assert!(text.contains("empty at the start of each run"), "{text}");
        assert!(text.contains("deletes it at the end of the run"), "{text}");
    }

    #[test]
    fn the_description_holds_no_path_but_workspace() {
        let text = bash_description(&data());
        for bad in ["/run/", ".sock", "ca-bundle", "/var/", "/etc/", "/home/", "/tmp"] {
            assert!(!text.contains(bad), "{bad}: {text}");
        }
        for word in text.split_whitespace().filter(|w| w.contains('/')) {
            let w = word.trim_matches(|c: char| matches!(c, '`' | ',' | '.' | '(' | ')'));
            assert_eq!(w, "/workspace", "{text}");
        }
    }
}
