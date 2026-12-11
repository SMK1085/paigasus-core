// SPDX-License-Identifier: Apache-2.0

//! The `Aead` wrapper: the only file that names the crypto crate.
//!
//! AES-256-GCM, SHA-256 and the system random generator, from `aws-lc-rs` (the one crypto
//! provider of the workspace, ADR-0029). Each call builds its own
//! `LessSafeKey` from the caller's key bytes, so no expanded key lives longer than one call.
//! No error from this file holds a key, a nonce or a plaintext.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::digest;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};

use super::format::SealError;

/// The length of an AES-256-GCM tag.
pub(crate) const TAG_LEN: usize = 16;
/// The length of an AES-256-GCM nonce (96 bits).
pub(crate) const NONCE_LEN: usize = 12;

fn key_of(key: &[u8; 32]) -> Option<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, key).ok().map(LessSafeKey::new)
}

/// Encrypt `buf` in place and append the tag.
///
/// The caller reserves `TAG_LEN` bytes of spare capacity, so the append does not move the
/// buffer and leave a copy of the plaintext in freed memory.
pub(crate) fn seal_in_place(key: &[u8; 32], nonce: [u8; NONCE_LEN], aad: &[u8], buf: &mut Vec<u8>) -> Result<(), SealError> {
    let key = key_of(key).ok_or(SealError::Crypto)?;
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), buf).map_err(|_| SealError::Crypto)
}

/// Decrypt `buf` (ciphertext and tag) in place. On success, the result is the plaintext prefix
/// of `buf`. Every failure is the same unit error: the caller cannot tell a wrong key from a
/// changed byte.
pub(crate) fn open_in_place<'a>(key: &[u8; 32], nonce: [u8; NONCE_LEN], aad: &[u8], buf: &'a mut [u8]) -> Result<&'a [u8], ()> {
    let key = key_of(key).ok_or(())?;
    key.open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), buf).map(|plain| &*plain).map_err(|_| ())
}

/// Fill `buf` from the system random generator.
pub(crate) fn fill_random(buf: &mut [u8]) -> Result<(), SealError> {
    SystemRandom::new().fill(buf).map_err(|_| SealError::Random)
}

/// SHA-256 of `data`.
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let d = digest::digest(&digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}
