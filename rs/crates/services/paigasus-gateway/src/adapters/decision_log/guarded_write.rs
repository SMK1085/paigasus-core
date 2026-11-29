// SPDX-License-Identifier: Apache-2.0

//! One guarded file write for the outputs of `decisions export` and `decisions relax-schema` (SMA-815).

use std::io::Write;
use std::path::Path;

#[cfg(not(unix))]
use crate::application::decision_export::same_existing_file;

/// Why a guarded write failed.
#[derive(Debug)]
pub enum WriteError {
    /// The path is the same file as one of the protected files. The file is not truncated.
    Alias,
    Io(std::io::Error),
}

/// Write `bytes` to `path`. The file opens with no truncation. On unix the opened file is compared (device and
/// inode) with every protected path that exists, before the file is truncated. A hard link or a symlink made
/// after the argument check cannot then destroy a protected file. A protected path that does not exist is
/// skipped. On other systems the check compares the paths only.
pub(crate) fn write_guarded(path: &Path, protected: &[&Path], bytes: &[u8]) -> Result<(), WriteError> {
    #[cfg(not(unix))]
    if protected.iter().any(|other| same_existing_file(path, other)) {
        return Err(WriteError::Alias);
    }
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).map_err(WriteError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().map_err(WriteError::Io)?;
        let same = protected
            .iter()
            .filter_map(|other| std::fs::metadata(other).ok())
            .any(|m| m.dev() == opened.dev() && m.ino() == opened.ino());
        if same {
            return Err(WriteError::Alias);
        }
    }
    file.set_len(0).map_err(WriteError::Io)?;
    file.write_all(bytes).map_err(WriteError::Io)?;
    file.flush().map_err(WriteError::Io)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_distinct_file_is_written_and_longer_old_content_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let (protected, out) = (dir.path().join("p.txt"), dir.path().join("o.txt"));
        std::fs::write(&protected, "keep").unwrap();
        std::fs::write(&out, "a much longer old content").unwrap();
        assert!(write_guarded(&out, &[&protected, &dir.path().join("missing")], b"new").is_ok());
        assert_eq!(std::fs::read(&out).unwrap(), b"new");
        assert_eq!(std::fs::read_to_string(&protected).unwrap(), "keep");
    }

    #[test]
    fn a_new_file_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("o.txt");
        assert!(write_guarded(&out, &[], b"x").is_ok());
        assert_eq!(std::fs::read(&out).unwrap(), b"x");
    }

    #[test]
    fn a_hard_link_to_a_protected_file_is_refused_and_the_file_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (protected, out) = (dir.path().join("p.txt"), dir.path().join("o.txt"));
        std::fs::write(&protected, "keep").unwrap();
        std::fs::hard_link(&protected, &out).unwrap();
        assert!(matches!(write_guarded(&out, &[&protected], b"new"), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&protected).unwrap(), "keep");
    }
}
