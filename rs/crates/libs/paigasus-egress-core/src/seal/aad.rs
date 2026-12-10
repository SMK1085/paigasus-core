// SPDX-License-Identifier: Apache-2.0

//! The additional authenticated data (AAD) of a seal (spec §6.3).
//!
//! The encoding is canonical: for each field in order, a `u32` big-endian length and then the
//! bytes. The domain label comes first. A UUID is its 16 raw bytes; an integer is 8 bytes big
//! endian. So a blob copied to another row, principal, generation or domain does not open.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The domain label of a credential seal.
pub const CREDENTIAL_LABEL: &str = "paigasus.egress.credential.v1";
/// The domain label of a cached access-token seal.
pub const ACCESS_TOKEN_LABEL: &str = "paigasus.egress.access_token.v1";

/// The row identity that a credential seal is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialAad {
    pub id: Uuid,
    pub org: Uuid,
    pub principal: Uuid,
    pub generation: i64,
}

impl CredentialAad {
    pub fn encode(&self) -> Vec<u8> {
        encode_fields(&[
            CREDENTIAL_LABEL.as_bytes(),
            self.id.as_bytes(),
            self.org.as_bytes(),
            self.principal.as_bytes(),
            &self.generation.to_be_bytes(),
        ])
    }
}

/// The identity that a cached access-token seal is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessTokenAad {
    pub credential_id: Uuid,
    pub generation: i64,
    pub expires_at_unix_micros: i64,
}

impl AccessTokenAad {
    pub fn encode(&self) -> Vec<u8> {
        encode_fields(&[
            ACCESS_TOKEN_LABEL.as_bytes(),
            self.credential_id.as_bytes(),
            &self.generation.to_be_bytes(),
            &self.expires_at_unix_micros.to_be_bytes(),
        ])
    }
}

pub(crate) fn encode_fields(fields: &[&[u8]]) -> Vec<u8> {
    let len = fields.iter().map(|f| 4 + f.len()).sum();
    let mut out = Vec::with_capacity(len);
    for f in fields {
        // Every field here is a label, a UUID or an integer: far below u32::MAX.
        let n = u32::try_from(f.len()).expect("an AAD field is shorter than 4 GiB");
        out.extend_from_slice(&n.to_be_bytes());
        out.extend_from_slice(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn the_aad_encoding_is_length_prefixed() {
        let aad = CredentialAad {
            id: Uuid::from_u128(0x0102),
            org: Uuid::from_u128(0x0304),
            principal: Uuid::from_u128(0x0506),
            generation: 7,
        };
        let expected = [
            "0000001d",
            &hex(b"paigasus.egress.credential.v1"),
            "00000010",
            "00000000000000000000000000000102",
            "00000010",
            "00000000000000000000000000000304",
            "00000010",
            "00000000000000000000000000000506",
            "00000008",
            "0000000000000007",
        ]
        .concat();
        assert_eq!(hex(&aad.encode()), expected);
        assert_eq!(aad.encode().len(), 4 + 29 + 3 * (4 + 16) + 4 + 8);

        let token = AccessTokenAad {
            credential_id: Uuid::from_u128(0x0102),
            generation: 2,
            expires_at_unix_micros: -1,
        };
        let expected = [
            "0000001f",
            &hex(b"paigasus.egress.access_token.v1"),
            "00000010",
            "00000000000000000000000000000102",
            "00000008",
            "0000000000000002",
            "00000008",
            "ffffffffffffffff",
        ]
        .concat();
        assert_eq!(hex(&token.encode()), expected);
    }

    #[test]
    fn the_credential_aad_has_the_documented_json_shape() {
        let aad = CredentialAad {
            id: Uuid::from_u128(1),
            org: Uuid::from_u128(2),
            principal: Uuid::from_u128(3),
            generation: 4,
        };
        let v = serde_json::to_value(aad).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "id": "00000000-0000-0000-0000-000000000001",
                "org": "00000000-0000-0000-0000-000000000002",
                "principal": "00000000-0000-0000-0000-000000000003",
                "generation": 4,
            })
        );
        assert_eq!(serde_json::from_value::<CredentialAad>(v).unwrap(), aad);
    }
}
