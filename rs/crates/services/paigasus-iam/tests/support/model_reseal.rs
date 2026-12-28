// SPDX-License-Identifier: Apache-2.0

//! The two test key pairs of a gateway key rotation, and the part of the reseal that the operator
//! command does: open a blob with the old key and seal it to the new key (SMA-994).
#![allow(dead_code)]

use paigasus_kernel::Prn;
use paigasus_model_seal::{CredentialAad, KeyRing, RecipientPublicKey, ScopeRef, open, seal};
use uuid::Uuid;
use zeroize::Zeroizing;

// RFC 7748 section 6.1 private keys. Alice is the old key, Bob is the new key.
pub const OLD_SK: [u8; 32] = [
    0x77, 0x07, 0x6d, 0x0a, 0x73, 0x18, 0xa5, 0x7d, 0x3c, 0x16, 0xc1, 0x72, 0x51, 0xb2, 0x66, 0x45, 0xdf, 0x4c, 0x2f, 0x87, 0xeb, 0xc0, 0x99, 0x2a, 0xb1, 0x77, 0xfb, 0xa5, 0x1d, 0xb9, 0x2c, 0x2a,
];
pub const NEW_SK: [u8; 32] = [
    0x5d, 0xab, 0x08, 0x7e, 0x62, 0x4a, 0x8a, 0x4b, 0x79, 0xe1, 0x7f, 0x8b, 0x83, 0x80, 0x0e, 0xe6, 0x6f, 0x3b, 0xb1, 0x29, 0x26, 0x18, 0xb6, 0xfd, 0x1c, 0x2f, 0x8b, 0x27, 0xff, 0x88, 0xe0, 0xeb,
];
/// The public key of `OLD_SK`.
pub const OLD_PK: [u8; 32] = [
    0x85, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e, 0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e, 0xaa, 0x9b, 0x4e, 0x6a,
];
/// The public key of `NEW_SK`.
pub const NEW_PK: [u8; 32] = [
    0xde, 0x9e, 0xdb, 0x7d, 0x7b, 0x7d, 0xc1, 0xb4, 0xd3, 0x5b, 0x61, 0xc2, 0xec, 0xe4, 0x35, 0x37, 0x3f, 0x83, 0x43, 0xc8, 0x5b, 0x78, 0x67, 0x4d, 0xad, 0xfc, 0x7e, 0x14, 0x6f, 0x88, 0x2b, 0x4f,
];

pub fn ring(keys: &[[u8; 32]]) -> KeyRing {
    KeyRing::new(keys.iter().map(|k| Zeroizing::new(*k)).collect()).expect("a key ring")
}

pub fn old_key_id() -> [u8; 8] {
    *RecipientPublicKey::from_bytes(OLD_PK).id().as_bytes()
}

pub fn new_key_id() -> [u8; 8] {
    *RecipientPublicKey::from_bytes(NEW_PK).id().as_bytes()
}

/// The fields of the AAD of a credential, as the wire gives them. The AAD is built here on its
/// own, not with the code of IAM.
pub struct Sealed {
    pub scope_prn: String,
    pub credential_id: String,
    pub provider: &'static str,
    pub base_url: Option<String>,
    pub generation: i64,
    pub blob: Vec<u8>,
}

impl Sealed {
    fn aad(&self, generation: i64) -> CredentialAad<'_> {
        let prn = Prn::parse(&self.scope_prn).expect("a scope PRN");
        let id = prn.resource_id();
        // An organization PRN has no organization slot.
        let (org, scope) = match prn.resource_type() {
            "organization" => (id, ScopeRef::Org),
            "team" => (prn.org().expect("the organization of a team"), ScopeRef::Team(id)),
            "project" => (prn.org().expect("the organization of a project"), ScopeRef::Project(id)),
            other => panic!("not an owner scope: {other}"),
        };
        CredentialAad {
            org,
            scope,
            credential_id: Uuid::parse_str(&self.credential_id).expect("a credential id"),
            generation,
            provider: self.provider,
            base_url: self.base_url.as_deref(),
        }
    }

    /// The clear key, or the reason why `ring` does not open the blob.
    pub fn open(&self, ring: &KeyRing) -> Result<String, &'static str> {
        open(ring, &self.aad(self.generation), &self.blob).map(|s| s.as_str().to_owned()).map_err(|e| e.as_reason())
    }

    /// The same secret, sealed to the new key with the generation plus 1.
    pub fn reseal(&self) -> Vec<u8> {
        let secret = self.open(&ring(&[OLD_SK, NEW_SK])).expect("the ring opens the blob");
        self.seal_next(&secret)
    }

    /// `secret`, sealed to the new key with the generation plus 1.
    pub fn seal_next(&self, secret: &str) -> Vec<u8> {
        seal(&RecipientPublicKey::from_bytes(NEW_PK), &self.aad(self.generation + 1), secret).expect("seal")
    }
}
