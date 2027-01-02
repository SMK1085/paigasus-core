// SPDX-License-Identifier: Apache-2.0

//! Shared in-memory fakes for application-service tests (`#[cfg(test)]`-only, never
//! shipped). `TenancyStore` holds the tenancy state behind `Arc<Mutex<HashMap>>`s so the
//! per-port fakes — `InMemoryOrgs`, `InMemoryTeams`, `InMemoryProjects`, `InMemoryMemberships`
//! — can each clone a handle onto the *same* backing data: a team fake needs to see an org
//! archived via the org fake to compute effective status (D10), and `InMemoryOrgs::create`
//! populates the shared team map with the auto-provisioned default team (ADR-0014).

use crate::application::tenancy_nodes::TenancyNodes;
use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use paigasus_iam_core::agent_policy::{AgentPolicyRepository, AgentPolicyVersion};
use paigasus_iam_core::authz::model::{ContextValue, EntitySlice, ROOT_ENTITY, SliceEntity, root_prn};
use paigasus_iam_core::authz::roles::starter_policies;
use paigasus_iam_core::model_registry::{
    CallerScope, CredentialRow, GrantFilter, GrantRow, GrantedModelRow, Grantee, ModelRegistryRepository, ModelRow, ModelView, OwnerScope, RecordState, RouteCredential, RouteGrant, RouteModel,
    RouteSet, ScopeNames, SealedBlobs,
};
use paigasus_iam_core::tool_policy::{
    CompileOutcome, CompileRequest, CompiledOutput, CompilerFailure, HeldStatus, HeldVersion, McpServer, McpServerRepository, PolicyCompiler, RecompileLock, RecompileLockGuard, StoredOptIn,
    StoredTool, ToolEntry, ToolPolicyRepository, ToolPolicySetKey, ToolPolicySettings, ToolPolicyState, ToolPolicyVersion, VersionStatus, failed_report,
};
use paigasus_iam_core::{
    AccessRequest, Action, AgentGrantRemover, ApiKey, ApiKeyId, ApiKeyRepository, ApiKeyStatus, AuditEntry, AuditFilter, AuditLog, AuditPage, Authorizer, AuthzError, BulkReplayRequest, Clock,
    ConflictKind, DeadLetterEntry, DeadLetterFilter, DeadLetterSortField, DeadLetters, Decision, DomainEvent, Effect, EntityGenBumper, IdGenerator, KeyEntropy, Membership, MembershipAxis,
    MembershipListQuery, MembershipRecord, MembershipRepository, Mutated, NodeStatus, NodeView, Organization, OrganizationId, OrganizationRepository, Outbox, PolicyDocument, PolicyGenBumper,
    PolicyStore, PreconditionKind, Principal, PrincipalId, PrincipalKind, PrincipalRepository, PrincipalStatus, Project, ProjectId, ProjectRepository, PutOutcome, RepositoryError, RoleGrant,
    RoleGrantFilter, RoleGrantQuery, RoleGrantStore, Savepoint, SecretHasher, ServiceAccount, ServiceAccountRecord, ServiceAccountRepository, Slug, Stamp, Team, TeamId, TeamRepository,
    TenancyNodeRef, Transaction, UnitOfWork, UsageExportRepository, UsageExportRow, User,
};
use paigasus_iam_core::{ApiKeySortField, ListQuery, NodeSortField, ServiceAccountSortField, Sort, SortDirection};
use paigasus_iam_core::{
    Email, EmailChange, ExternalIdentity, INVITATION_RETENTION_DAYS, IdentityLinkStore, Invitation, InvitationLink, InvitationStore, Issuer, LinkHash, UserBatchQuery, UserDirectory, UserSearchHit,
    UserSearchQuery, UserSortField, UserSortKey, UserSummary, UserWithIdentities,
};
use paigasus_iam_core::{EntitySliceLoader, GrantScope, PlatformAccess, PlatformAccessGuard};
use paigasus_kernel::{Prn, to_cedar_uid};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

/// Builds a deterministic `Stamp` for tests: `at` from the clock, `by` from a u128 seed.
#[must_use]
pub fn test_stamp(at: DateTime<Utc>, actor: u128) -> Stamp {
    Stamp::new(at, PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(actor)).unwrap()))
}

/// Shared backing store for all tenancy in-memory fakes. Cloning is cheap (shares the
/// `Arc` innards), so e.g. an `InMemoryTeams` fake sees the same org rows an
/// `InMemoryOrgs` fake mutates. `principals` is a minimal stand-in for the principal
/// repository (Task 6's own fake lives in `create_user.rs`, unrelated store): just the
/// uuid -> canonical-prn record `InMemoryMemberships` checks caller prns against.
#[derive(Clone, Default)]
pub struct TenancyStore {
    pub orgs: Arc<Mutex<HashMap<Uuid, Organization>>>,
    pub teams: Arc<Mutex<HashMap<Uuid, Team>>>,
    pub projects: Arc<Mutex<HashMap<Uuid, Project>>>,
    pub memberships: Arc<Mutex<HashMap<Uuid, Membership>>>,
    pub principals: Arc<Mutex<HashMap<Uuid, String>>>,
    /// `org_admin` owner grants seeded by [`InMemoryOrgs::create`] (SMA-444 Task 20b, spec
    /// D8) — a separate map from `MembershipRepository`'s own fakes above, mirroring the
    /// real schema's `role_grant` table being wholly separate from `membership`.
    pub role_grants: Arc<Mutex<HashMap<Uuid, RoleGrant>>>,
    /// SMA-676: the `principal.kind` column, shared by every kind-filtered in-memory fake
    /// (`InMemoryRoleGrantQuery` here, `MembershipListQuery for InMemoryMemberships` in Task
    /// 6). A principal with no entry has no known kind and drops out of every kind-filtered
    /// listing — mirroring the real inner join on `principal` dropping the same row.
    pub principal_kinds: Arc<Mutex<HashMap<Uuid, PrincipalKind>>>,
    /// SMA-930: the `principal.status` column, read by [`InMemoryTenancyPrincipals`]. A principal
    /// with no entry is `Active`.
    pub principal_statuses: Arc<Mutex<HashMap<Uuid, PrincipalStatus>>>,
    /// SMA-974: the `user` rows that [`InMemoryTenancyPrincipals::find_user`] reads.
    pub users: Arc<Mutex<HashMap<Uuid, User>>>,
}

/// In-memory `OrganizationRepository` fake, faithful to the port's doc contracts:
/// duplicate slug (globally, across all orgs) -> `Conflict(SlugTaken)`; missing id ->
/// `NotFound`; rename targeting an own-archived org -> `Precondition(NodeArchived)`;
/// `set_status` is idempotent (a no-op leaves `updated_at` untouched).
#[derive(Clone, Default)]
pub struct InMemoryOrgs(pub TenancyStore);

/// The sort key of a fake list row: `created_at` or the folded text, then the id.
type NodeRowKey = (Option<DateTime<Utc>>, String, Uuid);

/// The fake twin of the Postgres list query: the text filter, then the sort with the id as the
/// tiebreak, then the window. `key` gives `(created_at, name, slug, id)`.
fn node_page<'a, T>(items: impl Iterator<Item = &'a T>, q: &ListQuery<NodeSortField>, key: impl Fn(&'a T) -> (DateTime<Utc>, &'a str, &'a str, Uuid)) -> Vec<&'a T> {
    let text = q.text.as_ref().map(|t| t.to_lowercase());
    let mut rows: Vec<(NodeRowKey, &'a T)> = items
        .filter_map(|item| {
            let (created_at, name, slug, id) = key(item);
            let (name, slug) = (name.to_lowercase(), slug.to_lowercase());
            if text.as_ref().is_some_and(|t| !name.contains(t) && !slug.contains(t)) {
                return None;
            }
            let value = match q.sort.field {
                NodeSortField::CreatedAt => (Some(created_at), String::new(), id),
                NodeSortField::Name => (None, name, id),
                NodeSortField::Slug => (None, slug, id),
            };
            Some((value, item))
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    if q.sort.direction == SortDirection::Desc {
        rows.reverse();
    }
    rows.into_iter().map(|(_, item)| item).skip(q.offset as usize).take(q.limit as usize).collect()
}

/// Orgs have no ancestors, but effective status is still computed via the shared rule
/// (D1/D10) rather than hand-rolled as "effective == own".
fn org_view(org: &Organization) -> NodeView<Organization> {
    NodeView {
        node: org.clone(),
        effective_status: NodeStatus::effective(org.status, &[]),
    }
}

#[async_trait]
impl OrganizationRepository for InMemoryOrgs {
    async fn create(&self, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, stamp: &Stamp) -> Result<(), RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        self.create_in(&*tx, org, default_team, owner_grant, stamp).await
    }

    async fn create_in(&self, _tx: &dyn Transaction, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, _stamp: &Stamp) -> Result<(), RepositoryError> {
        let mut orgs = self.0.orgs.lock().unwrap();
        if orgs.values().any(|existing| existing.slug == org.slug) {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }
        orgs.insert(org.id.uuid(), org.clone());
        drop(orgs);
        self.0.teams.lock().unwrap().insert(default_team.id.uuid(), default_team.clone());
        self.0.role_grants.lock().unwrap().insert(owner_grant.id, owner_grant.clone());
        Ok(())
    }

    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Organization>>, RepositoryError> {
        Ok(self.0.orgs.lock().unwrap().get(&id).map(org_view))
    }

    async fn list(&self, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Organization>>, RepositoryError> {
        let orgs = self.0.orgs.lock().unwrap();
        let page = node_page(orgs.values(), q, |o| (o.created_at, o.name.as_str(), o.slug.as_str(), o.id.uuid()));
        Ok(page.into_iter().map(org_view).collect())
    }

    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.rename_in(&*tx, id, new_slug, new_name, stamp).await?;
        Ok(out.value)
    }

    async fn rename_in(&self, _tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError> {
        let mut orgs = self.0.orgs.lock().unwrap();

        let current_status = orgs.get(&id).map(|o| o.status).ok_or(RepositoryError::NotFound)?;
        if current_status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }
        if let Some(slug) = new_slug
            && orgs.values().any(|o| o.id.uuid() != id && &o.slug == slug)
        {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }

        let org = orgs.get_mut(&id).expect("existence checked above");

        // SMA-440 D5: every SUPPLIED field already equal to the stored one means this write
        // changes nothing, so it stamps nothing. The mandated order (see pg_organizations.rs's
        // `rename`) is archived -> no-op -> conflict; this no-op check instead runs AFTER the
        // conflict guard above, not before it. That is equivalent only because the conflict scan
        // just above excludes self by id, so a rename that resubmits the org's own current slug
        // can never read as a conflict with itself. If that self-exclusion is ever removed, this
        // fake would start rejecting a true no-op instead of silently matching production.
        let slug_same = new_slug.is_none_or(|s| &org.slug == s);
        let name_same = new_name.is_none_or(|n| org.name == n);
        if slug_same && name_same {
            return Ok(Mutated { value: org_view(org), changed: false });
        }

        if let Some(slug) = new_slug {
            org.slug = slug.clone();
        }
        if let Some(name) = new_name {
            org.name = name.to_owned();
        }
        org.updated_at = stamp.at;
        org.modified_by = Some(stamp.by.clone());
        Ok(Mutated { value: org_view(org), changed: true })
    }

    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.set_status_in(&*tx, id, status, stamp).await?;
        Ok(out.value)
    }

    async fn set_status_in(&self, _tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError> {
        let mut orgs = self.0.orgs.lock().unwrap();
        let org = orgs.get_mut(&id).ok_or(RepositoryError::NotFound)?;
        let changed = org.status != status;
        if changed {
            org.status = status;
            org.updated_at = stamp.at;
            org.modified_by = Some(stamp.by.clone());
        }
        Ok(Mutated { value: org_view(org), changed })
    }
}

/// Wraps an `OrganizationRepository` and fails `rename_in` after the caller has begun its
/// transaction, so a test can prove the outbox and audit writes roll back with the mutation
/// (SMA-606 Testing case 6) — mirrors `FailingRevokeApiKeys` (`api_keys.rs:465-493`) and
/// `FailingGrantStore` (`roles.rs`): every other method delegates to the wrapped
/// `InMemoryOrgs` so a test can still seed/read normally.
#[derive(Clone, Default)]
pub struct FailingRenameOrgs(pub InMemoryOrgs);

#[async_trait]
impl OrganizationRepository for FailingRenameOrgs {
    async fn create(&self, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, stamp: &Stamp) -> Result<(), RepositoryError> {
        self.0.create(org, default_team, owner_grant, stamp).await
    }

    async fn create_in(&self, tx: &dyn Transaction, org: &Organization, default_team: &Team, owner_grant: &RoleGrant, stamp: &Stamp) -> Result<(), RepositoryError> {
        self.0.create_in(tx, org, default_team, owner_grant, stamp).await
    }

    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Organization>>, RepositoryError> {
        self.0.find(id).await
    }

    async fn list(&self, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Organization>>, RepositoryError> {
        self.0.list(q).await
    }

    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError> {
        self.0.rename(id, new_slug, new_name, stamp).await
    }

    async fn rename_in(&self, _tx: &dyn Transaction, _id: Uuid, _new_slug: Option<&Slug>, _new_name: Option<&str>, _stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError> {
        Err(simulated_backend_failure())
    }

    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Organization>, RepositoryError> {
        self.0.set_status(id, status, stamp).await
    }

    async fn set_status_in(&self, tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Organization>>, RepositoryError> {
        self.0.set_status_in(tx, id, status, stamp).await
    }
}

/// Looks up an org's own status (orgs have no ancestors of their own).
fn org_status(store: &TenancyStore, org: Uuid) -> Option<NodeStatus> {
    store.orgs.lock().unwrap().get(&org).map(|o| o.status)
}

/// In-memory `TeamRepository` fake, faithful to the port's doc contracts: creating under a
/// missing org -> `NotFound`; under an effectively-archived org -> `Precondition
/// (ParentArchived)`; duplicate slug scoped to the org -> `Conflict(SlugTaken)`; rename
/// targeting an EFFECTIVELY archived team (own status or ancestor org) -> `Precondition
/// (NodeArchived)`; `set_status` is idempotent (own status only — D10, "always permitted").
#[derive(Clone, Default)]
pub struct InMemoryTeams(pub TenancyStore);

fn team_view(store: &TenancyStore, team: &Team) -> NodeView<Team> {
    let ancestors: Vec<NodeStatus> = org_status(store, team.id.org_uuid()).into_iter().collect();
    NodeView {
        node: team.clone(),
        effective_status: NodeStatus::effective(team.status, &ancestors),
    }
}

#[async_trait]
impl TeamRepository for InMemoryTeams {
    async fn create(&self, team: &Team, stamp: &Stamp) -> Result<(), RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        self.create_in(&*tx, team, stamp).await
    }

    async fn create_in(&self, _tx: &dyn Transaction, team: &Team, _stamp: &Stamp) -> Result<(), RepositoryError> {
        let org = team.id.org_uuid();
        let status = org_status(&self.0, org).ok_or(RepositoryError::NotFound)?;
        if status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::ParentArchived));
        }

        let mut teams = self.0.teams.lock().unwrap();
        if teams.values().any(|t| t.id.org_uuid() == org && t.slug == team.slug) {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }
        teams.insert(team.id.uuid(), team.clone());
        Ok(())
    }

    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Team>>, RepositoryError> {
        Ok(self.0.teams.lock().unwrap().get(&id).map(|t| team_view(&self.0, t)))
    }

    async fn list_by_org(&self, org: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Team>>, RepositoryError> {
        let teams = self.0.teams.lock().unwrap();
        let below = teams.values().filter(|t| t.id.org_uuid() == org);
        let page = node_page(below, q, |t| (t.created_at, t.name.as_str(), t.slug.as_str(), t.id.uuid()));
        Ok(page.into_iter().map(|t| team_view(&self.0, t)).collect())
    }

    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Team>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.rename_in(&*tx, id, new_slug, new_name, stamp).await?;
        Ok(out.value)
    }

    async fn rename_in(&self, _tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Team>>, RepositoryError> {
        let mut teams = self.0.teams.lock().unwrap();

        let current = teams.get(&id).cloned().ok_or(RepositoryError::NotFound)?;
        if team_view(&self.0, &current).effective_status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }
        if let Some(slug) = new_slug
            && teams.values().any(|t| t.id.uuid() != id && t.id.org_uuid() == current.id.org_uuid() && &t.slug == slug)
        {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }

        let team = teams.get_mut(&id).expect("existence checked above");

        // SMA-440 D5: every SUPPLIED field already equal to the stored one means this write
        // changes nothing, so it stamps nothing. The mandated order (see pg_teams.rs's
        // `rename`) is archived -> no-op -> conflict; this no-op check instead runs AFTER the
        // conflict guard above, not before it. That is equivalent only because the conflict scan
        // just above excludes self by id, so a rename that resubmits the team's own current slug
        // can never read as a conflict with itself. If that self-exclusion is ever removed, this
        // fake would start rejecting a true no-op instead of silently matching production.
        let slug_same = new_slug.is_none_or(|s| &team.slug == s);
        let name_same = new_name.is_none_or(|n| team.name == n);
        if slug_same && name_same {
            return Ok(Mutated {
                value: team_view(&self.0, team),
                changed: false,
            });
        }

        if let Some(slug) = new_slug {
            team.slug = slug.clone();
        }
        if let Some(name) = new_name {
            team.name = name.to_owned();
        }
        team.updated_at = stamp.at;
        team.modified_by = Some(stamp.by.clone());
        Ok(Mutated {
            value: team_view(&self.0, team),
            changed: true,
        })
    }

    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Team>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.set_status_in(&*tx, id, status, stamp).await?;
        Ok(out.value)
    }

    async fn set_status_in(&self, _tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Team>>, RepositoryError> {
        let mut teams = self.0.teams.lock().unwrap();
        let team = teams.get_mut(&id).ok_or(RepositoryError::NotFound)?;
        let changed = team.status != status;
        if changed {
            team.status = status;
            team.updated_at = stamp.at;
            team.modified_by = Some(stamp.by.clone());
        }
        Ok(Mutated {
            value: team_view(&self.0, team),
            changed,
        })
    }
}

/// In-memory `ProjectRepository` fake, mirroring `InMemoryTeams` one level deeper: creating
/// under a missing team -> `NotFound`; under an EFFECTIVELY archived team (own status or
/// ancestor org) -> `Precondition(ParentArchived)`; duplicate slug scoped to the team ->
/// `Conflict(SlugTaken)`; rename targeting an effectively archived project (own, team, or
/// org) -> `Precondition(NodeArchived)`; `set_status` is idempotent.
#[derive(Clone, Default)]
pub struct InMemoryProjects(pub TenancyStore);

/// Ancestor statuses for a project: its team's own status, then the team's org's own
/// status (D10 folds any own-archived flag anywhere up the chain via `NodeStatus::effective`).
fn project_ancestors(store: &TenancyStore, project: &Project) -> Vec<NodeStatus> {
    let Some(team) = store.teams.lock().unwrap().get(&project.team_id.uuid()).cloned() else {
        return Vec::new();
    };
    let mut ancestors = vec![team.status];
    ancestors.extend(org_status(store, team.id.org_uuid()));
    ancestors
}

fn project_view(store: &TenancyStore, project: &Project) -> NodeView<Project> {
    NodeView {
        node: project.clone(),
        effective_status: NodeStatus::effective(project.status, &project_ancestors(store, project)),
    }
}

#[async_trait]
impl ProjectRepository for InMemoryProjects {
    async fn create(&self, project: &Project, stamp: &Stamp) -> Result<(), RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        self.create_in(&*tx, project, stamp).await
    }

    async fn create_in(&self, _tx: &dyn Transaction, project: &Project, _stamp: &Stamp) -> Result<(), RepositoryError> {
        let team_uuid = project.team_id.uuid();
        let team = self.0.teams.lock().unwrap().get(&team_uuid).cloned().ok_or(RepositoryError::NotFound)?;
        if team_view(&self.0, &team).effective_status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::ParentArchived));
        }
        if project.id.org_uuid() != team.id.org_uuid() {
            return Err(RepositoryError::Backend(Box::<dyn std::error::Error + Send + Sync>::from("project org does not match team org")));
        }

        let mut projects = self.0.projects.lock().unwrap();
        if projects.values().any(|p| p.team_id.uuid() == team_uuid && p.slug == project.slug) {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }
        projects.insert(project.id.uuid(), project.clone());
        Ok(())
    }

    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Project>>, RepositoryError> {
        Ok(self.0.projects.lock().unwrap().get(&id).map(|p| project_view(&self.0, p)))
    }

    async fn list_by_team(&self, team: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Project>>, RepositoryError> {
        let projects = self.0.projects.lock().unwrap();
        let below = projects.values().filter(|p| p.team_id.uuid() == team);
        let page = node_page(below, q, |p| (p.created_at, p.name.as_str(), p.slug.as_str(), p.id.uuid()));
        Ok(page.into_iter().map(|p| project_view(&self.0, p)).collect())
    }

    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.rename_in(&*tx, id, new_slug, new_name, stamp).await?;
        Ok(out.value)
    }

    async fn rename_in(&self, _tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError> {
        let mut projects = self.0.projects.lock().unwrap();

        let current = projects.get(&id).cloned().ok_or(RepositoryError::NotFound)?;
        if project_view(&self.0, &current).effective_status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }
        if let Some(slug) = new_slug
            && projects.values().any(|p| p.id.uuid() != id && p.team_id.uuid() == current.team_id.uuid() && &p.slug == slug)
        {
            return Err(RepositoryError::Conflict(ConflictKind::SlugTaken));
        }

        let project = projects.get_mut(&id).expect("existence checked above");

        // SMA-440 D5: every SUPPLIED field already equal to the stored one means this write
        // changes nothing, so it stamps nothing. The mandated order (see pg_projects.rs's
        // `rename`) is archived -> no-op -> conflict; this no-op check instead runs AFTER the
        // conflict guard above, not before it. That is equivalent only because the conflict scan
        // just above excludes self by id, so a rename that resubmits the project's own current
        // slug can never read as a conflict with itself. If that self-exclusion is ever removed,
        // this fake would start rejecting a true no-op instead of silently matching production.
        let slug_same = new_slug.is_none_or(|s| &project.slug == s);
        let name_same = new_name.is_none_or(|n| project.name == n);
        if slug_same && name_same {
            return Ok(Mutated {
                value: project_view(&self.0, project),
                changed: false,
            });
        }

        if let Some(slug) = new_slug {
            project.slug = slug.clone();
        }
        if let Some(name) = new_name {
            project.name = name.to_owned();
        }
        project.updated_at = stamp.at;
        project.modified_by = Some(stamp.by.clone());
        Ok(Mutated {
            value: project_view(&self.0, project),
            changed: true,
        })
    }

    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        let out = self.set_status_in(&*tx, id, status, stamp).await?;
        Ok(out.value)
    }

    async fn set_status_in(&self, _tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError> {
        let mut projects = self.0.projects.lock().unwrap();
        let project = projects.get_mut(&id).ok_or(RepositoryError::NotFound)?;
        let changed = project.status != status;
        if changed {
            project.status = status;
            project.updated_at = stamp.at;
            project.modified_by = Some(stamp.by.clone());
        }
        Ok(Mutated {
            value: project_view(&self.0, project),
            changed,
        })
    }
}

/// Builds a `MembershipRecord` from a stored `Membership`. Safe to read canonicals
/// straight off the entity: by the time a row is in the store, `InMemoryMemberships::attach`
/// has already checked them against the store's stated-canonical prns.
fn to_record(m: &Membership) -> MembershipRecord {
    MembershipRecord {
        id: m.id,
        principal_prn: m.principal_id.canonical(),
        node_prn: m.node.canonical(),
        created_at: m.created_at,
        created_by: m.created_by.clone(),
    }
}

/// For team/project nodes, the org uuid that must already have a membership row before a
/// team/project attach is allowed (D8's org-membership invariant). Organization nodes have
/// no such parent scope, hence `None`.
fn parent_org_uuid(node: &TenancyNodeRef) -> Option<Uuid> {
    match node {
        TenancyNodeRef::Organization(_) => None,
        TenancyNodeRef::Team(id) => Some(id.org_uuid()),
        TenancyNodeRef::Project(id) => Some(id.org_uuid()),
    }
}

// ---- SMA-646: stored tenancy nodes for the stored-PRN tests ------------------------------

/// SMA-646: inserts an ACTIVE organization with uuid `n` into `store` and returns its id. The
/// stored canonical PRN is `OrganizationId::from_uuid(n).canonical()`, which is the F1
/// invariant of the real `prn` column (spec §2.4).
pub fn seed_org(store: &TenancyStore, n: u128) -> OrganizationId {
    let id = OrganizationId::from_uuid(Uuid::from_u128(n));
    let stamp = test_stamp(DateTime::<Utc>::UNIX_EPOCH, 1);
    let org = Organization::new(id.clone(), Slug::parse(&format!("org-{n}")).unwrap(), "Org", &stamp).unwrap();
    store.orgs.lock().unwrap().insert(id.uuid(), org);
    id
}

/// SMA-646: inserts an ACTIVE team with uuid `n` under `org` and returns its id.
pub fn seed_team(store: &TenancyStore, org: &OrganizationId, n: u128) -> TeamId {
    let id = TeamId::from_parts(org.uuid(), Uuid::from_u128(n));
    let stamp = test_stamp(DateTime::<Utc>::UNIX_EPOCH, 1);
    let team = Team::new(id.clone(), Slug::parse(&format!("team-{n}")).unwrap(), "Team", &stamp).unwrap();
    store.teams.lock().unwrap().insert(id.uuid(), team);
    id
}

/// SMA-646: inserts an ACTIVE project with uuid `n` under `team` and returns its id.
pub fn seed_project(store: &TenancyStore, team: &TeamId, n: u128) -> ProjectId {
    let id = ProjectId::from_parts(team.org_uuid(), Uuid::from_u128(n));
    let stamp = test_stamp(DateTime::<Utc>::UNIX_EPOCH, 1);
    let project = Project::new(id.clone(), team.clone(), Slug::parse(&format!("project-{n}")).unwrap(), "Project", &stamp).unwrap();
    store.projects.lock().unwrap().insert(id.uuid(), project);
    id
}

/// SMA-646: a fresh store that holds one organization per uuid in `ns`.
pub fn store_with_orgs(ns: impl IntoIterator<Item = u128>) -> TenancyStore {
    let store = TenancyStore::default();
    for n in ns {
        seed_org(&store, n);
    }
    store
}

/// SMA-646: the `TenancyNodes` value the services take, over the three in-memory fakes of
/// ONE shared store.
pub fn tenancy_nodes(store: &TenancyStore) -> TenancyNodes {
    TenancyNodes {
        orgs: Arc::new(InMemoryOrgs(store.clone())),
        teams: Arc::new(InMemoryTeams(store.clone())),
        projects: Arc::new(InMemoryProjects(store.clone())),
    }
}

/// SMA-646: a syntactically valid region. `Prn::parse` accepts it; the stored PRN has none.
pub const FORGED_REGION: &str = "eu-west-1";

/// SMA-646: the four forged shapes of spec §4.1 U1. Each names a REAL node's uuid with a slot
/// that the stored PRN does not have. The uuid case is not forgeable (`Prn` stores uuids).
pub fn forged_variants(org: &OrganizationId, team: &TeamId, project: &ProjectId) -> Vec<(&'static str, TenancyNodeRef)> {
    let wrong_org = Uuid::from_u128(0xF0F0);
    vec![
        ("team, wrong org slot", TenancyNodeRef::Team(TeamId::from_parts(wrong_org, team.uuid()))),
        ("project, wrong org slot", TenancyNodeRef::Project(ProjectId::from_parts(wrong_org, project.uuid()))),
        (
            "organization, forged region",
            TenancyNodeRef::Organization(OrganizationId::from_prn(Prn::build("iam", FORGED_REGION, None, "organization", org.uuid()).unwrap()).unwrap()),
        ),
        (
            "team, forged region",
            TenancyNodeRef::Team(TeamId::from_prn(Prn::build("iam", FORGED_REGION, Some(team.org_uuid()), "team", team.uuid()).unwrap()).unwrap()),
        ),
    ]
}

/// Resolves a node ref against the store: `None` if the node doesn't exist, else its
/// stored canonical prn (to detect a forged/stale caller prn), own status, and ancestor
/// statuses (D10's `NodeStatus::effective`).
fn node_lookup(store: &TenancyStore, node: &TenancyNodeRef) -> Option<(String, NodeStatus, Vec<NodeStatus>)> {
    match node {
        TenancyNodeRef::Organization(id) => {
            let org = store.orgs.lock().unwrap().get(&id.uuid())?.clone();
            Some((org.id.canonical(), org.status, Vec::new()))
        }
        TenancyNodeRef::Team(id) => {
            let team = store.teams.lock().unwrap().get(&id.uuid())?.clone();
            let ancestors = org_status(store, team.id.org_uuid()).into_iter().collect();
            Some((team.id.canonical(), team.status, ancestors))
        }
        TenancyNodeRef::Project(id) => {
            let project = store.projects.lock().unwrap().get(&id.uuid())?.clone();
            Some((project.id.canonical(), project.status, project_ancestors(store, &project)))
        }
    }
}

/// In-memory `MembershipRepository` fake, faithful to the port's doc contract (exact guard
/// order): principal exists in the store's `principals` map + stored-canonical compare ->
/// `NotFound`/`PrnMismatch`; node exists + stored-canonical compare -> `NotFound`/
/// `PrnMismatch`; node effectively active (D1/D10) -> `Precondition(NodeArchived)`;
/// team/project targets require an existing org membership -> `Precondition
/// (MissingOrgMembership)`; duplicate (same principal + same node) ->
/// `Conflict(DuplicateMembership)`. `detach` cascades: removing an org membership also
/// removes that principal's team/project memberships scoped to that org (rule 5).
#[derive(Clone, Default)]
pub struct InMemoryMemberships(pub TenancyStore);

#[async_trait]
impl MembershipRepository for InMemoryMemberships {
    async fn attach(&self, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        self.attach_in(&*tx, membership, stamp).await
    }

    async fn attach_in(&self, _tx: &dyn Transaction, membership: &Membership, _stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        let store = &self.0;
        let principal_uuid = membership.principal_id.uuid();

        // 1. Principal must exist, and the caller's prn must byte-match the stored one.
        let stored_principal_prn = { store.principals.lock().unwrap().get(&principal_uuid).cloned() }.ok_or(RepositoryError::NotFound)?;
        if stored_principal_prn != membership.principal_id.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }

        // 2. Node must exist, and the caller's prn must byte-match the stored one.
        let (node_canonical, own_status, ancestors) = node_lookup(store, &membership.node).ok_or(RepositoryError::NotFound)?;
        if node_canonical != membership.node.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }

        // 3. The node must be effectively active.
        if NodeStatus::effective(own_status, &ancestors) == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }

        // 4. Team/project targets require an existing org membership.
        if let Some(org_uuid) = parent_org_uuid(&membership.node) {
            let expected_org_node = TenancyNodeRef::Organization(OrganizationId::from_uuid(org_uuid));
            let has_org_membership = store
                .memberships
                .lock()
                .unwrap()
                .values()
                .any(|m| m.principal_id.uuid() == principal_uuid && m.node == expected_org_node);
            if !has_org_membership {
                return Err(RepositoryError::Precondition(PreconditionKind::MissingOrgMembership));
            }
        }

        // 5. No duplicate (same principal, same node).
        let mut memberships = store.memberships.lock().unwrap();
        let duplicate = memberships.values().any(|m| m.principal_id.uuid() == principal_uuid && m.node == membership.node);
        if duplicate {
            return Err(RepositoryError::Conflict(ConflictKind::DuplicateMembership));
        }

        memberships.insert(membership.id, membership.clone());
        Ok(MembershipRecord {
            id: membership.id,
            principal_prn: stored_principal_prn,
            node_prn: node_canonical,
            created_at: membership.created_at,
            created_by: membership.created_by.clone(),
        })
    }

    async fn find(&self, id: Uuid) -> Result<Option<MembershipRecord>, RepositoryError> {
        Ok(self.0.memberships.lock().unwrap().get(&id).map(to_record))
    }

    async fn detach(&self, id: Uuid) -> Result<(), RepositoryError> {
        let tx: Box<dyn Transaction> = Box::new(CountingTransaction::detached());
        self.detach_in(&*tx, id).await?;
        Ok(())
    }

    async fn detach_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let mut memberships = self.0.memberships.lock().unwrap();
        let membership = memberships.get(&id).cloned().ok_or(RepositoryError::NotFound)?;
        memberships.remove(&id);
        let mut deleted = vec![to_record(&membership)];

        // NOTE (SMA-606 D6): this fake cascades on `parent_org_uuid(&m.node)` — the org slot
        // embedded in the caller's PRN — while Postgres resolves the STORED `org_id` by
        // subquery. The two can disagree. That makes this a third statement in the drift set
        // the spec's Risk 3 tracks; the agreement control is Postgres test case 11.
        if let TenancyNodeRef::Organization(org_id) = &membership.node {
            let org_uuid = org_id.uuid();
            let principal_uuid = membership.principal_id.uuid();
            memberships.retain(|_, m| {
                let cascaded = m.principal_id.uuid() == principal_uuid && parent_org_uuid(&m.node) == Some(org_uuid);
                if cascaded {
                    deleted.push(to_record(m));
                }
                !cascaded
            });
        }
        // `memberships` is a `HashMap`, so `retain`'s iteration order is unspecified — sort to
        // match `DETACH_PROJECT_SQL`'s `ORDER BY created_at, id` (same key `list_by_principal_uuid_trusted`
        // already sorts on below), so the fake agrees with Postgres and with itself run to run.
        deleted.sort_by_key(|r| (r.created_at, r.id));
        Ok(deleted)
    }

    async fn list_by_principal_uuid_trusted(&self, principal: Uuid, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let memberships = self.0.memberships.lock().unwrap();
        let mut items: Vec<&Membership> = memberships.values().filter(|m| m.principal_id.uuid() == principal).collect();
        items.sort_by_key(|m| (m.created_at, m.id));
        Ok(items.into_iter().skip(offset as usize).take(limit as usize).map(to_record).collect())
    }
}

impl InMemoryMemberships {
    /// Resolves the node by uuid: `PrnMismatch` if the supplied ref's canonical PRN differs from
    /// the stored one, `NotFound` if the node is absent. Backs the node arm of
    /// `MembershipListQuery::list`.
    async fn node_rows(&self, node: &TenancyNodeRef, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let (node_canonical, _own_status, _ancestors) = node_lookup(&self.0, node).ok_or(RepositoryError::NotFound)?;
        if node_canonical != node.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }

        let memberships = self.0.memberships.lock().unwrap();
        let mut items: Vec<&Membership> = memberships.values().filter(|m| m.node == *node).collect();
        items.sort_by_key(|m| (m.created_at, m.id));
        Ok(items.into_iter().skip(offset as usize).take(limit as usize).map(to_record).collect())
    }
}

/// SMA-649: faithful to the port doc. The principal arm runs the same guard `attach_in`
/// applies in this fake (`store.principals`: absent -> `NotFound`, stored PRN differs from the
/// supplied canonical PRN -> `PrnMismatch`); the node arm reuses `node_rows`'s guard.
/// `kind = None` keeps every row, also for a principal that has no `principal_kinds` entry.
#[async_trait]
impl MembershipListQuery for InMemoryMemberships {
    async fn list(&self, axis: &MembershipAxis, kind: Option<PrincipalKind>, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let all = match axis {
            MembershipAxis::Principal(principal) => {
                let stored = { self.0.principals.lock().unwrap().get(&principal.uuid()).cloned() }.ok_or(RepositoryError::NotFound)?;
                if stored != principal.canonical() {
                    return Err(RepositoryError::PrnMismatch);
                }
                self.list_by_principal_uuid_trusted(principal.uuid(), u64::MAX, 0).await?
            }
            MembershipAxis::Node(node) => self.node_rows(node, u64::MAX, 0).await?,
        };
        let Some(kind) = kind else {
            return Ok(all.into_iter().skip(offset as usize).take(limit as usize).collect());
        };
        let kinds = self.0.principal_kinds.lock().unwrap().clone();
        let of_kind = |r: &MembershipRecord| Prn::parse(&r.principal_prn).ok().map(|p| PrincipalId::from_prn(p).uuid()).and_then(|u| kinds.get(&u).copied()) == Some(kind);
        Ok(all.into_iter().filter(of_kind).skip(offset as usize).take(limit as usize).collect())
    }
}

/// In-memory `PrincipalRepository` over the shared `TenancyStore` (SMA-649 §4.7), for
/// `RoleService::resolve_principal`. `find_principal` reads `store.principals` (uuid -> stored
/// canonical PRN) and builds the `Principal` FROM THE STORED PRN, exactly as
/// `PgPrincipalRepository::find_principal` does (`map_principal_row`). The kind comes from
/// `store.principal_kinds` (else `User`), the status from `store.principal_statuses` (else `Active`). `RoleService` calls no other
/// method, so the other three panic.
#[derive(Clone, Default)]
pub struct InMemoryTenancyPrincipals(pub TenancyStore);

#[async_trait]
impl PrincipalRepository for InMemoryTenancyPrincipals {
    async fn create_user(&self, _principal: &Principal, _user: &User) -> Result<(), RepositoryError> {
        unimplemented!("InMemoryTenancyPrincipals only exercises find_principal and find_user")
    }

    async fn create_user_in(&self, _tx: &dyn Transaction, _principal: &Principal, _user: &User) -> Result<(), RepositoryError> {
        unimplemented!("InMemoryTenancyPrincipals only exercises find_principal and find_user")
    }

    async fn find_user(&self, id: &PrincipalId) -> Result<Option<(Principal, User)>, RepositoryError> {
        let Some(user) = self.0.users.lock().unwrap().get(&id.uuid()).cloned() else {
            return Ok(None);
        };
        Ok(self.find_principal(id).await?.map(|principal| (principal, user)))
    }

    async fn find_principal(&self, id: &PrincipalId) -> Result<Option<Principal>, RepositoryError> {
        let Some(stored) = self.0.principals.lock().unwrap().get(&id.uuid()).cloned() else {
            return Ok(None);
        };
        let prn = Prn::parse(&stored).map_err(|e| RepositoryError::Backend(Box::new(std::io::Error::other(e.to_string()))))?;
        let kind = self.0.principal_kinds.lock().unwrap().get(&id.uuid()).copied().unwrap_or(PrincipalKind::User);
        let epoch = DateTime::<Utc>::UNIX_EPOCH;
        let status = self.0.principal_statuses.lock().unwrap().get(&id.uuid()).copied().unwrap_or(PrincipalStatus::Active);
        Ok(Some(Principal::new(PrincipalId::from_prn(prn), kind, status, epoch, epoch)))
    }
}

/// In-memory `MembershipRepository` fake built for `principal_context`'s own paging tests
/// (SMA-632 Task 2): `seed_for` seeds a fixed row count for one principal, and
/// `list_call_count` reports how many times `list_by_principal_uuid_trusted` ran, so a test can assert both
/// the returned row count and the number of pages the loop fetched. Every other
/// `MembershipRepository` method panics — this fake exercises paging only, mirroring
/// `authenticate_token.rs`/`authenticate_api_key.rs`'s own private `InMemoryMemberships` test
/// fakes' "implement exactly what's exercised" posture.
#[derive(Default)]
pub struct InMemoryMembershipRepository {
    rows: Mutex<HashMap<Uuid, Vec<MembershipRecord>>>,
    list_calls: AtomicUsize,
}

impl InMemoryMembershipRepository {
    /// Seeds `count` membership rows for `principal`.
    pub fn seed_for(&self, principal: &PrincipalId, count: usize) {
        let now = DateTime::<Utc>::from_timestamp(0, 0).unwrap();
        let mut rows = self.rows.lock().unwrap();
        let entry = rows.entry(principal.uuid()).or_default();
        for i in 0..count {
            entry.push(MembershipRecord {
                id: Uuid::from_u128(i as u128 + 1),
                principal_prn: principal.canonical(),
                node_prn: format!("prn:pgs:iam:::organization/{i}"),
                created_at: now,
                created_by: None,
            });
        }
    }

    /// How many times `list_by_principal_uuid_trusted` has been called.
    pub fn list_call_count(&self) -> usize {
        self.list_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MembershipRepository for InMemoryMembershipRepository {
    async fn attach(&self, _membership: &Membership, _stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        unimplemented!("InMemoryMembershipRepository only exercises list_by_principal_uuid_trusted")
    }
    async fn attach_in(&self, _tx: &dyn Transaction, _membership: &Membership, _stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        unimplemented!("InMemoryMembershipRepository only exercises list_by_principal_uuid_trusted")
    }
    async fn find(&self, _id: Uuid) -> Result<Option<MembershipRecord>, RepositoryError> {
        unimplemented!("InMemoryMembershipRepository only exercises list_by_principal_uuid_trusted")
    }
    async fn detach(&self, _id: Uuid) -> Result<(), RepositoryError> {
        unimplemented!("InMemoryMembershipRepository only exercises list_by_principal_uuid_trusted")
    }
    async fn detach_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<Vec<MembershipRecord>, RepositoryError> {
        unimplemented!("InMemoryMembershipRepository only exercises list_by_principal_uuid_trusted")
    }
    async fn list_by_principal_uuid_trusted(&self, principal: Uuid, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        let rows = self.rows.lock().unwrap();
        let items = rows.get(&principal).cloned().unwrap_or_default();
        Ok(items.into_iter().skip(offset as usize).take(limit as usize).collect())
    }
}

/// Settable fake clock: `FixedClock::default()` starts at the Unix epoch; `set` drives it
/// forward so tests can assert `updated_at` semantics deterministically.
#[derive(Clone, Default)]
pub struct FixedClock(Arc<Mutex<DateTime<Utc>>>);

impl FixedClock {
    pub fn set(&self, t: DateTime<Utc>) {
        *self.0.lock().unwrap() = t;
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

/// Deterministic id generator: mints sequential `Uuid::from_u128(n)` values through the
/// typed-id constructors, so tests get stable, human-readable ids without pulling in
/// UUIDv7/entropy.
#[derive(Default)]
pub struct SeqIds(AtomicU64);

impl SeqIds {
    fn next(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::Relaxed)))
    }
}

impl IdGenerator for SeqIds {
    fn new_principal_id(&self) -> PrincipalId {
        let prn = Prn::build("iam", "", None, "principal", self.next()).expect("valid principal prn");
        PrincipalId::from_prn(prn)
    }

    fn new_organization_id(&self) -> OrganizationId {
        OrganizationId::from_uuid(self.next())
    }

    fn new_team_id(&self, org: Uuid) -> TeamId {
        TeamId::from_parts(org, self.next())
    }

    fn new_project_id(&self, org: Uuid) -> ProjectId {
        ProjectId::from_parts(org, self.next())
    }

    fn new_membership_id(&self) -> Uuid {
        self.next()
    }

    fn new_external_identity_id(&self) -> Uuid {
        self.next()
    }

    fn new_service_account_id(&self) -> PrincipalId {
        let prn = Prn::build("iam", "", None, "principal", self.next()).expect("valid principal prn");
        PrincipalId::from_prn(prn)
    }

    fn new_api_key_id(&self) -> ApiKeyId {
        ApiKeyId::from_uuid(self.next())
    }

    fn new_audit_id(&self) -> Uuid {
        self.next()
    }

    fn new_event_id(&self) -> Uuid {
        self.next()
    }

    fn new_correlation_id(&self) -> Uuid {
        self.next()
    }

    fn new_model_record_id(&self) -> Uuid {
        self.next()
    }
}

/// Programmable `Authorizer` fake for application-service unit tests (`authorize.rs`,
/// `roles.rs`, `policies.rs`): `allow(action, resource)` whitelists an exact
/// `(Action, resource-canonical-prn)` pair — every other request denies, mirroring Cedar's
/// own default-deny posture. Keyed on the resource's canonical prn string rather than `Prn`
/// itself (no `Hash`/`Eq` on `Prn`, and canonical-string equality is exactly what this authz
/// layer's identity comparison reduces to).
#[derive(Clone, Default)]
pub struct FakeAuthorizer {
    allowed: Arc<Mutex<HashSet<(Action, String)>>>,
    checks: Arc<Mutex<Vec<(Action, String)>>>,
    audited: Arc<Mutex<Vec<(Action, String)>>>,
    uncached: Arc<Mutex<Vec<(Action, String)>>>,
}

impl FakeAuthorizer {
    /// The checks that went through `is_authorized`, the audited path. An unaudited decision
    /// (`decide_unaudited`, `decide_uncached_unaudited`) is in `checks()` only (SMA-917).
    pub fn audited_checks(&self) -> Vec<(Action, String)> {
        self.audited.lock().unwrap().clone()
    }

    /// The checks that went through `decide_uncached_unaudited` only (SMA-917).
    pub fn uncached_checks(&self) -> Vec<(Action, String)> {
        self.uncached.lock().unwrap().clone()
    }

    fn decide_recorded(&self, req: &AccessRequest, audited: bool) -> Decision {
        let pair = (req.action, req.resource.canonical());
        self.checks.lock().unwrap().push(pair.clone());
        if audited {
            self.audited.lock().unwrap().push(pair.clone());
        }
        let allow = self.allowed.lock().unwrap().contains(&pair);
        Decision {
            effect: if allow { Effect::Allow } else { Effect::Deny },
            determining_policies: Vec::new(),
        }
    }

    pub fn allow(&self, action: Action, resource: &Prn) {
        self.allowed.lock().unwrap().insert((action, resource.canonical()));
    }

    /// Every `(action, resource canonical prn)` pair this fake was asked about, in call order
    /// (SMA-712). A test reads it to prove WHICH action a method checks, and at WHICH resource.
    pub fn checks(&self) -> Vec<(Action, String)> {
        self.checks.lock().unwrap().clone()
    }
}

#[async_trait]
impl Authorizer for FakeAuthorizer {
    async fn is_authorized(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        Ok(self.decide_recorded(req, true))
    }

    async fn decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        Ok(self.decide_recorded(req, false))
    }

    async fn decide_uncached_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
        self.uncached.lock().unwrap().push((req.action, req.resource.canonical()));
        Ok(self.decide_recorded(req, false))
    }
}

/// In-memory `RoleGrantStore` fake for `roles.rs` unit tests: a plain
/// `Mutex<HashMap<Uuid, RoleGrant>>`, no generation-counter bookkeeping (that's
/// `PgRoleGrantStore`'s job, exercised by the Docker integration tests).
#[derive(Clone, Default)]
pub struct InMemoryRoleGrants(pub Arc<Mutex<HashMap<Uuid, RoleGrant>>>);

#[async_trait]
impl RoleGrantStore for InMemoryRoleGrants {
    async fn grant(&self, g: &RoleGrant) -> Result<(), AuthzError> {
        self.0.lock().unwrap().insert(g.id, g.clone());
        Ok(())
    }

    async fn revoke(&self, id: Uuid) -> Result<(), AuthzError> {
        self.0.lock().unwrap().remove(&id);
        Ok(())
    }

    // Txn-scoped twins (SMA-446, Slice B — the `RoleService::grant`/`revoke` reference
    // pattern B5-B7 copy): this fake has no real backing transaction, so `tx` is ignored and
    // the mutation applies immediately — mirrors `grant`/`revoke` above.
    async fn grant_in(&self, _tx: &dyn Transaction, g: &RoleGrant) -> Result<(), AuthzError> {
        self.0.lock().unwrap().insert(g.id, g.clone());
        Ok(())
    }

    async fn revoke_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<bool, AuthzError> {
        Ok(self.0.lock().unwrap().remove(&id).is_some())
    }

    async fn list_all(&self) -> Result<Vec<RoleGrant>, AuthzError> {
        Ok(self.0.lock().unwrap().values().cloned().collect())
    }

    async fn list_by_principal(&self, p: &PrincipalId) -> Result<Vec<RoleGrant>, AuthzError> {
        Ok(self.0.lock().unwrap().values().filter(|g| g.principal == *p).cloned().collect())
    }

    async fn find(&self, id: Uuid) -> Result<Option<RoleGrant>, AuthzError> {
        Ok(self.0.lock().unwrap().get(&id).cloned())
    }
}

#[async_trait]
impl AgentGrantRemover for InMemoryRoleGrants {
    async fn remove_agent_grants_in(&self, _tx: &dyn Transaction, principal: &PrincipalId, org: &OrganizationId) -> Result<Vec<RoleGrant>, AuthzError> {
        let filter = RoleGrantFilter::at_agents_of(org.clone(), Some(principal.clone()), None, None);
        Ok(self.0.lock().unwrap().extract_if(|_, g| filter.matches(g, None)).map(|(_, g)| g).collect())
    }
}

/// In-memory `RoleGrantQuery` fake (SMA-676). It reads the SAME grants map as the
/// `InMemoryRoleGrants` it was built over, so a grant written through the store is visible to
/// the query — and the SAME `principal_kinds` map as the `TenancyStore` it was built over, so
/// `set_kind` here and a kind set directly on that shared store agree: a principal with no
/// entry has no row, and `PgRoleGrantStore::find`'s inner join drops its grants from a
/// kind-filtered answer, so this fake drops them too. Task 6's `MembershipListQuery for
/// InMemoryMemberships` reads the same `principal_kinds` map, over the same `TenancyStore`.
#[derive(Clone, Default)]
pub struct InMemoryRoleGrantQuery {
    grants: Arc<Mutex<HashMap<Uuid, RoleGrant>>>,
    kinds: Arc<Mutex<HashMap<Uuid, PrincipalKind>>>,
}

impl InMemoryRoleGrantQuery {
    pub fn over(store: &InMemoryRoleGrants, tenancy: &TenancyStore) -> Self {
        Self {
            grants: store.0.clone(),
            kinds: tenancy.principal_kinds.clone(),
        }
    }

    pub fn set_kind(&self, principal: &PrincipalId, kind: PrincipalKind) {
        self.kinds.lock().unwrap().insert(principal.uuid(), kind);
    }
}

#[async_trait]
impl RoleGrantQuery for InMemoryRoleGrantQuery {
    async fn find(&self, f: &RoleGrantFilter, limit: u64, offset: u64) -> Result<Vec<RoleGrant>, AuthzError> {
        let kinds = self.kinds.lock().unwrap().clone();
        let mut hits: Vec<RoleGrant> = self
            .grants
            .lock()
            .unwrap()
            .values()
            .filter(|g| f.matches(g, kinds.get(&g.principal.uuid()).copied()))
            .cloned()
            .collect();
        hits.sort_by_key(|g| (g.principal.uuid(), g.id));
        Ok(hits.into_iter().skip(offset as usize).take(limit as usize).collect())
    }
}

/// In-memory `PolicyStore` fake for `policies.rs` unit tests: rejects mutation of an
/// already-persisted `system = true` row, mirroring `PgPolicyStore`'s posture, without any
/// Cedar parse/schema validation (that's `authz::schema::validate_policy`'s own unit suite).
#[derive(Clone, Default)]
pub struct InMemoryPolicies {
    docs: Arc<Mutex<HashMap<String, PolicyDocument>>>,
    gen_counter: Arc<AtomicU64>,
}

#[async_trait]
impl PolicyStore for InMemoryPolicies {
    async fn list_all(&self) -> Result<Vec<PolicyDocument>, AuthzError> {
        Ok(self.docs.lock().unwrap().values().cloned().collect())
    }

    async fn put(&self, doc: &PolicyDocument) -> Result<(), AuthzError> {
        let mut docs = self.docs.lock().unwrap();
        if docs.get(&doc.policy_id).is_some_and(|existing| existing.system) {
            return Err(AuthzError::SystemImmutable(doc.policy_id.clone()));
        }
        docs.insert(doc.policy_id.clone(), doc.clone());
        drop(docs);
        self.gen_counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn delete(&self, policy_id: &str) -> Result<(), AuthzError> {
        let mut docs = self.docs.lock().unwrap();
        if docs.get(policy_id).is_some_and(|existing| existing.system) {
            return Err(AuthzError::SystemImmutable(policy_id.to_string()));
        }
        docs.remove(policy_id);
        drop(docs);
        self.gen_counter.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    // Txn-scoped twins (SMA-446, Slice B Task B5 — the `PolicyService::put`/`delete`
    // reference pattern copies `RoleService::grant`/`revoke`'s posture): this fake has no
    // real backing transaction, so `tx` is ignored and the mutation applies immediately —
    // mirrors `InMemoryRoleGrants::grant_in`/`revoke_in`. There is no concurrent racer against
    // a single in-memory `Mutex`-guarded map, so `put_in` never has anything to absorb — it
    // only ever reports `Inserted`/`Updated`, mirroring `put`'s own insert-or-update posture
    // (`AbsorbedIdempotent` is exercised by the real-Postgres savepoint tests instead).
    async fn put_in(&self, _tx: &dyn Transaction, doc: &PolicyDocument) -> Result<PutOutcome, AuthzError> {
        let mut docs = self.docs.lock().unwrap();
        if docs.get(&doc.policy_id).is_some_and(|existing| existing.system) {
            return Err(AuthzError::SystemImmutable(doc.policy_id.clone()));
        }
        let outcome = if docs.contains_key(&doc.policy_id) { PutOutcome::Updated } else { PutOutcome::Inserted };
        docs.insert(doc.policy_id.clone(), doc.clone());
        Ok(outcome)
    }

    async fn delete_in(&self, _tx: &dyn Transaction, policy_id: &str) -> Result<bool, AuthzError> {
        let mut docs = self.docs.lock().unwrap();
        if docs.get(policy_id).is_some_and(|existing| existing.system) {
            return Err(AuthzError::SystemImmutable(policy_id.to_string()));
        }
        Ok(docs.remove(policy_id).is_some())
    }

    async fn policy_gen(&self) -> Result<u64, AuthzError> {
        Ok(self.gen_counter.load(Ordering::SeqCst))
    }

    async fn bump_policy_gen(&self) -> Result<u64, AuthzError> {
        Ok(self.gen_counter.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

/// `PlatformAccessGuard` fake for `policies.rs` unit tests (SMA-1120): it returns scripted policies and
/// grants, and counts its calls. The lock has no meaning in memory.
#[derive(Clone, Default)]
pub struct FakePlatformAccess {
    access: PlatformAccess,
    calls: Arc<AtomicUsize>,
}

impl FakePlatformAccess {
    /// The starter policies plus `custom`, and `caller_grants`.
    pub fn with(custom: Vec<PolicyDocument>, caller_grants: Vec<RoleGrant>) -> Self {
        let mut policies = starter_policies();
        policies.extend(custom);
        Self {
            access: PlatformAccess {
                policies,
                caller_grants,
                row_grants: Vec::new(),
            },
            calls: Arc::default(),
        }
    }

    /// The starter policies, and one `platform_admin` grant of `caller`.
    pub fn platform_admin(caller: &Prn) -> Self {
        let id = Uuid::from_u128(0xad);
        let grant = RoleGrant {
            id,
            principal: PrincipalId::from_prn(caller.clone()),
            role_key: "platform_admin".to_string(),
            scope: GrantScope::Root,
            linked_policy_id: format!("grant:{id}"),
            created_at: Utc::now(),
        };
        Self::with(Vec::new(), vec![grant])
    }

    /// The same, but with `row` in place of the stored row with its id.
    pub fn with_row(mut self, row: PolicyDocument) -> Self {
        self = self.without_row(&row.policy_id);
        self.access.policies.push(row);
        self
    }

    /// The same, but with no stored row at `policy_id`.
    pub fn without_row(mut self, policy_id: &str) -> Self {
        self.access.policies.retain(|p| p.policy_id != policy_id);
        self
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl PlatformAccessGuard for FakePlatformAccess {
    async fn lock_and_load_in(&self, _tx: &dyn Transaction, _caller: &PrincipalId) -> Result<PlatformAccess, AuthzError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.access.clone())
    }
}

/// `EntitySliceLoader` fake: the slice for (Root, the principal), with an active user (SMA-1120). It counts
/// its calls.
#[derive(Clone, Default)]
pub struct FakeSliceLoader {
    principal_is_gone: bool,
    calls: Arc<AtomicUsize>,
}

impl FakeSliceLoader {
    /// A loader that finds no row for the principal.
    pub fn with_no_principal() -> Self {
        Self {
            principal_is_gone: true,
            calls: Arc::default(),
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EntitySliceLoader for FakeSliceLoader {
    async fn load(&self, resource: &Prn, principal: &Prn) -> Result<EntitySlice, AuthzError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(*resource, root_prn(), "a policy is a resource of Root");
        if self.principal_is_gone {
            return Err(AuthzError::ResourceNotFound("principal".to_string()));
        }
        let uid = to_cedar_uid(principal);
        let text = |s: &str| ContextValue::Str(s.to_string());
        Ok(EntitySlice {
            entities: vec![
                SliceEntity {
                    uid: (ROOT_ENTITY.0.to_string(), ROOT_ENTITY.1.to_string()),
                    parents: vec![],
                    attrs: BTreeMap::new(),
                },
                SliceEntity {
                    uid: (uid.entity_type, uid.entity_id),
                    parents: vec![],
                    attrs: BTreeMap::from([("kind".to_string(), text("user")), ("status".to_string(), text("active"))]),
                },
            ],
        })
    }

    async fn entity_gen(&self) -> Result<u64, AuthzError> {
        Ok(0)
    }
}

/// In-memory `ServiceAccountRepository` fake for `service_accounts.rs` unit tests (SMA-445
/// Task 16), faithful to the port's doc contract: duplicate name PER OWNER ->
/// `Conflict(ServiceAccountNameTaken)` (D7); `set_principal_status` mirrors D16 (status lives
/// on the `Principal`, never on `ServiceAccount` itself) via a SEPARATE `statuses` map, keyed
/// the same way `PgServiceAccountRepository` splits `principal`/`service_account` across two
/// tables — missing id -> `NotFound`.
#[derive(Clone, Default)]
pub struct InMemoryServiceAccounts {
    pub accounts: Arc<Mutex<HashMap<Uuid, ServiceAccount>>>,
    pub statuses: Arc<Mutex<HashMap<Uuid, PrincipalStatus>>>,
}

#[async_trait]
impl ServiceAccountRepository for InMemoryServiceAccounts {
    async fn create(&self, principal: &Principal, sa: &ServiceAccount) -> Result<(), RepositoryError> {
        let mut accounts = self.accounts.lock().unwrap();
        if accounts.values().any(|existing| existing.owner == sa.owner && existing.name == sa.name) {
            return Err(RepositoryError::Conflict(ConflictKind::ServiceAccountNameTaken));
        }
        accounts.insert(sa.principal_id.uuid(), sa.clone());
        drop(accounts);
        self.statuses.lock().unwrap().insert(principal.id.uuid(), principal.status);
        Ok(())
    }

    // Txn-scoped twin (SMA-446, Slice B Task B7 — the `ServiceAccountService::create`
    // reference pattern): this fake has no real backing transaction, so `tx` is ignored and
    // the mutation applies immediately — mirrors `InMemoryRoleGrants::grant`/`grant_in`.
    async fn create_in(&self, _tx: &dyn Transaction, principal: &Principal, sa: &ServiceAccount) -> Result<(), RepositoryError> {
        let mut accounts = self.accounts.lock().unwrap();
        if accounts.values().any(|existing| existing.owner == sa.owner && existing.name == sa.name) {
            return Err(RepositoryError::Conflict(ConflictKind::ServiceAccountNameTaken));
        }
        accounts.insert(sa.principal_id.uuid(), sa.clone());
        drop(accounts);
        self.statuses.lock().unwrap().insert(principal.id.uuid(), principal.status);
        Ok(())
    }

    async fn find(&self, id: &PrincipalId) -> Result<Option<ServiceAccountRecord>, RepositoryError> {
        let Some(account) = self.accounts.lock().unwrap().get(&id.uuid()).cloned() else {
            return Ok(None);
        };
        // Mirrors `PgServiceAccountRepository::find`'s posture: the status comes from the
        // SEPARATE `statuses` map (D16 — never from `ServiceAccount` itself).
        let status = self.statuses.lock().unwrap().get(&id.uuid()).copied().unwrap_or(PrincipalStatus::Active);
        Ok(Some(ServiceAccountRecord { account, status }))
    }

    async fn list_by_owner(&self, owner: &TenancyNodeRef, q: &ListQuery<ServiceAccountSortField>) -> Result<Vec<ServiceAccountRecord>, RepositoryError> {
        let text = q.text.as_ref().map(|t| t.to_lowercase());
        let accounts = self.accounts.lock().unwrap();
        let mut items: Vec<ServiceAccount> = accounts
            .values()
            .filter(|sa| &sa.owner == owner && text.as_ref().is_none_or(|t| sa.name.to_lowercase().contains(t)))
            .cloned()
            .collect();
        drop(accounts);
        match q.sort.field {
            ServiceAccountSortField::CreatedAt => items.sort_by_key(|sa| (sa.created_at, sa.principal_id.uuid())),
            ServiceAccountSortField::Name => items.sort_by_key(|sa| (sa.name.to_lowercase(), sa.principal_id.uuid())),
        }
        if q.sort.direction == SortDirection::Desc {
            items.reverse();
        }

        let statuses = self.statuses.lock().unwrap();
        Ok(items
            .into_iter()
            .skip(q.offset as usize)
            .take(q.limit as usize)
            .map(|account| {
                let status = statuses.get(&account.principal_id.uuid()).copied().unwrap_or(PrincipalStatus::Active);
                ServiceAccountRecord { account, status }
            })
            .collect())
    }

    async fn set_principal_status(&self, id: &PrincipalId, status: PrincipalStatus) -> Result<(), RepositoryError> {
        let mut statuses = self.statuses.lock().unwrap();
        if !statuses.contains_key(&id.uuid()) {
            return Err(RepositoryError::NotFound);
        }
        statuses.insert(id.uuid(), status);
        Ok(())
    }

    // Txn-scoped twin (SMA-446, Slice B Task B7 — the `ServiceAccountService::archive`
    // reference pattern): `tx` is ignored, mirroring `create_in`/`InMemoryRoleGrants::
    // revoke_in` above.
    async fn set_principal_status_in(&self, _tx: &dyn Transaction, id: &PrincipalId, status: PrincipalStatus) -> Result<(), RepositoryError> {
        let mut statuses = self.statuses.lock().unwrap();
        if !statuses.contains_key(&id.uuid()) {
            return Err(RepositoryError::NotFound);
        }
        statuses.insert(id.uuid(), status);
        Ok(())
    }
}

/// The key plus its stored hash, exactly what `ApiKeyRepository::find_by_id` returns — a
/// named alias so `InMemoryApiKeys`'s backing map doesn't trip clippy's `type_complexity`.
type StoredKey = (ApiKey, Vec<u8>);

/// In-memory `ApiKeyRepository` fake for `service_accounts.rs`/a future `ApiKeyService`'s
/// unit tests (SMA-445 Task 16): duplicate `key_hash` -> `Conflict(ApiKeyHashCollision)` (D7),
/// mirroring `PgApiKeyRepository`; `list_ids_by_service_account` is the one method archive-
/// evict actually needs, but the full port surface is implemented so the fake stays reusable
/// for Task 17's own tests without another round of fake-writing.
#[derive(Clone, Default)]
pub struct InMemoryApiKeys(pub Arc<Mutex<HashMap<ApiKeyId, StoredKey>>>);

#[async_trait]
impl ApiKeyRepository for InMemoryApiKeys {
    async fn issue(&self, key: &ApiKey, key_hash: &[u8]) -> Result<(), RepositoryError> {
        let mut keys = self.0.lock().unwrap();
        if keys.values().any(|(_, h)| h.as_slice() == key_hash) {
            return Err(RepositoryError::Conflict(ConflictKind::ApiKeyHashCollision));
        }
        keys.insert(key.id, (key.clone(), key_hash.to_vec()));
        Ok(())
    }

    // Txn-scoped twin (SMA-446, Slice B Task B6 — the `ApiKeyService::issue` reference
    // pattern): this fake has no real backing transaction, so `tx` is ignored and the
    // mutation applies immediately — mirrors `InMemoryRoleGrants::grant`/`grant_in`.
    async fn issue_in(&self, _tx: &dyn Transaction, key: &ApiKey, key_hash: &[u8]) -> Result<(), RepositoryError> {
        let mut keys = self.0.lock().unwrap();
        if keys.values().any(|(_, h)| h.as_slice() == key_hash) {
            return Err(RepositoryError::Conflict(ConflictKind::ApiKeyHashCollision));
        }
        keys.insert(key.id, (key.clone(), key_hash.to_vec()));
        Ok(())
    }

    async fn find_by_id(&self, id: ApiKeyId) -> Result<Option<(ApiKey, Vec<u8>)>, RepositoryError> {
        Ok(self.0.lock().unwrap().get(&id).cloned())
    }

    async fn revoke(&self, id: ApiKeyId, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        let mut keys = self.0.lock().unwrap();
        if let Some((key, _)) = keys.get_mut(&id)
            && key.status != ApiKeyStatus::Revoked
        {
            key.status = ApiKeyStatus::Revoked;
            key.revoked_at = Some(now);
        }
        Ok(())
    }

    // Txn-scoped twin, mirroring `issue_in` above: `tx` is ignored, the mutation applies
    // immediately, and the returned bool reports whether THIS call actually performed the
    // Active -> Revoked transition (`false` for an idempotent no-op — already revoked, or the
    // id was never issued at all).
    async fn revoke_in(&self, _tx: &dyn Transaction, id: ApiKeyId, now: DateTime<Utc>) -> Result<bool, RepositoryError> {
        let mut keys = self.0.lock().unwrap();
        let Some((key, _)) = keys.get_mut(&id) else {
            return Ok(false);
        };
        if key.status == ApiKeyStatus::Revoked {
            return Ok(false);
        }
        key.status = ApiKeyStatus::Revoked;
        key.revoked_at = Some(now);
        Ok(true)
    }

    async fn list_by_service_account(&self, sa: &PrincipalId, sort: Sort<ApiKeySortField>, limit: u64, offset: u64) -> Result<Vec<ApiKey>, RepositoryError> {
        let keys = self.0.lock().unwrap();
        let mut items: Vec<&ApiKey> = keys.values().map(|(k, _)| k).filter(|k| &k.service_account_id == sa).collect();
        let time = |k: &ApiKey| match sort.field {
            ApiKeySortField::CreatedAt => Some(k.created_at),
            ApiKeySortField::ExpiresAt => k.expires_at,
            ApiKeySortField::LastUsedAt => k.last_used_at,
        };
        // A missing time is last in both directions.
        items.sort_by(|a, b| {
            let (x, y) = (time(a), time(b));
            x.is_none().cmp(&y.is_none()).then_with(|| {
                let order = (x, a.id.uuid()).cmp(&(y, b.id.uuid()));
                if sort.direction == SortDirection::Desc { order.reverse() } else { order }
            })
        });
        Ok(items.into_iter().skip(offset as usize).take(limit as usize).cloned().collect())
    }

    async fn list_ids_by_service_account(&self, sa: &PrincipalId) -> Result<Vec<ApiKeyId>, RepositoryError> {
        Ok(self.0.lock().unwrap().values().filter(|(k, _)| &k.service_account_id == sa).map(|(k, _)| k.id).collect())
    }

    async fn touch_last_used(&self, id: ApiKeyId, now: DateTime<Utc>, throttle_secs: u64) -> Result<(), RepositoryError> {
        let mut keys = self.0.lock().unwrap();
        if let Some((key, _)) = keys.get_mut(&id) {
            let should_update = key.last_used_at.is_none_or(|t| now - t >= chrono::Duration::seconds(throttle_secs as i64));
            if should_update {
                key.last_used_at = Some(now);
            }
        }
        Ok(())
    }
}

/// Deterministic fake `SecretHasher` for `api_keys.rs` unit tests (SMA-445 Task 17): an
/// identity transform (`hash(secret) == secret`), so a test can assert "the stored hash ==
/// `hasher.hash(secret)`" without pulling in `adapters::api_keys::HmacSecretHasher`'s real
/// HMAC — that adapter needs a real `Pepper`, an adapter-layer concern the application layer's
/// unit tests shouldn't need to construct just to exercise authorization plumbing.
#[derive(Clone, Copy, Default)]
pub struct FakeSecretHasher;

impl SecretHasher for FakeSecretHasher {
    fn hash(&self, secret: &[u8]) -> Vec<u8> {
        secret.to_vec()
    }

    fn verify(&self, secret: &[u8], expected: &[u8]) -> bool {
        secret == expected
    }
}

/// Deterministic fake `KeyEntropy` for `api_keys.rs` unit tests: sequential, never-repeating
/// 32-byte "secrets" (the call counter right-aligned into an otherwise-zero buffer), mirroring
/// `SeqIds`'s own sequential-not-random posture. Real entropy would make `issue`'s "returns
/// plaintext once, persists only the hash" assertions harder to pin down deterministically, and
/// would risk two calls in the same test colliding on `InMemoryApiKeys::issue`'s hash-uniqueness
/// guard purely by bad luck.
#[derive(Default)]
pub struct SeqKeyEntropy(AtomicU64);

impl KeyEntropy for SeqKeyEntropy {
    fn new_secret(&self) -> [u8; 32] {
        let n = self.0.fetch_add(1, Ordering::Relaxed);
        let mut secret = [0u8; 32];
        secret[24..].copy_from_slice(&n.to_be_bytes());
        secret
    }
}

/// The `Transaction` [`FakeUnitOfWork::begin`] hands out: `commit` always succeeds AND
/// increments the issuing [`FakeUnitOfWork`]'s own commit counter (SMA-469 review fix — see
/// [`FakeUnitOfWork::commits`]'s doc); dropping it without calling `commit` — an early
/// `return` on a `NotFound`/validation error, mirroring real rollback-on-drop — never touches
/// the counter, exactly like a real transaction that never commits. `savepoint` is never
/// reached by any current caller (`RoleService`'s reference pattern never opens one), and
/// `as_any` downcasts to itself, mirroring `SeaOrmTransaction`'s own `as_any` contract.
///
/// `pub(crate)` (SMA-481): `system_retirement`'s own `ScriptedRetirer` fake hands this SAME
/// type out of `begin_retirement` — its port returns a `Transaction` directly rather than going
/// through a `UnitOfWork`, but the "was this ever actually committed" guarantee this type gives
/// is exactly what its refusal tests need too. Reused, not re-derived — do not clone this type.
pub(crate) struct CountingTransaction(pub(crate) Arc<AtomicUsize>);

impl CountingTransaction {
    /// A `CountingTransaction` with no shared owner (SMA-606 Task 4): its commit counter is a
    /// throwaway `Arc`, for the node-repository fakes' `create`/`rename`/`set_status` wrappers,
    /// which need SOME `Transaction` to hand their `_in` twin but have no `FakeUnitOfWork`/
    /// caller to share a counter with (unlike `FakeUnitOfWork::begin`, which hands out a
    /// `CountingTransaction` sharing ITS OWN counter so `FakeUnitOfWork::commits` can assert on
    /// it). `pub(crate)` — not private to one impl — so Task 5's membership fake can reuse it
    /// too.
    pub(crate) fn detached() -> Self {
        CountingTransaction(Arc::new(AtomicUsize::new(0)))
    }
}

#[async_trait]
impl Transaction for CountingTransaction {
    async fn commit(self: Box<Self>) -> Result<(), RepositoryError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn savepoint(&mut self) -> Result<Box<dyn Savepoint<'_>>, RepositoryError> {
        unimplemented!("application-layer unit tests never open a savepoint")
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// In-memory `UnitOfWork` fake for application-service unit tests (SMA-446 Slice B — the
/// `RoleService::grant`/`revoke` reference pattern B5-B7 copy): `begin` always succeeds with
/// a [`CountingTransaction`] sharing this fake's own counter. There is no real backing store
/// for these fakes to make atomic (`InMemoryRoleGrants::grant_in`/`revoke_in`, [`FakeOutbox::
/// enqueue`], [`FakeAuditLog::record`] all ignore the `&dyn Transaction` they're handed and
/// mutate their own state immediately) — what these unit tests actually exercise is the
/// SERVICE's control flow (does it call the right ports, in the right order, only once every
/// prior step succeeded); real cross-table commit/rollback atomicity is proven by the
/// Postgres integration tests instead.
///
/// `commits()` (SMA-469 review fix) reports how many transactions this fake has ever handed
/// out were actually committed. Every other fake in this module mutates its own state
/// regardless of whether `commit` is ever called — deleting a service's `tx.commit().await?`
/// line entirely would otherwise pass every existing unit test unnoticed. A test that asserts
/// `commits() == 1` after a successful mutating call closes that gap; mirrors how
/// [`FakeDeadLetters::replay_matching_calls`] exposes a call counter for its own "must not be
/// called" guarantee.
#[derive(Clone, Default)]
pub struct FakeUnitOfWork(Arc<AtomicUsize>);

impl FakeUnitOfWork {
    pub fn commits(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl UnitOfWork for FakeUnitOfWork {
    async fn begin(&self) -> Result<Box<dyn Transaction>, RepositoryError> {
        Ok(Box::new(CountingTransaction(self.0.clone())))
    }
}

/// In-memory `Outbox` fake for `roles.rs` (and later B5-B7) unit tests: records every
/// enqueued event (ignoring `tx`, see [`FakeUnitOfWork`]'s doc) so a test can assert exactly
/// what — and how many — events a use case emitted.
#[derive(Clone, Default)]
pub struct FakeOutbox(pub Arc<Mutex<Vec<DomainEvent>>>);

#[async_trait]
impl Outbox for FakeOutbox {
    async fn enqueue(&self, _tx: &dyn Transaction, ev: &DomainEvent) -> Result<(), RepositoryError> {
        self.0.lock().unwrap().push(ev.clone());
        Ok(())
    }
}

/// In-memory `AuditLog` fake for `roles.rs` (and later B5-B7) unit tests: `record` records
/// every in-txn call (ignoring `tx`, see [`FakeUnitOfWork`]'s doc) so a test can assert what
/// was written. `record_out_of_band` records into the SAME buffer (SMA-477), so a caller that
/// audits outside a transaction is asserted on in one place. `query` is unused by every
/// current caller of this fake and panics if reached — a future caller that needs it should
/// extend this fake rather than silently no-op (mirrors this module's other `InMemory*` fakes'
/// "implement exactly what's exercised" posture).
#[derive(Clone, Default)]
pub struct FakeAuditLog(pub Arc<Mutex<Vec<AuditEntry>>>);

#[async_trait]
impl AuditLog for FakeAuditLog {
    async fn record_out_of_band(&self, e: &AuditEntry) -> Result<(), RepositoryError> {
        // SMA-477: `bootstrap::reconcile_policies` holds no `Transaction`, so it records
        // out of band. Same buffer as `record` — assertions read one place.
        self.0.lock().unwrap().push(e.clone());
        Ok(())
    }

    async fn record(&self, _tx: &dyn Transaction, e: &AuditEntry) -> Result<(), RepositoryError> {
        self.0.lock().unwrap().push(e.clone());
        Ok(())
    }

    async fn query(&self, _f: &AuditFilter) -> Result<AuditPage, RepositoryError> {
        unimplemented!("application-layer unit tests never call query")
    }
}

/// An `AuditLog` whose in-transaction write always fails, to prove that a failed audit write
/// fails the call and never commits (SMA-712, SMA-928).
pub(crate) struct FailingRecord;

#[async_trait]
impl AuditLog for FailingRecord {
    async fn record_out_of_band(&self, _e: &AuditEntry) -> Result<(), RepositoryError> {
        unimplemented!("the callers audit inside the transaction")
    }

    async fn record(&self, _tx: &dyn Transaction, _e: &AuditEntry) -> Result<(), RepositoryError> {
        Err(RepositoryError::Backend(Box::new(std::io::Error::other("audit sink down"))))
    }

    async fn query(&self, _f: &AuditFilter) -> Result<AuditPage, RepositoryError> {
        unimplemented!("the callers never query")
    }
}

/// An `AuditLog` whose out-of-band writes always fail — proves boot survives a failed audit
/// write (SMA-477 D9). `record`/`query` are unreachable for this fake's only caller.
#[derive(Clone, Default)]
pub struct FailingAuditLog;

#[async_trait]
impl AuditLog for FailingAuditLog {
    async fn record_out_of_band(&self, _e: &AuditEntry) -> Result<(), RepositoryError> {
        Err(RepositoryError::Backend(Box::new(std::io::Error::other("audit sink down"))))
    }

    async fn record(&self, _tx: &dyn Transaction, _e: &AuditEntry) -> Result<(), RepositoryError> {
        unimplemented!("FailingAuditLog is only used for the out-of-band path")
    }

    async fn query(&self, _f: &AuditFilter) -> Result<AuditPage, RepositoryError> {
        unimplemented!("FailingAuditLog is only used for the out-of-band path")
    }
}

/// In-memory [`DeadLetters`] for service tests (SMA-469). `replay_in`/`discard_in` REMOVE the
/// entry, so a second call on the same id returns `None` — matching the adapter, whose
/// `AND parked = true` predicate makes a replayed or discarded row unmatchable.
#[derive(Clone, Default)]
pub struct FakeDeadLetters {
    entries: Arc<Mutex<Vec<DeadLetterEntry>>>,
    replay_matching_calls: Arc<AtomicUsize>,
}

impl FakeDeadLetters {
    pub fn seed(&self, e: DeadLetterEntry) {
        self.entries.lock().unwrap().push(e);
    }
    pub fn replay_matching_calls(&self) -> usize {
        self.replay_matching_calls.load(Ordering::SeqCst)
    }
    fn take(&self, id: Uuid) -> Option<DeadLetterEntry> {
        let mut g = self.entries.lock().unwrap();
        let idx = g.iter().position(|e| e.id == id)?;
        Some(g.remove(idx))
    }
}

#[async_trait]
impl DeadLetters for FakeDeadLetters {
    /// The sort, the keyset and the limit of the adapter. It does not apply the filters. It cuts
    /// each time to microseconds, as Postgres does.
    async fn list(&self, f: &DeadLetterFilter) -> Result<Vec<DeadLetterEntry>, RepositoryError> {
        let key = |id: Uuid, parked_at: Option<DateTime<Utc>>| match f.sort.field {
            DeadLetterSortField::Recorded => (DateTime::UNIX_EPOCH, id),
            DeadLetterSortField::ParkedAt => (parked_at.map_or(DateTime::UNIX_EPOCH, |t| t.trunc_subsecs(6)), id),
        };
        let mut entries = self.entries.lock().unwrap().clone();
        entries.sort_by_key(|e| key(e.id, e.parked_at));
        if f.sort.direction == SortDirection::Desc {
            entries.reverse();
        }
        if let Some(c) = f.cursor {
            let after = key(c.id, c.parked_at);
            entries.retain(|e| match f.sort.direction {
                SortDirection::Asc => key(e.id, e.parked_at) > after,
                SortDirection::Desc => key(e.id, e.parked_at) < after,
            });
        }
        entries.truncate(f.capped_limit() as usize);
        Ok(entries)
    }

    async fn replay_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Option<DeadLetterEntry>, RepositoryError> {
        Ok(self.take(id))
    }

    async fn replay_matching_in(&self, _tx: &dyn Transaction, r: &BulkReplayRequest) -> Result<u64, RepositoryError> {
        self.replay_matching_calls.fetch_add(1, Ordering::SeqCst);
        let mut g = self.entries.lock().unwrap();
        let n = g.len().min(r.capped_max_rows() as usize);
        g.drain(..n);
        Ok(n as u64)
    }

    async fn discard_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Option<DeadLetterEntry>, RepositoryError> {
        Ok(self.take(id))
    }
}

/// A `DeadLetters` whose mutating methods simulate a mid-transaction store failure (SMA-469
/// review fix), mirroring `roles.rs`'s `FailingGrantStore`: every one of `replay_in`/
/// `replay_matching_in`/`discard_in` returns `RepositoryError::Backend`, so a service's error
/// path — surfacing the error, never recording an audit entry, never committing — is proven
/// against a genuine store failure rather than by code inspection alone. `list` is never
/// exercised by any caller of this fake, so it panics rather than silently returning an empty
/// vec (mirrors `FailingGrantStore`'s "implement exactly what's exercised" posture).
#[derive(Clone, Copy, Default)]
pub struct FailingDeadLetters;

fn simulated_backend_failure() -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other("simulated mid-txn store failure")))
}

#[async_trait]
impl DeadLetters for FailingDeadLetters {
    async fn list(&self, _f: &DeadLetterFilter) -> Result<Vec<DeadLetterEntry>, RepositoryError> {
        unimplemented!("this fake only exercises the mutating methods")
    }

    async fn replay_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<Option<DeadLetterEntry>, RepositoryError> {
        Err(simulated_backend_failure())
    }

    async fn replay_matching_in(&self, _tx: &dyn Transaction, _r: &BulkReplayRequest) -> Result<u64, RepositoryError> {
        Err(simulated_backend_failure())
    }

    async fn discard_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<Option<DeadLetterEntry>, RepositoryError> {
        Err(simulated_backend_failure())
    }
}

/// Counting `PolicyGenBumper` fake for `roles.rs` (and later B5-B7) unit tests: `bump`
/// increments an atomic counter so a test can assert it was — or, for a rolled-back
/// mutation, was NOT — called, and exactly how many times.
#[derive(Clone, Default)]
pub struct FakePolicyGenBumper(pub Arc<AtomicU64>);

impl FakePolicyGenBumper {
    pub fn calls(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl PolicyGenBumper for FakePolicyGenBumper {
    async fn bump(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Counts `bump()` calls so a test can assert the post-commit `entity_gen` bump ran, and ran
/// after the commit (SMA-606 Testing case 7) — the `EntityGenBumper` twin of
/// [`FakePolicyGenBumper`] above.
#[derive(Clone, Default)]
pub struct CountingGenBumper(pub Arc<AtomicUsize>);

impl CountingGenBumper {
    pub fn bumps(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EntityGenBumper for CountingGenBumper {
    async fn bump(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// An `EntityGenBumper` that snapshots a SHARED `FakeUnitOfWork`'s own commit counter the
/// instant `bump()` runs (SMA-606 D7; hoisted here from three
/// byte-identical per-module copies in `organizations.rs`/`teams.rs`/`projects.rs` by
/// Task 7 fix-round-1 finding 2 — this module is already `#[cfg(test)]`-gated at the `pub mod fakes`
/// declaration in `application/mod.rs`, so hoisting changes no visibility or shipping
/// posture). `CountingGenBumper` alone cannot distinguish "the bump ran after the commit" from
/// "the bump ran instead of/before the commit": moving `self.gen_bumper.bump().await` above
/// `tx.commit().await?` leaves its call count identical either way. This bumper instead reads
/// `uow.commits()` — which only advances inside `Transaction::commit` — the moment `bump()`
/// fires: if `bump()` ran BEFORE the commit, the snapshot it captures is the PRE-commit count,
/// not the post-commit one. Not to be confused with `system_retirement.rs`'s own
/// `BumpSnapshotBumper`, which implements a different trait (`PolicyGenBumper`) over a
/// different source (a bare `Arc<AtomicUsize>`, not a `FakeUnitOfWork`) — that one stays put.
#[derive(Clone)]
pub struct BumpSnapshotBumper {
    uow: FakeUnitOfWork,
    snapshot_at_bump: Arc<Mutex<Option<usize>>>,
    calls: Arc<AtomicUsize>,
}

impl BumpSnapshotBumper {
    pub fn new(uow: FakeUnitOfWork) -> Self {
        BumpSnapshotBumper {
            uow,
            snapshot_at_bump: Arc::new(Mutex::new(None)),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn snapshot_at_bump(&self) -> Option<usize> {
        *self.snapshot_at_bump.lock().unwrap()
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EntityGenBumper for BumpSnapshotBumper {
    async fn bump(&self) {
        *self.snapshot_at_bump.lock().unwrap() = Some(self.uow.commits());
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

/// The policy twin, for a use case that bumps `policy_gen` (SMA-930).
#[async_trait]
impl PolicyGenBumper for BumpSnapshotBumper {
    async fn bump(&self) {
        EntityGenBumper::bump(self).await;
    }
}

/// In-memory [`IdentityLinkStore`] for `user_identities.rs` unit tests (SMA-712). Like every fake
/// here it ignores the `&dyn Transaction` and mutates at once (see [`FakeUnitOfWork`]), so a
/// write that the service later abandons is NOT rolled back here. `tests/user_identities_pg.rs`
/// proves the rollback against Postgres. `calls()` counts every port call, so a test can prove
/// that a denied caller never reached the store.
///
/// It applies the port's stored-PRN rule: `lock_user_in` and `change_email_in` answer
/// `PrnMismatch` when the seeded user's PRN differs from the caller's canonical PRN.
#[derive(Clone, Default)]
pub struct InMemoryIdentityLinks {
    users: Arc<Mutex<Vec<User>>>,
    identities: Arc<Mutex<Vec<ExternalIdentity>>>,
    calls: Arc<AtomicUsize>,
    fail_next_link: Arc<AtomicBool>,
    race_next_link: Arc<Mutex<Option<ExternalIdentity>>>,
}

impl InMemoryIdentityLinks {
    pub fn seed_user(&self, user: User) {
        self.users.lock().unwrap().push(user);
    }

    pub fn seed_identity(&self, identity: ExternalIdentity) {
        self.identities.lock().unwrap().push(identity);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The next `link_in` fails with `Conflict(ExternalIdentityExists)`, as when a JIT login
    /// inserts the same `(issuer, subject)` between the service's read and its insert.
    pub fn fail_next_link_with_conflict(&self) {
        self.fail_next_link.store(true, Ordering::SeqCst);
    }

    /// The next `link_in` loses a race to a concurrent writer: the fake stores `winner` (as if
    /// that writer committed it) and then fails with `Conflict(ExternalIdentityExists)`, as the
    /// unique constraint does in Postgres. The code review F2 retry path then reads `winner`.
    pub fn race_next_link_with(&self, winner: ExternalIdentity) {
        *self.race_next_link.lock().unwrap() = Some(winner);
    }

    /// The stored-PRN rule of the port: `Ok(None)` for an unknown uuid, `Err(PrnMismatch)` for a
    /// different PRN, else the index of the user.
    fn confirm_user(users: &[User], id: &PrincipalId) -> Result<Option<usize>, RepositoryError> {
        let Some(index) = users.iter().position(|u| u.principal_id.uuid() == id.uuid()) else {
            return Ok(None);
        };
        if users[index].principal_id.canonical() != id.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }
        Ok(Some(index))
    }

    pub fn identities(&self) -> Vec<ExternalIdentity> {
        self.identities.lock().unwrap().clone()
    }

    pub fn user(&self, id: &PrincipalId) -> Option<User> {
        self.users.lock().unwrap().iter().find(|u| u.principal_id.uuid() == id.uuid()).cloned()
    }

    fn touch(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }

    fn view(&self, id: &PrincipalId) -> Option<UserWithIdentities> {
        let user = self.user(id)?;
        let mut identities: Vec<ExternalIdentity> = self.identities.lock().unwrap().iter().filter(|i| i.principal_id.uuid() == id.uuid()).cloned().collect();
        identities.sort_by_key(|i| (i.created_at, i.id));
        Some(UserWithIdentities {
            user,
            status: PrincipalStatus::Active,
            identities,
        })
    }
}

#[async_trait]
impl IdentityLinkStore for InMemoryIdentityLinks {
    async fn find_user_by_email(&self, email: &Email) -> Result<Option<UserWithIdentities>, RepositoryError> {
        self.touch();
        let id = self.users.lock().unwrap().iter().find(|u| u.email == *email).map(|u| u.principal_id.clone());
        Ok(id.and_then(|id| self.view(&id)))
    }

    async fn find_users_by_email_key(&self, email_key: &str, limit: u64) -> Result<Vec<UserWithIdentities>, RepositoryError> {
        self.touch();
        let mut ids: Vec<PrincipalId> = self.users.lock().unwrap().iter().filter(|u| u.email.match_key() == email_key).map(|u| u.principal_id.clone()).collect();
        ids.sort_by_key(PrincipalId::canonical);
        Ok(ids.iter().take(usize::try_from(limit).unwrap_or(usize::MAX)).filter_map(|id| self.view(id)).collect())
    }

    async fn lock_user_in(&self, _tx: &dyn Transaction, id: &PrincipalId) -> Result<Option<PrincipalId>, RepositoryError> {
        self.touch();
        let users = self.users.lock().unwrap();
        Ok(Self::confirm_user(&users, id)?.map(|index| users[index].principal_id.clone()))
    }

    async fn find_identity_in(&self, _tx: &dyn Transaction, issuer: &Issuer, subject: &str) -> Result<Option<ExternalIdentity>, RepositoryError> {
        self.touch();
        Ok(self.identities.lock().unwrap().iter().find(|i| i.issuer == *issuer && i.subject == subject).cloned())
    }

    async fn link_in(&self, _tx: &dyn Transaction, identity: &ExternalIdentity) -> Result<(), RepositoryError> {
        self.touch();
        let mut identities = self.identities.lock().unwrap();
        if let Some(winner) = self.race_next_link.lock().unwrap().take() {
            identities.push(winner);
            return Err(RepositoryError::Conflict(ConflictKind::ExternalIdentityExists));
        }
        let taken = identities.iter().any(|i| i.issuer == identity.issuer && i.subject == identity.subject);
        if self.fail_next_link.swap(false, Ordering::SeqCst) || taken {
            return Err(RepositoryError::Conflict(ConflictKind::ExternalIdentityExists));
        }
        identities.push(identity.clone());
        Ok(())
    }

    async fn unlink_in(&self, _tx: &dyn Transaction, user: &PrincipalId, identity_id: Uuid) -> Result<Option<ExternalIdentity>, RepositoryError> {
        self.touch();
        let mut identities = self.identities.lock().unwrap();
        let position = identities.iter().position(|i| i.id == identity_id && i.principal_id.uuid() == user.uuid());
        Ok(position.map(|p| identities.remove(p)))
    }

    async fn change_email_in(&self, _tx: &dyn Transaction, user: &PrincipalId, email: &Email, now: DateTime<Utc>) -> Result<Option<Mutated<EmailChange>>, RepositoryError> {
        self.touch();
        let mut users = self.users.lock().unwrap();
        // Postgres locks the row first, so an unknown user is `None` before any conflict.
        let Some(index) = Self::confirm_user(&users, user)? else {
            return Ok(None);
        };
        let old = users[index].email.as_str().to_string();
        if old == email.as_str() {
            return Ok(Some(Mutated {
                value: EmailChange { old, new: email.clone() },
                changed: false,
            }));
        }
        if users.iter().any(|u| u.email == *email) {
            return Err(RepositoryError::Conflict(ConflictKind::EmailTaken));
        }
        users[index].email = email.clone();
        users[index].updated_at = now;
        Ok(Some(Mutated {
            value: EmailChange { old, new: email.clone() },
            changed: true,
        }))
    }

    async fn user_view_in(&self, _tx: &dyn Transaction, id: &PrincipalId) -> Result<Option<UserWithIdentities>, RepositoryError> {
        self.touch();
        Ok(self.view(id))
    }
}

/// A clock and the time that it takes at the next `lock_node_in`.
type ClockStep = (FixedClock, DateTime<Utc>);
type LockRenew = (InvitationLink, DateTime<Utc>);

/// In-memory `InvitationStore` fake (SMA-930). The tenancy store gives `lock_node_in` its node
/// status. A row lives in one `Vec`, and `calls()` lists the names of the `_in` methods that were
/// called, in order, so a test can pin the lock order of `InvitationService::create`.
#[derive(Clone, Default)]
pub struct InMemoryInvitations {
    pub store: TenancyStore,
    rows: Arc<Mutex<Vec<Invitation>>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
    lose_next_delete: Arc<AtomicBool>,
    lose_next_set_link: Arc<AtomicBool>,
    lock_clock: Arc<Mutex<Option<ClockStep>>>,
    lock_renew: Arc<Mutex<Option<LockRenew>>>,
    forget_members: Arc<AtomicBool>,
    node_lock_answer: Arc<Mutex<Option<Option<NodeStatus>>>>,
    member_seeds: Arc<Mutex<Vec<(PrincipalId, TenancyNodeRef)>>>,
    grant_seeds: Arc<Mutex<Vec<(PrincipalId, String, TenancyNodeRef)>>>,
}

impl InMemoryInvitations {
    #[must_use]
    pub fn with_store(store: TenancyStore) -> Self {
        InMemoryInvitations { store, ..Self::default() }
    }

    pub fn seed(&self, invitation: Invitation) {
        self.rows.lock().unwrap().push(invitation);
    }

    /// Makes `is_member` and `is_member_in` answer `true` for exactly this node.
    pub fn seed_member(&self, principal: PrincipalId, node: TenancyNodeRef) {
        self.member_seeds.lock().unwrap().push((principal, node));
    }

    /// Makes `has_grant_in` answer `true` for exactly this role at exactly this node.
    pub fn seed_grant(&self, principal: PrincipalId, role_key: &str, node: TenancyNodeRef) {
        self.grant_seeds.lock().unwrap().push((principal, role_key.to_string(), node));
    }

    /// Every stored row, in insert order.
    pub fn all(&self) -> Vec<Invitation> {
        self.rows.lock().unwrap().clone()
    }

    /// The next `delete_in` removes no row and answers `false`, as when a login or another admin
    /// took the row between the service's read and its delete.
    pub fn lose_next_delete(&self) {
        self.lose_next_delete.store(true, Ordering::SeqCst);
    }

    /// The next `set_link_in` removes the row and answers `false`, as when another admin cancelled
    /// the invite between the service's read and its update.
    pub fn lose_next_set_link(&self) {
        self.lose_next_set_link.store(true, Ordering::SeqCst);
    }

    /// The next `lock_in` forgets every seeded membership, as when an admin detached the person
    /// after the lock-free read (SMA-974).
    pub fn forget_members_at_next_row_lock(&self) {
        self.forget_members.store(true, Ordering::SeqCst);
    }

    /// The next `lock_in` renews the row with `link` and `expires_at` before it answers, as when
    /// another admin renewed the invite between the service's read and its lock (SMA-974).
    pub fn renew_at_next_row_lock(&self, link: InvitationLink, expires_at: DateTime<Utc>) {
        *self.lock_renew.lock().unwrap() = Some((link, expires_at));
    }

    /// The next `lock_node_in` answers `status`, as when an archive or a delete committed between
    /// the lock-free read of the service and its lock (SMA-974).
    pub fn answer_next_node_lock(&self, status: Option<NodeStatus>) {
        *self.node_lock_answer.lock().unwrap() = Some(status);
    }

    /// The next `lock_in` or `lock_node_in` sets `clock` to `later`, as when the wait for the lock lasts past an expiry.
    pub fn advance_clock_at_lock(&self, clock: FixedClock, later: DateTime<Utc>) {
        *self.lock_clock.lock().unwrap() = Some((clock, later));
    }

    /// The `_in` methods that were called, in call order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    /// Adds `name` to [`Self::calls`]. Another fake uses it to take its place in the same order.
    pub fn record(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }
}

#[async_trait]
impl InvitationStore for InMemoryInvitations {
    async fn find(&self, id: Uuid) -> Result<Option<Invitation>, RepositoryError> {
        Ok(self.rows.lock().unwrap().iter().find(|i| i.id == id).cloned())
    }

    async fn list(&self, node: &TenancyNodeRef, now: DateTime<Utc>, limit: u64, offset: u64) -> Result<Vec<Invitation>, RepositoryError> {
        let cutoff = now - chrono::TimeDelta::days(INVITATION_RETENTION_DAYS);
        let mut rows: Vec<Invitation> = self.rows.lock().unwrap().iter().filter(|i| i.node == *node && i.expires_at >= cutoff).cloned().collect();
        rows.sort_by_key(|i| (i.created_at, i.id));
        Ok(rows
            .into_iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect())
    }

    async fn lock_node_in(&self, _tx: &dyn Transaction, node: &TenancyNodeRef) -> Result<Option<NodeStatus>, RepositoryError> {
        self.record("lock_node_in");
        if let Some((clock, later)) = self.lock_clock.lock().unwrap().take() {
            clock.set(later);
        }
        if let Some(answer) = self.node_lock_answer.lock().unwrap().take() {
            return Ok(answer);
        }
        Ok(match node {
            TenancyNodeRef::Organization(id) => InMemoryOrgs(self.store.clone()).find(id.uuid()).await?.map(|v| v.effective_status),
            TenancyNodeRef::Team(id) => InMemoryTeams(self.store.clone()).find(id.uuid()).await?.map(|v| v.effective_status),
            TenancyNodeRef::Project(id) => InMemoryProjects(self.store.clone()).find(id.uuid()).await?.map(|v| v.effective_status),
        })
    }

    async fn insert_in(&self, _tx: &dyn Transaction, invitation: &Invitation) -> Result<(), RepositoryError> {
        self.record("insert_in");
        let mut rows = self.rows.lock().unwrap();
        if rows.iter().any(|i| i.node == invitation.node && i.email.match_key() == invitation.email.match_key()) {
            return Err(RepositoryError::Conflict(ConflictKind::InvitationExists));
        }
        rows.push(invitation.clone());
        Ok(())
    }

    async fn delete_dead_in(&self, _tx: &dyn Transaction, email_key: &str, node: &TenancyNodeRef, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        self.record("delete_dead_in");
        self.rows.lock().unwrap().retain(|i| !(i.node == *node && i.email.match_key() == email_key && i.expires_at <= now));
        Ok(())
    }

    async fn purge_in(&self, _tx: &dyn Transaction, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        self.record("purge_in");
        let cutoff = now - chrono::TimeDelta::days(INVITATION_RETENTION_DAYS);
        self.rows.lock().unwrap().retain(|i| i.expires_at >= cutoff);
        Ok(())
    }

    async fn delete_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        self.record("delete_in");
        if self.lose_next_delete.swap(false, Ordering::SeqCst) {
            self.rows.lock().unwrap().retain(|i| i.id != id);
            return Ok(false);
        }
        let mut rows = self.rows.lock().unwrap();
        let before = rows.len();
        rows.retain(|i| i.id != id);
        Ok(rows.len() < before)
    }

    async fn find_by_link_hash(&self, hash: &LinkHash) -> Result<Option<Invitation>, RepositoryError> {
        Ok(self.rows.lock().unwrap().iter().find(|i| i.link.as_ref().is_some_and(|l| l.hash == *hash)).cloned())
    }

    async fn lock_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Option<Invitation>, RepositoryError> {
        self.record("lock_in");
        if self.forget_members.swap(false, Ordering::SeqCst) {
            self.member_seeds.lock().unwrap().clear();
        }
        if let Some((clock, later)) = self.lock_clock.lock().unwrap().take() {
            clock.set(later);
        }
        if let Some((link, expires_at)) = self.lock_renew.lock().unwrap().take()
            && let Some(row) = self.rows.lock().unwrap().iter_mut().find(|i| i.id == id)
        {
            row.link = Some(link);
            row.expires_at = expires_at;
        }
        Ok(self.rows.lock().unwrap().iter().find(|i| i.id == id).cloned())
    }

    async fn set_link_in(&self, _tx: &dyn Transaction, id: Uuid, link: &InvitationLink, expires_at: DateTime<Utc>, invited_by: &PrincipalId) -> Result<bool, RepositoryError> {
        self.record("set_link_in");
        let mut rows = self.rows.lock().unwrap();
        if self.lose_next_set_link.swap(false, Ordering::SeqCst) {
            rows.retain(|i| i.id != id);
            return Ok(false);
        }
        let Some(row) = rows.iter_mut().find(|i| i.id == id) else { return Ok(false) };
        row.link = Some(link.clone());
        row.expires_at = expires_at;
        row.invited_by = invited_by.clone();
        Ok(true)
    }

    async fn is_member(&self, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        Ok(self.member_seeds.lock().unwrap().iter().any(|(p, n)| p == principal && n == node))
    }

    async fn is_member_in(&self, _tx: &dyn Transaction, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        self.record("is_member_in");
        self.is_member(principal, node).await
    }

    async fn has_grant_in(&self, _tx: &dyn Transaction, principal: &PrincipalId, role_key: &str, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        self.record("has_grant_in");
        Ok(self.grant_seeds.lock().unwrap().iter().any(|(p, r, n)| p == principal && r == role_key && n == node))
    }
}

/// In-memory `UserDirectory` (SMA-928). Users are seeded here. Memberships, node grants and the node tree
/// come from the shared `store`. A principal seeded as a service account never matches.
///
/// The name sort lowercases with Rust `to_lowercase`. Postgres `lower()` can differ from it outside
/// ASCII. The email sort folds only ASCII letters, as the Postgres expression does.
#[derive(Clone, Default)]
pub struct InMemoryUserDirectory {
    pub store: TenancyStore,
    users: Arc<Mutex<Vec<(User, PrincipalStatus)>>>,
    service_accounts: Arc<Mutex<HashSet<Uuid>>>,
    lookups: Arc<AtomicUsize>,
}

impl InMemoryUserDirectory {
    /// How many times `find_for_lookup` ran.
    pub fn lookup_calls(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }

    pub fn seed_user(&self, user: User, status: PrincipalStatus) {
        self.users.lock().unwrap().push((user, status));
    }

    pub fn seed_service_account(&self, id: PrincipalId) {
        self.service_accounts.lock().unwrap().insert(id.uuid());
    }

    pub fn seed_grant(&self, grant: RoleGrant) {
        self.store.role_grants.lock().unwrap().insert(grant.id, grant);
    }

    /// True when `principal` has a membership, or a `GrantScope::Node` grant in
    /// `self.store.role_grants`, on a node that `covers(scope, node)`. A Root grant never matches.
    fn in_scope(&self, scope: &TenancyNodeRef, principal: &PrincipalId) -> bool {
        let by_membership = self
            .store
            .memberships
            .lock()
            .unwrap()
            .values()
            .any(|m| m.principal_id.uuid() == principal.uuid() && self.covers(scope, &m.node));
        by_membership
            || self
                .store
                .role_grants
                .lock()
                .unwrap()
                .values()
                .any(|g| g.principal.uuid() == principal.uuid() && matches!(&g.scope, paigasus_iam_core::GrantScope::Node(node) if self.covers(scope, node)))
    }

    /// True when the node is the scope or lies below it. The node is a membership node or a grant node.
    fn covers(&self, scope: &TenancyNodeRef, node: &TenancyNodeRef) -> bool {
        match (scope, node) {
            (s, n) if s == n => true,
            (TenancyNodeRef::Organization(o), TenancyNodeRef::Team(t)) => t.org_uuid() == o.uuid(),
            (TenancyNodeRef::Organization(o), TenancyNodeRef::Project(p)) => p.org_uuid() == o.uuid(),
            (TenancyNodeRef::Team(t), TenancyNodeRef::Project(p)) => self.store.projects.lock().unwrap().get(&p.uuid()).is_some_and(|project| project.team_id.uuid() == t.uuid()),
            _ => false,
        }
    }
}

#[async_trait]
impl UserDirectory for InMemoryUserDirectory {
    async fn search(&self, query: &UserSearchQuery) -> Result<Vec<UserSearchHit>, RepositoryError> {
        let needle = query.text.to_lowercase();
        let service_accounts = self.service_accounts.lock().unwrap().clone();
        let mut hits: Vec<UserSearchHit> = self
            .users
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| !service_accounts.contains(&u.principal_id.uuid()))
            .filter(|(u, _)| u.email.as_str().to_lowercase().contains(&needle) || u.display_name.to_lowercase().contains(&needle))
            .filter(|(u, _)| match &query.scope {
                None => true,
                Some(scope) => self.in_scope(scope, &u.principal_id),
            })
            .map(|(u, status)| UserSearchHit {
                user: UserSummary {
                    principal_id: u.principal_id.clone(),
                    email: u.email.as_str().to_string(),
                    display_name: u.display_name.clone(),
                    status: *status,
                },
                key: UserSortKey {
                    value: match query.sort.field {
                        UserSortField::Name => u.display_name.to_lowercase(),
                        UserSortField::Email => u.email.as_str().to_ascii_lowercase(),
                    },
                    prn: u.principal_id.canonical(),
                },
            })
            .collect();
        let descending = query.sort.direction == SortDirection::Desc;
        hits.sort_by(|a, b| (a.key.value.as_bytes(), a.key.prn.as_bytes()).cmp(&(b.key.value.as_bytes(), b.key.prn.as_bytes())));
        if descending {
            hits.reverse();
        }
        if let Some(after) = &query.after {
            let after = (after.value.as_bytes(), after.prn.as_bytes());
            hits.retain(|h| {
                let key = (h.key.value.as_bytes(), h.key.prn.as_bytes());
                if descending { key < after } else { key > after }
            });
        }
        hits.truncate(usize::try_from(query.limit).unwrap_or(usize::MAX));
        Ok(hits)
    }

    async fn get_many(&self, query: &UserBatchQuery) -> Result<Vec<UserSummary>, RepositoryError> {
        let wanted: HashSet<String> = query.prns.iter().map(PrincipalId::canonical).collect();
        let service_accounts = self.service_accounts.lock().unwrap().clone();
        let users = self.users.lock().unwrap().clone();
        Ok(users
            .iter()
            .filter(|(u, _)| !service_accounts.contains(&u.principal_id.uuid()))
            .filter(|(u, _)| wanted.contains(&u.principal_id.canonical()))
            .filter(|(u, _)| query.scope.as_ref().is_none_or(|scope| self.in_scope(scope, &u.principal_id)))
            .map(|(u, status)| UserSummary {
                principal_id: u.principal_id.clone(),
                email: u.email.as_str().to_string(),
                display_name: u.display_name.clone(),
                status: *status,
            })
            .collect())
    }

    async fn find_for_lookup(&self, org: &OrganizationId, email: &str, email_key: &str) -> Result<Vec<UserSummary>, RepositoryError> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        let scope = TenancyNodeRef::Organization(org.clone());
        let service_accounts = self.service_accounts.lock().unwrap().clone();
        let users = self.users.lock().unwrap().clone();
        let mut found: Vec<UserSummary> = users
            .iter()
            .filter(|(u, _)| !service_accounts.contains(&u.principal_id.uuid()))
            .filter(|(u, _)| u.email.as_str() == email || u.email.match_key() == email_key)
            .filter(|(u, _)| self.in_scope(&scope, &u.principal_id))
            .map(|(u, status)| UserSummary {
                principal_id: u.principal_id.clone(),
                email: u.email.as_str().to_string(),
                display_name: u.display_name.clone(),
                status: *status,
            })
            .collect();
        found.sort_by_key(|u| (u.email != email, u.principal_id.canonical()));
        found.truncate(2);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn org(uuid: Uuid, slug: &str, stamp: &Stamp) -> Organization {
        Organization::new(OrganizationId::from_uuid(uuid), Slug::parse(slug).unwrap(), "Name", stamp).unwrap()
    }

    fn principal(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// An `org_admin` owner grant for `org`, mirroring `application::organizations::
    /// OrganizationService::create`'s own construction (SMA-444 Task 20b, spec D8).
    fn owner_grant(id: Uuid, owner: &PrincipalId, org: &OrganizationId) -> RoleGrant {
        RoleGrant {
            id,
            principal: owner.clone(),
            role_key: "org_admin".to_string(),
            scope: paigasus_iam_core::GrantScope::Node(TenancyNodeRef::Organization(org.clone())),
            linked_policy_id: format!("grant:{id}"),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        }
    }

    #[tokio::test]
    async fn create_populates_the_shared_team_map_and_records_the_owner_grant() {
        let store = TenancyStore::default();
        let repo = InMemoryOrgs(store.clone());
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let stamp = test_stamp(now, 1);
        let organization = org(Uuid::from_u128(1), "acme", &stamp);
        let team = Team::new(TeamId::from_parts(organization.id.uuid(), Uuid::from_u128(2)), Slug::parse("default").unwrap(), "Default", &stamp).unwrap();
        let owner = principal(3);
        let grant = owner_grant(Uuid::from_u128(4), &owner, &organization.id);

        repo.create(&organization, &team, &grant, &stamp).await.unwrap();

        assert!(store.teams.lock().unwrap().contains_key(&team.id.uuid()));
        assert_eq!(store.role_grants.lock().unwrap().get(&grant.id), Some(&grant));
    }

    /// `ProjectService::create` early-exits on an effectively-archived team before ever
    /// calling the repo (see `application::projects` tests), so that path never exercises
    /// `InMemoryProjects::create`'s own guard. Exercise the repo directly to prove it is a
    /// real, independent guard (D8's "in-txn, re-guards" — belt-and-braces), not dead code.
    #[tokio::test]
    async fn project_create_repo_guard_rejects_missing_or_archived_team() {
        let store = TenancyStore::default();
        let repo = InMemoryProjects(store.clone());
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let stamp = test_stamp(now, 1);

        let org_id = Uuid::from_u128(1);
        let team_id = Uuid::from_u128(2);
        let missing_project = Project::new(
            ProjectId::from_parts(org_id, Uuid::from_u128(3)),
            TeamId::from_parts(org_id, team_id),
            Slug::parse("web").unwrap(),
            "Web",
            &stamp,
        )
        .unwrap();
        assert!(matches!(repo.create(&missing_project, &stamp).await.unwrap_err(), RepositoryError::NotFound));

        let team = Team::new(TeamId::from_parts(org_id, team_id), Slug::parse("eng").unwrap(), "Eng", &stamp).unwrap();
        store.teams.lock().unwrap().insert(team_id, team);
        InMemoryTeams(store.clone()).set_status(team_id, NodeStatus::Archived, &stamp).await.unwrap();

        let project = Project::new(
            ProjectId::from_parts(org_id, Uuid::from_u128(4)),
            TeamId::from_parts(org_id, team_id),
            Slug::parse("web").unwrap(),
            "Web",
            &stamp,
        )
        .unwrap();
        assert!(matches!(
            repo.create(&project, &stamp).await.unwrap_err(),
            RepositoryError::Precondition(PreconditionKind::ParentArchived)
        ));
    }

    fn directory_user(n: u128, email: &str, name: &str) -> User {
        let now = Utc.timestamp_opt(0, 0).unwrap();
        User::new(principal(n), Email::parse(email).unwrap(), name.to_string(), None, None, now, now)
    }

    fn query(text: &str, scope: Option<TenancyNodeRef>, after: Option<UserSortKey>, limit: u64) -> UserSearchQuery {
        UserSearchQuery {
            text: text.to_string(),
            scope,
            after,
            limit,
            sort: Sort::default(),
        }
    }

    #[tokio::test]
    async fn the_fake_orders_by_name_key_then_prn_in_byte_order() {
        let dir = InMemoryUserDirectory::default();
        dir.seed_user(directory_user(3, "c@x.io", "Zed"), PrincipalStatus::Active);
        dir.seed_user(directory_user(2, "b@x.io", "amy"), PrincipalStatus::Active);
        dir.seed_user(directory_user(1, "a@x.io", "Amy"), PrincipalStatus::Active);
        let all = dir.search(&query("", None, None, 10)).await.unwrap();
        let order: Vec<(String, String)> = all.iter().map(|h| (h.key.value.clone(), h.key.prn.clone())).collect();
        let mut expected = order.clone();
        expected.sort();
        assert_eq!(order, expected);
        assert_eq!(all[0].key.value, "amy");
        assert_eq!(all[0].user.principal_id, principal(1), "equal name keys fall back to the smaller prn");
        assert_eq!(all[2].user.principal_id, principal(3));

        let page = dir.search(&query("", None, Some(all[0].key.clone()), 1)).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].user.principal_id, principal(2), "the cursor skips up to and including `after`");
    }

    #[tokio::test]
    async fn the_fake_scope_covers_child_nodes() {
        // The same tree as `tests/user_directory_pg.rs`: O1 has T1 (P1) and T1b (P1b). O2 has T2 (P2).
        let dir = InMemoryUserDirectory::default();
        let store = &dir.store;
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let stamp = test_stamp(now, 1);
        let org = |n: u128, slug: &str| {
            let id = OrganizationId::from_uuid(Uuid::from_u128(n));
            store
                .orgs
                .lock()
                .unwrap()
                .insert(id.uuid(), Organization::new(id.clone(), Slug::parse(slug).unwrap(), "O", &stamp).unwrap());
            id
        };
        let team = |org: &OrganizationId, n: u128, slug: &str| {
            let id = TeamId::from_parts(org.uuid(), Uuid::from_u128(n));
            store.teams.lock().unwrap().insert(id.uuid(), Team::new(id.clone(), Slug::parse(slug).unwrap(), "T", &stamp).unwrap());
            id
        };
        let project = |team: &TeamId, n: u128, slug: &str| {
            let id = ProjectId::from_parts(team.org_uuid(), Uuid::from_u128(n));
            store
                .projects
                .lock()
                .unwrap()
                .insert(id.uuid(), Project::new(id.clone(), team.clone(), Slug::parse(slug).unwrap(), "P", &stamp).unwrap());
            id
        };
        let (o1, o2) = (org(100, "o1"), org(200, "o2"));
        let t1 = team(&o1, 101, "t1");
        let p1 = project(&t1, 102, "p1");
        let t1b = team(&o1, 103, "t1b");
        let p1b = project(&t1b, 104, "p1b");
        let t2 = team(&o2, 201, "t1");
        let p2 = project(&t2, 202, "p1");
        // One member per node, in the order O1, T1, P1, O2, T1b, P1b, T2, P2.
        let nodes = [
            TenancyNodeRef::Organization(o1),
            TenancyNodeRef::Team(t1),
            TenancyNodeRef::Project(p1),
            TenancyNodeRef::Organization(o2),
            TenancyNodeRef::Team(t1b),
            TenancyNodeRef::Project(p1b),
            TenancyNodeRef::Team(t2),
            TenancyNodeRef::Project(p2),
        ];
        for (i, node) in nodes.iter().enumerate() {
            let n = 10 + i as u128;
            dir.seed_user(directory_user(n, &format!("u{n}@x.io"), &format!("User {n}")), PrincipalStatus::Active);
            let membership = Membership::new(Uuid::from_u128(500 + n), principal(n), node.clone(), &stamp);
            store.memberships.lock().unwrap().insert(membership.id, membership);
        }
        let members = |hits: Vec<UserSearchHit>| hits.into_iter().map(|h| h.user.principal_id).collect::<Vec<_>>();
        let of = |idx: &[u128]| idx.iter().map(|i| principal(10 + i)).collect::<Vec<_>>();
        let scoped = |i: usize| query("", Some(nodes[i].clone()), None, 10);
        assert_eq!(members(dir.search(&scoped(0)).await.unwrap()), of(&[0, 1, 2, 4, 5]), "O1 excludes the O2, T2 and P2 members");
        assert_eq!(members(dir.search(&scoped(3)).await.unwrap()), of(&[3, 6, 7]));
        assert_eq!(members(dir.search(&scoped(1)).await.unwrap()), of(&[1, 2]), "T1 excludes the other O1 team's project member");
        assert_eq!(members(dir.search(&scoped(4)).await.unwrap()), of(&[4, 5]));
        assert_eq!(members(dir.search(&scoped(6)).await.unwrap()), of(&[6, 7]));
        assert_eq!(members(dir.search(&scoped(2)).await.unwrap()), of(&[2]));
        assert_eq!(members(dir.search(&scoped(5)).await.unwrap()), of(&[5]));
        assert_eq!(members(dir.search(&scoped(7)).await.unwrap()), of(&[7]));
    }

    /// O1 contains T1 (with P1) and T1b, and O2 contains T2. Returns (o1, t1, p1, o2, t2, t1b) as scope nodes.
    fn grant_tree(dir: &InMemoryUserDirectory) -> [TenancyNodeRef; 6] {
        let stamp = test_stamp(Utc.timestamp_opt(0, 0).unwrap(), 1);
        let store = &dir.store;
        let seed_org = |n: u128, slug: &str| {
            let id = OrganizationId::from_uuid(Uuid::from_u128(n));
            store
                .orgs
                .lock()
                .unwrap()
                .insert(id.uuid(), Organization::new(id.clone(), Slug::parse(slug).unwrap(), "O", &stamp).unwrap());
            id
        };
        let seed_team = |org: &OrganizationId, n: u128, slug: &str| {
            let id = TeamId::from_parts(org.uuid(), Uuid::from_u128(n));
            store.teams.lock().unwrap().insert(id.uuid(), Team::new(id.clone(), Slug::parse(slug).unwrap(), "T", &stamp).unwrap());
            id
        };
        let o1 = seed_org(100, "o1");
        let t1 = seed_team(&o1, 101, "t1");
        let p1 = ProjectId::from_parts(o1.uuid(), Uuid::from_u128(102));
        store
            .projects
            .lock()
            .unwrap()
            .insert(p1.uuid(), Project::new(p1.clone(), t1.clone(), Slug::parse("p1").unwrap(), "P", &stamp).unwrap());
        let t1b = seed_team(&o1, 103, "t1b");
        let o2 = seed_org(200, "o2");
        let t2 = seed_team(&o2, 201, "t2");
        [
            TenancyNodeRef::Organization(o1),
            TenancyNodeRef::Team(t1),
            TenancyNodeRef::Project(p1),
            TenancyNodeRef::Organization(o2),
            TenancyNodeRef::Team(t2),
            TenancyNodeRef::Team(t1b),
        ]
    }

    fn node_grant(id: u128, who: u128, role: &str, scope: paigasus_iam_core::GrantScope) -> RoleGrant {
        RoleGrant {
            id: Uuid::from_u128(id),
            principal: principal(who),
            role_key: role.to_string(),
            scope,
            linked_policy_id: format!("grant:{id}"),
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
        }
    }

    fn at(node: &TenancyNodeRef) -> paigasus_iam_core::GrantScope {
        paigasus_iam_core::GrantScope::Node(node.clone())
    }

    fn member_of(dir: &InMemoryUserDirectory, who: u128, node: &TenancyNodeRef) {
        let stamp = test_stamp(Utc.timestamp_opt(0, 0).unwrap(), 1);
        let m = Membership::new(Uuid::from_u128(900 + who), principal(who), node.clone(), &stamp);
        dir.store.memberships.lock().unwrap().insert(m.id, m);
    }

    async fn search_ids(dir: &InMemoryUserDirectory, scope: Option<&TenancyNodeRef>) -> Vec<PrincipalId> {
        dir.search(&query("", scope.cloned(), None, 50)).await.unwrap().into_iter().map(|h| h.user.principal_id).collect()
    }

    async fn many(dir: &InMemoryUserDirectory, who: &[PrincipalId], scope: Option<&TenancyNodeRef>) -> Vec<PrincipalId> {
        let mut ids: Vec<PrincipalId> = dir
            .get_many(&UserBatchQuery {
                prns: who.to_vec(),
                scope: scope.cloned(),
            })
            .await
            .unwrap()
            .into_iter()
            .map(|u| u.principal_id)
            .collect();
        ids.sort_by_key(PrincipalId::canonical);
        ids
    }

    #[tokio::test]
    async fn a_team_grant_puts_a_user_in_the_org_scope() {
        let dir = InMemoryUserDirectory::default();
        let [o1, t1, _p1, o2, ..] = grant_tree(&dir);
        dir.seed_user(directory_user(10, "u10@x.io", "User 10"), PrincipalStatus::Active);
        dir.seed_grant(node_grant(1, 10, "team_admin", at(&t1)));
        assert_eq!(search_ids(&dir, Some(&o1)).await, vec![principal(10)]);
        assert_eq!(search_ids(&dir, Some(&t1)).await, vec![principal(10)]);
        assert!(search_ids(&dir, Some(&o2)).await.is_empty());
        let got = dir
            .get_many(&UserBatchQuery {
                prns: vec![principal(10)],
                scope: Some(o1),
            })
            .await
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].principal_id, principal(10));
        assert_eq!(got[0].email, "u10@x.io");
        assert!(many(&dir, &[principal(10)], Some(&o2)).await.is_empty());
    }

    #[tokio::test]
    async fn a_project_grant_puts_a_user_in_the_team_and_org_scope_only_above_it() {
        let dir = InMemoryUserDirectory::default();
        let [o1, t1, p1, o2, t2, t1b] = grant_tree(&dir);
        dir.seed_user(directory_user(11, "u11@x.io", "User 11"), PrincipalStatus::Active);
        dir.seed_grant(node_grant(2, 11, "project_member", at(&p1)));
        for scope in [&o1, &t1, &p1] {
            assert_eq!(search_ids(&dir, Some(scope)).await, vec![principal(11)]);
            assert_eq!(many(&dir, &[principal(11)], Some(scope)).await, vec![principal(11)]);
        }
        for scope in [&t1b, &t2, &o2] {
            assert!(search_ids(&dir, Some(scope)).await.is_empty());
            assert!(many(&dir, &[principal(11)], Some(scope)).await.is_empty());
        }
    }

    #[tokio::test]
    async fn a_root_grant_puts_no_user_in_a_node_scope() {
        let dir = InMemoryUserDirectory::default();
        let [o1, ..] = grant_tree(&dir);
        dir.seed_user(directory_user(12, "u12@x.io", "User 12"), PrincipalStatus::Active);
        dir.seed_grant(node_grant(3, 12, "platform_admin", paigasus_iam_core::GrantScope::Root));
        assert!(search_ids(&dir, Some(&o1)).await.is_empty());
        assert!(many(&dir, &[principal(12)], Some(&o1)).await.is_empty());
        assert_eq!(search_ids(&dir, None).await, vec![principal(12)]);
    }

    #[tokio::test]
    async fn a_user_with_a_membership_and_a_grant_appears_once() {
        let dir = InMemoryUserDirectory::default();
        let [o1, t1, ..] = grant_tree(&dir);
        dir.seed_user(directory_user(13, "u13@x.io", "User 13"), PrincipalStatus::Active);
        member_of(&dir, 13, &o1);
        dir.seed_grant(node_grant(4, 13, "org_admin", at(&o1)));
        dir.seed_grant(node_grant(5, 13, "team_admin", at(&t1)));
        assert_eq!(search_ids(&dir, Some(&o1)).await, vec![principal(13)]);
    }

    #[tokio::test]
    async fn get_many_never_returns_a_service_account() {
        let dir = InMemoryUserDirectory::default();
        let [o1, ..] = grant_tree(&dir);
        dir.seed_user(directory_user(10, "u10@x.io", "User 10"), PrincipalStatus::Active);
        dir.seed_user(directory_user(20, "u20@x.io", "User 20"), PrincipalStatus::Active);
        dir.seed_service_account(principal(20));
        member_of(&dir, 10, &o1);
        member_of(&dir, 20, &o1);
        assert_eq!(many(&dir, &[principal(20), principal(10)], Some(&o1)).await, vec![principal(10)]);
    }

    #[tokio::test]
    async fn get_many_leaves_out_unknown_and_out_of_scope_prns() {
        let dir = InMemoryUserDirectory::default();
        let [o1, _t1, _p1, o2, ..] = grant_tree(&dir);
        dir.seed_user(directory_user(30, "u30@x.io", "User 30"), PrincipalStatus::Active);
        dir.seed_user(directory_user(31, "u31@x.io", "User 31"), PrincipalStatus::Active);
        member_of(&dir, 30, &o1);
        member_of(&dir, 31, &o2);
        let ask = [principal(30), principal(31), principal(999)];
        assert_eq!(many(&dir, &ask, Some(&o1)).await, vec![principal(30)]);
        assert_eq!(many(&dir, &ask, None).await, vec![principal(30), principal(31)]);
    }

    #[tokio::test]
    async fn get_many_leaves_out_a_prn_with_a_region_slot() {
        let dir = InMemoryUserDirectory::default();
        dir.seed_user(directory_user(10, "u10@x.io", "User 10"), PrincipalStatus::Active);
        let regional = PrincipalId::from_prn(Prn::build("iam", "eu", None, "principal", Uuid::from_u128(10)).unwrap());
        assert_ne!(regional.canonical(), principal(10).canonical());
        assert!(many(&dir, &[regional], None).await.is_empty());
    }
}

#[cfg(test)]
mod role_grant_query_fake_tests {
    use super::*;
    // `fakes.rs` does not import `GrantScope` at the top.
    use paigasus_iam_core::GrantScope;

    fn pid(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    fn grant(id: u128, principal: u128, role: &str, scope: GrantScope) -> RoleGrant {
        RoleGrant {
            id: Uuid::from_u128(id),
            principal: pid(principal),
            role_key: role.to_string(),
            scope,
            linked_policy_id: format!("grant:{id}"),
            created_at: DateTime::<Utc>::from_timestamp(0, 0).unwrap(),
        }
    }

    /// The fake agrees with `PgRoleGrantStore::find`: the same filter semantics, the same
    /// `principal_id, id` order, and a grantee with no known kind drops out of a kind filter.
    /// The `TenancyStore` passed to `over` is the SAME store `set_kind` writes through (SMA-676
    /// R3): `principal_kinds` lives there, not on the query fake itself.
    #[tokio::test]
    async fn the_in_memory_query_filters_orders_and_pages_like_postgres() {
        let store = InMemoryRoleGrants::default();
        let tenancy = TenancyStore::default();
        let query = InMemoryRoleGrantQuery::over(&store, &tenancy);
        let org = GrantScope::Node(TenancyNodeRef::Organization(OrganizationId::from_uuid(Uuid::from_u128(100))));
        for g in [
            grant(12, 2, "gateway_user", org.clone()),
            grant(11, 1, "gateway_user", org.clone()),
            grant(13, 3, "gateway_user", org.clone()),
            grant(14, 1, "org_admin", org.clone()),
        ] {
            store.0.lock().unwrap().insert(g.id, g);
        }
        query.set_kind(&pid(1), PrincipalKind::User);
        query.set_kind(&pid(2), PrincipalKind::User);
        // Principal 3 has no kind entry: no principal row.

        let users = RoleGrantFilter::new(None, Some(org.clone()), Some("gateway_user".to_string()), Some(PrincipalKind::User)).unwrap();
        let found: Vec<u128> = query.find(&users, 200, 0).await.unwrap().iter().map(|g| g.id.as_u128()).collect();
        assert_eq!(found, vec![11, 12]);

        let all = RoleGrantFilter::new(None, Some(org), None, None).unwrap();
        let page: Vec<u128> = query.find(&all, 2, 1).await.unwrap().iter().map(|g| g.id.as_u128()).collect();
        assert_eq!(page, vec![14, 12], "order (1,11) (1,14) (2,12) (3,13); offset 1, limit 2");

        // Minor 3: the full, unpaged order — including grant 13, principal 3's, who has no
        // kind entry at all. No kind filter applies here, so the missing principal row must
        // not drop it (unlike the `users` kind-filtered query above).
        let full: Vec<u128> = query.find(&all, 200, 0).await.unwrap().iter().map(|g| g.id.as_u128()).collect();
        assert_eq!(full, vec![11, 14, 12, 13], "principal_id, id order over every grant, kind-known or not");

        // Minor 3: a Root-scoped grant must show up only under a Root filter, never under the
        // org filter above (D5's exact-scope match).
        let root_grant = grant(15, 1, "platform_admin", GrantScope::Root);
        store.0.lock().unwrap().insert(root_grant.id, root_grant);
        let at_root = RoleGrantFilter::new(None, Some(GrantScope::Root), None, None).unwrap();
        let root_ids: Vec<u128> = query.find(&at_root, 200, 0).await.unwrap().iter().map(|g| g.id.as_u128()).collect();
        assert_eq!(root_ids, vec![15]);
    }
}

// ---- SMA-774: the tool policy fakes ----------------------------------------------------------

/// A concurrent change that [`InMemoryToolPolicies`] makes inside the next `lock_state_in`, after
/// the service read the state and compiled, and before the service rechecks it (spec section 4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConcurrentChange {
    /// Another save stored a version: `live_version` goes up by 1.
    LiveVersion,
    /// Another catalog write committed: `catalog_revision` goes up by 1.
    CatalogRevision,
    /// The re-compile job stored a held row: it takes the next number, and `last_version`
    /// goes up. `live_version` does not change.
    HeldRow,
    /// An admin discarded the held row of the set: its status becomes discarded. No counter
    /// changes.
    HeldDiscarded,
}

#[derive(Default)]
struct ToolPolicyData {
    states: HashMap<ToolPolicySetKey, ToolPolicyState>,
    catalogs: HashMap<Uuid, std::collections::BTreeMap<String, StoredTool>>,
    versions: HashMap<ToolPolicySetKey, Vec<ToolPolicyVersion>>,
    held: HashMap<ToolPolicySetKey, Vec<HeldVersion>>,
    settings: HashMap<Uuid, ToolPolicySettings>,
}

/// In-memory `ToolPolicyRepository`, faithful to the port: `insert_live_version_in` is a
/// compare-and-set on `live_version` and refuses a status other than `Live`; `apply_catalog_in`
/// bumps the catalog revision. Like the other fakes here it ignores the transaction and writes
/// at once, so `writes()` counts the calls that changed something.
#[derive(Clone, Default)]
pub struct InMemoryToolPolicies {
    data: Arc<Mutex<ToolPolicyData>>,
    concurrent: Arc<Mutex<Option<ConcurrentChange>>>,
    live_before_next_live: Arc<Mutex<Option<ToolPolicyVersion>>>,
    live_before_next_stale_list: Arc<Mutex<Option<ToolPolicyVersion>>>,
    write_before_next_catalog_read: Arc<Mutex<Option<(Uuid, StoredTool)>>>,
    webhooks_after_next_settings_read: Arc<Mutex<PendingWebhooks>>,
    writes: Arc<AtomicUsize>,
    insert_attempts: Arc<AtomicUsize>,
    read_log: Arc<Mutex<Vec<&'static str>>>,
}

/// A webhook list to store for an organization at a set point of a test.
type PendingWebhooks = Option<(Uuid, Vec<String>)>;

const NO_STATE: ToolPolicyState = ToolPolicyState {
    catalog_revision: 0,
    live_version: 0,
    last_version: 0,
};

impl InMemoryToolPolicies {
    /// Make `change` inside the next `lock_state_in`.
    pub fn change_before_next_lock(&self, change: ConcurrentChange) {
        *self.concurrent.lock().unwrap() = Some(change);
    }

    /// Store `v` as the new live version inside the next `live` call, after the caller read
    /// `state`: a save that another writer committed between the two reads.
    pub fn store_live_before_next_live(&self, v: ToolPolicyVersion) {
        *self.live_before_next_live.lock().unwrap() = Some(v);
    }

    /// Store `v` as the new live version at the start of the next `stale_live_versions` call,
    /// after the caller read `max_stored_revisions`: a save that a newer replica committed
    /// between the two reads of the re-compile job. An older live row of the set is superseded.
    pub fn store_live_before_next_stale_list(&self, v: ToolPolicyVersion) {
        *self.live_before_next_stale_list.lock().unwrap() = Some(v);
    }

    /// Commit a catalog write (`tool` upserted into `org`, the catalog revision up by 1) at the
    /// start of the next `catalog` or `catalog_snapshot` call: a write that another writer
    /// committed after the caller read `state`. `catalog_snapshot` reads after the write, in one
    /// observation, like the REPEATABLE READ transaction of the Postgres adapter.
    pub fn write_before_next_catalog_read(&self, org: Uuid, tool: StoredTool) {
        *self.write_before_next_catalog_read.lock().unwrap() = Some((org, tool));
    }

    /// Store `list` as the webhook opt-in list of `org` right after the next `settings` call
    /// returns: a settings write that another writer committed after the caller read the row.
    pub fn store_webhooks_after_next_settings_read(&self, org: Uuid, list: Vec<String>) {
        *self.webhooks_after_next_settings_read.lock().unwrap() = Some((org, list));
    }

    fn apply_pending_catalog_write(&self, data: &mut ToolPolicyData) {
        if let Some((org, tool)) = self.write_before_next_catalog_read.lock().unwrap().take() {
            let key = ToolPolicySetKey::Tenant(org);
            let mut state = Self::state_of(data, &key);
            state.catalog_revision += 1;
            data.states.insert(key, state);
            data.catalogs.entry(org).or_default().insert(tool.entry.name.name_key.clone(), tool);
        }
    }

    /// The calls of `apply_catalog_in`, `insert_live_version_in` and `upsert_settings_in` that
    /// changed the store.
    pub fn writes(&self) -> usize {
        self.writes.load(Ordering::SeqCst)
    }

    /// The calls of `insert_live_version_in`, also the calls that the compare-and-set refused.
    /// A test that expects the step-3 recheck to stop a write asserts 0: the compare-and-set
    /// gives the same conflict, so `writes()` alone cannot see a missing recheck.
    pub fn insert_attempts(&self) -> usize {
        self.insert_attempts.load(Ordering::SeqCst)
    }

    /// The names of the `settings`, `live` and `state` calls, in call order.
    pub fn read_log(&self) -> Vec<&'static str> {
        self.read_log.lock().unwrap().clone()
    }

    /// Every stored version of a set, oldest first.
    pub fn versions(&self, key: &ToolPolicySetKey) -> Vec<ToolPolicyVersion> {
        self.data.lock().unwrap().versions.get(key).cloned().unwrap_or_default()
    }

    /// Store `v` as the live version with no checks, and set `live_version` to its number. For a
    /// test that needs a live set from another compiler generation or schema revision.
    pub fn seed_live(&self, v: ToolPolicyVersion) {
        let mut data = self.data.lock().unwrap();
        let state = data.states.entry(v.key).or_insert(NO_STATE);
        state.live_version = v.version;
        if let Some(rev) = v.catalog_revision {
            state.catalog_revision = rev;
        }
        data.versions.entry(v.key).or_default().push(v);
    }

    /// Store `h` as a held row with no checks. Another held row of the set becomes discarded,
    /// and `last_version` is at least the number of `h`.
    pub fn seed_held(&self, h: HeldVersion) {
        let mut data = self.data.lock().unwrap();
        Self::push_held(&mut data, h);
    }

    /// Every held or discarded row of a set, oldest first.
    pub fn held_rows(&self, key: &ToolPolicySetKey) -> Vec<HeldVersion> {
        self.data.lock().unwrap().held.get(key).cloned().unwrap_or_default()
    }

    fn push_held(data: &mut ToolPolicyData, h: HeldVersion) {
        let rows = data.held.entry(h.key).or_default();
        for old in rows.iter_mut() {
            if old.status == HeldStatus::Held {
                old.status = HeldStatus::Discarded;
            }
        }
        let state = data.states.entry(h.key).or_insert(NO_STATE);
        state.last_version = state.last_version.max(h.version);
        rows.push(h);
    }

    fn discard_held_of(data: &mut ToolPolicyData, key: &ToolPolicySetKey, only: Option<u64>) -> bool {
        let mut any = false;
        for row in data.held.entry(*key).or_default().iter_mut() {
            if row.status == HeldStatus::Held && only.is_none_or(|v| v == row.version) {
                row.status = HeldStatus::Discarded;
                any = true;
            }
        }
        any
    }

    /// The state of a set. `last_version` is the largest number that any stored row holds, so
    /// it stays right for every write path of this fake.
    fn state_of(data: &ToolPolicyData, key: &ToolPolicySetKey) -> ToolPolicyState {
        let mut state = data.states.get(key).copied().unwrap_or(NO_STATE);
        let live_max = data.versions.get(key).into_iter().flatten().map(|v| v.version).max().unwrap_or(0);
        let held_max = data.held.get(key).into_iter().flatten().map(|v| v.version).max().unwrap_or(0);
        state.last_version = state.last_version.max(live_max).max(held_max);
        state
    }
}

#[async_trait]
impl ToolPolicyRepository for InMemoryToolPolicies {
    async fn state(&self, key: &ToolPolicySetKey) -> Result<ToolPolicyState, RepositoryError> {
        self.read_log.lock().unwrap().push("state");
        Ok(Self::state_of(&self.data.lock().unwrap(), key))
    }

    async fn catalog(&self, org: Uuid) -> Result<Vec<StoredTool>, RepositoryError> {
        let mut data = self.data.lock().unwrap();
        self.apply_pending_catalog_write(&mut data);
        Ok(data.catalogs.get(&org).map(|c| c.values().cloned().collect()).unwrap_or_default())
    }

    async fn catalog_snapshot(&self, org: Uuid) -> Result<(Vec<StoredTool>, u64), RepositoryError> {
        // One lock for both values: one observation.
        let mut data = self.data.lock().unwrap();
        self.apply_pending_catalog_write(&mut data);
        let tools = data.catalogs.get(&org).map(|c| c.values().cloned().collect()).unwrap_or_default();
        Ok((tools, Self::state_of(&data, &ToolPolicySetKey::Tenant(org)).catalog_revision))
    }

    async fn live(&self, key: &ToolPolicySetKey) -> Result<Option<ToolPolicyVersion>, RepositoryError> {
        self.read_log.lock().unwrap().push("live");
        let mut data = self.data.lock().unwrap();
        if let Some(v) = self.live_before_next_live.lock().unwrap().take() {
            let mut state = Self::state_of(&data, &v.key);
            state.live_version = v.version;
            data.states.insert(v.key, state);
            let versions = data.versions.entry(v.key).or_default();
            for old in versions.iter_mut() {
                if old.status == VersionStatus::Live {
                    old.status = VersionStatus::Superseded;
                }
            }
            versions.push(v);
        }
        Ok(data.versions.get(key).and_then(|vs| vs.iter().find(|v| v.status == VersionStatus::Live).cloned()))
    }

    async fn version(&self, key: &ToolPolicySetKey, version: u64) -> Result<Option<ToolPolicyVersion>, RepositoryError> {
        Ok(self.data.lock().unwrap().versions.get(key).and_then(|vs| vs.iter().find(|v| v.version == version).cloned()))
    }

    async fn lock_state_in(&self, _tx: &dyn Transaction, key: &ToolPolicySetKey) -> Result<ToolPolicyState, RepositoryError> {
        let mut data = self.data.lock().unwrap();
        let mut state = Self::state_of(&data, key);
        match self.concurrent.lock().unwrap().take() {
            Some(ConcurrentChange::LiveVersion) => state.live_version += 1,
            Some(ConcurrentChange::CatalogRevision) => state.catalog_revision += 1,
            Some(ConcurrentChange::HeldRow) => {
                let held = HeldVersion {
                    key: *key,
                    version: state.next_version(),
                    base_version: state.live_version,
                    source: String::new(),
                    compiled: None,
                    compiler_generation: 0,
                    schema_revision: 0,
                    catalog_revision: None,
                    status: HeldStatus::Held,
                    report: failed_report(Vec::new()),
                    created_by: "job".to_owned(),
                    created_at: DateTime::<Utc>::UNIX_EPOCH,
                };
                state.last_version = held.version;
                Self::push_held(&mut data, held);
            }
            Some(ConcurrentChange::HeldDiscarded) => {
                Self::discard_held_of(&mut data, key, None);
            }
            None => {}
        }
        data.states.insert(*key, state);
        Ok(state)
    }

    async fn apply_catalog_in(&self, _tx: &dyn Transaction, org: Uuid, upserts: &[ToolEntry], deletes: &[String], now: DateTime<Utc>) -> Result<u64, RepositoryError> {
        let mut data = self.data.lock().unwrap();
        let key = ToolPolicySetKey::Tenant(org);
        let mut state = Self::state_of(&data, &key);
        state.catalog_revision += 1;
        data.states.insert(key, state);
        let catalog = data.catalogs.entry(org).or_default();
        for name_key in deletes {
            catalog.remove(name_key);
        }
        for entry in upserts {
            let created_at = catalog.get(&entry.name.name_key).map_or(now, |s| s.created_at);
            catalog.insert(
                entry.name.name_key.clone(),
                StoredTool {
                    entry: entry.clone(),
                    created_at,
                    updated_at: now,
                },
            );
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(state.catalog_revision)
    }

    async fn insert_live_version_in(&self, _tx: &dyn Transaction, v: &ToolPolicyVersion) -> Result<(), RepositoryError> {
        self.insert_attempts.fetch_add(1, Ordering::SeqCst);
        if v.status != VersionStatus::Live {
            return Err(RepositoryError::Backend("insert_live_version_in needs a live version".into()));
        }
        let mut data = self.data.lock().unwrap();
        let mut state = Self::state_of(&data, &v.key);
        if v.version != state.next_version() {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        state.live_version = v.version;
        state.last_version = v.version;
        data.states.insert(v.key, state);
        Self::discard_held_of(&mut data, &v.key, None);
        let versions = data.versions.entry(v.key).or_default();
        for old in versions.iter_mut() {
            if old.status == VersionStatus::Live {
                old.status = VersionStatus::Superseded;
            }
        }
        versions.push(v.clone());
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stale_live_versions(&self, compiler_generation: u32, schema_revision: u32) -> Result<Vec<ToolPolicyVersion>, RepositoryError> {
        let mut data = self.data.lock().unwrap();
        if let Some(v) = self.live_before_next_stale_list.lock().unwrap().take() {
            for old in data.versions.entry(v.key).or_default().iter_mut() {
                if old.status == VersionStatus::Live {
                    old.status = VersionStatus::Superseded;
                }
            }
            data.states.entry(v.key).or_insert(NO_STATE).live_version = v.version;
            data.versions.entry(v.key).or_default().push(v);
        }
        let mut stale: Vec<ToolPolicyVersion> = data
            .versions
            .values()
            .flatten()
            .filter(|v| v.status == VersionStatus::Live && (v.compiler_generation != compiler_generation || v.schema_revision != schema_revision))
            .cloned()
            .collect();
        stale.sort_by_key(|v| match v.key {
            ToolPolicySetKey::Floor => (0, Uuid::nil()),
            ToolPolicySetKey::Tenant(org) => (1, org),
        });
        Ok(stale)
    }

    async fn max_stored_revisions(&self) -> Result<(u32, u32), RepositoryError> {
        let data = self.data.lock().unwrap();
        let live = data.versions.values().flatten().map(|v| (v.compiler_generation, v.schema_revision));
        let held = data.held.values().flatten().map(|h| (h.compiler_generation, h.schema_revision));
        Ok(live.chain(held).fold((0, 0), |(g, s), (vg, vs)| (g.max(vg), s.max(vs))))
    }

    async fn held(&self, key: &ToolPolicySetKey) -> Result<Option<HeldVersion>, RepositoryError> {
        Ok(self.data.lock().unwrap().held.get(key).and_then(|rows| rows.iter().find(|h| h.status == HeldStatus::Held).cloned()))
    }

    async fn list_held(&self, org: Option<Uuid>, limit: u64, offset: u64) -> Result<Vec<HeldVersion>, RepositoryError> {
        let data = self.data.lock().unwrap();
        let mut rows: Vec<HeldVersion> = data
            .held
            .values()
            .flatten()
            .filter(|h| h.status == HeldStatus::Held)
            .filter(|h| org.is_none_or(|o| h.key == ToolPolicySetKey::Tenant(o)))
            .cloned()
            .collect();
        rows.sort_by_key(|h| match h.key {
            ToolPolicySetKey::Floor => (0, Uuid::nil()),
            ToolPolicySetKey::Tenant(org) => (1, org),
        });
        let offset = usize::try_from(offset).unwrap_or(usize::MAX);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        Ok(rows.into_iter().skip(offset).take(limit).collect())
    }

    async fn proposal_exists(&self, key: &ToolPolicySetKey, base_version: u64, compiler_generation: u32, schema_revision: u32) -> Result<bool, RepositoryError> {
        Ok(self.data.lock().unwrap().held.get(key).is_some_and(|rows| {
            rows.iter()
                .any(|h| h.base_version == base_version && h.compiler_generation == compiler_generation && h.schema_revision == schema_revision)
        }))
    }

    async fn insert_held_in(&self, _tx: &dyn Transaction, h: &HeldVersion) -> Result<(), RepositoryError> {
        if h.status != HeldStatus::Held {
            return Err(RepositoryError::Backend("insert_held_in needs a held version".into()));
        }
        let mut data = self.data.lock().unwrap();
        if h.version != Self::state_of(&data, &h.key).next_version() {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        Self::push_held(&mut data, h.clone());
        drop(data);
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn discard_held_in(&self, _tx: &dyn Transaction, key: &ToolPolicySetKey, version: u64) -> Result<bool, RepositoryError> {
        let mut data = self.data.lock().unwrap();
        let changed = Self::discard_held_of(&mut data, key, Some(version));
        drop(data);
        if changed {
            self.writes.fetch_add(1, Ordering::SeqCst);
        }
        Ok(changed)
    }

    async fn settings(&self, org: Uuid) -> Result<Option<ToolPolicySettings>, RepositoryError> {
        self.read_log.lock().unwrap().push("settings");
        let mut data = self.data.lock().unwrap();
        let read = data.settings.get(&org).cloned();
        if let Some((target, list)) = self.webhooks_after_next_settings_read.lock().unwrap().take() {
            data.settings.entry(target).or_insert_with(ToolPolicySettings::default_for_absent_row).webhooks = list;
        }
        Ok(read)
    }

    async fn opt_in_for_update_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<StoredOptIn, RepositoryError> {
        Ok(self
            .data
            .lock()
            .unwrap()
            .settings
            .get(&org)
            .map(|s| StoredOptIn {
                webhooks: s.webhooks.clone(),
                judge: s.judge,
            })
            .unwrap_or_default())
    }

    async fn upsert_settings_in(&self, _tx: &dyn Transaction, org: Uuid, s: &ToolPolicySettings, webhooks: Option<Vec<String>>, judge: Option<bool>) -> Result<StoredOptIn, RepositoryError> {
        if s.updated_at.is_none() || s.updated_by.is_none() {
            return Err(RepositoryError::Backend("upsert_settings_in needs updated_at and updated_by".into()));
        }
        let mut data = self.data.lock().unwrap();
        // `first_enabled_at` is written once, as in the Pg adapter.
        let kept = data.settings.get(&org).and_then(|old| old.first_enabled_at);
        let mut row = s.clone();
        row.first_enabled_at = kept.or(s.first_enabled_at);
        // `s.webhooks` is ignored: an absent list keeps the stored one, as in the Pg adapter.
        row.webhooks = webhooks.unwrap_or_else(|| data.settings.get(&org).map(|old| old.webhooks.clone()).unwrap_or_default());
        row.judge = judge.unwrap_or_else(|| data.settings.get(&org).map(|old| old.judge).unwrap_or(false));
        let stored = StoredOptIn {
            webhooks: row.webhooks.clone(),
            judge: row.judge,
        };
        data.settings.insert(org, row);
        drop(data);
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(stored)
    }
}

/// A scripted `PolicyCompiler`. Each `compile` call takes the next scripted answer. With an empty
/// script it is an identity compiler: it accepts and returns the source as the Cedar text and the
/// request schema as the schema, with no conditions. A plain Cedar source then reaches the real
/// cedar 4.14 checks against the real generated schema.
#[derive(Clone)]
pub struct FakePolicyCompiler {
    generation: Arc<AtomicU32>,
    script: Arc<Mutex<VecDeque<Result<CompileOutcome, CompilerFailure>>>>,
    requests: Arc<Mutex<Vec<CompileRequest>>>,
    gate: Arc<Mutex<Option<Arc<tokio::sync::Semaphore>>>>,
    arrivals: Arc<tokio::sync::Semaphore>,
}

impl Default for FakePolicyCompiler {
    fn default() -> Self {
        Self {
            generation: Arc::new(AtomicU32::new(1)),
            script: Arc::default(),
            requests: Arc::default(),
            gate: Arc::default(),
            arrivals: Arc::new(tokio::sync::Semaphore::new(0)),
        }
    }
}

impl FakePolicyCompiler {
    /// The answer of the next `compile` call that has no earlier scripted answer.
    pub fn push(&self, answer: Result<CompileOutcome, CompilerFailure>) {
        self.script.lock().unwrap().push_back(answer);
    }

    pub fn set_generation(&self, generation: u32) {
        self.generation.store(generation, Ordering::SeqCst);
    }

    /// Every request, in call order.
    pub fn requests(&self) -> Vec<CompileRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn calls(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// From now on, each `compile` call records its request and then waits for one permit of the
    /// returned semaphore (it starts with none).
    pub fn gate(&self) -> Arc<tokio::sync::Semaphore> {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    /// Resolves when a `compile` call reached the gate. Each call that waits at the gate adds one
    /// permit to a counter, and each call of this method takes one. So N arrivals before the calls
    /// give N returns, and no arrival is lost.
    pub async fn reached_gate(&self) {
        self.arrivals.acquire().await.expect("the arrivals counter is never closed").forget();
    }

    /// From now on, `compile` does not wait. A call that already waits at the gate still waits
    /// for its permit.
    pub fn remove_gate(&self) {
        *self.gate.lock().unwrap() = None;
    }
}

#[async_trait]
impl PolicyCompiler for FakePolicyCompiler {
    fn generation(&self) -> u32 {
        self.generation.load(Ordering::SeqCst)
    }

    async fn compile(&self, req: &CompileRequest) -> Result<CompileOutcome, CompilerFailure> {
        self.requests.lock().unwrap().push(req.clone());
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            self.arrivals.add_permits(1);
            gate.acquire().await.expect("the compile gate is never closed").forget();
        }
        if let Some(answer) = self.script.lock().unwrap().pop_front() {
            return answer;
        }
        Ok(CompileOutcome::Accepted(CompiledOutput {
            cedar_policies: req.source.clone(),
            cedar_schema_json: req.schema_json.clone(),
            conditions: Vec::new(),
        }))
    }
}

/// In-memory `AgentPolicyRepository`: the live version of each organization. `insert_live_in`
/// applies the same rule as the Postgres adapter and ignores `tx`.
#[derive(Clone, Default)]
pub struct InMemoryAgentPolicies(pub Arc<Mutex<HashMap<Uuid, AgentPolicyVersion>>>);

#[async_trait]
impl AgentPolicyRepository for InMemoryAgentPolicies {
    async fn live(&self, org: Uuid) -> Result<Option<AgentPolicyVersion>, RepositoryError> {
        Ok(self.0.lock().unwrap().get(&org).cloned())
    }

    async fn insert_live_in(&self, _tx: &dyn Transaction, expected: u64, v: &AgentPolicyVersion) -> Result<(), RepositoryError> {
        let mut rows = self.0.lock().unwrap();
        let live = rows.get(&v.org).map_or(0, |r| r.version);
        if live != expected || expected.checked_add(1) != Some(v.version) {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        rows.insert(v.org, v.clone());
        Ok(())
    }
}

/// In-memory `McpServerRepository`: the servers of each organization by label key. It ignores
/// `tx`. `calls()` gives the method names in call order, so that a test can pin that a write
/// lists under the lock (`list_in`) before it writes.
#[derive(Clone, Default)]
pub struct InMemoryMcpServers {
    rows: Arc<Mutex<HashMap<Uuid, std::collections::BTreeMap<String, McpServer>>>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
}

impl InMemoryMcpServers {
    pub fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    fn rows_of(&self, org: Uuid) -> Vec<McpServer> {
        self.rows.lock().unwrap().get(&org).map(|m| m.values().cloned().collect()).unwrap_or_default()
    }
}

#[async_trait]
impl McpServerRepository for InMemoryMcpServers {
    async fn list(&self, org: Uuid) -> Result<Vec<McpServer>, RepositoryError> {
        self.calls.lock().unwrap().push("list");
        Ok(self.rows_of(org))
    }

    async fn list_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<Vec<McpServer>, RepositoryError> {
        self.calls.lock().unwrap().push("list_in");
        Ok(self.rows_of(org))
    }

    async fn upsert_in(&self, _tx: &dyn Transaction, org: Uuid, server: &McpServer) -> Result<(), RepositoryError> {
        self.calls.lock().unwrap().push("upsert_in");
        let mut rows = self.rows.lock().unwrap();
        let entry = rows.entry(org).or_default();
        let created_at = entry.get(&server.label_key).map_or(server.created_at, |old| old.created_at);
        entry.insert(server.label_key.clone(), McpServer { created_at, ..server.clone() });
        Ok(())
    }

    async fn delete_in(&self, _tx: &dyn Transaction, org: Uuid, label_key: &str) -> Result<bool, RepositoryError> {
        self.calls.lock().unwrap().push("delete_in");
        Ok(self.rows.lock().unwrap().get_mut(&org).is_some_and(|m| m.remove(label_key).is_some()))
    }
}

/// In-memory `ModelRegistryRepository`. It ignores `tx` and the lock. It keeps no archived
/// scope, and `set_project_team` states the parent team of a project for `route_set`. `calls`
/// records the methods that a reseal uses (SMA-994), so a test can prove their order.
#[derive(Clone, Default)]
pub struct InMemoryModelRegistry {
    state: Arc<Mutex<ModelRegistryState>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
}

#[derive(Default)]
struct ModelRegistryState {
    credentials: Vec<CredentialRow>,
    models: Vec<ModelRow>,
    grants: Vec<GrantRow>,
    project_teams: HashMap<Uuid, Uuid>,
    team_names: HashMap<Uuid, String>,
    project_names: HashMap<Uuid, String>,
}

impl InMemoryModelRegistry {
    pub fn set_team_name(&self, team: Uuid, name: &str) {
        self.state.lock().unwrap().team_names.insert(team, name.to_owned());
    }

    pub fn set_project_name(&self, project: Uuid, name: &str) {
        self.state.lock().unwrap().project_names.insert(project, name.to_owned());
    }

    pub fn set_project_team(&self, project: Uuid, team: Uuid) {
        self.state.lock().unwrap().project_teams.insert(project, team);
    }

    /// The calls of `lock_org`, `credential_by_id_in`, `upsert_credential_in` and
    /// `reseal_candidates`, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }
}

#[async_trait]
impl ModelRegistryRepository for InMemoryModelRegistry {
    async fn lock_org(&self, _tx: &dyn Transaction, _org: Uuid) -> Result<(), RepositoryError> {
        self.calls.lock().unwrap().push("lock_org");
        Ok(())
    }

    async fn credentials_in(&self, _tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
        self.credentials(org, owner).await
    }

    async fn credentials(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<CredentialRow>, RepositoryError> {
        let mut rows: Vec<CredentialRow> = self.state.lock().unwrap().credentials.iter().filter(|c| c.org == org && c.owner == owner).cloned().collect();
        rows.sort_by_key(|c| c.name.to_ascii_lowercase());
        Ok(rows)
    }

    async fn credential_by_id_in(&self, _tx: &dyn Transaction, org: Uuid, id: Uuid) -> Result<Option<CredentialRow>, RepositoryError> {
        self.calls.lock().unwrap().push("credential_by_id_in");
        Ok(self.state.lock().unwrap().credentials.iter().find(|c| c.id == id && c.org == org).cloned())
    }

    async fn upsert_credential_in(&self, _tx: &dyn Transaction, row: &CredentialRow) -> Result<(), RepositoryError> {
        self.calls.lock().unwrap().push("upsert_credential_in");
        let mut st = self.state.lock().unwrap();
        let clash = st
            .credentials
            .iter()
            .any(|c| c.id != row.id && c.org == row.org && c.owner == row.owner && c.name.eq_ignore_ascii_case(&row.name));
        if clash {
            return Err(RepositoryError::Conflict(ConflictKind::Other));
        }
        match st.credentials.iter_mut().find(|c| c.id == row.id) {
            Some(old) => {
                *old = CredentialRow {
                    org: old.org,
                    owner: old.owner,
                    created_at: old.created_at,
                    created_by: old.created_by.clone(),
                    ..row.clone()
                }
            }
            None => st.credentials.push(row.clone()),
        }
        Ok(())
    }

    async fn delete_credential_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        let mut st = self.state.lock().unwrap();
        if st.models.iter().any(|m| m.credential_id == id) {
            return Err(RepositoryError::Conflict(ConflictKind::Other));
        }
        let before = st.credentials.len();
        st.credentials.retain(|c| c.id != id);
        Ok(st.credentials.len() < before)
    }

    async fn reseal_candidates(&self, header: &[u8; 9], after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRow>, RepositoryError> {
        self.calls.lock().unwrap().push("reseal_candidates");
        let state = self.state.lock().unwrap();
        let mut rows: Vec<CredentialRow> = state
            .credentials
            .iter()
            .filter(|c| c.sealed.as_ref().is_some_and(|b| !b.starts_with(header)) && after.is_none_or(|a| c.id > a))
            .cloned()
            .collect();
        rows.sort_by_key(|c| c.id);
        rows.truncate(limit as usize);
        Ok(rows)
    }

    async fn models_in(&self, _tx: &dyn Transaction, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelRow>, RepositoryError> {
        let mut rows: Vec<ModelRow> = self.state.lock().unwrap().models.iter().filter(|m| m.org == org && m.owner == owner).cloned().collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(rows)
    }

    async fn models(&self, org: Uuid, owner: OwnerScope) -> Result<Vec<ModelView>, RepositoryError> {
        // As the join of the Postgres adapter: a model with no credential is not in the list.
        let st = self.state.lock().unwrap();
        let mut views: Vec<ModelView> = st
            .models
            .iter()
            .filter(|m| m.org == org && m.owner == owner)
            .filter_map(|m| st.credentials.iter().find(|c| c.id == m.credential_id).map(|c| ModelView { row: m.clone(), provider: c.provider }))
            .collect();
        views.sort_by(|a, b| a.row.name.cmp(&b.row.name));
        Ok(views)
    }

    async fn models_using_credential_in(&self, _tx: &dyn Transaction, credential_id: Uuid) -> Result<Vec<String>, RepositoryError> {
        let mut names: Vec<String> = self.state.lock().unwrap().models.iter().filter(|m| m.credential_id == credential_id).map(|m| m.name.clone()).collect();
        names.sort();
        Ok(names)
    }

    async fn model_by_id(&self, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
        Ok(self.state.lock().unwrap().models.iter().find(|m| m.id == id).cloned())
    }

    async fn model_by_id_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<Option<ModelRow>, RepositoryError> {
        self.model_by_id(id).await
    }

    async fn upsert_model_in(&self, _tx: &dyn Transaction, row: &ModelRow) -> Result<(), RepositoryError> {
        let mut st = self.state.lock().unwrap();
        let clash = st.models.iter().any(|m| m.id != row.id && m.org == row.org && m.owner == row.owner && m.name == row.name);
        if clash {
            return Err(RepositoryError::Conflict(ConflictKind::Other));
        }
        match st.models.iter_mut().find(|m| m.id == row.id) {
            Some(old) => {
                *old = ModelRow {
                    org: old.org,
                    owner: old.owner,
                    created_at: old.created_at,
                    created_by: old.created_by.clone(),
                    ..row.clone()
                }
            }
            None => st.models.push(row.clone()),
        }
        Ok(())
    }

    async fn delete_model_in(&self, _tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        let mut st = self.state.lock().unwrap();
        let before = st.models.len();
        st.models.retain(|m| m.id != id);
        st.grants.retain(|g| g.model_id != id);
        Ok(st.models.len() < before)
    }

    /// The order and the rules of `PgModelRegistryRepository`: an inner join with the model and
    /// its credential, grants oldest first, each model one time, by name.
    async fn grants_with_models(&self, filter: GrantFilter) -> Result<(Vec<GrantRow>, Vec<GrantedModelRow>), RepositoryError> {
        let st = self.state.lock().unwrap();
        let mut grants = Vec::new();
        let mut models = std::collections::BTreeMap::new();
        for g in &st.grants {
            let Some(m) = st.models.iter().find(|m| m.id == g.model_id) else { continue };
            let Some(c) = st.credentials.iter().find(|c| c.id == m.credential_id) else { continue };
            let selected = match filter {
                GrantFilter::Model(id) => g.model_id == id,
                GrantFilter::Grantee(grantee) => g.grantee == grantee,
                GrantFilter::Owner { org, owner } => m.org == org && m.owner == owner,
            };
            if !selected {
                continue;
            }
            grants.push(g.clone());
            models.insert(
                m.id,
                GrantedModelRow {
                    id: m.id,
                    org: m.org,
                    owner: m.owner,
                    name: m.name.clone(),
                    provider: c.provider,
                    state: m.state,
                    credential_state: c.state,
                },
            );
        }
        grants.sort_by_key(|g| (g.created_at, g.id));
        let mut models: Vec<GrantedModelRow> = models.into_values().collect();
        models.sort_by(|a, b| a.name.cmp(&b.name));
        Ok((grants, models))
    }

    async fn grants_of_model_in(&self, _tx: &dyn Transaction, model_id: Uuid) -> Result<Vec<GrantRow>, RepositoryError> {
        let mut rows: Vec<GrantRow> = self.state.lock().unwrap().grants.iter().filter(|g| g.model_id == model_id).cloned().collect();
        rows.sort_by_key(|g| (g.created_at, g.id));
        Ok(rows)
    }

    async fn grant_count_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<usize, RepositoryError> {
        Ok(self.state.lock().unwrap().grants.iter().filter(|g| g.org == org).count())
    }

    async fn insert_grant_in(&self, _tx: &dyn Transaction, row: &GrantRow) -> Result<bool, RepositoryError> {
        let mut st = self.state.lock().unwrap();
        if st.grants.iter().any(|g| g.model_id == row.model_id && g.grantee == row.grantee) {
            return Ok(false);
        }
        st.grants.push(row.clone());
        Ok(true)
    }

    async fn delete_grant_in(&self, _tx: &dyn Transaction, model_id: Uuid, grantee: Grantee) -> Result<bool, RepositoryError> {
        let mut st = self.state.lock().unwrap();
        let before = st.grants.len();
        st.grants.retain(|g| !(g.model_id == model_id && g.grantee == grantee));
        Ok(st.grants.len() < before)
    }

    async fn route_set(&self, org: Uuid) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
        let st = self.state.lock().unwrap();
        let rows = || st.credentials.iter().filter(|c| c.org == org);
        Ok((
            RouteSet {
                org,
                credentials: rows().map(route_credential).collect(),
                models: st.models.iter().filter(|m| m.org == org).map(route_model).collect(),
                grants: st.grants.iter().filter(|g| g.org == org).map(route_grant).collect(),
                project_teams: st.project_teams.clone(),
                scope_names: ScopeNames::default(),
            },
            route_blobs(rows()),
        ))
    }

    async fn scope_route_set(&self, org: Uuid, caller: CallerScope, blobs: SealedBlobs) -> Result<(RouteSet, HashMap<Uuid, Vec<u8>>), RepositoryError> {
        let st = self.state.lock().unwrap();
        let (grantee, own, parent) = match caller {
            CallerScope::Org => (None, OwnerScope::Org, None),
            CallerScope::Team(t) => (Some(Grantee::Team(t)), OwnerScope::Team(t), None),
            CallerScope::Project(p) => (Some(Grantee::Project(p)), OwnerScope::Project(p), st.project_teams.get(&p).map(|t| (p, *t))),
        };
        let to_caller: Vec<&GrantRow> = st.grants.iter().filter(|g| g.org == org && Some(g.grantee) == grantee).collect();
        let inherited = |owner: OwnerScope| owner == OwnerScope::Org || parent.is_some_and(|(_, t)| owner == OwnerScope::Team(t));
        let mut models: Vec<RouteModel> = st
            .models
            .iter()
            .filter(|m| m.org == org && (m.owner == own || (inherited(m.owner) && to_caller.iter().any(|g| g.model_id == m.id))))
            .map(route_model)
            .collect();
        models.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        let grants = to_caller.into_iter().filter(|g| models.iter().any(|m| m.id == g.model_id)).map(route_grant).collect();
        let used = || st.credentials.iter().filter(|c| c.org == org && models.iter().any(|m| m.credential_id == c.id));
        let sealed = match blobs {
            SealedBlobs::Include => route_blobs(used()),
            SealedBlobs::Omit => HashMap::new(),
        };
        let mut credentials: Vec<RouteCredential> = used().map(route_credential).collect();
        credentials.sort_by_key(|c| c.id);
        let scope_names = match caller {
            CallerScope::Org => ScopeNames::default(),
            CallerScope::Team(t) => ScopeNames {
                team_id: Some(t),
                team_name: st.team_names.get(&t).cloned(),
                project_name: None,
            },
            CallerScope::Project(p) => {
                let team_id = parent.map(|(_, t)| t);
                ScopeNames {
                    team_id,
                    team_name: team_id.and_then(|t| st.team_names.get(&t).cloned()),
                    project_name: st.project_names.get(&p).cloned(),
                }
            }
        };
        Ok((
            RouteSet {
                org,
                credentials,
                models,
                grants,
                project_teams: parent.into_iter().collect(),
                scope_names,
            },
            sealed,
        ))
    }

    async fn route_credential(&self, org: Uuid, owner: OwnerScope, id: Uuid) -> Result<Option<(RouteCredential, Option<Vec<u8>>)>, RepositoryError> {
        let st = self.state.lock().unwrap();
        let row = st.credentials.iter().find(|c| c.org == org && c.owner == owner && c.id == id);
        Ok(row.map(|c| (route_credential(c), route_blobs(std::iter::once(c)).remove(&c.id))))
    }
}

fn route_credential(c: &CredentialRow) -> RouteCredential {
    RouteCredential {
        id: c.id,
        owner: c.owner,
        provider: c.provider,
        base_url: c.base_url.clone(),
        state: c.state,
        generation: c.generation,
    }
}

/// The blob of each active credential that has one.
fn route_blobs<'a>(rows: impl Iterator<Item = &'a CredentialRow>) -> HashMap<Uuid, Vec<u8>> {
    rows.filter(|c| c.state == RecordState::Active).filter_map(|c| c.sealed.clone().map(|b| (c.id, b))).collect()
}

fn route_model(m: &ModelRow) -> RouteModel {
    RouteModel {
        id: m.id,
        owner: m.owner,
        name: m.name.clone(),
        vendor_model: m.vendor_model.clone(),
        credential_id: m.credential_id,
        state: m.state,
        max_output_tokens: m.max_output_tokens,
        context_window_tokens: m.context_window_tokens,
        prices: m.prices.clone(),
        api_support: m.api_support,
        ask_stream_usage: m.ask_stream_usage,
        created_at: m.created_at,
    }
}

fn route_grant(g: &GrantRow) -> RouteGrant {
    RouteGrant {
        model_id: g.model_id,
        grantee: g.grantee,
    }
}

/// In-memory `RecompileLock`: one flag. A held flag makes `try_acquire` answer `None`. `release`
/// clears the flag and counts the call; a guard that is only dropped also clears it.
#[derive(Clone, Default)]
pub struct FakeRecompileLock {
    held: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
}

impl FakeRecompileLock {
    pub fn held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }

    /// The calls of `release`. A guard that is only dropped does not count.
    pub fn releases(&self) -> usize {
        self.releases.load(Ordering::SeqCst)
    }
}

struct FakeRecompileGuard {
    held: Arc<AtomicBool>,
    releases: Arc<AtomicUsize>,
}

#[async_trait]
impl RecompileLock for FakeRecompileLock {
    async fn try_acquire(&self) -> Result<Option<Box<dyn RecompileLockGuard>>, RepositoryError> {
        if self.held.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Ok(None);
        }
        Ok(Some(Box::new(FakeRecompileGuard {
            held: self.held.clone(),
            releases: self.releases.clone(),
        })))
    }
}

#[async_trait]
impl RecompileLockGuard for FakeRecompileGuard {
    async fn release(self: Box<Self>) -> Result<(), RepositoryError> {
        // `Drop` clears the flag once, when `self` ends here.
        self.releases.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for FakeRecompileGuard {
    fn drop(&mut self) {
        self.held.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod policy_compiler_gate_tests {
    use super::*;
    use paigasus_iam_core::tool_policy::{PROTOCOL_VERSION, SetKind};
    use std::time::Duration;

    fn request() -> CompileRequest {
        CompileRequest {
            protocol_version: PROTOCOL_VERSION,
            kind: SetKind::Floor,
            source: String::new(),
            schema_json: serde_json::json!({}),
            max_window_ms: 0,
        }
    }

    /// Two gated arrivals before any `reached_gate` call give two returns of `reached_gate`.
    #[tokio::test]
    async fn two_gated_arrivals_give_two_reached_gate_returns() {
        let compiler = FakePolicyCompiler::default();
        let gate = compiler.gate();
        let (a, b) = (compiler.clone(), compiler.clone());
        let first = tokio::spawn(async move { a.compile(&request()).await });
        let second = tokio::spawn(async move { b.compile(&request()).await });
        tokio::time::timeout(Duration::from_secs(5), async {
            while compiler.calls() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("both arrivals must reach the compiler");
        tokio::time::timeout(Duration::from_secs(5), compiler.reached_gate()).await.expect("the first arrival");
        tokio::time::timeout(Duration::from_secs(5), compiler.reached_gate()).await.expect("the second arrival");
        assert!(tokio::time::timeout(Duration::from_millis(50), compiler.reached_gate()).await.is_err(), "only two arrivals happened");
        gate.add_permits(2);
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
    }
}

/// In-memory `ToolGrantRepository` (SMA-917). It ignores `tx` and models no rollback: a unit
/// test asserts "writes nothing" as no new version, no event, no audit entry and
/// `uow.commits() == 0`. The unchanged grant row is proved only by the Docker test.
#[derive(Clone, Default)]
pub struct FakeToolGrants(Arc<Mutex<FakeToolGrantsState>>);

#[derive(Default)]
struct FakeToolGrantsState {
    lock_calls: usize,
    states: HashMap<Uuid, paigasus_iam_core::tool_grant::ToolGrantState>,
    grants: std::collections::BTreeMap<(Uuid, paigasus_iam_core::tool_grant::SubjectKind, Uuid), paigasus_iam_core::tool_grant::StoredGrant>,
    versions: Vec<paigasus_iam_core::tool_grant::ToolGrantSetVersion>,
    tenant_live: HashMap<Uuid, u64>,
    catalogs: HashMap<Uuid, (Vec<ToolEntry>, u64)>,
    team_projects: HashMap<(Uuid, Uuid), Vec<String>>,
    subjects: Vec<(paigasus_iam_core::tool_grant::SubjectRef, paigasus_iam_core::tool_grant::ResolvedSubject)>,
    /// What `resolve_subject_in` finds, when it differs from `subjects`. `None` is a subject that is gone.
    subjects_after_lock: Vec<(paigasus_iam_core::tool_grant::SubjectRef, Option<paigasus_iam_core::tool_grant::ResolvedSubject>)>,
    revoked_keys: HashSet<Uuid>,
    first_seen: HashMap<Uuid, std::collections::BTreeMap<String, u64>>,
}

impl FakeToolGrants {
    /// How many times `lock_state_in` ran.
    pub fn lock_calls(&self) -> usize {
        self.0.lock().unwrap().lock_calls
    }

    pub fn seed_team_projects(&self, org: Uuid, team: Uuid, project_prns: Vec<String>) {
        self.0.lock().unwrap().team_projects.insert((org, team), project_prns);
    }

    pub fn set_tenant_live(&self, org: Uuid, v: u64) {
        self.0.lock().unwrap().tenant_live.insert(org, v);
    }

    pub fn seed_subject(&self, subject: paigasus_iam_core::tool_grant::SubjectRef, resolved: paigasus_iam_core::tool_grant::ResolvedSubject) {
        let mut s = self.0.lock().unwrap();
        if resolved.revoked {
            s.revoked_keys.insert(resolved.key.id);
        }
        s.subjects.push((subject, resolved));
    }

    /// Makes the read under the grants lock find `resolved`, while the read before it finds the
    /// subject of `seed_subject`.
    pub fn change_subject_after_lock(&self, subject: paigasus_iam_core::tool_grant::SubjectRef, resolved: Option<paigasus_iam_core::tool_grant::ResolvedSubject>) {
        self.0.lock().unwrap().subjects_after_lock.push((subject, resolved));
    }

    pub fn set_state(&self, org: Uuid, state: paigasus_iam_core::tool_grant::ToolGrantState) {
        self.0.lock().unwrap().states.insert(org, state);
    }

    pub fn seed_catalog(&self, org: Uuid, catalog: Vec<ToolEntry>, catalog_revision: u64) {
        self.0.lock().unwrap().catalogs.insert(org, (catalog, catalog_revision));
    }
}

#[async_trait]
impl paigasus_iam_core::tool_grant::ToolGrantRepository for FakeToolGrants {
    async fn lock_state_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<paigasus_iam_core::tool_grant::ToolGrantState, RepositoryError> {
        use paigasus_iam_core::tool_grant::ToolGrantState;
        let mut s = self.0.lock().unwrap();
        s.lock_calls += 1;
        Ok(*s.states.entry(org).or_insert(ToolGrantState {
            live_version: 0,
            next_revision: 0,
            generator_revision: 0,
        }))
    }

    async fn state(&self, org: Uuid) -> Result<paigasus_iam_core::tool_grant::ToolGrantState, RepositoryError> {
        use paigasus_iam_core::tool_grant::ToolGrantState;
        Ok(self.0.lock().unwrap().states.get(&org).copied().unwrap_or(ToolGrantState {
            live_version: 0,
            next_revision: 0,
            generator_revision: 0,
        }))
    }

    async fn grant(&self, key: &paigasus_iam_core::tool_grant::GrantKey) -> Result<Option<paigasus_iam_core::tool_grant::StoredGrant>, RepositoryError> {
        Ok(self.0.lock().unwrap().grants.get(&(key.org, key.kind, key.id)).cloned())
    }

    async fn grant_in(&self, _tx: &dyn Transaction, key: &paigasus_iam_core::tool_grant::GrantKey) -> Result<Option<paigasus_iam_core::tool_grant::StoredGrant>, RepositoryError> {
        self.grant(key).await
    }

    async fn take_revision_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError> {
        let mut s = self.0.lock().unwrap();
        let state = s.states.entry(org).or_insert(paigasus_iam_core::tool_grant::ToolGrantState {
            live_version: 0,
            next_revision: 0,
            generator_revision: 0,
        });
        state.next_revision += 1;
        Ok(state.next_revision)
    }

    async fn put_grant_in(&self, _tx: &dyn Transaction, grant: &paigasus_iam_core::tool_grant::StoredGrant) -> Result<(), RepositoryError> {
        self.0.lock().unwrap().grants.insert((grant.key.org, grant.key.kind, grant.key.id), grant.clone());
        Ok(())
    }

    async fn delete_grant_in(&self, _tx: &dyn Transaction, key: &paigasus_iam_core::tool_grant::GrantKey) -> Result<bool, RepositoryError> {
        Ok(self.0.lock().unwrap().grants.remove(&(key.org, key.kind, key.id)).is_some())
    }

    async fn model_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<paigasus_iam_core::tool_grant::GrantModel, RepositoryError> {
        use paigasus_iam_core::tool_grant::{GrantModel, KeyRuleInput, ProjectRuleInput, SubjectKind, TeamRuleInput};
        let s = self.0.lock().unwrap();
        let mut model = GrantModel::default();
        for ((o, kind, id), grant) in &s.grants {
            if *o != org {
                continue;
            }
            match kind {
                SubjectKind::Team => model.teams.push(TeamRuleInput {
                    team: *id,
                    team_prn: TeamId::from_parts(org, *id).canonical(),
                    project_prns: s.team_projects.get(&(org, *id)).cloned().unwrap_or_default(),
                    names: grant.names.clone(),
                }),
                SubjectKind::Project => model.projects.push(ProjectRuleInput {
                    project: *id,
                    project_prn: ProjectId::from_parts(org, *id).canonical(),
                    names: grant.names.clone(),
                }),
                SubjectKind::Key => model.keys.push(KeyRuleInput {
                    key_id: ApiKeyId::from_uuid(*id).to_string(),
                    revoked: s.revoked_keys.contains(id),
                    names: grant.names.clone(),
                }),
            }
        }
        Ok(model)
    }

    async fn catalog_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<(Vec<ToolEntry>, u64), RepositoryError> {
        Ok(self.0.lock().unwrap().catalogs.get(&org).cloned().unwrap_or_default())
    }

    async fn tenant_live_version_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError> {
        Ok(self.0.lock().unwrap().tenant_live.get(&org).copied().unwrap_or(0))
    }

    async fn live(&self, org: Uuid) -> Result<Option<paigasus_iam_core::tool_grant::ToolGrantSetVersion>, RepositoryError> {
        let s = self.0.lock().unwrap();
        let live = s.states.get(&org).map_or(0, |st| st.live_version);
        Ok(s.versions.iter().find(|v| v.org == org && v.version == live).cloned())
    }

    async fn live_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<Option<paigasus_iam_core::tool_grant::ToolGrantSetVersion>, RepositoryError> {
        self.live(org).await
    }

    async fn version(&self, org: Uuid, version: u64) -> Result<Option<paigasus_iam_core::tool_grant::ToolGrantSetVersion>, RepositoryError> {
        Ok(self.0.lock().unwrap().versions.iter().find(|v| v.org == org && v.version == version).cloned())
    }

    async fn insert_live_version_in(&self, _tx: &dyn Transaction, v: &paigasus_iam_core::tool_grant::ToolGrantSetVersion) -> Result<(), RepositoryError> {
        let mut s = self.0.lock().unwrap();
        let live = s.states.get(&v.org).map_or(0, |st| st.live_version);
        if v.version != live + 1 || v.version >= paigasus_iam_core::tool_grant::VERSION_PART_LIMIT {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        s.versions.push(v.clone());
        s.states
            .entry(v.org)
            .or_insert(paigasus_iam_core::tool_grant::ToolGrantState {
                live_version: 0,
                next_revision: 0,
                generator_revision: 0,
            })
            .live_version = v.version;
        Ok(())
    }

    async fn set_generation_in(&self, _tx: &dyn Transaction, org: Uuid, generator_revision: u32) -> Result<(), RepositoryError> {
        if let Some(state) = self.0.lock().unwrap().states.get_mut(&org) {
            state.generator_revision = generator_revision;
        }
        Ok(())
    }

    async fn orgs_with_generator_other_than(&self, generator_revision: u32) -> Result<Vec<Uuid>, RepositoryError> {
        let mut orgs: Vec<Uuid> = self
            .0
            .lock()
            .unwrap()
            .states
            .iter()
            .filter(|(_, st)| st.generator_revision != generator_revision)
            .map(|(org, _)| *org)
            .collect();
        // The same order as the SQL (`ORDER BY org_id`).
        orgs.sort();
        Ok(orgs)
    }

    async fn resolve_subject(&self, subject: &paigasus_iam_core::tool_grant::SubjectRef) -> Result<Option<paigasus_iam_core::tool_grant::ResolvedSubject>, RepositoryError> {
        Ok(self.0.lock().unwrap().subjects.iter().find(|(s, _)| s == subject).map(|(_, r)| r.clone()))
    }

    async fn resolve_subject_in(&self, _tx: &dyn Transaction, subject: &paigasus_iam_core::tool_grant::SubjectRef) -> Result<Option<paigasus_iam_core::tool_grant::ResolvedSubject>, RepositoryError> {
        let changed = self.0.lock().unwrap().subjects_after_lock.iter().find(|(s, _)| s == subject).map(|(_, r)| r.clone());
        match changed {
            Some(resolved) => Ok(resolved),
            None => self.resolve_subject(subject).await,
        }
    }

    async fn record_first_seen_in(&self, _tx: &dyn Transaction, org: Uuid, names: &[String], catalog_revision: u64) -> Result<(), RepositoryError> {
        let mut s = self.0.lock().unwrap();
        let seen = s.first_seen.entry(org).or_default();
        for name in names {
            seen.entry(name.clone()).or_insert(catalog_revision);
        }
        Ok(())
    }

    async fn first_seen(&self, org: Uuid) -> Result<std::collections::BTreeMap<String, u64>, RepositoryError> {
        Ok(self.0.lock().unwrap().first_seen.get(&org).cloned().unwrap_or_default())
    }
}

/// Records every `on_project_created` call as `(org, team, commits_at_call, corr)`. `commits_at_call` is
/// the commit count of the shared `FakeUnitOfWork` at call time, so a test can prove that the hook
/// runs before the commit (SMA-917).
pub struct RecordingGrantsHook {
    uow: FakeUnitOfWork,
    pub calls: Mutex<Vec<(Uuid, Uuid, usize, Uuid)>>,
}

impl RecordingGrantsHook {
    pub fn new(uow: FakeUnitOfWork) -> Self {
        Self { uow, calls: Mutex::new(Vec::new()) }
    }
}

#[async_trait]
impl paigasus_iam_core::tool_grant::ToolGrantsHook for RecordingGrantsHook {
    async fn on_project_created(&self, _tx: &dyn Transaction, org: Uuid, team: Uuid, _actor: &Prn, corr: Uuid) -> Result<(), paigasus_iam_core::tool_grant::GrantHookError> {
        self.calls.lock().unwrap().push((org, team, self.uow.commits(), corr));
        Ok(())
    }
}

/// A grants hook that always fails with the error of the function it holds.
pub struct FailingGrantsHook(pub fn() -> paigasus_iam_core::tool_grant::GrantHookError);

#[async_trait]
impl paigasus_iam_core::tool_grant::ToolGrantsHook for FailingGrantsHook {
    async fn on_project_created(&self, _tx: &dyn Transaction, _org: Uuid, _team: Uuid, _actor: &Prn, _corr: Uuid) -> Result<(), paigasus_iam_core::tool_grant::GrantHookError> {
        Err((self.0)())
    }
}

/// In-memory `UsageExportRepository` fake (SMA-1178). `live_target` reads the status of the
/// organization from the shared [`TenancyStore`].
#[derive(Clone)]
pub struct InMemoryUsageExports {
    rows: Arc<Mutex<Vec<UsageExportRow>>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
    store: TenancyStore,
}

impl InMemoryUsageExports {
    pub fn new(store: &TenancyStore) -> Self {
        Self {
            rows: Arc::default(),
            calls: Arc::default(),
            store: store.clone(),
        }
    }

    /// The names of the calls, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    /// Stores a row with no use case.
    pub fn seed(&self, row: UsageExportRow) {
        let mut rows = self.rows.lock().unwrap();
        rows.retain(|r| r.org != row.org);
        rows.push(row);
    }

    fn call(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }

    fn row(&self, org: Uuid) -> Option<UsageExportRow> {
        self.rows.lock().unwrap().iter().find(|r| r.org == org).cloned()
    }

    fn other_header(&self, header: &[u8; 9], cursor: Option<Uuid>) -> Vec<UsageExportRow> {
        let mut rows: Vec<UsageExportRow> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| !r.sealed.starts_with(header) && cursor.is_none_or(|c| r.org > c))
            .cloned()
            .collect();
        rows.sort_by_key(|r| r.org);
        rows
    }
}

#[async_trait]
impl UsageExportRepository for InMemoryUsageExports {
    async fn target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        self.call("target");
        Ok(self.row(org))
    }

    async fn live_target(&self, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        self.call("live_target");
        let live = self.store.orgs.lock().unwrap().get(&org).is_some_and(|o| o.status != NodeStatus::Archived);
        Ok(self.row(org).filter(|r| live && r.state == RecordState::Active))
    }

    async fn lock_org(&self, _tx: &dyn Transaction, _org: Uuid) -> Result<(), RepositoryError> {
        self.call("lock_org");
        Ok(())
    }

    async fn target_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<Option<UsageExportRow>, RepositoryError> {
        self.call("target_in");
        Ok(self.row(org))
    }

    async fn upsert_in(&self, _tx: &dyn Transaction, row: &UsageExportRow) -> Result<(), RepositoryError> {
        self.call("upsert_in");
        let old = self.row(row.org);
        self.seed(UsageExportRow {
            created_at: old.as_ref().map_or(row.created_at, |o| o.created_at),
            created_by: old.map_or_else(|| row.created_by.clone(), |o| o.created_by),
            ..row.clone()
        });
        Ok(())
    }

    async fn delete_in(&self, _tx: &dyn Transaction, org: Uuid) -> Result<bool, RepositoryError> {
        self.call("delete_in");
        let mut rows = self.rows.lock().unwrap();
        let before = rows.len();
        rows.retain(|r| r.org != org);
        Ok(rows.len() < before)
    }

    async fn reseal_candidates(&self, header: &[u8; 9], cursor: Option<Uuid>, limit: u32) -> Result<Vec<UsageExportRow>, RepositoryError> {
        self.call("reseal_candidates");
        let mut rows = self.other_header(header, cursor);
        rows.truncate(limit as usize);
        Ok(rows)
    }

    async fn has_reseal_candidate(&self, header: &[u8; 9]) -> Result<bool, RepositoryError> {
        self.call("has_reseal_candidate");
        Ok(!self.other_header(header, None).is_empty())
    }
}
