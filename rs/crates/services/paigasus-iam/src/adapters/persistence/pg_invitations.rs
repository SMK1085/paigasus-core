// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `InvitationStore` (SeaORM and raw SQL). It stores the invitations of
//! people who have no user yet (SMA-930, spec sections 6, 7 and 8.2).
//!
//! The match key is `email_key`, the email in ASCII lower case. The lookup of a user uses
//! `lower(email COLLATE "C")`, the expression of `ix_user_email_lower`. Another expression
//! does not use the index.
//!
//! `lock_email_in` takes the advisory lock with the prefix `invitation:`, as `pg_mcp_servers.rs`
//! does for its own prefix. `CreateInvitation` and the first login take it as the first
//! statement of the transaction, so the two cannot miss each other.
//!
//! No `_in` method makes a statement fail in an expected case, except `insert_in`: its unique
//! index gives `Conflict(InvitationExists)`. A failed statement aborts the transaction, and the
//! callers use no savepoint. So the caller rolls back after that conflict, and it writes nothing
//! more on that transaction.
//!
//! **Lock order of a create.** A create takes the email lock, runs `delete_dead_in`, and only
//! then `purge_in`. `purge_in` skips the rows that another transaction locks. `delete_dead_in`
//! waits for a row. If `purge_in` ran first, two creates could each hold a row that the other's
//! `delete_dead_in` needs, and Postgres would abort one of them. After `purge_in`, a create
//! waits for no invitation row.

use super::entities::invitation as rows;
use super::map_err;
use super::uow::recover_txn;
use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use paigasus_iam_core::{
    Email, INVITATION_RETENTION_DAYS, Invitation, InvitationFailure, InvitationLink, InvitationStore, InvitationView, LinkHash, NodeStatus, PrincipalId, RepositoryError, TenancyNodeRef, Transaction,
};
use paigasus_kernel::Prn;
use sea_orm::{ActiveValue::Set, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult, Statement};
use uuid::Uuid;

/// Cheap to clone: `DatabaseConnection` is an `Arc`-backed pool handle.
#[derive(Clone)]
pub struct PgInvitationStore {
    db: DatabaseConnection,
}

impl PgInvitationStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgInvitationStore { db }
    }
}

/// The one expression that finds a user by `email_key`. It must stay equal to the expression of
/// `ix_user_email_lower`, or Postgres does not use the index. A macro, so that `concat!` can
/// put it into the two constants below.
macro_rules! user_key_expr {
    () => {
        r#"lower(u.email COLLATE "C")"#
    };
}

/// The statement of `user_has_email_in`. A test explains it, to prove that the planner uses
/// `ix_user_email_lower`.
pub const USER_HAS_EMAIL_SQL: &str = concat!(r#"SELECT EXISTS (SELECT 1 FROM "user" u WHERE "#, user_key_expr!(), " = $1) AS present");

/// The join that gives `list` its `user_exists` column. It is correlated with the alias `i` of
/// `invitation`. A `LATERAL` join probes the index once for each listed row. An `EXISTS`
/// sub-select can become a hashed plan that reads every user. A test explains this join.
pub const USER_EXISTS_JOIN_SQL: &str = concat!(r#"LEFT JOIN LATERAL (SELECT 1 AS present FROM "user" u WHERE "#, user_key_expr!(), " = i.email_key LIMIT 1) ux ON true");

fn corrupt(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(format!("invitation storage: {what}"))))
}

fn to_i64(v: u64) -> Result<i64, RepositoryError> {
    i64::try_from(v).map_err(|_| corrupt("a paging value does not fit in a BIGINT"))
}

/// The oldest `expires_at` that a read still returns.
fn retention_cutoff(now: DateTime<Utc>) -> DateTime<Utc> {
    now - TimeDelta::days(INVITATION_RETENTION_DAYS)
}

fn node_columns(node: &TenancyNodeRef) -> (Option<Uuid>, Option<Uuid>, Option<Uuid>) {
    match node {
        TenancyNodeRef::Organization(id) => (Some(id.uuid()), None, None),
        TenancyNodeRef::Team(id) => (None, Some(id.uuid()), None),
        TenancyNodeRef::Project(id) => (None, None, Some(id.uuid())),
    }
}

/// The statement of `is_member` and `is_member_in`: a membership of exactly this node.
fn is_member_sql(node: &TenancyNodeRef) -> String {
    format!("SELECT EXISTS (SELECT 1 FROM membership WHERE principal_id = $1 AND {} = $2) AS present", node_column_name(node))
}

fn node_column_name(node: &TenancyNodeRef) -> &'static str {
    match node {
        TenancyNodeRef::Organization(_) => "org_id",
        TenancyNodeRef::Team(_) => "team_id",
        TenancyNodeRef::Project(_) => "project_id",
    }
}

/// Builds the node ref from the PRN of the node. The table holds only the UUIDs, so every read
/// joins the node tables for the PRN.
fn parse_node(prn: &str) -> Result<TenancyNodeRef, RepositoryError> {
    let prn = Prn::parse(prn).map_err(|_| corrupt("a stored node prn is invalid"))?;
    TenancyNodeRef::from_prn(prn).map_err(|_| corrupt("a stored node prn is not a tenancy node"))
}

/// The columns of `invitation`, with the PRN of its node. Shared by every read.
const SELECT_SQL: &str = r#"SELECT i.id, i.email, i.role_key, i.invited_by, i.created_at, i.expires_at, i.failure, i.link_hash, i.link_created_at,
       COALESCE(o.prn, t.prn, p.prn) AS node_prn"#;

const FROM_SQL: &str = r#"FROM invitation i
  LEFT JOIN "organization" o ON o.id = i.org_id
  LEFT JOIN "team" t ON t.id = i.team_id
  LEFT JOIN "project" p ON p.id = i.project_id"#;

/// The statement of `live` and `live_in`. `lock` adds `FOR UPDATE OF i`, which locks the
/// invitation rows only. The joined node rows stay unlocked.
fn live_sql(lock: bool) -> String {
    let lock = if lock { " FOR UPDATE OF i" } else { "" };
    format!("{SELECT_SQL} {FROM_SQL} WHERE i.email_key = $1 AND i.failure IS NULL AND i.expires_at > $2 ORDER BY i.id{lock}")
}

#[derive(Debug, FromQueryResult)]
struct InvitationRow {
    id: Uuid,
    email: String,
    role_key: String,
    invited_by: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    failure: Option<String>,
    link_hash: Option<Vec<u8>>,
    link_created_at: Option<DateTime<Utc>>,
    node_prn: Option<String>,
}

impl InvitationRow {
    fn into_invitation(self) -> Result<Invitation, RepositoryError> {
        let node = parse_node(&self.node_prn.ok_or_else(|| corrupt("a row has no node"))?)?;
        let failure = match self.failure {
            None => None,
            Some(key) => Some(InvitationFailure::parse(&key).ok_or_else(|| corrupt("a stored failure key is unknown"))?),
        };
        let link = match (self.link_hash, self.link_created_at) {
            (None, None) => None,
            (Some(hash), Some(created_at)) => Some(InvitationLink {
                hash: LinkHash::new(hash),
                created_at,
            }),
            _ => return Err(corrupt("a row holds half a link")),
        };
        let invited_by = Prn::parse(&self.invited_by).map(PrincipalId::from_prn).map_err(|_| corrupt("a stored inviter prn is invalid"))?;
        Ok(Invitation {
            id: self.id,
            email: Email::parse(&self.email).map_err(|_| corrupt("a stored email is invalid"))?,
            node,
            role_key: self.role_key,
            invited_by,
            created_at: self.created_at,
            expires_at: self.expires_at,
            failure,
            link,
        })
    }
}

#[derive(Debug, FromQueryResult)]
struct ViewRow {
    #[sea_orm(nested)]
    row: InvitationRow,
    user_exists: bool,
}

#[async_trait]
impl InvitationStore for PgInvitationStore {
    async fn find(&self, id: Uuid) -> Result<Option<Invitation>, RepositoryError> {
        let sql = format!("{SELECT_SQL} {FROM_SQL} WHERE i.id = $1");
        let row = InvitationRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, [id.into()]))
            .one(&self.db)
            .await
            .map_err(map_err)?;
        row.map(InvitationRow::into_invitation).transpose()
    }

    async fn list(&self, node: &TenancyNodeRef, now: DateTime<Utc>, limit: u64, offset: u64) -> Result<Vec<InvitationView>, RepositoryError> {
        let sql = format!(
            r#"{SELECT_SQL},
       (ux.present IS NOT NULL) AS user_exists
  {FROM_SQL}
  {USER_EXISTS_JOIN_SQL}
 WHERE i.{col} = $1 AND i.expires_at >= $2
 ORDER BY i.created_at, i.id LIMIT $3 OFFSET $4"#,
            col = node_column_name(node)
        );
        let found = ViewRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [node.resource_uuid().into(), retention_cutoff(now).into(), to_i64(limit)?.into(), to_i64(offset)?.into()],
        ))
        .all(&self.db)
        .await
        .map_err(map_err)?;
        found
            .into_iter()
            .map(|v| {
                Ok(InvitationView {
                    invitation: v.row.into_invitation()?,
                    user_exists: v.user_exists,
                })
            })
            .collect()
    }

    async fn live(&self, email_key: &str, now: DateTime<Utc>) -> Result<Vec<Invitation>, RepositoryError> {
        let found = InvitationRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, live_sql(false), [email_key.into(), now.into()]))
            .all(&self.db)
            .await
            .map_err(map_err)?;
        found.into_iter().map(InvitationRow::into_invitation).collect()
    }

    async fn lock_email_in(&self, tx: &dyn Transaction, email_key: &str) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('invitation:' || $1::text, 0))",
            [email_key.into()],
        ))
        .await
        .map_err(map_err)?;
        Ok(())
    }

    async fn live_in(&self, tx: &dyn Transaction, email_key: &str, now: DateTime<Utc>) -> Result<Vec<Invitation>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let found = InvitationRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, live_sql(true), [email_key.into(), now.into()]))
            .all(txn)
            .await
            .map_err(map_err)?;
        found.into_iter().map(InvitationRow::into_invitation).collect()
    }

    async fn user_has_email_in(&self, tx: &dyn Transaction, email_key: &str) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let row = txn
            .query_one_raw(Statement::from_sql_and_values(DbBackend::Postgres, USER_HAS_EMAIL_SQL, [email_key.into()]))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("the user lookup returned no row"))?;
        row.try_get::<bool>("", "present").map_err(map_err)
    }

    async fn lock_node_in(&self, tx: &dyn Transaction, node: &TenancyNodeRef) -> Result<Option<NodeStatus>, RepositoryError> {
        let txn = recover_txn(tx)?;
        // The parents' ids come from an unlocked read. A node never changes its parent, so the
        // locks below take the rows in the order org, team, project, parent first.
        let (org, team, project): (Uuid, Option<Uuid>, Option<Uuid>) = match node {
            TenancyNodeRef::Organization(id) => (id.uuid(), None, None),
            TenancyNodeRef::Team(id) => {
                let Some(row) = txn
                    .query_one_raw(Statement::from_sql_and_values(DbBackend::Postgres, r#"SELECT org_id FROM "team" WHERE id = $1"#, [id.uuid().into()]))
                    .await
                    .map_err(map_err)?
                else {
                    return Ok(None);
                };
                (row.try_get("", "org_id").map_err(map_err)?, Some(id.uuid()), None)
            }
            TenancyNodeRef::Project(id) => {
                let Some(row) = txn
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        r#"SELECT org_id, team_id FROM "project" WHERE id = $1"#,
                        [id.uuid().into()],
                    ))
                    .await
                    .map_err(map_err)?
                else {
                    return Ok(None);
                };
                (row.try_get("", "org_id").map_err(map_err)?, Some(row.try_get("", "team_id").map_err(map_err)?), Some(id.uuid()))
            }
        };
        let mut statuses = Vec::with_capacity(3);
        for (table, id) in [("organization", Some(org)), ("team", team), ("project", project)] {
            let Some(id) = id else { continue };
            let row = txn
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    format!(r#"SELECT status FROM "{table}" WHERE id = $1 FOR SHARE"#),
                    [id.into()],
                ))
                .await
                .map_err(map_err)?;
            let Some(row) = row else { return Ok(None) };
            let raw: String = row.try_get("", "status").map_err(map_err)?;
            statuses.push(NodeStatus::parse(&raw).ok_or_else(|| corrupt("a stored node status is unknown"))?);
        }
        // The last status is the node's own, the earlier ones are its ancestors.
        let own = statuses.pop().ok_or_else(|| corrupt("no node status was read"))?;
        Ok(Some(NodeStatus::effective(own, &statuses)))
    }

    async fn insert_in(&self, tx: &dyn Transaction, invitation: &Invitation) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let (org_id, team_id, project_id) = node_columns(&invitation.node);
        let row = rows::ActiveModel {
            id: Set(invitation.id),
            email: Set(invitation.email.as_str().to_string()),
            email_key: Set(invitation.email.match_key()),
            org_id: Set(org_id),
            team_id: Set(team_id),
            project_id: Set(project_id),
            role_key: Set(invitation.role_key.clone()),
            invited_by: Set(invitation.invited_by.canonical()),
            created_at: Set(invitation.created_at),
            expires_at: Set(invitation.expires_at),
            failure: Set(None),
            link_hash: Set(invitation.link.as_ref().map(|l| l.hash.as_bytes().to_vec())),
            link_created_at: Set(invitation.link.as_ref().map(|l| l.created_at)),
        };
        rows::Entity::insert(row).exec_without_returning(txn).await.map_err(map_err)?;
        Ok(())
    }

    async fn delete_dead_in(&self, tx: &dyn Transaction, email_key: &str, node: &TenancyNodeRef, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        let sql = format!(
            "DELETE FROM invitation WHERE email_key = $1 AND {} = $2 AND (failure IS NOT NULL OR expires_at <= $3)",
            node_column_name(node)
        );
        txn.execute_raw(Statement::from_sql_and_values(DbBackend::Postgres, sql, [email_key.into(), node.resource_uuid().into(), now.into()]))
            .await
            .map_err(map_err)?;
        Ok(())
    }

    async fn purge_in(&self, tx: &dyn Transaction, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        // SKIP LOCKED: this statement never waits for a row. The caller runs `delete_dead_in`
        // BEFORE this method (see the port). `delete_dead_in` waits for a row, so after the
        // purge a create waits for no invitation row. Then two creates cannot deadlock.
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM invitation WHERE id IN (SELECT id FROM invitation WHERE expires_at < $1 ORDER BY id FOR UPDATE SKIP LOCKED)",
            [retention_cutoff(now).into()],
        ))
        .await
        .map_err(map_err)?;
        Ok(())
    }

    async fn set_failure_in(&self, tx: &dyn Transaction, id: Uuid, failure: InvitationFailure) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;
        // `user_exists` is computed, never stored. Its key would fail `ck_invitation_failure` and
        // abort the transaction, so it is refused here, before the statement.
        if failure == InvitationFailure::UserExists {
            return Err(corrupt("user_exists is never stored"));
        }
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE invitation SET failure = $2 WHERE id = $1",
            [id.into(), failure.as_str().into()],
        ))
        .await
        .map_err(map_err)?;
        Ok(())
    }

    async fn delete_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = rows::Entity::delete_by_id(id).exec(txn).await.map_err(map_err)?;
        Ok(res.rows_affected > 0)
    }

    async fn find_by_link_hash(&self, hash: &LinkHash) -> Result<Option<Invitation>, RepositoryError> {
        let sql = format!("{SELECT_SQL} {FROM_SQL} WHERE i.link_hash = $1");
        let row = InvitationRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, [hash.as_bytes().to_vec().into()]))
            .one(&self.db)
            .await
            .map_err(map_err)?;
        row.map(InvitationRow::into_invitation).transpose()
    }

    async fn lock_in(&self, tx: &dyn Transaction, id: Uuid) -> Result<Option<Invitation>, RepositoryError> {
        let txn = recover_txn(tx)?;
        let sql = format!("{SELECT_SQL} {FROM_SQL} WHERE i.id = $1 FOR UPDATE OF i");
        let row = InvitationRow::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, [id.into()]))
            .one(txn)
            .await
            .map_err(map_err)?;
        row.map(InvitationRow::into_invitation).transpose()
    }

    async fn set_link_in(&self, tx: &dyn Transaction, id: Uuid, link: &InvitationLink, expires_at: DateTime<Utc>) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let res = txn
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE invitation SET link_hash = $2, link_created_at = $3, expires_at = $4, failure = NULL WHERE id = $1",
                [id.into(), link.hash.as_bytes().to_vec().into(), link.created_at.into(), expires_at.into()],
            ))
            .await
            .map_err(map_err)?;
        Ok(res.rows_affected() > 0)
    }

    async fn is_member(&self, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        let row = self
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                is_member_sql(node),
                [principal.uuid().into(), node.resource_uuid().into()],
            ))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("the membership lookup returned no row"))?;
        row.try_get::<bool>("", "present").map_err(map_err)
    }

    async fn is_member_in(&self, tx: &dyn Transaction, principal: &PrincipalId, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                is_member_sql(node),
                [principal.uuid().into(), node.resource_uuid().into()],
            ))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("the membership lookup returned no row"))?;
        row.try_get::<bool>("", "present").map_err(map_err)
    }

    async fn has_grant_in(&self, tx: &dyn Transaction, principal: &PrincipalId, role_key: &str, node: &TenancyNodeRef) -> Result<bool, RepositoryError> {
        let txn = recover_txn(tx)?;
        let row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT EXISTS (SELECT 1 FROM role_grant WHERE principal_id = $1 AND role_key = $2 AND scope_node_prn = $3) AS present",
                [principal.uuid().into(), role_key.into(), node.canonical().into()],
            ))
            .await
            .map_err(map_err)?
            .ok_or_else(|| corrupt("the grant lookup returned no row"))?;
        row.try_get::<bool>("", "present").map_err(map_err)
    }
}
