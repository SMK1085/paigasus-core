// SPDX-License-Identifier: Apache-2.0

//! Sealed credential plaintexts and blobs for the Postgres-backed test binaries.

use paigasus_egress_core::seal::{self, SealedCredential};
use paigasus_egress_core::{Binding, CredentialAad, CredentialKind, CredentialSecret, HeaderFormat, KeyRing};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::schema::Seed;

/// The plaintext of a static bearer credential bound to `hosts`.
pub fn plaintext(hosts: &[&str], allow_wildcard: bool) -> Zeroizing<Vec<u8>> {
    SealedCredential {
        v: 1,
        kind: CredentialKind::StaticHeader {
            header: "authorization".into(),
            format: HeaderFormat::Bearer,
        },
        binding: Binding {
            hosts: hosts.iter().map(|h| h.parse().expect("a host pattern")).collect(),
            allow_wildcard,
            allow_private_cidrs: Vec::new(),
            upstream_ca_pem: None,
            placeholder_env: None,
        },
        secret: CredentialSecret {
            value: Zeroizing::new(b"a-secret-value-of-24-byte".to_vec()),
            client_secret: None,
        },
    }
    .to_plaintext()
}

/// The blob and key id of `plain`, sealed under `ring` for the row `id` of generation `generation`.
pub fn sealed_for(ring: &KeyRing, s: &Seed, id: Uuid, generation: i64, plain: &[u8]) -> (String, Vec<u8>) {
    let aad = CredentialAad {
        id,
        org: s.org,
        principal: s.principal,
        generation,
    };
    let blob = seal::seal(ring, &aad.encode(), plain).expect("seal");
    (blob.key_id, blob.bytes)
}
