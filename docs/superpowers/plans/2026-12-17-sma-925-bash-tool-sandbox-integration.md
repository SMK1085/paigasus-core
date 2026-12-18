# SMA-925: the Bash tool in the agent host, through the egress proxy — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the agent host a `Bash` tool that runs each command in the Helikon namespace sandbox, which reaches only the egress proxy of its run, and prove on Linux CI that no secret leaks.

**Architecture:** The worker owns a new application port (`SandboxProvider`). It opens a sandbox run after the last run-start read and closes it at every end of the run. The adapter (`adapters::sandbox`) registers the run with the sidecar, makes the workspace and the CA bundle, and builds the Helikon namespace backend with a re-registering connector. The Helikon adapter maps the tool name `Bash` to a wrapper of Helikon's `BashTool`, or to a `RefusedTool` when no sandbox is available. A boot probe sets the gauge `agent_host_sandbox_available`. A new Linux-only Moon target runs the "done when" test with the real binaries.

**Tech Stack:** Rust 1.95 (edition 2024), Helikon 0.14.0 (`tools-os-sandbox`), tokio, `nix` (fs, dir), sea-orm, nextest, Moon 2.6, Docker (Debian bookworm root filesystem), Prometheus rules and promtool, protobuf with buf.

**Spec:** `docs/superpowers/specs/2026-12-17-sma-925-bash-tool-sandbox-integration-design.md` (revision 2, approved; Q1 decided: keep `HostFault`). Parent: `docs/superpowers/specs/2026-12-10-sma-794-credential-egress-proxy-design.md` (`P§n`). Read both before Task 1. Do not re-open a decision of the spec.

## Global Constraints

- Write every comment, doc, commit message and runbook text in ASD-STE100 Simplified Technical English. Keep sentences short and active. Keep technical names as they are.
- Every new source file opens with an SPDX header: `// SPDX-License-Identifier: Apache-2.0` for Rust and C, `# SPDX-License-Identifier: Apache-2.0` for shell, TOML, YAML and Dockerfile. JSON files have no comment form; do not add one.
- Rust: edition 2024, `rust-version` 1.95 (workspace values). The workspace denies warnings. Dead code is a hard error. Each task leaves the build green. Never "add now, wire later" for a private item.
- Shell commands start with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Run cargo from `rs/`.
- The checks of each Rust task, from `rs/`:
  - `cargo fmt --all --check`
  - `cargo clippy --locked -p <crate> --all-targets -- -D warnings`, and again with `--features test-model` for `paigasus-agent-host` (and `--features sandbox-e2e` after Task 14, `--features test-harness` for `paigasus-egress-proxy` after Task 12).
  - `cargo nextest run --locked --no-tests=pass -p <crate> --features test-model --profile agent-host <filter>` for the agent host.
- The Linux check. The development host is macOS. The namespace code has the gate `#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]`. This plan writes it as `cfg(ns)`; in the code, write the full gate each time. Check it in a Linux container, from the repository root:
  ```bash
  docker run --rm -v "$PWD":/w -w /w/rs \
    -v sma925-cargo-registry:/usr/local/cargo/registry -v sma925-target:/target -e CARGO_TARGET_DIR=/target \
    rust:1.95.0-bookworm bash -c 'cargo clippy --locked -p paigasus-agent-host --all-targets --features test-model -- -D warnings && cargo test --locked -p paigasus-agent-host --features test-model --lib'
  ```
  The container follows `rs/rust-toolchain.toml`. Use the same form for `paigasus-egress-proxy`. A cross check on the host (`rustup target add x86_64-unknown-linux-gnu`, then `cargo check --locked --target x86_64-unknown-linux-gnu -p paigasus-agent-host --all-targets`) is allowed, but it usually fails in the `aws-lc-sys` C build with no Linux sysroot. Then use the container. Do not install anything else on the host.
- Only Linux CI runs these tests: `tests/sandbox_done_when_pg.rs` (Task 14), the container rows of Task 11, and every test marked `cfg(ns)`. Say so in each commit body that adds one.
- Conventional commits. Allowed scopes: `rs`, `py`, `ts`, `contracts`, `ci`, `docs`, `deps`, `release`, `repo`, `claude`, `workspace`. The subject names SMA-925 only, never SMA-794. No `#NNN` line in a body. Every message ends with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Do not use `--no-verify`.
- `rs/Cargo.lock` changes only through cargo. New dependencies must pass `repo:deny`, `repo:osv` and `repo:machete`. A new advisory ignore, a banned crate or a licence outside the allow list: stop and ask (P§13 B1).
- A mutation (Task 16) must compile under `-D warnings`. Guard each inserted line with `std::hint::black_box`, mark it `// MUTATION SMA-925`, and restore by deleting the marked lines. Never `git checkout --` a file that holds a fix.
- Error-line text. Every sandbox `HostFault` logs one `error` line with the cause and its runbook link. A probe failure logs one `error` line with the step, the errno and `docs/ops/RUNBOOK-agent-host.md#7-the-bash-tool-sandbox`. A Helikon `detail` goes into a `debug` line only.
- The tool description never holds a secret, a seal, a socket path or a host path.

## Review Focus

1. **A silent sidecar during `open`.** The sidecar accepts the connection and never answers. Expected: the call ends at `[egress].seal_timeout_secs`, the run ends as `HostFault`, and the run directory is gone. Test `a_silent_sidecar_ends_the_open_at_the_control_limit` (Task 6).
2. **A symlink or a hard-to-delete tree in `work/`.** A command makes `ln -s / work/root`, a `chmod 000` directory and a `chmod 0500` directory with a file. Expected: the walk deletes all of it, follows no symlink, and touches nothing outside. Tests `the_walk_does_not_follow_a_symlink` and `the_walk_deletes_a_locked_tree` (Task 4).
3. **Many connections at the moment of a sidecar restart.** Twenty connections fail with `ENOENT` at once. Expected: one `RegisterRun` call, every waiter uses the new path. Test `concurrent_connections_share_one_reregister` (Task 6).
4. **A failure in the middle of `open`.** The bundle write fails (the run directory is not writable), or the backend build fails. Expected: `UnregisterRun` is sent and the run directory is gone before `open` returns the error. Tests `a_failed_step_after_register_unregisters_and_deletes` (Task 6).
5. **Bad or colliding placeholder names.** Two credentials with the same placeholder, a lower-case name, `PATH`, `HTTPS_PROXY`. Expected: each name appears at most once, a bad name is left out with a `warn` line, and every fixed var keeps its fixed value. Test `bad_and_duplicate_placeholders_are_left_out` (Task 5).

A known effect, not a defect: the flush turn builds `Bash` as a refused tool with another description than the run's tool. So the tool-array cache of a flush turn of a `Bash` agent misses. The spec fixes `None` for the flush path (§5.5). Do not change it.

---

## File structure

New files:

| Path | Responsibility |
|---|---|
| `rs/crates/services/paigasus-agent-host/src/application/sandbox.rs` | The port: `SandboxProvider`, `SandboxRun`, `SandboxOpen`, `SandboxOpenError`, the outcome map, `BASH_TOOL_NAME`, the fault anchors. |
| `rs/crates/services/paigasus-agent-host/src/adapters/egress/control_client.rs` | One request, one reply on the control socket, under a time limit. |
| `rs/crates/services/paigasus-agent-host/src/adapters/egress/run_registrar.rs` | `RunRegistrar` trait and `SidecarRunRegistrar`. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/mod.rs` | `SidecarSandboxProvider`, `SidecarSandboxRun`, the guard, `SandboxTooling`. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/fs.rs` | The removal walk, the workspace root lock and wipe, the run directory, the bundle write, the roots read. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/env.rs` | The sandbox env. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/description.rs` | The description data, its Postgres source and the tool description text. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/connector.rs` | `RunSocketConnector`: the connect, re-register, single-flight state machine. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/backend.rs` | `BackendFactory`, `BackendSpec`, the `cfg(ns)` Helikon backend. |
| `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/probe.rs` | The boot probe, the dry build, the gauge and the log lines. |
| `rs/crates/services/paigasus-agent-host/src/adapters/helikon/bash_tool.rs` | `SandboxBashTool` and the refused `Bash` definition. |
| `rs/crates/services/paigasus-agent-host/tests/support/leak_scan.rs`, `tests/leak_scan.rs` | The secret scanner and its encoding test. |
| `rs/crates/services/paigasus-agent-host/tests/sandbox_done_when_pg.rs` | The "done when" test. |
| `images/agent-sandbox/Dockerfile` | The default root filesystem and the test stage. |
| `ci/sandbox-e2e/run.sh`, `ci/sandbox-e2e/hostile.c` | The Moon target script and the hostile helper. |
| `ops/seccomp/agent-host-sandbox.json`, `ops/seccomp/README.md` | The shipped `Localhost` seccomp profile. |

Changed files are named in each task.

---

### Task 1: The Helikon bump, the classify row and the sandbox init call

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml:59-66,160`, `rs/Cargo.lock`
- Modify: `rs/crates/services/paigasus-agent-host/src/main.rs:131-146`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/classify.rs` (the `run_error` arms and `every_named_variant_has_its_class`)
- Test: `rs/crates/services/paigasus-agent-host/tests/no_span_enter.rs` is the pattern; add `tests/main_init_first.rs`
- Modify: `rs/crates/services/paigasus-agent-host/tests/docker_inventory.rs` (`NON_DOCKER` gets `"main_init_first"`)

**Interfaces:**
- Produces: `paigasus_helikon::tools::*` is available to the crate (feature `tools-os-sandbox`). `main` calls `paigasus_helikon::tools::run_sandbox_init_if_requested()` first.

- [ ] **Step 1: Write the failing tests**

In `classify.rs`, add one row to `every_named_variant_has_its_class`:

```rust
(
    Err(agent(AgentError::UnknownToolCallsRepeated { turns: 3, tool_names: vec!["nope".into()] })),
    "deterministic",
),
```

Use the exact fields of core 0.9.6 (`paigasus-helikon-core/src/agent.rs:2046`). Add any field the variant has.

New file `tests/main_init_first.rs`:

```rust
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
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(every_named_variant_has_its_class) | binary(main_init_first)'`
Expected: FAIL. The variant does not exist in core 0.9.5 (compile error), and the init line is missing.

- [ ] **Step 3: Bump the dependency**

- `paigasus-helikon = { version = "=0.14.0", default-features = false, features = ["runtime-tokio", "tools-os-sandbox"] }`. Keep the SMA-786 §6.9 comment. Add one comment line: `# tools-os-sandbox: the Bash tool of SMA-925.`
- Run `cargo update -p paigasus-helikon --precise 0.14.0`. If cargo refuses because `paigasus-helikon-providers-anthropic` `=0.5.0` or `paigasus-helikon-sessions-testkit` `=0.4.5` does not accept core 0.9.6, move each one to the lowest release that does, and say so in the commit body.
- Re-check SMA-786 spec §6.9 (the comment asks for it). Write the result in the commit body.
- Read the Helikon changelogs from 0.12.0 to 0.14.0 (facade, tools, core). Write the list of the changes that affect the agent host into `## Notes for the PR body` at the end of this plan (B2). The spec §5.1 names the known ones.

- [ ] **Step 4: Implement**

- `classify.rs`: an explicit arm `AgentError::UnknownToolCallsRepeated { .. } => deterministic(<text>, false)`, before the wildcard. The text is the `Display` of the error with `replace_nul`.
- `main.rs`: the first statement of `main` is `paigasus_helikon::tools::run_sandbox_init_if_requested();`, with a two-line comment: it must run before any thread starts; it returns at once when the process is not a sandbox init.

- [ ] **Step 5: Run the tests and the gates**

Run: the command of Step 2. Expected: PASS.
Run: `cargo clippy --locked -p paigasus-agent-host --all-targets -- -D warnings`, the same with `--features test-model`, `cargo fmt --all --check`, the Linux container check, then `moon run repo:deny repo:osv repo:machete` from the root.
Expected: all green. A deny or osv finding: stop and ask.

- [ ] **Step 6: Commit**

```bash
git add rs/crates/services/paigasus-agent-host/Cargo.toml rs/Cargo.lock rs/crates/services/paigasus-agent-host/src/main.rs rs/crates/services/paigasus-agent-host/src/adapters/helikon/classify.rs rs/crates/services/paigasus-agent-host/tests/main_init_first.rs rs/crates/services/paigasus-agent-host/tests/docker_inventory.rs docs/superpowers/plans/2026-12-17-sma-925-bash-tool-sandbox-integration.md
git commit -m "feat(rs): move the agent host to Helikon 0.14.0 with the OS sandbox (SMA-925)" -m "<body: the §6.9 check, any testkit or provider move>" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: The `[sandbox]` config section

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/config.rs` (struct `Config` near :129, a new `SandboxConfig` after `EgressConfig` near :806, `ConfigError` near :1318, `Config::validate` near :1861, tests near :4245)
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (a new `### The [sandbox] keys` after `### The [egress] keys`, near :1158)
- Modify: `rs/crates/services/paigasus-agent-host/agent-host.example.toml` if the crate has an example file with an `[egress]` block (check `grep -rn "\[egress\]" rs/crates/services/paigasus-agent-host/*.toml`); add a commented `[sandbox]` block in the same form.

**Interfaces:**
- Produces:
  ```rust
  pub struct SandboxConfig {
      pub rootfs_dir: PathBuf,
      pub workspace_dir: PathBuf,
      pub timeout_secs: u64,            // default 30
      pub max_output_bytes: u64,        // default 1_048_576
      pub cpu_seconds: Option<u64>,
      pub file_size_bytes: Option<u64>,
      pub address_space_bytes: Option<u64>,
      pub tmp_size_bytes: u64,          // default 268_435_456
      pub max_processes: u64,           // default 512
      pub max_open_files: u64,          // default 1024
      pub max_relay_connections: u64,   // default 64
  }
  // Config gets: #[serde(default)] pub sandbox: Option<SandboxConfig>,
  // ConfigError gets: SandboxNeedsEgress, SandboxPathRelative(&'static str),
  //   SandboxPathsNested, SandboxWorkspaceIsRoot.
  // Ranges use the existing ConfigError::ValueOutOfRange { key, value, min, max }.
  ```

- [ ] **Step 1: Write the failing tests** (in the `config.rs` test module, with the `egress_cfg` helper)

```rust
const EGRESS: &str = "[egress]\ncontrol_socket = \"/run/c.sock\"\n";
const SANDBOX: &str = "[sandbox]\nrootfs_dir = \"/opt/rootfs\"\nworkspace_dir = \"/var/lib/agent-sandbox\"\n";

#[test]
fn sandbox_section_loads_with_defaults() {
    let cfg = egress_cfg(&format!("{EGRESS}{SANDBOX}"));
    assert_eq!(cfg.validate(), Ok(()));
    let s = cfg.sandbox.expect("set");
    assert_eq!((s.timeout_secs, s.max_output_bytes, s.tmp_size_bytes), (30, 1 << 20, 256 << 20));
    assert_eq!((s.max_processes, s.max_open_files, s.max_relay_connections), (512, 1024, 64));
    assert_eq!((s.cpu_seconds, s.file_size_bytes, s.address_space_bytes), (None, None, None));
    assert!(egress_cfg(EGRESS).sandbox.is_none());
}

#[test]
fn sandbox_without_egress_is_refused() {
    assert_eq!(egress_cfg(SANDBOX).validate(), Err(ConfigError::SandboxNeedsEgress));
}

#[test]
fn sandbox_unknown_key_is_refused() { /* "[sandbox]\n...\nlisten_port = 3129\n": extract fails and names the key */ }

#[test]
fn sandbox_paths_are_checked() {
    // relative rootfs_dir -> SandboxPathRelative("sandbox.rootfs_dir"); relative workspace_dir -> ("sandbox.workspace_dir");
    // workspace_dir = "/" -> SandboxWorkspaceIsRoot;
    // workspace_dir inside rootfs_dir ("/opt/rootfs/ws"), rootfs_dir inside workspace_dir, the same dir,
    // and the forms "/opt/rootfs/./ws" and "/opt/x/../rootfs/ws" -> SandboxPathsNested.
}

#[test]
fn sandbox_ranges_are_checked() {
    for (line, key, min, max) in [
        ("timeout_secs = 0", "sandbox.timeout_secs", 1, 300 /* run.timeout_secs default; read it from the config */),
        ("max_output_bytes = 1023", "sandbox.max_output_bytes", 1024, 16 << 20),
        ("max_output_bytes = 16777217", "sandbox.max_output_bytes", 1024, 16 << 20),
        ("cpu_seconds = 0", "sandbox.cpu_seconds", 1, u64::MAX),
        ("file_size_bytes = 1048575", "sandbox.file_size_bytes", 1 << 20, u64::MAX),
        ("address_space_bytes = 67108863", "sandbox.address_space_bytes", 64 << 20, u64::MAX),
        ("tmp_size_bytes = 1048575", "sandbox.tmp_size_bytes", 1 << 20, 4 << 30),
        ("tmp_size_bytes = 4294967297", "sandbox.tmp_size_bytes", 1 << 20, 4 << 30),
        ("max_processes = 15", "sandbox.max_processes", 16, 4096),
        ("max_processes = 4097", "sandbox.max_processes", 16, 4096),
        ("max_open_files = 15", "sandbox.max_open_files", 16, 65536),
        ("max_open_files = 65537", "sandbox.max_open_files", 16, 65536),
        ("max_relay_connections = 0", "sandbox.max_relay_connections", 1, 1024),
        ("max_relay_connections = 1025", "sandbox.max_relay_connections", 1, 1024),
    ] { /* assert ValueOutOfRange { key, value, min, max } */ }
    // timeout_secs above run.timeout_secs is refused with max = run.timeout_secs.
}
```

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/sandbox_/)'`
Expected: FAIL (no `sandbox` field).

- [ ] **Step 3: Implement `SandboxConfig` and `SandboxConfig::validate(&self, run_timeout_secs: u64) -> Result<(), ConfigError>`**

- `#[serde(deny_unknown_fields)]`, defaults through `default_sandbox_*` functions, as `[egress]` does.
- Normalise both paths lexically (drop `.`, resolve `..`, drop a trailing `/`) before the nesting check. Do not touch the file system: the paths may not exist on the build host.
- In `Config::validate`, next to the `[egress]` block: `if let Some(s) = &self.sandbox { if self.egress.is_none() { return Err(SandboxNeedsEgress) } s.validate(self.run.timeout_secs)?; }`.
- Error texts: `"[sandbox] needs an [egress] section"`, `"{0} must be an absolute path"`, `"sandbox.workspace_dir and sandbox.rootfs_dir must not be inside each other"`, `"sandbox.workspace_dir must not be /"`.
- `[sandbox]` stays valid on macOS (D7).

- [ ] **Step 4: Write the README table**

`### The [sandbox] keys`, in the form of `### The [egress] keys`: one row per key of spec §5.3 with the default and the rule. Add: "`[sandbox]` needs `[egress]`. The control calls use `[egress].seal_timeout_secs`. The listener port in the sandbox is 3128; it is not a key. Use one `workspace_dir` for each agent-host process, with a size limit (see the runbook, section 7)."

- [ ] **Step 5: Run the tests and the checks**

Run: the command of Step 2, the clippy and fmt checks of the Global Constraints. Expected: PASS.

- [ ] **Step 6: Commit**

`feat(rs): add the [sandbox] config section of the agent host (SMA-925)`

---

### Task 3: The control client and the run registrar

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/egress/control_client.rs`
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/egress/run_registrar.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/egress/mod.rs`, `sidecar_sealer.rs`

**Interfaces:**
- Produces:
  ```rust
  // control_client.rs
  #[derive(Debug, Clone)]
  pub struct ControlClient { socket: PathBuf, timeout: Duration }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum ControlCallError {
      /// The connect failed, the stream ended, or the time limit ended.
      Unreachable,
      /// The sidecar answered with this code.
      Code(ControlErrorCode),
      /// A frame that does not parse, a reply with another `id`.
      Protocol,
  }
  impl ControlClient {
      pub fn new(socket: PathBuf, timeout: Duration) -> Self;
      pub fn with_timeout(&self, timeout: Duration) -> Self;
      pub fn timeout(&self) -> Duration;
      /// Send one frame that holds the JSON of a request with `request_id`, read one reply.
      pub async fn call_frame(&self, request_id: &str, frame: &[u8]) -> Result<ControlOk, ControlCallError>;
      /// Serialise `request` and call `call_frame`.
      pub async fn call(&self, request: &ControlRequest) -> Result<ControlOk, ControlCallError>;
  }
  pub(crate) fn codec() -> LengthDelimitedCodec;   // moved from sidecar_sealer.rs

  // run_registrar.rs
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RunRegistration { pub run_id: Uuid, pub inbox_id: Uuid, pub lease_token: i64, pub deadline: chrono::DateTime<chrono::Utc> }
  #[async_trait]
  pub trait RunRegistrar: Send + Sync {
      async fn register(&self, reg: &RunRegistration, limit: Duration) -> Result<RegisteredReply, ControlCallError>;
      async fn unregister(&self, run_id: Uuid, limit: Duration) -> Result<(), ControlCallError>;
  }
  pub struct SidecarRunRegistrar { client: ControlClient }
  impl SidecarRunRegistrar { pub fn new(client: ControlClient) -> Self; }
  ```
  A wrong `ControlOk` variant maps to `Protocol`.

- [ ] **Step 1: Write the failing tests**

- In `control_client.rs`, move the fake sidecar helper of `sidecar_sealer.rs` tests to a `#[cfg(test)] pub(crate) mod test_sidecar` here, generic over the request: `pub(crate) fn sidecar(dir: &TempDir, reply: impl FnOnce(ControlRequest) -> Option<ControlResponse> + Send + 'static) -> PathBuf`.
- Tests: `a_reply_with_another_id_is_protocol`, `a_missing_socket_is_unreachable`, `a_silent_sidecar_is_unreachable_at_the_limit` (limit 1 s, elapsed < 2 s), `a_closed_connection_is_unreachable`, `an_error_code_is_returned_as_code` (all six `ControlErrorCode::ALL`).
- In `run_registrar.rs`: `register_sends_the_run_and_maps_the_reply` (asserts the request is `RegisterRun` with the four values, returns `socket_path` and `ca_pem`), `register_maps_a_sealed_reply_to_protocol`, `unregister_sends_the_run_id`, `register_uses_the_given_limit` (a silent sidecar, limit 1 s, ends under 2 s while the client timeout is 10 s).
- Every existing test of `sidecar_sealer.rs` stays and passes unchanged in its assertions.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/egress::/)'`
Expected: FAIL (modules missing).

- [ ] **Step 3: Implement**

- `ControlClient::call_frame` is the old `SidecarSealer::call` without the seal mapping, inside `tokio::time::timeout(self.timeout, …)`; a timeout is `Unreachable`.
- `SidecarSealer` holds a `ControlClient` and maps: `Ok(ControlOk::Sealed(s))` → blob (`to_blob`, `None` → `Unavailable`); other `Ok` → `Unavailable`; `Unreachable | Protocol` → `Unavailable`; `Code(c)` → `Refused(c.as_str())`. `frame_of` and its zeroizing stay in the sealer; it calls `call_frame`.
- `SidecarRunRegistrar` uses `self.client.with_timeout(limit)`. The request `id` is `Uuid::new_v4().to_string()`.

- [ ] **Step 4: Run the tests and the checks**

Run: the command of Step 2 and the clippy and fmt checks. Expected: PASS, with the old sealer tests green.

- [ ] **Step 5: Commit**

`feat(rs): add the control client and the run registrar of the agent host (SMA-925)`

---

### Task 4: The file-system part: the removal walk, the root lock and wipe, the bundle

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` (`nix = { workspace = true, features = ["fs", "dir"] }`, with a comment that names `adapters::sandbox::fs`)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/mod.rs` (only `#[cfg(unix)] pub mod fs;` in this task)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/fs.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/mod.rs` (`pub mod sandbox;`)

**Interfaces:**
- Produces (all `pub`, all `#[cfg(unix)]`):
  ```rust
  /// Delete `path` and everything under it. Never follows a symlink. `fchmod`s each directory to
  /// 0700 before it reads or unlinks its entries. `NotFound` for `path` itself is `Ok(())`.
  pub fn remove_tree(path: &Path) -> io::Result<()>;
  /// The held lock of `workspace_dir`. Dropping it releases the `flock`.
  pub struct WorkspaceRootLock { /* nix::fcntl::Flock<File> */ }
  pub struct WipeReport { pub removed: Vec<String>, pub kept: Vec<String> }
  /// Make `workspace_dir` (mode 0700) if it is missing, take an exclusive non-blocking `flock` on
  /// `<workspace_dir>/.lock`, then delete with `remove_tree` every direct child directory whose name
  /// parses as a UUID. Every other entry stays and is listed in `kept`.
  pub fn prepare_workspace_root(workspace_dir: &Path) -> Result<(WorkspaceRootLock, WipeReport), RootError>;
  #[derive(Debug, thiserror::Error)]
  pub enum RootError { #[error("another process holds {0}")] Locked(PathBuf), #[error(transparent)] Io(#[from] io::Error) }
  /// `<workspace_dir>/<run_id>/` (0700) and its `work/` (0700). Fails when the run directory exists.
  pub fn make_run_dir(workspace_dir: &Path, run_id: Uuid) -> io::Result<RunDir>;
  pub struct RunDir { pub root: PathBuf, pub work: PathBuf, pub bundle: PathBuf /* root/ca-bundle.pem */ }
  /// Write `ca_pem` then `roots` to `dir/ca-bundle.pem`: a temporary file
  /// `ca-bundle.pem.<16 hex random>.tmp` opened with O_CREAT|O_EXCL|O_NOFOLLOW|O_WRONLY (mode 0644),
  /// `fsync`, `rename`. It never creates `dir`.
  pub fn write_bundle(dir: &Path, ca_pem: &str, roots: &[u8]) -> io::Result<()>;
  /// Linux only: read `<rootfs_dir>/etc/ssl/certs/ca-certificates.crt` with
  /// `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` from a directory fd of `rootfs_dir`.
  #[cfg(target_os = "linux")]
  pub fn read_rootfs_roots(rootfs_dir: &Path) -> io::Result<Vec<u8>>;
  ```

- [ ] **Step 1: Write the failing tests** (in `fs.rs`, run on macOS and Linux; use `tempfile`)

- `the_walk_deletes_a_locked_tree`: make `a/b/c` with a file in each, `chmod 000` on `a/b`, `chmod 0500` on `a` (which holds a file). `remove_tree(root)` → `Ok`, and `root` does not exist.
- `the_walk_does_not_follow_a_symlink`: an outside directory `keep/` with a file; inside the tree a symlink `link -> keep` and a symlink to the file. After `remove_tree`, `keep/` and its file exist and are unchanged.
- `the_walk_of_a_missing_path_is_ok`.
- `prepare_wipes_only_uuid_directories`: entries `<uuid>/` (with a `chmod 000` subdir), `not-a-uuid/`, a regular file `<uuid2>` (a file, not a directory). After: the UUID dir is gone; `not-a-uuid/` and the file stay; `report.removed == [<uuid>]`, `report.kept` holds the two others and not `.lock`.
- `prepare_makes_a_missing_root_with_mode_0700`.
- `a_second_lock_on_the_same_root_is_refused`: hold the first lock; a second `prepare_workspace_root` → `RootError::Locked`. After a drop of the first, the second works.
- `write_bundle_puts_the_ca_first_and_leaves_no_temp_file`: content is `ca_pem` then `roots`; a second write replaces the content; `read_dir` shows only `ca-bundle.pem`.
- `write_bundle_into_a_missing_dir_fails`: `dir` does not exist → `Err(NotFound)`, and `dir` is still missing.
- `write_bundle_refuses_a_symlinked_temp_name` is not needed: the name is random and `O_EXCL` fails on any existing entry. Test instead `write_bundle_does_not_follow_a_symlink_at_the_target`: `ca-bundle.pem` is a symlink to an outside file; after `write_bundle`, the outside file is unchanged and `ca-bundle.pem` is a regular file.
- `cfg(target_os = "linux")`: `read_rootfs_roots_refuses_a_symlink` (the path is a symlink → `Err`), `read_rootfs_roots_reads_a_regular_file`.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/sandbox::fs::/)'`
Expected: FAIL (module missing).

- [ ] **Step 3: Implement the walk** (the spec fixes this algorithm)

```text
remove_tree(path):
  meta = symlink_metadata(path); NotFound -> Ok
  if !meta.is_dir(): unlink(path); return
  parent_fd = open(parent(path), O_DIRECTORY|O_NOFOLLOW)
  remove_dir_at(parent_fd, file_name(path))

remove_dir_at(parent_fd, name):
  fd = openat(parent_fd, name, O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC)
  // On EACCES (mode 000): fchmodat(parent_fd, name, 0o700, AT_SYMLINK_NOFOLLOW), then openat again.
  fchmod(fd, 0o700)                       // before any read or unlink
  for entry in Dir::from_fd(dup(fd)) (skip "." and ".."):
      st = fstatat(fd, entry, AT_SYMLINK_NOFOLLOW)
      if st is a directory: remove_dir_at(fd, entry)
      else: unlinkat(fd, entry, NoRemoveDir)     // a symlink is unlinked, never followed
  unlinkat(parent_fd, name, RemoveDir)
```

Use `nix::fcntl::openat`, `nix::sys::stat::{fchmod, fstatat}`, `nix::unistd::unlinkat`, `nix::dir::Dir`. Recursion depth: use an explicit stack if clippy or a deep tree needs it; a test with depth 200 must pass.

- [ ] **Step 4: Implement the rest**

- `prepare_workspace_root`: `DirBuilder::new().mode(0o700).recursive(true)`; `nix::fcntl::Flock::lock(file, FlockArg::LockExclusiveNonblock)`; `EWOULDBLOCK` → `Locked`. A name is a UUID when `Uuid::parse_str` accepts it.
- `write_bundle`: random suffix from `rand`. On any error after the create, unlink the temporary file.

- [ ] **Step 5: Run the tests and the checks, also in the Linux container**

Expected: PASS on macOS and in the container.

- [ ] **Step 6: Commit**

`feat(rs): add the sandbox workspace files of the agent host (SMA-925)`

---

### Task 5: The env and the tool description

**Files:**
- Modify: `rs/crates/libs/paigasus-egress-core/src/validate.rs:210` (make the placeholder rule public)
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/env.rs`
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/description.rs`
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/mod.rs`

**Interfaces:**
- Consumes: `PgCredentialStore` (`adapters/persistence/credential_store.rs`), `CredentialVault::list`, `CredentialState::Active`, the agent read of `PgAgentRegistry`, `EgressConfig::domain_limit()`.
- Produces:
  ```rust
  // paigasus-egress-core validate.rs
  pub fn is_valid_placeholder_env(name: &str) -> bool;   // the private validate_placeholder_env, unchanged rule

  // env.rs
  pub const PROXY_URL: &str = "http://127.0.0.1:3128";
  pub const BUNDLE_IN_SANDBOX: &str = "/etc/paigasus/ca-bundle.pem";
  pub const SYSTEM_BUNDLE_IN_SANDBOX: &str = "/etc/ssl/certs/ca-certificates.crt";
  /// The fixed vars of spec §5.5 step 5, in this order.
  pub fn fixed_env() -> Vec<(String, String)>;
  /// Placeholders first, fixed last. No filter: the order alone makes a fixed var win.
  pub fn compose_env(placeholders: &[String], fixed: &[(String, String)]) -> Vec<(String, String)>;
  /// Filter (P§6.1 rule, not a fixed name, no repeat; each refusal logs one `warn` with the name),
  /// then `compose_env(placeholders, fixed_env() ++ extra)`. `extra` is the test-model leak var.
  pub fn sandbox_env(placeholders: &[String], extra: &[(String, String)]) -> Vec<(String, String)>;

  // description.rs
  #[derive(Debug, Clone, PartialEq, Eq, Default)]
  pub struct CredentialLine { pub name: String, pub hosts: Vec<String>, pub placeholder_env: Option<String> }
  #[derive(Debug, Clone, PartialEq, Eq, Default)]
  pub struct DescriptionData { pub credentials: Vec<CredentialLine>, pub egress_domains: Vec<String> }
  #[async_trait]
  pub trait DescriptionSource: Send + Sync {
      /// Active credentials of (org, principal), and the agent's egress_domains that `[egress].allow_domains` covers.
      async fn read(&self, org: Uuid, principal: Uuid, agent: &AgentId) -> Result<DescriptionData, String>;
  }
  pub struct PgDescriptionSource { /* db, Vec<HostPattern> limit, max_credentials_per_principal */ }
  impl PgDescriptionSource { pub fn new(db: DatabaseConnection, limit: Vec<HostPattern>, max_credentials: u32) -> Self; }
  pub fn bash_description(d: &DescriptionData) -> String;
  ```

- [ ] **Step 1: Write the failing tests**

- `env.rs`:
  - `the_fixed_env_is_the_spec_list`: exactly `PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`, `HOME=/workspace`, `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy` = `PROXY_URL`, `NO_PROXY=`, `no_proxy=`, `SSL_CERT_FILE`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS` = `BUNDLE_IN_SANDBOX`, `NODE_USE_ENV_PROXY=1`.
  - `a_placeholder_named_https_proxy_does_not_win` (the negative control of spec §5.11): `compose_env(&["HTTPS_PROXY".into()], &fixed_env())`, then fold with "last value of a name wins" (Helikon's `fixed_env` rule); assert `HTTPS_PROXY == PROXY_URL`.
  - `placeholders_get_the_placeholder_value`: `GITHUB_TOKEN` → `paigasus-egress-placeholder` (use `paigasus_egress_core::PLACEHOLDER_VALUE`).
  - `bad_and_duplicate_placeholders_are_left_out` (Review Focus 5): input `["GITHUB_TOKEN", "GITHUB_TOKEN", "lower", "PATH", "HTTPS_PROXY", "MY_CA_FILE"]` → the env holds `GITHUB_TOKEN` once and no other placeholder; four `warn` lines (use `paigasus_logging::test_support::capture_logs`).
- `paigasus-egress-core`: `the_public_placeholder_check_is_the_write_rule` (the existing `placeholder_rules` cases through `is_valid_placeholder_env`).
- `description.rs`:
  - `the_description_lists_names_hosts_and_placeholders`: two credentials, two domains; the text holds each name, each host pattern, each placeholder name and each domain.
  - `an_empty_list_says_none`: both lists empty → the text holds `none` for each list.
  - `the_description_says_the_workspace_is_new_each_run`: holds `/workspace`, says it is empty at the start of each run and deleted at its end.
  - `the_description_holds_no_path_but_workspace`: no `/run/`, no `.sock`, no `ca-bundle` path other than `/etc/paigasus/ca-bundle.pem` if you choose to name it.
  - `the_pg_source_reads_active_credentials_and_covered_domains` goes into an existing Postgres test binary of the credential store (`tests/credential_store_pg.rs`): one active, one `needs_reauthorization`, one of another principal; agent `egress_domains = ["api.example.com", "other.org"]` with limit `["api.example.com"]` → one credential, one domain.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/sandbox::env::|sandbox::description::/) | binary(credential_store_pg)'` and `cargo nextest run --locked -p paigasus-egress-core`.
Expected: FAIL.

- [ ] **Step 3: Implement**

- The text of `bash_description` (spec §6 leaves the words to you; keep STE): what the tool does (one shell command, `sh -c`, output and exit code), the network rule (HTTPS through the proxy only; the proxy adds the credential; the env holds a placeholder value, never the secret), the `/workspace` rule, "Credentials:" lines `- <name>: <hosts> (env <PLACEHOLDER>)` or `none`, "Other allowed domains:" or `none`.
- `PgDescriptionSource::read`: `list(org, Some(principal), None, max)` and keep `CredentialState::Active`; `hosts` are the `HostPattern` display strings; the domains are those of the agent row that the limit covers, with the coverage rule of `AgentAdmin::check_egress`.

- [ ] **Step 4: Run the tests and the checks**

Expected: PASS.

- [ ] **Step 5: Commit**

`feat(rs): add the sandbox env and the Bash tool description (SMA-925)`

---

### Task 6: The sandbox port and the adapter: open, close, the guard, the connector

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/application/sandbox.rs`; modify `src/application/mod.rs`
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/connector.rs`, `backend.rs`; modify `adapters/sandbox/mod.rs`

**Interfaces:**
- Consumes: Tasks 3, 4, 5.
- Produces:
  ```rust
  // application/sandbox.rs
  pub const BASH_TOOL_NAME: &str = "Bash";
  pub struct SandboxOpen {
      pub run: RunId, pub inbox: InboxId, pub lease_token: LeaseToken,
      pub deadline: chrono::DateTime<chrono::Utc>,   // run start + run timeout
      pub org: Uuid, pub principal: PrincipalId, pub agent: AgentId,
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum SandboxOpenError {
      Unreachable,                  // connect failed or the control time limit ended
      Sidecar(ControlErrorCode),    // capacity, store_unavailable, internal, bad_request, seal_failed
      Refused,
      Protocol,                     // wrong id or wrong variant
      LocalIo(String),              // mkdir, a full disk, the bundle write
      DescriptionRead(String),      // the store read of step 4
      Build(String),                // NamespaceBuilder::build, or an unsupported platform
  }
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum SandboxFault { SidecarUnreachable, SidecarError, RegistrationRefused, BadRequest, Protocol, LocalIo, BackendBuild }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum OpenOutcome { Drop, Transient(String), HostFault(SandboxFault, String) }
  /// The table of spec §5.4.
  pub fn open_outcome(e: &SandboxOpenError, lease_lost: bool) -> OpenOutcome;
  impl SandboxFault {
      pub fn as_str(self) -> &'static str;      // snake_case: "sidecar_unreachable", …
      pub fn runbook(self) -> &'static str;     // "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-<as_str>"
  }
  #[async_trait]
  pub trait SandboxRun: Send {
      fn tooling(&self) -> SandboxTooling;
      async fn close(self: Box<Self>);
  }
  #[async_trait]
  pub trait SandboxProvider: Send + Sync {
      async fn open(&self, req: &SandboxOpen) -> Result<Box<dyn SandboxRun>, SandboxOpenError>;
  }

  // adapters/sandbox/mod.rs
  #[derive(Clone)]
  pub struct SandboxTooling { pub backend: Arc<dyn paigasus_helikon::tools::ExecutionBackend>, pub description: Arc<str> }
  pub struct SandboxSettings { pub workspace_dir: PathBuf, pub rootfs_dir: PathBuf, pub limits: SandboxLimits, pub control_limit: Duration, pub extra_env: Vec<(String, String)> }
  pub struct SidecarSandboxProvider { /* registrar, description source, backend factory, roots: Arc<[u8]>, settings */ }
  impl SidecarSandboxProvider {
      pub fn new(registrar: Arc<dyn RunRegistrar>, description: Arc<dyn DescriptionSource>, backend: Arc<dyn BackendFactory>, roots: Arc<[u8]>, settings: SandboxSettings) -> Self;
  }
  pub const GUARD_WARNING: &str = "the sandbox guard ran: a run ended with no close";

  // adapters/sandbox/backend.rs
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub struct SandboxLimits { pub timeout: Duration, pub max_output_bytes: usize, pub cpu_seconds: Option<u64>, pub file_size_bytes: Option<u64>, pub address_space_bytes: Option<u64>, pub tmp_size_bytes: u64, pub max_processes: u64, pub max_open_files: u64, pub max_relay_connections: usize }
  impl SandboxLimits { pub fn from_config(c: &SandboxConfig) -> Self; }
  pub struct BackendSpec { pub work_dir: PathBuf, pub rootfs_dir: PathBuf, pub bundle: PathBuf, pub env: Vec<(String, String)>, pub limits: SandboxLimits }
  pub trait BackendFactory: Send + Sync {
      fn build(&self, spec: BackendSpec, connector: RunSocketConnector) -> Result<Arc<dyn ExecutionBackend>, String>;
  }
  #[cfg(ns)] pub struct NamespaceBackendFactory;   // the real one
  #[cfg(not(ns))] pub struct NamespaceBackendFactory; // build -> Err("unsupported_platform")

  // adapters/sandbox/connector.rs
  #[derive(Clone)]
  pub struct RunSocketConnector { /* Arc<Shared> */ }
  impl RunSocketConnector {
      pub fn new(registrar: Arc<dyn RunRegistrar>, reg: RunRegistration, socket: PathBuf, run_dir: PathBuf, roots: Arc<[u8]>) -> Self;
      pub async fn connect(&self) -> io::Result<tokio::net::UnixStream>;
      pub fn close(&self);          // sets `closed`
      pub fn is_stopped(&self) -> bool;
  }
  #[cfg(ns)] impl paigasus_helikon::tools::RelayConnector for RunSocketConnector { /* Box::pin(self.clone().connect()) */ }
  pub const REREGISTER_LIMIT: Duration = Duration::from_secs(5);
  pub const REREGISTER_INTERVAL: Duration = Duration::from_secs(1);
  ```

- [ ] **Step 1: Write the failing tests**

`application/sandbox.rs`:
- `the_open_outcomes_follow_the_spec_table`: a table with every row of §5.4: `Unreachable` → `HostFault(SidecarUnreachable)`; `Sidecar(Capacity|StoreUnavailable|Internal)` → `HostFault(SidecarError)`; `Sidecar(BadRequest)` → `HostFault(BadRequest)`; `Refused` with `lease_lost = true` → `Drop`; `Refused` with `false` → `HostFault(RegistrationRefused)` and the text names `HOSTNAME` and `setHostnameAsFQDN`; `Protocol` → `HostFault(Protocol)`; `LocalIo` → `HostFault(LocalIo)`; `Build` → `HostFault(BackendBuild)`; `DescriptionRead(e)` → `Transient(e)`. No row gives a deterministic end (D1).
- `every_fault_has_a_runbook_anchor`: each `runbook()` starts with `docs/ops/RUNBOOK-agent-host.md#sandbox-fault-`.

`connector.rs` (fake `RunRegistrar` with a counter, a gate and a scripted reply; a real `UnixListener` as the run socket; use `support`-free helpers):
- `a_live_socket_connects_with_no_register`.
- `a_missing_socket_reregisters_once_and_connects`: the first path does not exist; the registrar returns a new path that listens; one register call; the bundle in `run_dir` now starts with the new `ca_pem`.
- `concurrent_connections_share_one_reregister` (Review Focus 3): 20 concurrent `connect` on a missing path, the registrar is gated; after the gate opens, all 20 succeed, the counter is 1.
- `a_second_failure_inside_one_second_uses_the_last_result`: two missing-path rounds inside 1 s → one register call (use `tokio::time::pause`).
- `the_reregister_has_a_five_second_limit`: a silent registrar → the connect fails in less than 6 s (paused time).
- `refused_stops_the_connector_for_good`: the registrar answers `Code(Refused)`; this and a later connect fail at once with no new register call; `is_stopped()`.
- `closed_makes_no_new_registration`: `close()` then a connect on a missing path → error, zero register calls; also `close()` during a gated register → the result is not stored (the socket path stays old).
- `a_missing_run_dir_fails_the_reregister`: the run directory was deleted → the connect fails, and the directory is not made again.
- `another_connect_error_is_returned_as_is`: a path that is a regular file (not `ENOENT`, not `ECONNREFUSED`) → no register.

`adapters/sandbox/mod.rs` (fake registrar, fake description source, fake `BackendFactory` that records the `BackendSpec` and returns a stub `ExecutionBackend`):
- `open_registers_makes_the_dirs_writes_the_bundle_and_builds`: after `open`: one register with the four values; `<ws>/<run>/work` exists with mode 0700; the bundle is `ca_pem` then the roots; `BackendSpec.env` is `sandbox_env(...)`; `tooling().description` holds the credential names and not the workspace path or the socket path.
- `a_failed_step_after_register_unregisters_and_deletes` (Review Focus 4): three cases (description read error, a factory error, the run dir made read-only before the bundle write); each returns the error of §5.4, one unregister call, and `<ws>/<run>` does not exist.
- `a_silent_sidecar_ends_the_open_at_the_control_limit` (Review Focus 1): a real `SidecarRunRegistrar` over a silent socket, `control_limit = 1 s` → `Err(Unreachable)` in < 2 s; no run dir.
- `close_unregisters_then_deletes_and_logs_no_guard_line`: order of calls recorded; `<ws>/<run>` gone; no `GUARD_WARNING` line.
- `a_failed_unregister_is_a_warn_and_the_dir_still_goes`.
- `a_dropped_run_runs_the_guard`: drop the `Box<dyn SandboxRun>` with no close inside a runtime → after a yield and `spawn_blocking` completion, the dir is gone, one unregister call, one `GUARD_WARNING` `warn` line.
- `a_dropped_open_future_after_register_cleans_up`: the description source is gated; drop the `open` future after the register call → the guard cleans up the same way.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/application::sandbox::|adapters::sandbox::/)'`
Expected: FAIL.

- [ ] **Step 3: Implement the connector** (the spec fixes the algorithm, §5.5)

```text
connect():
  if closed or stopped: Err(other "the sandbox run is closed")
  seen = current socket path
  match UnixStream::connect(seen):
    Ok(s) -> Ok(s)
    Err(e) if e.kind() in {NotFound, ConnectionRefused} -> path = reregister(seen).await?; UnixStream::connect(path)   // one more try only
    Err(e) -> Err(e)

reregister(seen):                     // one tokio::Mutex = single flight; waiters queue on it
  state = lock().await
  if current != seen: return current               // another caller re-registered
  if state.last_at is within REREGISTER_INTERVAL: return state.last_result
  if closed or stopped: Err
  r = registrar.register(reg, REREGISTER_LIMIT).await
  state.last_at = now
  match r:
    Ok(reply):
      if closed: Err                               // check again before the store
      write_bundle(run_dir, reply.ca_pem, roots)   // never makes run_dir
      current = reply.socket_path; state.last_result = Ok(current)
    Err(Code(Refused)): stopped = true; Err
    Err(_): state.last_result = Err; Err
```

Run the bundle write with `spawn_blocking`.

- [ ] **Step 4: Implement `open`, `close` and the guard** (spec §5.5)

- `open`: (1) `register` with `control_limit`; on `Ok`, make the guard at once, before any other `await`. (2) `make_run_dir` (in `spawn_blocking`). (3) `write_bundle(root, ca_pem, roots)`. (4) `description.read(org, principal, agent)`. (5) `sandbox_env(placeholders, extra_env)`. (6) `backend.build(BackendSpec { … }, connector.clone())`. (7) `SandboxTooling { backend, description: bash_description(&data).into() }`. A failure after step 1: `close` the half-open run (the same code as `close`), then return the error.
- `close(self)`: (1) `connector.close()`, (2) `unregister(run_id, control_limit)`, failure → `warn`, (3) `spawn_blocking(remove_tree(root))`, failure → `warn`, (4) disarm the guard.
- The guard `Drop`: when armed: `connector.close()`; `tokio::runtime::Handle::try_current()` → `spawn_blocking(remove_tree)` and `spawn(unregister)`; with no runtime → `std::thread::spawn(remove_tree)` and no unregister; one `warn` line `GUARD_WARNING` with `run`.
- `NamespaceBackendFactory::build` (`cfg(ns)`): `OsSandboxBackend::namespaced(Sandbox::open(&spec.work_dir)?, &spec.rootfs_dir)`, then `.connector(Arc::new(connector))`, `.fixed_env(spec.env)`, `.bind_ro_file(&spec.bundle, BUNDLE_IN_SANDBOX)`, `.bind_ro_file(&spec.bundle, SYSTEM_BUNDLE_IN_SANDBOX)`, `.timeout(limits.timeout)`, `.max_output_bytes(..)`, `.rlimits(ResourceLimits { cpu_seconds, file_size_bytes, address_space_bytes })`, `.tmp_size_bytes(..)`, `.max_processes(..)`, `.max_open_files(..)`, `.max_relay_connections(..)`, `.build()`; map `OsSandboxError` to its `Display`. Keep the listener port at Helikon's default.

- [ ] **Step 5: Run the tests, the checks and the Linux container check**

Expected: PASS. The `cfg(ns)` factory compiles only in the container.

- [ ] **Step 6: Commit**

`feat(rs): add the sandbox run port and its sidecar adapter (SMA-925)`

---

### Task 7: The `Bash` tool

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/helikon/bash_tool.rs`
- Modify: `adapters/helikon/refused_tool.rs`, `adapters/helikon/mod.rs` (`build_agent`, `build_flush_agent`, `refuse_all_but_memory`, tests), `adapters/helikon/capabilities.rs`, `adapters/helikon/runner.rs:154`, `adapters/helikon/summarizer.rs:74`, `adapters/helikon/permissions.rs:450,546`
- Modify: `src/application/worker/ports.rs` (`RunSpec` gets `pub sandbox: Option<SandboxTooling>`), `src/application/worker/run.rs:489` (`sandbox: None` for now), and every test `RunSpec { … }`: `tests/permissions_done_when_pg.rs:129`, `tests/flush_pg.rs:147`, `tests/run_session_pg.rs:330`, `tests/prompt_cache_pg.rs:109`, `tests/summary_pg.rs:154`

**Interfaces:**
- Consumes: `SandboxTooling` (Task 6), `BASH_TOOL_NAME` (Task 6).
- Produces:
  ```rust
  pub const SANDBOX_UNAVAILABLE: &str = "the sandbox is not available on this host";
  pub struct SandboxBashTool { inner: BashTool<RunCtx>, description: Arc<str> }
  impl SandboxBashTool { pub fn new(tooling: &SandboxTooling) -> Self; }   // BashTool::builder(backend).build::<RunCtx>()
  // TieredTool: RiskTier::Destructive. Tool: name/schema/output_schema/effect/provider_types from inner,
  // description from tooling, invoke delegates to inner.
  /// The refused `Bash` tool: the name, the schema and the effect of Helikon's BashTool over a
  /// backend that is never called, and the message SANDBOX_UNAVAILABLE.
  pub fn refused_bash() -> RefusedTool;
  // RefusedTool::like gains a message:
  pub fn like<Ctx: Send + Sync + 'static>(inner: &dyn Tool<Ctx>, message: &'static str) -> Self;
  // build_agent gains a last parameter:
  pub fn build_agent(def, model, max_output_tokens, history_len, ws, outbox, sandbox: Option<&SandboxTooling>) -> Result<BuiltAgent, DuplicateTool>;
  // KNOWN_TOOLS = &[MEMORY_TOOL_NAME, SEND_MESSAGE_TOOL_NAME, BASH_TOOL_NAME]
  ```

- [ ] **Step 1: Write the failing tests**

- `bash_tool.rs`: `the_sandbox_bash_tool_is_destructive_and_delegates` (a stub `ExecutionBackend` that records the command and returns stdout `"hi"`; `invoke` with `{"command": "echo hi"}` returns the inner output; `risk_tier() == Destructive`; `name() == "Bash"`; `description()` is the tooling description; `schema()` equals `BashTool`'s schema byte for byte); `the_refused_bash_answers_the_unavailable_text_and_runs_nothing`.
- `refused_tool.rs`: the existing tests pass `FLUSH_REFUSAL` and stay green; add `a_refused_tool_answers_its_own_message`.
- `mod.rs` tests: `bash_with_tooling_is_the_sandbox_tool` (tier `Destructive` in the tier map), `bash_without_tooling_is_the_refused_tool` (`invoke` gives `SANDBOX_UNAVAILABLE`), `the_flush_agent_refuses_bash` (`build_flush_agent` of `["memory", "Bash"]` → `Bash` answers `FLUSH_REFUSAL`, tier map has `memory` only).
- `capabilities.rs`: rename `has_tool_knows_memory_only` to `has_tool_knows_the_mapped_tools` and assert `has_tool("Bash")`, `!has_tool("bash")`.
- The existing KNOWN_TOOLS test in `mod.rs` (near :351) must list `Bash`.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/helikon::/)'`
Expected: FAIL.

- [ ] **Step 3: Implement**

- The never-called backend of `refused_bash` is a private `UnavailableBackend: ExecutionBackend` whose `run` returns `ToolError::Denied { reason: SANDBOX_UNAVAILABLE }` and whose `guarantees()` returns the weakest value the type allows.
- `build_agent`: arm `BASH_TOOL_NAME => match sandbox { Some(t) => add(.., SandboxBashTool::new(t))?, None => add(.., RefusedBash)? }`. The refused tool needs a `TieredTool` impl: wrap it as `RefusedBash(RefusedTool)` with tier `Destructive`, so the policy still decides each call.
- `runner.rs` passes `spec.sandbox.as_ref()`. `build_flush_agent` and the summarizer pass `None`. `refuse_all_but_memory` passes `FLUSH_REFUSAL`.
- `RunSpec.sandbox` doc: "The sandbox tooling of the run, or `None`. The worker keeps the run handle; the runner must not keep this value after `run` returns."

- [ ] **Step 4: Run the tests and the checks**

Run: the command of Step 2 plus `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host` (the whole crate, Docker on). Expected: PASS.

- [ ] **Step 5: Commit**

`feat(rs): add the Bash tool to the agent host (SMA-925)`

---

### Task 8: The worker opens and closes the sandbox run

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/application/worker/run.rs` (`WorkerPorts` :65, `run_claim` :226-640, tests)
- Modify: `src/application/worker/test_fakes.rs` (`FakeSandbox`, `FakeRunner` records `spec.sandbox.is_some()`)
- Modify: every `WorkerPorts { … }`: `src/main.rs:570` (`sandbox: None` until Task 9), `src/application/worker/pool.rs:281`, `src/application/worker/compaction/tests.rs:233`, `tests/approvals_resume_pg.rs`, `tests/gateway_model_pg.rs`, `tests/worker_crash_pg.rs`, `tests/approvals_defer_pg.rs`, `tests/worker_pool_pg.rs`, `tests/approvals_done_when_pg.rs`, `tests/worker_pg.rs`, `tests/support/soak.rs`

**Interfaces:**
- Consumes: `SandboxProvider`, `SandboxOpen`, `open_outcome`, `SandboxFault::runbook`, `BASH_TOOL_NAME` (Task 6); `RunSpec.sandbox` (Task 7).
- Produces: `WorkerPorts.sandbox: Option<Arc<dyn SandboxProvider>>` — `Some` only when `[sandbox]` is set and the probe passed. `FakeSandbox` in `test_fakes.rs`:
  ```rust
  pub(crate) struct FakeSandbox { /* opens: Mutex<Vec<SandboxOpen summary>>, closes: AtomicUsize, result, gate: Option<Arc<Notify>>, log: Arc<Mutex<Vec<&'static str>>> */ }
  impl FakeSandbox {
      pub fn ok() -> Self; pub fn failing(e: SandboxOpenError) -> Self; pub fn gated() -> (Self, Arc<Notify>);
      pub fn opens(&self) -> usize; pub fn closes(&self) -> usize; pub fn with_log(self, log: Arc<Mutex<Vec<&'static str>>>) -> Self;
  }
  ```
  The fake committer pushes `"commit"` / `"back_off"` / `"host_fault"` into the same log when given one, so tests can read the order.

- [ ] **Step 1: Write the failing tests** (in `run.rs` tests, with the `rig`)

- `a_bash_agent_opens_the_sandbox_and_closes_it_after_the_run`: agent tools `["Bash"]`, `FakeSandbox::ok()`; one open with the run, inbox, lease token, org and principal of the claim; the runner saw `sandbox.is_some()`; one close.
- `an_agent_without_bash_opens_no_sandbox` and `no_sandbox_port_gives_the_runner_no_tooling` (tools `["Bash"]`, `sandbox: None` → zero opens, the runner saw `None`).
- `the_sandbox_closes_before_the_commit`: log order `["close", "commit"]`.
- `every_end_closes_the_sandbox_once`: for each runner end (`Completed`, `Stopped`, `Deferred`, `Deterministic`, `Transient`, `HostFault`, `Cancelled`), and for a lease loss and a shutdown during the run: `closes() == 1`.
- `an_open_host_fault_ends_the_run_before_the_model`: for each `SandboxOpenError` of the HostFault rows: zero runner calls, one host-fault back-off, `closes() == 0`, one `error` line that holds `fault.as_str()` and `fault.runbook()`.
- `a_refused_open_with_a_lost_lease_drops_the_claim`: the keeper is lost when the open returns `Refused` → `Step::Drop`, no commit, `discarded` counted.
- `a_description_read_error_is_transient`.
- `a_shutdown_during_the_open_ends_as_shutdown`: `FakeSandbox::gated()`, cancel the shutdown token while the open waits → `LeaseEnd::Shutdown`, zero runner calls.
- `a_lease_loss_during_the_open_drops`.
- `a_lease_loss_after_the_open_closes_and_drops`: the open returns, then the lease is lost before the run → `Step::Drop`, `closes() == 1`, zero runner calls.
- `an_open_end_of_a_resuming_run_releases_the_markers`: resolution `Resume` with one `Approved` call; three sub-cases (open host fault, shutdown during the open, lease loss after the open); each calls `release_markers` once (`FakeResolutions::released()`), and no `outcome_unknown` is counted.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/worker::run::tests::.*sandbox|open/)'`
Expected: FAIL.

- [ ] **Step 3: Implement in `run_claim`**

- Place the open after the shutdown check at the old :390-402 and before `let cancel = keeper.cancellation()`. Only when `p.sandbox.is_some()` and `agent.definition.tool_names` holds `BASH_TOOL_NAME`.
- `SandboxOpen.deadline = chrono::Utc::now() + self.settings.limits.timeout`.
- Race it with `guarded(keeper, shutdown, provider.open(&req))`. `Err(Interrupted)` → release the markers (as the shutdown branch does), then `interrupted_run(why)`. `Ok(Err(e))` → `match open_outcome(&e, keeper.is_lost())`: `Drop` → release the markers, `count_run("discarded")`, `Step::Drop`; `Transient(m)` → release the markers, `self.transient(...)`; `HostFault(f, m)` → `tracing::error!(run, inbox, cause = f.as_str(), runbook = f.runbook(), error = %m, "the sandbox of the run did not open")`, release the markers, `self.host_fault(...)`.
- After a successful open, check `keeper.is_lost()` and `shutdown.is_cancelled()` again. Each one: `sandbox.close().await`, release the markers, then the existing end.
- Extract the marker release of the old shutdown branch into `async fn release_markers_if_approved(&self, keeper, claim, inbox, resume: &Option<Vec<ResumeCall>>)` and use it in every branch above.
- `RunSpec.sandbox = sandbox.as_ref().map(|s| s.tooling())`.
- Right after the `tokio::select!` over the run and the shutdown, before `p.faults.reach(FaultStage::AfterRun)`: `if let Some(s) = sandbox { s.close().await; }`. This covers every return after it.

- [ ] **Step 4: Run the tests and the checks**

Run: the command of Step 2, then the whole crate test (Docker on). Expected: PASS.

- [ ] **Step 5: Commit**

`feat(rs): open and close the sandbox run in the worker (SMA-925)`

---

### Task 9: The probe, the gauge, the alert and the boot wiring

**Files:**
- Create: `rs/crates/services/paigasus-agent-host/src/adapters/sandbox/probe.rs`
- Modify: `src/main.rs` (`run` after the metrics install near :216-226; `describe_agent_host_metrics` near :1051; `worker_pool_task` near :570)
- Modify: `rs/crates/libs/paigasus-observability/src/names.rs` (const, `ALL` near :739, a family test near :961)
- Modify: `ops/observability/prometheus/rules/agent-host.rules.yml`, `ops/observability/prometheus/rules/tests/agent-host.test.yml`, `charts/paigasus/files/agent-host.rules.yml` (byte copy), the chart golden through `charts/paigasus/tests/render.sh --update`
- Modify: `rs/crates/services/paigasus-agent-host/tests/alert_signals_pg.rs` (count 9 → 10, render the gauge)
- Modify: `docs/ops/RUNBOOK-agent-host.md` (§2.11 table, the §4 table row and the `### AgentHostSandboxUnavailable` entry)

**Interfaces:**
- Consumes: Tasks 2, 4, 6.
- Produces:
  ```rust
  // names.rs
  /// 1 when the sandbox of the Bash tool passed the boot probe, 0 when it failed. Exported only with [sandbox]. No label.
  pub const AGENT_HOST_SANDBOX_AVAILABLE: &str = "agent_host_sandbox_available";
  // probe.rs
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum ProbeVerdict {
      Pass { proc_available: Option<bool>, landlock_abi: Option<u8>, tcp_port_rule: bool },
      Fail { step: String, errno: Option<i32>, detail: String },
  }
  pub const STEP_UNSUPPORTED_PLATFORM: &str = "unsupported_platform";
  pub const STEP_ROOTFS_CA_ROOTS: &str = "rootfs_ca_roots";
  pub const STEP_DRY_BUILD: &str = "dry_build";
  pub const RUNBOOK_SANDBOX: &str = "docs/ops/RUNBOOK-agent-host.md#7-the-bash-tool-sandbox";
  /// Part 1 `probe_namespace_mode`, part 2 the dry build. On a target that is not cfg(ns): Fail(unsupported_platform).
  pub async fn probe(cfg: &SandboxConfig, roots: &[u8], factory: &dyn BackendFactory) -> ProbeVerdict;
  /// Set the gauge (1 or 0) and log the one info or error line, plus the debug line of `detail`.
  pub fn record(v: &ProbeVerdict);
  ```

- [ ] **Step 1: Write the failing tests**

- `probe.rs`: `record_sets_one_on_pass_and_logs_the_info_fields` (a `DebuggingRecorder`, `capture_logs`: gauge 1, the line holds `proc_available`, `landlock_abi`, `tcp_port_rule`); `record_sets_zero_on_fail_and_keeps_detail_at_debug` (gauge 0; the `error` line holds the step, the errno and `RUNBOOK_SANDBOX`, and not the detail text; a `debug` line holds the detail); `#[cfg(not(ns))] the_probe_fails_with_unsupported_platform_here`; `the_dry_build_uses_a_uuid_scratch_dir_and_deletes_it` (a fake `BackendFactory` records the spec: `work_dir` is under `workspace_dir/<uuid>/work`, the bundle exists at build time, the scratch dir is gone after; the factory error → `Fail(dry_build)`).
- `names.rs`: `the_agent_host_sandbox_family_is_registered`.
- `agent-host.test.yml`: three cases, as for `AgentHostEgressSuspended`: `0x10` fires at 6m with `for: 5m` (quiet at 3m); `1x10` stays quiet; `0 0 1x10` (a probe that passed after a restart) stays quiet at 8m.
- `alert_signals_pg.rs`: the count is 10; before the render, call `paigasus_agent_host::adapters::sandbox::probe::record(&ProbeVerdict::Fail { … })` so the gauge has a sample.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/sandbox::probe::/) | binary(alert_signals_pg)'`, `cargo nextest run --locked -p paigasus-observability`, `moon run repo:promtool`.
Expected: FAIL.

- [ ] **Step 3: Implement**

- The rule:
  ```yaml
  - alert: AgentHostSandboxUnavailable
    # Exported only when [sandbox] is set, so 0 means: configured and not working.
    expr: min by (job) (agent_host_sandbox_available) == 0
    for: 5m
    labels: { severity: warning }
    annotations:
      summary: "The Bash tool sandbox is not available"
      description: "The sandbox of the Bash tool failed its boot probe on at least one agent host. Every run on that host gets the refused Bash tool. See RUNBOOK-agent-host.md, section AgentHostSandboxUnavailable."
      runbook_url: "docs/ops/RUNBOOK-agent-host.md#agenthostsandboxunavailable"
  ```
  `min` makes one failed replica fire the alert. Copy the file to `charts/paigasus/files/agent-host.rules.yml`, then run `charts/paigasus/tests/render.sh --update`.
- `main.rs` `run`, after the metrics block and before the database connect:
  - `describe_gauge!(names::AGENT_HOST_SANDBOX_AVAILABLE, "1 when the Bash tool sandbox passed the boot probe, 0 when it failed. Exported only with [sandbox].")`.
  - When `config.sandbox` is `Some(s)`: `prepare_workspace_root(&s.workspace_dir)` (a lock error stops the boot; log each `kept` entry at `warn`; keep the lock in a variable for the life of `run`); read the roots (`read_rootfs_roots` on Linux; a failure is `Fail(rootfs_ca_roots)`); `probe(..)`; `record(..)`.
  - On a pass, build `SidecarSandboxProvider` with `SidecarRunRegistrar::new(ControlClient::new(egress.control_socket, Duration::from_secs(egress.seal_timeout_secs)))`, `PgDescriptionSource::new(db, egress.domain_limit(), egress.max_credentials_per_principal)`, `NamespaceBackendFactory`, and pass it into `worker_pool_task` as `Option<Arc<dyn SandboxProvider>>`; `WorkerPorts.sandbox` uses it. On a fail or with no `[sandbox]`: `None`.
  - The probe does not depend on `worker.enabled`.
- Runbook: `### 2.11 The Bash tool sandbox` with one row (`agent_host_sandbox_available | gauge | none | …`); the §4 table row `AgentHostSandboxUnavailable | == 0 | 5m | warning`; `### AgentHostSandboxUnavailable` with: what it means, and the first check (the probe `error` line and its step). Do not link to section 7 yet: Task 15 writes section 7 and adds the link.

- [ ] **Step 4: Run the tests and the gates**

Run: the commands of Step 2, then `moon run repo:observability-drift repo:promtool repo:helm-render`. Expected: PASS.

- [ ] **Step 5: Commit**

`feat(rs): probe the sandbox at boot and export agent_host_sandbox_available (SMA-925)`

---

### Task 10: The agent API refuses `Bash` without `[sandbox]`

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/error.proto` (after `ERROR_REASON_APPROVAL_CLOSED = 929;`, :512)
- Generated: `rs/crates/libs/paigasus-proto/src/generated/paigasus/common/v1/*`, `py/packages/paigasus-proto/src/paigasus_proto/generated/**`, `ts/packages/paigasus-proto/src/generated/**`
- Modify: `rs/crates/libs/paigasus-proto/src/error.rs` (`EXPECTED_REASONS`, count 130 → 131)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/agents/{error.rs,mod.rs,tests.rs}`, `src/adapters/http/agents/error.rs:77` area and its registry test, `src/adapters/grpc/status.rs` (`code_of`, `all_errors()`, `expected: [Code; 27]` → 28), `src/main.rs:805-817`
- Modify: `rs/crates/services/paigasus-agent-host/README.md` (`### Errors`, near :714)

**Interfaces:**
- Produces: `ErrorReason::SandboxNotConfigured` (wire `"sandbox-not-configured"`, number 930); `AdminError::SandboxNotConfigured`; `AgentAdmin::with_sandbox(self, configured: bool) -> Self`.

- [ ] **Step 1: The proto change**

```proto
  // In the shared range (900-999). Emitted by the agent host.
  // "sandbox-not-configured" — the agent lists Bash, and the host has no [sandbox] section. HTTP 409, gRPC FAILED_PRECONDITION.
  ERROR_REASON_SANDBOX_NOT_CONFIGURED = 930;
```

Run, from `contracts/`: `buf format -w`. From the root: `moon run contracts:generate --force` (never a bare `buf generate`), then `moon run contracts:lint contracts:fmt contracts:breaking`. If `google/rpc/error_details_pb.ts` is deleted (BSR rate limit), restore it and run the generate again. Commit the proto and all generated files:

`feat(contracts): add the reason sandbox-not-configured (SMA-925)`

- [ ] **Step 2: Write the failing tests**

- `paigasus-proto` `error.rs`: append `"sandbox-not-configured"`, count 131 (this test turns green with Step 1).
- `application/agents/tests.rs`: `a_bash_agent_is_refused_when_the_host_has_no_sandbox` (create → `Err(AdminError::SandboxNotConfigured)`), `an_update_that_keeps_bash_is_refused_when_the_host_has_no_sandbox` (an existing row with `Bash`; an update of the name only, with the full tool list that holds `Bash` → refused), `a_bash_agent_is_accepted_with_a_sandbox_config` (`with_sandbox(true)`), `an_agent_without_bash_is_not_affected`.
- `http/agents/error.rs`: the registry test gets `(AdminError::SandboxNotConfigured, ErrorReason::SandboxNotConfigured)`; a test that the status is `409`.
- `grpc/status.rs`: `all_errors()` and `expected` get the new entry with `Code::FailedPrecondition`.

- [ ] **Step 3: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-agent-host --features test-model --profile agent-host -E 'test(/agents::|status::|agents::error/)'`
Expected: FAIL.

- [ ] **Step 4: Implement**

- `AdminError::SandboxNotConfigured` with the doc "The agent lists `Bash`, and the host has no `[sandbox]` section."
- HTTP: `(StatusCode::CONFLICT, "sandbox-not-configured", "the host has no sandbox for the Bash tool", Vec::new())`.
- gRPC `code_of`: add `ErrorReason::SandboxNotConfigured` to the `FailedPrecondition` arm.
- `AgentAdmin`: a field `sandbox_configured: bool` (default `false` in `new`), the builder `with_sandbox`, and in `check_text_fields`, after the tool check: `if !self.sandbox_configured && tool_names.iter().any(|t| t == BASH_TOOL_NAME) { return Err(AdminError::SandboxNotConfigured) }`. `write.tool_names` is the full list on an update, so this is the merged value (spec §5.8).
- `main.rs`: `.with_sandbox(config.sandbox.is_some())` — the config, not the probe.
- README `### Errors`: one row.

- [ ] **Step 5: Run the tests and the gates**

Run: the command of Step 3, `cargo nextest run --locked -p paigasus-proto`, `moon run repo:error-code-single-site`, and the `test` and `typecheck` tasks of the Python and TypeScript proto packages (find their ids with `moon query projects | grep -i proto`).
Expected: PASS.

- [ ] **Step 6: Commit**

`feat(rs): refuse the Bash tool in the agent API without a sandbox (SMA-925)`

---

### Task 11: The root filesystem image, the seccomp profile and the container rows

**Files:**
- Create: `images/agent-sandbox/Dockerfile`
- Create: `ci/sandbox-e2e/hostile.c` (the test stage needs it). Two modes: `paigasus-hostile clone-newuser` calls `syscall(SYS_clone, CLONE_NEWUSER | SIGCHLD, 0, 0, 0, 0)`; `paigasus-hostile vsock` calls `socket(AF_VSOCK, SOCK_STREAM, 0)`. Each prints `denied <errno>` and exits 0 when the call fails, or prints `allowed` and exits 1.
- Create: `ops/seccomp/agent-host-sandbox.json`, `ops/seccomp/README.md`
- Modify: `ci/images/run.sh` (usage header :11-22, `USAGE=` near :2887, `smoke()` near :1423, new functions next to `build_one` :600-660 and `smoke_egress_proxy` :1310)
- Modify: `.github/workflows/images.yml` (both path filters :12-19 and :32-75; a sysctl step; a sandbox step after the egress-proxy step :186-189)

**Interfaces:**
- Produces:
  - `images/agent-sandbox/Dockerfile` stages: `base` (the root filesystem), `hostile-build`, `test` (`base` plus `/usr/local/bin/paigasus-hostile`), and a final unnamed stage `FROM base` (the default target, so a plain build gives the release root filesystem).
  - `ci/images/run.sh` subcommands: `build-sandbox-rootfs [--target test]` (tag `paigasus-agent-sandbox:dev`, or `:test`), `export-sandbox-rootfs <tag> <dir>`, `smoke-sandbox-rootfs`, `smoke agent-host-sandbox`.

- [ ] **Step 1: The Dockerfile**

- `FROM debian:bookworm-slim@sha256:<digest> AS base`. Get the digest with `docker buildx imagetools inspect debian:bookworm-slim` and pin it.
- Replace the apt sources with `deb http://snapshot.debian.org/archive/debian/<YYYYMMDDTHHMMSSZ> bookworm main` and the `-security` line of the same date, with `Acquire::Check-Valid-Until "false"`. Pick a date in the week of the build. Write the date and the digest in a comment.
- `apt-get install -y --no-install-recommends bash coreutils curl git ca-certificates`, then `rm -rf /var/lib/apt/lists/*`.
- `mkdir -p /workspace /tmp /dev /proc /etc/paigasus && : > /etc/paigasus/ca-bundle.pem`, mode 0644. `/etc/ssl/certs/ca-certificates.crt` comes from `ca-certificates`; the smoke checks it is a regular file.
- `hostile-build`: `FROM debian:bookworm-slim@sha256:<same digest>`, the same snapshot sources, `gcc libc6-dev`, `COPY --from=helper hostile.c /src/` (a named build context `helper=ci/sandbox-e2e`), `gcc -O2 -static -o /out/paigasus-hostile /src/hostile.c`.
- `test`: `FROM base`, `COPY --from=hostile-build /out/paigasus-hostile /usr/local/bin/`.

- [ ] **Step 2: The seccomp profile**

- Start from the moby default profile at a pinned tag (`profiles/seccomp/default.json` of the newest moby release tag; use `gh api repos/moby/moby/contents/profiles/seccomp/default.json?ref=<tag>`).
- Make the list from the Helikon 0.14.0 init source (`crates/paigasus-helikon-tools/src/exec/ns/init/{stage1,stage2,mounts,harden,seccomp}.rs`, `exec/ns/mod.rs`, `exec/ns/syscalls.rs`). For each syscall, check whether the moby default allows it without `CAP_SYS_ADMIN`. Add one unconditional entry (no `includes.caps`) for each one it does not allow. At least: `unshare`, `mount`, `umount2`, `pivot_root`, `mount_setattr`, `sethostname`, and `clone` with the namespace flags (`CLONE_NEWUSER|CLONE_NEWNS|CLONE_NEWNET|CLONE_NEWIPC|CLONE_NEWUTS|CLONE_NEWPID`; the probe calls `SYS_clone` with `CLONE_NEWUSER` at `init/checks.rs:232`). Check `landlock_create_ruleset`, `landlock_add_rule`, `landlock_restrict_self`, `pidfd_open`, `close_range` and `capset` too.
- Each added entry has a `"comment"` field: `"SMA-925: Helikon 0.14.0 <file>:<line>"`. JSON has no header comment, so the moby tag, the Helikon version and the list of added entries go into `ops/seccomp/README.md`, with: how to update the file on a Helikon or moby bump, and how to install it with the Security Profiles Operator (a `SeccompProfile` object, then `securityContext.seccompProfile: { type: Localhost, localhostProfile: … }`). The file adds no capability.

- [ ] **Step 3: The run.sh functions and the rows**

- `build_sandbox_rootfs`: `docker buildx build --load --build-context helper="$ROOT/ci/sandbox-e2e" -f "$ROOT/images/agent-sandbox/Dockerfile" -t <tag> [--target test] "$ROOT/images/agent-sandbox"`, three attempts with the pauses of `RS_BUILD_PAUSES` (the image build has no `rootfs` stage, so do not use `build_rs_with_retry`; copy its retry loop shape).
- `export_sandbox_rootfs <tag> <dir>`: `docker create`, `docker export … | tar -x --no-same-owner -C <dir>`, `docker rm`. Assert that `<dir>/{workspace,tmp,dev,proc}` are directories and that `<dir>/etc/paigasus/ca-bundle.pem` and `<dir>/etc/ssl/certs/ca-certificates.crt` are regular files and not symlinks (`[ -f x ] && [ ! -L x ]`).
- `smoke_sandbox_rootfs`: `docker run --rm paigasus-agent-sandbox:dev curl --version` and `git --version`, plus the export checks above.
- `smoke_agent_host_sandbox` (two rows, spec §5.12). Both rows run `paigasus-agent-host:dev` as the existing `smoke_agent_host` does (Postgres, the worker off), plus: `--user 65532`, `--security-opt apparmor=unconfined`, `--tmpfs /tmp:rw,mode=1777`, no `--cap-add`, the exported root filesystem mounted read-only at `/opt/agent-sandbox`, a `tmpfs` at `/var/lib/agent-sandbox` owned by 65532 (`uid=65532`), and the env `AGENT_HOST_EGRESS__CONTROL_SOCKET=/run/egress/control.sock`, `AGENT_HOST_SANDBOX__ROOTFS_DIR=/opt/agent-sandbox`, `AGENT_HOST_SANDBOX__WORKSPACE_DIR=/var/lib/agent-sandbox`, and the `[iam]` env vars that `[egress]` needs (`AGENT_HOST_IAM__GRPC_ADDR=http://127.0.0.1:50051`, `AGENT_HOST_IAM__TLS__MODE=loopback_insecure`; IAM need not answer).
  - Row 1 adds `--security-opt seccomp=$ROOT/ops/seccomp/agent-host-sandbox.json`. Assert: `/metrics` holds `agent_host_sandbox_available 1`, and the log holds the probe `info` line with `proc_available=false` (the container keeps the default masked `/proc`).
  - Row 2 has no seccomp option (Docker default). Assert: `agent_host_sandbox_available 0`, the `error` line names a namespace step (`user_namespace`, `id_map`, `hostname`, `mount_propagation` or another `SandboxStep`), and holds `#7-the-bash-tool-sandbox`.
  - Check that the existing egress-proxy row "uid 65532 refused" still runs (spec §5.12 row 3).
- Update the usage header and `USAGE=`.

- [ ] **Step 4: images.yml**

- Add `images/agent-sandbox/**` and `ops/seccomp/**` to the `pull_request` filter and the `push` filter. (`repo:actionlint` reds a pattern that matches no tracked file, so commit the files in the same commit.)
- Before the agent-host build step: `- name: Build and smoke the agent-sandbox root filesystem` with `ci/images/run.sh build-sandbox-rootfs`, `ci/images/run.sh smoke-sandbox-rootfs`.
- Before the new rows: `- name: Allow unprivileged user namespaces (the Bash tool sandbox rows)` with `run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`.
- After the egress-proxy step: `- name: Smoke the agent host with the Bash tool sandbox` with `ci/images/run.sh smoke agent-host-sandbox`. Do not rename any step that `ci/images/console-selftest.sh` W1 pins.

- [ ] **Step 5: Verify locally**

Run: `ci/images/run.sh build-sandbox-rootfs && ci/images/run.sh smoke-sandbox-rootfs`, `ci/images/run.sh build-sandbox-rootfs --target test`, and `moon run repo:actionlint repo:workflow-credentials`. The two agent-host rows need a Linux host with the sysctl; on macOS run them only if Docker Desktop gives a result, and say which. Their authority is `images.yml` on CI (not a required check, §4.1).
Expected: the builds and the rootfs smoke pass; the gates pass.

- [ ] **Step 6: Commit**

`feat(ci): add the agent-sandbox image, the seccomp profile and the sandbox container rows (SMA-925)`

---

### Task 12: The sidecar `test-harness` feature

**Files:**
- Modify: `rs/crates/services/paigasus-egress-proxy/Cargo.toml` (`[features] test-harness = []`)
- Modify: `rs/crates/services/paigasus-egress-proxy/src/lib.rs` (the `compile_error!`), `src/hardening.rs`, `src/net.rs`, `src/upstream.rs:160-166`, `src/main.rs:85-86,127`

**Interfaces:**
- Produces:
  ```rust
  // lib.rs
  #[cfg(all(feature = "test-harness", not(debug_assertions)))]
  compile_error!("the test-harness feature is for debug test builds only");
  // hardening.rs: unchanged signature; with the feature, uid == worker_uid passes; uid 0 is still refused.
  // net.rs
  pub trait Resolver: Send + Sync {
      async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;
      fn honours_answer_port(&self) -> bool { false }
      /// True only for a name that a test resolver maps. The connector then skips the address policy for its answers.
      fn skips_address_policy(&self, host: &str) -> bool { let _ = host; false }
  }
  #[cfg(feature = "test-harness")]
  pub struct TestResolver { map: HashMap<String, SocketAddr> }
  #[cfg(feature = "test-harness")]
  impl TestResolver {
      pub const ENV: &'static str = "EGRESS_PROXY_TEST_RESOLVE";
      /// "host=ip:port,host=ip:port". Err on a bad entry or a repeated host.
      pub fn parse(spec: &str) -> Result<Self, String>;
  }
  // TestResolver: a mapped name -> [its addr]; any other name -> Err(NotFound) (NXDOMAIN, no fallback);
  // honours_answer_port() == true; skips_address_policy(h) == map.contains_key(h).
  ```

- [ ] **Step 1: Write the failing tests**

- `hardening.rs`: `the_worker_uid_is_refused` gets `#[cfg(not(feature = "test-harness"))]` and stays; new `#[cfg(feature = "test-harness")] the_harness_allows_the_worker_uid_but_not_root`.
- `net.rs` (`cfg(feature = "test-harness")`): `parse_reads_the_map`, `parse_refuses_a_bad_entry_and_a_repeat`, `an_unmapped_name_is_nxdomain`, `a_mapped_name_skips_the_policy_and_another_does_not`.
- `upstream.rs` (no feature): `the_system_resolver_never_skips_the_policy`; with a test double resolver whose `skips_address_policy` is true for `api.test`: a loopback answer for `api.test` connects, the same answer for `other.test` is `AddressDenied`.

- [ ] **Step 2: Run the tests to see them fail**

Run: `cargo nextest run --locked -p paigasus-egress-proxy --features test-harness -E 'test(/hardening|net::|upstream::/)'` and the same without the feature.
Expected: FAIL.

- [ ] **Step 3: Implement**

- `upstream.rs`: `let skip = self.resolver.skips_address_policy(host);` and `if !skip && self.policy.check(..).is_err() { continue; }`. Every other answer goes through the policy unchanged. The token endpoint path uses the same connector; check `oauth/refresh.rs` and confirm in the commit body.
- `main.rs`: with the feature, `EGRESS_PROXY_TEST_RESOLVE` set → `Arc::new(TestResolver::parse(..)?)`; else `SystemResolver`. Without the feature the code path does not exist.

- [ ] **Step 4: Run the tests and the checks** (with and without the feature; clippy both ways; release check `cargo check --locked --release -p paigasus-egress-proxy --features test-harness` must FAIL with the `compile_error!` text)

- [ ] **Step 5: Commit**

`feat(rs): add the test-harness feature of the egress proxy (SMA-925)`

---

### Task 13: The shared HTTPS test server and its git route

**Files:**
- Modify: `rs/crates/services/paigasus-egress-proxy/tests/support/https_server.rs` (the module doc lists the new route)
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` `[dev-dependencies]` (`hyper = { version = "1", features = ["server"] }`, `hyper-util = { version = "0.1", features = ["server-auto"] }`, and `bytes`, `http`, `http-body-util` with the versions the proxy uses through its workspace lines)
- Test: `rs/crates/services/paigasus-egress-proxy/tests/upstream.rs` (a new test)

**Decision (spec §6 leaves the place to the builder):** the file stays in the sidecar's `tests/support/`. The agent-host test includes it with `#[path = "../../paigasus-egress-proxy/tests/support/https_server.rs"] mod https_server;`, as the gateway does with `#[path]`. No new crate, so no new `ci/CLAUDE.md` obligation. Task 14 lists the file as an input of the new target (it is under `paigasus-egress-proxy/**`).

**Interfaces:**
- Produces: route `GET /repo.git/info/refs?service=git-upload-pack` → 200, `content-type: application/x-git-upload-pack-advertisement`, a pkt-line body: `001e# service=git-upload-pack\n`, `0000`, one ref line `<40 hex> HEAD\0side-band-64k\n`, one `<40 hex> refs/heads/main\n`, `0000`. The same `require_header` rule as `/whoami` (401 without the credential). Every request is recorded, as now.

- [ ] **Step 1: Write the failing test** `git_ls_remote_route_advertises_refs` in `tests/upstream.rs`: a GET with the required header → 200, the content type, the body starts with `001e# service=git-upload-pack`; without the header → 401.
- [ ] **Step 2: Run it to see it fail.** `cargo nextest run --locked -p paigasus-egress-proxy -E 'test(git_ls_remote_route_advertises_refs)'`. Expected: FAIL (404).
- [ ] **Step 3: Implement the route** in `route`. Compute each pkt-line length prefix in code (4 hex digits of the line length plus 4); do not hard-code the other lengths.
- [ ] **Step 4: Run it to see it pass**, and `cargo clippy --locked -p paigasus-egress-proxy --all-targets -- -D warnings`.
- [ ] **Step 5: Commit** `test(rs): add a git smart-HTTP route to the HTTPS test server (SMA-925)`

---

### Task 14: The "done when" test and its Moon target

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/Cargo.toml` (`[features] sandbox-e2e = ["test-model"]`; a `[[test]] name = "sandbox_done_when_pg" path = "tests/sandbox_done_when_pg.rs" required-features = ["sandbox-e2e"]`)
- Modify: `src/adapters/test_model.rs` (`pub const SANDBOX_LEAK_ENV: &str = "PAIGASUS_TEST_SANDBOX_LEAK_ENV";` and `pub fn sandbox_leak_env() -> Option<(String, String)>`), `src/main.rs` (read it once under `#[cfg(feature = "test-model")]` into `SandboxSettings.extra_env`)
- Create: `tests/support/leak_scan.rs`, `tests/leak_scan.rs`, `tests/sandbox_done_when_pg.rs`
- Modify: `tests/support/permissions.rs` (a policy fixture that permits `Bash`), `tests/docker_inventory.rs`
- Create: `ci/sandbox-e2e/run.sh` (Task 11 already made `ci/sandbox-e2e/hostile.c`)
- Modify: `rs/crates/services/paigasus-agent-host/moon.yml`, `rs/.config/nextest.toml`, `.github/workflows/ci.yml` (:322-324 delete, :346-357 `T`, :420-433 upload, a sysctl step), root `CLAUDE.md` (the `ci-targets` block)

**Interfaces:**
- Consumes: everything above. `support::spawn_service_in` (`tests/support/mod.rs:200`), `support::inbox::migrated_postgres`, `support::permissions::PermissionsStack`, `HttpsServer` (Task 13), the sidecar `test-harness` (Task 12).
- Produces:
  ```rust
  // tests/support/leak_scan.rs
  pub struct Secret { pub label: &'static str, pub value: String }
  /// Every form of spec §5.11: plain, base64, base64url (with and without padding), URL encoding,
  /// the Basic form (base64 of "user:secret" for the Basic credential), the JSON-escaped form (`\/`, `\u002b`, `\u003d`).
  pub fn forms(secret: &str, basic_user: Option<&str>) -> Vec<(&'static str, String)>;
  /// Every (place, secret label, form) hit in `haystacks` (place name, text).
  pub fn scan<'a>(secrets: &[Secret], haystacks: &[(&'a str, &str)]) -> Vec<(&'a str, &'static str, &'static str)>;
  ```
  Env vars of the test: `PAIGASUS_SANDBOX_E2E_SIDECAR` (the sidecar binary), `PAIGASUS_SANDBOX_E2E_ROOTFS` (the exported test root filesystem). Missing → the test fails.

- [ ] **Step 1: The scanner and its proof** (runs on macOS in the ordinary `:test`)

`tests/leak_scan.rs` (add to `NON_DOCKER` with the reason "The scanner proof runs in memory."):
- `the_scanner_finds_every_form`: for a secret `"ab+c/d=eFGHijklmnopqrstuvwxyz012345"` (has `+`, `/`, `=`) and a letters-and-digits secret of 32 bytes, each form of `forms` placed alone in a haystack is found, with the right form label.
- `the_scanner_finds_nothing_in_clean_text`.

- [ ] **Step 2: The leak env var**

`test_model.rs`: `sandbox_leak_env()` parses `NAME=value` (first `=`), `None` when unset; unit test `the_leak_env_parses_name_and_value`. `main.rs`: `#[cfg(feature = "test-model")]` adds it to `extra_env`. A release build has no such code (the `test-model` `compile_error!` holds).

- [ ] **Step 3: The script `ci/sandbox-e2e/run.sh`**

```bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
[ "$(uname -s)" = Linux ] || { echo "SKIP: the sandbox e2e test runs on Linux only"; exit 0; }
ROOT=$(git rev-parse --show-toplevel)
export CARGO_TARGET_DIR="$ROOT/rs/target/sandbox-e2e"
cd "$ROOT/rs"
cargo build --locked -p paigasus-egress-proxy --features test-harness
cargo nextest run --locked --no-run -p paigasus-agent-host --features sandbox-e2e --test sandbox_done_when_pg
ROOTFS=$(mktemp -d); trap 'rm -rf "$ROOTFS"' EXIT
"$ROOT/ci/images/run.sh" build-sandbox-rootfs --target test           # retries inside
"$ROOT/ci/images/run.sh" export-sandbox-rootfs paigasus-agent-sandbox:test "$ROOTFS"
PAIGASUS_SANDBOX_E2E_SIDECAR="$CARGO_TARGET_DIR/debug/paigasus-egress-proxy" \
PAIGASUS_SANDBOX_E2E_ROOTFS="$ROOTFS" \
  cargo nextest run --locked --no-tests=fail -p paigasus-agent-host --features sandbox-e2e --test sandbox_done_when_pg --profile sandbox-e2e
```

Every cargo call has `--locked` (A8). `rm -rf` of the root filesystem: the export is owned by the runner user, so it works; if a file is not writable, use the Task 4 walk logic in shell (`chmod -R u+rwx` then `rm -rf`).

- [ ] **Step 4: The Moon target** (in `rs/crates/services/paigasus-agent-host/moon.yml`)

```yaml
  sandbox-e2e:
    # SMA-925 §5.11: the "done when" test of the Bash tool. Linux only; the script prints SKIP elsewhere.
    script: 'bash ../../../../ci/sandbox-e2e/run.sh'
    inputs:
      - '@group(sources)'
      - 'Cargo.toml'
      - 'tests/**/*'
      - '@group(upstreams)'
      - '/rs/crates/services/paigasus-egress-proxy/**/*'
      - '/rs/Cargo.lock'
      - '/rs/Cargo.toml'
      - '/rs/.cargo/config.toml'
      - '/rs/rust-toolchain.toml'
      - '/rs/.config/nextest.toml'
      - '/images/agent-sandbox/**/*'
      - '/ci/sandbox-e2e/**/*'
      - '/ci/images/run.sh'
    options:
      mutex: 'heavy-integration'
      cache: false
```

`@group(upstreams)` already holds `paigasus-egress-core` and the agent host's library crates. Check with `moon query tasks --id paigasus-agent-host-rs:sandbox-e2e` that the inputs resolve. Then run `moon run repo:affected-smoke repo:input-liveness` and fix any A6, A8 or A10 row they report.

- [ ] **Step 5: nextest, docker_inventory and ci.yml**

- `rs/.config/nextest.toml`, after `[profile.agent-host]`:
  ```toml
  # SMA-925: the "done when" test of the Bash tool. No retry: an intermittent leak must fail.
  [profile.sandbox-e2e]
  retries = 0
  slow-timeout = { period = "120s", terminate-after = 10 }

  [profile.sandbox-e2e.junit]
  path = 'junit.xml'
  ```
  The report lands at `rs/target/sandbox-e2e/nextest/sandbox-e2e/junit.xml` (the target dir of the script).
- `docker_inventory.rs`: a new `const OWN_PROFILE: &[&str] = &["sandbox_done_when_pg"];` with the comment "Docker-backed, but it runs only in the `sandbox-e2e` profile of `ci/sandbox-e2e/run.sh`, with no retry. It must stay out of the general agent-host block." Exclude it from both sides of the comparison. Do not add a second filter line to `nextest.toml`.
- `ci.yml`:
  - the delete step `rm -f …` and the upload `path:` both get `rs/target/sandbox-e2e/nextest/sandbox-e2e/junit.xml`;
  - a new step before the `Cargo lockfile integrity …` step, outside its check-8f window: `- name: Allow unprivileged user namespaces (the Bash tool sandbox test)` / `run: sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`;
  - the `T=(…)` array gets ` :sandbox-e2e` before `:test-e2e`, on the same single line.
- Root `CLAUDE.md`: add `:sandbox-e2e` in the `ci-targets` block at the same place as in `T`. Do not quote or copy the markers.
- Run `moon run repo:affected-smoke repo:actionlint` (see the bash notes of the root `CLAUDE.md`: `affected-smoke` needs `/bin/bash` 3.2; `actionlint` needs bash 5 and a pipe of 8192 bytes or more).

- [ ] **Step 6: Write the test** `tests/sandbox_done_when_pg.rs` (`#![cfg(target_os = "linux")]`)

The stack (spec §5.11): Postgres migrated by the agent host; `PermissionsStack` with the new `Bash` permit; one `HttpsServer` for `api.test`, `git.test` and the token endpoint `auth.test`; the sidecar child (`test-harness`, `worker_uid` = own uid, `HOSTNAME` = the agent host's, `EGRESS_PROXY_TEST_RESOLVE=api.test=127.0.0.1:<port>,git.test=…,auth.test=…`, `max_connections_per_run = 64`); the agent-host child (`spawn_service_in`, `PAIGASUS_TEST_MODEL_SCRIPT`, `[egress]` and `[sandbox]` with `max_relay_connections = 8`, both processes at `RUST_LOG=trace`). Read both outputs to their end. Seal each secret through the sidecar `Seal` call and write the rows as the sidecar tests do (`tests/support/credentials.rs`, `schema.rs` of the proxy; include them with `#[path]` if they fit, else copy the minimal SQL). Each credential sets `upstream_ca_pem` to the server CA. Secrets: 32 bytes or more; one holds `+`, `/` and `=`.

The scripted model (one script for the process, one turn per model call, in the order the test sends events; read `ScriptedModel` for the form of a final turn).

Test functions:

- `the_sandbox_is_available_on_this_runner`: `/metrics` holds `agent_host_sandbox_available 1`; else fail with "check user.max_user_namespaces, kernel.apparmor_restrict_unprivileged_userns and the Landlock ABI of the runner".
- `bash_reaches_the_api_only_through_the_proxy` — the phases, each with its own assertion:
  1. Happy path: three runs (`StaticHeader`, `Basic`, `OAuthRefresh`), each runs `curl -sS https://api.test/whoami`, `curl -sS --http2 https://api.test/whoami`, `git ls-remote https://git.test/repo.git`; each answers 200 (the server requires the real credential). One more command: `env -i /usr/bin/curl -sS --cacert /etc/ssl/certs/ca-certificates.crt -x http://127.0.0.1:3128 https://api.test/whoami` → 200.
  2. Hostile: a `Host` mismatch, an `:authority` mismatch (`--http2` with `-H 'Host: other.test'`), an absolute-form target (`curl --request-target https://other.test/ …`), `curl --connect-to api.test:443:169.254.169.254:443`, a connect to `169.254.169.254`, `ls /proc/1/root`, a connect to the control socket path, `paigasus-hostile clone-newuser`, `paigasus-hostile vsock`, `curl -X TRACE`. Assert each failure form (the proxy status, or the exit code and the helper's `denied` line), and that the HTTPS server recorded no request from them.
  3. Cleanup: `mkdir -p /workspace/a/b && chmod 000 /workspace/a/b && mkdir /workspace/c && touch /workspace/c/f && chmod 0500 /workspace/c`. After the run, `<workspace_dir>/<run_id>` is gone. Restart the agent host; it is still gone.
  4. The connection limit: one command opens 1000 connections (`for i in $(seq 1000); do curl -sS https://api.test/slow & done; wait`) while a parallel command in the same run runs one `curl`. Assert from the sidecar TRACE lines that the run never had more than 8 concurrent `CONNECT`s, that the parallel `curl` succeeded, and that a second run on the same worker works.
  5. The end state after each run: the run socket does not exist; the sidecar's `UnregisterRun` line comes before the agent host's run-commit line (compare log timestamps); `<workspace_dir>/<run_id>` does not exist; no `GUARD_WARNING` line.
  6. The sidecar restart: a `Bash` call works; kill the sidecar; a `Bash` call fails and the server recorded no new request; start the sidecar again; a third call in the same run works.
  7. The scan: commands print `cat /proc/*/environ` (if `/proc` exists), `env`, and every file in `/workspace`, `/tmp` and `/etc/paigasus`. First put one canary (not a credential) into each place: a canary env var through a placeholder name, a file in `/workspace`, a row of `session_event`, `run`, `outbox_message`, `inbox_event`, a decision record on NATS, `credential_token.last_error`, a log line of each process, a `/metrics` label. Assert `scan` finds every canary. Then scan every place for every secret; assert no hit.
- `a_stale_workspace_is_gone_after_the_start`: before the start, make `<workspace_dir>/<uuid>/x` with `chmod 000` on `x`; after `/readyz` 200, it is gone.
- `the_positive_control_finds_a_leaked_secret`: a separate agent-host process with `PAIGASUS_TEST_SANDBOX_LEAK_ENV=LEAK=<a real secret>`; a `Bash` call runs `env`; the same scan finds the secret.

- [ ] **Step 7: Run it** (only Linux can run it)

Run on macOS: `moon run paigasus-agent-host-rs:sandbox-e2e` → prints `SKIP`. `cargo clippy --locked -p paigasus-agent-host --all-targets --features sandbox-e2e -- -D warnings` and the Linux container clippy with `--features sandbox-e2e`.
The real run is CI. If a Linux host with the sysctl is available, run `bash ci/sandbox-e2e/run.sh` there and record the result.

- [ ] **Step 8: Commit** (two commits)

`test(rs): add the Bash tool done-when test (SMA-925)` (the test, the scanner, the leak var, the policy fixture, nextest, docker_inventory) and `ci(repo): run the sandbox done-when test in moon ci (SMA-925)` (moon.yml, run.sh, ci.yml, root CLAUDE.md). Each body says that only Linux CI runs the test.

---

### Task 15: The runbook section 7

**Files:**
- Modify: `docs/ops/RUNBOOK-agent-host.md` (new `## 7. The Bash tool sandbox` after section 6; a link from `### AgentHostSandboxUnavailable`)
- Modify: `rs/crates/services/paigasus-agent-host/src/application/sandbox.rs` (a test), `moon.yml` (`test` inputs get `/docs/ops/RUNBOOK-agent-host.md`)
- Check: `rs/crates/services/paigasus-agent-host/README.md:1174` (the P§10.4 rule)

- [ ] **Step 1: Write the failing test** `every_fault_anchor_is_a_runbook_heading` in `application/sandbox.rs`: read the runbook with `include_str!("../../../../../../docs/ops/RUNBOOK-agent-host.md")`, make the GitHub slug of each heading (lower case, spaces to `-`, drop every character that is not alphanumeric, `-` or `_`), and assert that each `SandboxFault::runbook()` anchor and `RUNBOOK_SANDBOX` are slugs. Also assert each probe step constant of Task 9 has an entry (`#### Probe step: <step>`).
- [ ] **Step 2: Run it to see it fail.**
- [ ] **Step 3: Write section 7.** It holds (spec §5.10): the content of P§10.2 (the containers, the volumes, the pod fields, the seccomp profile `ops/seccomp/agent-host-sandbox.json` and its install, `apparmor: Unconfined` or a profile that permits userns, the node settings, the platform table); the `workspace_dir` rules (one per process, an `emptyDir` with `sizeLimit` or an ephemeral-storage limit); a writable `/tmp` for the probe; how to make `rootfs_dir` from `images/agent-sandbox` (an image volume, or an init container that copies into an `emptyDir`); the policy permit for `Bash` with an example; the credential guidance and the key rotation; the incident procedure of P§12.3; one `#### Sandbox fault: <cause>` entry for each `SandboxFault` and one `#### Probe step: <step>` entry for each step an operator can fix (`unsupported_platform`, `rootfs_ca_roots`, `dry_build`, `user_namespace`, `id_map`, `hostname`, `mount_propagation`, `root_bind`, `proc`, `landlock`, `seccomp`, `listener`; group the rest in one entry). The `registration_refused` entry names `HOSTNAME` and `setHostnameAsFQDN`. Add the link to section 7 in `### AgentHostSandboxUnavailable`.
- [ ] **Step 4: Check the README rule** at `README.md:1174`: it must cover MCP clients. If it does, leave it. If it does not, stop and ask.
- [ ] **Step 5: Run the test and `moon run repo:observability-drift`.** Expected: PASS.
- [ ] **Step 6: Commit** `docs(repo): add the Bash tool sandbox section to the agent-host runbook (SMA-925)`

---

### Task 16: The negative controls, the full gate run and the PR notes

**Files:**
- Modify: `docs/superpowers/plans/2026-12-17-sma-925-bash-tool-sandbox-integration.md` (the two sections at the end)

- [ ] **Step 1: Prove each negative control once** (spec §5.11). Each mutation uses `if std::hint::black_box(true) { … }` so that it compiles under `-D warnings`, and carries `// MUTATION SMA-925` on each inserted line. Restore by deleting the marked lines. Then re-run the whole test that it reddened, and see it green.

| Control | Mutation | Expected red |
|---|---|---|
| no `close` | in `run_claim`, `drop(s)` in place of `s.close().await` | `bash_reaches_the_api_only_through_the_proxy` phase 5: the `GUARD_WARNING` line, and the order of `UnregisterRun` and the commit |
| no startup wipe | first line of the UUID loop in `prepare_workspace_root`: skip every entry | `a_stale_workspace_is_gone_after_the_start`; also `prepare_wipes_only_uuid_directories` |
| `remove_dir_all` | first line of `remove_tree`: `return std::fs::remove_dir_all(path)` | phase 3; also `the_walk_deletes_a_locked_tree` |
| no relay limit | in `NamespaceBackendFactory::build`, skip `.max_relay_connections(..)` | phase 4 |
| the bundle without `ca_pem` | in `write_bundle`, write `""` in place of `ca_pem` | phase 1 |
| fixed vars first | in `compose_env`, put `fixed` before the placeholders | `a_placeholder_named_https_proxy_does_not_win` |

The unit-test controls run on macOS. The Linux controls need the e2e test: run them on a Linux host with the sysctl, or on a scratch branch `feature/sma-925-negctl-<n>-scratch` through CI. **Ask the coordinator before any push.** The P§11.5 `umount2` control belongs to Helikon; do not repeat it.

- [ ] **Step 2: Record the results** in `## Negative-control results` below: for each row, the mutation, the command or CI run, the red test and its failure line, and the green run after the restore.

- [ ] **Step 3: Run the full gate graph** from the root `CLAUDE.md` `ci-targets` block (`moon ci` with every target and `--base origin/main --include-relations`). On this Mac no single bash runs every gate (root `CLAUDE.md`, "This development Mac only"): run the graph once, then re-run `repo:affected-smoke` under `/bin/bash` 3.2 and `repo:ruff-ci`, `repo:next-public-free`, `repo:publish-metadata`, `repo:nats-permissions`, `repo:version-lockstep` and `repo:actionlint` under `/opt/homebrew/bin/bash` (actionlint only when its pipe preflight passes), and read those results. A red that only the wrong bash gives is not a finding. Use the diagnosis steps of the root `CLAUDE.md` for any other red.

- [ ] **Step 4: Write `## Notes for the PR body`**: the B2 changelog list (Task 1), the §6.9 re-check, the deny/osv/machete result, the negative-control table, the list of tests that only Linux CI runs, the `images.yml` rows (not a required check), and the two spec mappings: the HTTPS server stays in the sidecar's `tests/support/` and is shared with `#[path]`; the seccomp header facts live in `ops/seccomp/README.md` and per-entry `comment` fields, because JSON has no comments.

- [ ] **Step 5: Commit** `docs(repo): record the SMA-925 negative controls and PR notes (SMA-925)`

---

## Negative-control results

Method. Each mutation was a marked insert or a marked replacement that compiles under `-D warnings`
(`std::hint::black_box`). All work was committed first (ruling R7). A script put the original text
back after each run. `git diff` was empty after each restore, and `git status --short` was clean
after the battery. The Linux rows ran in a local privileged container (`rust:1.95.0-bookworm`,
rootfs in the Docker volume `sbe-rootfs`, the command of Task 14). The unit rows ran on macOS with
`cargo nextest ... --profile agent-host`. No branch was pushed. Each Linux row took about 30 s to
fail, because the build is incremental.

| Control | Mutation | Red test | Failure line | Green after restore |
|---|---|---|---|---|
| no `close` | `run.rs` `run_claim`: `drop(opened)` in place of `opened.close().await` | `bash_reaches_the_api_only_through_the_proxy` (Linux) | `sandbox_done_when_pg.rs:579` "the guard line appeared: a run ended with no close" | 4 of 4 passed |
| no startup wipe | `fs.rs` `prepare_workspace_root`: `continue` on every entry | `a_stale_workspace_is_gone_after_the_start` (Linux), and `prepare_wipes_only_uuid_directories` (unit) | `sandbox_done_when_pg.rs:764` "the stale run directory is still there"; unit `fs.rs:412` | 4 of 4, and 6 of 6 unit |
| `remove_dir_all` | `fs.rs` `remove_tree`: first line `return std::fs::remove_dir_all(path)` | `bash_reaches_the_api_only_through_the_proxy` (Linux), and `the_walk_deletes_a_locked_tree` (unit) | `sandbox_done_when_pg.rs:578` "the run directory ... still exists"; unit `fs.rs:338` | 4 of 4, and 6 of 6 unit |
| no relay limit | `backend.rs`: `.max_relay_connections(64)` (the Helikon default) in place of the config value 8 | `bash_reaches_the_api_only_through_the_proxy` (Linux) | `sandbox_done_when_pg.rs:965` "the server saw 64 concurrent /slow requests of one run; the relay limit is 8" | 4 of 4 |
| bundle without `ca_pem` | `fs.rs` `write_bundle`: write `b""` in place of `ca_pem` | `bash_reaches_the_api_only_through_the_proxy` (Linux), phase 1 | `sandbox_done_when_pg.rs:712` "static h1: ... curl: (60) SSL certificate problem: unable to get local issuer certificate" | 4 of 4 |
| fixed vars first | `env.rs` `compose_env`: the fixed list before the placeholders | `a_placeholder_named_https_proxy_does_not_win` (unit) | `env.rs:109` `assertion left == right failed` | 6 of 6 unit |

Result: 6 of 6 controls red, and 6 of 6 green after the restore. The final green run was
`cargo nextest` for the four unit tests plus `write_bundle` tests (6 passed), and the whole
`sandbox_done_when_pg` binary (`4 passed`, 219.89 s).

Open control of Task 14: the connection-limit row (peak 8 or less). Two layers limit the
connections of one run. The relay inside the sandbox allows 8 (`RELAY_LIMIT`). The sidecar allows
`max_connections_per_run = 64`. The two layers are in series.

- Mutation "no relay limit" (above): the row is red. The server saw 64 concurrent requests.
- Mutation "no sidecar limit" (`proxy.rs` `serve_run`: `Semaphore::MAX_PERMITS`): the row stays
  GREEN (`1 passed`, 152.93 s). The relay limit of 8 sits in
  front of the sidecar, so the sidecar never sees more than 8 connections of one run. The row does
  not prove the sidecar limit. The unit tests in `proxy.rs` prove it.
- Mutation "no relay limit and no sidecar limit": red at the same line 965, with 64 requests.
  This is the same result as the relay mutation alone.

The `umount2` control of P section 11.5 belongs to Helikon. It was not repeated.

## Full gate run

`moon ci` with the exact `ci-targets` list (with `:sandbox-e2e`), `--base origin/main
--include-relations`, PATH set to the proto shims. Run 1 on macOS: 171 actions completed, 10
failed. Run 2 after the fix: 183 completed (122 cached), 5 failed. Every gate not named below
passed. This includes `:deny`, `:osv`, `:machete`, `:affected-smoke`, `:ruff-ci`,
`:next-public-free`, `:publish-metadata`, `:nats-permissions`, `:moon-diagnosis-exec`,
`:promtool`, `:breaking` and every Rust and TS `:build`, `:test`, `:lint`, `:fmt` and
`:typecheck`. `:sandbox-e2e` prints SKIP on macOS.

- Branch defect, fixed in a separate commit (`979d2c3c`): the TS `paigasus-sdk` presentation
  table had no entry for `ErrorReason.SANDBOX_NOT_CONFIGURED` (Task 10 added the proto reason).
  Run 1 failed `paigasus-sdk-ts:build`, `:test`, `:typecheck`, `paigasus-console-core-ts:build`,
  `:typecheck`, `iam-console-ts:build` and `gateway-console-ts:build`. The commit adds the entry
  (`from-transport`) and sets the count test to 131. All seven pass in run 2.
- `repo:version-lockstep`: red in `moon ci` with `tar: Write error` and `INFRA: cannot stage a
  scratch copy`. This is the known host artifact (SMA-686; the negative control step). The real
  check under `/opt/homebrew/bin/bash ci/version-lockstep/run.sh` passed: "all 20
  version-lockstep sites agree". The `--negative-control` step still prints `tar: Write error`
  on this host.
- `repo:actionlint`: rc 2 on the host, "a new pipe on this host holds only 512 bytes" (SMA-612).
  It passed in a Linux container (`rust:1.95.0-bookworm`, bash 5.2, actionlint 1.7.12,
  shellcheck, uv): the pipe preflight read 65536 bytes, the gate printed "release-plan negative
  control passed", and the exit code was 0.
- `paigasus-discovery-ts:test-e2e`, `iam-console-ts:test-e2e`, `gateway-console-ts:test-e2e`:
  `browserType.launch: Executable doesn't exist` (the Playwright Chromium is not installed on
  this host). No host software was installed. CI is the authority. These tests do not use this
  branch's Rust code.
- Side effect to know: the container run of the actionlint gate replaced `py/.venv` with a Linux
  environment through the bind mount. The venv was removed and rebuilt with `uv sync` on the host
  (`ci/release-plan/.venv` was removed). No tracked file changed.

## Notes for the PR body

### Helikon 0.12.0 to 0.14.0 (B2, from Task 1) and the section 6.9 re-check

- core 0.9.5: the new `AgentError::UnknownToolCallsRepeated` ends a run after 3 turns of only
  unknown tool calls. The host classifies it as deterministic (`classify.rs`). Also: an agent with
  an output type, handoffs and no tools gets a normal first turn. `ModelError::QuotaExceeded` is
  new and is not retried.
- core 0.9.6 and runtime-tokio 0.4.6 (SMA-874): each tool call has its own cancel token. A tool
  cancel stops only its call. A run cancel still reaches every call.
- facade 0.13.0 (SMA-893): the openai provider reads SSE without async-openai. The host does not
  use it.
- facade 0.13.2 (SMA-907): `serde_json` 1.0.157 or newer (RUSTSEC-2026-0649, RUSTSEC-2026-0650).
- tools 0.5.7 (SMA-920): the namespace mode for the Linux OS sandbox.
- facade 0.14.0 and tools 0.6.0 (SMA-942, breaking): the namespace mode ends the sandbox exactly,
  gives each command at most 1024 open files by default (`NamespaceBuilder::max_open_files`), and
  rate-limits relay warnings.
- The feature `tools-os-sandbox` adds Linux-only dependencies (landlock, seccompiler, the cap-std
  family). macOS builds them and does not run the namespace code.
- Section 6.9 re-check: the facade re-exports the core. 0.14.0 keeps core 0.9 (the patch moves to
  0.9.6). The facade surface that the host uses is the same. The pins of `providers-anthropic`
  and `sessions-testkit` did not change.
- `repo:deny`, `repo:osv` and `repo:machete`: pass at Task 1 and in both `moon ci` runs of Task
  16. No new advisory ignore. `deny`: "advisories ok, bans ok, licenses ok, sources ok".

### Deviations from the spec and known effects

- `AdminError::SandboxNotConfigured` maps to 409 and `FAILED_PRECONDITION` (ruling R12). Section
  5.8 of the spec words it differently. `FailedPrecondition` is bound to delivery (412).
- The flush turn of a Bash agent sends a tool array that differs from the run bytes, so the
  prompt cache misses once per flush turn (Task 7). The flush never opens a sandbox.
- A lost lease cannot release markers, because the keeper fences every store call. The next claim
  reports "outcome unknown" for that rare case (Task 8).
- A close after a shutdown can exceed `DRAIN_TIMEOUT` (10 s). The guard then cleans up and the
  attempt is not refunded (Task 8). The runbook says so.
- `AgentError::ToolCallsWithoutTools` is not a named arm in `classify.rs`. It is transient by the
  wildcard. This predates the branch. Left for the sweep.
- Two spec mappings: the HTTPS server stays in the sidecar's `tests/support/` and the agent host
  test shares it with `#[path]`. The seccomp header facts live in `ops/seccomp/README.md` and in
  the per-entry `comment` fields, because JSON has no comments.
- The commit trailer names Claude Opus 5.5 on every commit (ruling R15).

### Follow-ups and PR checks

- FOLLOW-UP (Helikon, product): the destructive-command guard of `paigasus-helikon-core` 0.9.6
  reads the redirect in `$(find ... 2>/dev/null)` as a write to `/dev/null)`. It asks for
  approval on a harmless command. A real agent can hit it. The test works around it.
- PR CHECK: the first `images.yml` run must show row 1 gauge 1 with the committed bind-mount
  form. It never ran on Linux (the runner uid 1001 owns the exported files). `images.yml` is not
  a required check. Its new rows: the build and smoke of the agent-sandbox root file system, and
  the sandbox rows that export it again.
- PR CHECK: the first CI run of `:sandbox-e2e` is the real proof of `ci/sandbox-e2e/run.sh`, the
  nextest profile and the sysctl step on `ubuntu-latest` under `heavy-integration`.
- PR NOTE: CI builds the `sandbox-e2e` tree from nothing on every run, because it is kept out of
  the Rust cache for disk reasons.
- The local Linux run used `--privileged` with seccomp and AppArmor unconfined. A runner has no
  container, so the namespace availability there depends on the sysctl step.

### Tests that only Linux CI runs

- `tests/sandbox_done_when_pg.rs` (feature `sandbox-e2e`): `the_sandbox_is_available_on_this_runner`,
  `a_stale_workspace_is_gone_after_the_start`, `the_positive_control_finds_a_leaked_secret`,
  `bash_reaches_the_api_only_through_the_proxy`. All 4 passed in a local Linux container.
- The container rows of Task 11 (`images.yml`: the root file system smoke and the seccomp rows).
- Every test or code path behind `cfg(all(target_os = "linux", any(target_arch = "x86_64",
  target_arch = "aarch64")))`: the namespace backend (`backend.rs`), the probe (`probe.rs`), the
  connector (`connector.rs`) and the `openat2` read in `fs.rs`.
- The `paigasus-egress-proxy` `test-harness` tests that start the sidecar binary.
