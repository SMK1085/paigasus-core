// SPDX-License-Identifier: Apache-2.0

//! Finds one top-level key of a request body, for the byte edits of the model rewrite
//! (SMA-986) and of the usage option (SMA-1155). A small tokenizer reads the top-level
//! object. It skips strings (with their escapes) and nested values. It parses and writes no value.

use std::ops::Range;

/// What `member` finds for one key of the top-level object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Member {
    Absent,
    /// The byte range of the raw value, with no whitespace around it.
    One(Range<usize>),
    Duplicate,
}

/// The index after the closing quote of the string that starts at `start` (a `"`).
fn string_end(body: &[u8], start: usize) -> Option<usize> {
    let mut j = start + 1;
    while j < body.len() {
        match body[j] {
            b'\\' => j += 2,
            b'"' => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// Whether the raw JSON string `raw` (with its quotes) is `key`. A key with an escape
/// (`"mod\u0065l"`) is decoded first: a JSON parser reads it as `model` too.
fn is_key(raw: &[u8], key: &str) -> bool {
    if raw.contains(&b'\\') {
        serde_json::from_slice::<String>(raw).is_ok_and(|k| k == key)
    } else {
        raw.len() == key.len() + 2 && &raw[1..raw.len() - 1] == key.as_bytes()
    }
}

/// Whether the raw JSON string `raw` is `key` in any letter case. `key` is lower case. Some JSON
/// readers (Go) compare keys in this way, with `ſ` equal to `s`.
fn is_key_in_any_case(raw: &[u8], key: &str) -> bool {
    serde_json::from_slice::<String>(raw).is_ok_and(|k| k.to_uppercase().to_lowercase() == key)
}

/// The member `key` of the one JSON object `object`. `None`: not one object. A key compares after
/// JSON unescaping. A nested key does not count.
pub(super) fn member(object: &[u8], key: &str) -> Option<Member> {
    find(object, |raw| is_key(raw, key))
}

/// [`member`], where a key in another letter case counts too. `key` is lower case.
pub(super) fn member_in_any_case(object: &[u8], key: &str) -> Option<Member> {
    find(object, |raw| is_key_in_any_case(raw, key))
}

fn find(object: &[u8], wanted: impl Fn(&[u8]) -> bool) -> Option<Member> {
    let mut i = 0;
    while i < object.len() && object[i].is_ascii_whitespace() {
        i += 1;
    }
    if object.get(i) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    // At depth 1, the next string is a key: after the `{` of the top-level object and after each
    // `,` at depth 1.
    let mut expect_key = false;
    // The last key at depth 1 was `key`, and its value comes next.
    let mut value_next = false;
    // The start of a value of `key` that is an object or a list and is still open.
    let mut open: Option<usize> = None;
    // A later duplicate is still counted, so the scan does not stop at the first one.
    let mut keys = 0usize;
    let mut value: Option<Range<usize>> = None;
    while i < object.len() {
        let b = object[i];
        match b {
            b'"' => {
                let end = string_end(object, i)?;
                if depth == 1 && expect_key {
                    if wanted(&object[i..end]) {
                        keys += 1;
                        value_next = true;
                    }
                    expect_key = false;
                } else if depth == 1 && value_next {
                    value = Some(i..end);
                    value_next = false;
                }
                i = end;
                continue;
            }
            b'{' | b'[' => {
                if value_next {
                    open = Some(i);
                    value_next = false;
                }
                depth += 1;
                expect_key = b == b'{' && depth == 1;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 1
                    && let Some(start) = open.take()
                {
                    value = Some(start..i + 1);
                }
                if depth == 0 {
                    // The rest must be whitespace only.
                    if !object[i + 1..].iter().all(u8::is_ascii_whitespace) {
                        return None;
                    }
                    break;
                }
            }
            b',' if depth == 1 => expect_key = true,
            b':' => {}
            c if c.is_ascii_whitespace() => {}
            _ => {
                // A number, `true`, `false` or `null`.
                if depth == 1 && value_next {
                    let len = object[i..].iter().position(|c| matches!(c, b',' | b'}' | b']' | b'{' | b'[' | b'"' | b':') || c.is_ascii_whitespace());
                    let end = i + len.unwrap_or(object.len() - i);
                    value = Some(i..end);
                    value_next = false;
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    if depth != 0 || i >= object.len() {
        return None;
    }
    match keys {
        0 => Some(Member::Absent),
        // No value after the one key: the object is not valid.
        1 => value.map(Member::One),
        _ => Some(Member::Duplicate),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(body: &str, key: &str) -> Option<String> {
        match member(body.as_bytes(), key) {
            Some(Member::One(range)) => Some(body[range].to_owned()),
            other => panic!("not one member: {other:?} for {body}"),
        }
    }

    #[test]
    fn a_value_of_each_type_has_its_range() {
        for v in ["null", "true", "-1.5e3", r#""x\"}""#, r#"{"k":1}"#, r#"[{"k":1},2]"#] {
            let body = format!(r#"{{"a": 1 , "k" : {v} , "b":2}}"#);
            assert_eq!(value(&body, "k").as_deref(), Some(v), "{body}");
            // The last member, with no whitespace before the brace.
            let body = format!(r#"{{"k":{v}}}"#);
            assert_eq!(value(&body, "k").as_deref(), Some(v), "{body}");
        }
    }

    #[test]
    fn an_escaped_key_is_the_same_key() {
        assert_eq!(member(br#"{"k":1,"\u006b":2}"#, "k"), Some(Member::Duplicate));
        assert_eq!(value(r#"{"\u006b":2}"#, "k").as_deref(), Some("2"));
    }

    #[test]
    fn another_letter_case_counts_only_in_any_case() {
        for body in [r#"{"Stream":1}"#, r#"{"STREAM":1}"#, r#"{"\u0053tream":1}"#, "{\"\u{17f}tream\":1}"] {
            assert_eq!(member(body.as_bytes(), "stream"), Some(Member::Absent), "{body}");
            assert!(matches!(member_in_any_case(body.as_bytes(), "stream"), Some(Member::One(_))), "{body}");
        }
        assert_eq!(member_in_any_case(br#"{"k":1,"K":2}"#, "k"), Some(Member::Duplicate));
    }

    #[test]
    fn a_nested_key_and_a_text_do_not_count() {
        assert_eq!(member(br#"{"x":{"k":1},"y":"\"k\":2"}"#, "k"), Some(Member::Absent));
        assert_eq!(member(br#"{}"#, "k"), Some(Member::Absent));
    }

    #[test]
    fn a_body_that_is_not_one_object_is_none() {
        for body in ["[1]", r#"{"k":1"#, r#"{"k":1} {}"#, "", "  ", r#"{"k":"#, r#"{"k":}"#, r#"{"k":{"a":1}"#] {
            assert_eq!(member(body.as_bytes(), "k"), None, "{body}");
        }
    }
}
