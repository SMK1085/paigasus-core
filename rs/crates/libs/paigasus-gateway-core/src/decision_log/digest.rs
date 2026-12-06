// SPDX-License-Identifier: Apache-2.0
//! The keyed digest of the tool-call arguments (SMA-755 A1). The gateway and the agent host share
//! this one type, so both write the same digest for the same arguments and the same key.

use hmac::{Hmac, KeyInit, Mac};
use secrecy::{ExposeSecret, SecretString};
use sha2::Sha256;

use super::ArgumentDigest;

/// The least key length in bytes (the SHA-256 output size).
pub const MIN_KEY_BYTES: usize = 32;

/// The key of the keyed argument digest, with its public id.
pub struct DigestKey {
    id: String,
    key: SecretString,
}

impl std::fmt::Debug for DigestKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DigestKey").field("id", &self.id).finish_non_exhaustive()
    }
}

impl DigestKey {
    /// # Errors
    /// The key is shorter than 32 bytes.
    pub fn new(id: String, key: SecretString) -> Result<Self, String> {
        if key.expose_secret().len() < MIN_KEY_BYTES {
            return Err(format!("the digest key must hold at least {MIN_KEY_BYTES} bytes"));
        }
        Ok(Self { id, key })
    }

    /// HMAC-SHA256 of the arguments. Never a plain hash (A1).
    #[must_use]
    pub fn digest(&self, arguments: &[u8]) -> ArgumentDigest {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(self.key.expose_secret().as_bytes()).expect("HMAC accepts a key of any length");
        mac.update(arguments);
        ArgumentDigest::new(mac.finalize().into_bytes().into(), self.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    fn key() -> DigestKey {
        DigestKey::new("k1".into(), "k".repeat(32).into()).unwrap()
    }

    #[test]
    fn the_digest_is_hmac_not_sha256() {
        let args = r#"{"secret":"s3cr3t-canary"}"#;
        let d = key().digest(args.as_bytes());
        // `printf '%s' '{"secret":"s3cr3t-canary"}' | openssl dgst -sha256 -hmac <32 x k>`
        let want = "a5a8105ba35977481bd4bf8edc32b49774ac718def3dae8db86a122eb6376bf2";
        let got: String = d.hmac_sha256.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
        assert_eq!(d.key_id, "k1");
        let plain: [u8; 32] = Sha256::digest(args.as_bytes()).into();
        assert_ne!(d.hmac_sha256, plain);
    }

    #[test]
    fn a_short_digest_key_is_refused() {
        assert!(DigestKey::new("id".into(), "short".into()).is_err());
        assert!(DigestKey::new("id".into(), "k".repeat(31).into()).is_err());
        assert!(DigestKey::new("id".into(), "k".repeat(32).into()).is_ok());
    }
}
