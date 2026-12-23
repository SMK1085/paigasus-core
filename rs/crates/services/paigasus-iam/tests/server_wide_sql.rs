// SPDX-License-Identifier: Apache-2.0

//! The tests of this crate share one Postgres server, so SQL that reads or changes the whole
//! server needs a filter on `current_database()`. Without it a test can pass because of another
//! test, or break one. This test needs no Docker.

use paigasus_test_docker::server_wide_sql::{Exception, scan};
use std::path::Path;

const EXCEPTIONS: [Exception; 2] = [
    Exception {
        file: "tool_grants_pg.rs",
        contains: "WHERE $1 = ANY(pg_blocking_pids(pid))",
        reason: "it looks for one blocking pid, and a pid is unique on the server",
    },
    Exception {
        file: "shared_postgres.rs",
        contains: "PROGRAM 'kill -INT",
        reason: "it stops a server that only this test uses",
    },
];

/// The number of filtered statements that must be there. A lower number means that the scan is
/// broken or that it reads the wrong directory. Lower it only when such tests are removed.
const FLOOR: usize = 9;

#[test]
fn server_wide_sql_has_a_filter_on_its_database() {
    let result = scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &EXCEPTIONS);
    assert!(
        result.violations.is_empty(),
        "SQL about the whole Postgres server without `current_database()`. The tests share one server. Add the \
         filter, or use `start_own_migrated_postgres` and add an exception with a reason:\n{}",
        result.violations.join("\n")
    );
    assert!(result.unused.is_empty(), "exceptions that match nothing, remove them:\n{}", result.unused.join("\n"));
    assert!(result.filtered >= FLOOR, "the scan found {} filtered statements, expected at least {FLOOR}", result.filtered);
}
