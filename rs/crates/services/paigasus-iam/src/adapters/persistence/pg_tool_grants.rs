// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `ToolGrantRepository` (SMA-917). It stores the tool grants of an organization
//! in the tables of migration m0021 (spec sections 5.2, 5.4 and 5.6). The SQL is raw, like
//! `pg_agent_policies.rs`.
//!
//! A writer calls `lock_state_in` first. That makes the `tool_grant_state` row if it is missing
//! and locks it with `SELECT … FOR UPDATE`. A writer that also writes the tenant tool policies
//! locks the `tool_policy_state` row first. No path takes the two locks in the other order.
//!
//! The PRN strings of the model come from `TeamId::from_parts`, `ProjectId::from_parts` and
//! `TenancyNodeRef::canonical`. The key ids come from `ApiKeyId`'s `Display`, the simple hex
//! form. These are the functions that fill `Credential::ApiKey { key_id, scope_prn }` for the
//! introspection of an API key. The gateway reads `context.request.scope` and
//! `context.request.key` from that answer.

use super::map_err;
use super::pg_tool_policies::model_to_tool;
use super::uow::recover_txn;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam_core::tool_grant::{
    GrantKey, GrantLevel, GrantModel, GrantOrigin, KeyRuleInput, ProjectRuleInput, ResolvedSubject, StoredGrant, SubjectKind, SubjectRef, TeamRuleInput, ToolGrantRepository, ToolGrantSetVersion,
    ToolGrantState, VERSION_PART_LIMIT,
};
use paigasus_iam_core::tool_policy::ToolEntry;
use paigasus_iam_core::{ApiKeyId, ConflictKind, NodeStatus, OrganizationId, ProjectId, RepositoryError, TeamId, TenancyNodeRef, Transaction};
use paigasus_kernel::Prn;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, SqlErr, Statement};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::entities::tool_catalog_entry as catalog;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgToolGrants {
    db: DatabaseConnection,
}

impl PgToolGrants {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgToolGrants { db }
    }
}

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("tool grant storage: {what}"))))
}

fn to_i64(v: u64) -> Result<i64, RepositoryError> {
    i64::try_from(v).map_err(|_| corrupt("a counter does not fit in a BIGINT"))
}

fn from_i64(v: i64) -> Result<u64, RepositoryError> {
    u64::try_from(v).map_err(|_| corrupt("a stored counter is negative"))
}

fn stmt(sql: &str, values: impl IntoIterator<Item = sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, sql, values)
}

fn get<T: sea_orm::TryGetable>(row: &QueryResult, col: &str) -> Result<T, RepositoryError> {
    row.try_get("", col).map_err(map_err)
}

fn state_from_row(row: &QueryResult) -> Result<ToolGrantState, RepositoryError> {
    Ok(ToolGrantState {
        live_version: from_i64(get(row, "live_version")?)?,
        next_revision: from_i64(get(row, "next_revision")?)?,
        generator_revision: u32::try_from(get::<i32>(row, "generator_revision")?).map_err(|_| corrupt("a stored generator revision is negative"))?,
    })
}

fn set_key(org: Uuid) -> String {
    format!("tenant:{org}")
}

fn version_from_row(org: Uuid, row: &QueryResult) -> Result<ToolGrantSetVersion, RepositoryError> {
    let origin: String = get(row, "origin")?;
    Ok(ToolGrantSetVersion {
        org,
        version: from_i64(get(row, "version")?)?,
        cedar: get(row, "cedar")?,
        origin: GrantOrigin::parse(&origin).ok_or_else(|| corrupt("a version row has an unknown origin"))?,
        created_by: get(row, "created_by")?,
        created_at: get::<DateTime<Utc>>(row, "created_at")?,
    })
}

/// One statement reads the row and its names, so the names always belong to the revision.
async fn read_grant<C: ConnectionTrait>(conn: &C, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError> {
    let Some(row) = conn
        .query_one_raw(stmt(
            "SELECT g.revision, g.set_by, g.set_at_level, g.catalog_revision, g.updated_at, \
             ARRAY(SELECT e.name_key FROM tool_grant_entry e WHERE e.org_id = g.org_id AND e.subject_kind = g.subject_kind AND e.subject_id = g.subject_id) AS names \
             FROM tool_grant g WHERE g.org_id = $1 AND g.subject_kind = $2 AND g.subject_id = $3",
            [key.org.into(), key.kind.as_str().into(), key.id.into()],
        ))
        .await
        .map_err(map_err)?
    else {
        return Ok(None);
    };
    let level: String = get(&row, "set_at_level")?;
    Ok(Some(StoredGrant {
        key: *key,
        names: get::<Vec<String>>(&row, "names")?.into_iter().collect(),
        revision: from_i64(get(&row, "revision")?)?,
        set_by: get(&row, "set_by")?,
        set_at_level: GrantLevel::parse(&level).ok_or_else(|| corrupt("a grant row has an unknown level"))?,
        catalog_revision: from_i64(get(&row, "catalog_revision")?)?,
        updated_at: get(&row, "updated_at")?,
    }))
}

/// The names of every grant of an org, by subject.
async fn read_entries<C: ConnectionTrait>(conn: &C, org: Uuid) -> Result<BTreeMap<(String, Uuid), BTreeSet<String>>, RepositoryError> {
    // The grant rows come first, so a grant with no entry still appears (an empty grant).
    let mut out: BTreeMap<(String, Uuid), BTreeSet<String>> = BTreeMap::new();
    for row in conn
        .query_all_raw(stmt("SELECT subject_kind, subject_id FROM tool_grant WHERE org_id = $1", [org.into()]))
        .await
        .map_err(map_err)?
    {
        out.entry((get(&row, "subject_kind")?, get(&row, "subject_id")?)).or_default();
    }
    for row in conn
        .query_all_raw(stmt("SELECT subject_kind, subject_id, name_key FROM tool_grant_entry WHERE org_id = $1", [org.into()]))
        .await
        .map_err(map_err)?
    {
        out.entry((get(&row, "subject_kind")?, get(&row, "subject_id")?)).or_default().insert(get(&row, "name_key")?);
    }
    Ok(out)
}

fn node_status(raw: &str) -> Result<NodeStatus, RepositoryError> {
    NodeStatus::parse(raw).ok_or_else(|| corrupt("a node has an unknown status"))
}

/// A team row: its organization and its status.
async fn team_row<C: ConnectionTrait>(conn: &C, id: Uuid) -> Result<Option<(Uuid, NodeStatus)>, RepositoryError> {
    let row = conn.query_one_raw(stmt(r#"SELECT org_id, status FROM "team" WHERE id = $1"#, [id.into()])).await.map_err(map_err)?;
    row.map(|r| Ok((get(&r, "org_id")?, node_status(&get::<String>(&r, "status")?)?))).transpose()
}

/// A project row: its organization, its team and its status.
async fn project_row<C: ConnectionTrait>(conn: &C, id: Uuid) -> Result<Option<(Uuid, Uuid, NodeStatus)>, RepositoryError> {
    let row = conn
        .query_one_raw(stmt(r#"SELECT org_id, team_id, status FROM "project" WHERE id = $1"#, [id.into()]))
        .await
        .map_err(map_err)?;
    row.map(|r| Ok((get(&r, "org_id")?, get(&r, "team_id")?, node_status(&get::<String>(&r, "status")?)?))).transpose()
}

async fn org_status<C: ConnectionTrait>(conn: &C, id: Uuid) -> Result<NodeStatus, RepositoryError> {
    let row = conn.query_one_raw(stmt(r#"SELECT status FROM "organization" WHERE id = $1"#, [id.into()])).await.map_err(map_err)?;
    node_status(&get::<String>(&row.ok_or_else(|| corrupt("an organization row is missing"))?, "status")?)
}

fn archived(own: NodeStatus, ancestors: &[NodeStatus]) -> bool {
    NodeStatus::effective(own, ancestors) == NodeStatus::Archived
}

fn node_key(org: Uuid, kind: SubjectKind, id: Uuid) -> GrantKey {
    GrantKey { org, kind, id }
}

async fn resolve_node<C: ConnectionTrait>(conn: &C, prn: &Prn) -> Result<Option<ResolvedSubject>, RepositoryError> {
    let Ok(node) = TenancyNodeRef::from_prn(prn.clone()) else {
        return Ok(None);
    };
    match node {
        // An organization has no grant of its own.
        TenancyNodeRef::Organization(_) => Ok(None),
        TenancyNodeRef::Team(t) => {
            let Some((org, status)) = team_row(conn, t.uuid()).await? else {
                return Ok(None);
            };
            // A forged org segment in the PRN gives no subject.
            if org != t.org_uuid() {
                return Ok(None);
            }
            let org_prn = OrganizationId::from_uuid(org).prn().clone();
            let org_state = org_status(conn, org).await?;
            Ok(Some(ResolvedSubject {
                key: node_key(org, SubjectKind::Team, t.uuid()),
                own_prn: TeamId::from_parts(org, t.uuid()).prn().clone(),
                parent_prn: org_prn.clone(),
                org_prn,
                team_prn: None,
                ancestors: vec![],
                archived: archived(status, &[org_state]),
                parent_archived: archived(org_state, &[]),
                revoked: false,
            }))
        }
        TenancyNodeRef::Project(p) => {
            let Some((org, team, status)) = project_row(conn, p.uuid()).await? else {
                return Ok(None);
            };
            if org != p.org_uuid() {
                return Ok(None);
            }
            let (_, team_status) = team_row(conn, team).await?.ok_or_else(|| corrupt("a project has no team row"))?;
            let org_state = org_status(conn, org).await?;
            let team_id = TeamId::from_parts(org, team);
            Ok(Some(ResolvedSubject {
                key: node_key(org, SubjectKind::Project, p.uuid()),
                own_prn: ProjectId::from_parts(org, p.uuid()).prn().clone(),
                parent_prn: team_id.prn().clone(),
                org_prn: OrganizationId::from_uuid(org).prn().clone(),
                team_prn: Some(team_id.prn().clone()),
                ancestors: vec![node_key(org, SubjectKind::Team, team)],
                archived: archived(status, &[team_status, org_state]),
                parent_archived: archived(team_status, &[org_state]),
                revoked: false,
            }))
        }
    }
}

async fn resolve_key<C: ConnectionTrait>(conn: &C, id: ApiKeyId) -> Result<Option<ResolvedSubject>, RepositoryError> {
    let Some(row) = conn
        .query_one_raw(stmt("SELECT status, scope_org_id, scope_team_id, scope_project_id FROM api_key WHERE id = $1", [id.uuid().into()]))
        .await
        .map_err(map_err)?
    else {
        return Ok(None);
    };
    let revoked = get::<String>(&row, "status")? != "active";
    let (scope_org, scope_team, scope_project): (Option<Uuid>, Option<Uuid>, Option<Uuid>) = (get(&row, "scope_org_id")?, get(&row, "scope_team_id")?, get(&row, "scope_project_id")?);
    let missing = || corrupt("an api key scope node is missing");
    let (org, scope_prn, team, ancestors, archived_state) = if let Some(org) = scope_org {
        let status = org_status(conn, org).await?;
        (org, OrganizationId::from_uuid(org).prn().clone(), None, vec![], archived(status, &[]))
    } else if let Some(team) = scope_team {
        let (org, status) = team_row(conn, team).await?.ok_or_else(missing)?;
        let team_id = TeamId::from_parts(org, team);
        (
            org,
            team_id.prn().clone(),
            Some(team_id.prn().clone()),
            vec![node_key(org, SubjectKind::Team, team)],
            archived(status, &[org_status(conn, org).await?]),
        )
    } else if let Some(project) = scope_project {
        let (org, team, status) = project_row(conn, project).await?.ok_or_else(missing)?;
        let (_, team_status) = team_row(conn, team).await?.ok_or_else(missing)?;
        let team_id = TeamId::from_parts(org, team);
        (
            org,
            ProjectId::from_parts(org, project).prn().clone(),
            Some(team_id.prn().clone()),
            vec![node_key(org, SubjectKind::Project, project), node_key(org, SubjectKind::Team, team)],
            archived(status, &[team_status, org_status(conn, org).await?]),
        )
    } else {
        return Err(corrupt("an api key has no scope column"));
    };
    Ok(Some(ResolvedSubject {
        key: node_key(org, SubjectKind::Key, id.uuid()),
        own_prn: scope_prn.clone(),
        parent_prn: scope_prn,
        org_prn: OrganizationId::from_uuid(org).prn().clone(),
        team_prn: team,
        ancestors,
        archived: archived_state,
        parent_archived: archived_state,
        revoked,
    }))
}

async fn resolve<C: ConnectionTrait>(conn: &C, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError> {
    match subject {
        SubjectRef::Node(prn) => resolve_node(conn, prn).await,
        SubjectRef::Key(id) => resolve_key(conn, *id).await,
    }
}

async fn read_live<C: ConnectionTrait>(conn: &C, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError> {
    let row = conn
        .query_one_raw(stmt(
            "SELECT v.version, v.cedar, v.origin, v.created_by, v.created_at FROM tool_grant_set_version v \
             JOIN tool_grant_state s ON s.org_id = v.org_id AND s.live_version = v.version WHERE v.org_id = $1",
            [org.into()],
        ))
        .await
        .map_err(map_err)?;
    row.map(|r| version_from_row(org, &r)).transpose()
}

async fn read_model<C: ConnectionTrait>(conn: &C, org: Uuid) -> Result<GrantModel, RepositoryError> {
    let entries = read_entries(conn, org).await?;
    let mut model = GrantModel::default();
    // Every project of every granted team, archived projects included: the scope check of the
    // team rule is an exact match.
    let mut projects_of: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    for row in conn
        .query_all_raw(stmt(
            r#"SELECT p.id, p.team_id FROM "project" p WHERE p.org_id = $1 AND p.team_id IN (SELECT subject_id FROM tool_grant WHERE org_id = $1 AND subject_kind = 'team') ORDER BY p.id"#,
            [org.into()],
        ))
        .await
        .map_err(map_err)?
    {
        projects_of.entry(get(&row, "team_id")?).or_default().push(ProjectId::from_parts(org, get(&row, "id")?).canonical());
    }
    let mut revoked: BTreeMap<Uuid, bool> = BTreeMap::new();
    for row in conn
        .query_all_raw(stmt(
            "SELECT k.id, k.status FROM api_key k WHERE k.id IN (SELECT subject_id FROM tool_grant WHERE org_id = $1 AND subject_kind = 'key')",
            [org.into()],
        ))
        .await
        .map_err(map_err)?
    {
        revoked.insert(get(&row, "id")?, get::<String>(&row, "status")? != "active");
    }
    for ((kind, id), names) in entries {
        match SubjectKind::parse(&kind).ok_or_else(|| corrupt("a grant row has an unknown kind"))? {
            SubjectKind::Team => model.teams.push(TeamRuleInput {
                team: id,
                team_prn: TeamId::from_parts(org, id).canonical(),
                project_prns: projects_of.remove(&id).unwrap_or_default(),
                names,
            }),
            SubjectKind::Project => model.projects.push(ProjectRuleInput {
                project: id,
                project_prn: ProjectId::from_parts(org, id).canonical(),
                names,
            }),
            SubjectKind::Key => model.keys.push(KeyRuleInput {
                key_id: ApiKeyId::from_uuid(id).to_string(),
                // A grant whose key row is gone counts as revoked: the generator skips it.
                revoked: revoked.get(&id).copied().unwrap_or(true),
                names,
            }),
        }
    }
    Ok(model)
}

async fn insert_names<C: ConnectionTrait>(conn: &C, sql: &str, org: Uuid, prefix: Option<(&str, Uuid)>, names: &[String], extra: Option<i64>) -> Result<(), RepositoryError> {
    if names.is_empty() {
        return Ok(());
    }
    let mut values: Vec<sea_orm::Value> = vec![org.into()];
    if let Some((kind, id)) = prefix {
        values.push(kind.into());
        values.push(id.into());
    }
    if let Some(n) = extra {
        values.push(n.into());
    }
    values.push(names.to_vec().into());
    conn.execute_raw(stmt(sql, values)).await.map_err(map_err)?;
    Ok(())
}

#[async_trait]
impl ToolGrantRepository for PgToolGrants {
    async fn lock_state_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<ToolGrantState, RepositoryError> {
        let txn = recover_txn(tx)?;
        // A missing organization gives a foreign-key violation, which `map_err` reports as `NotFound`.
        txn.execute_raw(stmt("INSERT INTO tool_grant_state (org_id) VALUES ($1) ON CONFLICT DO NOTHING", [org.into()]))
            .await
            .map_err(map_err)?;
        let row = txn
            .query_one_raw(stmt(
                "SELECT live_version, next_revision, generator_revision FROM tool_grant_state WHERE org_id = $1 FOR UPDATE",
                [org.into()],
            ))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("the state row vanished under its own lock"))?;
        state_from_row(&row)
    }

    async fn state(&self, org: Uuid) -> Result<ToolGrantState, RepositoryError> {
        match self
            .db
            .query_one_raw(stmt("SELECT live_version, next_revision, generator_revision FROM tool_grant_state WHERE org_id = $1", [org.into()]))
            .await
            .map_err(map_err)?
        {
            Some(row) => state_from_row(&row),
            None => Ok(ToolGrantState {
                live_version: 0,
                next_revision: 0,
                generator_revision: 0,
            }),
        }
    }

    async fn grant(&self, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError> {
        read_grant(&self.db, key).await
    }

    async fn grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<Option<StoredGrant>, RepositoryError> {
        read_grant(recover_txn(tx)?, key).await
    }

    async fn take_revision_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError> {
        let row = recover_txn(tx)?
            .query_one_raw(stmt(
                "UPDATE tool_grant_state SET next_revision = next_revision + 1 WHERE org_id = $1 RETURNING next_revision",
                [org.into()],
            ))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("take_revision_in needs the state row; call lock_state_in first"))?;
        from_i64(get(&row, "next_revision")?)
    }

    async fn put_grant_in(&self, tx: &dyn Transaction, grant: &StoredGrant) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let k = &grant.key;
        txn.execute_raw(stmt(
            "INSERT INTO tool_grant (org_id, subject_kind, subject_id, revision, set_by, set_at_level, catalog_revision, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (org_id, subject_kind, subject_id) DO UPDATE SET revision = EXCLUDED.revision, set_by = EXCLUDED.set_by, set_at_level = EXCLUDED.set_at_level, \
             catalog_revision = EXCLUDED.catalog_revision, updated_at = EXCLUDED.updated_at",
            [
                k.org.into(),
                k.kind.as_str().into(),
                k.id.into(),
                to_i64(grant.revision)?.into(),
                grant.set_by.clone().into(),
                grant.set_at_level.as_str().into(),
                to_i64(grant.catalog_revision)?.into(),
                grant.updated_at.into(),
            ],
        ))
        .await
        .map_err(map_err)?;
        txn.execute_raw(stmt(
            "DELETE FROM tool_grant_entry WHERE org_id = $1 AND subject_kind = $2 AND subject_id = $3",
            [k.org.into(), k.kind.as_str().into(), k.id.into()],
        ))
        .await
        .map_err(map_err)?;
        let names: Vec<String> = grant.names.iter().cloned().collect();
        insert_names(
            txn,
            "INSERT INTO tool_grant_entry (org_id, subject_kind, subject_id, name_key) SELECT $1, $2, $3, unnest($4::text[])",
            k.org,
            Some((k.kind.as_str(), k.id)),
            &names,
            None,
        )
        .await
    }

    async fn delete_grant_in(&self, tx: &dyn Transaction, key: &GrantKey) -> Result<bool, RepositoryError> {
        // The entries go with the row (`ON DELETE CASCADE`).
        let done = recover_txn(tx)?
            .execute_raw(stmt(
                "DELETE FROM tool_grant WHERE org_id = $1 AND subject_kind = $2 AND subject_id = $3",
                [key.org.into(), key.kind.as_str().into(), key.id.into()],
            ))
            .await
            .map_err(map_err)?;
        Ok(done.rows_affected() > 0)
    }

    async fn model_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<GrantModel, RepositoryError> {
        read_model(recover_txn(tx)?, org).await
    }

    async fn catalog_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<(Vec<ToolEntry>, u64), RepositoryError> {
        let txn = recover_txn(tx)?;
        // A plain SELECT: it takes no row lock, so the lock order does not change.
        let revision = match txn
            .query_one_raw(stmt("SELECT catalog_revision FROM tool_policy_state WHERE set_key = $1", [set_key(org).into()]))
            .await
            .map_err(map_err)?
        {
            Some(row) => from_i64(get(&row, "catalog_revision")?)?,
            None => 0,
        };
        let rows = catalog::Entity::find()
            .filter(catalog::Column::OrgId.eq(org))
            .order_by_asc(catalog::Column::NameKey)
            .all(txn)
            .await
            .map_err(map_err)?;
        let tools = rows.into_iter().map(|m| model_to_tool(m).map(|t| t.entry)).collect::<Result<Vec<_>, _>>()?;
        Ok((tools, revision))
    }

    async fn tenant_live_version_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<u64, RepositoryError> {
        match recover_txn(tx)?
            .query_one_raw(stmt("SELECT live_version FROM tool_policy_state WHERE set_key = $1", [set_key(org).into()]))
            .await
            .map_err(map_err)?
        {
            Some(row) => from_i64(get(&row, "live_version")?),
            None => Ok(0),
        }
    }

    async fn live(&self, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError> {
        read_live(&self.db, org).await
    }

    async fn live_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<Option<ToolGrantSetVersion>, RepositoryError> {
        read_live(recover_txn(tx)?, org).await
    }

    async fn version(&self, org: Uuid, version: u64) -> Result<Option<ToolGrantSetVersion>, RepositoryError> {
        let row = self
            .db
            .query_one_raw(stmt(
                "SELECT version, cedar, origin, created_by, created_at FROM tool_grant_set_version WHERE org_id = $1 AND version = $2",
                [org.into(), to_i64(version)?.into()],
            ))
            .await
            .map_err(map_err)?;
        row.map(|r| version_from_row(org, &r)).transpose()
    }

    async fn insert_live_version_in(&self, tx: &dyn Transaction, v: &ToolGrantSetVersion) -> Result<(), RepositoryError> {
        if v.version >= VERSION_PART_LIMIT {
            tracing::error!(org = %v.org, version = v.version, "tool grants: the grants version reached the limit of 2^32 and was refused");
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        let txn = recover_txn(tx)?;
        let version = to_i64(v.version)?;
        // Compare-and-set on the state row, before any other write. The caller must still hold
        // the row lock from `lock_state_in`. A stale writer, a skipped version and a missing
        // state row all change no row and give the version conflict.
        let swapped = txn
            .execute_raw(stmt(
                "UPDATE tool_grant_state SET live_version = $2 WHERE org_id = $1 AND live_version = $2 - 1",
                [v.org.into(), version.into()],
            ))
            .await
            .map_err(map_err)?;
        if swapped.rows_affected() == 0 {
            return Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion));
        }
        let inserted = txn
            .execute_raw(stmt(
                "INSERT INTO tool_grant_set_version (org_id, version, cedar, bytes, origin, created_at, created_by) VALUES ($1, $2, $3, $4, $5, $6, $7)",
                [
                    v.org.into(),
                    version.into(),
                    v.cedar.clone().into(),
                    i32::try_from(v.cedar.len()).map_err(|_| corrupt("the cedar text does not fit in an INTEGER byte count"))?.into(),
                    v.origin.as_str().into(),
                    v.created_at.into(),
                    v.created_by.clone().into(),
                ],
            ))
            .await;
        match inserted {
            Ok(_) => Ok(()),
            Err(e) if matches!(e.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => Err(RepositoryError::Conflict(ConflictKind::ToolPolicyVersion)),
            Err(e) => Err(map_err(e)),
        }
    }

    async fn set_generation_in(&self, tx: &dyn Transaction, org: Uuid, generator_revision: u32) -> Result<(), RepositoryError> {
        let done = recover_txn(tx)?
            .execute_raw(stmt(
                "UPDATE tool_grant_state SET generator_revision = $2 WHERE org_id = $1",
                [
                    org.into(),
                    i32::try_from(generator_revision).map_err(|_| corrupt("the generator revision does not fit in an INTEGER"))?.into(),
                ],
            ))
            .await
            .map_err(map_err)?;
        if done.rows_affected() == 0 {
            return Err(corrupt("set_generation_in needs the state row; call lock_state_in first"));
        }
        Ok(())
    }

    async fn orgs_with_generator_other_than(&self, generator_revision: u32) -> Result<Vec<Uuid>, RepositoryError> {
        let rows = self
            .db
            .query_all_raw(stmt(
                "SELECT org_id FROM tool_grant_state WHERE generator_revision <> $1 ORDER BY org_id",
                [i32::try_from(generator_revision).map_err(|_| corrupt("the generator revision does not fit in an INTEGER"))?.into()],
            ))
            .await
            .map_err(map_err)?;
        rows.iter().map(|r| get(r, "org_id")).collect()
    }

    async fn resolve_subject(&self, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError> {
        resolve(&self.db, subject).await
    }

    async fn resolve_subject_in(&self, tx: &dyn Transaction, subject: &SubjectRef) -> Result<Option<ResolvedSubject>, RepositoryError> {
        resolve(recover_txn(tx)?, subject).await
    }

    async fn record_first_seen_in(&self, tx: &dyn Transaction, org: Uuid, names: &[String], catalog_revision: u64) -> Result<(), RepositoryError> {
        insert_names(
            recover_txn(tx)?,
            "INSERT INTO tool_catalog_first_seen (org_id, catalog_revision, name_key) SELECT $1, $2, unnest($3::text[]) ON CONFLICT DO NOTHING",
            org,
            None,
            names,
            Some(to_i64(catalog_revision)?),
        )
        .await
    }

    async fn first_seen(&self, org: Uuid) -> Result<BTreeMap<String, u64>, RepositoryError> {
        let rows = self
            .db
            .query_all_raw(stmt("SELECT name_key, catalog_revision FROM tool_catalog_first_seen WHERE org_id = $1", [org.into()]))
            .await
            .map_err(map_err)?;
        rows.iter().map(|r| Ok((get::<String>(r, "name_key")?, from_i64(get(r, "catalog_revision")?)?))).collect()
    }
}
