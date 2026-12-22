// SPDX-License-Identifier: Apache-2.0

//! The model rewrite (SMA-986 spec § 5.5 step 7, C6): put the vendor model id into the top-level
//! `model` value of a request body, and keep every other byte.
//!
//! The body is not parsed and serialized again: that would change the key order, the number format
//! and the whitespace that the client sent (C19). A small tokenizer reads the top-level object. It
//! skips strings (with their escapes) and nested values, finds the one `"model"` key at depth 1,
//! and replaces the byte range of its string value with the JSON encoding of the vendor id.

use bytes::Bytes;

use super::error::GatewayError;

/// Why the body could not be rewritten. The endpoint parse accepted the body before, so only a
/// duplicate top-level `model` key can cause this in practice. The gateway answers 500 `internal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RewriteError {
    /// The body is not one JSON object, or a string in it does not end.
    #[error("the request body is not a JSON object")]
    Malformed,
    /// The object has no top-level `model` key.
    #[error("the request body has no top-level model key")]
    NoModel,
    /// The object has more than one top-level `model` key.
    #[error("the request body has more than one top-level model key")]
    Duplicate,
    /// The top-level `model` value is not a string.
    #[error("the top-level model value is not a string")]
    NotAString,
}

impl From<RewriteError> for GatewayError {
    fn from(_: RewriteError) -> Self {
        GatewayError::Internal
    }
}

/// The index after the closing quote of the string that starts at `start` (a `"`).
fn string_end(body: &[u8], start: usize) -> Result<usize, RewriteError> {
    let mut j = start + 1;
    while j < body.len() {
        match body[j] {
            b'\\' => j += 2,
            b'"' => return Ok(j + 1),
            _ => j += 1,
        }
    }
    Err(RewriteError::Malformed)
}

/// Whether the raw JSON string `raw` (with its quotes) is the key `model`. A key with an escape
/// (`"mod\u0065l"`) is decoded first: a JSON parser reads it as `model` too.
fn is_model_key(raw: &[u8]) -> bool {
    if raw.contains(&b'\\') {
        serde_json::from_slice::<String>(raw).is_ok_and(|k| k == "model")
    } else {
        raw == b"\"model\""
    }
}

/// `body` with the value of its top-level `model` key replaced by `vendor_model`. Every other byte
/// stays the same.
///
/// # Errors
///
/// [`RewriteError`] when the body is not a JSON object, has no top-level `model` key or more than
/// one, or when the value is not a string.
pub fn rewrite_model(body: &[u8], vendor_model: &str) -> Result<Bytes, RewriteError> {
    let (start, end) = model_value_range(body)?;
    // A `String` always serializes.
    let encoded = serde_json::to_string(vendor_model).map_err(|_| RewriteError::Malformed)?;
    let mut out = Vec::with_capacity(body.len() - (end - start) + encoded.len());
    out.extend_from_slice(&body[..start]);
    out.extend_from_slice(encoded.as_bytes());
    out.extend_from_slice(&body[end..]);
    Ok(Bytes::from(out))
}

/// Whether `body` has more than one top-level `model` key. The gateway routes the model that its
/// parse read, and a vendor can read another one of the duplicates, so the pipeline refuses such
/// a body before the route lookup (400 `invalid-request-body`).
#[must_use]
pub fn has_duplicate_model(body: &[u8]) -> bool {
    model_value_range(body) == Err(RewriteError::Duplicate)
}

/// The byte range of the string value of the one top-level `model` key, with its quotes.
fn model_value_range(body: &[u8]) -> Result<(usize, usize), RewriteError> {
    let mut i = 0;
    while i < body.len() && body[i].is_ascii_whitespace() {
        i += 1;
    }
    if body.get(i) != Some(&b'{') {
        return Err(RewriteError::Malformed);
    }
    let mut depth = 0usize;
    // At depth 1, the next string is a key: after the `{` of the top-level object and after each
    // `,` at depth 1.
    let mut expect_key = false;
    // The last key at depth 1 was `model`, and its value comes next.
    let mut model_value_next = false;
    let mut keys = 0usize;
    let mut value: Option<(usize, usize)> = None;
    // A top-level `model` value was not a string. The scan goes on, so that a later duplicate
    // `model` key is still counted: a duplicate wins over a non-string value.
    let mut non_string = false;
    while i < body.len() {
        let b = body[i];
        match b {
            b'"' => {
                let end = string_end(body, i)?;
                if depth == 1 && expect_key {
                    if is_model_key(&body[i..end]) {
                        keys += 1;
                        model_value_next = true;
                    }
                    expect_key = false;
                } else if depth == 1 && model_value_next {
                    value = Some((i, end));
                    model_value_next = false;
                }
                i = end;
                continue;
            }
            b'{' | b'[' => {
                if model_value_next {
                    non_string = true;
                    model_value_next = false;
                }
                depth += 1;
                expect_key = b == b'{' && depth == 1;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1).ok_or(RewriteError::Malformed)?;
                if depth == 0 {
                    // The rest must be whitespace only.
                    if !body[i + 1..].iter().all(u8::is_ascii_whitespace) {
                        return Err(RewriteError::Malformed);
                    }
                    break;
                }
            }
            b',' if depth == 1 => expect_key = true,
            b':' => {}
            c if c.is_ascii_whitespace() => {}
            _ => {
                // A number, `true`, `false` or `null`.
                if depth == 1 && model_value_next {
                    non_string = true;
                    model_value_next = false;
                }
            }
        }
        i += 1;
    }
    if depth != 0 || i >= body.len() {
        return Err(RewriteError::Malformed);
    }
    match keys {
        0 => return Err(RewriteError::NoModel),
        1 => {}
        _ => return Err(RewriteError::Duplicate),
    }
    if non_string {
        return Err(RewriteError::NotAString);
    }
    value.ok_or(RewriteError::NotAString)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(body: &str, vendor: &str) -> Result<String, RewriteError> {
        rewrite_model(body.as_bytes(), vendor).map(|b| String::from_utf8(b.to_vec()).unwrap())
    }

    #[test]
    fn the_model_value_is_replaced_and_every_other_byte_is_kept() {
        let body = r#"{"messages":[{"role":"user","content":"say \"model\": x"}],"model" : "fast","stream":true}"#;
        let want = r#"{"messages":[{"role":"user","content":"say \"model\": x"}],"model" : "claude-sonnet-4-5","stream":true}"#;
        assert_eq!(rewrite(body, "claude-sonnet-4-5").unwrap(), want);
    }

    #[test]
    fn a_nested_model_key_is_not_touched() {
        assert_eq!(rewrite(r#"{"model":"a","metadata":{"model":"b"}}"#, "x").unwrap(), r#"{"model":"x","metadata":{"model":"b"}}"#);
        // The nested key comes first, and an array holds an object with a `model` key.
        assert_eq!(
            rewrite(r#"{"metadata":{"model":"b"},"tools":[{"model":"c"}],"model":"a"}"#, "x").unwrap(),
            r#"{"metadata":{"model":"b"},"tools":[{"model":"c"}],"model":"x"}"#
        );
    }

    #[test]
    fn a_duplicate_top_level_model_is_an_error() {
        assert_eq!(rewrite(r#"{"model":"a","model":"b"}"#, "x"), Err(RewriteError::Duplicate));
        // An escaped key is the same key.
        assert_eq!(rewrite(r#"{"model":"a","mod\u0065l":"b"}"#, "x"), Err(RewriteError::Duplicate));
    }

    #[test]
    fn a_duplicate_model_is_found_after_a_non_string_value() {
        // Every top-level `model` key counts, also after a value that is not a string.
        assert!(has_duplicate_model(br#"{"model":"expensive","model":null,"model":"cheap"}"#));
        assert!(has_duplicate_model(br#"{"model":{"a":"model"},"model":"cheap"}"#));
        assert!(has_duplicate_model(br#"{"model":[1,2],"model":"cheap"}"#));
        assert!(has_duplicate_model(br#"{"model":12,"model":"cheap"}"#));
        // One non-string value alone stays `NotAString`.
        for body in [r#"{"model":null}"#, r#"{"model":{"a":1}}"#, r#"{"model":[1],"x":"model"}"#, r#"{"model":true,"x":1}"#] {
            assert_eq!(rewrite(body, "x"), Err(RewriteError::NotAString), "{body}");
        }
    }

    #[test]
    fn a_duplicate_model_is_found_and_a_nested_one_is_not() {
        assert!(has_duplicate_model(br#"{"model":"a","x":1,"model":"b"}"#));
        assert!(has_duplicate_model(br#"{"model":"a","mod\u0065l":"b"}"#));
        assert!(!has_duplicate_model(br#"{"model":"a","metadata":{"model":"b"}}"#));
        assert!(!has_duplicate_model(br#"{"input":"no model"}"#));
    }

    #[test]
    fn a_vendor_id_with_a_quote_is_json_escaped() {
        let out = rewrite(r#"{"model":"a"}"#, "we\"ird\\id").unwrap();
        assert_eq!(out, r#"{"model":"we\"ird\\id"}"#);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["model"], "we\"ird\\id");
    }

    #[test]
    fn a_body_with_no_model_or_a_non_string_model_is_an_error() {
        assert_eq!(rewrite(r#"{"stream":true}"#, "x"), Err(RewriteError::NoModel));
        assert_eq!(rewrite(r#"{"model":3}"#, "x"), Err(RewriteError::NotAString));
        assert_eq!(rewrite(r#"{"model":null}"#, "x"), Err(RewriteError::NotAString));
        assert_eq!(rewrite(r#"{"model":{"a":"b"}}"#, "x"), Err(RewriteError::NotAString));
        assert_eq!(rewrite(r#"["model","a"]"#, "x"), Err(RewriteError::Malformed));
        assert_eq!(rewrite(r#"{"model":"a"#, "x"), Err(RewriteError::Malformed));
        assert_eq!(rewrite(r#"{"model":"a"} {}"#, "x"), Err(RewriteError::Malformed));
    }

    #[test]
    fn whitespace_and_a_value_with_an_escape_are_kept_around_the_model() {
        let body = "\n {\"a\":\"x\\\\\",\n \"model\":\"m\\\"1\"\t}\n";
        assert_eq!(rewrite(body, "v").unwrap(), "\n {\"a\":\"x\\\\\",\n \"model\":\"v\"\t}\n");
    }
}
