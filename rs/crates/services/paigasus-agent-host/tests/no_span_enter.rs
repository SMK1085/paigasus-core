// SPDX-License-Identifier: Apache-2.0

//! The span-guard ban (SMA-798 spec §7.3, R13). Application code attaches a future to its span
//! with `.instrument(span)`. A guard from `.enter()`, `.entered()` or `Span::enter(` that lives
//! across an `await` puts the span on the wrong task. `in_scope` around a synchronous closure stays
//! allowed: it holds no guard across an `await`.

use std::path::{Path, PathBuf};

/// The banned forms. Each one makes a span guard.
const BANNED: [&str; 3] = [".enter()", ".entered()", "Span::enter("];

/// The banned forms that `line` holds.
fn banned_in(line: &str) -> Vec<&'static str> {
    BANNED.into_iter().filter(|form| line.contains(form)).collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read a source directory") {
        let path = entry.expect("read a directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn the_source_holds_no_span_enter() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    files.sort();
    assert!(files.len() > 10, "the walk found too few files under {}: {files:?}", src.display());
    let mut findings = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read a source file");
        for (n, line) in text.lines().enumerate() {
            for form in banned_in(line) {
                findings.push(format!("{}:{}: {form}", file.strip_prefix(&src).unwrap_or(file).display(), n + 1));
            }
        }
    }
    assert!(
        findings.is_empty(),
        "src/ holds a span guard; attach the future with `.instrument(span)`, or use `in_scope` for synchronous code:\n  {}",
        findings.join("\n  ")
    );
}

#[test]
fn every_guard_form_is_found() {
    assert_eq!(banned_in("let _g = span.enter();"), [".enter()"]);
    assert_eq!(banned_in("let _g = info_span!(\"x\").entered();"), [".entered()"]);
    assert_eq!(banned_in("let _g = tracing::Span::enter(&span);"), ["Span::enter("]);
    assert!(banned_in("span.in_scope(|| work());").is_empty());
    assert!(banned_in("fut.instrument(span).await;").is_empty());
}
