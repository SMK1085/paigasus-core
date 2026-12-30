// SPDX-License-Identifier: Apache-2.0

//! The agent host seals the credential of an external agent, and it never opens one (SMA-1045 spec
//! 5.7). This test fails when `src/` names the open side of `paigasus_model_seal`.
//!
//! A cargo feature cannot give this proof, because a workspace build unites the features of all
//! crates. The test compares text, so an alias can go around it. The real protection is that the host
//! never gets a private key.

use std::path::{Path, PathBuf};

const CRATE: &str = "paigasus_model_seal";
const OPEN_FN: &str = "open_agent_credential";
/// The names that open a blob, and the two forms that hide a name: a glob and a new name.
const BANNED: [&str; 5] = ["KeyRing", "open", OPEN_FN, "*", "as"];

/// The words of `text`. Each `*` is a word too.
fn words(text: &str) -> Vec<String> {
    let spaced = text.replace('*', " * ");
    spaced
        .split(|c: char| c != '*' && c != '_' && !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Each banned word from a place with the name of the seal library to the next `;`, and
/// [`OPEN_FN`] in each place. The key ring of the credential vault is a different type, and it is
/// permitted.
fn violations(text: &str) -> Vec<String> {
    let mut found: Vec<String> = words(text).into_iter().filter(|word| word == OPEN_FN).collect();
    for (at, _) in text.match_indices(CRATE) {
        // A comment in the list of a `use` can hold a `;`.
        let code: Vec<&str> = text[at..].lines().map(|line| line.split("//").next().unwrap_or_default()).collect();
        let code = code.join("\n");
        let statement = code.split(';').next().unwrap_or_default();
        found.extend(
            words(statement)
                .into_iter()
                .filter(|word| BANNED.contains(&word.as_str()))
                .map(|word| format!("{word} in `{statement}`")),
        );
    }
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
fn the_agent_host_never_names_the_open_side_of_the_seal_library() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    files.sort();
    assert!(files.len() > 50, "the walk found too few files under {}: {files:?}", src.display());
    let (mut uses, mut findings) = (0, Vec::new());
    for file in &files {
        let text = std::fs::read_to_string(file).expect("read a source file");
        uses += text.matches(CRATE).count();
        findings.extend(violations(&text).into_iter().map(|v| format!("{}: {v}", file.strip_prefix(&src).unwrap_or(file).display())));
    }
    assert!(uses > 0, "src/ does not name {CRATE}, so the test proves nothing");
    assert!(
        findings.is_empty(),
        "the agent host must not open a credential, and must not hide a name of {CRATE}:\n  {}",
        findings.join("\n  ")
    );
}

/// A dependency with a new name hides the name of the crate from the test above.
#[test]
fn no_manifest_gives_the_seal_library_a_new_name() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    // A dependency of the workspace can have a new name too.
    for manifest in [crate_dir.join("Cargo.toml"), crate_dir.join("../../../Cargo.toml")] {
        let text = std::fs::read_to_string(&manifest).unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
        assert!(text.contains("\npaigasus-model-seal = "), "{} does not name the seal library", manifest.display());
        let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().replace('\'', "\"");
        assert!(!compact.contains("package=\"paigasus-model-seal\""), "{} gives the seal library a new name", manifest.display());
    }
}

#[test]
fn each_form_of_the_open_side_is_found() {
    for bad in [
        "use paigasus_model_seal::KeyRing;",
        "use paigasus_model_seal::{\n    KeyId,\n    open,\n};",
        "use paigasus_model_seal::{\n    KeyId, // the id; not a key\n    open,\n};",
        "use paigasus_model_seal::*;",
        "use paigasus_model_seal as s;",
        "let x = paigasus_model_seal::open_agent_credential(&r, &a, b);",
        // The name of the function with no name of the crate.
        "let x = seal::open_agent_credential(&r, &a, b);",
    ] {
        assert!(!violations(bad).is_empty(), "{bad}");
    }
    // The KeyRing of the vault, and a file open.
    assert_eq!(
        violations("use paigasus_egress_core::{KeyRing, OpenError};\nstd::fs::File::open(p);\nuse paigasus_model_seal::{KeyId, seal_agent_credential};"),
        Vec::<String>::new()
    );
}
