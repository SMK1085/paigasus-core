// SPDX-License-Identifier: Apache-2.0

//! The reads of the usage store on Postgres (SMA-1156).
//!
//! A read never changes the write side: it has its own pool, it does not write [`StoreHealth`], and
//! it takes no lock that the writer needs.
//!
//! A log line holds the SQLSTATE and the class of an error only.

mod facets;
mod pool;
mod records;
mod report;
mod scope;
mod shared;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sea_orm::sqlx::pool::PoolConnection;
use sea_orm::sqlx::postgres::{PgConnectOptions, PgPool};
use sea_orm::sqlx::{Connection as _, Error, Postgres, QueryBuilder, Row as _};
use tokio::time::Instant;
use uuid::Uuid;

pub use pool::{READ_ACQUIRE_TIMEOUT, READ_CONNECTIONS, READ_STATEMENT_TIMEOUT};

use super::health::StoreHealth;
use super::sql_error::{classify, sqlstate};
use super::writer::IDLE_LIMIT;
use crate::application::warn_limit::WarnLimiter;
use crate::domain::usage_read::{Facets, FacetsQuery, RecordPage, RecordsQuery, ReportQuery, StoredRecord, UsageReadError, UsageReader, UsageReport, UsageView};

/// The SQLSTATE `query_canceled`, which the statement timeout gives.
const QUERY_CANCELED: &str = "57014";

/// The statements of one read see one state of the database, and they cannot write (ruling R9).
const SNAPSHOT: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY";

/// The start of a statement of the plan tests.
const EXPLAIN: &str = "EXPLAIN (FORMAT JSON) ";

/// At most one warn of a failed read in each window.
const WARN_WINDOW: Duration = Duration::from_secs(60);

/// The class of a database error for the caller of a read.
fn read_error(error: &Error) -> UsageReadError {
    match error {
        Error::Decode(_) | Error::ColumnDecode { .. } | Error::ColumnNotFound(_) | Error::ColumnIndexOutOfBounds { .. } | Error::TypeNotFound { .. } => UsageReadError::InvalidData,
        _ if sqlstate(error).as_deref() == Some(QUERY_CANCELED) => UsageReadError::TooSlow,
        _ => UsageReadError::Unavailable,
    }
}

/// The reader of one replica.
pub struct PgUsageReader {
    pool: PgPool,
    health: Arc<StoreHealth>,
    warns: WarnLimiter<()>,
}

impl PgUsageReader {
    /// Opens no connection.
    #[must_use]
    pub fn new(options: PgConnectOptions, health: Arc<StoreHealth>) -> Self {
        Self::with_limits(options, health, READ_STATEMENT_TIMEOUT, IDLE_LIMIT)
    }

    /// As [`Self::new`], with another statement timeout and another idle limit. For tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_limits(options: PgConnectOptions, health: Arc<StoreHealth>, statement_timeout: Duration, idle_limit: Duration) -> Self {
        PgUsageReader {
            pool: pool::read_pool(options, statement_timeout, idle_limit),
            health,
            warns: WarnLimiter::new(WARN_WINDOW),
        }
    }

    /// The pool, for tests of its sessions.
    #[doc(hidden)]
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// A connection for one read. While the migration is not done, or after a loss of the tables,
    /// none opens.
    async fn connection(&self) -> Result<PoolConnection<Postgres>, UsageReadError> {
        if !self.health.migrated() {
            return Err(UsageReadError::Unavailable);
        }
        self.pool.acquire().await.map_err(|e| self.failed(&e))
    }

    /// The plan of the real statement of a report, as JSON, for the plan tests.
    #[doc(hidden)]
    pub async fn explain_report(&self, view: &UsageView, query: &ReportQuery) -> Result<String, Error> {
        self.explain(report::statement(EXPLAIN, view, query)).await
    }

    /// As [`Self::explain_report`], for one page of the record list.
    #[doc(hidden)]
    pub async fn explain_records(&self, view: &UsageView, query: &RecordsQuery) -> Result<String, Error> {
        self.explain(records::page_statement(EXPLAIN, view, query)).await
    }

    /// As [`Self::explain_report`], for one record. The id must be a UUIDv7.
    #[doc(hidden)]
    pub async fn explain_record(&self, view: &UsageView, id: Uuid) -> Result<String, Error> {
        let statement = records::record_statement(EXPLAIN, view, id).ok_or(Error::RowNotFound)?;
        self.explain(statement).await
    }

    async fn explain(&self, mut statement: QueryBuilder<Postgres>) -> Result<String, Error> {
        // The plan is a `json` value. Its bytes are the text.
        statement.build().persistent(false).fetch_one(&self.pool).await?.try_get_unchecked(0)
    }

    /// The class of the error, and one warn with no part of its text. A missing table stays a
    /// matter of the writer: a read does not call [`StoreHealth::lose_tables`].
    fn failed(&self, error: &Error) -> UsageReadError {
        if let Some(suppressed) = self.warns.admit((), Instant::now()) {
            tracing::warn!(sqlstate = sqlstate(error), class = ?classify(error), suppressed, "a read of the usage store failed");
        }
        read_error(error)
    }
}

#[async_trait]
impl UsageReader for PgUsageReader {
    async fn report(&self, view: &UsageView, query: &ReportQuery) -> Result<UsageReport, UsageReadError> {
        let mut connection = self.connection().await?;
        let mut snapshot = connection.begin_with(SNAPSHOT).await.map_err(|e| self.failed(&e))?;
        let report = report::read(&mut snapshot, view, query).await.map_err(|e| self.failed(&e))?;
        snapshot.commit().await.map_err(|e| self.failed(&e))?;
        Ok(report)
    }

    async fn facets(&self, view: &UsageView, query: &FacetsQuery) -> Result<Facets, UsageReadError> {
        let mut connection = self.connection().await?;
        let mut snapshot = connection.begin_with(SNAPSHOT).await.map_err(|e| self.failed(&e))?;
        let facets = facets::read(&mut snapshot, view, query).await.map_err(|e| self.failed(&e))?;
        snapshot.commit().await.map_err(|e| self.failed(&e))?;
        Ok(facets)
    }

    async fn records(&self, view: &UsageView, query: &RecordsQuery) -> Result<RecordPage, UsageReadError> {
        let mut connection = self.connection().await?;
        let mut snapshot = connection.begin_with(SNAPSHOT).await.map_err(|e| self.failed(&e))?;
        let page = records::read_page(&mut snapshot, view, query).await.map_err(|e| self.failed(&e))?;
        snapshot.commit().await.map_err(|e| self.failed(&e))?;
        Ok(page)
    }

    async fn record(&self, view: &UsageView, id: Uuid) -> Result<Option<StoredRecord>, UsageReadError> {
        // An id that cannot name a record opens no connection.
        if !self.health.migrated() {
            return Err(UsageReadError::Unavailable);
        }
        let Some(statement) = records::record_statement("", view, id) else { return Ok(None) };
        let mut connection = self.connection().await?;
        let mut snapshot = connection.begin_with(SNAPSHOT).await.map_err(|e| self.failed(&e))?;
        let record = records::read_one(&mut snapshot, view, statement).await.map_err(|e| self.failed(&e))?;
        snapshot.commit().await.map_err(|e| self.failed(&e))?;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_error_has_its_class() {
        assert_eq!(read_error(&Error::PoolTimedOut), UsageReadError::Unavailable);
        assert_eq!(read_error(&Error::RowNotFound), UsageReadError::Unavailable);
        assert_eq!(read_error(&Error::Decode("x".into())), UsageReadError::InvalidData);
        assert_eq!(read_error(&Error::ColumnNotFound("x".into())), UsageReadError::InvalidData);
    }
}
