// SPDX-License-Identifier: Apache-2.0

//! Finds SQL in the test sources that reads or changes the whole Postgres server. The tests share
//! one server ([`crate::postgres`]), so such SQL can see or break another test.
//!
//! The scan reads every string literal of every `.rs` file. It skips comments. It splits a literal
//! at `;`, and each part with a server-wide item must contain `current_database()`. SQL that is
//! built from several literals is judged for each literal alone. Each crate
//! scans its own `tests` directory with its own list of exceptions.

use std::path::{Path, PathBuf};

/// Names that are about the whole server. The case does not matter.
const NAMES: [&str; 7] = [
    "pg_stat_activity",
    "pg_locks",
    "pg_stat_database",
    "pg_prepared_xacts",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
];

/// Statements that are about the whole server. Only upper case counts: in lower case the words are
/// also normal text, for example a message "create user". So SQL in lower case is not found.
const STATEMENTS: [&str; 12] = [
    "ALTER SYSTEM",
    "CREATE ROLE",
    "ALTER ROLE",
    "DROP ROLE",
    "CREATE USER",
    "ALTER USER",
    "DROP USER",
    "CREATE DATABASE",
    "ALTER DATABASE",
    "DROP DATABASE",
    "CREATE TABLESPACE",
    "TO PROGRAM",
];

/// SQL that may be server-wide without a filter.
pub struct Exception {
    /// The path below the scanned directory.
    pub file: &'static str,
    /// A part of the statement. An empty string means the whole file.
    pub contains: &'static str,
    /// Why it is safe.
    pub reason: &'static str,
}

/// The result of [`scan`].
#[derive(Default)]
pub struct Scan {
    /// The number of statements that are server-wide and have the filter.
    pub filtered: usize,
    /// `file:line: statement` for each statement without a filter and without an exception.
    pub violations: Vec<String>,
    /// The exceptions that match nothing.
    pub unused: Vec<String>,
}

impl Scan {
    /// Panics on a violation, on an unused exception, and when fewer than `floor` statements have
    /// the filter. A low number means that the scan is broken or reads the wrong directory.
    pub fn assert_clean(&self, floor: usize) {
        assert!(
            self.violations.is_empty(),
            "SQL about the whole Postgres server without `current_database()`. The tests share one server. Add the \
             filter, or give the test its own server and add an exception with a reason. The scan also finds a \
             message that names such a view, for example \"read pg_locks\": use other words there.\n{}",
            self.violations.join("\n")
        );
        assert!(self.unused.is_empty(), "exceptions that match nothing, remove them:\n{}", self.unused.join("\n"));
        assert!(self.filtered >= floor, "the scan found {} filtered statements, expected at least {floor}", self.filtered);
    }
}

/// Scans every `.rs` file below `dir`.
pub fn scan(dir: &Path, exceptions: &[Exception]) -> Scan {
    let mut files = Vec::new();
    rust_files(dir, &mut files);
    files.sort();
    let mut result = Scan::default();
    let mut used = vec![false; exceptions.len()];
    for path in files {
        let file = path.strip_prefix(dir).expect("a file below the directory").to_string_lossy().replace('\\', "/");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for (line, statement) in server_wide_statements(&source) {
            if let Some(i) = exceptions.iter().position(|e| e.file == file && statement.contains(e.contains)) {
                used[i] = true;
            } else if statement.to_ascii_lowercase().contains("current_database()") {
                result.filtered += 1;
            } else {
                result.violations.push(format!("{file}:{line}: {statement}"));
            }
        }
    }
    let unused = exceptions.iter().zip(used).filter(|(_, used)| !used);
    result.unused = unused.map(|(e, _)| format!("{} {:?} ({})", e.file, e.contains, e.reason)).collect();
    result
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
}

/// The server-wide statements of one source, each with the line where its literal starts. White
/// space is reduced to one space.
pub fn server_wide_statements(source: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (line, literal) in string_literals(source) {
        for part in literal.split(';') {
            let statement = part.split_whitespace().collect::<Vec<_>>().join(" ");
            let lower = statement.to_ascii_lowercase();
            if NAMES.iter().any(|name| lower.contains(name)) || STATEMENTS.iter().any(|words| statement.contains(words)) {
                found.push((line, statement));
            }
        }
    }
    found
}

/// The string literals of a Rust source with their line numbers. Escapes stay as they are, except
/// that `\n`, `\t` and an escaped line end become a space.
fn string_literals(source: &str) -> Vec<(usize, String)> {
    let c: Vec<char> = source.chars().collect();
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    let mut found = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < c.len() {
        let start = i;
        if at(i) == '/' && at(i + 1) == '/' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
        } else if at(i) == '/' && at(i + 1) == '*' {
            let mut depth = 1;
            i += 2;
            while i < c.len() && depth > 0 {
                match (at(i), at(i + 1)) {
                    ('/', '*') => (depth, i) = (depth + 1, i + 2),
                    ('*', '/') => (depth, i) = (depth - 1, i + 2),
                    _ => i += 1,
                }
            }
        } else if at(i) == '\'' {
            // A character, or a lifetime. Only a character can hide a quote.
            i += match (at(i + 1), at(i + 2)) {
                ('\\', _) => 4 + c[(i + 3).min(c.len())..].iter().take_while(|x| **x != '\'').count(),
                (_, '\'') => 3,
                _ => 1,
            };
        } else if at(i) == '"' {
            let mut text = String::new();
            i += 1;
            while i < c.len() && c[i] != '"' {
                if c[i] == '\\' {
                    text.push(if matches!(at(i + 1), 'n' | 't' | '\n') { ' ' } else { at(i + 1) });
                    i += 2;
                } else {
                    text.push(c[i]);
                    i += 1;
                }
            }
            i += 1;
            found.push((line, text));
        } else if at(i) == 'r' && matches!(at(i + 1), '"' | '#') {
            let hashes = c[i + 1..].iter().take_while(|h| **h == '#').count();
            i += 1 + hashes;
            // `r#name` is an identifier.
            if at(i) == '"' {
                i += 1;
                let text = i;
                while i < c.len() && !(c[i] == '"' && (1..=hashes).all(|n| at(i + n) == '#')) {
                    i += 1;
                }
                found.push((line, c[text..i].iter().collect()));
                i += 1 + hashes;
            }
        } else {
            i += 1;
        }
        i = i.min(c.len());
        line += c[start..i].iter().filter(|x| **x == '\n').count();
    }
    found
}
