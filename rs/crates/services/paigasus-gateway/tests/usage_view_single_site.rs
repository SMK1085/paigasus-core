// SPDX-License-Identifier: Apache-2.0

//! SMA-1156: a [`UsageView`] is the proof that IAM allowed a scope. Only the code that asked IAM
//! can make one. This test reads the sources and names each file that can call a constructor. It
//! needs no Docker.
//!
//! A test module inside `src/` also counts. Add a file here only when it asks IAM before the call.

use std::path::{Path, PathBuf};

/// The files of `src/` that can name a constructor. The use case asks IAM; the domain file defines
/// them. `test_support.rs` makes views for unit tests and is in the test build only.
const ALLOWED: &[&str] = &["application/usage_read/access.rs", "domain/usage_read.rs", "test_support.rs"];

const CONSTRUCTORS: [&str; 3] = ["after_read_usage", "after_verified_read_usage", "after_read_own_usage"];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("a source directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_the_use_case_makes_a_usage_view() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut callers: Vec<String> = files
        .iter()
        .filter(|path| {
            let text = std::fs::read_to_string(path).expect("a source file");
            CONSTRUCTORS.iter().any(|name| text.contains(name))
        })
        .map(|path| path.strip_prefix(&src).expect("a path below src").to_string_lossy().replace('\\', "/"))
        .collect();
    callers.sort_unstable();
    let lib = std::fs::read_to_string(src.join("lib.rs")).expect("lib.rs");
    assert!(lib.contains("#[cfg(test)]\nmod test_support;"), "test_support.rs must stay out of the release build");
    assert_eq!(callers, ALLOWED, "a new place can make a UsageView without a check by IAM");
}
