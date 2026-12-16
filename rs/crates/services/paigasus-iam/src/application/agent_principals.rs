// SPDX-License-Identifier: Apache-2.0

//! `AgentPrincipalService`: the two principal checks of an agent run (SMA-793, spec §5.10 and
//! §5.11).
//!
//! - [`AgentPrincipalService::check_agent_principal`] answers the run-start question of the agent
//!   host: is the principal of the run in the organization, and is it active? The caller needs
//!   `Action::CheckAgentPrincipals` on the organization. The answer holds no other data.
//! - [`AgentPrincipalService::check_principal_bind`] answers the inbox-bind question with the
//!   caller's own credential: may this caller bind an inbox to this principal?
//!
//! **The standing rule (§5.10).** `in_org` for a user: a membership row, or a role grant with
//! `GrantScope::Node`, at the organization or at a node under it. A `GrantScope::Root` grant (a
//! platform admin) does not count. The organization creator holds `org_admin` at the
//! organization, so the creator is in it. `in_org` for a service account: the owner node is the
//! organization or a node under it, and the owner node is effectively active. In both cases the
//! organization must be effectively active. `active`: the principal's own status is `Active`. A
//! missing principal is `{ in_org: false, active: false }`. A principal that is not in the
//! organization gets the same answer, so `active` reveals nothing about principals of other
//! organizations. The agent host ends the run on either `false`.
//!
//! **Which organization a node is in.** Each node that this rule reads comes from storage: a
//! membership row, a role grant or the owner of a service account. The PRN of a stored team or
//! project always carries its organization (`TeamId::org_uuid`, `ProjectId::org_uuid`), and no
//! code moves a node to another parent (the F1 invariant of `tenancy_nodes`).
//!
//! **The stored-PRN rule for the principal.** A principal row stores the canonical PRN of
//! `PrincipalId::from_uuid`. A request PRN with a region or an organization slot is not that PRN,
//! so both checks treat it as a missing principal. Then a forged PRN cannot pass a check in the
//! name of the stored principal.
//!
//! **The bind answer (§5.11).** The caller itself passes when the standing rule holds, with no
//! `CheckAgentPrincipals`. A service account passes when the caller passes every D15 check of a
//! key issue at the organization ([`KeyIssueGuard`], the same code as `ApiKeyService::issue`).
//! The owner of the service account must be in the organization of the agent (the run-start
//! test), or the bind is refused before D15 runs. Every other principal is refused: an organization admin cannot bind another user. "Not found"
//! and "not allowed" give the same `false`, so the answer does not tell which principals exist.
//! Other errors (a storage failure) go up.

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::key_issue_guard::KeyIssueGuard;
use crate::application::pagination::MAX_LIMIT;
use crate::application::tenancy_nodes::TenancyNodes;
use paigasus_iam_core::{
    Action, GrantScope, MembershipRepository, NodeStatus, NodeView, Organization, PrincipalId, PrincipalKind, PrincipalRepository, PrincipalStatus, RoleGrantStore, ServiceAccountRepository,
    TenancyNodeRef,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// The answer of [`AgentPrincipalService::check_agent_principal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentPrincipalStanding {
    pub in_org: bool,
    pub active: bool,
    /// The stored kind of the principal. It is `None` whenever `in_org` is false, so the answer
    /// does not tell the caller the kind of a principal of another org.
    pub kind: Option<PrincipalKind>,
}

impl AgentPrincipalStanding {
    const MISSING: Self = Self {
        in_org: false,
        active: false,
        kind: None,
    };
}

/// The principal checks of an agent run. See the module docs.
#[derive(Clone)]
pub struct AgentPrincipalService {
    nodes: TenancyNodes,
    principals: Arc<dyn PrincipalRepository>,
    service_accounts: Arc<dyn ServiceAccountRepository>,
    memberships: Arc<dyn MembershipRepository>,
    grants: Arc<dyn RoleGrantStore>,
    authorize: Authorize,
    guard: Arc<KeyIssueGuard>,
}

/// Named-field constructor params for [`AgentPrincipalService::new`].
pub(crate) struct AgentPrincipalServiceDeps {
    pub nodes: TenancyNodes,
    pub principals: Arc<dyn PrincipalRepository>,
    pub service_accounts: Arc<dyn ServiceAccountRepository>,
    pub memberships: Arc<dyn MembershipRepository>,
    pub grants: Arc<dyn RoleGrantStore>,
    pub authorize: Authorize,
    /// The guard of `ApiKeyService::issue` (`ApiKeyService::issue_guard`), not a second one.
    pub guard: Arc<KeyIssueGuard>,
}

/// The organization that a stored tenancy node is in.
fn org_of(node: &TenancyNodeRef) -> Uuid {
    match node {
        TenancyNodeRef::Organization(id) => id.uuid(),
        TenancyNodeRef::Team(id) => id.org_uuid(),
        TenancyNodeRef::Project(id) => id.org_uuid(),
    }
}

/// The request PRN is the PRN that the principal row stores (module docs).
fn is_stored_form(principal: &PrincipalId) -> bool {
    principal.canonical() == PrincipalId::from_uuid(principal.uuid()).canonical()
}

/// `NotFound` and a permission denial are one answer at the bind (module docs).
fn refused(err: &TenancyError) -> bool {
    matches!(err, TenancyError::NotFound | TenancyError::Forbidden)
}

impl AgentPrincipalService {
    pub(crate) fn new(deps: AgentPrincipalServiceDeps) -> Self {
        Self {
            nodes: deps.nodes,
            principals: deps.principals,
            service_accounts: deps.service_accounts,
            memberships: deps.memberships,
            grants: deps.grants,
            authorize: deps.authorize,
            guard: deps.guard,
        }
    }

    /// The run-start check (§5.10). `actor` needs `CheckAgentPrincipals` on the stored
    /// organization `org`. An unknown organization is `NotFound`.
    pub async fn check_agent_principal(&self, actor: &Prn, principal: &PrincipalId, org: Uuid) -> Result<AgentPrincipalStanding, TenancyError> {
        let org_view = self.nodes.orgs.find(org).await?.ok_or(TenancyError::NotFound)?;
        self.authorize.check(actor, Action::CheckAgentPrincipals, org_view.node.id.prn()).await?;
        self.standing(principal, &org_view).await
    }

    /// The inbox-bind check (§5.11), with the caller's own credential. `Ok(false)` for "not
    /// found" and "not allowed" alike.
    pub async fn check_principal_bind(&self, actor: &Prn, principal: &PrincipalId, org: Uuid) -> Result<bool, TenancyError> {
        let Some(org_view) = self.nodes.orgs.find(org).await? else {
            return Ok(false);
        };
        if principal.canonical() == actor.canonical() {
            let standing = self.standing(principal, &org_view).await?;
            return Ok(standing.in_org && standing.active);
        }
        if !is_stored_form(principal) {
            return Ok(false);
        }
        // The owner-org rule: a service account of another org is refused before D15 runs, with
        // the same `false` as a missing one. The test is the one of the run start.
        if !self.service_account_in_org(principal, org_view.node.id.uuid()).await? {
            return Ok(false);
        }
        let scope = TenancyNodeRef::Organization(org_view.node.id.clone());
        match self.guard.check(actor, principal, &scope, "CheckPrincipalBind").await {
            Ok(_) => Ok(true),
            Err(err) if refused(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// The standing rule of the module docs, for the stored organization `org`.
    async fn standing(&self, principal: &PrincipalId, org: &NodeView<Organization>) -> Result<AgentPrincipalStanding, TenancyError> {
        if !is_stored_form(principal) {
            return Ok(AgentPrincipalStanding::MISSING);
        }
        let Some(stored) = self.principals.find_principal(principal).await? else {
            return Ok(AgentPrincipalStanding::MISSING);
        };
        let active = stored.status == PrincipalStatus::Active;
        let org_id = org.node.id.uuid();
        let in_org = org.effective_status == NodeStatus::Active
            && match stored.kind {
                PrincipalKind::User => self.user_in_org(principal, org_id).await?,
                PrincipalKind::ServiceAccount => self.service_account_in_org(principal, org_id).await?,
            };
        if !in_org {
            // A principal outside the org gets the answer of a missing one, so `active` does not
            // tell the caller which principals exist in other orgs (Task 6 fix round 1).
            return Ok(AgentPrincipalStanding::MISSING);
        }
        Ok(AgentPrincipalStanding {
            in_org,
            active,
            kind: Some(stored.kind),
        })
    }

    /// A membership row or a node-scoped role grant at `org` or under it.
    async fn user_in_org(&self, principal: &PrincipalId, org: Uuid) -> Result<bool, TenancyError> {
        let grants = self.grants.list_by_principal(principal).await?;
        if grants.iter().any(|g| matches!(&g.scope, GrantScope::Node(node) if org_of(node) == org)) {
            return Ok(true);
        }
        let mut offset = 0;
        loop {
            // The id came from the wire. `standing` checked `is_stored_form` and loaded the stored
            // principal with `find_principal` before this call. `find_principal` loads by uuid and
            // compares no PRN. So this check equals the stored-row compare only while stored
            // principal PRNs keep empty region and org slots (the stored-PRN rule in the module
            // docs). No database constraint enforces that rule. The trusted read is safe while
            // that rule holds.
            let page = self.memberships.list_by_principal_uuid_trusted(principal.uuid(), MAX_LIMIT, offset).await?;
            for row in &page {
                // A stored row always holds a valid node PRN. A row that does not is a storage
                // fault, not an answer.
                let node = Prn::parse(&row.node_prn).ok().and_then(|p| TenancyNodeRef::from_prn(p).ok()).ok_or(TenancyError::Internal)?;
                if org_of(&node) == org {
                    return Ok(true);
                }
            }
            if (page.len() as u64) < MAX_LIMIT {
                return Ok(false);
            }
            offset += MAX_LIMIT;
        }
    }

    /// The owner node is `org` or under it, and it is effectively active.
    async fn service_account_in_org(&self, principal: &PrincipalId, org: Uuid) -> Result<bool, TenancyError> {
        let Some(sa) = self.service_accounts.find(principal).await? else {
            return Ok(false);
        };
        let owner = &sa.account.owner;
        if org_of(owner) != org {
            return Ok(false);
        }
        let status = match owner {
            TenancyNodeRef::Organization(id) => self.nodes.orgs.find(id.uuid()).await?.map(|v| v.effective_status),
            TenancyNodeRef::Team(id) => self.nodes.teams.find(id.uuid()).await?.map(|v| v.effective_status),
            TenancyNodeRef::Project(id) => self.nodes.projects.find(id.uuid()).await?.map(|v| v.effective_status),
        };
        Ok(status == Some(NodeStatus::Active))
    }
}
