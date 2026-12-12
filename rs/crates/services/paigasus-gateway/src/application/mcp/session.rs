// SPDX-License-Identifier: Apache-2.0

//! The history session of an MCP request (SMA-756 § 5.4.4, plan decision P-5).
//!
//! The server issues `Mcp-Session-Id`, and one server can give one id to every client. So the
//! history session is a keyed hash of (org, principal, label, session id): two principals never
//! share a history session. Without a session id (a stateless server), or with no history key,
//! each request is its own session (a random v4 UUID), and a session rule never sees an earlier
//! call.

use reqwest::header::HeaderValue;
use uuid::Uuid;

use crate::adapters::history::HmacHistoryDigester;

/// The history session of one request of `principal` of `org` to the server `label` with the
/// client's `Mcp-Session-Id` header `session`.
#[must_use]
pub(crate) fn history_session(digester: &HmacHistoryDigester, org: Uuid, principal: &str, label: &str, session: Option<&HeaderValue>) -> Uuid {
    let org = org.hyphenated().to_string();
    session
        .and_then(|s| digester.session_uuid(&[org.as_bytes(), principal.as_bytes(), label.as_bytes(), s.as_bytes()]))
        .unwrap_or_else(|| uuid::Builder::from_random_bytes(rand::random()).into_uuid())
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;

    use super::*;
    use crate::adapters::history::HistoryKey;

    fn keyed() -> HmacHistoryDigester {
        HmacHistoryDigester::new(Some(HistoryKey::new(SecretString::from("0123456789abcdef0123456789abcdef-k".to_owned())).unwrap()), None).unwrap()
    }

    #[test]
    fn one_server_session_gives_one_history_session_per_principal() {
        let d = keyed();
        let org = Uuid::from_u128(1);
        let s = HeaderValue::from_static("s-1");
        let alice = history_session(&d, org, "alice", "gh", Some(&s));
        assert_eq!(history_session(&d, org, "alice", "gh", Some(&s)), alice);
        assert_eq!(alice.get_version_num(), 8);
        assert_ne!(history_session(&d, org, "bob", "gh", Some(&s)), alice);
        assert_ne!(history_session(&d, Uuid::from_u128(2), "alice", "gh", Some(&s)), alice);
        assert_ne!(history_session(&d, org, "alice", "gl", Some(&s)), alice);
    }

    #[test]
    fn no_session_id_or_no_key_gives_a_random_session() {
        let org = Uuid::from_u128(1);
        let a = history_session(&keyed(), org, "alice", "gh", None);
        assert_eq!(a.get_version_num(), 4);
        assert_ne!(history_session(&keyed(), org, "alice", "gh", None), a);
        let s = HeaderValue::from_static("s-1");
        let keyless = HmacHistoryDigester::keyless();
        assert_ne!(history_session(&keyless, org, "alice", "gh", Some(&s)), history_session(&keyless, org, "alice", "gh", Some(&s)));
    }
}
