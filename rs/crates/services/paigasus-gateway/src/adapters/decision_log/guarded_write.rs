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

/// The identity of an open file. On unix this is the device and the inode. A caller takes it from the handle
/// when it reads a file, so that a later rename of the file does not hide the file from the check. On other
/// systems it holds nothing, and the path checks are the only guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileIdentity {
    /// The identity of an open file.
    pub(crate) fn of(file: &std::fs::File) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            Ok(Self { dev: m.dev(), ino: m.ino() })
        }
        #[cfg(not(unix))]
        {
            let _ = file;
            Ok(Self {})
        }
    }
}

/// Write `bytes` to `path`, with no protected identity. See [`write_guarded_ids`]. Tests use it.
#[cfg(test)]
pub(crate) fn write_guarded(path: &Path, protected: &[&Path], bytes: &[u8]) -> Result<(), WriteError> {
    write_guarded_ids(path, protected, &[], bytes).map(|_| ())
}

/// Write `bytes` to `path`. The file opens with no truncation. On unix the opened file is compared (device and
/// inode) with every identity in `identities` and with every protected path that exists, before the file is
/// truncated. A hard link or a symlink made after the argument check cannot then destroy a protected file. An
/// identity does not depend on a path, so a protected file that was renamed after the read stays protected. A
/// protected path that does not exist is skipped. If the identity of the opened file cannot be read, the write
/// fails before the truncation. On other systems the check compares the paths only.
///
/// On success the function returns the identity of the file that it wrote. A caller keeps it to protect this
/// output from a later write, even if another process renames the file in between.
pub(crate) fn write_guarded_ids(path: &Path, protected: &[&Path], identities: &[FileIdentity], bytes: &[u8]) -> Result<FileIdentity, WriteError> {
    #[cfg(not(unix))]
    let _ = identities;
    #[cfg(not(unix))]
    if protected.iter().any(|other| same_existing_file(path, other)) {
        return Err(WriteError::Alias);
    }
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).map_err(WriteError::Io)?;
    let opened = FileIdentity::of(&file).map_err(WriteError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if identities.contains(&opened) {
            return Err(WriteError::Alias);
        }
        for other in protected {
            match std::fs::metadata(other) {
                Ok(m) if m.dev() == opened.dev && m.ino() == opened.ino => return Err(WriteError::Alias),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(WriteError::Io(e)),
            }
        }
    }
    file.set_len(0).map_err(WriteError::Io)?;
    file.write_all(bytes).map_err(WriteError::Io)?;
    file.flush().map_err(WriteError::Io)?;
    Ok(opened)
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

    #[test]
    fn the_returned_identity_is_the_identity_of_the_written_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("o.txt");
        let written = write_guarded_ids(&out, &[], &[], b"x").unwrap();
        assert_eq!(written, FileIdentity::of(&std::fs::File::open(&out).unwrap()).unwrap());
    }

    #[test]
    fn a_hard_link_of_a_renamed_earlier_output_is_refused_by_the_returned_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (first, moved, second) = (dir.path().join("first.txt"), dir.path().join("moved.txt"), dir.path().join("second.txt"));
        let identity = write_guarded_ids(&first, &[], &[], b"first").unwrap();
        std::fs::rename(&first, &moved).unwrap();
        std::fs::hard_link(&moved, &second).unwrap();
        // The old path does not exist now. Only the identity can find the alias.
        let result = write_guarded_ids(&second, &[&first], &[identity], b"second");
        assert!(matches!(result, Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "first");
    }
}
