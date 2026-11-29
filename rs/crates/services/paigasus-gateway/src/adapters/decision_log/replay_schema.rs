// SPDX-License-Identifier: Apache-2.0

//! The policy schema file that `decisions export --policy-schema` reads (SMA-815 § 5.3). The read has a size
//! limit.

use std::io::Read;
use std::path::Path;

use paigasus_gateway_core::decision_log::replay_schema::relax;

use crate::application::decision_export::{Exit, USAGE, parse_relax_args};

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

enum WriteRelaxedError {
    /// `--out` is the same file as `--policy-schema`.
    Alias,
    Io(std::io::Error),
}

/// Write the relaxed copy to `out`. The file opens with no truncation. On unix the opened file is compared with
/// the policy schema (device and inode) before it is truncated, so a hard link made after the parse check
/// cannot destroy the input.
fn write_relaxed(out: &Path, policy_schema: &Path, text: &str) -> Result<(), WriteRelaxedError> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(out).map_err(WriteRelaxedError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata().map_err(WriteRelaxedError::Io)?;
        if let Ok(input) = std::fs::metadata(policy_schema)
            && opened.dev() == input.dev()
            && opened.ino() == input.ino()
        {
            return Err(WriteRelaxedError::Alias);
        }
    }
    #[cfg(not(unix))]
    let _ = policy_schema;
    file.set_len(0).map_err(WriteRelaxedError::Io)?;
    file.write_all(text.as_bytes()).map_err(WriteRelaxedError::Io)?;
    file.flush().map_err(WriteRelaxedError::Io)
}

/// `decisions relax-schema`: read the policy schema, write the relaxed copy. It reads no stream and needs no
/// runtime. The exit codes are 0 done, 1 bad arguments or a schema error, 2 the write failed.
#[must_use]
pub fn run_relax_schema(args: Vec<String>) -> Exit {
    let parsed = match parse_relax_args(args) {
        Ok(parsed) => parsed,
        Err(text) => {
            eprintln!("error: {text}\n{USAGE}");
            return Exit::BadArgs;
        }
    };
    let relaxed = match read_policy_schema(&parsed.policy_schema).and_then(|text| relax(&text).map_err(|e| e.to_string())) {
        Ok(relaxed) => relaxed,
        Err(e) => {
            eprintln!("error: {e}");
            return Exit::BadArgs;
        }
    };
    match write_relaxed(&parsed.out, &parsed.policy_schema, &relaxed) {
        Ok(()) => {}
        Err(WriteRelaxedError::Alias) => {
            eprintln!("error: --out must not be the same file as --policy-schema");
            return Exit::BadArgs;
        }
        Err(WriteRelaxedError::Io(e)) => {
            eprintln!("error: the relaxed schema could not be written: {e}");
            return Exit::Nats;
        }
    }
    eprintln!(
        "wrote {}: a relaxed copy of the schema for dogwood replay only. Do not deploy or validate against it.",
        parsed.out.display()
    );
    Exit::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_out_file_hard_linked_to_the_input_is_refused_and_the_input_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (input, out) = (dir.path().join("in.cedarschema"), dir.path().join("out.cedarschema"));
        std::fs::write(&input, "original").unwrap();
        std::fs::hard_link(&input, &out).unwrap();
        assert!(matches!(write_relaxed(&out, &input, "relaxed"), Err(WriteRelaxedError::Alias)));
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "original");
    }

    #[test]
    fn a_new_out_file_is_written_and_an_old_one_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (input, out) = (dir.path().join("in.cedarschema"), dir.path().join("out.cedarschema"));
        std::fs::write(&input, "original").unwrap();
        std::fs::write(&out, "a much longer old text").unwrap();
        assert!(write_relaxed(&out, &input, "new").is_ok());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "new");
    }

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
