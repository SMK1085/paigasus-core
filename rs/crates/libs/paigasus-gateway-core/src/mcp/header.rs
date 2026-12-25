// SPDX-License-Identifier: Apache-2.0
//! MCP header values and the `=?base64?…?=` form (SMA-934, spec § 5.3).
//!
//! The decoded value is exact. This module never trims and never changes the case, because the
//! caller compares it byte for byte with the body value.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// The start of the base64 form. The markers are case-sensitive.
const PREFIX: &str = "=?base64?";
/// The end of the base64 form.
const SUFFIX: &str = "?=";

/// The values of one header in a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderSlot<'a> {
    /// The request does not have the header.
    Absent,
    /// The request has the header one time.
    One(&'a [u8]),
    /// The request has the header more than one time.
    Duplicate,
}

/// Why a header value is not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HeaderValueError {
    /// The value, or the value in the base64 form, is empty.
    #[error("the header value is empty")]
    Empty,
    /// The base64 form does not hold padded standard base64.
    #[error("the header value is not valid base64")]
    BadBase64,
    /// The value, or the decoded value, is not UTF-8.
    #[error("the header value is not valid UTF-8")]
    NotUtf8,
}

/// Decodes one header value.
pub fn decode_header_value(raw: &[u8]) -> Result<String, HeaderValueError> {
    let encoded = raw.strip_prefix(PREFIX.as_bytes()).and_then(|rest| rest.strip_suffix(SUFFIX.as_bytes()));
    let bytes = match encoded {
        Some(encoded) => STANDARD.decode(encoded).map_err(|_| HeaderValueError::BadBase64)?,
        None => raw.to_vec(),
    };
    if bytes.is_empty() {
        return Err(HeaderValueError::Empty);
    }
    String::from_utf8(bytes).map_err(|_| HeaderValueError::NotUtf8)
}

/// Encodes a value for a header. The base64 form is used only when the plain form cannot
/// carry the value exactly.
pub fn encode_header_value(value: &str) -> String {
    // Visible ASCII and inner spaces go as they are. An HTTP stack removes outer spaces, and a
    // plain value that starts with the marker can be read as the base64 form.
    let plain = value.bytes().all(|b| matches!(b, b' '..=b'~')) && !value.starts_with(' ') && !value.ends_with(' ') && !value.starts_with(PREFIX);
    if plain { value.to_owned() } else { format!("{PREFIX}{}{SUFFIX}", STANDARD.encode(value)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn plain_values_pass() {
        assert_eq!(decode_header_value(b"echo"), Ok("echo".into()));
    }

    #[test]
    fn the_base64_form_is_decoded() {
        assert_eq!(decode_header_value(b"=?base64?ZWNobw==?="), Ok("echo".into()));
        assert_eq!(decode_header_value("=?base64?w6l0w6k=?=".as_bytes()), Ok("été".into()));
    }

    #[test]
    fn bad_values_are_refused() {
        assert_eq!(decode_header_value(b""), Err(HeaderValueError::Empty));
        assert_eq!(decode_header_value(b"=?base64??="), Err(HeaderValueError::Empty));
        // No padding.
        assert_eq!(decode_header_value(b"=?base64?ZWNobw?="), Err(HeaderValueError::BadBase64));
        // The URL alphabet.
        assert_eq!(decode_header_value(b"=?base64?ZWNo-w==?="), Err(HeaderValueError::BadBase64));
        assert_eq!(decode_header_value(b"=?base64?/w==?="), Err(HeaderValueError::NotUtf8));
        assert_eq!(decode_header_value(&[0x65, 0xff]), Err(HeaderValueError::NotUtf8));
    }

    #[test]
    fn upper_case_markers_are_a_plain_value() {
        assert_eq!(decode_header_value(b"=?BASE64?ZWNobw==?="), Ok("=?BASE64?ZWNobw==?=".into()));
    }

    #[test]
    fn the_decoded_value_is_exact() {
        // `echo ` must stay different from `echo`, and `Echo` from `echo` (ruling F23).
        assert_eq!(decode_header_value(b"echo "), Ok("echo ".into()));
        assert_eq!(decode_header_value(b" Echo"), Ok(" Echo".into()));
        assert_eq!(decode_header_value(b"=?base64?ZWNobyA=?="), Ok("echo ".into()));
    }

    #[test]
    fn an_overlapping_marker_is_a_plain_value() {
        assert_eq!(decode_header_value(b"=?base64?="), Ok("=?base64?=".into()));
    }

    #[test]
    fn encode_uses_base64_only_when_needed() {
        assert_eq!(encode_header_value("gh.delete"), "gh.delete");
        assert_eq!(encode_header_value("a b"), "a b");
        for v in ["été", " lead", "trail ", "a\tb", "=?base64?x?=", "a\r\nb", "a\u{7f}"] {
            assert!(encode_header_value(v).starts_with("=?base64?"), "{v}");
            assert_eq!(decode_header_value(encode_header_value(v).as_bytes()), Ok(v.into()));
        }
    }

    proptest! {
        #[test]
        fn encode_then_decode_round_trips(chars in proptest::collection::vec(any::<char>(), 1..=64)) {
            let s: String = chars.into_iter().collect();
            prop_assert_eq!(decode_header_value(encode_header_value(&s).as_bytes()), Ok(s));
        }
    }
}
