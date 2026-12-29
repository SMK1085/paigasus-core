// SPDX-License-Identifier: Apache-2.0
//! The bound thread id (spec 8.4). The agent sees one credential for all callers, and the thread id
//! selects stored state there. So each caller gets a thread id of its own.

use std::fmt;

use hmac::{Hmac, KeyInit, Mac};
use secrecy::{ExposeSecret, SecretBox};
use sha2::Sha256;
use uuid::Uuid;

/// The tag of the hash. A change of the tag or of the encoding loses each stored thread.
const TAG: &[u8] = b"paigasus-agui-thread-v1";
const KEY_BYTES: usize = 32;

/// The way a run gets to the agent. A thread of one path is never a thread of a different path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryPath {
    /// The live route `/agents/{label}/ag-ui`.
    Interactive,
}

impl EntryPath {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            EntryPath::Interactive => "interactive",
        }
    }
}

/// The key file does not hold exactly 32 bytes. The error holds no key material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the thread key must hold exactly {KEY_BYTES} bytes")]
pub struct ThreadKeyError;

/// The key of the bound thread id. All replicas need the same key.
pub struct ThreadKey(SecretBox<[u8; KEY_BYTES]>);

impl fmt::Debug for ThreadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadKey").finish_non_exhaustive()
    }
}

/// The parts of the hash.
#[derive(Clone, Copy)]
pub struct ThreadParts<'a> {
    pub path: EntryPath,
    pub org: Uuid,
    /// The user, or the service account of an API key. Never the id of the key.
    pub principal: Uuid,
    pub agent: Uuid,
    /// The `threadId` of the client.
    pub thread_id: &'a str,
}

/// The thread id that the agent sees: a UUID version 8. It is not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoundThreadId(Uuid);

impl BoundThreadId {
    #[must_use]
    pub fn as_uuid(&self) -> Uuid {
        self.0
    }
}

/// The form on the wire: a UUID in lower case with hyphens.
impl fmt::Display for BoundThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

impl ThreadKey {
    /// # Errors
    /// `bytes` does not hold exactly 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ThreadKeyError> {
        if bytes.len() != KEY_BYTES {
            return Err(ThreadKeyError);
        }
        Ok(Self(SecretBox::init_with_mut(|key: &mut [u8; KEY_BYTES]| key.copy_from_slice(bytes))))
    }

    #[must_use]
    pub fn bind(&self, parts: &ThreadParts<'_>) -> BoundThreadId {
        let mac = self.mac(parts.path.as_str(), parts);
        let mut id = [0u8; 16];
        id.copy_from_slice(&mac[..16]);
        id[6] = (id[6] & 0x0f) | 0x80; // version 8
        id[8] = (id[8] & 0x3f) | 0x80; // RFC 9562 variant
        BoundThreadId(Uuid::from_bytes(id))
    }

    /// Each part has a length prefix of 4 bytes, big-endian. So two different inputs cannot give
    /// the same byte string.
    fn mac(&self, path: &str, parts: &ThreadParts<'_>) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(self.0.expose_secret()).expect("HMAC accepts a key of any length");
        for part in [
            TAG,
            path.as_bytes(),
            parts.org.as_bytes(),
            parts.principal.as_bytes(),
            parts.agent.as_bytes(),
            parts.thread_id.as_bytes(),
        ] {
            // `parse_run_input` permits at most 256 bytes for the only part with a free length.
            let len = u32::try_from(part.len()).expect("a part is shorter than 4 GiB");
            mac.update(&len.to_be_bytes());
            mac.update(part);
        }
        mac.finalize().into_bytes().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> ThreadKey {
        let bytes: Vec<u8> = (0..32).collect();
        ThreadKey::from_bytes(&bytes).unwrap()
    }

    fn id(last: u128) -> Uuid {
        Uuid::from_u128(0x0190_a000_0000_7000_8000_0000_0000_0000 + last)
    }

    fn parts(thread_id: &str) -> ThreadParts<'_> {
        ThreadParts {
            path: EntryPath::Interactive,
            org: id(1),
            principal: id(2),
            agent: id(3),
            thread_id,
        }
    }

    /// The vector of spec 8.4, computed with the `hmac` module of Python. Do not change it: a new
    /// value loses each stored thread.
    #[test]
    fn the_test_vector_of_the_spec() {
        let mac: String = key().mac("interactive", &parts("thread-ä-1")).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(mac, "3bf2c2bbbd3fd9d68d6bd7ca6b9b8ea00c9aa63efa39ea83308d08aca0a4319a");
        let bound = key().bind(&parts("thread-ä-1"));
        assert_eq!(bound.to_string(), "3bf2c2bb-bd3f-89d6-8d6b-d7ca6b9b8ea0");
        assert_eq!(bound.as_uuid().get_version_num(), 8);
        assert_eq!(bound.as_uuid().get_variant(), uuid::Variant::RFC4122);
    }

    #[test]
    fn a_different_path_gives_a_different_hash() {
        assert_ne!(key().mac("interactive", &parts("t")), key().mac("inbox", &parts("t")));
    }

    #[test]
    fn each_part_changes_the_value() {
        let base = key().bind(&parts("t"));
        assert_eq!(base, key().bind(&parts("t")));
        assert_ne!(base, key().bind(&parts("u")));
        assert_ne!(base, key().bind(&ThreadParts { org: id(9), ..parts("t") }));
        assert_ne!(base, key().bind(&ThreadParts { principal: id(9), ..parts("t") }));
        assert_ne!(base, key().bind(&ThreadParts { agent: id(9), ..parts("t") }));
        // The order of the ids is a part of the encoding.
        assert_ne!(
            base,
            key().bind(&ThreadParts {
                org: id(2),
                principal: id(1),
                ..parts("t")
            })
        );
        assert_ne!(base, ThreadKey::from_bytes(&[7; 32]).unwrap().bind(&parts("t")));
    }

    #[test]
    fn a_key_has_exactly_32_bytes_and_no_debug_output() {
        for len in [0, 31, 33, 64] {
            assert_eq!(ThreadKey::from_bytes(&vec![1; len]).err(), Some(ThreadKeyError));
        }
        assert_eq!(format!("{:?}", key()), "ThreadKey { .. }");
    }
}
