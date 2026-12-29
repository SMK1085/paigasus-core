// SPDX-License-Identifier: Apache-2.0

//! `agents.thread_key_file` (spec section 8.4): the key of the thread id binding, exactly 32 raw bytes.
//! The gateway reads it one time, at the start. SMA-1040 uses it for the binding.

use std::fmt;
use std::io::Read;
use std::path::Path;

use zeroize::Zeroizing;

const KEY_LEN: usize = 32;

/// The key of the thread id binding. Its `Debug` output shows no byte.
pub struct ThreadKey(Zeroizing<[u8; KEY_LEN]>);

impl ThreadKey {
    /// Read the key from `path`.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, or that does not hold exactly 32 bytes. The text holds no byte of
    /// the file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.kind().to_string())?;
        // One byte more than the key, so that a longer file is found without a read of all of it.
        let mut raw = Zeroizing::new(Vec::with_capacity(KEY_LEN + 1));
        file.take(KEY_LEN as u64 + 1).read_to_end(&mut raw).map_err(|e| e.kind().to_string())?;
        if raw.len() != KEY_LEN {
            return Err("the file must hold exactly 32 raw bytes".to_owned());
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&raw);
        Ok(Self(key))
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for ThreadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ThreadKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_file_of_32_bytes_is_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        assert!(ThreadKey::load(&path).is_err(), "a missing file");
        for len in [0, 31, 33, 4096] {
            std::fs::write(&path, vec![7u8; len]).unwrap();
            assert_eq!(ThreadKey::load(&path).unwrap_err(), "the file must hold exactly 32 raw bytes", "{len}");
        }
        std::fs::write(&path, [7u8; 32]).unwrap();
        let key = ThreadKey::load(&path).expect("a key");
        assert_eq!(key.as_bytes(), &[7u8; 32]);
        assert_eq!(format!("{key:?}"), "ThreadKey(..)");
    }
}
