// SPDX-License-Identifier: Apache-2.0

//! The sealed blob (spec §6.3):
//!
//! `version (1, = 1) ‖ key_id (8) ‖ wrapped DEK (48) ‖ KEK nonce (12) ‖ data nonce (12) ‖ ciphertext+tag`
//!
//! A fresh random 32-byte data key (DEK) encrypts the plaintext. The primary KEK encrypts the
//! DEK. Both use AES-256-GCM with a random 96-bit nonce and the same AAD.

use std::fmt;

use zeroize::Zeroizing;

use super::aead::{self, NONCE_LEN, TAG_LEN};
use super::keyring::{KeyId, KeyRing};

/// The version byte of the blob layout.
pub const SEAL_VERSION: u8 = 1;

const DEK_LEN: usize = 32;
const KEY_ID_LEN: usize = 8;
const WRAPPED_DEK_LEN: usize = DEK_LEN + TAG_LEN;
const KEY_ID_AT: usize = 1;
const WRAPPED_DEK_AT: usize = KEY_ID_AT + KEY_ID_LEN;
const KEK_NONCE_AT: usize = WRAPPED_DEK_AT + WRAPPED_DEK_LEN;
const DATA_NONCE_AT: usize = KEK_NONCE_AT + NONCE_LEN;
const CIPHERTEXT_AT: usize = DATA_NONCE_AT + NONCE_LEN;
/// The shortest blob: a header and the tag of an empty plaintext.
const MIN_BLOB_LEN: usize = CIPHERTEXT_AT + TAG_LEN;

/// A seal failed. No variant holds a key or a plaintext.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SealError {
    #[error("the system random generator failed")]
    Random,
    #[error("the AEAD seal failed")]
    Crypto,
}

/// A blob did not open. No variant holds a key, a blob or a plaintext.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("the blob names a key that the key ring does not hold")]
    UnknownKey,
    #[error("the blob does not authenticate")]
    AuthFailed,
    #[error("the blob is malformed")]
    Malformed,
}

/// A sealed blob and the hex id of the KEK that wrapped its DEK.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedBlob {
    pub key_id: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for SealedBlob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedBlob").field("key_id", &self.key_id).field("len", &self.bytes.len()).finish()
    }
}

/// Seal `plaintext` under the primary KEK of `ring`, bound to `aad`.
pub fn seal(ring: &KeyRing, aad: &[u8], plaintext: &[u8]) -> Result<SealedBlob, SealError> {
    let mut dek = Zeroizing::new([0u8; DEK_LEN]);
    aead::fill_random(&mut dek[..])?;
    let mut data_nonce = [0u8; NONCE_LEN];
    aead::fill_random(&mut data_nonce)?;

    // The capacity holds the tag, so the buffer never moves while it holds the plaintext.
    let mut data = Zeroizing::new(Vec::with_capacity(plaintext.len() + TAG_LEN));
    data.extend_from_slice(plaintext);
    aead::seal_in_place(&dek, data_nonce, aad, &mut data)?;

    let mut kek_nonce = [0u8; NONCE_LEN];
    aead::fill_random(&mut kek_nonce)?;
    let mut wrapped = Zeroizing::new(Vec::with_capacity(WRAPPED_DEK_LEN));
    wrapped.extend_from_slice(&dek[..]);
    let primary = ring.primary();
    aead::seal_in_place(ring.primary_key(), kek_nonce, aad, &mut wrapped)?;

    let mut bytes = Vec::with_capacity(CIPHERTEXT_AT + data.len());
    bytes.push(SEAL_VERSION);
    bytes.extend_from_slice(primary.as_bytes());
    bytes.extend_from_slice(&wrapped);
    bytes.extend_from_slice(&kek_nonce);
    bytes.extend_from_slice(&data_nonce);
    bytes.extend_from_slice(&data);
    debug_assert_eq!(bytes.len(), MIN_BLOB_LEN + plaintext.len());
    Ok(SealedBlob { key_id: primary.to_hex(), bytes })
}

/// Open a blob that `seal` made with the same `aad`.
pub fn open(ring: &KeyRing, aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
    if blob.len() < MIN_BLOB_LEN || blob[0] != SEAL_VERSION {
        return Err(OpenError::Malformed);
    }
    let key_id = KeyId::from_bytes(field(blob, KEY_ID_AT)?);
    let kek = ring.key(&key_id).ok_or(OpenError::UnknownKey)?;
    let kek_nonce: [u8; NONCE_LEN] = field(blob, KEK_NONCE_AT)?;
    let data_nonce: [u8; NONCE_LEN] = field(blob, DATA_NONCE_AT)?;

    let mut wrapped = Zeroizing::new(blob[WRAPPED_DEK_AT..KEK_NONCE_AT].to_vec());
    let dek = aead::open_in_place(kek, kek_nonce, aad, &mut wrapped).map_err(|_| OpenError::AuthFailed)?;
    let dek: Zeroizing<[u8; DEK_LEN]> = Zeroizing::new(dek.try_into().map_err(|_| OpenError::Malformed)?);

    let mut data = Zeroizing::new(blob[CIPHERTEXT_AT..].to_vec());
    let plain_len = aead::open_in_place(&dek, data_nonce, aad, &mut data).map_err(|_| OpenError::AuthFailed)?.len();
    // The tag bytes stay in the spare capacity; the zeroizing drop clears the whole capacity.
    data.truncate(plain_len);
    Ok(data)
}

/// The id of the KEK inside a well-formed version-1 blob (the incident procedure, spec §12.3).
/// `None` for a blob with another version or one too short to be a blob.
pub fn blob_key_id(blob: &[u8]) -> Option<KeyId> {
    if blob.len() < MIN_BLOB_LEN || blob[0] != SEAL_VERSION {
        return None;
    }
    field(blob, KEY_ID_AT).ok().map(KeyId::from_bytes)
}

/// The fixed-size field of `blob` at `at`. The caller has checked `MIN_BLOB_LEN`.
fn field<const N: usize>(blob: &[u8], at: usize) -> Result<[u8; N], OpenError> {
    blob.get(at..at + N).and_then(|s| s.try_into().ok()).ok_or(OpenError::Malformed)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::super::aad::{ACCESS_TOKEN_LABEL, CredentialAad, encode_fields};
    use super::*;

    fn ring(keys: &[u8], primary: u8) -> KeyRing {
        let keys = keys.iter().map(|b| Zeroizing::new([*b; 32])).collect();
        KeyRing::new(keys, &KeyId::of(&[primary; 32]).to_hex()).unwrap()
    }

    fn aad() -> CredentialAad {
        CredentialAad {
            id: Uuid::from_u128(1),
            org: Uuid::from_u128(2),
            principal: Uuid::from_u128(3),
            generation: 1,
        }
    }

    const PLAIN: &[u8] = b"a secret of more than sixteen bytes";

    #[test]
    fn seal_round_trip_opens() {
        let r = ring(&[1], 1);
        let a = aad().encode();
        let blob = seal(&r, &a, PLAIN).unwrap();
        assert_eq!(blob.key_id, r.primary().to_hex());
        assert_eq!(blob.bytes.len(), MIN_BLOB_LEN + PLAIN.len());
        assert_eq!(blob.bytes[0], SEAL_VERSION);
        assert_eq!(&blob.bytes[1..9], r.primary().as_bytes());
        assert_eq!(&open(&r, &a, &blob.bytes).unwrap()[..], PLAIN);
        // An empty plaintext seals and opens too.
        let empty = seal(&r, &a, b"").unwrap();
        assert_eq!(empty.bytes.len(), MIN_BLOB_LEN);
        assert!(open(&r, &a, &empty.bytes).unwrap().is_empty());
    }

    #[test]
    fn two_seals_of_the_same_input_differ() {
        let r = ring(&[1], 1);
        let a = aad().encode();
        let x = seal(&r, &a, PLAIN).unwrap().bytes;
        let y = seal(&r, &a, PLAIN).unwrap().bytes;
        // The wrapped DEK, both nonces and the ciphertext are all fresh.
        assert_ne!(x[WRAPPED_DEK_AT..KEK_NONCE_AT], y[WRAPPED_DEK_AT..KEK_NONCE_AT]);
        assert_ne!(x[KEK_NONCE_AT..DATA_NONCE_AT], y[KEK_NONCE_AT..DATA_NONCE_AT]);
        assert_ne!(x[DATA_NONCE_AT..CIPHERTEXT_AT], y[DATA_NONCE_AT..CIPHERTEXT_AT]);
        assert_ne!(x[CIPHERTEXT_AT..], y[CIPHERTEXT_AT..]);
        // The ciphertext is not the plaintext.
        assert_ne!(&x[CIPHERTEXT_AT..CIPHERTEXT_AT + PLAIN.len()], PLAIN);
    }

    #[test]
    fn aad_mismatch_does_not_open() {
        let r = ring(&[1], 1);
        let base = aad();
        let blob = seal(&r, &base.encode(), PLAIN).unwrap().bytes;
        let others = [
            CredentialAad { id: Uuid::from_u128(9), ..base },
            CredentialAad { org: Uuid::from_u128(9), ..base },
            CredentialAad {
                principal: Uuid::from_u128(9),
                ..base
            },
            CredentialAad { generation: 2, ..base },
        ];
        for other in others {
            assert_eq!(open(&r, &other.encode(), &blob).unwrap_err(), OpenError::AuthFailed, "{other:?}");
        }
        // The same field bytes under the access-token label.
        let relabelled = encode_fields(&[
            ACCESS_TOKEN_LABEL.as_bytes(),
            base.id.as_bytes(),
            base.org.as_bytes(),
            base.principal.as_bytes(),
            &base.generation.to_be_bytes(),
        ]);
        assert_eq!(open(&r, &relabelled, &blob).unwrap_err(), OpenError::AuthFailed);
        // The control: the right AAD still opens.
        assert!(open(&r, &base.encode(), &blob).is_ok());
    }

    #[test]
    fn a_blob_under_an_unknown_key_reports_unknown_key() {
        let a = aad().encode();
        let blob = seal(&ring(&[1], 1), &a, PLAIN).unwrap().bytes;
        assert_eq!(open(&ring(&[2], 2), &a, &blob).unwrap_err(), OpenError::UnknownKey);
    }

    #[test]
    fn a_rotated_ring_opens_old_blobs_and_seals_with_the_new_primary() {
        let a = aad().encode();
        let old = seal(&ring(&[1], 1), &a, PLAIN).unwrap();
        let rotated = ring(&[1, 2], 2);
        assert_eq!(&open(&rotated, &a, &old.bytes).unwrap()[..], PLAIN);
        let new = seal(&rotated, &a, PLAIN).unwrap();
        let k2 = KeyId::of(&[2; 32]);
        assert_eq!(blob_key_id(&new.bytes), Some(k2));
        assert_eq!(new.key_id, k2.to_hex());
        assert_eq!(blob_key_id(&old.bytes), Some(KeyId::of(&[1; 32])));
        assert_eq!(&open(&rotated, &a, &new.bytes).unwrap()[..], PLAIN);
        // The old ring cannot open a blob under the new primary.
        assert_eq!(open(&ring(&[1], 1), &a, &new.bytes).unwrap_err(), OpenError::UnknownKey);
    }

    #[test]
    fn a_flipped_byte_anywhere_fails_authentication() {
        let r = ring(&[1], 1);
        let a = aad().encode();
        let blob = seal(&r, &a, PLAIN).unwrap().bytes;
        for i in 0..blob.len() {
            let mut bad = blob.clone();
            bad[i] ^= 0x01;
            let want = match i {
                0 => OpenError::Malformed,
                1..=8 => OpenError::UnknownKey,
                _ => OpenError::AuthFailed,
            };
            assert_eq!(open(&r, &a, &bad).unwrap_err(), want, "byte {i}");
        }
    }

    #[test]
    fn a_short_blob_is_malformed() {
        let r = ring(&[1], 1);
        let a = aad().encode();
        let blob = seal(&r, &a, b"").unwrap().bytes;
        for len in [0, 1, 9, MIN_BLOB_LEN - 1] {
            assert_eq!(open(&r, &a, &blob[..len]).unwrap_err(), OpenError::Malformed, "len {len}");
            assert_eq!(blob_key_id(&blob[..len]), None, "len {len}");
        }
        // A blob of one more byte than the shortest is a changed tag, not a short blob.
        let long = seal(&r, &a, b"x").unwrap().bytes;
        assert_eq!(open(&r, &a, &long[..MIN_BLOB_LEN]).unwrap_err(), OpenError::AuthFailed);
    }

    #[test]
    fn blob_key_id_needs_the_version_byte() {
        let r = ring(&[1], 1);
        let mut blob = seal(&r, &aad().encode(), PLAIN).unwrap().bytes;
        assert_eq!(blob_key_id(&blob), Some(r.primary()));
        blob[0] = 2;
        assert_eq!(blob_key_id(&blob), None);
    }

    #[test]
    fn the_errors_and_the_blob_debug_hold_no_secret() {
        let r = ring(&[1], 1);
        let blob = seal(&r, &aad().encode(), PLAIN).unwrap();
        assert_eq!(format!("{blob:?}"), format!("SealedBlob {{ key_id: \"{}\", len: {} }}", blob.key_id, blob.bytes.len()));
        for e in [OpenError::UnknownKey, OpenError::AuthFailed, OpenError::Malformed] {
            assert!(!e.to_string().is_empty());
        }
    }
}
