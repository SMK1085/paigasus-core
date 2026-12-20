// SPDX-License-Identifier: Apache-2.0

//! The page token of the operator lists (SMA-799): plain text `v2.<scope>.<micros>.<uuid>`, opaque
//! by contract. `scope` is 32 hex characters of SHA-256 over the list name, its ids and its
//! filter. `micros` and the uuid are the (time, id) of the last row of the page. A token of
//! another list, another id, another filter or another spelling is [`AdminError::InvalidPageToken`].

use aws_lc_rs::digest::{SHA256, digest};
use uuid::Uuid;

use crate::application::agents::AdminError;

/// The version prefix of the token.
const VERSION: &str = "v2";

/// The smallest time of a cursor: the lowest instant that Postgres `timestamptz` holds
/// (4714-11-24 BC), in microseconds since the Unix epoch.
pub const MICROS_MIN: i64 = -210_866_803_200_000_000;
/// The largest time of a cursor: the end of the year 9999, the largest instant that the time
/// type of the host reads. A row never holds a later time.
pub const MICROS_MAX: i64 = 253_402_300_799_999_999;

/// The place after which a list continues: the time of the last row in microseconds since the
/// Unix epoch, and its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub micros: i64,
    pub id: Uuid,
}

/// The scope of a token. Each part is written as `<length>:<text>`, so two different lists of
/// parts never give the same input to the hash.
#[must_use]
pub fn scope(list: &'static str, parts: &[&str]) -> String {
    let mut input = format!("{}:{list}", list.len());
    for part in parts {
        input.push('|');
        input.push_str(&format!("{}:{part}", part.len()));
    }
    let hash = digest(&SHA256, input.as_bytes());
    hash.as_ref()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The token that continues a list after `c`.
#[must_use]
pub fn encode(scope: &str, c: &Cursor) -> String {
    format!("{VERSION}.{scope}.{}.{}", c.micros, c.id)
}

/// Read a token of the list with `scope`. An empty token is the first page (`Ok(None)`).
pub fn decode(token: &str, scope: &str) -> Result<Option<Cursor>, AdminError> {
    if token.is_empty() {
        return Ok(None);
    }
    let mut parts = token.split('.');
    let (Some(VERSION), Some(_), Some(micros), Some(id), None) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(AdminError::InvalidPageToken);
    };
    let micros: i64 = micros.parse().map_err(|_| AdminError::InvalidPageToken)?;
    let id = Uuid::parse_str(id).map_err(|_| AdminError::InvalidPageToken)?;
    // A time that Postgres refuses would make the query fail, so it is a bad token.
    if !(MICROS_MIN..=MICROS_MAX).contains(&micros) {
        return Err(AdminError::InvalidPageToken);
    }
    let cursor = Cursor { micros, id };
    // The token must be exactly the one this list writes: the same scope and the canonical
    // spelling of the number and the uuid. The parsers also read other spellings.
    if encode(scope, &cursor) != token {
        return Err(AdminError::InvalidPageToken);
    }
    Ok(Some(cursor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn a_token_round_trips() {
        let s = scope("events", &["a", "b"]);
        assert_eq!(s.len(), 32);
        for micros in [0, 1_700_000_000_123_456, -5] {
            let c = Cursor { micros, id: u(9) };
            assert_eq!(decode(&encode(&s, &c), &s), Ok(Some(c)));
        }
    }

    #[test]
    fn a_time_outside_the_range_of_postgres_is_invalid() {
        let s = scope("events", &[]);
        for micros in [MICROS_MIN, MICROS_MAX, 0] {
            let c = Cursor { micros, id: u(1) };
            assert_eq!(decode(&encode(&s, &c), &s), Ok(Some(c)));
        }
        for micros in [MICROS_MIN - 1, MICROS_MAX + 1, i64::MIN, i64::MIN + 1, i64::MAX, -9_223_372_036_854_775_807] {
            let token = encode(&s, &Cursor { micros, id: u(1) });
            assert_eq!(decode(&token, &s), Err(AdminError::InvalidPageToken), "{micros}");
        }
    }

    #[test]
    fn an_empty_token_is_the_first_page() {
        assert_eq!(decode("", &scope("events", &[])), Ok(None));
    }

    #[test]
    fn another_list_or_id_or_filter_gives_another_scope() {
        let base = scope("events", &["org", "inbox", "dead"]);
        assert_ne!(base, scope("runs", &["org", "inbox", "dead"]));
        assert_ne!(base, scope("events", &["org", "inbox2", "dead"]));
        assert_ne!(base, scope("events", &["org", "inbox", "done"]));
        // The part lists differ, and the plain concatenation is the same.
        assert_ne!(scope("events", &["ab", "c"]), scope("events", &["a", "bc"]));
        assert_ne!(scope("events", &["a|1:b"]), scope("events", &["a", "b"]));
        assert_ne!(scope("events", &["", "x"]), scope("events", &["x", ""]));
    }

    #[test]
    fn a_token_of_another_scope_is_invalid() {
        let c = Cursor { micros: 5, id: u(1) };
        let token = encode(&scope("events", &["x", "dead"]), &c);
        assert_eq!(decode(&token, &scope("events", &["x", "done"])), Err(AdminError::InvalidPageToken));
        assert_eq!(decode(&token, &scope("events", &["y", "dead"])), Err(AdminError::InvalidPageToken));
    }

    #[test]
    fn a_token_in_another_spelling_is_invalid() {
        let s = scope("events", &[]);
        let id = u(0xfedcba);
        for token in [
            "garbage".to_owned(),
            "v2".to_owned(),
            format!("v1.{s}.5.{id}"),
            format!("v2.{s}.+5.{id}"),
            format!("v2.{s}.05.{id}"),
            format!("v2.{s}.5.{}", id.to_string().to_uppercase()),
            format!("v2.{s}.5.{}", id.simple()),
            format!("v2.{s}.5.not-a-uuid"),
            format!("v2.{s}.five.{id}"),
            format!("v2.{s}.5.{id}.extra"),
            format!("v2.{s}.5"),
        ] {
            assert_eq!(decode(&token, &s), Err(AdminError::InvalidPageToken), "{token}");
        }
    }
}
