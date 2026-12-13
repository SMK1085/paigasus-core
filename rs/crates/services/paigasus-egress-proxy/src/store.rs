// SPDX-License-Identifier: Apache-2.0

//! The sidecar's read and write access to the agent-host database (spec §7.2, §7.3): the run
//! predicate of `RegisterRun`, the credential rows of a principal, and the failure-state write.
//! The trait is the port. [`PgEgressStore`] is the Postgres adapter.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_egress_core::CredentialState;
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, QueryResult, Statement, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The run that a `RegisterRun` names, and the holder prefix of this pod.
#[derive(Debug, Clone)]
pub struct RunQuery {
    pub run_id: Uuid,
    pub inbox_id: Uuid,
    pub lease_token: i64,
    /// `"<HOSTNAME>/"`. The lease holder of this pod starts with it.
    pub holder_prefix: String,
}

/// What the database knows about a run that passed the predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunContext {
    pub org: Uuid,
    pub principal: Uuid,
    pub agent: Uuid,
    pub started_at: DateTime<Utc>,
    pub egress_domains: Vec<String>,
}

/// One credential row, with its sealed blob.
pub struct CredentialRow {
    pub id: Uuid,
    pub generation: i64,
    pub state: CredentialState,
    pub key_id: String,
    pub sealed: Zeroizing<Vec<u8>>,
    pub display_hosts: Vec<String>,
}

impl fmt::Debug for CredentialRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialRow")
            .field("id", &self.id)
            .field("generation", &self.generation)
            .field("state", &self.state)
            .field("key_id", &self.key_id)
            .field("sealed", &"<redacted>")
            .field("display_hosts", &self.display_hosts)
            .finish()
    }
}

/// The identity, the generation and the state of a credential row. No secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialVersion {
    pub id: Uuid,
    pub generation: i64,
    pub state: CredentialState,
}

/// A store failure. The database text goes to the log at `warn`, never into this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("the store is unavailable")]
    Unavailable,
}

#[async_trait]
pub trait EgressStore: Send + Sync {
    /// The context of a run that passes the registration predicate, or `None`.
    async fn check_run(&self, q: &RunQuery) -> Result<Option<RunContext>, StoreError>;
    /// Every credential of a principal, in every state.
    async fn load_credentials(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialRow>, StoreError>;
    /// The generation and state of every credential of a principal. No sealed blob.
    async fn credential_versions(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialVersion>, StoreError>;
    /// Move an `active` credential of `seen_generation` to `to` (`Unreadable` or
    /// `NeedsReauthorization`). `true` when a row changed. A row that is no longer `active`, or
    /// has another generation, stays as it is.
    async fn mark_state(&self, id: Uuid, seen_generation: i64, to: CredentialState) -> Result<bool, StoreError>;
    /// The number of credential rows in each state.
    async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError>;
}

/// The writer name in `credential.updated_by`.
const UPDATED_BY: &str = "paigasus-egress-proxy";

/// The registration predicate (spec §7.2). One plain `SELECT` with no row lock, so
/// `clock_timestamp()` in its `WHERE` is correct here. A fence that locks the lease row must not
/// copy this shape (`rs/CLAUDE.md`, "Postgres fences"). `starts_with` is not a `LIKE`, so a
/// `%` or `_` in the hostname is plain text.
const CHECK_RUN_SQL: &str = "SELECT i.org_id, i.principal_id, i.agent_id, r.started_at, a.egress_domains \
     FROM run r \
     JOIN inbox i ON i.id = r.inbox_id \
     JOIN inbox_lease l ON l.inbox_id = r.inbox_id \
     JOIN agent a ON a.org_id = i.org_id AND a.id = i.agent_id \
     WHERE r.id = $1 AND r.inbox_id = $2 AND r.status = 'running' AND r.lease_token = $3 \
     AND l.token = $3 AND l.expires_at > clock_timestamp() AND starts_with(l.holder, $4)";

const LOAD_SQL: &str = "SELECT id, generation, state, key_id, sealed, hosts FROM credential WHERE org_id = $1 AND principal_id = $2";
const VERSIONS_SQL: &str = "SELECT id, generation, state FROM credential WHERE org_id = $1 AND principal_id = $2";
/// `state = 'active'`: a credential that an operator disabled in the meantime stays disabled.
const MARK_SQL: &str = "UPDATE credential SET state = $3, updated_at = now(), updated_by = $4 \
     WHERE id = $1 AND generation = $2 AND state = 'active'";
const COUNT_SQL: &str = "SELECT state, count(*)::bigint AS n FROM credential GROUP BY state";

/// True for the two states that the sidecar may write.
fn writable_state(to: CredentialState) -> bool {
    matches!(to, CredentialState::Unreadable | CredentialState::NeedsReauthorization)
}

/// The Postgres adapter.
pub struct PgEgressStore {
    db: DatabaseConnection,
}

impl PgEgressStore {
    #[must_use]
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }
}

/// The longest call of [`PgEgressStore`]. A call that takes longer fails with
/// [`StoreError::Unavailable`]. A server-side `statement_timeout` does not help when the
/// connection is in a network black hole, because no answer arrives, so the bound is on the
/// client. It is shorter than the re-check bound (`recheck::RECHECK_TIMEOUT`), so a hung call
/// fails the check as a store error does.
pub const STORE_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Run one database call with the [`STORE_CALL_TIMEOUT`] bound. A database error or a timeout
/// gives the fixed error.
async fn bounded<T>(what: &'static str, call: impl Future<Output = Result<T, sea_orm::DbErr>>) -> Result<T, StoreError> {
    match tokio::time::timeout(STORE_CALL_TIMEOUT, call).await {
        Ok(result) => result.map_err(|e| unavailable(what, &e)),
        Err(_) => {
            tracing::warn!(operation = what, timeout_secs = STORE_CALL_TIMEOUT.as_secs(), "the egress store call did not end in time");
            Err(StoreError::Unavailable)
        }
    }
}

/// Log the database text at `warn` and return the fixed error.
fn unavailable(what: &'static str, e: &impl fmt::Display) -> StoreError {
    tracing::warn!(operation = what, error = %e, "the egress store failed");
    StoreError::Unavailable
}

fn parse_state(row: &QueryResult) -> Result<CredentialState, StoreError> {
    let raw: String = row.try_get("", "state").map_err(|e| unavailable("read_state", &e))?;
    CredentialState::parse(&raw).ok_or_else(|| {
        tracing::warn!(operation = "read_state", "a credential row has an unknown state");
        StoreError::Unavailable
    })
}

#[async_trait]
impl EgressStore for PgEgressStore {
    async fn check_run(&self, q: &RunQuery) -> Result<Option<RunContext>, StoreError> {
        let stmt = Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            CHECK_RUN_SQL,
            [q.run_id.into(), q.inbox_id.into(), q.lease_token.into(), Value::from(q.holder_prefix.clone())],
        );
        let Some(row) = bounded("check_run", self.db.query_one_raw(stmt)).await? else {
            return Ok(None);
        };
        let read = |e: sea_orm::DbErr| unavailable("check_run", &e);
        Ok(Some(RunContext {
            org: row.try_get("", "org_id").map_err(read)?,
            principal: row.try_get("", "principal_id").map_err(read)?,
            agent: row.try_get("", "agent_id").map_err(read)?,
            started_at: row.try_get("", "started_at").map_err(read)?,
            egress_domains: row.try_get("", "egress_domains").map_err(read)?,
        }))
    }

    async fn load_credentials(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, LOAD_SQL, [org.into(), principal.into()]);
        let rows = bounded("load_credentials", self.db.query_all_raw(stmt)).await?;
        let read = |e: sea_orm::DbErr| unavailable("load_credentials", &e);
        rows.iter()
            .map(|row| {
                let sealed: Vec<u8> = row.try_get("", "sealed").map_err(read)?;
                Ok(CredentialRow {
                    id: row.try_get("", "id").map_err(read)?,
                    generation: row.try_get("", "generation").map_err(read)?,
                    state: parse_state(row)?,
                    key_id: row.try_get("", "key_id").map_err(read)?,
                    sealed: Zeroizing::new(sealed),
                    display_hosts: row.try_get("", "hosts").map_err(read)?,
                })
            })
            .collect()
    }

    async fn credential_versions(&self, org: Uuid, principal: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
        let stmt = Statement::from_sql_and_values(DatabaseBackend::Postgres, VERSIONS_SQL, [org.into(), principal.into()]);
        let rows = bounded("credential_versions", self.db.query_all_raw(stmt)).await?;
        let read = |e: sea_orm::DbErr| unavailable("credential_versions", &e);
        rows.iter()
            .map(|row| {
                Ok(CredentialVersion {
                    id: row.try_get("", "id").map_err(read)?,
                    generation: row.try_get("", "generation").map_err(read)?,
                    state: parse_state(row)?,
                })
            })
            .collect()
    }

    async fn mark_state(&self, id: Uuid, seen_generation: i64, to: CredentialState) -> Result<bool, StoreError> {
        if !writable_state(to) {
            debug_assert!(false, "the sidecar writes only `unreadable` and `needs_reauthorization`");
            return Ok(false);
        }
        let stmt = Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            MARK_SQL,
            [id.into(), seen_generation.into(), Value::from(to.as_str()), Value::from(UPDATED_BY)],
        );
        let done = bounded("mark_state", self.db.execute_raw(stmt)).await?;
        Ok(done.rows_affected() == 1)
    }

    async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
        let stmt = Statement::from_string(DatabaseBackend::Postgres, COUNT_SQL);
        let rows = bounded("count_by_state", self.db.query_all_raw(stmt)).await?;
        rows.iter()
            .map(|row| Ok((parse_state(row)?, row.try_get("", "n").map_err(|e| unavailable("count_by_state", &e))?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_failure_states_are_writable() {
        assert!(writable_state(CredentialState::Unreadable));
        assert!(writable_state(CredentialState::NeedsReauthorization));
        assert!(!writable_state(CredentialState::Active));
        assert!(!writable_state(CredentialState::Disabled));
    }

    #[test]
    fn the_debug_of_a_credential_row_hides_the_sealed_blob() {
        let row = CredentialRow {
            id: Uuid::nil(),
            generation: 1,
            state: CredentialState::Active,
            key_id: "k".to_owned(),
            sealed: Zeroizing::new(b"SEALED-BYTES".to_vec()),
            display_hosts: vec!["api.test:443".to_owned()],
        };
        let shown = format!("{row:?}");
        assert!(!shown.contains("SEALED") && !shown.contains("83, 69"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_store_call_that_hangs_fails_after_the_bound() {
        let hung = bounded("test", std::future::pending::<Result<(), sea_orm::DbErr>>());
        let result = tokio::time::timeout(STORE_CALL_TIMEOUT * 2, hung).await.expect("the bound ends a hung call");
        assert_eq!(result, Err(StoreError::Unavailable));
        // Positive control: a call that answers in time keeps its value.
        let answered = bounded("test", async {
            tokio::time::sleep(STORE_CALL_TIMEOUT / 2).await;
            Ok::<_, sea_orm::DbErr>(7)
        });
        assert_eq!(answered.await, Ok(7));
        // A database error is the fixed error too.
        let failed = bounded("test", async { Err::<(), _>(sea_orm::DbErr::Custom("boom".to_owned())) });
        assert_eq!(failed.await, Err(StoreError::Unavailable));
    }
}
