// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `MembershipRepository` (SeaORM). The most safety-critical persistence
//! adapter in the tenancy slice: `attach` runs every guard (principal exists, node exists,
//! prn byte-match, effective status, org-membership invariant, duplicate) inside one
//! transaction with row locks (D8, port doc contract), so a concurrent archive/detach can
//! never race past them. `detach` cascades an org membership's removal onto the same
//! principal's team/project memberships in that org (rule 5), also in one transaction.
//!
//! **Listing guards (SMA-649).** `MembershipListQuery::list` is the wire listing. It
//! confirms the supplied PRN against the stored row on both axes before any row is read:
//! `node_list_sql` for a node, `principal_list_uuid` for a principal (`NotFound` if absent,
//! `PrnMismatch` on a difference). `MembershipRepository::list_by_principal_uuid_trusted`
//! filters on a bare uuid and confirms no PRN. It is for trusted callers only: the caller holds
//! a `PrincipalId` that the server resolved, or the caller confirmed the supplied PRN against
//! the stored principal before the call.

use super::entities::{membership, organization, principal, project, team};
use super::map_err;
use super::uow::{SeaOrmTransaction, recover_txn};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam_core::{
    Membership, MembershipAxis, MembershipListQuery, MembershipRecord, MembershipRepository, NodeStatus, PreconditionKind, PrincipalId, PrincipalKind, RepositoryError, Stamp, TenancyNodeRef,
    Transaction,
};
use paigasus_kernel::Prn;
use sea_orm::{ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Set, Statement, TransactionTrait};
use uuid::Uuid;

// `Clone` lets the composition root (`http::AppState::new`) hold a repo handle inside a
// `#[derive(Clone)] MembershipService` — cheap, `DatabaseConnection` clones an `Arc`-backed
// pool handle, not a connection.
#[derive(Clone)]
pub struct PgMembershipRepository {
    db: DatabaseConnection,
}

impl PgMembershipRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgMembershipRepository { db }
    }
}

/// Parses a stored `status` column value — shared across org/team/project ancestor lookups
/// (mirrors `pg_teams.rs`/`pg_projects.rs`'s helper of the same name): a corrupt value is a
/// `Backend` error, never a silent default.
fn parse_status(raw: &str) -> Result<NodeStatus, RepositoryError> {
    NodeStatus::parse(raw).ok_or_else(|| RepositoryError::Backend(Box::new(std::io::Error::other(format!("bad node status: {raw}")))))
}

/// A missing ancestor row for an existing child is a data-integrity break (the FK should
/// prevent it) — surfaced as `Backend`, never as a silent `NotFound` on the child's own read.
fn missing_ancestor(kind: &str, ancestor_id: Uuid, child_kind: &str, child_id: Uuid) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("{kind} {ancestor_id} missing for {child_kind} {child_id}"))))
}

/// Same shape as `pg_organizations.rs`/`pg_teams.rs`/`pg_projects.rs`'s helper of the same
/// name: a malformed stored prn is dropped to `None` rather than failing the read, since a
/// bad `created_by` must never make an otherwise-valid membership unreadable.
fn model_to_actor(raw: Option<String>) -> Option<PrincipalId> {
    raw.and_then(|s| Prn::parse(&s).ok()).map(PrincipalId::from_prn)
}

/// Row shape shared by every raw-SQL membership listing (`find`,
/// `list_by_principal_uuid_trusted` and `MembershipListQuery::list`): each variant of the union
/// joins `membership` to its own target's table for that node's prn (D5: memberships carry no
/// prn of their own, only the FK uuid).
#[derive(Debug, Clone, FromQueryResult)]
struct MembershipRow {
    id: Uuid,
    principal_prn: String,
    node_prn: String,
    created_at: DateTime<Utc>,
    created_by: Option<String>,
}

impl From<MembershipRow> for MembershipRecord {
    fn from(row: MembershipRow) -> Self {
        MembershipRecord {
            id: row.id,
            principal_prn: row.principal_prn,
            node_prn: row.node_prn,
            created_at: row.created_at,
            created_by: model_to_actor(row.created_by),
        }
    }
}

/// `find`'s UNION-ALL shape (binding SQL), filtered by `m.id = $1`: at most one row can match
/// since `membership.id` is the primary key.
const FIND_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, o.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "organization" o ON o.id = m.org_id
 WHERE m.id = $1
UNION ALL
SELECT m.id, pr.prn, t.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "team" t ON t.id = m.team_id
 WHERE m.id = $1
UNION ALL
SELECT m.id, pr.prn, pj.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "project" pj ON pj.id = m.project_id
 WHERE m.id = $1"#;

/// The UNION-ALL shape of the principal axis, shared by `list_by_principal_uuid_trusted` and
/// the principal arm of `MembershipListQuery::list` (binding SQL), `ORDER BY created_at, id`
/// (rule 9) with `LIMIT`/`OFFSET` bind params. `$4` is the SMA-676 kind filter; NULL = any kind.
const LIST_BY_PRINCIPAL_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, o.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "organization" o ON o.id = m.org_id
 WHERE m.principal_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
UNION ALL
SELECT m.id, pr.prn, t.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "team" t ON t.id = m.team_id
 WHERE m.principal_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
UNION ALL
SELECT m.id, pr.prn, pj.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "project" pj ON pj.id = m.project_id
 WHERE m.principal_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
ORDER BY created_at, id LIMIT $2 OFFSET $3"#;

/// `MembershipListQuery::list`'s node-axis single-target-table shape (no UNION needed — the
/// node kind is already known from the resolved ref), same ordering/pagination as
/// `list_by_principal_uuid_trusted`. `$4` is the SMA-676 kind filter; NULL = any kind.
const LIST_BY_ORG_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, o.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "organization" o ON o.id = m.org_id
 WHERE m.org_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
 ORDER BY m.created_at, m.id LIMIT $2 OFFSET $3"#;

const LIST_BY_TEAM_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, t.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "team" t ON t.id = m.team_id
 WHERE m.team_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
 ORDER BY m.created_at, m.id LIMIT $2 OFFSET $3"#;

const LIST_BY_PROJECT_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, pj.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "project" pj ON pj.id = m.project_id
 WHERE m.project_id = $1 AND ($4::text IS NULL OR pr.kind = $4)
 ORDER BY m.created_at, m.id LIMIT $2 OFFSET $3"#;

/// `detach`'s cascade delete (binding SQL): removing an org membership also removes that
/// principal's team/project memberships scoped to that org (rule 5), in the same transaction
/// as the org row's own delete. NULL `team_id`/`project_id` columns (every non-matching row)
/// never satisfy `IN (...)`, so this can never touch the org row itself.
const DETACH_CASCADE_SQL: &str = r#"DELETE FROM "membership" m
 WHERE m.principal_id = $1
   AND (m.team_id    IN (SELECT id FROM "team"    WHERE org_id = $2)
     OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $2))"#;

/// SMA-606 D6 step 1: locks every row `detach_in` is about to delete, before the projection
/// reads them. `lock_exclusive()` on the target row alone is NOT enough — a concurrent
/// transaction detaching one of the CASCADE rows (its own target, a different row) is not
/// blocked by it, so under READ COMMITTED the projection would see a row that the later
/// DELETE then re-evaluates away, and the trail would report a detach this call never
/// performed. Single table, no UNION, so `FOR UPDATE` is legal here where it is not on
/// `DETACH_PROJECT_SQL` below.
///
/// `$2` is `model.org_id`, an `Option<Uuid>`: for a team or project detach it binds NULL,
/// `org_id = NULL` is never true, and only the `m.id = $3` term matches. That is correct, but
/// it is correct by arithmetic rather than by construction — do not "simplify" the OR away.
const DETACH_LOCK_SQL: &str = r#"SELECT m.id FROM "membership" m
 WHERE m.id = $3
    OR (m.principal_id = $1
        AND (m.team_id    IN (SELECT id FROM "team"    WHERE org_id = $2)
          OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $2)))
 FOR UPDATE"#;

/// SMA-606 D6 step 2: the same row set, projected through `LIST_BY_PRINCIPAL_SQL`'s PRN joins
/// so it fills `MembershipRow` by the mapping every read path already uses. Reusing that
/// projection is the point — a sixth hand-written projection is the hazard SMA-440 D2
/// documents across the existing five, where a statement omitting a column compiles and goes
/// wrong on one path only.
///
/// The `OR` disjunct is neutralised per arm only by the INNER joins: a project row has
/// `team_id IS NULL`, so the team arm's `JOIN "team" t ON t.id = m.team_id` drops it. Correct,
/// but it breaks silently if any arm is ever changed to a LEFT JOIN.
const DETACH_PROJECT_SQL: &str = r#"
SELECT m.id, pr.prn AS principal_prn, o.prn AS node_prn, m.created_at, m.created_by
  FROM "membership" m JOIN "principal" pr ON pr.id = m.principal_id
  JOIN "organization" o ON o.id = m.org_id
 WHERE m.id = $3
    OR (m.principal_id = $1
        AND (m.team_id    IN (SELECT id FROM "team"    WHERE org_id = $2)
          OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $2)))
UNION ALL
SELECT m.id, pr.prn, t.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "team" t ON t.id = m.team_id
 WHERE m.id = $3
    OR (m.principal_id = $1
        AND (m.team_id    IN (SELECT id FROM "team"    WHERE org_id = $2)
          OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $2)))
UNION ALL
SELECT m.id, pr.prn, pj.prn, m.created_at, m.created_by FROM "membership" m
  JOIN "principal" pr ON pr.id = m.principal_id JOIN "project" pj ON pj.id = m.project_id
 WHERE m.id = $3
    OR (m.principal_id = $1
        AND (m.team_id    IN (SELECT id FROM "team"    WHERE org_id = $2)
          OR m.project_id IN (SELECT id FROM "project" WHERE org_id = $2)))
ORDER BY created_at, id"#;

#[async_trait]
impl MembershipRepository for PgMembershipRepository {
    async fn attach(&self, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        // SMA-606 D1: a thin one-shot-UoW wrapper over `attach_in`, mirroring
        // `PgOrganizationRepository::create`/`rename`. There is exactly ONE body —
        // `PgMembershipRepository` has no `gens` field and has never bumped one (`detach_in`'s
        // own doc comment states why), so this wrapper has no post-commit step beyond `commit`.
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        let out = self.attach_in(&*tx, membership, stamp).await?;
        tx.commit().await?;
        Ok(out)
    }

    async fn attach_in(&self, tx: &dyn Transaction, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
        let txn = recover_txn(tx)?;
        let principal_uuid = membership.principal_id.uuid();

        // 1. Principal exists (no lock — principals aren't archived in M1; the FK backstops
        // referential integrity), and the caller's prn byte-matches the stored one.
        let Some(principal_model) = principal::Entity::find_by_id(principal_uuid).one(txn).await.map_err(map_err)? else {
            return Err(RepositoryError::NotFound);
        };
        if principal_model.prn != membership.principal_id.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }
        let principal_prn = principal_model.prn;

        // 2 & 3. Node row (`lock_shared`) exists and byte-matches (the forged-org-slot
        // defense: org always comes from the persisted row, never the caller's prn); its
        // ancestors (`lock_shared`) fold into the effective status (D1/D10). `parent_org` is
        // `Some` for team/project targets — step 4's org-membership invariant is scoped to it.
        let (node_prn, effective_status, parent_org) = match &membership.node {
            TenancyNodeRef::Organization(node_id) => {
                let Some(org) = organization::Entity::find_by_id(node_id.uuid()).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(RepositoryError::NotFound);
                };
                if org.prn != membership.node.canonical() {
                    return Err(RepositoryError::PrnMismatch);
                }
                let status = parse_status(&org.status)?;
                (org.prn, NodeStatus::effective(status, &[]), None)
            }
            TenancyNodeRef::Team(node_id) => {
                let Some(team_model) = team::Entity::find_by_id(node_id.uuid()).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(RepositoryError::NotFound);
                };
                if team_model.prn != membership.node.canonical() {
                    return Err(RepositoryError::PrnMismatch);
                }
                let Some(org) = organization::Entity::find_by_id(team_model.org_id).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(missing_ancestor("organization", team_model.org_id, "team", team_model.id));
                };
                let team_status = parse_status(&team_model.status)?;
                let org_status = parse_status(&org.status)?;
                (team_model.prn, NodeStatus::effective(team_status, &[org_status]), Some(team_model.org_id))
            }
            TenancyNodeRef::Project(node_id) => {
                let Some(project_model) = project::Entity::find_by_id(node_id.uuid()).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(RepositoryError::NotFound);
                };
                if project_model.prn != membership.node.canonical() {
                    return Err(RepositoryError::PrnMismatch);
                }
                let Some(team_model) = team::Entity::find_by_id(project_model.team_id).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(missing_ancestor("team", project_model.team_id, "project", project_model.id));
                };
                let Some(org) = organization::Entity::find_by_id(project_model.org_id).lock_shared().one(txn).await.map_err(map_err)? else {
                    return Err(missing_ancestor("organization", project_model.org_id, "project", project_model.id));
                };
                let project_status = parse_status(&project_model.status)?;
                let team_status = parse_status(&team_model.status)?;
                let org_status = parse_status(&org.status)?;
                (project_model.prn, NodeStatus::effective(project_status, &[team_status, org_status]), Some(project_model.org_id))
            }
        };

        if effective_status == NodeStatus::Archived {
            return Err(RepositoryError::Precondition(PreconditionKind::NodeArchived));
        }

        // 4. Team/project targets require an existing org membership for the node's
        // PERSISTED org, locked so a concurrent detach can't race this check.
        if let Some(org_uuid) = parent_org {
            let has_org_membership = membership::Entity::find()
                .filter(membership::Column::PrincipalId.eq(principal_uuid))
                .filter(membership::Column::OrgId.eq(org_uuid))
                .lock_shared()
                .one(txn)
                .await
                .map_err(map_err)?
                .is_some();
            if !has_org_membership {
                return Err(RepositoryError::Precondition(PreconditionKind::MissingOrgMembership));
            }
        }

        // 5. Insert exactly one target column; a `uq_membership_*` violation maps to
        // `Conflict(DuplicateMembership)` (mod.rs's `conflict_kind`).
        let (org_id, team_id, project_id) = match &membership.node {
            TenancyNodeRef::Organization(id) => (Some(id.uuid()), None, None),
            TenancyNodeRef::Team(id) => (None, Some(id.uuid()), None),
            TenancyNodeRef::Project(id) => (None, None, Some(id.uuid())),
        };
        let active = membership::ActiveModel {
            id: Set(membership.id),
            principal_id: Set(principal_uuid),
            org_id: Set(org_id),
            team_id: Set(team_id),
            project_id: Set(project_id),
            created_at: Set(membership.created_at),
            created_by: Set(Some(stamp.by.canonical())),
        };
        active.insert(txn).await.map_err(map_err)?;

        Ok(MembershipRecord {
            id: membership.id,
            principal_prn,
            node_prn,
            created_at: membership.created_at,
            created_by: Some(stamp.by.clone()),
        })
    }

    async fn find(&self, id: Uuid) -> Result<Option<MembershipRecord>, RepositoryError> {
        let stmt = Statement::from_sql_and_values(DbBackend::Postgres, FIND_SQL, [id.into()]);
        let row = MembershipRow::find_by_statement(stmt).one(&self.db).await.map_err(map_err)?;
        Ok(row.map(MembershipRecord::from))
    }

    async fn detach(&self, id: Uuid) -> Result<(), RepositoryError> {
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        self.detach_in(&*tx, id).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn detach_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let txn = recover_txn(tx)?;

        let Some(model) = membership::Entity::find_by_id(id).lock_exclusive().one(txn).await.map_err(map_err)? else {
            return Err(RepositoryError::NotFound);
        };

        let principal_id = model.principal_id;
        let org_id = model.org_id;

        // D6 step 1 — lock the whole set, cascade included, before reading it.
        txn.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, DETACH_LOCK_SQL, [principal_id.into(), org_id.into(), id.into()]))
            .await
            .map_err(map_err)?;

        // D6 step 2 — project the locked set into records the service can build entries from.
        let rows = MembershipRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, DETACH_PROJECT_SQL, [principal_id.into(), org_id.into(), id.into()]))
            .all(txn)
            .await
            .map_err(map_err)?;
        let deleted: Vec<MembershipRecord> = rows.into_iter().map(MembershipRecord::from).collect();

        // D6 step 3 — the delete, unchanged from before SMA-606. An org membership cascades
        // onto the same principal's team/project memberships in that org (rule 5) before the
        // org row itself is deleted below.
        if let Some(org_id) = org_id {
            let stmt = Statement::from_sql_and_values(DbBackend::Postgres, DETACH_CASCADE_SQL, [principal_id.into(), org_id.into()]);
            txn.execute_raw(stmt).await.map_err(map_err)?;
        }
        membership::Entity::delete_by_id(id).exec(txn).await.map_err(map_err)?;

        Ok(deleted)
    }

    async fn list_by_principal_uuid_trusted(&self, principal: Uuid, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        self.list_rows(LIST_BY_PRINCIPAL_SQL, principal, None, limit, offset).await
    }
}

impl PgMembershipRepository {
    /// Resolves `node` by uuid with no lock (a plain listing, not a guarded mutation) and
    /// applies the NotFound/PrnMismatch guard; returns the list SQL for that node's kind.
    async fn node_list_sql(&self, node: &TenancyNodeRef) -> Result<(&'static str, Uuid), RepositoryError> {
        let (stored, sql, uuid) = match node {
            TenancyNodeRef::Organization(id) => (
                organization::Entity::find_by_id(id.uuid()).one(&self.db).await.map_err(map_err)?.map(|m| m.prn),
                LIST_BY_ORG_SQL,
                id.uuid(),
            ),
            TenancyNodeRef::Team(id) => (team::Entity::find_by_id(id.uuid()).one(&self.db).await.map_err(map_err)?.map(|m| m.prn), LIST_BY_TEAM_SQL, id.uuid()),
            TenancyNodeRef::Project(id) => (
                project::Entity::find_by_id(id.uuid()).one(&self.db).await.map_err(map_err)?.map(|m| m.prn),
                LIST_BY_PROJECT_SQL,
                id.uuid(),
            ),
        };
        let stored = stored.ok_or(RepositoryError::NotFound)?;
        if stored != node.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }
        Ok((sql, uuid))
    }

    /// SMA-649: the principal twin of [`Self::node_list_sql`]. Loads the principal by uuid with
    /// no lock (a plain listing, not a guarded mutation), answers `NotFound` when it is absent
    /// and `PrnMismatch` when the stored `prn` differs from the canonical form of the supplied
    /// PRN (a forged region or organization slot). Returns the uuid to bind as `$1`. No log
    /// line, the same as the node guard (spec Q2).
    async fn principal_list_uuid(&self, principal: &PrincipalId) -> Result<Uuid, RepositoryError> {
        let stored = principal::Entity::find_by_id(principal.uuid()).one(&self.db).await.map_err(map_err)?.ok_or(RepositoryError::NotFound)?;
        if stored.prn != principal.canonical() {
            return Err(RepositoryError::PrnMismatch);
        }
        Ok(stored.id)
    }

    /// Runs one of the four list SQLs. `kind` binds `$4`; `None` = any kind.
    async fn list_rows(&self, sql: &str, id: Uuid, kind: Option<PrincipalKind>, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        let kind: Option<String> = kind.map(|k| k.as_str().to_owned());
        let stmt = Statement::from_sql_and_values(DbBackend::Postgres, sql, [id.into(), limit.into(), offset.into(), kind.into()]);
        let rows = MembershipRow::find_by_statement(stmt).all(&self.db).await.map_err(map_err)?;
        Ok(rows.into_iter().map(MembershipRecord::from).collect())
    }
}

/// SMA-676 D8, SMA-649: the same four statements, with `$4` bound to the kind (NULL = any
/// kind). Both arms run their guard first: `principal_list_uuid` for a principal,
/// `node_list_sql` for a node.
#[async_trait]
impl MembershipListQuery for PgMembershipRepository {
    async fn list(&self, axis: &MembershipAxis, kind: Option<PrincipalKind>, limit: u64, offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
        match axis {
            MembershipAxis::Principal(principal) => {
                let principal_uuid = self.principal_list_uuid(principal).await?;
                self.list_rows(LIST_BY_PRINCIPAL_SQL, principal_uuid, kind, limit, offset).await
            }
            MembershipAxis::Node(node) => {
                let (sql, node_uuid) = self.node_list_sql(node).await?;
                self.list_rows(sql, node_uuid, kind, limit, offset).await
            }
        }
    }
}
