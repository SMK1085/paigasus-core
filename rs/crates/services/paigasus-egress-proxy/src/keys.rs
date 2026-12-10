// SPDX-License-Identifier: Apache-2.0

//! The load of the key-encryption keys from `vault.key_files`.

use std::fs;
use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, anyhow};
use paigasus_egress_core::KeyRing;
use zeroize::Zeroizing;

use crate::config::VaultConfig;

/// The size of one key file: 32 raw bytes.
const KEY_LEN: usize = 32;

/// Load every key file and build the ring. An error names the path, never key bytes.
pub fn load_keyring(cfg: &VaultConfig) -> anyhow::Result<KeyRing> {
    let mut keys = Vec::with_capacity(cfg.key_files.len());
    for path in &cfg.key_files {
        keys.push(read_key(path)?);
    }
    KeyRing::new(keys, &cfg.primary_key_id).context("vault: the key ring is not valid")
}

fn read_key(path: &Path) -> anyhow::Result<Zeroizing<[u8; KEY_LEN]>> {
    let mut file = fs::File::open(path).with_context(|| format!("vault: cannot open the key file {}", path.display()))?;
    // Read one byte more than a key, so a longer file is found without reading all of it.
    let mut buf = Zeroizing::new([0u8; KEY_LEN + 1]);
    let mut len = 0;
    while len < buf.len() {
        let n = file.read(&mut buf[len..]).with_context(|| format!("vault: cannot read the key file {}", path.display()))?;
        if n == 0 {
            break;
        }
        len += n;
    }
    if len != KEY_LEN {
        return Err(anyhow!("vault: the key file {} must hold exactly {KEY_LEN} bytes", path.display()));
    }
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    key.copy_from_slice(&buf[..KEY_LEN]);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use paigasus_egress_core::KeyId;

    use super::*;

    fn vault(files: Vec<std::path::PathBuf>, primary: &str) -> VaultConfig {
        VaultConfig {
            key_files: files,
            primary_key_id: primary.to_owned(),
        }
    }

    #[test]
    fn a_key_file_of_32_bytes_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k1");
        fs::write(&path, [7u8; 32]).unwrap();
        let id = KeyId::of(&[7u8; 32]).to_hex();
        let ring = load_keyring(&vault(vec![path], &id)).expect("ring");
        assert_eq!(ring.primary().to_hex(), id);
    }

    #[test]
    fn a_key_file_of_31_or_33_bytes_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 31, 33, 64] {
            let path = dir.path().join(format!("k{len}"));
            fs::write(&path, vec![7u8; len]).unwrap();
            let err = load_keyring(&vault(vec![path], &KeyId::of(&[7u8; 32]).to_hex())).expect_err("wrong size");
            assert!(format!("{err:#}").contains("exactly 32 bytes"), "{len}: {err:#}");
        }
    }

    #[test]
    fn the_error_names_the_path_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long-key");
        // A recognizable byte pattern, so a leak of the bytes into the text would show.
        fs::write(&path, b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456").unwrap();
        let err = load_keyring(&vault(vec![path.clone()], "0000000000000000")).expect_err("33 bytes");
        for shown in [format!("{err:#}"), format!("{err:?}")] {
            assert!(shown.contains(&path.display().to_string()), "{shown}");
            assert!(!shown.contains("ABCDEF"), "{shown}");
            assert!(!shown.contains("65, 66, 67"), "{shown}");
        }

        let missing = dir.path().join("missing");
        let err = load_keyring(&vault(vec![missing.clone()], "0000000000000000")).expect_err("missing");
        assert!(format!("{err:#}").contains(&missing.display().to_string()), "{err:#}");
    }

    #[test]
    fn an_unknown_primary_is_refused_without_key_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k1");
        fs::write(&path, [7u8; 32]).unwrap();
        let err = load_keyring(&vault(vec![path], "0000000000000000")).expect_err("unknown primary");
        assert!(format!("{err:#}").contains("primary key id"), "{err:#}");
    }
}
