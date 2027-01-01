// SPDX-License-Identifier: Apache-2.0

//! What a database error means for a batch (SMA-1148, ruling R11).

use sea_orm::sqlx::Error;
use sea_orm::sqlx::postgres::PgDatabaseError;
use sea_orm::{DbErr, RuntimeErr};

use crate::domain::usage::UsageBackendError;

/// The SQLSTATE `undefined_table`.
pub(crate) const UNDEFINED_TABLE: &str = "42P01";

/// The SQLSTATE of the error, when the server sent one. It holds no value of a record.
pub(crate) fn sqlstate(err: &Error) -> Option<String> {
    match err {
        Error::Database(database) => database.code().map(std::borrow::Cow::into_owned),
        _ => None,
    }
}

/// As [`sqlstate`], for an error of sea-orm.
pub(crate) fn db_sqlstate(err: &DbErr) -> Option<String> {
    match err {
        DbErr::Exec(RuntimeErr::SqlxError(e)) | DbErr::Query(RuntimeErr::SqlxError(e)) | DbErr::Conn(RuntimeErr::SqlxError(e)) => sqlstate(e),
        _ => None,
    }
}

/// The connection is gone: the socket failed, or the server ends the session (SQLSTATE classes `08` and
/// `57P`, for example `57P01` of `pg_terminate_backend` and of a shutdown).
pub(crate) fn lost_connection(err: &Error) -> bool {
    match err {
        Error::Io(_) | Error::Protocol(_) | Error::Tls(_) => true,
        _ => sqlstate(err).is_some_and(|code| code.starts_with("08") || code.starts_with("57P")),
    }
}

/// The server function that reports a row that is not in the bounds of its partition. The text of the
/// message changes with the language of the server; this name does not.
const PARTITION_CHECK: &str = "ExecPartitionCheckEmitError";

/// A row that went to the default partition while the maintainer attached its month. It has the code of
/// a CHECK violation, and it passes on the next try.
fn moved_partition(err: &Error) -> bool {
    let Error::Database(database) = err else { return false };
    database.try_downcast_ref::<PgDatabaseError>().is_some_and(|e| e.routine() == Some(PARTITION_CHECK))
}

/// SQLSTATE classes 22 (data), 23 (constraint) and 54 (limit) refuse the data of the batch, but not
/// [`moved_partition`]. Class
/// 28 (credentials), `42501` (no privilege) and `3D000` (no database) refuse the gateway. Each
/// other error can pass later.
pub(crate) fn classify(err: &Error) -> UsageBackendError {
    let Some(code) = sqlstate(err) else { return UsageBackendError::Retry };
    if moved_partition(err) {
        return UsageBackendError::Retry;
    }
    match code.get(..2) {
        Some("22" | "23" | "54") => UsageBackendError::Rejected,
        Some("28") => UsageBackendError::Refused,
        _ if code == "42501" || code == "3D000" => UsageBackendError::Refused,
        _ => UsageBackendError::Retry,
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::error::Error as StdError;
    use std::fmt;

    use sea_orm::sqlx::error::{DatabaseError, ErrorKind};

    use super::*;

    /// A database error with the given SQLSTATE.
    #[derive(Debug)]
    struct Coded(&'static str);

    impl fmt::Display for Coded {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a database error")
        }
    }

    impl StdError for Coded {}

    impl DatabaseError for Coded {
        fn message(&self) -> &str {
            "a database error"
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.0))
        }

        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> ErrorKind {
            ErrorKind::Other
        }
    }

    #[test]
    fn each_sqlstate_has_its_class() {
        for (code, want) in [
            ("22003", UsageBackendError::Rejected),
            ("22P05", UsageBackendError::Rejected),
            ("23514", UsageBackendError::Rejected),
            ("54000", UsageBackendError::Rejected),
            ("28P01", UsageBackendError::Refused),
            ("42501", UsageBackendError::Refused),
            ("3D000", UsageBackendError::Refused),
            ("40P01", UsageBackendError::Retry),
            ("55P03", UsageBackendError::Retry),
            ("57014", UsageBackendError::Retry),
            ("57P01", UsageBackendError::Retry),
            ("53300", UsageBackendError::Retry),
            ("42P01", UsageBackendError::Retry),
            ("25006", UsageBackendError::Retry),
            ("25P03", UsageBackendError::Retry),
            ("XX000", UsageBackendError::Retry),
        ] {
            assert_eq!(classify(&Error::Database(Box::new(Coded(code)))), want, "{code}");
        }
        assert_eq!(classify(&Error::PoolTimedOut), UsageBackendError::Retry);
    }
}
