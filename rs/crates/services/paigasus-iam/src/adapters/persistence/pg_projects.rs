// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `ProjectRepository` (SeaORM). Maps domain <-> entity models and backend
//! errors into the core's `RepositoryError`. Mirrors `pg_teams.rs` one level deeper: every
//! guard/view computation folds the project's two ancestors (team, then org) through the
//! shared `NodeStatus::effective` rule (D1/D10) rather than hand-rolling the combination.
//! Every successful `create`/`rename`/`set_status` bumps `entity_gen` via the shared
//! `Generations` handle (spec §7/D11), best-effort — see `pg_organizations.rs`'s doc comment
//! for why a bump failure is logged and swallowed rather than surfaced (SMA-444 Task 15).

use super::entities::{organization, project, team};
use super::list_order::{folded, sql_order, text_filter};
use super::map_err;
use super::uow::{SeaOrmTransaction, recover_txn};
use crate::adapters::authz::Generations;
use async_trait::async_trait;
use paigasus_iam_core::{
    ListQuery, Mutated, NodeSortField, NodeStatus, NodeView, PreconditionKind, PrincipalId, Project, ProjectId, ProjectRepository, RepositoryError, Slug, Stamp, TeamId, Transaction,
};
use paigasus_kernel::Prn;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder, QuerySelect, Select, Set, TransactionTrait};
use uuid::Uuid;

// `Clone` lets the composition root (`http::AppState::new`) hold a repo handle inside a
// `#[derive(Clone)] ProjectService` — cheap, `DatabaseConnection` clones an `Arc`-backed
// pool handle, not a connection, and `Generations` is `Arc`-backed too.
#[derive(Clone)]
pub struct PgProjectRepository {
    db: DatabaseConnection,
    gens: Generations,
}

impl PgProjectRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection, gens: Generations) -> Self {
        PgProjectRepository { db, gens }
    }

    /// Best-effort `entity_gen` bump — see `pg_organizations.rs::bump_entity_gen`'s doc
    /// comment for the fail-open rationale.
    async fn bump_entity_gen(&self) {
        if let Err(err) = self.gens.bump_entity_gen().await {
            tracing::warn!(error = %err, "pg_projects: entity_gen bump failed after a committed write — authz caches may serve stale data until TTL");
        }
    }
}

/// Parses a stored actor PRN. A malformed value reads as `None` rather than erroring:
/// `actor.proto` binds consumers to treat an unparseable actor as unknown, never as a
/// failure. New writes are guarded by m0011's CHECK.
fn model_to_actor(raw: Option<String>) -> Option<PrincipalId> {
    raw.and_then(|s| Prn::parse(&s).ok()).map(PrincipalId::from_prn)
}

/// Builds the insertable `project` row from a domain `Project`.
fn project_to_model(project: &Project) -> project::ActiveModel {
    project::ActiveModel {
        id: Set(project.id.uuid()),
        team_id: Set(project.team_id.uuid()),
        org_id: Set(project.id.org_uuid()),
        prn: Set(project.id.canonical()),
        slug: Set(project.slug.as_str().to_string()),
        name: Set(project.name.clone()),
        status: Set(project.status.as_str().to_string()),
        created_at: Set(project.created_at),
        updated_at: Set(project.updated_at),
        created_by: Set(project.created_by.as_ref().map(PrincipalId::canonical)),
        modified_by: Set(project.modified_by.as_ref().map(PrincipalId::canonical)),
    }
}

/// Re-parses a stored `project` row back into the pure-core `Project` (mirrors
/// `model_to_team`): a parse failure on stored data becomes a `Backend` error, never a
/// silent default.
fn model_to_project(model: project::Model) -> Result<Project, RepositoryError> {
    let backend = |msg: String| RepositoryError::Backend(Box::new(std::io::Error::other(msg)));

    let prn = Prn::parse(&model.prn).map_err(|e| backend(e.to_string()))?;
    let id = ProjectId::from_prn(prn).map_err(|e| backend(e.to_string()))?;
    let team_id = TeamId::from_parts(model.org_id, model.team_id);
    let slug = Slug::parse(&model.slug).map_err(|e| backend(e.to_string()))?;
    let status = parse_status(&model.status)?;

    Ok(Project {
        id,
        team_id,
        slug,
        name: model.name,
        status,
        created_at: model.created_at,
        updated_at: model.updated_at,
        created_by: model_to_actor(model.created_by),
        modified_by: model_to_actor(model.modified_by),
    })
}

/// Parses a stored `status` column value. Used for a project's own status and for both
/// ancestors (team, org) — a corrupt value anywhere is a `Backend` error, never a default.
fn parse_status(raw: &str) -> Result<NodeStatus, RepositoryError> {
    NodeStatus::parse(raw).ok_or_else(|| RepositoryError::Backend(Box::new(std::io::Error::other(format!("bad node status: {raw}")))))
}

/// Folds the project's own status with its two ancestors (team, org) through the shared rule.
fn project_view(project: Project, team_status: NodeStatus, org_status: NodeStatus) -> NodeView<Project> {
    let effective_status = NodeStatus::effective(project.status, &[team_status, org_status]);
    NodeView { node: project, effective_status }
}

/// A missing ancestor row for an existing child is a data-integrity break (the FK should
/// prevent it) — surfaced as `Backend`, never as a silent `NotFound` on the child's own read.
fn missing_ancestor(kind: &str, ancestor_id: Uuid, child_kind: &str, child_id: Uuid) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("{kind} {ancestor_id} missing for {child_kind} {child_id}"))))
}

fn list_query(team: Uuid, q: &ListQuery<NodeSortField>) -> Select<project::Entity> {
    let order = sql_order(q.sort.direction);
    let mut select = project::Entity::find().filter(project::Column::TeamId.eq(team));
    if let Some(text) = &q.text {
        select = select.filter(text_filter(&[r#""project"."name""#, r#""project"."slug""#], text));
    }
    let select = match q.sort.field {
        NodeSortField::CreatedAt => select.order_by(project::Column::CreatedAt, order.clone()),
        NodeSortField::Name => select.order_by(folded(r#""project"."name""#), order.clone()),
        NodeSortField::Slug => select.order_by(folded(r#""project"."slug""#), order.clone()),
    };
    select.order_by(project::Column::Id, order).limit(q.limit).offset(q.offset)
}

#[async_trait]
impl ProjectRepository for PgProjectRepository {
    async fn create(&self, project: &Project, stamp: &Stamp) -> Result<(), RepositoryError> {
        // SMA-606 D1: a thin one-shot-`UnitOfWork` wrapper over `create_in`, mirroring
        // `PgOrganizationRepository::create`/`PgApiKeyRepository::issue`.
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        self.create_in(&*tx, project, stamp).await?;
        tx.commit().await?;
        self.bump_entity_gen().await;
        Ok(())
    }

    async fn create_in(&self, tx: &dyn Transaction, project: &Project, stamp: &Stamp) -> Result<(), RepositoryError> {
        debug_assert_eq!(project.created_at, stamp.at, "the service must pass the same Stamp it built the entity from");
        let txn = recover_txn(tx)?;

        // D8: the team row is locked FOR SHARE for the duration of this txn so a concurrent
        // archive/delete can't race the guard below.
        let Some(team) = team::Entity::find_by_id(project.team_id.uuid()).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(RepositoryError::NotFound);
        };
        // Invariant breach (`Project::new` already prevents constructing a cross-org
        // project/team pair) — belt-and-braces, never expected to trip in practice.
        if team.org_id != project.id.org_uuid() {
            return Err(RepositoryError::Backend(Box::new(std::io::Error::other("project org does not match team org"))));
        }

        let Some(org) = organization::Entity::find_by_id(team.org_id).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(missing_ancestor("organization", team.org_id, "team", team.id));
        };

        let team_status = parse_status(&team.status)?;
        let org_status = parse_status(&org.status)?;
        if NodeStatus::effective(team_status, &[org_status]) == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::ParentArchived));
        }

        project_to_model(project).insert(txn).await.map_err(map_err)?;
        Ok(())
    }

    async fn find(&self, id: Uuid) -> Result<Option<NodeView<Project>>, RepositoryError> {
        let Some(model) = project::Entity::find_by_id(id).one(&self.db).await.map_err(map_err)? else {
            return Ok(None);
        };
        let team_id = model.team_id;
        let org_id = model.org_id;
        let project = model_to_project(model)?;

        // Read path: no lock, ancestor statuses fetched by two further selects.
        let Some(team) = team::Entity::find_by_id(team_id).one(&self.db).await.map_err(map_err)? else {
            return Err(missing_ancestor("team", team_id, "project", id));
        };
        let Some(org) = organization::Entity::find_by_id(org_id).one(&self.db).await.map_err(map_err)? else {
            return Err(missing_ancestor("organization", org_id, "project", id));
        };

        Ok(Some(project_view(project, parse_status(&team.status)?, parse_status(&org.status)?)))
    }

    async fn list_by_team(&self, team: Uuid, q: &ListQuery<NodeSortField>) -> Result<Vec<NodeView<Project>>, RepositoryError> {
        let models = list_query(team, q).all(&self.db).await.map_err(map_err)?;

        if models.is_empty() {
            return Ok(Vec::new());
        }

        // Both ancestors are fetched once and reused for every row (all rows share the same
        // team_id, hence the same org_id too).
        let Some(team_model) = team::Entity::find_by_id(team).one(&self.db).await.map_err(map_err)? else {
            return Err(RepositoryError::Backend(Box::new(std::io::Error::other(format!("team {team} missing for its own projects")))));
        };
        let Some(org_model) = organization::Entity::find_by_id(team_model.org_id).one(&self.db).await.map_err(map_err)? else {
            return Err(missing_ancestor("organization", team_model.org_id, "team", team));
        };
        let team_status = parse_status(&team_model.status)?;
        let org_status = parse_status(&org_model.status)?;

        models.into_iter().map(|m| model_to_project(m).map(|p| project_view(p, team_status, org_status))).collect()
    }

    async fn rename(&self, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError> {
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        let out = self.rename_in(&*tx, id, new_slug, new_name, stamp).await?;
        tx.commit().await?;
        self.bump_entity_gen().await;
        Ok(out.value)
    }

    async fn rename_in(&self, tx: &dyn Transaction, id: Uuid, new_slug: Option<&Slug>, new_name: Option<&str>, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError> {
        let txn = recover_txn(tx)?;

        let Some(model) = project::Entity::find_by_id(id).lock_exclusive().one(txn).await.map_err(map_err)? else {
            return Err(RepositoryError::NotFound);
        };
        let team_id = model.team_id;
        let org_id = model.org_id;

        let Some(team) = team::Entity::find_by_id(team_id).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(missing_ancestor("team", team_id, "project", id));
        };
        let Some(org) = organization::Entity::find_by_id(org_id).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(missing_ancestor("organization", org_id, "project", id));
        };

        let team_status = parse_status(&team.status)?;
        let org_status = parse_status(&org.status)?;
        let project_status = parse_status(&model.status)?;

        // Guard on EFFECTIVE status: own status, team's, or org's archives a rename attempt.
        if NodeStatus::effective(project_status, &[team_status, org_status]) == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }

        // SMA-440 D5: a write that changes nothing stamps nothing. Placed after the archived
        // guard (so a no-op on an archived node still errors) and before the slug-conflict
        // check (a node cannot conflict with the slug it already holds). SMA-606 D2 extends
        // it: `changed: false` also means the caller emits no event and no audit entry.
        let slug_same = new_slug.is_none_or(|s| model.slug == s.as_str());
        let name_same = new_name.is_none_or(|n| model.name == n);
        if slug_same && name_same {
            return Ok(Mutated {
                value: project_view(model_to_project(model)?, team_status, org_status),
                changed: false,
            });
        }

        let mut active = model.into_active_model();
        if let Some(slug) = new_slug {
            active.slug = Set(slug.as_str().to_string());
        }
        if let Some(name) = new_name {
            active.name = Set(name.to_owned());
        }
        active.updated_at = Set(stamp.at);
        active.modified_by = Set(Some(stamp.by.canonical()));
        let updated = active.update(txn).await.map_err(map_err)?;

        Ok(Mutated {
            value: project_view(model_to_project(updated)?, team_status, org_status),
            changed: true,
        })
    }

    async fn set_status(&self, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<NodeView<Project>, RepositoryError> {
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        let out = self.set_status_in(&*tx, id, status, stamp).await?;
        tx.commit().await?;
        self.bump_entity_gen().await;
        Ok(out.value)
    }

    async fn set_status_in(&self, tx: &dyn Transaction, id: Uuid, status: NodeStatus, stamp: &Stamp) -> Result<Mutated<NodeView<Project>>, RepositoryError> {
        let txn = recover_txn(tx)?;

        let Some(model) = project::Entity::find_by_id(id).lock_exclusive().one(txn).await.map_err(map_err)? else {
            return Err(RepositoryError::NotFound);
        };

        // D10: no ancestor guard — setting a project's own status is always permitted.
        let (final_model, changed) = if model.status == status.as_str() {
            // Idempotent: already at the target status — no-op, `updated_at` untouched.
            (model, false)
        } else {
            let mut active = model.into_active_model();
            active.status = Set(status.as_str().to_owned());
            active.updated_at = Set(stamp.at);
            active.modified_by = Set(Some(stamp.by.canonical()));
            (active.update(txn).await.map_err(map_err)?, true)
        };

        // Both ancestors are locked FOR SHARE even though they only feed the returned view:
        // since SMA-606 that view's `effective_status` is emitted on the outbox event and the
        // audit entry, so it must not be computed from a snapshot a concurrent team/org
        // archive/restore can invalidate before this transaction commits (a stale value would
        // then ship as the audit trail's recorded truth, not merely as a stale in-memory return
        // value).
        let Some(team) = team::Entity::find_by_id(final_model.team_id).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(missing_ancestor("team", final_model.team_id, "project", id));
        };
        let Some(org) = organization::Entity::find_by_id(final_model.org_id).lock_shared().one(txn).await.map_err(map_err)? else {
            return Err(missing_ancestor("organization", final_model.org_id, "project", id));
        };
        let team_status = parse_status(&team.status)?;
        let org_status = parse_status(&org.status)?;

        Ok(Mutated {
            value: project_view(model_to_project(final_model)?, team_status, org_status),
            changed,
        })
    }
}
