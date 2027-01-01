// SPDX-License-Identifier: Apache-2.0

//! The model rewrite (SMA-986 spec § 5.5 step 7, C6): put the vendor model id into the top-level
//! `model` value of a request body, and keep every other byte.
//!
//! The body is not parsed and serialized again: that would change the key order, the number format
//! and the whitespace that the client sent (C19). The finder of `json_member` finds the one
//! `"model"` key at depth 1, and the byte range of its string value gets the JSON encoding of the
//! vendor id.

use bytes::Bytes;

use super::error::GatewayError;
use super::json_member::{Member, member};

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

/// The byte range of the string value of the one top-level `model` key, with its quotes. A
/// duplicate wins over a non-string value.
fn model_value_range(body: &[u8]) -> Result<(usize, usize), RewriteError> {
    match member(body, "model").ok_or(RewriteError::Malformed)? {
        Member::Absent => Err(RewriteError::NoModel),
        Member::Duplicate => Err(RewriteError::Duplicate),
        Member::One(range) if body.get(range.start) == Some(&b'"') => Ok((range.start, range.end)),
        Member::One(_) => Err(RewriteError::NotAString),
    }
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
