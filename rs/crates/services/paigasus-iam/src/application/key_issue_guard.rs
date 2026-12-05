// SPDX-License-Identifier: Apache-2.0

//! `KeyIssueGuard`: the D15 checks of `ApiKeyService::issue` (SMA-646), in one place (SMA-793).
//!
//! Two callers use the same checks:
//!
//! - [`ApiKeyService::issue`](crate::application::api_keys::ApiKeyService::issue) before it mints
//!   a key.
//! - `AgentPrincipalService::check_principal_bind` before an inbox binds to a service account
//!   (spec §5.11). An inbox of a service account acts with every grant of that account, the same
//!   as a key. So the bind must pass every check that a key issue passes, and no copy of the
//!   checks may exist (spec §5.11, coordinator ruling P15).
//!
//! The checks, in this order (the order is part of the contract, see the module docs of
//! `api_keys`):
//!
//! 1. The service account must exist (`NotFound`).
//! 2. `actor` must hold `Action::IssueApiKey` AT the owner node of the account.
//! 3. For EVERY role grant of the account, `actor` must hold `Action::GrantRole` AT the scope of
//!    that grant. One denial fails the whole check (`Forbidden`).
//! 4. `scope` must name a stored node (`NotFound`), `actor` must hold `Action::IssueApiKey` AT the
//!    STORED PRN of that node (`Forbidden`), and the PRN of `scope` must equal the stored PRN
//!    (`PrnMismatch`). This runs after steps 2 and 3, so a caller who fails them gets
//!    `Forbidden` also for a forged scope (SMA-646 spec K5).

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::tenancy_nodes::TenancyNodes;
use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{Action, GrantScope, PrincipalId, RoleGrantStore, ServiceAccountRecord, ServiceAccountRepository, TenancyNodeRef};
use paigasus_kernel::Prn;
use std::sync::Arc;

/// The `Prn` a tenancy node represents as an authorization resource.
pub(crate) fn node_resource_prn(node: &TenancyNodeRef) -> Prn {
    match node {
        TenancyNodeRef::Organization(id) => id.prn().clone(),
        TenancyNodeRef::Team(id) => id.prn().clone(),
        TenancyNodeRef::Project(id) => id.prn().clone(),
    }
}

/// The `Prn` a role grant's scope represents as an authorization resource: `root_prn()` for
/// `GrantScope::Root`, else the node's own PRN. Mirrors `roles.rs::scope_resource_prn`.
fn grant_scope_resource_prn(scope: &GrantScope) -> Prn {
    match scope {
        GrantScope::Root => root_prn(),
        GrantScope::Node(node) => node_resource_prn(node),
    }
}

/// The D15 checks of `ApiKeyService::issue` (SMA-646), in one place. See the module docs.
pub(crate) struct KeyIssueGuard {
    service_accounts: Arc<dyn ServiceAccountRepository>,
    grants: Arc<dyn RoleGrantStore>,
    nodes: TenancyNodes,
    authorize: Authorize,
}

impl KeyIssueGuard {
    pub(crate) fn new(service_accounts: Arc<dyn ServiceAccountRepository>, grants: Arc<dyn RoleGrantStore>, nodes: TenancyNodes, authorize: Authorize) -> Self {
        Self {
            service_accounts,
            grants,
            nodes,
            authorize,
        }
    }

    /// Runs the four checks of the module docs for a key of `sa_id` at `scope`. On success,
    /// returns the service account and the STORED scope node. `operation` is the RPC name for
    /// the warning line of step 4, so each caller logs its own name.
    pub(crate) async fn check(&self, actor: &Prn, sa_id: &PrincipalId, scope: &TenancyNodeRef, operation: &'static str) -> Result<(ServiceAccountRecord, TenancyNodeRef), TenancyError> {
        let sa = self.service_accounts.find(sa_id).await?.ok_or(TenancyError::NotFound)?;

        self.authorize.check(actor, Action::IssueApiKey, &node_resource_prn(&sa.account.owner)).await?;

        let sa_grants = self.grants.list_by_principal(sa_id).await?;
        for grant in &sa_grants {
            self.authorize.check(actor, Action::GrantRole, &grant_scope_resource_prn(&grant.scope)).await?;
        }

        let scope = self.nodes.resolve_and_authorize(&self.authorize, actor, Action::IssueApiKey, scope, operation).await?;
        Ok((sa, scope))
    }
}
