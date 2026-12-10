// SPDX-License-Identifier: Apache-2.0

//! The key-encryption keys (KEKs) of the sidecar and their ids.

use std::fmt;

use zeroize::Zeroizing;

use super::aead;

/// The id of a KEK: the first 8 bytes of SHA-256 over the key. It is public.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyId([u8; 8]);

impl KeyId {
    pub fn of(key: &[u8; 32]) -> KeyId {
        let hash = aead::sha256(key);
        let mut id = [0u8; 8];
        id.copy_from_slice(&hash[..8]);
        KeyId(id)
    }

    pub(crate) fn from_bytes(bytes: [u8; 8]) -> KeyId {
        KeyId(bytes)
    }

    pub(crate) fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    /// 16 lower-case hex characters.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Parse 16 hex characters (either case). Any other input gives `None`.
    pub fn from_hex(s: &str) -> Option<KeyId> {
        // `from_str_radix` alone accepts a leading `+`, so check every character first.
        if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut id = [0u8; 8];
        for (i, out) in id.iter_mut().enumerate() {
            *out = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(KeyId(id))
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({})", self.to_hex())
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Why a key ring cannot be built. No variant holds key material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyRingError {
    #[error("the key ring holds no key")]
    Empty,
    #[error("two key files hold the same key")]
    DuplicateKey,
    #[error("the primary key id names no loaded key")]
    UnknownPrimary,
}

/// The loaded KEKs. New seals use the primary; every key opens the blobs it sealed.
pub struct KeyRing {
    primary: KeyId,
    keys: Vec<(KeyId, Zeroizing<[u8; 32]>)>,
}

impl KeyRing {
    /// `primary` is the hex id of one of `keys`.
    pub fn new(keys: Vec<Zeroizing<[u8; 32]>>, primary: &str) -> Result<KeyRing, KeyRingError> {
        if keys.is_empty() {
            return Err(KeyRingError::Empty);
        }
        let mut ring: Vec<(KeyId, Zeroizing<[u8; 32]>)> = Vec::with_capacity(keys.len());
        for key in keys {
            let id = KeyId::of(&key);
            if ring.iter().any(|(other, _)| *other == id) {
                return Err(KeyRingError::DuplicateKey);
            }
            ring.push((id, key));
        }
        let primary = KeyId::from_hex(primary).ok_or(KeyRingError::UnknownPrimary)?;
        if !ring.iter().any(|(id, _)| *id == primary) {
            return Err(KeyRingError::UnknownPrimary);
        }
        Ok(KeyRing { primary, keys: ring })
    }

    /// The id of the key that new seals use.
    pub fn primary(&self) -> KeyId {
        self.primary
    }

    pub(crate) fn primary_key(&self) -> &[u8; 32] {
        self.key(&self.primary).expect("KeyRing::new checks that the primary is loaded")
    }

    pub(crate) fn key(&self, id: &KeyId) -> Option<&[u8; 32]> {
        self.keys.iter().find(|(k, _)| k == id).map(|(_, key)| &**key)
    }
}

impl fmt::Debug for KeyRing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRing")
            .field("primary", &self.primary.to_hex())
            .field("keys", &self.keys.iter().map(|(id, _)| id.to_hex()).collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(b: u8) -> Zeroizing<[u8; 32]> {
        Zeroizing::new([b; 32])
    }

    #[test]
    fn the_key_id_is_the_first_8_bytes_of_sha256_in_hex() {
        let id = KeyId::of(&[0u8; 32]);
        assert_eq!(id.to_hex(), "66687aadf862bd77");
        assert_eq!(KeyId::from_hex("66687aadf862bd77"), Some(id));
        assert_eq!(KeyId::from_hex("66687AADF862BD77"), Some(id));
        for bad in ["", "66687aadf862bd7", "66687aadf862bd770", "+6687aadf862bd77", "g6687aadf862bd77", "66687aadf862bd7é"] {
            assert_eq!(KeyId::from_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn keyring_refuses_an_unknown_primary_and_duplicate_keys() {
        let a = KeyId::of(&[1; 32]).to_hex();
        let b = KeyId::of(&[2; 32]).to_hex();
        assert_eq!(KeyRing::new(vec![], &a).unwrap_err(), KeyRingError::Empty);
        assert_eq!(KeyRing::new(vec![z(1), z(1)], &a).unwrap_err(), KeyRingError::DuplicateKey);
        assert_eq!(KeyRing::new(vec![z(1)], &b).unwrap_err(), KeyRingError::UnknownPrimary);
        assert_eq!(KeyRing::new(vec![z(1)], "not hex").unwrap_err(), KeyRingError::UnknownPrimary);
        let ring = KeyRing::new(vec![z(1), z(2)], &b).unwrap();
        assert_eq!(ring.primary().to_hex(), b);
        assert_eq!(ring.primary_key(), &[2; 32]);
        assert_eq!(ring.key(&KeyId::of(&[1; 32])), Some(&[1; 32]));
        assert_eq!(ring.key(&KeyId::of(&[3; 32])), None);
    }

    #[test]
    fn the_keyring_debug_shows_ids_only() {
        let a = KeyId::of(&[0x41; 32]).to_hex();
        let b = KeyId::of(&[0x42; 32]).to_hex();
        let ring = KeyRing::new(vec![z(0x41), z(0x42)], &a).unwrap();
        let shown = format!("{ring:?}");
        assert_eq!(shown, format!("KeyRing {{ primary: \"{a}\", keys: [\"{a}\", \"{b}\"] }}"));
        // No key byte in any form: decimal (65, 66), hex (41, 42 outside the ids) or ASCII (A, B).
        let rest = shown.replace(&a, "").replace(&b, "");
        for needle in ["65", "66", "41", "42", "AAAA", "BBBB"] {
            assert!(!rest.contains(needle), "{shown}");
        }
    }
}
