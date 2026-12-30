// SPDX-License-Identifier: Apache-2.0

//! Postgres-backed `PrincipalRepository` (SeaORM). Maps domain <-> entity models and
//! backend errors into the core's `RepositoryError`. `create_user` (SMA-446, Slice B Task B7)
//! is a thin one-shot-`UnitOfWork` wrapper around [`PrincipalRepository::create_user_in`] —
//! the exact reference pattern `PgRoleGrantStore::grant`/`grant_in` establish (B4): open a
//! `SeaOrmTransaction`, drive the two-insert write on it via `create_user_in`, commit. Kept for
//! callers that don't (yet) drive their own `UnitOfWork` (the `tests/roundtrip.rs`/
//! `tests/authn_identities.rs` integration tests call `create_user` directly); `create_user_in`
//! is the txn-scoped primitive `CreateUser::execute` (the reference pattern) actually drives —
//! it persists exactly the caller-built `Principal`/`User` pair on the caller's own
//! transaction, never opening or committing anything itself.

use super::entities::{principal, user};
use super::map_err;
use super::uow::{SeaOrmTransaction, recover_txn};
use async_trait::async_trait;
use paigasus_iam_core::{Email, Principal, PrincipalId, PrincipalKind, PrincipalRepository, PrincipalStatus, RepositoryError, Transaction, User};
use paigasus_kernel::Prn;
use sea_orm::{ActiveModelTrait, DatabaseConnection, EntityTrait, Set, TransactionTrait};

// `Clone` lets the composition root (`http::AppState::new`) hold a repo handle inside a
// `#[derive(Clone)] CreateUser` — cheap, `DatabaseConnection` clones an `Arc`-backed pool
// handle, not a connection.
#[derive(Clone)]
pub struct PgPrincipalRepository {
    db: DatabaseConnection,
}

impl PgPrincipalRepository {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        PgPrincipalRepository { db }
    }
}

/// Maps a `principal` row to the domain `Principal` (PRN/kind/status parsing, each
/// failure wrapped as a backend error) — the shared half of `find_user`/`find_principal`.
fn map_principal_row(pm: principal::Model) -> Result<Principal, RepositoryError> {
    let prn = Prn::parse(&pm.prn).map_err(|e| RepositoryError::Backend(Box::new(std::io::Error::other(e.to_string()))))?;
    let pid = PrincipalId::from_prn(prn);
    let kind = PrincipalKind::parse(&pm.kind).ok_or_else(|| RepositoryError::Backend(Box::new(std::io::Error::other("bad kind"))))?;
    let status = PrincipalStatus::parse(&pm.status).ok_or_else(|| RepositoryError::Backend(Box::new(std::io::Error::other("bad status"))))?;
    Ok(Principal::new(pid, kind, status, pm.created_at, pm.updated_at))
}

#[async_trait]
impl PrincipalRepository for PgPrincipalRepository {
    async fn create_user(&self, p: &Principal, u: &User) -> Result<(), RepositoryError> {
        // Thin one-shot-`UnitOfWork` wrapper (module docs), mirroring `PgRoleGrantStore::
        // grant`/`grant_in`: open a `SeaOrmTransaction`, insert via `create_user_in`, commit.
        let txn = self.db.begin().await.map_err(map_err)?;
        let tx: Box<dyn Transaction> = Box::new(SeaOrmTransaction::new(txn));
        // Both inserts must commit-or-rollback together: a lone `principal` row left behind
        // by a failed `user` insert (e.g. duplicate email) would orphan permanently and turn
        // a caller's retry into a spurious `Conflict` on the principal insert.
        self.create_user_in(&*tx, p, u).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn create_user_in(&self, tx: &dyn Transaction, p: &Principal, u: &User) -> Result<(), RepositoryError> {
        let txn = recover_txn(tx)?;

        let principal = principal::ActiveModel {
            id: Set(p.id.uuid()),
            prn: Set(p.id.canonical()),
            kind: Set(p.kind.as_str().to_string()),
            status: Set(p.status.as_str().to_string()),
            created_at: Set(p.created_at),
            updated_at: Set(p.updated_at),
        };
        principal.insert(txn).await.map_err(map_err)?;

        let user = user::ActiveModel {
            principal_id: Set(u.principal_id.uuid()),
            email: Set(u.email.as_str().to_string()),
            display_name: Set(u.display_name.clone()),
            locale: Set(u.locale.clone()),
            timezone: Set(u.timezone.clone()),
            created_at: Set(u.created_at),
            updated_at: Set(u.updated_at),
        };
        user.insert(txn).await.map_err(map_err)?;

        Ok(())
    }

    async fn find_user(&self, id: &PrincipalId) -> Result<Option<(Principal, User)>, RepositoryError> {
        let uuid = id.uuid();
        let Some(pm) = principal::Entity::find_by_id(uuid).one(&self.db).await.map_err(map_err)? else {
            return Ok(None);
        };
        let Some(um) = user::Entity::find_by_id(uuid).one(&self.db).await.map_err(map_err)? else {
            return Ok(None);
        };

        let principal = map_principal_row(pm)?;
        let email = Email::parse(&um.email).map_err(|e| RepositoryError::Backend(Box::new(std::io::Error::other(format!("{e}")))))?;
        let user = User::new(principal.id.clone(), email, um.display_name, um.locale, um.timezone, um.created_at, um.updated_at);
        Ok(Some((principal, user)))
    }

    async fn find_principal(&self, id: &PrincipalId) -> Result<Option<Principal>, RepositoryError> {
        let Some(pm) = principal::Entity::find_by_id(id.uuid()).one(&self.db).await.map_err(map_err)? else {
            return Ok(None);
        };
        map_principal_row(pm).map(Some)
    }
}
