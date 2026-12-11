// SPDX-License-Identifier: Apache-2.0

//! The seal format of a credential (spec §6.3): the key ring, the AAD, the blob and the
//! versioned plaintext that holds the secret and the whole binding.

mod aad;
mod aead;
mod format;
mod keyring;

use std::io;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub use aad::{ACCESS_TOKEN_LABEL, AccessTokenAad, CREDENTIAL_LABEL, CredentialAad};
pub use format::{OpenError, SEAL_VERSION, SealError, SealedBlob, blob_key_id, open, seal};
pub use keyring::{KeyId, KeyRing, KeyRingError};

use crate::credential::{Binding, CredentialKind, CredentialSecret};

/// The version of the plaintext structure.
pub const SEALED_CREDENTIAL_VERSION: u8 = 1;

/// The plaintext of a credential seal: the secret and the whole binding (spec §6.4).
#[derive(Debug)]
pub struct SealedCredential {
    /// The structure version, `SEALED_CREDENTIAL_VERSION`.
    pub v: u8,
    pub kind: CredentialKind,
    pub binding: Binding,
    pub secret: CredentialSecret,
}

#[derive(Serialize)]
struct WireOut<'a> {
    v: u8,
    kind: &'a CredentialKind,
    binding: &'a Binding,
    secret: WireSecretOut,
}

#[derive(Serialize)]
struct WireSecretOut {
    value: B64Out,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<B64Out>,
}

/// Base64 of secret bytes. The string is zeroized on drop.
struct B64Out(Zeroizing<String>);

impl B64Out {
    fn of(bytes: &[u8]) -> B64Out {
        B64Out(Zeroizing::new(STANDARD.encode(bytes)))
    }
}

impl Serialize for B64Out {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireIn<'a> {
    v: u8,
    kind: CredentialKind,
    binding: Binding,
    #[serde(borrow)]
    secret: WireSecretIn<'a>,
}

/// The base64 strings borrow from the opened plaintext, so no extra copy of the secret is
/// made. Our own encoder never escapes a base64 character, so a borrow always succeeds for a
/// plaintext that `to_plaintext` wrote.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSecretIn<'a> {
    value: &'a str,
    #[serde(default)]
    client_secret: Option<&'a str>,
}

/// Counts the bytes that a serializer writes, so the output buffer is allocated once and never
/// moves (a move would leave a copy of the secret in freed memory).
struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SealedCredential {
    /// The JSON plaintext; the secret bytes are base64.
    pub fn to_plaintext(&self) -> Zeroizing<Vec<u8>> {
        let wire = WireOut {
            v: self.v,
            kind: &self.kind,
            binding: &self.binding,
            secret: WireSecretOut {
                value: B64Out::of(&self.secret.value),
                client_secret: self.secret.client_secret.as_deref().map(|c| B64Out::of(c)),
            },
        };
        // Serialization into memory of plain data types cannot fail.
        let mut counter = Counter(0);
        serde_json::to_writer(&mut counter, &wire).expect("the credential plaintext serializes");
        let mut out = Zeroizing::new(Vec::with_capacity(counter.0));
        serde_json::to_writer(&mut *out, &wire).expect("the credential plaintext serializes");
        out
    }

    /// Parse a plaintext that `open` returned. Any defect is `OpenError::Malformed`.
    pub fn from_plaintext(bytes: &[u8]) -> Result<SealedCredential, OpenError> {
        let wire: WireIn<'_> = serde_json::from_slice(bytes).map_err(|_| OpenError::Malformed)?;
        if wire.v != SEALED_CREDENTIAL_VERSION {
            return Err(OpenError::Malformed);
        }
        let decode = |s: &str| STANDARD.decode(s).map(Zeroizing::new).map_err(|_| OpenError::Malformed);
        let value = decode(wire.secret.value)?;
        let client_secret = wire.secret.client_secret.map(decode).transpose()?;
        Ok(SealedCredential {
            v: wire.v,
            kind: wire.kind,
            binding: wire.binding,
            secret: CredentialSecret { value, client_secret },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::{ClientAuth, HeaderFormat};

    fn binding() -> Binding {
        Binding {
            hosts: vec!["api.example.com:443".parse().unwrap(), "*.example.org:8443".parse().unwrap()],
            allow_wildcard: true,
            allow_private_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
            upstream_ca_pem: Some("-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n".into()),
            placeholder_env: Some("GITHUB_TOKEN".into()),
        }
    }

    fn secret(value: &[u8], client_secret: Option<&[u8]>) -> CredentialSecret {
        CredentialSecret {
            value: Zeroizing::new(value.to_vec()),
            client_secret: client_secret.map(|c| Zeroizing::new(c.to_vec())),
        }
    }

    #[test]
    fn sealed_credential_plaintext_round_trips_every_kind() {
        let kinds = [
            CredentialKind::StaticHeader {
                header: "x-api-key".into(),
                format: HeaderFormat::Raw,
            },
            CredentialKind::StaticHeader {
                header: "authorization".into(),
                format: HeaderFormat::Bearer,
            },
            CredentialKind::Basic { username: "bot".into() },
            CredentialKind::OAuthRefresh {
                token_url: "https://auth.example.com/token".into(),
                client_id: "cid".into(),
                scopes: vec!["read".into(), "write".into()],
                client_auth: ClientAuth::ClientSecretPost,
            },
            CredentialKind::OAuthClientCredentials {
                token_url: "https://auth.example.com/token".into(),
                client_id: "cid".into(),
                scopes: vec![],
                audience: Some("api".into()),
                client_auth: ClientAuth::ClientSecretBasic,
            },
        ];
        // Every byte value, so the base64 step is proved for each one.
        let all_bytes: Vec<u8> = (0..=255).collect();
        for kind in kinds {
            for client_secret in [None, Some(&b"client \x00\xff secret"[..])] {
                let c = SealedCredential {
                    v: SEALED_CREDENTIAL_VERSION,
                    kind: kind.clone(),
                    binding: binding(),
                    secret: secret(&all_bytes, client_secret),
                };
                let plain = c.to_plaintext();
                let back = SealedCredential::from_plaintext(&plain).unwrap();
                assert_eq!(back.v, SEALED_CREDENTIAL_VERSION);
                assert_eq!(back.kind, kind);
                assert_eq!(back.binding, binding());
                assert_eq!(&back.secret.value[..], &all_bytes[..]);
                assert_eq!(back.secret.client_secret.as_deref().map(|v| &v[..]), client_secret);
            }
        }
    }

    #[test]
    fn the_plaintext_holds_the_secret_only_as_base64() {
        let c = SealedCredential {
            v: SEALED_CREDENTIAL_VERSION,
            kind: CredentialKind::Basic { username: "bot".into() },
            binding: binding(),
            secret: secret(b"plain-secret-value-0123", Some(b"client-secret-value")),
        };
        let plain = c.to_plaintext();
        let v: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["kind"]["type"], "basic");
        assert_eq!(v["binding"]["hosts"][0], "api.example.com:443");
        assert_eq!(v["secret"]["value"], STANDARD.encode(b"plain-secret-value-0123"));
        assert_eq!(v["secret"]["client_secret"], STANDARD.encode(b"client-secret-value"));
        let text = String::from_utf8(plain.to_vec()).unwrap();
        assert!(!text.contains("plain-secret-value"));
        // The buffer was sized once: no spare capacity from a regrowth.
        assert_eq!(plain.len(), plain.capacity());
    }

    #[test]
    fn a_bad_plaintext_is_malformed() {
        let good = SealedCredential {
            v: SEALED_CREDENTIAL_VERSION,
            kind: CredentialKind::Basic { username: "bot".into() },
            binding: binding(),
            secret: secret(b"0123456789abcdef", None),
        }
        .to_plaintext();
        let mut v: serde_json::Value = serde_json::from_slice(&good).unwrap();
        let mut cases = vec![b"".to_vec(), b"not json".to_vec(), b"{}".to_vec()];
        v["v"] = 2.into();
        cases.push(serde_json::to_vec(&v).unwrap());
        v["v"] = 1.into();
        v["secret"]["value"] = "not base64!".into();
        cases.push(serde_json::to_vec(&v).unwrap());
        v["secret"]["value"] = STANDARD.encode(b"0123456789abcdef").into();
        v["extra"] = true.into();
        cases.push(serde_json::to_vec(&v).unwrap());
        for case in cases {
            assert_eq!(SealedCredential::from_plaintext(&case).unwrap_err(), OpenError::Malformed, "{}", String::from_utf8_lossy(&case));
        }
    }

    #[test]
    fn a_sealed_credential_survives_seal_and_open() {
        let ring = KeyRing::new(vec![Zeroizing::new([5; 32])], &KeyId::of(&[5; 32]).to_hex()).unwrap();
        let aad = CredentialAad {
            id: uuid::Uuid::from_u128(1),
            org: uuid::Uuid::from_u128(2),
            principal: uuid::Uuid::from_u128(3),
            generation: 1,
        }
        .encode();
        let c = SealedCredential {
            v: SEALED_CREDENTIAL_VERSION,
            kind: CredentialKind::Basic { username: "bot".into() },
            binding: binding(),
            secret: secret(b"0123456789abcdef", None),
        };
        let blob = seal(&ring, &aad, &c.to_plaintext()).unwrap();
        let back = SealedCredential::from_plaintext(&open(&ring, &aad, &blob.bytes).unwrap()).unwrap();
        assert_eq!(back.binding, binding());
        assert_eq!(&back.secret.value[..], b"0123456789abcdef");
    }
}
