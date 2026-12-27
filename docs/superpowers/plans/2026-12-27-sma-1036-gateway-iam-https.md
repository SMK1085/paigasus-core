# SMA-1036 Gateway IAM https Check Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The gateway does not start when `iam.tls` has the mode `tls` and `iam.grpc_addr` does not start with `https://`.

**Architecture:** One new check in `GatewayConfig::validate`, directly after the `loopback_insecure` check. `serve` calls `validate` before it opens a listener or a connection. The runbooks and the changelog tell operators about the break.

**Tech Stack:** Rust (edition 2024), figment (`figment::Jail` in tests), cargo-nextest, Markdown.

**Spec:** `docs/superpowers/specs/2026-12-27-sma-1036-gateway-iam-https-design.md`

## Global Constraints

- Work only in the worktree `/Users/smaschek/dev/paigasus/paigasus-core/.claude/worktrees/gateway-iam-https`, branch `feature/sma-1036-gateway-iam-https`. Do not push.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH" PROTO_REPORTER=text`.
- Write all prose (documents, comments, commit messages) in ASD-STE100 Simplified Technical English: short sentences, active voice, no idiom.
- Do not change the agent host, `build_channel`, the chart templates, `healthcheck`, the text of the older `loopback_insecure` error, or a version number.
- The error must not contain the address.
- Commit header and body lines: at most 100 characters. No body line starts with `#NNN`. Do not use `--no-verify`. End each message with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. The address comes from the variable `GATEWAY_IAM__GRPC_ADDR`, not from the file: refused in the same way. (Task 1)
2. A short or non-ASCII address (`http`, `https:/`, `ééééé`): refused with the same error, no panic. (Task 1)
3. An IPv6 loopback `http://[::1]:9090` with `tls`: refused; the loopback rule gives no exception. (Task 1)
4. `ca_cert_path` is set together with `http://`: refused. The operator expects TLS most in this case. (Task 1)
5. A password in the address: the error does not show it. (Task 1)

---

### Task 1: The check, its tests, the example config and the changelog

**Files:**
- Modify: `rs/crates/services/paigasus-gateway/src/config.rs` (doc of `IamTlsConfig` at about 176; `validate` at about 904-945; tests after `validate_accepts_loopback_insecure_with_localhost`, about 2921)
- Modify: `rs/crates/services/paigasus-gateway/gateway.toml.example` (the `[iam.tls]` comment, about 52-64)
- Modify: `rs/crates/services/paigasus-gateway/CHANGELOG.md` (above `## [0.8.0]`)

**Interfaces:**
- Consumes: `GatewayConfig::figment()`, `GatewayConfig::validate(&self) -> Result<Vec<String>, String>`, `no_iam_toml()`.
- Produces: the error text of Step 3. Task 2 quotes its start: `iam.tls mode = "tls" requires iam.grpc_addr to start with https://`.

- [ ] **Step 1: Write the failing tests** in the `tests` module of `config.rs`

```rust
    // --- SMA-1036: the mode `tls` needs an `https://` address ---------------------------------

    /// `validate` of a complete config with the given address and the given `[iam.tls]` lines.
    /// `None` leaves out the `[iam.tls]` table, so the default mode applies.
    fn validate_iam_addr(grpc_addr: &str, tls_table: Option<&str>) -> Result<Vec<String>, String> {
        let mut result = Ok(Vec::new());
        figment::Jail::expect_with(|jail| {
            let tls = tls_table.map(|lines| format!("[iam.tls]\n{lines}\n")).unwrap_or_default();
            let base = no_iam_toml();
            jail.create_file(
                "gateway.toml",
                &format!("{base}\n[iam]\ngrpc_addr = \"{grpc_addr}\"\nservice_credential_file = \"/k\"\n{tls}"),
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            result = cfg.validate();
            Ok(())
        });
        result
    }

    /// The `loopback_insecure` error names the same two keys, so assert the rule itself.
    const NEEDS_HTTPS: &str = "requires iam.grpc_addr to start with https://";

    #[test]
    fn validate_rejects_a_non_https_iam_address_in_tls_mode() {
        for addr in [
            "http://iam.internal:9090",
            "HTTP://iam.internal:9090",
            "iam.internal:9090",
            "",
            " https://iam.internal:9090",
            "http://127.0.0.1:9090",
            "http://localhost:9090",
            "http://[::1]:9090",
            "http",
            "https:/",
            "ééééé",
        ] {
            for tls in [Some("mode = \"tls\""), Some("mode = \"tls\"\nca_cert_path = \"/ca.pem\""), None] {
                let err = validate_iam_addr(addr, tls).expect_err(addr);
                assert!(err.contains(NEEDS_HTTPS), "{addr:?} with {tls:?}: {err}");
            }
        }
    }

    #[test]
    fn validate_accepts_an_https_iam_address_in_tls_mode() {
        for addr in ["https://iam.internal:9090", "HTTPS://iam.internal:9090", "https://127.0.0.1:9090"] {
            for tls in [Some("mode = \"tls\""), None] {
                assert!(validate_iam_addr(addr, tls).is_ok(), "{addr:?} with {tls:?} must pass");
            }
        }
    }

    #[test]
    fn validate_rejects_a_non_https_iam_address_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_IAM__GRPC_ADDR", "http://iam.internal:9090");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let err = cfg.validate().expect_err("http:// from the environment");
            assert!(err.contains(NEEDS_HTTPS), "{err}");
            Ok(())
        });
    }

    #[test]
    fn the_https_error_does_not_show_the_address() {
        let err = validate_iam_addr("http://user:s3cret@iam.internal:9090", None).expect_err("http://");
        assert!(err.contains(NEEDS_HTTPS), "{err}");
        assert!(!err.contains("s3cret") && !err.contains("iam.internal"), "{err}");
    }
```

- [ ] **Step 2: Run the tests and see them fail**

Run in `rs/`: `cargo nextest run -p paigasus-gateway --lib --no-fail-fast -E 'test(https_iam_address) + test(the_https_error)'`
Expected: 4 tests run. The two `validate_rejects_…` tests and `the_https_error_does_not_show_the_address` FAIL at `expect_err` (`validate` returned `Ok`). `validate_accepts_an_https_iam_address_in_tls_mode` passes. A compile error is not the expected failure.

- [ ] **Step 3: Add the check** in `validate`, directly after the `loopback_insecure` block

Condition: `matches!(self.iam.tls, IamTlsConfig::Tls { .. })` and not `self.iam.grpc_addr.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://"))`. `get` cannot panic on a short or non-ASCII value. A comment above it says why: tonic takes the transport from the URI scheme and ignores the TLS config for `http`. Return this exact text:

```text
iam.tls mode = "tls" requires iam.grpc_addr to start with https:// — an http:// link is plain text and carries raw API keys in the clear (D8). Use an https:// address, or set iam.tls mode = "loopback_insecure" when IAM is on a loopback host
```

Add the rule to the doc comments of `validate` and `IamTlsConfig`: the mode `tls` accepts only an `https://` address, loopback included (SMA-1036).

- [ ] **Step 4: Run all checks of the crate**

Run in `rs/`: `cargo nextest run -p paigasus-gateway`, then `cargo clippy -p paigasus-gateway --all-targets -- -D warnings`, then `cargo fmt --check`.
Expected: the 4 new tests pass, and all three commands exit 0. Report a Docker-gated test that skips or fails, with its output.

- [ ] **Step 5: Update `gateway.toml.example`**

In the `[iam.tls]` comment, directly after the `mode` line block and before "ONLY valid when", add as comment lines: the mode `tls` needs a `grpc_addr` that starts with `https://`, also for a loopback host. The gateway does not start with another address (SMA-1036). Do not change a value.

- [ ] **Step 6: Add the changelog entry** above `## [0.8.0] - 2026-12-25`

```markdown
## [Unreleased]

### Changed

- **BREAKING (SMA-1036):** the gateway does not start when `iam.tls` has the mode `tls` (the default)
  and `iam.grpc_addr` does not start with `https://`. This includes a loopback address. Older versions
  accept `http://` in this mode, ignore the TLS settings and send the credentials in plain text.
  **Before you deploy this version, check `iam.grpc_addr`.** If it does not start with `https://`:
  - IAM serves TLS, or has a TLS proxy: use the `https://` address.
  - IAM is on the same host: set `mode = "loopback_insecure"` in `[iam.tls]`.
  - IAM is plain text on another host: turn on TLS in IAM first. Then deploy this version together
    with the new address. See `docs/ops/RUNBOOK-chart.md` section 13.

  A gateway that used `http://` to another host sent API keys, user tokens and its service
  credential in plain text. Replace the service credential (`iam.service_credential_file`), and
  decide if you must replace the API keys.
```

- [ ] **Step 7: Start the real binary one time**

In `rs/`, run `cargo build -p paigasus-gateway`. Make a new empty directory with `mktemp -d`. Write no `gateway.toml` in it. Run the built binary (`rs/target/debug/paigasus-gateway`, or the path in `CARGO_TARGET_DIR`) from that directory with `GATEWAY_IAM__GRPC_ADDR=http://127.0.0.1:9090`.
Expected: a non-zero exit code, and stderr contains `requires iam.grpc_addr to start with https://`. If a required key stops the boot first, set that key with its `GATEWAY_…` variable and report which one. Then run it with `HTTPS://127.0.0.1:9090`: the error text must not appear. This run can stop for a different reason, or it can start; stop it then.

- [ ] **Step 8: Commit**

```bash
git add rs/crates/services/paigasus-gateway
git commit   # header: fix(rs)!: refuse a plain-text IAM address in TLS mode (SMA-1036)
```

The body has a `BREAKING CHANGE:` footer: a gateway with `iam.tls` mode `tls` and an `iam.grpc_addr` that does not start with `https://` does not start.

---

### Task 2: The runbooks

**Files:**
- Modify: `docs/ops/RUNBOOK-chart.md` (section 13)
- Modify: `docs/ops/RUNBOOK-containers.md` (about 314-316)

**Interfaces:**
- Consumes: the error text of Task 1, Step 3.

- [ ] **Step 1: Edit `RUNBOOK-chart.md` section 13.** Each row is one edit. Keep the line length of the file.

| Place | Content |
| -- | -- |
| Introduction, after "The agent host refuses an `http://` address that is not a loopback address." | A gateway later than `0.8.0` also refuses `http://`. The one exception is the mode `loopback_insecure` with a loopback address. Then change "So it needs this setting" so that it covers both services |
| "Needed versions", the sentence "The agent host and the gateway need no new version for this." | Keep it. Add: a gateway later than `0.8.0` needs an `https://` address, so read step 1 before you upgrade it |
| Step 1, after its first paragraph and before the `kubectl` check sentence | If your gateway uses an `http://` address of IAM today, do not upgrade its image here. A gateway later than `0.8.0` does not start with that address. Upgrade it in step 3, together with its new address |
| Step 3, item 3, the sentences "The address must start with `https://`. The gateway does **not** refuse … in plain text." | The address must start with `https://`. A gateway later than `0.8.0` does not start with another address in the mode `tls`. Version `0.8.0` and older versions accept `http://` and send their credentials in plain text. If you did not upgrade the gateway image in step 1, upgrade it here, in the same change. Keep the NetworkPolicy sentence and the sentences after it |
| "Roll back", item 3, at its end | A gateway that had no TLS proxy before step 3 has no valid address after the rollback. Put a TLS proxy in front of IAM. The other way is version `0.8.0` with the old address, and it sends the credentials in plain text |
| Table "If a check fails", a new row directly before the row "The gateway or the agent host runs, and each request gives 503" | The gateway exits at start with `iam.tls mode = "tls" requires iam.grpc_addr to start with https://`. Cause: its version is later than `0.8.0`, and its address is not `https://`. Action: use the `https://` address when IAM serves TLS or has a TLS proxy; otherwise turn on TLS in IAM first (step 3) |

- [ ] **Step 2: Edit `RUNBOOK-containers.md`.** In the bullet "The HTTP ports of both services are plain text", after "It is plain text by default.", add: A gateway later than `0.8.0` does not start with an `http://` address of IAM, except in the mode `loopback_insecure` on a loopback host.

- [ ] **Step 3: Check the result**

Run: `git grep -n "does \*\*not\*\* refuse" -- docs/ops` — expected: no output.
Run: `git grep -n "later than .0\.8\.0." -- docs/ops` — expected: matches in both files.
Read section 13 one time from start to end. The upgrade order must be possible for a gateway with a TLS proxy and for one without.

- [ ] **Step 4: Commit**

```bash
git add docs/ops/RUNBOOK-chart.md docs/ops/RUNBOOK-containers.md
git commit   # header: docs(repo): tell operators that the gateway refuses a plain-text IAM address
```
