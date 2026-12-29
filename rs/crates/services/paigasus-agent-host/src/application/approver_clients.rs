// SPDX-License-Identifier: Apache-2.0

//! The OAuth clients whose access tokens can read and decide an approval (SMA-954, spec 6.3).
//!
//! The application layer holds this value, not the config section. A pair is (issuer, client id).
//! The compare is exact and case-sensitive.

use crate::application::auth::{Caller, CallerKind};

/// The most entries of the list.
pub const MAX_APPROVER_CLIENTS: usize = 16;

const MAX_ISSUER_BYTES: usize = 2048;
const MAX_CLIENT_ID_BYTES: usize = 256;

/// A refusal of the list. The `usize` is the index of the entry, or the count for `TooMany`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApproverClientsError {
    #[error("the list is empty: name at least one approver client")]
    Empty,
    #[error("the list has {0} entries: the most is 16")]
    TooMany(usize),
    #[error("entry {0}: the issuer must be an https URL")]
    IssuerNotHttps(usize),
    #[error("entry {0}: the issuer is longer than 2048 bytes")]
    IssuerTooLong(usize),
    #[error("entry {0}: the client_id must be 1 to 256 bytes with no control character and no leading or trailing white space")]
    BadClientId(usize),
    #[error("entry {0} is a duplicate of an earlier entry")]
    Duplicate(usize),
}

/// The validated list of approver clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproverClients(Vec<(String, String)>);

impl ApproverClients {
    /// Validate `entries`, each (issuer, client id).
    ///
    /// # Errors
    /// An [`ApproverClientsError`] for the first bad entry, or for a list of a bad size.
    pub fn new(entries: Vec<(String, String)>) -> Result<Self, ApproverClientsError> {
        if entries.is_empty() {
            return Err(ApproverClientsError::Empty);
        }
        if entries.len() > MAX_APPROVER_CLIENTS {
            return Err(ApproverClientsError::TooMany(entries.len()));
        }
        for (i, (issuer, client_id)) in entries.iter().enumerate() {
            if issuer.len() > MAX_ISSUER_BYTES {
                return Err(ApproverClientsError::IssuerTooLong(i));
            }
            if issuer.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(ApproverClientsError::IssuerNotHttps(i));
            }
            match url::Url::parse(issuer) {
                Ok(url) if url.scheme() == "https" && issuer.starts_with("https://") => {}
                _ => return Err(ApproverClientsError::IssuerNotHttps(i)),
            }
            if client_id.is_empty() || client_id.len() > MAX_CLIENT_ID_BYTES || client_id.trim() != client_id || client_id.chars().any(char::is_control) {
                return Err(ApproverClientsError::BadClientId(i));
            }
            if entries[..i].iter().any(|e| e == &entries[i]) {
                return Err(ApproverClientsError::Duplicate(i));
            }
        }
        Ok(Self(entries))
    }

    /// Whether the pair is one entry of the list. Exact and case-sensitive.
    #[must_use]
    pub fn allows(&self, issuer: &str, client_id: &str) -> bool {
        self.0.iter().any(|(i, c)| i == issuer && c == client_id)
    }

    /// Whether the token of `caller` was issued to a client of the list. An API key never was, and
    /// an OIDC token with no named client never was.
    #[must_use]
    pub fn admits(&self, caller: &Caller) -> bool {
        match &caller.kind {
            CallerKind::Oidc { issuer, authorized_party, .. } => authorized_party.as_deref().is_some_and(|client| self.allows(issuer, client)),
            CallerKind::ApiKey { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISS: &str = "https://idp.test/realms/paigasus";

    fn one(issuer: &str, client: &str) -> Vec<(String, String)> {
        vec![(issuer.to_owned(), client.to_owned())]
    }

    #[test]
    fn a_valid_list_allows_only_its_exact_pairs() {
        let list = ApproverClients::new(one(ISS, "paigasus-console")).unwrap();
        assert!(list.allows(ISS, "paigasus-console"));
        assert!(!list.allows(ISS, "Paigasus-Console"));
        assert!(!list.allows("https://other", "paigasus-console"));
        assert!(!list.allows(&format!("{ISS}/"), "paigasus-console"));
    }

    fn caller(kind: CallerKind) -> Caller {
        Caller {
            principal: paigasus_agent_host_core::ids::PrincipalId::from_uuid(uuid::Uuid::from_u128(7)),
            credential: crate::adapters::iam::CallerCredential::Bearer("token".to_owned()),
            kind,
        }
    }

    fn oidc(issuer: &str, client: Option<&str>) -> Caller {
        caller(CallerKind::Oidc {
            member_orgs: vec![],
            issuer: issuer.to_owned(),
            authorized_party: client.map(str::to_owned),
        })
    }

    #[test]
    fn only_an_oidc_token_of_a_listed_client_is_admitted() {
        let list = ApproverClients::new(one(ISS, "paigasus-console")).unwrap();
        assert!(list.admits(&oidc(ISS, Some("paigasus-console"))));
        assert!(!list.admits(&oidc(ISS, Some("paigasus-cli"))));
        assert!(!list.admits(&oidc("https://other.test/r", Some("paigasus-console"))));
        assert!(!list.admits(&oidc(ISS, None)));
        assert!(!list.admits(&caller(CallerKind::ApiKey {
            scope_prn: String::new(),
            key_id: "key-1".to_owned()
        })));
    }

    #[test]
    fn each_bad_list_is_refused() {
        assert_eq!(ApproverClients::new(vec![]), Err(ApproverClientsError::Empty));
        let many = |n: usize| (0..n).map(|i| (ISS.to_owned(), format!("c{i}"))).collect::<Vec<_>>();
        assert_eq!(ApproverClients::new(many(17)), Err(ApproverClientsError::TooMany(17)));
        assert!(ApproverClients::new(many(16)).is_ok());
        assert_eq!(ApproverClients::new(one("http://idp.test/r", "c")), Err(ApproverClientsError::IssuerNotHttps(0)));
        assert_eq!(ApproverClients::new(one("HTTPS://idp.test/r", "c")), Err(ApproverClientsError::IssuerNotHttps(0)));
        assert_eq!(ApproverClients::new(one("not a url", "c")), Err(ApproverClientsError::IssuerNotHttps(0)));
        for bad in ["https://idp.test/r\n", " https://idp.test/r", "https://idp.test/r\t", "https://idp.test/a b"] {
            assert_eq!(ApproverClients::new(one(bad, "c")), Err(ApproverClientsError::IssuerNotHttps(0)), "{bad:?}");
        }
        let long = format!("https://idp.test/{}", "a".repeat(2049 - 17));
        assert_eq!(long.len(), 2049);
        assert_eq!(ApproverClients::new(one(&long, "c")), Err(ApproverClientsError::IssuerTooLong(0)));
        for bad in ["", " x", "x ", "a\u{1}b"] {
            assert_eq!(ApproverClients::new(one(ISS, bad)), Err(ApproverClientsError::BadClientId(0)), "{bad:?}");
        }
        assert_eq!(ApproverClients::new(one(ISS, &"c".repeat(257))), Err(ApproverClientsError::BadClientId(0)));
        let dup = vec![(ISS.to_owned(), "c".to_owned()), (ISS.to_owned(), "c".to_owned())];
        assert_eq!(ApproverClients::new(dup), Err(ApproverClientsError::Duplicate(1)));
    }
}
