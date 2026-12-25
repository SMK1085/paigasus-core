// SPDX-License-Identifier: Apache-2.0

//! Makes and hashes the token of an invite link (SMA-974). The hash is a keyed hash over
//! `INVITATION_LINK_HASH_PREFIX` and the token text, so it never equals the API key hash of the
//! same bytes.

use paigasus_iam_core::{KeyEntropy, LinkHash, LinkToken, SecretHasher};
use std::sync::Arc;

#[derive(Clone)]
pub struct LinkIssuer {
    entropy: Arc<dyn KeyEntropy>,
    hasher: Arc<dyn SecretHasher>,
}

impl LinkIssuer {
    #[must_use]
    pub fn new(entropy: Arc<dyn KeyEntropy>, hasher: Arc<dyn SecretHasher>) -> Self {
        LinkIssuer { entropy, hasher }
    }

    /// A new token and its hash.
    #[must_use]
    pub fn issue(&self) -> (LinkToken, LinkHash) {
        let token = LinkToken::from_secret(self.entropy.new_secret());
        let hash = self.hash(&token);
        (token, hash)
    }

    /// The hash that the store holds for this token.
    #[must_use]
    pub fn hash(&self, token: &LinkToken) -> LinkHash {
        LinkHash::new(self.hasher.hash(&token.hash_input()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::api_keys::{HmacSecretHasher, OsRngKeyEntropy, Pepper};
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    struct Fixed([u8; 32]);
    impl KeyEntropy for Fixed {
        fn new_secret(&self) -> [u8; 32] {
            self.0
        }
    }

    fn hasher() -> Arc<HmacSecretHasher> {
        Arc::new(HmacSecretHasher::new(Pepper::from_config(&STANDARD.encode([0x5au8; 32])).unwrap()))
    }

    #[test]
    fn the_link_hash_differs_from_the_api_key_hash_of_the_same_bytes() {
        let h = hasher();
        let issuer = LinkIssuer::new(Arc::new(OsRngKeyEntropy), h.clone());
        let (token, hash) = issuer.issue();
        assert_ne!(h.hash(token.as_str().as_bytes()), hash.as_bytes());
        assert_eq!(issuer.hash(&token), hash);
    }

    #[test]
    fn issue_uses_the_entropy_port() {
        let issuer = LinkIssuer::new(Arc::new(Fixed([3; 32])), hasher());
        assert_eq!(issuer.issue().0, LinkToken::from_secret([3; 32]));
    }

    #[test]
    fn two_issues_differ() {
        let issuer = LinkIssuer::new(Arc::new(OsRngKeyEntropy), hasher());
        let (a, ha) = issuer.issue();
        let (b, hb) = issuer.issue();
        assert_ne!(a, b);
        assert_ne!(ha, hb);
    }
}
