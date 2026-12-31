// SPDX-License-Identifier: Apache-2.0

//! The cursor of a keyset list that has a sort other than its default (SMA-1134).
//!
//! The format is base64url (no padding) of the JSON
//! `{"v":2,"s":<sort field number>,"d":<1|2>,"k":"<sort value>","i":"<tiebreak value>"}`.
//!
//! A list keeps its old cursor format for its default sort, and it uses this format for each
//! other sort. So one cursor belongs to one effective sort only.

use crate::application::error::TenancyError;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use paigasus_iam_core::{Sort, SortField};

/// The position after which the next page starts.
pub(crate) struct SortedPosition {
    pub key: String,
    pub tiebreak: String,
}

/// Encodes the sort and the position of the last row of a page.
pub(crate) fn encode_sorted<F: SortField>(sort: Sort<F>, key: &str, tiebreak: &str) -> String {
    let json = serde_json::json!({ "v": 2, "s": sort.field.number(), "d": sort.direction.number(), "k": key, "i": tiebreak });
    URL_SAFE_NO_PAD.encode(json.to_string())
}

/// Refuses each cursor whose `v`, `s` or `d` does not agree with `sort`, and a NUL in `k` or `i`.
pub(crate) fn decode_sorted<F: SortField>(sort: Sort<F>, raw: &str) -> Result<SortedPosition, TenancyError> {
    let bad = || TenancyError::InvalidCursor("cursor");
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| bad())?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    let number = |name: &str| value.get(name).and_then(serde_json::Value::as_i64);
    if number("v") != Some(2) || number("s") != Some(sort.field.number().into()) || number("d") != Some(sort.direction.number().into()) {
        return Err(bad());
    }
    // Postgres refuses a zero byte in text, so a NUL would become a server error.
    let text = |name: &str| value.get(name).and_then(serde_json::Value::as_str).filter(|v| !v.contains('\0')).map(str::to_string).ok_or_else(bad);
    Ok(SortedPosition {
        key: text("k")?,
        tiebreak: text("i")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_iam_core::{SortDirection, UserSortField};

    const EMAIL_DESC: Sort<UserSortField> = Sort {
        field: UserSortField::Email,
        direction: SortDirection::Desc,
    };

    fn raw(json: &str) -> String {
        URL_SAFE_NO_PAD.encode(json)
    }

    #[test]
    fn a_sorted_cursor_has_the_documented_form_and_round_trips() {
        let c = encode_sorted(EMAIL_DESC, "a@x.io", "prn:1");
        let json: serde_json::Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(&c).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({"v": 2, "s": 2, "d": 2, "k": "a@x.io", "i": "prn:1"}));
        let p = decode_sorted(EMAIL_DESC, &c).unwrap();
        assert_eq!((p.key.as_str(), p.tiebreak.as_str()), ("a@x.io", "prn:1"));
    }

    #[test]
    fn a_sorted_cursor_that_does_not_agree_is_refused() {
        for json in [
            r#"{"v":1,"s":2,"d":2,"k":"a","i":"b"}"#,
            r#"{"v":3,"s":2,"d":2,"k":"a","i":"b"}"#,
            r#"{"v":2,"s":1,"d":2,"k":"a","i":"b"}"#,
            r#"{"v":2,"s":99,"d":2,"k":"a","i":"b"}"#,
            r#"{"v":2,"s":2,"d":1,"k":"a","i":"b"}"#,
            r#"{"v":2,"s":2,"d":0,"k":"a","i":"b"}"#,
            r#"{"v":2,"s":2,"d":2,"k":"a\u0000","i":"b"}"#,
            r#"{"v":2,"s":2,"d":2,"k":"a","i":"b\u0000"}"#,
            r#"{"v":2,"s":2,"d":2,"k":5,"i":"b"}"#,
            r#"{"v":2,"s":2,"d":2,"k":"a"}"#,
            r#"{"n":"a","p":"b"}"#,
            "[]",
            "x",
        ] {
            assert!(matches!(decode_sorted(EMAIL_DESC, &raw(json)), Err(TenancyError::InvalidCursor("cursor"))), "{json}");
        }
        assert!(matches!(decode_sorted(EMAIL_DESC, "!!"), Err(TenancyError::InvalidCursor("cursor"))));
    }
}
