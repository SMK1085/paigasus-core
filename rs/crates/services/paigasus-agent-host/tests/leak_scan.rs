// SPDX-License-Identifier: Apache-2.0

//! The proof of the leak scanner of the Bash tool "done when" test (SMA-925, spec §5.11). Each
//! encoding of a secret, put alone into a text, must be found with its own form label. The scan
//! runs in memory, so this test needs no Docker and runs in the ordinary `:test` task.

mod support;

use support::leak_scan::{BASIC_USERS, Secret, forms, scan};

/// A secret with `+`, `/` and `=`, so that the encodings differ from the plaintext.
const BRIEF: &str = "ab+c/d=eFGHijklmnopqrstuvwxyz012345";
/// A secret with `+`, `/` and `=` whose base64 also holds a `+` (from `~~~`). The base64 of
/// [`BRIEF`] has no `+` and no `/`, so its base64url form equals its base64 form.
const SYMBOLS: &str = "ab+c/d=e~~~FGHijklmnopqrstuvwxyz012345";
/// A secret of 32 letters and digits.
const ALNUM: &str = "Q7w2E9r4T1y6U3i8O5p0A2s7D4f9G1h6";

fn secret(label: &'static str, value: &str) -> Secret {
    Secret { label, value: value.to_owned() }
}

/// Each form of `value`, put alone between two words, is found, and the hit names the form.
fn every_form_is_found(label: &'static str, value: &str) {
    let secrets = [secret(label, value)];
    let all = forms(value, Some(BASIC_USERS[0]));
    assert!(all.len() >= 3, "{label}: too few distinct forms: {all:?}");
    for (form, text) in &all {
        let hay = format!("before {text} after");
        let hits = scan(&secrets, &[("place", hay.as_str())]);
        assert!(
            hits.iter().any(|(place, l, f)| *place == "place" && *l == label && f == form),
            "{label}: the form {form} ({text}) was not found with its label; hits: {hits:?}"
        );
    }
}

#[test]
fn the_scanner_finds_every_form() {
    every_form_is_found("brief", BRIEF);
    every_form_is_found("symbols", SYMBOLS);
    every_form_is_found("alnum", ALNUM);

    // The secret with symbols has a distinct text for each listed encoding.
    let labels: Vec<&str> = forms(SYMBOLS, Some(BASIC_USERS[0])).iter().map(|(l, _)| *l).collect();
    for want in [
        "plain",
        "base64",
        "base64_no_pad",
        "base64url",
        "base64url_no_pad",
        "url_upper",
        "url_lower",
        "json_slash",
        "json_unicode",
        "basic",
    ] {
        assert!(labels.contains(&want), "the symbol secret has no distinct {want} form: {labels:?}");
    }
    // The JSON forms use the escapes of spec §5.11.
    let json = forms(SYMBOLS, None).into_iter().find(|(l, _)| *l == "json_unicode").expect("a json_unicode form").1;
    assert!(json.contains("\\/") && json.contains("\\u002b") && json.contains("\\u003d"), "{json}");
}

#[test]
fn the_scanner_finds_nothing_in_clean_text() {
    let secrets = [secret("brief", BRIEF), secret("symbols", SYMBOLS), secret("alnum", ALNUM)];
    let clean = "PATH=/usr/bin HOME=/workspace HTTPS_PROXY=http://127.0.0.1:3128 API_TOKEN=paigasus-egress-placeholder {\"stdout\":\"200\"}";
    let hits = scan(&secrets, &[("env", clean), ("empty", "")]);
    assert!(hits.is_empty(), "clean text gave hits: {hits:?}");
    // A part of a secret is not a hit.
    let part = &SYMBOLS[..SYMBOLS.len() - 1];
    assert!(scan(&secrets, &[("part", part)]).is_empty(), "a prefix of a secret is not a hit");
}
