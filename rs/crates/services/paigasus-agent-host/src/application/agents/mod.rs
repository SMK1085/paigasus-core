// SPDX-License-Identifier: Apache-2.0

//! The application service of the agent API (SMA-852 spec §6.2, §6.5, §6.7).
//!
//! The order in every method (spec §6.5):
//! 1. Find the target org: the org of the request, or the row that `registry.get*` reads by id.
//!    A row whose org differs from [`ResourceKey::org`] counts as no row.
//! 2. No row: [`deny_unknown`] with the action of the call (the probe), then `Forbidden`.
//! 3. [`authorize_org`] with the action of the call: the key scope, then the self-query.
//! 4. The page size and the page token.
//! 5. The field rules, then the model, then the tools.
//! 6. The registry call. A create or an update on a gateway model gives the registry the
//!    one-organization rule (SMA-851 D3): the registry checks it in the transaction of the write.
//!
//! So a caller without the right gets `Forbidden` also for a request with bad field values, and an
//! unknown id, an id of another org, a key of another org and a missing right give the same answer.
//! This holds for the rules of `AgentAdmin`. The transports parse the org PRN, the principal PRN,
//! the ids and the JSON body of the caller before `AgentAdmin` runs, so a field that does not
//! parse gives a 400 first. That parse reads only the input of the caller.

pub mod error;
pub mod page_token;

use std::collections::HashSet;
use std::sync::Arc;

use paigasus_agent_host_core::context::{ContextPolicy, ModelLimits};
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId};
use paigasus_agent_host_core::ports::{AgentRegistry, IdSource, RunCapabilities};
use paigasus_agent_host_core::registry::{
    AGENT_NAME_MAX_CHARS, AgentFields, AgentRecord, AgentWrite, GatewayModels, INSTRUCTIONS_MAX_BYTES, InboxRecord, PAGE_SIZE_DEFAULT, PAGE_SIZE_MAX, PageRequest, RegistryError, ServedModels,
};
use paigasus_agent_host_core::timer::TimerToolName;
use paigasus_egress_core::{HostPattern, covered_by, parse_domain_pattern};
use uuid::Uuid;

pub use self::error::{AdminError, MemoryLimit};
use crate::adapters::helikon::model_catalog::ModelCatalog;
use crate::adapters::iam::{AvailableProvider, Iam};
use crate::application::auth::{Caller, MANAGE_AGENTS_ACTION, READ_AGENTS_ACTION, authorize_org, check_bind, deny_unknown};
use crate::application::sandbox::BASH_TOOL_NAME;

/// The most egress domains of one agent.
const EGRESS_DOMAINS_MAX: usize = 64;

/// The id of a row that a call names. `org` is the org of the PRN over gRPC, and `None` over
/// REST (a bare uuid). A row of another org is handled exactly as an unknown id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceKey {
    pub id: Uuid,
    pub org: Option<Uuid>,
}

/// What a new agent of one organization can use. `create` accepts each value. `models` holds only
/// the models that [`AgentAdmin::check_model`] admits for the organization, so it is empty for an
/// organization other than the host organization of the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOptions {
    pub models: Vec<String>,
    pub tools: Vec<String>,
    /// The `[egress].allow_domains` limit as domain patterns. Empty with no `[egress]`.
    pub egress_allow_domains: Vec<String>,
    /// `true` when another organization uses the gateway, so a gateway model gives a refusal.
    pub gateway_org_taken: bool,
}

/// The agent API rules over the registry port. The gRPC service and the REST routes call this
/// service. They do not call the port.
pub struct AgentAdmin {
    registry: Arc<dyn AgentRegistry>,
    capabilities: Arc<dyn RunCapabilities>,
    iam: Arc<dyn Iam>,
    ids: Arc<dyn IdSource>,
    gateway: GatewayModels,
    /// The `[egress].allow_domains` limit. `None` when the host has no `[egress]` section.
    egress: Option<Vec<HostPattern>>,
    /// `true` when the host has a `[sandbox]` section. Only the config counts, not the probe.
    sandbox_configured: bool,
    /// The live model catalog (SMA-986). `None` for a host with no `[gateway]`: only the fixed test model exists.
    catalog: Option<Arc<ModelCatalog>>,
}

impl AgentAdmin {
    /// `gateway` holds the catalog model names (SMA-851 D3, SMA-986). It is empty when the host has no
    /// gateway, and then no write checks the one-organization rule.
    #[must_use]
    pub fn new(registry: Arc<dyn AgentRegistry>, capabilities: Arc<dyn RunCapabilities>, iam: Arc<dyn Iam>, ids: Arc<dyn IdSource>, gateway: GatewayModels) -> Self {
        Self {
            registry,
            capabilities,
            iam,
            ids,
            gateway,
            egress: None,
            sandbox_configured: false,
            catalog: None,
        }
    }

    /// Sets the live model catalog (SMA-986 spec §5.6, C13). A write on a model that the catalog
    /// does not serve is then refused with `ModelRegistryUnavailable` while the catalog has no
    /// list, with `UnknownModel` in an org other than the host org, and with
    /// `ModelProviderUnsupported` for a model of another provider.
    #[must_use]
    pub fn with_catalog(mut self, catalog: Arc<ModelCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// Tells the service whether the host has a `[sandbox]` section. Without it, a write that
    /// lists the `Bash` tool is refused.
    #[must_use]
    pub fn with_sandbox(mut self, configured: bool) -> Self {
        self.sandbox_configured = configured;
        self
    }

    /// Sets the `[egress].allow_domains` limit. Without it, a write that names an egress domain
    /// is refused.
    #[must_use]
    pub fn with_egress_limit(mut self, limit: Vec<HostPattern>) -> Self {
        self.egress = Some(limit);
        self
    }

    /// The IAM link. The transports authenticate the caller through it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// Create an agent in `org`.
    pub async fn create(&self, caller: &Caller, org: Uuid, write: AgentWrite) -> Result<AgentRecord, AdminError> {
        authorize_org(self.iam.as_ref(), caller, org, MANAGE_AGENTS_ACTION).await?;
        let fields = write.resolve(&ContextPolicy::default(), &[]);
        self.check_fields(org, &fields)?;
        self.check_egress(&fields.egress_domains)?;
        let id = AgentId::new(org, self.ids.new_uuid());
        let record = self.registry.create(&id, &fields, self.gateway.rule_for(&fields.model_id)).await?;
        log_agent_write("CreateAgent", caller, &record);
        Ok(record)
    }

    /// The options of a new agent in `org`. It needs the right of `create`. While the catalog has
    /// no list, or no limits yet for a served model, and no model is usable, the answer is
    /// `ModelRegistryUnavailable`, not an empty list.
    pub async fn options(&self, caller: &Caller, org: Uuid) -> Result<AgentOptions, AdminError> {
        authorize_org(self.iam.as_ref(), caller, org, MANAGE_AGENTS_ACTION).await?;
        // The rules of `create`: admission first, then the room for the default policy, with the
        // limits that admission read.
        let policy = ContextPolicy::default();
        // Read `ready` before the names. A first refresh sets it before the registry holds the
        // models, so the names of the catalog are checked too.
        let ready = self.catalog.as_ref().is_none_or(|catalog| catalog.is_ready());
        let mut names = self.capabilities.model_ids();
        if let Some(catalog) = &self.catalog {
            names.extend(catalog.names().iter().cloned());
            names.sort();
            names.dedup();
        }
        let mut unavailable = false;
        let models: Vec<String> = names
            .into_iter()
            .filter(|model| match self.check_model(org, model) {
                Ok(limits) => policy.validate(limits).is_ok(),
                Err(error) => {
                    unavailable |= error == AdminError::ModelRegistryUnavailable;
                    false
                }
            })
            .collect();
        // The host cannot say yet which models it has. An empty list would say that it has none
        // for this organization.
        if models.is_empty() && (!ready || unavailable) {
            return Err(AdminError::ModelRegistryUnavailable);
        }
        let mut tools = self.capabilities.tool_names();
        if !self.sandbox_configured {
            tools.retain(|tool| tool != BASH_TOOL_NAME);
        }
        // `host()` keeps the `*.` of a wildcard and has no port, which `parse_domain_pattern` needs.
        // The config accepts a repeat and `create` refuses one. The first occurrence stays.
        let mut seen = HashSet::new();
        let egress_allow_domains = self.egress.iter().flatten().map(HostPattern::host).filter(|host| seen.insert(*host)).map(str::to_owned).collect();
        let gateway_org_taken = !self.gateway.names().is_empty() && self.registry.gateway_org_taken(org, &self.gateway).await?;
        Ok(AgentOptions {
            models,
            tools,
            egress_allow_domains,
            gateway_org_taken,
        })
    }

    /// Read an agent.
    pub async fn get(&self, caller: &Caller, agent: ResourceKey) -> Result<AgentRecord, AdminError> {
        self.authorized_agent(caller, agent, READ_AGENTS_ACTION).await
    }

    /// List the agents of `org`, in order of id. It returns the next page token, or `None` on the
    /// last page.
    pub async fn list(&self, caller: &Caller, org: Uuid, include_archived: bool, page_size: u32, page_token: &str) -> Result<(Vec<AgentRecord>, Option<String>), AdminError> {
        authorize_org(self.iam.as_ref(), caller, org, READ_AGENTS_ACTION).await?;
        let size = page_size_of(page_size)?;
        let after = page_token::decode(page_token, org, include_archived)?;
        let page = self.registry.list(org, include_archived, PageRequest { size, after }).await?;
        let next = page.next_after.map(|last| page_token::encode(org, include_archived, last));
        Ok((page.items, next))
    }

    /// Replace the fields of an agent. `version` is the version that the caller read. A policy
    /// field that the caller leaves out keeps its stored value. The registry merges the policy
    /// in the transaction of the write, under a row lock, and runs the policy rule on the merged
    /// result before the commit (ruling A15). This method never reads the policy to merge it.
    pub async fn update(&self, caller: &Caller, agent: ResourceKey, version: u64, write: AgentWrite) -> Result<AgentRecord, AdminError> {
        let row = self.authorized_agent(caller, agent, MANAGE_AGENTS_ACTION).await?;
        let limits = self.check_text_fields(row.definition.id.org(), &write.name, &write.model_id, &write.instructions, &write.tool_names)?;
        if let Some(domains) = &write.egress_domains {
            self.check_egress(domains)?;
        }
        // The rule uses the limits that admission read. A catalog refresh can run while the
        // registry waits for the row lock; a second read could then find no limits and skip the
        // bound of the summary tokens.
        let policy_rule = move |fields: &AgentFields| check_policy(fields, limits).map_err(RegistryError::Invalid);
        let record = self.registry.update(&row.definition.id, version, &write, self.gateway.rule_for(&write.model_id), &policy_rule).await?;
        log_agent_write("UpdateAgent", caller, &record);
        Ok(record)
    }

    /// Archive an agent.
    pub async fn archive(&self, caller: &Caller, agent: ResourceKey) -> Result<AgentRecord, AdminError> {
        let row = self.authorized_agent(caller, agent, MANAGE_AGENTS_ACTION).await?;
        let record = self.registry.archive(&row.definition.id).await?;
        log_agent_write("ArchiveAgent", caller, &record);
        Ok(record)
    }

    /// Bind a new inbox of `principal` to an agent. IAM first checks that the caller may bind
    /// the principal (spec 5.11).
    pub async fn create_inbox(&self, caller: &Caller, agent: ResourceKey, principal: PrincipalId) -> Result<InboxRecord, AdminError> {
        let row = self.authorized_agent(caller, agent, MANAGE_AGENTS_ACTION).await?;
        let agent_id = &row.definition.id;
        check_bind(self.iam.as_ref(), caller, agent_id.org(), &principal).await?;
        let id = InboxId::new(agent_id.org(), self.ids.new_uuid());
        let record = self.registry.create_inbox(&id, agent_id, &principal).await?;
        tracing::info!(
            action = "CreateInbox",
            principal = %caller.principal.as_prn().canonical(),
            agent = %agent_id.as_prn().canonical(),
            inbox = %record.inbox.id().as_prn().canonical(),
            version = row.version,
            "the agent registry changed"
        );
        Ok(record)
    }

    /// Read an inbox.
    pub async fn get_inbox(&self, caller: &Caller, inbox: ResourceKey) -> Result<InboxRecord, AdminError> {
        let row = self.registry.get_inbox(inbox.id).await?.filter(|r| in_org(inbox, r.inbox.org()));
        let Some(row) = row else {
            return Err(deny_unknown(self.iam.as_ref(), caller, READ_AGENTS_ACTION).await.into());
        };
        authorize_org(self.iam.as_ref(), caller, row.inbox.org(), READ_AGENTS_ACTION).await?;
        Ok(row)
    }

    /// List the inboxes of an agent, in order of id. An unknown agent, or an agent of another org,
    /// gives the probe answer, never an empty page.
    pub async fn list_inboxes(&self, caller: &Caller, agent: ResourceKey, page_size: u32, page_token: &str) -> Result<(Vec<InboxRecord>, Option<String>), AdminError> {
        let row = self.authorized_agent(caller, agent, READ_AGENTS_ACTION).await?;
        let agent_id = &row.definition.id;
        let size = page_size_of(page_size)?;
        let after = page_token::decode(page_token, agent_id.uuid(), false)?;
        let page = self.registry.list_inboxes(agent_id, PageRequest { size, after }).await?;
        let next = page.next_after.map(|last| page_token::encode(agent_id.uuid(), false, last));
        Ok((page.items, next))
    }

    /// Spec §6.5 steps 1 to 3 for an agent by id: read the row (a row of another org is no row),
    /// probe on no row, then authorize `action` on the org of the row.
    async fn authorized_agent(&self, caller: &Caller, agent: ResourceKey, action: &'static str) -> Result<AgentRecord, AdminError> {
        let row = self.registry.get(agent.id).await?.filter(|r| in_org(agent, r.definition.id.org()));
        let Some(row) = row else {
            return Err(deny_unknown(self.iam.as_ref(), caller, action).await.into());
        };
        authorize_org(self.iam.as_ref(), caller, row.definition.id.org(), action).await?;
        Ok(row)
    }

    /// The field rules, then the model, then the tools (spec §6.7). The error names the field,
    /// the model or the tool, never the rest of the caller's value.
    fn check_fields(&self, org: Uuid, fields: &AgentFields) -> Result<(), AdminError> {
        let limits = self.check_text_fields(org, &fields.name, &fields.model_id, &fields.instructions, &fields.tool_names)?;
        check_policy(fields, limits).map_err(AdminError::InvalidField)
    }

    /// The rules of the name, the instructions, the model and the tools. `org` is the org of the
    /// agent. It returns the token limits of the model that [`Self::check_model`] read.
    fn check_text_fields(&self, org: Uuid, name: &str, model_id: &str, instructions: &str, tool_names: &[String]) -> Result<Option<ModelLimits>, AdminError> {
        let name_chars = name.chars().count();
        if !(1..=AGENT_NAME_MAX_CHARS).contains(&name_chars) || name.chars().any(char::is_control) || name.trim() != name {
            return Err(AdminError::InvalidField("name"));
        }
        if !(1..=INSTRUCTIONS_MAX_BYTES).contains(&instructions.len()) || instructions.contains('\0') {
            return Err(AdminError::InvalidField("instructions"));
        }
        let mut seen = HashSet::with_capacity(tool_names.len());
        if !tool_names.iter().all(|t| seen.insert(t.as_str())) {
            return Err(AdminError::InvalidField("tools"));
        }
        // The timer tools come as a set: an agent that makes a timer must also list and cancel timers.
        let has = |tool: TimerToolName| tool_names.iter().any(|t| t == tool.as_str());
        if (has(TimerToolName::ScheduleFollowUp) || has(TimerToolName::CreateSchedule)) && !(has(TimerToolName::ListTimers) && has(TimerToolName::CancelTimer)) {
            return Err(AdminError::InvalidField("tools"));
        }
        let limits = self.check_model(org, model_id)?;
        if let Some(tool) = tool_names.iter().find(|t| !self.capabilities.has_tool(t)) {
            return Err(AdminError::UnknownTool(tool.clone()));
        }
        // On an update, `tool_names` is the full list, so this is the merged value.
        if !self.sandbox_configured && tool_names.iter().any(|t| t == BASH_TOOL_NAME) {
            return Err(AdminError::SandboxNotConfigured);
        }
        Ok(limits)
    }

    /// The model of an agent in `org`. Without a catalog: a registered model. With the catalog
    /// (SMA-986 C13): a fixed model (the test model) or a catalog model, in the host org only.
    /// The run checks the host org for every model once the catalog is ready, so admission must
    /// refuse what the run refuses: a fixed model outside the host org is `UnknownModel`, as a
    /// catalog model is. Before the first list, a fixed model passes in any org, as at run time.
    /// While the catalog has no list, an unregistered model is `ModelRegistryUnavailable`. A
    /// model that IAM lists with another provider is `ModelProviderUnsupported`.
    ///
    /// It returns the token limits of the model, read once. The policy rule uses this value and
    /// does not read the limits again. A catalog model always has limits here.
    fn check_model(&self, org: Uuid, model_id: &str) -> Result<Option<ModelLimits>, AdminError> {
        let unknown = || AdminError::UnknownModel(model_id.to_owned());
        let Some(catalog) = &self.catalog else {
            return if self.capabilities.has_model(model_id) {
                Ok(self.capabilities.model_limits(model_id))
            } else {
                Err(unknown())
            };
        };
        if catalog.is_fixed(model_id) {
            if catalog.is_ready() && catalog.host_org() != Some(org) {
                return Err(unknown()); // SMA-986 fixed-model host-org check
            }
            return Ok(self.capabilities.model_limits(model_id));
        }
        let in_catalog = catalog.names().iter().any(|n| n == model_id);
        if !catalog.is_ready() {
            return Err(AdminError::ModelRegistryUnavailable);
        }
        if catalog.host_org() != Some(org) {
            return Err(unknown());
        }
        if in_catalog {
            // A refresh publishes the name before the limits. Without the limits, the policy check
            // cannot bound the summary tokens, so the model is not admitted yet.
            return catalog.limits(model_id).map(Some).ok_or(AdminError::ModelRegistryUnavailable);
        }
        match catalog.provider_of(model_id) {
            Some(provider) if provider != AvailableProvider::Anthropic => Err(AdminError::ModelProviderUnsupported(provider.as_str().to_owned())),
            _ => Err(unknown()),
        }
    }

    /// The egress domains: at most 64, no repeat, each a valid domain pattern that the
    /// `[egress].allow_domains` limit covers. With no limit, any entry is refused.
    fn check_egress(&self, domains: &[String]) -> Result<(), AdminError> {
        const INVALID: AdminError = AdminError::InvalidField("egress_domains");
        if domains.is_empty() {
            return Ok(());
        }
        let (true, Some(limit)) = (domains.len() <= EGRESS_DOMAINS_MAX, &self.egress) else {
            return Err(INVALID);
        };
        let mut seen = HashSet::with_capacity(domains.len());
        for entry in domains {
            let pattern = parse_domain_pattern(entry).map_err(|_| INVALID)?;
            if !seen.insert(entry.as_str()) || !covered_by(&pattern, limit) {
                return Err(INVALID);
            }
        }
        Ok(())
    }
}

/// The policy rule: the range of the budget, and the room of the model of `fields`. `limits` are
/// the limits that admission read for `fields.model_id`. It runs last. On an update it runs in the
/// registry, on the merged fields; the merge keeps the model of the write.
fn check_policy(fields: &AgentFields, limits: Option<ModelLimits>) -> Result<(), &'static str> {
    fields.context.validate(limits)
}

/// Is a row of `row_org` the row that `key` names? A key with no org (REST) names every org.
fn in_org(key: ResourceKey, row_org: Uuid) -> bool {
    key.org.is_none_or(|org| org == row_org)
}

/// The page size of a request: `0` is the default, `1..=PAGE_SIZE_MAX` is kept, and a larger
/// value is [`AdminError::InvalidPagination`].
pub(crate) fn page_size_of(requested: u32) -> Result<u32, AdminError> {
    match requested {
        0 => Ok(PAGE_SIZE_DEFAULT),
        size if size <= PAGE_SIZE_MAX => Ok(size),
        _ => Err(AdminError::InvalidPagination),
    }
}

/// The info log of an agent write (spec §6.5). It never logs the instructions.
fn log_agent_write(action: &'static str, caller: &Caller, record: &AgentRecord) {
    tracing::info!(
        action,
        principal = %caller.principal.as_prn().canonical(),
        agent = %record.definition.id.as_prn().canonical(),
        version = record.version,
        "the agent registry changed"
    );
}

#[cfg(test)]
mod tests;
