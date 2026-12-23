// SPDX-License-Identifier: Apache-2.0

//! The tests of this crate share one Postgres server, so SQL that reads or changes the whole
//! server needs a filter on `current_database()`. Without it a test can pass because of another
//! test, or break one. This test needs no Docker.

#[path = "support/server_wide_sql.rs"]
mod server_wide_sql;

use server_wide_sql::{Exception, scan, server_wide_statements};
use std::path::Path;

const EXCEPTIONS: [Exception; 5] = [
    Exception {
        file: "tool_grants_pg.rs",
        contains: "WHERE $1 = ANY(pg_blocking_pids(pid))",
        reason: "it looks for one blocking pid, and a pid is unique on the server",
    },
    Exception {
        file: "shared_postgres.rs",
        contains: "TO PROGRAM 'kill -INT",
        reason: "it stops a server that only this test uses",
    },
    Exception {
        file: "support/shared_pg.rs",
        contains: "",
        reason: "it owns the shared server",
    },
    Exception {
        file: "server_wide_sql.rs",
        contains: "",
        reason: "the samples below",
    },
    Exception {
        file: "support/server_wide_sql.rs",
        contains: "",
        reason: "the list of the server-wide items",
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

#[test]
fn the_scan_finds_each_form_of_a_statement() {
    let count = |source: &str| server_wide_statements(source).len();
    assert_eq!(count(r#"q("SELECT 1 FROM pg_locks")"#), 1);
    assert_eq!(count("q(\"SELECT 1 \\\n   FROM Pg_Stat_Activity\")"), 1, "a string over two lines, mixed case");
    assert_eq!(count("q(r##\"ALTER \n SYSTEM SET x = \"1\"#\"##)"), 1, "a raw string");
    assert_eq!(count(r#"let q = '"'; f::<'a>("CREATE ROLE x")"#), 1, "a quote character and a lifetime before it");
    assert_eq!(count(r#"let r#type = b'\''; q("DROP ROLE x")"#), 1, "a raw identifier and an escaped quote before it");

    assert_eq!(count(r#"let q = ['\n','"']; q("DROP USER x")"#), 1, "a quote character after an escape");

    assert_eq!(count("// \"SELECT 1 FROM pg_locks\"\n/* \"pg_locks\" /* */ \"pg_locks\" */"), 0, "comments");
    assert_eq!(count(r#"q("SELECT 1 FROM role_grant")"#), 0);

    // A filter in the first statement does not cover the second one.
    let two = server_wide_statements("\n\"SELECT 1 FROM pg_locks WHERE current_database() = 'x'; SELECT 2 FROM pg_locks\"");
    assert_eq!(two.len(), 2);
    assert_eq!(two[1], (2, "SELECT 2 FROM pg_locks".to_string()));
}
