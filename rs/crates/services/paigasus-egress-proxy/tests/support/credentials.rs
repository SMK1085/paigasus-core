// SPDX-License-Identifier: Apache-2.0

//! Sealed credential plaintexts and blobs for the Postgres-backed test binaries.

use paigasus_egress_core::seal::{self, SealedCredential};
use paigasus_egress_core::{Binding, CredentialAad, CredentialKind, CredentialSecret, HeaderFormat, KeyRing};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::schema::Seed;

/// The secret of [`plaintext`].
pub const SECRET: &str = "a-secret-value-of-24-byte";

/// The plaintext of a static bearer credential bound to `hosts`.
pub fn plaintext(hosts: &[&str], allow_wildcard: bool) -> Zeroizing<Vec<u8>> {
    Plain::bearer(hosts).wildcard(allow_wildcard).plaintext()
}

/// A credential plaintext, built field by field.
pub struct Plain {
    pub kind: CredentialKind,
    pub binding: Binding,
    pub secret: Vec<u8>,
    /// The client secret of an `OAuthRefresh` credential.
    pub client_secret: Option<Vec<u8>>,
}

impl Plain {
    /// A static `authorization: Bearer <SECRET>` credential bound to `hosts`.
    pub fn bearer(hosts: &[&str]) -> Plain {
        Plain {
            kind: CredentialKind::StaticHeader {
                header: "authorization".into(),
                format: HeaderFormat::Bearer,
            },
            binding: Binding {
                hosts: hosts.iter().map(|h| h.parse().expect("a host pattern")).collect(),
                allow_wildcard: false,
                allow_private_cidrs: Vec::new(),
                upstream_ca_pem: None,
                placeholder_env: None,
            },
            secret: SECRET.as_bytes().to_vec(),
            client_secret: None,
        }
    }

    pub fn kind(mut self, kind: CredentialKind) -> Plain {
        self.kind = kind;
        self
    }

    pub fn wildcard(mut self, allow: bool) -> Plain {
        self.binding.allow_wildcard = allow;
        self
    }

    pub fn private(mut self, cidrs: &[&str]) -> Plain {
        self.binding.allow_private_cidrs = cidrs.iter().map(|c| c.parse().expect("a network")).collect();
        self
    }

    pub fn ca(mut self, pem: &str) -> Plain {
        self.binding.upstream_ca_pem = Some(pem.to_owned());
        self
    }

    pub fn secret(mut self, secret: &str) -> Plain {
        self.secret = secret.as_bytes().to_vec();
        self
    }

    pub fn client_secret(mut self, secret: &str) -> Plain {
        self.client_secret = Some(secret.as_bytes().to_vec());
        self
    }

    pub fn plaintext(self) -> Zeroizing<Vec<u8>> {
        SealedCredential {
            v: 1,
            kind: self.kind,
            binding: self.binding,
            secret: CredentialSecret {
                value: Zeroizing::new(self.secret),
                client_secret: self.client_secret.map(Zeroizing::new),
            },
        }
        .to_plaintext()
    }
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
