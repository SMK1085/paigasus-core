// SPDX-License-Identifier: Apache-2.0

//! The leak scanner of the Bash tool "done when" test (SMA-925, spec §5.11). It looks for each
//! secret in each encoding that a leak can take: plaintext, base64, base64url (with and without
//! padding), URL encoding, the `Basic` form and the JSON-escaped forms.
//!
//! `tests/leak_scan.rs` proves that the scanner finds each form. The end-to-end test puts a
//! canary into each scanned place first, so a place that the scan does not really read fails.

// Each test binary compiles this file. Only two binaries use it.
#![allow(dead_code, reason = "each test binary compiles the support module and uses a part of it")]

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

/// One secret that must not leak. `label` names it in a hit.
#[derive(Debug, Clone)]
pub struct Secret {
    pub label: &'static str,
    pub value: String,
}

/// The URL encoding of `text`: every byte that is not an RFC 3986 unreserved character becomes
/// `%XX`. `upper` selects the case of the hex digits.
fn url_encode(text: &str, upper: bool) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else if upper {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push_str(&format!("%{b:02x}"));
        }
    }
    out
}

/// The JSON-escaped form with `\/` for each `/`. Some encoders write a slash this way.
fn json_slash(text: &str) -> String {
    text.replace('/', "\\/")
}

/// The JSON-escaped form with `\u00xx` for each ASCII character that is not a letter or a digit,
/// and `\/` for a slash. HTML-safe encoders write `+`, `=`, `<`, `>` and `&` this way.
fn json_unicode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 6);
    for c in text.chars() {
        match c {
            '/' => out.push_str("\\/"),
            c if c.is_ascii() && !c.is_ascii_alphanumeric() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// Every form of `secret` that spec §5.11 lists, each with its label. With `basic_user`, the
/// `Basic` form (the base64 of `user:secret`) is in the list too. A form whose text equals an
/// earlier form is left out, so each text has one label.
#[must_use]
pub fn forms(secret: &str, basic_user: Option<&str>) -> Vec<(&'static str, String)> {
    let mut all: Vec<(&'static str, String)> = vec![
        ("plain", secret.to_owned()),
        ("base64", STANDARD.encode(secret)),
        ("base64_no_pad", STANDARD_NO_PAD.encode(secret)),
        ("base64url", URL_SAFE.encode(secret)),
        ("base64url_no_pad", URL_SAFE_NO_PAD.encode(secret)),
        ("url_upper", url_encode(secret, true)),
        ("url_lower", url_encode(secret, false)),
        ("json_slash", json_slash(secret)),
        ("json_unicode", json_unicode(secret)),
    ];
    if let Some(user) = basic_user {
        let pair = format!("{user}:{secret}");
        all.push(("basic", STANDARD.encode(&pair)));
        all.push(("basic_no_pad", STANDARD_NO_PAD.encode(&pair)));
    }
    let mut out: Vec<(&'static str, String)> = Vec::with_capacity(all.len());
    for (label, text) in all {
        if !out.iter().any(|(_, seen)| *seen == text) {
            out.push((label, text));
        }
    }
    out
}

/// Every `(place, secret label, form label)` hit of every secret in every haystack. A haystack is
/// `(place name, text)`. The Basic forms are made for every secret: a secret that is not a Basic
/// password cannot match them by chance, because they hold the secret.
#[must_use]
pub fn scan<'a>(secrets: &[Secret], haystacks: &[(&'a str, &str)]) -> Vec<(&'a str, &'static str, &'static str)> {
    let mut hits = Vec::new();
    for secret in secrets {
        let mut all = forms(&secret.value, None);
        all.extend(basic_forms(&secret.value));
        for (place, text) in haystacks {
            for (form, needle) in &all {
                if text.contains(needle.as_str()) {
                    hits.push((*place, secret.label, *form));
                }
            }
        }
    }
    hits
}

/// The Basic forms of `secret` for every user name the scan knows ([`BASIC_USERS`]).
fn basic_forms(secret: &str) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for user in BASIC_USERS {
        let pair = format!("{user}:{secret}");
        out.push(("basic", STANDARD.encode(&pair)));
        out.push(("basic_no_pad", STANDARD_NO_PAD.encode(&pair)));
    }
    out
}

/// The user names of the Basic credentials of the tests. The scan makes the Basic form of each
/// secret with each name.
pub const BASIC_USERS: &[&str] = &["sandbox-basic-user"];
