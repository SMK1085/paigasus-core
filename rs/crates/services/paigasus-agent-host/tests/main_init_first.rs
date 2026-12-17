// SPDX-License-Identifier: Apache-2.0
//! The sandbox init must be the first statement of `main` (spec §5.2): a thread that starts
//! before it breaks the namespace init.

#[test]
fn main_calls_the_sandbox_init_first() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).expect("read main.rs");
    let body = src.split("fn main() -> std::process::ExitCode {").nth(1).expect("fn main");
    let first = body.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("//")).expect("a statement");
    assert_eq!(first, "paigasus_helikon::tools::run_sandbox_init_if_requested();");
}
