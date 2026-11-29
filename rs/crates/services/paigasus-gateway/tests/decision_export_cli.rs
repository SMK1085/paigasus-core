// SPDX-License-Identifier: Apache-2.0

//! `decisions export --policy-schema` before the NATS read (SMA-815). These tests need no Docker: the NATS URL
//! points at a closed port, so a command that reaches the read fails with a NATS error.

use std::path::Path;

use tempfile::TempDir;

const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";

const GOOD_SCHEMA: &str = "namespace Pgs::Iam { entity Principal; entity Organization; entity User; }\n\
namespace Pgs::Gateway { action search appliesTo { principal: [Pgs::Iam::User], resource: [Pgs::Iam::Organization], context: { input: { q: String } } }; }\n";

fn run(dir: &Path, schema: &Path) -> std::process::Output {
    let url_file = dir.join("nats-url");
    std::fs::write(&url_file, "nats://127.0.0.1:1\n").unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"))
        .args(["decisions", "export", "--org", ORG, "--since", "2026-01-01T00:00:00Z", "--until", "2026-01-02T00:00:00Z"])
        .arg("--out")
        .arg(dir.join("t.log"))
        .arg("--policy-schema")
        .arg(schema)
        .arg("--nats-url-file")
        .arg(&url_file)
        .env_remove("PAIGASUS_NATS_URL")
        .output()
        .expect("run the paigasus-gateway binary")
}

#[test]
fn a_bad_policy_schema_is_exit_1_before_the_nats_read() {
    let dir = TempDir::new().unwrap();
    let schema = dir.path().join("s.cedarschema");
    std::fs::write(&schema, "namespace {").unwrap();
    let output = run(dir.path(), &schema);
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("not a valid Cedar schema"), "{stderr}");
    assert!(!stderr.contains("NATS error"), "{stderr}");
    assert!(!dir.path().join("t.log").exists());
    assert!(!dir.path().join("t.log.replay.cedarschema").exists());
}

#[test]
fn a_good_policy_schema_and_no_nats_write_no_file() {
    let dir = TempDir::new().unwrap();
    let schema = dir.path().join("s.cedarschema");
    std::fs::write(&schema, GOOD_SCHEMA).unwrap();
    let output = run(dir.path(), &schema);
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("NATS error"), "{stderr}");
    assert!(!dir.path().join("t.log").exists());
    assert!(!dir.path().join("t.log.replay.cedarschema").exists());
}
