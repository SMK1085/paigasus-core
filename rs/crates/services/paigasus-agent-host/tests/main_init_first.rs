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

/// SMA-996 sweep item 5: `main` removes `OPENAI_ADMIN_KEY` right after the sandbox init, before any
/// thread starts and before any OpenAI model is built.
#[test]
fn main_clears_the_openai_admin_key_before_the_runtime() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).expect("read main.rs");
    let body = src.split("fn main() -> std::process::ExitCode {").nth(1).expect("fn main");
    let second = body.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//")).nth(1).expect("a second statement");
    assert_eq!(second, "unsafe { paigasus_agent_host::adapters::helikon::gateway_model::clear_unused_openai_env() };");
}
