// SPDX-License-Identifier: Apache-2.0

//! The platform access lock and `PlatformAccessGuard` (SMA-1120).
//!
//! Root has no row to lock. So one transaction-level advisory lock with a fixed key puts these
//! transactions in series: `PutPolicy`, `DeletePolicy`, and `RevokeRole` of `platform_admin` at Root
//! (`pg_role_grants.rs`). A second one waits for the first, and then reads its result.
//!
//! No wait is without a limit. The holder of the lock can meet a row that an operator holds with an open
//! transaction in `psql`. Each other taker waits for the holder, so the holder must not wait long there. So
//! [`lock_platform_access`] sets one `lock_timeout` for the wait for the lock and a much shorter one for each
//! wait of the writes. The COMMIT gets the longer one again ([`set_commit_lock_timeout`]).
//! [`map_lock_err`] turns a timeout into an error that the client can try again.
//!
//! `GrantRole` and the bootstrap grant do not take the lock. They can only add a right.

use super::entities::{policy, role_grant};
use super::map_err;
use super::pg_policies::model_to_doc;
use super::pg_role_grants::{KNOWN_SCOPE_KINDS, model_to_grant};
use super::uow::SeaOrmTransaction;
use crate::application::policies::{PLATFORM_ACCESS_HELD_LOCK_TIMEOUT, PLATFORM_ACCESS_LOCK_TIMEOUT};
use async_trait::async_trait;
use paigasus_iam_core::authz::engine::GRANT_POLICY_ID_PREFIX;
use paigasus_iam_core::{AuthzError, PlatformAccess, PlatformAccessGuard, PrincipalId, RepositoryError, RoleGrant, Transaction};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseTransaction, DbBackend, DbErr, EntityTrait, QueryFilter, RuntimeErr, Statement};
use std::time::Duration;
use uuid::Uuid;

/// The SQLSTATE `lock_not_available`: the `lock_timeout` ended a wait.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// True if the `lock_timeout` of the transaction ended the statement. It writes the log line for it.
fn is_lock_timeout(e: &DbErr) -> bool {
    let (DbErr::Exec(RuntimeErr::SqlxError(cause)) | DbErr::Query(RuntimeErr::SqlxError(cause))) = e else {
        return false;
    };
    let timed_out = cause.as_database_error().and_then(|d| d.code()).is_some_and(|code| code == LOCK_NOT_AVAILABLE);
    if timed_out {
        tracing::warn!(error = %e, "a lock was not free in time; look for a database session with an open transaction on the policy, role_grant, event_outbox or audit_log table");
    }
    timed_out
}

/// Maps an error of a statement that can wait for a lock: a lock timeout is `AuthzError::LockTimeout`,
/// and each other error is `AuthzError::Backend`.
pub(super) fn map_lock_err(e: DbErr) -> AuthzError {
    if is_lock_timeout(&e) { AuthzError::LockTimeout } else { AuthzError::Backend(Box::new(e)) }
}

/// The same for the event, the audit entry and the COMMIT, which come last in the transaction. Each other
/// error is mapped as in every repository.
pub(super) fn map_record_err(e: DbErr) -> RepositoryError {
    if is_lock_timeout(&e) { RepositoryError::LockTimeout } else { map_err(e) }
}

/// Takes the platform access lock until the transaction ends.
///
/// Returns the connection of `tx`, and marks `tx` so that its commit replaces the short limit.
///
/// It must be the first lock of the transaction. If a transaction held a row lock and then waited here,
/// it could deadlock with a holder that waits for that row. Read in a NEW statement after this one: in
/// READ COMMITTED a statement that waits keeps the snapshot from before the wait (rs/CLAUDE.md, "Postgres
/// fences").
///
/// Each `lock_timeout` is `SET LOCAL`, so it ends with the transaction. The second one covers each later wait
/// of the statements: the row locks of `put_in`, `delete_in` and `revoke_in`, the insert of an id that a
/// different transaction inserts, and the event and audit inserts. It does not cover the COMMIT:
/// [`set_commit_lock_timeout`] sets the longer limit again first.
pub(super) async fn lock_platform_access(tx: &dyn Transaction) -> Result<&DatabaseTransaction, AuthzError> {
    let tx = tx
        .as_any()
        .downcast_ref::<SeaOrmTransaction>()
        .ok_or_else(|| AuthzError::Backend(Box::new(std::io::Error::other("Transaction is not a SeaOrmTransaction"))))?;
    let txn = &tx.txn;
    tx.mark_platform_access();
    set_lock_timeout(txn, PLATFORM_ACCESS_LOCK_TIMEOUT).await.map_err(map_lock_err)?;
    txn.execute_raw(Statement::from_string(DbBackend::Postgres, "SELECT pg_advisory_xact_lock(hashtextextended('platform_access', 0))"))
        .await
        .map_err(map_lock_err)?;
    set_lock_timeout(txn, PLATFORM_ACCESS_HELD_LOCK_TIMEOUT).await.map_err(map_lock_err)?;
    Ok(txn)
}

/// Sets the limit of the COMMIT of a transaction that holds the platform access lock. It is the limit of
/// the lock itself: each other taker gives up after that time, so a longer wait helps nobody.
pub(super) async fn set_commit_lock_timeout(txn: &impl ConnectionTrait) -> Result<(), RepositoryError> {
    set_lock_timeout(txn, PLATFORM_ACCESS_LOCK_TIMEOUT).await.map_err(map_record_err)
}

async fn set_lock_timeout(txn: &impl ConnectionTrait, limit: Duration) -> Result<(), DbErr> {
    let millis = limit.as_millis();
    txn.execute_unprepared(&format!("SET LOCAL lock_timeout = '{millis}ms';")).await?;
    Ok(())
}

/// The Postgres `PlatformAccessGuard`. It has no field, because it works only on the transaction of the
/// caller: a second connection while the lock is held could exhaust the pool.
#[derive(Debug, Clone, Copy, Default)]
pub struct PgPlatformAccessGuard;

#[async_trait]
impl PlatformAccessGuard for PgPlatformAccessGuard {
    async fn lock_and_load_in(&self, tx: &dyn Transaction, caller: &PrincipalId) -> Result<PlatformAccess, AuthzError> {
        let txn = lock_platform_access(tx).await?;

        let policy_rows = policy::Entity::find().all(txn).await.map_err(map_lock_err)?;
        let mut policies = Vec::with_capacity(policy_rows.len());
        for row in policy_rows {
            let policy_id = row.policy_id.clone();
            match model_to_doc(row) {
                Ok(doc) => policies.push(doc),
                Err(err) => tracing::warn!(%policy_id, error = %err, "platform_access: left out a policy row that this version cannot read"),
            }
        }

        let grant_rows = role_grant::Entity::find()
            .filter(role_grant::Column::PrincipalId.eq(caller.uuid()))
            .all(txn)
            .await
            .map_err(map_lock_err)?;
        let caller_grants = known_grants(grant_rows)?;

        // A stored row at `grant:<uuid>` collides with the grant of that id, of any principal. Only an
        // older version or SQL can write such a row, so there is normally no query here.
        let linked_uuids: Vec<Uuid> = policies.iter().filter_map(|p| p.policy_id.strip_prefix(GRANT_POLICY_ID_PREFIX)?.parse().ok()).collect();
        let row_grants = if linked_uuids.is_empty() {
            Vec::new()
        } else {
            known_grants(role_grant::Entity::find().filter(role_grant::Column::Id.is_in(linked_uuids)).all(txn).await.map_err(map_lock_err)?)?
        };

        Ok(PlatformAccess { policies, caller_grants, row_grants })
    }
}

/// The grants of `rows` that the policy load links. The same rule as `list_for_compile`: a grant of a later
/// version gives no right here. A row of a known kind that does not parse stays an error.
fn known_grants(rows: Vec<role_grant::Model>) -> Result<Vec<RoleGrant>, AuthzError> {
    let mut grants = Vec::with_capacity(rows.len());
    for row in rows {
        if KNOWN_SCOPE_KINDS.contains(&row.scope_kind.as_str()) {
            grants.push(model_to_grant(row)?);
        } else {
            tracing::warn!(grant_id = %row.id, scope_kind = %row.scope_kind, "platform_access: left out a role grant with a scope_kind that this version does not know");
        }
    }
    Ok(grants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::persistence::uow::map_uow_err;
    use sea_orm::sqlx::error::{DatabaseError, ErrorKind};
    use std::borrow::Cow;
    use std::error::Error;
    use std::fmt;
    use std::sync::Arc;

    /// A database error with the given SQLSTATE.
    #[derive(Debug)]
    struct Coded(&'static str);

    impl fmt::Display for Coded {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a database error")
        }
    }

    impl Error for Coded {}

    impl DatabaseError for Coded {
        fn message(&self) -> &str {
            "a database error"
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.0))
        }

        fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    fn runtime_err(code: &'static str) -> RuntimeErr {
        RuntimeErr::SqlxError(Arc::new(sea_orm::sqlx::Error::Database(Box::new(Coded(code)))))
    }

    /// The COMMIT can wait for a lock, so its `55P03` must be the error that the client can try again.
    #[test]
    fn a_lock_timeout_at_commit_is_a_lock_timeout() {
        let commit = DbErr::Exec(runtime_err("55P03"));
        assert!(matches!(map_uow_err(commit), RepositoryError::LockTimeout));
        assert!(matches!(map_uow_err(DbErr::Exec(runtime_err("40001"))), RepositoryError::Backend(_)));
    }

    #[test]
    fn only_a_lock_timeout_is_a_lock_timeout() {
        for wrap in [DbErr::Exec, DbErr::Query] {
            assert!(matches!(map_lock_err(wrap(runtime_err("55P03"))), AuthzError::LockTimeout));
            assert!(matches!(map_record_err(wrap(runtime_err("55P03"))), RepositoryError::LockTimeout));
            // A deadlock, and the cancel of a statement.
            for other in ["40P01", "57014"] {
                assert!(matches!(map_lock_err(wrap(runtime_err(other))), AuthzError::Backend(_)), "{other}");
                assert!(matches!(map_record_err(wrap(runtime_err(other))), RepositoryError::Backend(_)), "{other}");
            }
        }
        assert!(matches!(map_lock_err(DbErr::Custom("55P03".to_string())), AuthzError::Backend(_)));
    }
}
