// SPDX-License-Identifier: Apache-2.0

//! The span-guard ban (SMA-798 spec §7.3, R13). Application code attaches a future to its span
//! with `.instrument(span)`. A guard from `.enter()`, `.entered()` or `Span::enter(` that lives
//! across an `await` puts the span on the wrong task. `in_scope` around a synchronous closure stays
//! allowed: it holds no guard across an `await`.
//!
//! The scan reads code only: it removes comments, string literals and char literals, then all
//! whitespace. So `span.enter ()` and a call over two lines are found, and a comment is not.

use std::path::{Path, PathBuf};

/// The banned forms, without whitespace. Each one makes a span guard.
const BANNED: [&str; 3] = [".enter()", ".entered()", "Span::enter("];

fn is_ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// `text` with every comment, string literal and char literal replaced by spaces. A newline stays,
/// so the line numbers do not change.
fn code_only(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let blank = |ch: char| if ch == '\n' { '\n' } else { ' ' };
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied();
        if c[i] == '/' && next == Some('/') {
            while i < c.len() && c[i] != '\n' {
                out.push(' ');
                i += 1;
            }
        } else if c[i] == '/' && next == Some('*') {
            // Block comments nest in Rust.
            let mut depth = 0;
            while i < c.len() {
                if c[i] == '/' && c.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if c[i] == '*' && c.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(blank(c[i]));
                    i += 1;
                }
            }
        } else if c[i] == 'r' && (i == 0 || !is_ident(c[i - 1]) || (c[i - 1] == 'b' && (i == 1 || !is_ident(c[i - 2])))) && matches!(next, Some('"' | '#')) {
            // A raw string: r"..." or r#"..."#, also after `b`.
            let mut j = i + 1;
            while c.get(j) == Some(&'#') {
                j += 1;
            }
            if c.get(j) != Some(&'"') {
                out.push(c[i]);
                i += 1;
                continue;
            }
            let hashes = j - i - 1;
            let mut k = j + 1;
            while k < c.len() && !(c[k] == '"' && (1..=hashes).all(|h| c.get(k + h) == Some(&'#'))) {
                k += 1;
            }
            let end = (k + 1 + hashes).min(c.len());
            out.extend(c[i..end].iter().map(|&ch| blank(ch)));
            i = end;
        } else if c[i] == '"' {
            out.push(' ');
            i += 1;
            while i < c.len() && c[i] != '"' {
                let step = if c[i] == '\\' { 2 } else { 1 };
                for _ in 0..step {
                    if i < c.len() {
                        out.push(blank(c[i]));
                        i += 1;
                    }
                }
            }
            if i < c.len() {
                out.push(' ');
                i += 1;
            }
        } else if c[i] == '\'' && next == Some('\\') {
            // An escaped char literal: '\n', '\'', '\u{1F600}'. The search for the closing quote
            // starts after the escaped char, so the quote in '\'' does not end the literal.
            let mut k = i + 3;
            while k < c.len() && c[k] != '\'' {
                k += 1;
            }
            let end = (k + 1).min(c.len());
            out.extend(c[i..end].iter().map(|&ch| blank(ch)));
            i = end;
        } else if c[i] == '\'' && c.get(i + 2) == Some(&'\'') {
            // A char literal such as '"'. Otherwise the quote starts a lifetime, which is code.
            out.push_str("   ");
            i += 3;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

/// The banned forms in the code of `text`, each with its 1-based line.
fn banned_in(text: &str) -> Vec<(usize, &'static str)> {
    let mut compact = String::new();
    let mut lines = Vec::new();
    let mut line = 1;
    for ch in code_only(text).chars() {
        if ch == '\n' {
            line += 1;
        }
        if !ch.is_whitespace() {
            compact.push(ch);
            lines.extend(std::iter::repeat_n(line, ch.len_utf8()));
        }
    }
    let mut found: Vec<(usize, &'static str)> = BANNED
        .into_iter()
        .flat_map(|form| compact.match_indices(form).map(|(at, _)| (lines[at], form)).collect::<Vec<_>>())
        .collect();
    found.sort();
    found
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
        for (n, form) in banned_in(&text) {
            findings.push(format!("{}:{n}: {form}", file.strip_prefix(&src).unwrap_or(file).display()));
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
    assert_eq!(banned_in("let _g = span.enter();"), [(1, ".enter()")]);
    assert_eq!(banned_in("let _g = info_span!(\"x\").entered();"), [(1, ".entered()")]);
    assert_eq!(banned_in("let _g = tracing::Span::enter(&span);"), [(1, "Span::enter(")]);
    assert!(banned_in("span.in_scope(|| work());").is_empty());
    assert!(banned_in("fut.instrument(span).await;").is_empty());
}

#[test]
fn a_guard_call_with_whitespace_is_found() {
    assert_eq!(banned_in("let _g = span.enter ();"), [(1, ".enter()")]);
    assert_eq!(banned_in("let _g = span . entered ( );"), [(1, ".entered()")]);
    assert_eq!(banned_in("let _g = tracing::Span :: enter (&span);"), [(1, "Span::enter(")]);
    assert_eq!(banned_in("let _g = span\n    .enter(\n    );"), [(2, ".enter()")]);
}

#[test]
fn a_comment_or_a_literal_is_not_a_guard_call() {
    assert!(banned_in("// Use .instrument(span), not .enter().\nfut.instrument(span).await;").is_empty());
    assert!(banned_in("/// Never call `.entered()` here.").is_empty());
    assert!(banned_in("/* a /* nested */ Span::enter( */ x();").is_empty());
    assert!(banned_in("let s = \".enter() \\\" .entered()\";").is_empty());
    assert!(banned_in("let s = r#\"say \".enter()\" here\"#;").is_empty());
    assert!(banned_in("let s = br\".enter()\";").is_empty());
}

#[test]
fn the_scan_resumes_after_a_comment_or_a_literal() {
    // The code after each literal or comment is still read.
    assert_eq!(banned_in("let q = '\"'; let _g = span.enter();"), [(1, ".enter()")]);
    assert_eq!(banned_in("let q = '\\''; let _g = span.enter();"), [(1, ".enter()")]);
    // An escaped apostrophe does not end the literal. Then the '"' after it is a char literal, not
    // the start of a string that hides the guard call.
    assert_eq!(banned_in("let a = ['\\'','\"']; let _g = span.enter();"), [(1, ".enter()")]);
    assert_eq!(banned_in("fn f<'a>(s: &'a Span) { let _g = s.enter(); }"), [(1, ".enter()")]);
    assert_eq!(banned_in("let s = \"x\"; // .enter()\nlet _g = span.entered();"), [(2, ".entered()")]);
    assert_eq!(banned_in("let s = r\"x\"; /* .enter() */ let _g = span.enter();"), [(1, ".enter()")]);
}
