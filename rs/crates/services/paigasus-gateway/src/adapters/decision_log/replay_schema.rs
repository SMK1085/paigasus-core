// SPDX-License-Identifier: Apache-2.0

//! The policy schema file that `decisions export --policy-schema` reads (SMA-815 § 5.3). The read has a size
//! limit.

use std::io::Read;
use std::path::Path;

/// The largest policy schema file that the command reads: 16 MiB.
pub const MAX_POLICY_SCHEMA_BYTES: u64 = 16 * 1024 * 1024;

/// Read the policy schema file.
///
/// # Errors
///
/// A text for the operator when the file cannot be read, is larger than 16 MiB or is not UTF-8.
pub fn read_policy_schema(path: &Path) -> Result<String, String> {
    let shown = path.display();
    let unreadable = || format!("--policy-schema {shown} could not be read");
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut bytes = Vec::new();
    file.take(MAX_POLICY_SCHEMA_BYTES + 1).read_to_end(&mut bytes).map_err(|_| unreadable())?;
    if bytes.len() as u64 > MAX_POLICY_SCHEMA_BYTES {
        return Err(format!("--policy-schema {shown} is larger than 16 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| format!("--policy-schema {shown} is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_over_16_mib_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.cedarschema");
        std::fs::write(&path, vec![b' '; MAX_POLICY_SCHEMA_BYTES as usize + 1]).unwrap();
        assert!(read_policy_schema(&path).unwrap_err().contains("larger than 16 MiB"));
    }

    #[test]
    fn a_file_of_exactly_16_mib_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("max.cedarschema");
        std::fs::write(&path, vec![b' '; MAX_POLICY_SCHEMA_BYTES as usize]).unwrap();
        assert_eq!(read_policy_schema(&path).unwrap().len() as u64, MAX_POLICY_SCHEMA_BYTES);
    }

    #[test]
    fn a_missing_file_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.cedarschema");
        let err = read_policy_schema(&path).unwrap_err();
        assert!(err.contains("could not be read") && err.contains(&path.display().to_string()), "{err}");
    }
}
