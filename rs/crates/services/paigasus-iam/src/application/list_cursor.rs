// SPDX-License-Identifier: Apache-2.0

//! The cursor of a keyset list that has a sort other than its default (SMA-1134).
//!
//! The format is base64url (no padding) of the JSON
//! `{"v":2,"s":<sort field number>,"d":<1|2>,"k":"<sort value>","i":"<tiebreak value>"}`.
//!
//! The default sort uses the list's own format: a bare uuid, or `{"n","p"}` for the user
//! directory. Each other sort uses this format. So one cursor belongs to one effective sort only.

use crate::application::error::TenancyError;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use paigasus_iam_core::{Sort, SortField};
use uuid::Uuid;

/// The oldest time a `timestamptz` column holds (4714 BC).
const MICROS_MIN: i64 = -210_866_803_200_000_000;

/// The last microsecond of the year 9999.
const MICROS_MAX: i64 = 253_402_300_799_999_999;

/// The position after which the next page starts.
pub(crate) struct SortedPosition {
    pub key: String,
    pub tiebreak: String,
}

/// Decodes base64url (no padding) of a JSON value. Any error is `InvalidCursor("cursor")`.
pub(crate) fn decode_json(raw: &str) -> Result<serde_json::Value, TenancyError> {
    let bad = || TenancyError::InvalidCursor("cursor");
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| bad())?;
    serde_json::from_slice(&bytes).map_err(|_| bad())
}

/// The text field `name` of a cursor. A missing field, a value that is not text, or a NUL is
/// `InvalidCursor("cursor")`.
pub(crate) fn text_field(value: &serde_json::Value, name: &str) -> Result<String, TenancyError> {
    // Postgres refuses a zero byte in text, so a NUL would become a server error.
    value
        .get(name)
        .and_then(serde_json::Value::as_str)
        .filter(|v| !v.contains('\0'))
        .map(str::to_string)
        .ok_or(TenancyError::InvalidCursor("cursor"))
}

/// Encodes the sort and the position of the last row of a page.
pub(crate) fn encode_sorted<F: SortField>(sort: Sort<F>, key: &str, tiebreak: &str) -> String {
    let json = serde_json::json!({ "v": 2, "s": sort.field.number(), "d": sort.direction.number(), "k": key, "i": tiebreak });
    URL_SAFE_NO_PAD.encode(json.to_string())
}

/// Refuses each cursor whose `v`, `s` or `d` does not agree with `sort`, and a NUL in `k` or `i`.
pub(crate) fn decode_sorted<F: SortField>(sort: Sort<F>, raw: &str) -> Result<SortedPosition, TenancyError> {
    let bad = || TenancyError::InvalidCursor("cursor");
    let value = decode_json(raw)?;
    let number = |name: &str| value.get(name).and_then(serde_json::Value::as_i64);
    if number("v") != Some(2) || number("s") != Some(sort.field.number().into()) || number("d") != Some(sort.direction.number().into()) {
        return Err(bad());
    }
    Ok(SortedPosition {
        key: text_field(&value, "k")?,
        tiebreak: text_field(&value, "i")?,
    })
}

/// The bare uuid cursor of the default sort. Empty: `None`.
pub(crate) fn decode_uuid(raw: &str) -> Result<Option<Uuid>, TenancyError> {
    if raw.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(raw).map(Some).map_err(|_| TenancyError::InvalidCursor("cursor"))
}

/// The decimal text of the epoch microseconds, in the range of Postgres and up to the year 9999.
pub(crate) fn decode_micros(raw: &str) -> Result<DateTime<Utc>, TenancyError> {
    raw.parse::<i64>()
        .ok()
        .filter(|micros| (MICROS_MIN..=MICROS_MAX).contains(micros))
        .and_then(DateTime::from_timestamp_micros)
        .ok_or(TenancyError::InvalidCursor("cursor"))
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

    #[test]
    fn a_time_out_of_range_is_refused() {
        // The limits are those of the agent host: the range of Postgres, up to the year 9999.
        for micros in [-210_866_803_200_000_000_i64, 253_402_300_799_999_999, 0, -5] {
            assert_eq!(decode_micros(&micros.to_string()).map(|t| t.timestamp_micros()), Ok(micros), "{micros}");
        }
        for raw in [
            "-210866803200000001",
            "253402300800000000",
            "-9223372036854775808",
            "9223372036854775807",
            "9223372036854775808",
            "1.5",
            "x",
            "",
        ] {
            assert!(matches!(decode_micros(raw), Err(TenancyError::InvalidCursor("cursor"))), "{raw}");
        }
    }
}
