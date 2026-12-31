// SPDX-License-Identifier: Apache-2.0

//! The reads of the usage store on Postgres (SMA-1156).
//!
//! A read never changes the write side: it has its own pool, it does not write [`StoreHealth`], and
//! it takes no lock that the writer needs.
//!
//! A log line holds the SQLSTATE and the class of an error only.

// The reads that use the error map come in the next commit.
#![allow(dead_code)]

mod pool;

use std::sync::Arc;
use std::time::Duration;

use sea_orm::sqlx::Error;
use sea_orm::sqlx::postgres::{PgConnectOptions, PgPool};
use tokio::time::Instant;

pub use pool::{READ_ACQUIRE_TIMEOUT, READ_CONNECTIONS, READ_STATEMENT_TIMEOUT};

use super::health::StoreHealth;
use super::sql_error::{classify, sqlstate};
use super::writer::IDLE_LIMIT;
use crate::application::warn_limit::WarnLimiter;
use crate::domain::usage_read::UsageReadError;

/// The SQLSTATE `query_canceled`, which the statement timeout gives.
const QUERY_CANCELED: &str = "57014";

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
    /// Opens no connection. It needs a Tokio runtime.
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

    /// The class of the error, and one warn with no part of its text. A missing table stays a
    /// matter of the writer: a read does not call [`StoreHealth::lose_tables`].
    fn failed(&self, error: &Error) -> UsageReadError {
        if let Some(suppressed) = self.warns.admit((), Instant::now()) {
            tracing::warn!(sqlstate = sqlstate(error), class = ?classify(error), suppressed, "a read of the usage store failed");
        }
        read_error(error)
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
