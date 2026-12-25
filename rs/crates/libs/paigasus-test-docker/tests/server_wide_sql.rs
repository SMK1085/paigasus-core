// SPDX-License-Identifier: Apache-2.0

//! The scanner for SQL about the whole Postgres server (`src/server_wide_sql.rs`).
#![cfg(feature = "postgres")]

use paigasus_test_docker::server_wide_sql::{Exception, scan, server_wide_statements};
use std::path::Path;

#[test]
fn the_scan_finds_each_form_of_a_statement() {
    let count = |source: &str| server_wide_statements(source).len();
    assert_eq!(count(r#"q("SELECT 1 FROM pg_locks")"#), 1);
    assert_eq!(count("q(\"SELECT 1 \\\n   FROM Pg_Stat_Activity\")"), 1, "a string over two lines, mixed case");
    assert_eq!(count("q(r##\"ALTER \n SYSTEM SET x = \"1\"#\"##)"), 1, "a raw string");
    assert_eq!(count(r#"let q = '"'; f::<'a>("CREATE ROLE x")"#), 1, "a quote character and a lifetime before it");
    assert_eq!(count(r#"let r#type = b'\''; q("DROP ROLE x")"#), 1, "a raw identifier and an escaped quote before it");

    assert_eq!(count(r#"let q = ['\n','"']; q("DROP USER x")"#), 1, "a quote character after an escape");

    assert_eq!(count(r#"r.expect("create user"); r.expect("alter role")"#), 0, "text in lower case");
    assert_eq!(count("// \"SELECT 1 FROM pg_locks\"\n/* \"pg_locks\" /* */ \"pg_locks\" */"), 0, "comments");
    assert_eq!(count(r#"q("SELECT 1 FROM role_grant")"#), 0);

    // A filter in the first statement does not cover the second one.
    let two = server_wide_statements("\n\"SELECT 1 FROM pg_locks WHERE current_database() = 'x'; SELECT 2 FROM pg_locks\"");
    assert_eq!(two.len(), 2);
    assert_eq!(two[1], (2, "SELECT 2 FROM pg_locks".to_string()));
}

/// The case of the filter does not matter. A violation keeps the original text.
#[test]
fn the_scan_accepts_the_filter_in_each_case() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("server_wide_sql_case");
    std::fs::create_dir_all(&dir).unwrap();
    let source = r#"
        q("SELECT 1 FROM pg_locks WHERE d = current_database()");
        q("SELECT 2 FROM pg_locks WHERE d = CURRENT_DATABASE()");
        q("SELECT 3 FROM Pg_Locks");
        q("SELECT 4 FROM pg_locks WHERE pid = 1");
    "#;
    std::fs::write(dir.join("sample.rs"), source).unwrap();
    let exception = |contains| Exception {
        file: "sample.rs",
        contains,
        reason: "a sample",
    };
    let result = scan(&dir, &[exception("WHERE pid = 1"), exception("no such text")]);
    assert_eq!(result.filtered, 2);
    assert_eq!(result.violations, ["sample.rs:4: SELECT 3 FROM Pg_Locks"]);
    assert_eq!(result.unused, [r#"sample.rs "no such text" (a sample)"#]);
}
