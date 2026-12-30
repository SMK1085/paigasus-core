// SPDX-License-Identifier: Apache-2.0

//! Key ids, the recipient public key (IAM) and the key ring of private keys (gateway).
//!
//! No type here prints key bytes: `Debug` and every error show key ids and paths only.

use std::fmt;
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use aws_lc_rs::digest;
use zeroize::Zeroizing;

use crate::hpke;

/// The length of an X25519 key and of a key file.
const KEY_LEN: usize = 32;

/// The length of a key id.
pub(crate) const KEY_ID_LEN: usize = 8;

/// `SHA-256(recipient public key)[..8]`. It names the key that a blob is sealed to.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyId([u8; KEY_ID_LEN]);

impl KeyId {
    /// The key id of an X25519 public key.
    pub(crate) fn of_public_key(pk: &[u8; KEY_LEN]) -> Self {
        let digest = digest::digest(&digest::SHA256, pk);
        let mut id = [0u8; KEY_ID_LEN];
        id.copy_from_slice(&digest.as_ref()[..KEY_ID_LEN]);
        Self(id)
    }

    /// A key id from its 8 bytes.
    pub fn from_bytes(bytes: [u8; KEY_ID_LEN]) -> Self {
        Self(bytes)
    }

    /// A key id from exactly 16 hex characters, upper case or lower case.
    pub fn from_hex(text: &str) -> Option<Self> {
        // `from_str_radix` also accepts a leading `+`, so check each byte first.
        if text.len() != 2 * KEY_ID_LEN || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(text, 16).ok().map(|id| Self(id.to_be_bytes()))
    }

    /// The 8 bytes, as the blob holds them.
    pub fn as_bytes(&self) -> &[u8; KEY_ID_LEN] {
        &self.0
    }

    /// Lower-case hex, 16 characters.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({})", self.to_hex())
    }
}

/// The X25519 public key that IAM seals to.
#[derive(Clone, PartialEq, Eq)]
pub struct RecipientPublicKey {
    bytes: [u8; KEY_LEN],
    id: KeyId,
}

impl RecipientPublicKey {
    pub fn from_bytes(b: [u8; 32]) -> Self {
        Self {
            id: KeyId::of_public_key(&b),
            bytes: b,
        }
    }

    /// Reads a file of exactly 32 raw bytes.
    pub fn read_file(p: &Path) -> Result<Self, KeyFileError> {
        read_key_file(p).map(|b| Self::from_bytes(**b))
    }

    pub fn id(&self) -> KeyId {
        self.id
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl fmt::Debug for RecipientPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientPublicKey").field("id", &self.id).finish_non_exhaustive()
    }
}

/// A private key on the heap. A move of the box copies the pointer only, so no stale copy of the
/// key stays in a freed buffer or a stack frame. The key is zeroized when the box drops.
type BoxedKey = Box<Zeroizing<[u8; KEY_LEN]>>;

/// A zeroed key buffer on the heap, ready to be filled in place.
fn boxed_zero_key() -> BoxedKey {
    Box::new(Zeroizing::new([0u8; KEY_LEN]))
}

/// The X25519 private keys that the gateway opens blobs with, each under its key id.
pub struct KeyRing {
    keys: Vec<(RecipientPublicKey, BoxedKey)>,
}

impl KeyRing {
    /// Builds a ring. The key id of each key is the id of its public key. An empty ring, or two
    /// keys with the same id, is an error.
    ///
    /// Each key is copied in place into its own heap box. The input `Vec` then drops normally,
    /// so `Zeroizing` clears every input element in place: no element is moved out, and no stale
    /// copy stays in the freed input buffer.
    pub fn new(keys: Vec<Zeroizing<[u8; 32]>>) -> Result<Self, KeyRingError> {
        let boxed = keys
            .iter()
            .map(|key| {
                let mut b = boxed_zero_key();
                b.copy_from_slice(&key[..]);
                b
            })
            .collect();
        drop(keys);
        Self::from_boxed(boxed)
    }

    /// Reads each file (exactly 32 raw bytes) and builds the ring.
    pub fn load(paths: &[PathBuf]) -> Result<Self, KeyRingLoadError> {
        let keys = paths.iter().map(|p| read_key_file(p)).collect::<Result<Vec<_>, _>>()?;
        Ok(Self::from_boxed(keys)?)
    }

    fn from_boxed(keys: Vec<BoxedKey>) -> Result<Self, KeyRingError> {
        if keys.is_empty() {
            return Err(KeyRingError::Empty);
        }
        let mut ring: Vec<(RecipientPublicKey, BoxedKey)> = Vec::with_capacity(keys.len());
        for key in keys {
            let pk = hpke::public_key_of(&key).map_err(|_| KeyRingError::InvalidKey)?;
            let pk = RecipientPublicKey::from_bytes(pk);
            if ring.iter().any(|(other, _)| other.id == pk.id) {
                return Err(KeyRingError::DuplicateKey);
            }
            ring.push((pk, key));
        }
        Ok(Self { keys: ring })
    }

    /// The key ids, in the order of the keys.
    pub fn ids(&self) -> Vec<KeyId> {
        self.keys.iter().map(|(pk, _)| pk.id).collect()
    }

    /// The public key of the ring key with this id.
    pub fn public_key(&self, id: &KeyId) -> Option<&RecipientPublicKey> {
        self.keys.iter().map(|(pk, _)| pk).find(|pk| pk.id == *id)
    }

    pub(crate) fn find(&self, id: &KeyId) -> Option<&[u8; KEY_LEN]> {
        self.keys.iter().find(|(pk, _)| pk.id == *id).map(|(_, key)| &***key)
    }
}

impl fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRing").field("ids", &self.ids()).finish()
    }
}

/// A key ring that cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyRingError {
    #[error("the sealed credential key ring holds no key")]
    Empty,
    #[error("two keys of the sealed credential key ring have the same key id")]
    DuplicateKey,
    /// aws-lc refused a private key. Every 32-byte string is a valid X25519 private key, so this
    /// is an aws-lc failure (for example an allocation), not a bad file.
    #[error("aws-lc refused a key of the sealed credential key ring")]
    InvalidKey,
}

/// A key file that cannot be read. It names the path, never the bytes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyFileError {
    #[error("cannot read the key file {}", path.display())]
    Io { path: PathBuf },
    /// `len` is the number of bytes read. The read stops at 33, so 33 means "more than 32".
    #[error("the key file {} must hold exactly 32 bytes, it holds {}", path.display(), if *len > KEY_LEN { "more" } else { "fewer" })]
    Length { path: PathBuf, len: usize },
}

/// `KeyRing::load` failed: a bad file, or a ring that cannot be built (ruling F11).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyRingLoadError {
    #[error(transparent)]
    File(#[from] KeyFileError),
    #[error(transparent)]
    Ring(#[from] KeyRingError),
}

/// Reads exactly 32 raw bytes. It reads one byte more to find a longer file without reading all
/// of it (as `paigasus-egress-proxy/src/keys.rs` does). The buffers are zeroized on drop.
fn read_key_file(path: &Path) -> Result<BoxedKey, KeyFileError> {
    let io = || KeyFileError::Io { path: path.to_path_buf() };
    let mut file = fs::File::open(path).map_err(|_| io())?;
    // Both buffers are on the heap, so a return moves a pointer, not the key bytes.
    let mut buf = Box::new(Zeroizing::new([0u8; KEY_LEN + 1]));
    let mut len = 0;
    while len < buf.len() {
        match file.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Err(io()),
        }
    }
    if len != KEY_LEN {
        return Err(KeyFileError::Length { path: path.to_path_buf(), len });
    }
    let mut key = boxed_zero_key();
    key.copy_from_slice(&buf[..KEY_LEN]);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_id_round_trips_through_bytes() {
        let id = KeyId::from_bytes([0, 1, 2, 3, 0xfc, 0xfd, 0xfe, 0xff]);
        assert_eq!(id.to_hex(), "00010203fcfdfeff");
        assert_eq!(id.as_bytes(), &[0, 1, 2, 3, 0xfc, 0xfd, 0xfe, 0xff]);
    }

    #[test]
    fn debug_of_a_public_key_shows_the_id_only() {
        let pk = RecipientPublicKey::from_bytes([0x5a; 32]);
        let debug = format!("{pk:?}");
        assert!(debug.contains(&pk.id().to_hex()), "{debug}");
        assert!(!debug.contains("5a5a") && !debug.contains("90, 90"), "{debug}");
    }

    #[test]
    fn find_returns_the_key_of_the_id() {
        let ring = KeyRing::new(vec![Zeroizing::new([1u8; 32]), Zeroizing::new([2u8; 32])]).expect("ring");
        let ids = ring.ids();
        assert_eq!(ring.find(&ids[0]), Some(&[1u8; 32]));
        assert_eq!(ring.find(&ids[1]), Some(&[2u8; 32]));
        assert_eq!(ring.find(&KeyId::from_bytes([0; 8])), None);
    }

    #[test]
    fn key_id_from_hex_accepts_16_hex_characters_only() {
        let id = KeyId::from_bytes([0, 1, 2, 3, 0xfc, 0xfd, 0xfe, 0xff]);
        assert_eq!(KeyId::from_hex("00010203fcfdfeff"), Some(id));
        assert_eq!(KeyId::from_hex("00010203FCFDFEFF"), Some(id));
        for bad in ["", "00010203fcfdfef", "00010203fcfdfeff0", "00010203fcfdfefg", "+0010203fcfdfeff", "0x010203fcfdfeff", "éééééééé"] {
            assert_eq!(KeyId::from_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn public_key_returns_the_key_of_the_id() {
        let ring = KeyRing::new(vec![Zeroizing::new([1u8; 32]), Zeroizing::new([2u8; 32])]).expect("ring");
        for id in ring.ids() {
            assert_eq!(ring.public_key(&id).expect("in the ring").id(), id);
        }
        assert_eq!(ring.public_key(&KeyId::from_bytes([0; 8])), None);
    }

    #[test]
    fn the_length_error_says_more_or_fewer() {
        let more = KeyFileError::Length { path: PathBuf::from("/k"), len: 33 }.to_string();
        let fewer = KeyFileError::Length { path: PathBuf::from("/k"), len: 31 }.to_string();
        assert!(more.contains("more") && more.contains("/k"), "{more}");
        assert!(fewer.contains("fewer"), "{fewer}");
    }
}
