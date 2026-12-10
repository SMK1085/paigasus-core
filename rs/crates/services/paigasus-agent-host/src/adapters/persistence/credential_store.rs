// SPDX-License-Identifier: Apache-2.0

//! The Postgres adapter of `CredentialVault` (SMA-919).
//!
//! `create` and `replace` take a transaction-scoped advisory lock on (org, principal) first. Then
//! they read the hosts and the placeholder of every credential of the principal, in every state,
//! so two concurrent writes cannot both pass the overlap check. `replace` computes the new state
//! in SQL: a disable does not change `generation`, so a state read before the write can be stale.
//! No statement reads the `sealed` column back.

use std::str::FromStr;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ipnet::IpNet;
use paigasus_egress_core::{CredentialRecord, CredentialState, CredentialVault, DisplayColumns, HostPattern, NewCredentialRow, ReplaceCredentialRow, StateChange, VaultError, find_overlap};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, DbErr, QueryResult, SqlErr, Statement, TransactionTrait, Value};
use uuid::Uuid;

/// The unique constraint on the name of a credential of a principal.
const NAME_CONSTRAINT: &str = "credential_org_principal_name";

/// The columns that `row_to_record` reads. The sealed blob is not one of them.
macro_rules! credential_columns {
    () => {
        "id, org_id, principal_id, name, kind, generation, hosts, allow_wildcard, token_url, scopes, placeholder_env, \
         allow_private_cidrs::text[] AS allow_private_cidrs, state, created_at, created_by, updated_at, updated_by"
    };
}

/// The lock of the writes of one principal. Postgres releases it at the commit or the rollback.
const LOCK_PRINCIPAL_SQL: &str = "SELECT pg_advisory_xact_lock(hashtextextended('credential:' || $1::text || ':' || $2::text, 0))";

/// The hosts and the placeholder of every credential of the principal, in every state, except `$3`.
const SIBLINGS_SQL: &str = "SELECT hosts, placeholder_env FROM credential WHERE org_id = $1 AND principal_id = $2 AND ($3::uuid IS NULL OR id <> $3)";

const INSERT_SQL: &str = concat!(
    "INSERT INTO credential (id, org_id, principal_id, name, kind, generation, hosts, allow_wildcard, token_url, scopes, placeholder_env, allow_private_cidrs, state, sealed, key_id, created_by, updated_by) \
     VALUES ($1, $2, $3, $4, $5, 1, $6, $7, $8, $9, $10, $11::text[]::cidr[], 'active', $12, $13, $14, $14) RETURNING ",
    credential_columns!()
);

const OWNER_SQL: &str = "SELECT org_id, principal_id FROM credential WHERE id = $1";

/// The state is computed here and never from an earlier read: a `disabled` row stays `disabled`,
/// and every other state becomes `active` (spec §6.1).
const REPLACE_SQL: &str = concat!(
    "UPDATE credential SET sealed = $3, key_id = $4, kind = $5, hosts = $6, allow_wildcard = $7, token_url = $8, scopes = $9, \
     placeholder_env = $10, allow_private_cidrs = $11::text[]::cidr[], \
     state = CASE WHEN state = 'disabled' THEN 'disabled' ELSE 'active' END, \
     generation = generation + 1, updated_at = now(), updated_by = $12 \
     WHERE id = $1 AND generation = $2 RETURNING ",
    credential_columns!()
);

const DELETE_TOKEN_SQL: &str = "DELETE FROM credential_token WHERE credential_id = $1";

/// `$2` (the new name) and `$3` (the new state) keep the stored value when NULL. `$5` is the state
/// that the row must have; NULL means no state change.
const UPDATE_SQL: &str = concat!(
    "UPDATE credential SET name = COALESCE($2::text, name), state = COALESCE($3::text, state), updated_at = now(), updated_by = $4 \
     WHERE id = $1 AND ($5::text IS NULL OR state = $5::text) RETURNING ",
    credential_columns!()
);

const EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM credential WHERE id = $1) AS v";

const GET_SQL: &str = concat!("SELECT ", credential_columns!(), " FROM credential WHERE id = $1");

const LIST_SQL: &str = concat!(
    "SELECT ",
    credential_columns!(),
    " FROM credential WHERE org_id = $1 AND ($2::uuid IS NULL OR principal_id = $2) AND ($3::uuid IS NULL OR id > $3) ORDER BY id LIMIT $4"
);

const DELETE_SQL: &str = "DELETE FROM credential WHERE id = $1";

const HAS_INBOX_SQL: &str = "SELECT EXISTS (SELECT 1 FROM inbox WHERE org_id = $1 AND principal_id = $2) AS v";

/// The credential vault on a Postgres pool.
#[derive(Debug, Clone)]
pub struct PgCredentialStore {
    db: DatabaseConnection,
}

impl PgCredentialStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

fn store(e: impl std::fmt::Display) -> VaultError {
    VaultError::Store(e.to_string())
}

fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

/// True when the error is a unique violation of the constraint `name`.
fn is_unique_violation(e: &DbErr, name: &str) -> bool {
    matches!(e.sql_err(), Some(SqlErr::UniqueConstraintViolation(msg)) if msg.contains(name))
}

/// The display columns as bind values, in the order `hosts, allow_wildcard, token_url, scopes,
/// placeholder_env, allow_private_cidrs`.
fn display_values(d: &DisplayColumns) -> [Value; 6] {
    let hosts: Vec<String> = d.hosts.iter().map(ToString::to_string).collect();
    let cidrs: Vec<String> = d.allow_private_cidrs.iter().map(ToString::to_string).collect();
    [
        hosts.into(),
        d.allow_wildcard.into(),
        d.token_url.clone().into(),
        d.scopes.clone().into(),
        d.placeholder_env.clone().into(),
        cidrs.into(),
    ]
}

fn row_to_record(row: &QueryResult) -> Result<CredentialRecord, VaultError> {
    let hosts: Vec<String> = row.try_get("", "hosts").map_err(store)?;
    let hosts = hosts
        .iter()
        .map(|h| HostPattern::from_str(h).map_err(|_| VaultError::Store("a stored host pattern is invalid".to_owned())))
        .collect::<Result<Vec<_>, _>>()?;
    let cidrs: Vec<String> = row.try_get("", "allow_private_cidrs").map_err(store)?;
    let cidrs = cidrs
        .iter()
        .map(|c| IpNet::from_str(c).map_err(|_| VaultError::Store("a stored private range is invalid".to_owned())))
        .collect::<Result<Vec<_>, _>>()?;
    let state: String = row.try_get("", "state").map_err(store)?;
    let created_at: DateTime<Utc> = row.try_get("", "created_at").map_err(store)?;
    let updated_at: DateTime<Utc> = row.try_get("", "updated_at").map_err(store)?;
    Ok(CredentialRecord {
        id: row.try_get("", "id").map_err(store)?,
        org: row.try_get("", "org_id").map_err(store)?,
        principal: row.try_get("", "principal_id").map_err(store)?,
        name: row.try_get("", "name").map_err(store)?,
        kind: row.try_get("", "kind").map_err(store)?,
        generation: row.try_get("", "generation").map_err(store)?,
        display: DisplayColumns {
            hosts,
            allow_wildcard: row.try_get("", "allow_wildcard").map_err(store)?,
            token_url: row.try_get("", "token_url").map_err(store)?,
            scopes: row.try_get("", "scopes").map_err(store)?,
            placeholder_env: row.try_get("", "placeholder_env").map_err(store)?,
            allow_private_cidrs: cidrs,
        },
        state: CredentialState::parse(&state).ok_or_else(|| VaultError::Store(format!("unknown credential state: {state}")))?,
        created_at,
        created_by: row.try_get("", "created_by").map_err(store)?,
        updated_at,
        updated_by: row.try_get("", "updated_by").map_err(store)?,
    })
}

/// Take the lock of the principal, then refuse a write whose hosts overlap, or whose placeholder
/// equals, those of another credential of the principal in any state. It returns the number of
/// those other credentials.
async fn lock_and_check(tx: &DatabaseTransaction, org: Uuid, principal: Uuid, except: Option<Uuid>, display: &DisplayColumns) -> Result<usize, VaultError> {
    tx.query_one_raw(stmt(LOCK_PRINCIPAL_SQL, vec![org.into(), principal.into()])).await.map_err(store)?;
    let rows = tx.query_all_raw(stmt(SIBLINGS_SQL, vec![org.into(), principal.into(), except.into()])).await.map_err(store)?;
    let mut existing = Vec::new();
    for row in &rows {
        let hosts: Vec<String> = row.try_get("", "hosts").map_err(store)?;
        for h in hosts {
            existing.push(HostPattern::from_str(&h).map_err(|_| VaultError::Store("a stored host pattern is invalid".to_owned()))?);
        }
    }
    if find_overlap(&display.hosts, &existing) {
        return Err(VaultError::HostsOverlap);
    }
    if let Some(placeholder) = &display.placeholder_env {
        for row in &rows {
            let other: Option<String> = row.try_get("", "placeholder_env").map_err(store)?;
            if other.as_ref() == Some(placeholder) {
                return Err(VaultError::PlaceholderTaken);
            }
        }
    }
    Ok(rows.len())
}

#[async_trait]
impl CredentialVault for PgCredentialStore {
    async fn has_inbox(&self, org: Uuid, principal: Uuid) -> Result<bool, VaultError> {
        let row = self.db.query_one_raw(stmt(HAS_INBOX_SQL, vec![org.into(), principal.into()])).await.map_err(store)?;
        row.ok_or_else(|| VaultError::Store("EXISTS returned no row".to_owned()))?.try_get("", "v").map_err(store)
    }

    async fn create(&self, row: NewCredentialRow, max_per_principal: u32) -> Result<CredentialRecord, VaultError> {
        // A return before the commit drops `tx`, so the write rolls back.
        let tx = self.db.begin().await.map_err(store)?;
        let count = lock_and_check(&tx, row.org, row.principal, None, &row.display).await?;
        if u64::try_from(count).unwrap_or(u64::MAX) >= u64::from(max_per_principal) {
            return Err(VaultError::LimitReached);
        }
        let [hosts, wildcard, token_url, scopes, placeholder, cidrs] = display_values(&row.display);
        let values = vec![
            row.id.into(),
            row.org.into(),
            row.principal.into(),
            row.name.into(),
            row.kind.into(),
            hosts,
            wildcard,
            token_url,
            scopes,
            placeholder,
            cidrs,
            row.sealed.bytes.into(),
            row.sealed.key_id.into(),
            row.actor.into(),
        ];
        let record = match tx.query_one_raw(stmt(INSERT_SQL, values)).await {
            Ok(Some(r)) => row_to_record(&r)?,
            Ok(None) => return Err(VaultError::Store("the insert of a credential returned no row".to_owned())),
            Err(e) if is_unique_violation(&e, NAME_CONSTRAINT) => return Err(VaultError::NameTaken),
            Err(e) => return Err(store(e)),
        };
        tx.commit().await.map_err(store)?;
        Ok(record)
    }

    async fn get(&self, id: Uuid) -> Result<Option<CredentialRecord>, VaultError> {
        let row = self.db.query_one_raw(stmt(GET_SQL, vec![id.into()])).await.map_err(store)?;
        row.as_ref().map(row_to_record).transpose()
    }

    async fn list(&self, org: Uuid, principal: Option<Uuid>, after: Option<Uuid>, limit: u32) -> Result<Vec<CredentialRecord>, VaultError> {
        let rows = self
            .db
            .query_all_raw(stmt(LIST_SQL, vec![org.into(), principal.into(), after.into(), i64::from(limit).into()]))
            .await
            .map_err(store)?;
        rows.iter().map(row_to_record).collect()
    }

    async fn update(&self, id: Uuid, name: Option<&str>, state: Option<StateChange>, actor: &str) -> Result<CredentialRecord, VaultError> {
        let values = vec![
            id.into(),
            name.map(str::to_owned).into(),
            state.map(|s| s.to.as_str().to_owned()).into(),
            actor.to_owned().into(),
            state.map(|s| s.from.as_str().to_owned()).into(),
        ];
        match self.db.query_one_raw(stmt(UPDATE_SQL, values)).await {
            Ok(Some(row)) => row_to_record(&row),
            Ok(None) => {
                let exists = self.db.query_one_raw(stmt(EXISTS_SQL, vec![id.into()])).await.map_err(store)?;
                let exists: bool = exists.ok_or_else(|| VaultError::Store("EXISTS returned no row".to_owned()))?.try_get("", "v").map_err(store)?;
                Err(if exists { VaultError::Changed } else { VaultError::NotFound })
            }
            Err(e) if is_unique_violation(&e, NAME_CONSTRAINT) => Err(VaultError::NameTaken),
            Err(e) => Err(store(e)),
        }
    }

    async fn replace(&self, row: ReplaceCredentialRow, seen_generation: i64) -> Result<CredentialRecord, VaultError> {
        let tx = self.db.begin().await.map_err(store)?;
        let owner = tx.query_one_raw(stmt(OWNER_SQL, vec![row.id.into()])).await.map_err(store)?.ok_or(VaultError::NotFound)?;
        let org: Uuid = owner.try_get("", "org_id").map_err(store)?;
        let principal: Uuid = owner.try_get("", "principal_id").map_err(store)?;
        lock_and_check(&tx, org, principal, Some(row.id), &row.display).await?;
        let [hosts, wildcard, token_url, scopes, placeholder, cidrs] = display_values(&row.display);
        let values = vec![
            row.id.into(),
            seen_generation.into(),
            row.sealed.bytes.into(),
            row.sealed.key_id.into(),
            row.kind.into(),
            hosts,
            wildcard,
            token_url,
            scopes,
            placeholder,
            cidrs,
            row.actor.into(),
        ];
        let Some(updated) = tx.query_one_raw(stmt(REPLACE_SQL, values)).await.map_err(store)? else {
            return Err(VaultError::Changed);
        };
        let record = row_to_record(&updated)?;
        tx.execute_raw(stmt(DELETE_TOKEN_SQL, vec![row.id.into()])).await.map_err(store)?;
        tx.commit().await.map_err(store)?;
        Ok(record)
    }

    async fn delete(&self, id: Uuid) -> Result<bool, VaultError> {
        let done = self.db.execute_raw(stmt(DELETE_SQL, vec![id.into()])).await.map_err(store)?;
        Ok(done.rows_affected() > 0)
    }
}
