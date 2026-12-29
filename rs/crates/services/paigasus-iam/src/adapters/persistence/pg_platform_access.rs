// SPDX-License-Identifier: Apache-2.0

//! The platform access lock and `PlatformAccessGuard` (SMA-1120).
//!
//! Root has no row to lock. So one transaction-level advisory lock with a fixed key puts these
//! transactions in series: `PutPolicy`, `DeletePolicy`, and `RevokeRole` of `platform_admin` at Root
//! (`pg_role_grants.rs`). A second one waits for the first, and then reads its result.
//!
//! `GrantRole` and the bootstrap grant do not take the lock. They can only add a right.

use super::entities::{policy, role_grant};
use super::pg_policies::{map_db_err, model_to_doc};
use super::pg_role_grants::{KNOWN_SCOPE_KINDS, model_to_grant};
use super::uow::recover_txn;
use async_trait::async_trait;
use paigasus_iam_core::{AuthzError, PlatformAccess, PlatformAccessGuard, PrincipalId, Transaction};
use sea_orm::{ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, Statement};

/// Takes the platform access lock until the transaction ends.
///
/// It must be the first lock of the transaction. If a transaction held a row lock and then waited here,
/// it could deadlock with a holder that waits for that row. Read in a NEW statement after this one: in
/// READ COMMITTED a statement that waits keeps the snapshot from before the wait (rs/CLAUDE.md, "Postgres
/// fences").
pub(super) async fn lock_platform_access(txn: &impl ConnectionTrait) -> Result<(), AuthzError> {
    txn.execute_raw(Statement::from_string(DbBackend::Postgres, "SELECT pg_advisory_xact_lock(hashtextextended('platform_access', 0))"))
        .await
        .map_err(map_db_err)?;
    Ok(())
}

/// The Postgres `PlatformAccessGuard`. It has no field, because it works only on the transaction of the
/// caller: a second connection while the lock is held could exhaust the pool.
#[derive(Debug, Clone, Copy, Default)]
pub struct PgPlatformAccessGuard;

#[async_trait]
impl PlatformAccessGuard for PgPlatformAccessGuard {
    async fn lock_and_load_in(&self, tx: &dyn Transaction, caller: &PrincipalId) -> Result<PlatformAccess, AuthzError> {
        let txn = recover_txn(tx).map_err(|e| AuthzError::Backend(Box::new(e)))?;
        lock_platform_access(txn).await?;

        let policy_rows = policy::Entity::find().all(txn).await.map_err(map_db_err)?;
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
            .map_err(map_db_err)?;
        let mut caller_grants = Vec::with_capacity(grant_rows.len());
        for row in grant_rows {
            // The same rule as the policy load (`list_for_compile`): a grant of a later version gives no
            // right here. A row of a known kind that does not parse stays an error.
            if KNOWN_SCOPE_KINDS.contains(&row.scope_kind.as_str()) {
                caller_grants.push(model_to_grant(row)?);
            } else {
                tracing::warn!(grant_id = %row.id, scope_kind = %row.scope_kind, "platform_access: left out a role grant with a scope_kind that this version does not know");
            }
        }

        Ok(PlatformAccess { policies, caller_grants })
    }
}
