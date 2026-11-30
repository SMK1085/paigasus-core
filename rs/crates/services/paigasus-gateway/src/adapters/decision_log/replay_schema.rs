// SPDX-License-Identifier: Apache-2.0

//! The policy schema file that `decisions export --policy-schema` reads (SMA-815 § 5.3). The read has a size
//! limit.

use std::io::Read;
use std::path::Path;

use paigasus_gateway_core::decision_log::replay_schema::relax;

use super::guarded_write::{FileIdentity, WriteError, write_guarded_ids};
use crate::application::decision_export::{Exit, USAGE, parse_relax_args};

/// The largest policy schema file that the command reads: 16 MiB.
pub const MAX_POLICY_SCHEMA_BYTES: u64 = 16 * 1024 * 1024;

/// The text of the policy schema file, and the identity of the file that the command opened.
#[derive(Debug)]
pub(crate) struct PolicySchemaInput {
    pub text: String,
    pub identity: FileIdentity,
}

/// Read the policy schema file. The identity comes from the open handle, so a rename of the file after the
/// read does not change it.
///
/// # Errors
///
/// A text for the operator when the file cannot be read, is larger than 16 MiB or is not UTF-8.
pub(crate) fn read_policy_schema(path: &Path) -> Result<PolicySchemaInput, String> {
    let shown = path.display();
    let unreadable = || format!("--policy-schema {shown} could not be read");
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let identity = FileIdentity::of(&file).map_err(|_| unreadable())?;
    let mut bytes = Vec::new();
    file.take(MAX_POLICY_SCHEMA_BYTES + 1).read_to_end(&mut bytes).map_err(|_| unreadable())?;
    if bytes.len() as u64 > MAX_POLICY_SCHEMA_BYTES {
        return Err(format!("--policy-schema {shown} is larger than 16 MiB"));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("--policy-schema {shown} is not UTF-8"))?;
    Ok(PolicySchemaInput { text, identity })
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
    let input = match read_policy_schema(&parsed.policy_schema) {
        Ok(input) => input,
        Err(e) => {
            eprintln!("error: {e}");
            return Exit::BadArgs;
        }
    };
    let relaxed = match relax(&input.text) {
        Ok(relaxed) => relaxed,
        Err(e) => {
            eprintln!("error: {e}");
            return Exit::BadArgs;
        }
    };
    match write_guarded_ids(&parsed.out, &[parsed.policy_schema.as_path()], &[input.identity], relaxed.as_bytes()) {
        Ok(()) => {}
        Err(WriteError::Alias) => {
            eprintln!("error: --out must not be the same file as --policy-schema");
            return Exit::BadArgs;
        }
        Err(WriteError::Io(e)) => {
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
    use crate::adapters::decision_log::guarded_write::write_guarded;

    #[cfg(unix)]
    #[test]
    fn an_input_renamed_after_the_read_is_still_protected_by_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (input, renamed, out) = (dir.path().join("in.cedarschema"), dir.path().join("moved.cedarschema"), dir.path().join("out.cedarschema"));
        std::fs::write(&input, "original").unwrap();
        let read = read_policy_schema(&input).unwrap();
        std::fs::rename(&input, &renamed).unwrap();
        std::fs::hard_link(&renamed, &out).unwrap();
        let result = write_guarded_ids(&out, &[&input], &[read.identity], b"relaxed");
        assert!(matches!(result, Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&renamed).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn an_out_file_hard_linked_to_the_input_is_refused_and_the_input_stays() {
        let dir = tempfile::tempdir().unwrap();
        let (input, out) = (dir.path().join("in.cedarschema"), dir.path().join("out.cedarschema"));
        std::fs::write(&input, "original").unwrap();
        std::fs::hard_link(&input, &out).unwrap();
        assert!(matches!(write_guarded(&out, &[&input], b"relaxed"), Err(WriteError::Alias)));
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "original");
    }

    #[test]
    fn a_new_out_file_is_written_and_an_old_one_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (input, out) = (dir.path().join("in.cedarschema"), dir.path().join("out.cedarschema"));
        std::fs::write(&input, "original").unwrap();
        std::fs::write(&out, "a much longer old text").unwrap();
        assert!(write_guarded(&out, &[&input], b"new").is_ok());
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
        assert_eq!(read_policy_schema(&path).unwrap().text.len() as u64, MAX_POLICY_SCHEMA_BYTES);
    }

    #[test]
    fn a_missing_file_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.cedarschema");
        let err = read_policy_schema(&path).unwrap_err();
        assert!(err.contains("could not be read") && err.contains(&path.display().to_string()), "{err}");
    }
}
