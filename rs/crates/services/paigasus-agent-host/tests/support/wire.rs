// SPDX-License-Identifier: Apache-2.0

//! Helpers that read the raw request bytes of the Anthropic provider.

/// The member names and the objects that the Anthropic provider writes for a cache marker, as
/// they appear in the bytes of a request. The object is the one of `PromptCache::FiveMinutes`
/// or of `PromptCache::OneHour`.
const MEMBER: &str = r#""cache_control":"#;
const OBJECTS: [&str; 3] = [r#"{"type":"ephemeral"}"#, r#"{"ttl":"1h","type":"ephemeral"}"#, r#"{"type":"ephemeral","ttl":"1h"}"#];

/// The request bytes without the `cache_control` members. It removes each member with ONE comma:
/// the comma after the member, or the comma before it when the member is the last of its object.
/// A marker moves between requests, and the rest of the bytes must not: a test compares two
/// requests on the bytes that are left. It panics on a `cache_control` object of another form, so
/// that a change of the provider format fails loud and does not pass as "no marker".
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn without_cache_control(raw: &[u8]) -> Vec<u8> {
    let text = std::str::from_utf8(raw).expect("a request body is UTF-8");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(MEMBER) {
        let object = &rest[at + MEMBER.len()..];
        let Some(object) = OBJECTS.iter().find(|o| object.starts_with(**o)) else {
            panic!("an unknown cache_control object: {}", &object[..object.len().min(60)]);
        };
        let (before, after) = (&rest[..at], &rest[at + MEMBER.len() + object.len()..]);
        if let Some(tail) = after.strip_prefix(',') {
            out.push_str(before);
            rest = tail;
        } else {
            out.push_str(before.strip_suffix(',').unwrap_or(before));
            rest = after;
        }
    }
    out.push_str(rest);
    out.into_bytes()
}
