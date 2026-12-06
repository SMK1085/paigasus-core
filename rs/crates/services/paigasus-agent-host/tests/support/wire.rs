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

/// The byte range of one JSON value in a request body.
pub type Span = std::ops::Range<usize>;

fn skip_ws(raw: &[u8], mut i: usize) -> usize {
    while raw.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

/// The end of the JSON value that starts at `start`.
fn value_end(raw: &[u8], start: usize) -> usize {
    let mut i = start;
    match raw[i] {
        b'"' => {
            i += 1;
            while raw[i] != b'"' {
                i += if raw[i] == b'\\' { 2 } else { 1 };
            }
            i + 1
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            loop {
                match raw[i] {
                    b'"' => {
                        i = value_end(raw, i);
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return i + 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        _ => {
            while i < raw.len() && !matches!(raw[i], b',' | b']' | b'}') && !raw[i].is_ascii_whitespace() {
                i += 1;
            }
            i
        }
    }
}

/// The span of the whole body.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn whole(raw: &[u8]) -> Span {
    let start = skip_ws(raw, 0);
    start..value_end(raw, start)
}

/// The members of the JSON object at `span`, in byte order: the key and the span of the value.
/// It reads the bytes, so it does not depend on the key order that the provider writes (R11a).
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn members(raw: &[u8], span: Span) -> Vec<(String, Span)> {
    assert_eq!(raw[span.start], b'{', "not an object at {}", span.start);
    let mut out = Vec::new();
    let mut i = skip_ws(raw, span.start + 1);
    while raw[i] != b'}' {
        let key_end = value_end(raw, i);
        let key: String = serde_json::from_slice(&raw[i..key_end]).expect("a member key");
        i = skip_ws(raw, key_end);
        assert_eq!(raw[i], b':', "no colon after {key}");
        let start = skip_ws(raw, i + 1);
        let end = value_end(raw, start);
        out.push((key, start..end));
        i = skip_ws(raw, end);
        if raw[i] == b',' {
            i = skip_ws(raw, i + 1);
        }
    }
    out
}

/// The span of the member `name` of the object at `span`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn member_span(raw: &[u8], span: Span, name: &str) -> Span {
    members(raw, span)
        .into_iter()
        .find(|(k, _)| k == name)
        .map(|(_, s)| s)
        .unwrap_or_else(|| panic!("no member {name}: {}", String::from_utf8_lossy(raw)))
}

/// The items of the JSON array at `span`, in order.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn items(raw: &[u8], span: Span) -> Vec<Span> {
    assert_eq!(raw[span.start], b'[', "not an array at {}", span.start);
    let mut out = Vec::new();
    let mut i = skip_ws(raw, span.start + 1);
    while raw[i] != b']' {
        let end = value_end(raw, i);
        out.push(i..end);
        i = skip_ws(raw, end);
        if raw[i] == b',' {
            i = skip_ws(raw, i + 1);
        }
    }
    out
}

/// The spans of the messages of a request body.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn message_spans(raw: &[u8]) -> Vec<Span> {
    items(raw, member_span(raw, whole(raw), "messages"))
}

/// The value bytes of every top-level member except the listed ones, sorted by key.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn other_members<'a>(raw: &'a [u8], except: &[&str]) -> Vec<(String, &'a [u8])> {
    let mut out: Vec<(String, &[u8])> = members(raw, whole(raw)).into_iter().filter(|(k, _)| !except.contains(&k.as_str())).map(|(k, s)| (k, &raw[s])).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}
