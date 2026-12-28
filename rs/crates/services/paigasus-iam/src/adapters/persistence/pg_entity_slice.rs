// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `EntitySliceLoader` (SMA-444 Task 12): loads the minimal Cedar
//! `EntitySlice` needed to decide one `AccessRequest` — the synthetic `Root` singleton,
//! the resource's tenancy ancestor chain, and the principal.
//!
//! Every tenancy node's `effective_status` attr is taken straight from that node's OWN
//! `NodeView` (the M1 read adapters — `pg_organizations.rs::org_view`,
//! `pg_teams.rs::team_view`, `pg_projects.rs::project_view` — already fold every ancestor's
//! status into it, D1/D10), so this loader never re-derives the fold: it re-reads each node
//! in the chain via its own repository's `find` and takes the returned `effective_status`
//! verbatim. That also means archiving an ancestor is visible immediately on every
//! descendant's next `load` — no separate propagation step.
//!
//! `entity_gen` delegates to the shared `Generations` handle (Task 10) — this loader itself
//! does not bump it; that is Task 15's job (tenancy write adapters bump `entity_gen` on
//! create/rename/set_status), tracked separately from this read-only loader.

use super::entities::principal;
use super::{PgOrganizationRepository, PgProjectRepository, PgTeamRepository};
use crate::adapters::authz::Generations;
use async_trait::async_trait;
use paigasus_iam_core::authz::model::{ContextValue, EntitySlice, ROOT_ENTITY, SliceEntity, root_prn};
use paigasus_iam_core::{AgentId, AuthzError, EntitySliceLoader, NodeStatus, OrganizationId, OrganizationRepository, ProjectRepository, RepositoryError, TeamRepository, TenancyNodeRef};
use paigasus_kernel::{Prn, to_cedar_uid};
use sea_orm::{DatabaseConnection, EntityTrait};
use std::collections::BTreeMap;
use uuid::Uuid;

/// `Clone` mirrors `PgPolicyStore`/`PgRoleGrantStore`: cheap, since `DatabaseConnection`
/// clones an `Arc`-backed pool handle and `Generations` is `Arc`-backed too.
#[derive(Clone)]
pub struct PgEntitySliceLoader {
    db: DatabaseConnection,
    gens: Generations,
}

impl PgEntitySliceLoader {
    #[must_use]
    pub fn new(db: DatabaseConnection, gens: Generations) -> Self {
        PgEntitySliceLoader { db, gens }
    }

    /// Loads the resource node's ancestor chain (organization, team, project as
    /// applicable) as `SliceEntity`s, each parented up to `root_uid`. Root itself is NOT
    /// included here — the caller already seeds it once, up front.
    async fn load_chain(&self, node: TenancyNodeRef, root_uid: &(String, String)) -> Result<Vec<SliceEntity>, AuthzError> {
        match node {
            TenancyNodeRef::Organization(id) => {
                let org_repo = PgOrganizationRepository::new(self.db.clone(), self.gens.clone());
                let view = org_repo.find(id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("organization", id.uuid()))?;

                Ok(vec![SliceEntity {
                    uid: uid_pair(id.prn()),
                    parents: vec![root_uid.clone()],
                    attrs: status_attrs(view.effective_status),
                }])
            }
            TenancyNodeRef::Team(id) => {
                let team_repo = PgTeamRepository::new(self.db.clone(), self.gens.clone());
                let team_view = team_repo.find(id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("team", id.uuid()))?;

                // SMA-444 cross-tenant-escalation fix: `id` is `TenancyNodeRef::from_prn`'d
                // straight from the caller-supplied resource PRN, whose org slot
                // `TeamId::from_prn` only checks is PRESENT, never that it's CORRECT
                // (`tenancy::check`) — so `id.org_uuid()` is caller-controlled. The team's
                // REAL parent org lives in `team_view.node.id` (reconstructed by
                // `pg_teams.rs::model_to_team` from the DB row's own `prn`/`org_id` columns,
                // written together in lockstep at creation and never touched by
                // rename/set_status), exactly mirroring how the `Project` branch below derives
                // its parent from `project_view.node.team_id`, never the caller's PRN.
                let org_id = OrganizationId::from_uuid(team_view.node.id.org_uuid());
                let org_repo = PgOrganizationRepository::new(self.db.clone(), self.gens.clone());
                let org_view = org_repo.find(org_id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("organization", org_id.uuid()))?;

                let org_uid = uid_pair(org_id.prn());
                Ok(vec![
                    SliceEntity {
                        uid: uid_pair(id.prn()),
                        parents: vec![org_uid.clone()],
                        attrs: status_attrs(team_view.effective_status),
                    },
                    SliceEntity {
                        uid: org_uid,
                        parents: vec![root_uid.clone()],
                        attrs: status_attrs(org_view.effective_status),
                    },
                ])
            }
            TenancyNodeRef::Project(id) => {
                let project_repo = PgProjectRepository::new(self.db.clone(), self.gens.clone());
                let project_view = project_repo.find(id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("project", id.uuid()))?;
                let team_id = project_view.node.team_id;

                let team_repo = PgTeamRepository::new(self.db.clone(), self.gens.clone());
                let team_view = team_repo.find(team_id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("team", team_id.uuid()))?;

                let org_id = OrganizationId::from_uuid(team_id.org_uuid());
                let org_repo = PgOrganizationRepository::new(self.db.clone(), self.gens.clone());
                let org_view = org_repo.find(org_id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("organization", org_id.uuid()))?;

                let team_uid = uid_pair(team_id.prn());
                let org_uid = uid_pair(org_id.prn());
                Ok(vec![
                    SliceEntity {
                        uid: uid_pair(id.prn()),
                        parents: vec![team_uid.clone()],
                        attrs: status_attrs(project_view.effective_status),
                    },
                    SliceEntity {
                        uid: team_uid,
                        parents: vec![org_uid.clone()],
                        attrs: status_attrs(team_view.effective_status),
                    },
                    SliceEntity {
                        uid: org_uid,
                        parents: vec![root_uid.clone()],
                        attrs: status_attrs(org_view.effective_status),
                    },
                ])
            }
        }
    }

    /// The chain of an agent (SMA-1073): the agent and its organization. IAM stores no agent, so it
    /// cannot tell if the agent exists. The caller (the gateway) reads the agent from the agent host.
    /// IAM does store the organization, and it takes the status of the agent from it.
    ///
    /// The organization comes from the PRN of the caller. This is safe here, and is not the
    /// forged-org-slot defect of the `Team` branch: the Cedar id of an agent holds the organization
    /// (`paigasus_kernel::to_cedar_uid`). A PRN with a different organization names a different
    /// agent, and a grant at the real agent does not match it.
    async fn load_agent(&self, agent: &AgentId, root_uid: &(String, String)) -> Result<Vec<SliceEntity>, AuthzError> {
        let org_id = OrganizationId::from_uuid(agent.org_uuid());
        let org_repo = PgOrganizationRepository::new(self.db.clone(), self.gens.clone());
        let org_view = org_repo.find(org_id.uuid()).await.map_err(backend)?.ok_or_else(|| missing("organization", org_id.uuid()))?;

        let org_uid = uid_pair(org_id.prn());
        Ok(vec![
            SliceEntity {
                uid: uid_pair(agent.prn()),
                parents: vec![org_uid.clone()],
                attrs: status_attrs(org_view.effective_status),
            },
            SliceEntity {
                uid: org_uid,
                parents: vec![root_uid.clone()],
                attrs: status_attrs(org_view.effective_status),
            },
        ])
    }

    /// The principal entity: `kind`/`status` are both read from the `principal` table (one
    /// cheap PK lookup) — `kind` distinguishes a `User` from a `ServiceAccount` principal
    /// (SMA-445 D1: both resolve as a Cedar `Pgs::Iam::Principal`, just with a different
    /// `kind` attr). A missing row (deleted/never-provisioned/stale PRN) is surfaced as
    /// `AuthzError::ResourceNotFound`, the SAME error variant `load_chain`'s `missing` helper
    /// uses for a missing tenancy node — `CedarAuthorizer::is_authorized` catches it and fails
    /// CLOSED as a `Deny` (never a 500). This loader must never fabricate a synthetic
    /// `kind = "user"`/`status = "active"` principal for a row that isn't there: that would
    /// represent a deleted/nonexistent identity as an ACTIVE Cedar principal — fail-OPEN on
    /// exactly the check this loader exists to police (CodeRabbit SMA-445 review fix).
    async fn principal_entity(&self, principal_prn: &Prn) -> Result<SliceEntity, AuthzError> {
        let model = principal::Entity::find_by_id(principal_prn.resource_id())
            .one(&self.db)
            .await
            .map_err(|e| AuthzError::Backend(Box::new(e)))?
            .ok_or_else(|| missing("principal", principal_prn.resource_id()))?;

        Ok(SliceEntity {
            uid: uid_pair(principal_prn),
            parents: vec![],
            attrs: BTreeMap::from([("kind".to_string(), ContextValue::Str(model.kind)), ("status".to_string(), ContextValue::Str(model.status))]),
        })
    }
}

#[async_trait]
impl EntitySliceLoader for PgEntitySliceLoader {
    async fn load(&self, resource: &Prn, principal: &Prn) -> Result<EntitySlice, AuthzError> {
        let root_uid = (ROOT_ENTITY.0.to_string(), ROOT_ENTITY.1.to_string());
        let mut entities = vec![SliceEntity {
            uid: root_uid.clone(),
            parents: vec![],
            attrs: BTreeMap::new(),
        }];

        // The Root scope itself has no tenancy node to load — the slice is just Root +
        // the principal.
        if AgentId::is_agent_prn(resource) {
            // An agent PRN with a region or with no organization names no agent. The answer is a
            // denial, not an internal error.
            let agent = AgentId::from_prn(resource.clone()).map_err(|e| AuthzError::ResourceNotFound(e.to_string()))?;
            entities.extend(self.load_agent(&agent, &root_uid).await?);
        } else if *resource != root_prn() {
            let node = TenancyNodeRef::from_prn(resource.clone()).map_err(|e| AuthzError::Backend(Box::new(e)))?;
            entities.extend(self.load_chain(node, &root_uid).await?);
        }

        entities.push(self.principal_entity(principal).await?);

        Ok(EntitySlice { entities })
    }

    async fn entity_gen(&self) -> Result<u64, AuthzError> {
        self.gens.entity_gen().await
    }
}

fn status_attrs(status: NodeStatus) -> BTreeMap<String, ContextValue> {
    BTreeMap::from([("effective_status".to_string(), ContextValue::Str(status.as_str().to_string()))])
}

fn uid_pair(prn: &Prn) -> (String, String) {
    let uid = to_cedar_uid(prn);
    (uid.entity_type, uid.entity_id)
}

fn backend(e: RepositoryError) -> AuthzError {
    AuthzError::Backend(Box::new(e))
}

/// A missing node for a PRN the caller asked to slice: the request names a resource that
/// doesn't exist (or no longer does), and there is no slice to build. Surfaced as its own
/// `AuthzError::ResourceNotFound` — distinct from a genuine `AuthzError::Backend` failure —
/// so `CedarAuthorizer::is_authorized` can fail CLOSED as a `Deny` for this case instead of
/// propagating it into a 500 (SMA-444 review fix): the direct `POST /v1/authz/is-authorized`
/// API is reachable with an arbitrary caller-supplied `resource_prn`, unlike the enforced
/// tenancy routes, which fetch-first and 404 earlier.
fn missing(kind: &str, id: Uuid) -> AuthzError {
    AuthzError::ResourceNotFound(format!("{kind} {id} not found for entity-slice load"))
}
