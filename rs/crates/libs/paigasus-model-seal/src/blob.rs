// SPDX-License-Identifier: Apache-2.0

//! The sealed blob: `version (1 byte, = 1) ‖ key id (8 bytes) ‖ enc (32 bytes) ‖ ciphertext`.

use zeroize::{Zeroize as _, Zeroizing};

use crate::aad::CredentialAad;
use crate::hpke::{self, ENC_LEN};
use crate::keys::{KEY_ID_LEN, KeyId, KeyRing, RecipientPublicKey};

/// The HPKE `info` of every model credential seal.
pub const INFO: &[u8] = b"paigasus/model-credential/v1";

/// The only blob version.
pub const BLOB_VERSION: u8 = 1;

/// version, key id, enc.
const HEADER_LEN: usize = 1 + KEY_ID_LEN + ENC_LEN;

/// The AES-256-GCM tag.
const TAG_LEN: usize = 16;

/// The size of a blob of an empty secret, which is the shortest valid blob. A blob is this size
/// plus the number of bytes of its secret.
pub const BLOB_OVERHEAD: usize = HEADER_LEN + TAG_LEN;

/// A seal failed. It holds no data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the model credential could not be sealed")]
    Seal,
}

/// An open failed. It holds no data. `as_reason` is the metric label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum OpenError {
    #[error("the sealed model credential names a key id that is not in the key ring")]
    UnknownKeyId,
    #[error("the sealed model credential does not open for this credential")]
    AadMismatch,
    #[error("the sealed model credential is not a valid blob")]
    Format,
    /// aws-lc could not make a context or a key (for example an allocation failure). It says
    /// nothing about the blob, so it is not reported as tampering.
    #[error("the sealed model credential could not be opened because of an internal failure")]
    Internal,
}

impl OpenError {
    pub fn as_reason(&self) -> &'static str {
        match self {
            Self::UnknownKeyId => "unknown_key_id",
            Self::AadMismatch => "aad_mismatch",
            Self::Format => "format",
            Self::Internal => "internal",
        }
    }
}

/// Seals `secret` to `pk`, bound to `aad`.
pub fn seal(pk: &RecipientPublicKey, aad: &CredentialAad<'_>, secret: &str) -> Result<Vec<u8>, SealError> {
    let (enc, ct) = hpke::seal_base(pk.bytes(), INFO, &aad.encode(), secret.as_bytes()).map_err(|_| SealError::Seal)?;
    Ok(assemble(pk.id(), &enc, &ct))
}

/// Opens `blob` with the key of its key id. The secret is zeroized on drop.
pub fn open(ring: &KeyRing, aad: &CredentialAad<'_>, blob: &[u8]) -> Result<Zeroizing<String>, OpenError> {
    let (id, enc, ct) = parse(blob).ok_or(OpenError::Format)?;
    let sk = ring.find(&id).ok_or(OpenError::UnknownKeyId)?;
    let pt = hpke::open_base(sk, enc, INFO, &aad.encode(), ct).map_err(open_error)?;
    into_secret(pt)
}

/// A recipient setup or decryption failure (a wrong key, a changed enc, AAD or ciphertext) is an
/// AAD mismatch. A failure to make a context or a key is internal.
fn open_error(e: hpke::HpkeError) -> OpenError {
    match e {
        hpke::HpkeError::Open => OpenError::AadMismatch,
        hpke::HpkeError::Setup | hpke::HpkeError::Seal => OpenError::Internal,
    }
}

/// The key id of a well-formed blob, or `None`.
pub fn blob_key_id(blob: &[u8]) -> Option<KeyId> {
    parse(blob).map(|(id, _, _)| id)
}

fn assemble(id: KeyId, enc: &[u8; ENC_LEN], ct: &[u8]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(HEADER_LEN + ct.len());
    blob.push(BLOB_VERSION);
    blob.extend_from_slice(id.as_bytes());
    blob.extend_from_slice(enc);
    blob.extend_from_slice(ct);
    blob
}

fn parse(blob: &[u8]) -> Option<(KeyId, &[u8; ENC_LEN], &[u8])> {
    if blob.len() < BLOB_OVERHEAD || blob[0] != BLOB_VERSION {
        return None;
    }
    let id: [u8; KEY_ID_LEN] = blob[1..1 + KEY_ID_LEN].try_into().ok()?;
    let enc: &[u8; ENC_LEN] = blob[1 + KEY_ID_LEN..HEADER_LEN].try_into().ok()?;
    Some((KeyId::from_bytes(id), enc, &blob[HEADER_LEN..]))
}

/// Moves the plaintext buffer into a `String` without a copy. A non-UTF-8 plaintext is zeroized
/// and gives `Format`.
fn into_secret(mut pt: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, OpenError> {
    let bytes = std::mem::take(&mut *pt);
    match String::from_utf8(bytes) {
        Ok(secret) => Ok(Zeroizing::new(secret)),
        Err(e) => {
            e.into_bytes().zeroize();
            Err(OpenError::Format)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aad::ScopeRef;
    use uuid::Uuid;

    const SK: [u8; 32] = [0x11; 32];

    fn aad() -> CredentialAad<'static> {
        CredentialAad {
            org: Uuid::from_u128(1),
            scope: ScopeRef::Org,
            credential_id: Uuid::from_u128(2),
            generation: 1,
            provider: "openai",
            base_url: None,
        }
    }

    #[test]
    fn a_non_utf8_plaintext_is_format() {
        let pk = RecipientPublicKey::from_bytes(hpke::public_key_of(&SK).expect("pk"));
        let (enc, ct) = hpke::seal_base(pk.bytes(), INFO, &aad().encode(), &[0x66, 0xff, 0xfe]).expect("seal");
        let blob = assemble(pk.id(), &enc, &ct);
        let ring = KeyRing::new(vec![Zeroizing::new(SK)]).expect("ring");
        assert_eq!(open(&ring, &aad(), &blob).err(), Some(OpenError::Format));
        // Control: a UTF-8 plaintext in the same layout opens.
        let (enc, ct) = hpke::seal_base(pk.bytes(), INFO, &aad().encode(), b"ok").expect("seal");
        assert_eq!(open(&ring, &aad(), &assemble(pk.id(), &enc, &ct)).expect("open").as_str(), "ok");
    }

    #[test]
    fn another_info_does_not_open() {
        let pk = RecipientPublicKey::from_bytes(hpke::public_key_of(&SK).expect("pk"));
        let (enc, ct) = hpke::seal_base(pk.bytes(), b"paigasus/model-credential/v2", &aad().encode(), b"x").expect("seal");
        let ring = KeyRing::new(vec![Zeroizing::new(SK)]).expect("ring");
        assert_eq!(open(&ring, &aad(), &assemble(pk.id(), &enc, &ct)).err(), Some(OpenError::AadMismatch));
    }

    #[test]
    fn only_an_hpke_open_failure_is_an_aad_mismatch() {
        // aws-lc gives no way to force an allocation failure, so the mapping is tested directly.
        assert_eq!(open_error(hpke::HpkeError::Open), OpenError::AadMismatch);
        assert_eq!(open_error(hpke::HpkeError::Setup), OpenError::Internal);
        assert_eq!(open_error(hpke::HpkeError::Seal), OpenError::Internal);
        assert_eq!(OpenError::Internal.as_reason(), "internal");
    }

    #[test]
    fn the_blob_overhead_is_57() {
        assert_eq!(BLOB_OVERHEAD, 57);
    }
}
