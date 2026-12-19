// SPDX-License-Identifier: Apache-2.0

//! The compiled-policy fetch for the gateway (SMA-775, spec section 9.3). Both reads return
//! stored versions as they are. They hold no lock and write no audit entry.

use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::tool_grant::{ToolGrantSetVersion, split_served};
use paigasus_iam_core::tool_policy::{McpServer, ToolPolicySetKey, ToolPolicySettings, ToolPolicyVersion};
use paigasus_iam_core::{AccessRequest, Action, Clock, Effect, IdGenerator, RequestContext};
use paigasus_kernel::Prn;
use uuid::Uuid;

use super::ToolPolicyService;
use crate::application::error::TenancyError;

/// What the gateway reads for one tenant.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTenant {
    /// The requested version of the tenant set. `None` when the tenant has no live version.
    pub set: Option<ToolPolicyVersion>,
    /// The tool grant rules that go with `set`. `None` when `set` is `None`, and when the grants
    /// have no version yet. They are served only with a tenant set (spec section 5.6).
    pub grants: Option<ToolGrantSetVersion>,
    /// The settings of the tenant. The default of an absent row is `off` and `closed`.
    pub settings: ToolPolicySettings,
    /// The live version of the platform floor. 0 when the floor has no live version.
    pub floor_version: u64,
    /// The enabled MCP servers of the tenant, sorted by label key. A disabled server is not in
    /// the list, so the gateway treats its label as unknown. Read after the floor version. Empty
    /// when the caller does not hold `ReadMcpServers` at the organization.
    pub mcp_servers: Vec<McpServer>,
}

impl<I: IdGenerator, C: Clock> ToolPolicyService<I, C> {
    /// The compiled tenant set (`version = None` is the live version), its tool grant rules, the
    /// settings and the live floor version. A requested version is the served version
    /// `(tenant << 32) | grants`; grants part 0 means no grant rules. Authorized as `ReadCompiledToolPolicies` at the organization.
    /// `tool-policy-version-not-found` for a version that is not stored or not readable.
    ///
    /// The three reads are not one snapshot. The settings are read first, then the set, then the
    /// floor version. A first enable writes the starter set and the new mode in one transaction.
    /// With this order, the only tear that a concurrent first enable can cause is the starter set
    /// with mode `off`. That tear is harmless. The reverse order could return no set with mode
    /// `log_only` or `enforce`. The gateway version token names exactly what this call returned,
    /// and the outbox event of the concurrent commit causes a fresh load.
    ///
    /// The enabled MCP servers are read last, after the floor version. A registry write in
    /// between enqueues `iam.policy.mcp_servers.changed`, which also causes a fresh load.
    ///
    /// **The MCP servers are admin-only (spec section 5.1.1).** A URL path can name a private
    /// system. So the list is filled only when the caller also holds `ReadMcpServers` at the
    /// organization (`tool_policy_reader`, the gateway service role). For another caller, for
    /// example `agent_host`, the list is empty, and that is not an error. This check is a filter,
    /// not an enforcement point: it writes no audit entry, so each fetch of an agent host does
    /// not add a denial row. It also neither reads nor writes the decision cache: a cached Allow
    /// is never audited again, so a cached filter decision would hide the audit event of a later
    /// `ListMcpServers` by the same principal.
    pub async fn get_compiled(&self, actor: &Prn, org: Uuid, version: Option<u64>) -> Result<CompiledTenant, TenancyError> {
        let org_prn = self.authorize_org(actor, org, Action::ReadCompiledToolPolicies).await?;
        let settings = self.repo.settings(org).await?.unwrap_or_else(ToolPolicySettings::default_for_absent_row);
        // The served version packs two parts: `(tenant << 32) | grants` (spec section 5.6). A raw
        // pre-rollout number has tenant part 0, so it names no tenant version.
        let (tenant_part, grants_part) = match version {
            None => (None, None),
            Some(served) => {
                let (t, g) = split_served(served);
                (Some(t), Some(g))
            }
        };
        let set = self.read_version(&ToolPolicySetKey::Tenant(org), tenant_part).await?;
        let grants = match (&set, grants_part) {
            (None, _) => None,
            (Some(_), None) => self.grants.repo().live(org).await?,
            (Some(_), Some(0)) => None,
            (Some(_), Some(g)) => Some(self.grants.repo().version(org, g).await?.ok_or(TenancyError::ToolPolicyVersionNotFound)?),
        };
        let floor_version = self.repo.state(&ToolPolicySetKey::Floor).await?.live_version;
        let mcp_servers = if self.may_read_mcp_servers(actor, &org_prn).await? {
            self.mcp.list(org).await?.into_iter().filter(|s| s.enabled).collect()
        } else {
            Vec::new()
        };
        Ok(CompiledTenant {
            set,
            grants,
            settings,
            floor_version,
            mcp_servers,
        })
    }

    /// Whether `actor` holds `ReadMcpServers` at `org_prn`. The decision writes no audit entry
    /// and does not use the decision cache.
    async fn may_read_mcp_servers(&self, actor: &Prn, org_prn: &Prn) -> Result<bool, TenancyError> {
        let req = AccessRequest {
            principal: actor.clone(),
            action: Action::ReadMcpServers,
            resource: org_prn.clone(),
            context: RequestContext::empty(),
        };
        Ok(self.authorize.decide_uncached_unaudited(&req).await?.effect == Effect::Allow)
    }

    /// The compiled floor (`version = None` is the live version). Authorized as
    /// `ReadCompiledToolPolicies` at `root_prn()`, never at a PRN from the request.
    pub async fn get_compiled_floor(&self, actor: &Prn, version: Option<u64>) -> Result<Option<ToolPolicyVersion>, TenancyError> {
        self.authorize.check(actor, Action::ReadCompiledToolPolicies, &root_prn()).await?;
        self.read_version(&ToolPolicySetKey::Floor, version).await
    }
}
