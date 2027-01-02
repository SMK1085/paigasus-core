# paigasus-core — `rs/`

<!-- Project memory. Claude Code loads this file only when it reads a file in
this directory, so it costs nothing in a session that stays out of rs/.
The root CLAUDE.md holds the repo-wide rules and the two gate-checked blocks. -->

## Cargo, the lockfile and nextest

- **The debug build is small by default (SMA-1182). Do not remove `[profile.dev]` and
  `[profile.dev.build-override]` from `rs/Cargo.toml`, and do not add a `[profile.test]` with
  other values.** `dev` sets `debug = "line-tables-only"`, `strip = "debuginfo"` and
  `incremental = false`, the values of `ci.yml`. Measured: the test builds of the agent host (two
  feature sets) and the gateway were 231 GB of `rs/target` before and are 19 GB now. Each other
  set of profile values or features is a second full set in `target/debug/build`, and cargo
  removes none. So do not set `CARGO_PROFILE_*`, `CARGO_INCREMENTAL` or `RUSTFLAGS` for one
  command only. A value on `test` that differs from `dev` has the same effect: measured with
  `incremental = false` on `test` only, `cargo build` and `cargo test` shared no workspace crate.
  For a debugger, set `CARGO_PROFILE_DEV_DEBUG=full CARGO_PROFILE_DEV_STRIP=none` (and the `TEST`
  forms), and run `cargo clean` after it. The build-override keeps the strip away from host units
  (proc macros, build scripts), for the macOS hazard of SMA-767: measured on Linux with
  `--target`, 93 of 113 host units had the strip flag without it and 0 of 119 with it. Measured
  on macOS 27.3.1 with `--target aarch64-apple-darwin`: 0 of 105.
  **macOS.** `dev` also sets `split-debuginfo = "off"`. The macOS default is `unpacked`, which
  keeps the object files of each executable. Measured (agent host tests with `test-model`, clean
  target): 12.3 GiB with `unpacked`, 3.9 GiB of that in 3310 object files, and 8.4 GiB with
  `off`. On Linux `off` is the default, and the line changes only the cargo hashes there. For a
  debugger on macOS, also set `CARGO_PROFILE_DEV_SPLIT_DEBUGINFO=unpacked`.
  The strip of the `dev` profile does NOT apply to target units on macOS: rustc gets
  `-C strip=debuginfo` from the profile and then `-C strip=none` from the apple-darwin rustflag
  (SMA-767, the next entry), and the last flag wins. That costs about 0.6 GiB of the 8.4 GiB. It
  also means that no debug library or executable is stripped with `rust-objcopy` on macOS.
- **Do not remove the macOS `-C strip=none` from `rs/.cargo/config.toml` until spec D6 holds
  (SMA-767).** rustc 1.95 strips a release Mach-O with `rust-objcopy`, and that leaves the string
  pool only 4-byte aligned when the indirect symbol count is odd. dyld on macOS 27 then rejects a
  binary linked with SDK 27. The error is "mis-aligned LINKEDIT". Do not add maturin `--strip` or
  `strip = true`. Do not add napi `--strip`. Each one runs `rust-objcopy` again. The crate-local
  `rs/crates/bindings/paigasus-py-bindings/.cargo/config.toml` must agree with the shared file.
  `repo:affected-smoke` A5 and A10 red when a task that reads the crate-local file does not key on it.
  A build with cwd in that crate gets `-C strip=none` twice. Measured: same stroff and size. Keep both.
- **SMA-767 R1, host units: the CI darwin legs set `CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP=none`.**
  With `--target`, a target rustflag does not reach the host proc macros and build scripts. They
  keep the release strip with `rust-objcopy`, and rustc loads a proc macro with dlopen. Measured
  on macOS 27.2 (`--release --target aarch64-apple-darwin`, both bindings): 29 of 40 host units got
  `-C strip=debuginfo`; with the variable, 0 did. Today all 4 proc-macro dylibs and 11 build
  scripts are aligned. Cost on macOS: +1.1 MB in `target/release`. The variable is set in a
  darwin-only step of `wheels.yml` and `prebuild.yml`, NOT as `[profile.release.build-override]`
  in `rs/Cargo.toml`. Measured in `rust:1.95.0-bookworm` (`cargo build --release --workspace`):
  the profile grew the Linux target dir by 385 MB (1.45 GB to 1.84 GB, proc-macro `.so` files
  159 MB to 351 MB), with the same build time (85 s, 86 s). It also changed the bytes of every
  shipped Linux binary (py `.so` 582016 to 582008 bytes), because the proc-macro hashes change.
  The local half (follow-up sweep 2): the two Moon tasks that run a `--target` release build on a
  developer host are `paigasus-kernel-ts:test` and `:generate-wasm` (`wasm-pack build --release`,
  target wasm32). Both export the variable when `uname -s` is `Darwin`, so Linux runs do not change.
  Measured on macOS 27.2: 16 of 16 host rustc calls had `-C strip=debuginfo` without it, 0 with it.
  All 9 host binaries had `stroff mod 8 = 0` in both builds, so this closes a latent risk only.
  The darwin wasm binary changes (74514 to 74519 bytes) and the four glue files do not.
  Stable cargo has no host-conditional profile. A `cargo`, `napi` or `maturin` command that you
  type with `--release --target <apple-darwin triple>` still strips host units. Set the variable for it.
- **SMA-770 Part 3: no repository setting stops the darwin host strip, so the env rule stays.**
  Measured on macOS 27.2 (`cargo build --release -v --locked --workspace --target aarch64-apple-darwin`,
  fresh `CARGO_TARGET_DIR`, the variable unset). A host unit is a rustc call with no `--target`.
  Linux: Docker `rust:1.95.0-bookworm`, the same build without `--target`. The A/A control gave
  six identical shipped binaries (sha256).
  The count of 182 host units is larger than the R1 figures above. Those count only the two bindings
  (29 of 40) or only the two Moon tasks (16 of 16). This count covers the whole `--workspace` build.

  | Candidate | darwin host units with `-C strip=debuginfo` | Linux bytes identical | Linux dir growth | Verdict |
  |---|---|---|---|---|
  | base | 182 of 182 | yes (A/A) | 0 (1425, 1427 MB) | - |
  | C1 `[profile.release.build-override] debug = "line-tables-only"` in `rs/Cargo.toml` | 0 of 182 | no (6 of 6 changed) | +541 MB | fail |
  | C3 `[env] CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP` in `rs/.cargo/config.toml` | 182 of 182 | yes | +3 MB | fail |

  C1 works on darwin, but it fails the pass rule of the SMA-770 spec section 7. That rule needs
  byte-identical shipped Linux binaries (after a passing A/A control) and less than 50 MB of growth.
  C1 changed 6 of 6 shipped binaries and added 541 MB. It also changed target units: 308 of 358 kept
  `-C strip=debuginfo`, against 358 of 358 in the base. C2 (the same key in
  `.cargo/config.toml`) is not measured, because C1 failed. C3 has no effect: `[env]` sets the
  environment of processes that cargo starts, not cargo's own config. C4 (a target `rustflags`)
  does not reach host units (SMA-767). C5 (`[build] rustc-wrapper`) is rejected: it has no
  per-target form, it breaks the Windows legs, `RUSTC_WRAPPER` overrides it, and it runs on every compile.
  Keep the `CARGO_PROFILE_RELEASE_BUILD_OVERRIDE_STRIP` rule in `wheels.yml`, `prebuild.yml` and `moon.yml`.
- `cargo nextest` exits non-zero on a workspace with **no tests** — use `--no-tests=pass`.
- Tests that assert on a log line use `paigasus_logging::test_support` (`capture_logs` at TRACE,
  `capture_logs_at(level)`). Turn on its `test-support` feature from `[dev-dependencies]` only,
  never from `[dependencies]`, so that the production binary does not contain it. This is the
  first `[features]` table in a workspace crate; follow the same pattern for a new test-only
  helper. Do not write a new `LogBuffer`. The helper supports `cargo nextest` only (SMA-689).
- `paigasus-iam`'s Docker-backed suites get their retry budget and container-concurrency cap from
  `rs/.config/nextest.toml` (`profile.default`), so **Moon, `moon run …:test`, and a bare
  `cargo nextest` all pick it up** — but `cargo test` does NOT, since nextest config is
  nextest-only. Don't add `--retries` to a Moon task or a doc: that recreates the
  documented-vs-executed split SMA-521 closed. A test that fails every attempt still reds; one
  that passes on a retry is reported FLAKY. The JUnit report itself is NOT on `profile.default` —
  nextest resolves a profile's report path relative to the shared workspace `target/`, so `moon
  ci`'s 15+ concurrent nextest runs would clobber a report left on `default`. It lives on a
  dedicated `[profile.iam]` instead, selected only by `paigasus-iam-rs:test`'s `args: ['--profile',
  'iam']` — CI uploads it as the `nextest-junit-<shard>` artifact, but a bare `cargo nextest run -p
  paigasus-iam` writes no report at all. The agent host has the same setup: `[profile.agent-host]`,
  selected only by `paigasus-agent-host-rs:test`. A new report profile needs a path in both the
  delete step and the upload step of `ci.yml`.
- `paigasus-iam`'s **Docker-backed** suites (74 of its 77 integration binaries) skip when the
  daemon is unreachable, and that skip is deliberately quiet — nextest discards a passing test's
  stderr and Moon discards a passing task's output, so no message can surface there. What makes
  it visible is `tests/docker_preflight.rs`, a canary that FAILS when Docker is unreachable: a
  Docker-less run yields exactly one red instead of 73 silent passes (SMA-538). The policy itself
  lives once, in the dev-only crate `paigasus-test-docker` (SMA-726; IAM's
  `tests/support/docker.rs` only re-exports it), and `repo:iam-docker-policy-single-site` fails
  if a suite in IAM or the gateway hand-rolls its own copy. Two env vars, both parsing
  `1`/`true`/`yes` (anything else, including `0`, is off — unlike `CI`, which is
  presence-based):
  `PAIGASUS_REQUIRE_DOCKER=1` turns every suite's skip into a panic, which is what a FILTERED run
  (`--test relay_pg`, `-E 'test(foo)'`) needs, since the canary is not in that filter.
  `PAIGASUS_SKIP_DOCKER=1` restores skipping everywhere including the canary — it is a
  per-invocation escape hatch for a Docker Hub rate limit or a daemon restart, **not** a
  shell-profile setting, and a `moon run` that greened under it leaves a cached PASS that replays
  after Docker returns, so follow it with `moon run … --force`. `CI` outranks both, so no
  workflow-file env var can green a CI run that tested nothing. A container that fails with a
  REACHABLE daemon is a hard failure by default — including `keycloak_e2e`'s 240s startup
  timeout, which used to be a fast local skip — though `PAIGASUS_SKIP_DOCKER=1` still downgrades
  it to a skip, since that hatch is checked before any classification happens. A stray `CI=false` still counts as "CI present" (the
  check is presence-based, not value-based) — clear it with `env -u CI cargo nextest run -p
  paigasus-iam`.
- **The Postgres tests of `paigasus-iam`, `paigasus-agent-host`, `paigasus-egress-proxy` and `paigasus-gateway` share one
  server for each crate in a nextest run** (`paigasus_test_docker::postgres`, feature `postgres`). Each
  test gets its own database, a copy of a migrated template. The key is `NEXTEST_RUN_ID`. `cargo test`,
  or `PAIGASUS_TEST_POSTGRES=own`, gives each test its own container. `pg_stat_activity`, `pg_locks`,
  roles and `ALTER SYSTEM` belong to the whole server: filter those views on `current_database()`. The
  `tests/server_wide_sql.rs` of each crate checks it. A test that changes, stops or pauses the server,
  or that measures time, must start its own (`start_own_migrated_postgres` in IAM,
  `own_migrated_postgres` in the agent host). The server stops itself after 180 s without a client, so
  a `postgres` container with the label `dev.paigasus.test` can outlive a run.
- The gateway also has Docker-backed suites now (SMA-677). It has a `docker_preflight` canary.
  Its Redis test binaries are in the nextest `docker-containers` group. Some of them also start NATS,
  for example `decision_log_redis`, `decision_log_e2e` and `agent_call_lane` (SMA-1044). The Postgres binaries `usage_store_*_pg` of the
  usage store (SMA-1148) are in the same group. Its Moon task
  `paigasus-gateway-rs:test` runs on the `heavy-integration` mutex.
- This repo has **twenty-three** CA-bundle config knobs and they do NOT share semantics (counted from the config
  structs, SMA-972). A twenty-fourth knob must pick a side and say which in its doc. In Rust the `extra_`
  prefix is the marker for ADDS.
  - **Ten ADD to the trust store.** IAM: `authn.extra_ca_bundle_path`. Gateway:
    `upstream.openai.extra_ca_bundle_path` (SMA-558; since SMA-986 it also serves the `openai_compatible` model
    credentials), `upstream.anthropic.extra_ca_bundle_path` (SMA-750), `mcp.extra_ca_bundle_path` (SMA-756),
    `tool_policy.detectors.webhook[].extra_ca_bundle_path` and `tool_policy.detectors.judge.extra_ca_bundle_path`.
    Agent host: `memory.s3.extra_ca_bundle_path` (SMA-829), `outbox.webhook.extra_ca_bundle_path`,
    `outbox.smtp.extra_ca_bundle_path` (SMA-792) and `telemetry.traces.exporters[].extra_ca_bundle_path` (SMA-798,
    the OTLP client in `paigasus-telemetry`).
  - **Thirteen REPLACE it.** IAM: `outbox.publisher.root_ca_bundle`. Gateway: `iam.tls.ca_cert_path`,
    `iam_events.nats.ca_file` (old name `tool_policy.nats.ca_file`), `decision_log.nats.ca_file`,
    `decision_log.export.ca_file` and `agents.call_log.nats.ca_file` (SMA-1044). Agent host: `iam.tls.ca_cert_path`,
    `gateway.ca_file` (SMA-851), `nats.ca_file` and `permissions.decisions.ca_file`. The consoles: the variables
    `PAIGASUS_IAM_GRPC_CA_PATH` (SMA-972), `PAIGASUS_AGENTS_GRPC_CA_PATH` (SMA-1064) and
    `PAIGASUS_GATEWAY_GRPC_CA_PATH` (SMA-1149), each for its own connection only. `NODE_EXTRA_CA_CERTS` of the
    consoles belongs to Node and ADDS.

  reqwest 0.13 (SMA-809) verifies through `rustls-platform-verifier`: `add_root_certificate` calls are ADDED to
  the OS store, there is no compiled-in webpki floor, and on Linux an empty system store with no extra bundle is
  a client BUILD error. The workspace uses reqwest's `rustls` feature. reqwest falls back to
  `aws_lc_rs::default_provider()`, so no code installs a provider (SMA-912, ADR-0029). The SMTP client is the
  exception: it is `lettre` with `rustls` and the `aws-lc-rs` provider, and its root store is the built-in webpki
  set, not the OS store, because this `lettre` version has no platform-verifier feature.
  Anything in an added bundle becomes an **unconstrained** anchor (no `cA` check),
  so it must contain roots only; a self-signed LEAF works too (put its own cert in the bundle) since rustls
  applies no `cA` check to a trust anchor.
- **Never print or chain the error of a PEM or key parse (SMA-972).** The `Display` text of the PEM error in
  `rustls-pki-types` holds the bytes of the bad line, so a damaged key file puts key bytes into the log. Map
  it to an own error with the path and a class, as `adapters/grpc/tls/load.rs` of IAM does. The tests there
  cover that loader only. No gate finds a new one.
- **Standing rule: A task is in A10's scope when its cargo subcommand COMPILES or LINKS and its
  cwd resolves inside `rs/`. The test is "does this file influence the output", not "is it
  strictly required".**
  `rs/.cargo/config.toml` is now an input of every task that runs cargo from `rs/`: all thirteen
  crates' `build`/`build-release`/`test`/`lint`, the three FFI wrapper tasks, and three `repo:*`
  gates that shell out to cargo (`repo:parity-corpus-drift`, `repo:observability-drift`,
  `repo:nats-permissions`). Editing it selects 61 tasks against 3 before — the 52 crate tasks, the
  3 FFI tasks, and 6 `repo:*` gates (those three, plus `repo:actionlint`, `repo:input-liveness`
  and `repo:publish-metadata`, which select on everything). **59 of those declarations are now
  asserted**: 58 by `repo:affected-smoke`'s A10 (`ci/affected-graph/cargo_moon_parity.py`,
  SMA-599, findings key `a10`), and `paigasus-kernel-py:test` by **A5**, not A10 — it is an FFI
  wrapper task, so the `FFI_TASK_INPUTS` splat already demands the file. A10 DOES derive it (as
  `wrapper`, so the verb test passes); what excludes it is the CWD rule — its blob is
  `uv sync --reinstall-package …` with no cd, and its source dir is `py/packages/paigasus-kernel`. A task is in A10's scope when its cargo subcommand COMPILES or LINKS
  (`CONFIG_SENSITIVE_VERBS`, deliberately NOT A8's `LOCK_RESOLVING_VERBS`) AND its cwd resolves
  inside `rs/` — crate tasks and the `repo:*` gates that reach cargo through their own
  `ci/**/run.sh` alike. `repo:deny` and `repo:machete` are out of scope BY VERB, not on the cwd
  half: `deny` is in `LOCK_RESOLVING_VERBS` and IS derived, but is absent from
  `CONFIG_SENSITIVE_VERBS`, so `_cwd_inside_rs` is never called for it; `machete` is absent from
  `LOCK_RESOLVING_VERBS` entirely and is never derived at all. (`repo:machete` also runs
  `cargo machete rs`, a bare path ARGUMENT, not `--manifest-path`.) The `--manifest-path` fact
  belongs to `repo:deny`, and it is still load-bearing for A10's design decision D2 — MEASURED on
  cargo 1.95.0, a malformed `rs/.cargo/config.toml` fails cwd=rs/ at rc 101 but leaves
  cwd=root+`--manifest-path` at rc 0, so `--manifest-path` does not move cargo's config walk and
  a bare `rs`-containing argument must never confer a cwd. A10 reads moon's RESOLVED inputs, so
  its four inherited lines in `.moon/tasks/rust.yml` (`build`/`build-release`/`test`/`lint`) each
  cover thirteen crates — deleting one reds thirteen tasks. A10 ships with an EMPTY allowlist;
  every exclusion is structural. It is deliberately
  NOT on `fmt`: `cargo fmt --check` neither compiles nor links, so rustflags cannot change its result.
  `repo:wasm-getrandom-free` is excluded for the same kind of reason — it runs `cargo tree`, which
  resolves the dependency graph and never applies rustflags. This REVERSES SMA-546's deliberate
  exclusion, which reasoned that CI is Linux and the darwin flags are inert there. Both are true;
  the criterion changed to "does this file influence the output" rather than "is it strictly
  required", because `rustflags` affect every darwin build from `rs/`. Note maturin injects the
  `-undefined dynamic_lookup` args ITSELF (SMA-578), so the py wheel does not NEED the file — it
  is keyed on it anyway, under the same one rule, which is why `REQUIRED_FFI_TASKS` needs no
  carve-out.
- **A10 enforces the cargo-config rule; nothing enforces the GENERAL one.** A10
  (`ci/affected-graph/cargo_moon_parity.py`, SMA-599) closes the `rs/.cargo/config.toml` case
  specifically, including for a gate that reaches cargo only through its own `ci/**/run.sh` —
  that whole class was outside A8 too until SMA-599. It does not close the general problem: A10
  shares `derive_cargo_tasks`'s VERB LIST, `LOCK_RESOLVING_VERBS`, with A8's derivation, so a
  subcommand outside that list (`cargo llvm-cov`, `insta`, `udeps`, `bloat`) yields an empty
  derivation and stays invisible to A10 too (spec L11). **SMA-605** widened what counts as an
  INVOCATION without touching that verb list: `cargo_matches` merges the literal arm with a
  cargo-NAMED variable in command position (`"$CARGO_BIN" build`) and the `CARGO=<path> <tool>`
  env prefix, the latter carrying wrapper semantics — no flag can ever clear it, since the flag
  reaches the tool and not the cargo behind it. SMA-605 also made script-following TRANSITIVE
  over `source`/`.` statements (cycle-guarded, repo-confined, floored by
  `REQUIRED_SOURCED_SCRIPTS`), which is what finally reaches
  `ci/release-parity/ecosystems/*.sh`; bare `ci/**/*.sh` MENTIONS stay unfollowed, measured at
  six prose edges (comments and pin arrays) and zero true positives. Arm 1 reports ZERO rows on
  the corpus and is labelled forward cover in the code; arm 2 reports one, at
  `ci/release-parity/ecosystems/release-plz.sh:156`, waived because it runs against a
  `mktemp -d` fixture outside the repo. What is still true: A4 covers each
  crate's `lint`/`test`/`fmt`, A5 the three derived FFI tasks, and `repo:input-liveness` proves
  DECLARED inputs are live, never that NEEDED ones are declared. A future `repo:*` task can omit
  some OTHER input it reads and nothing reds — check by hand when adding a cargo-invoking gate.
- An **unlocked cargo invocation repairs a truncated `rs/Cargo.lock` in place, mid-run**, and that
  is why five Dependabot PRs (83, 96, 140, 149, 181) merged a truncated lock through a green
  `moon ci`. Measured on PR 181's `72c0ddb52` (176 packages against main's 543, holding 5 of 13
  workspace members): `cargo tree` and `cargo deny` each re-resolved the lock to **548 packages and
  exited 0**, both starting at 06:37:55 — twelve seconds before the first `--locked` task. So
  `paigasus-gateway-rs:lint` and `paigasus-iam-rs:lint` ran `cargo clippy --locked` for real, for
  24s and 72s, against a lock that had already been repaired, and passed. The repaired lock is
  never committed, so `main` keeps the truncated one. Two consequences. A gate that reads the lock
  from the WORKING TREE inside `moon ci` races the repair and is worthless — which is why
  `ci/cargo-lock-integrity/run.sh` is an unconditional **`ci.yml` step placed before the `moon ci`
  step** (pinned by check 8f in `ci/actionlint/run.sh`), not a `repo:*` task. That step runs all
  **three** modes — `--self-test`, `--negative-control`, then the real run, under an explicit
  `set -euo pipefail` — because the bare mode alone is a gate that can lie: with `--locked` deleted
  from `run.sh`'s `cargo metadata` line the command exits **0 and repairs the lock itself**, so the
  gate prints "satisfies every manifest" and becomes the first repairer (MEASURED). Check 8f pins
  both sides — the step's six `ci.yml` lines whole, in order, inside the step's own window, and six
  whole lines inside `run.sh` (`T_CARGO_LOCK_SH_CALL_SITES`), the `cargo metadata --locked` line
  included. It also bans **any `if:` on that step**: a skipped step is a GREEN step, so an `if:`
  switches the guarantee off for every event it excludes, `pull_request` included — which is
  exactly where a Dependabot PR ships a truncated lock. And `cargo deny`
  audits a re-resolved graph whenever the lock does not already satisfy the manifests — not on
  every PR, since cargo rewrites nothing when the lock is consistent, but on exactly the PRs that
  matter. Since SMA-601 every cargo-resolving task passes `--locked`, asserted generically by A8
  (`ci/affected-graph/cargo_moon_parity.py`); the three FFI wrapper tasks cannot, because
  `napi build` exposes no `--locked` and no cargo passthrough, `uv sync` drives maturin with no
  flag path, and `wasm-pack` — which DOES forward `-- --locked` — makes its own unlocked cargo
  call before the forwarded build and repairs the lock there (measured: 176 -> 548 packages,
  exit 0). All three carry `ALLOW_UNLOCKED_CARGO` entries, and A8 demands one for every
  wrapper-matched task even when `--locked` appears elsewhere in its script. A8's
  `LOCK_RESOLVING_VERBS` also lists the verbs that exist to WRITE the lock (`add`, `remove`,
  `generate-lockfile`, `vendor`, `fix`); none is used today, and they are there so a future
  `cargo add` in a Moon task becomes a reviewed `ALLOW_UNLOCKED_CARGO` entry instead of an
  unnoticed repairer. `--locked` proves the lock is
  CONSISTENT with the manifests, not that it is correct: a swapped-but-compatible version or a
  tampered checksum still passes.
- `rs/Cargo.toml`'s `[workspace] members` entries **must be literal crate paths, with no glob**
  (SMA-663). Before SMA-663, the SMA-604 rule allowed at most ONE wildcard level each
  (`crates/libs/*`, not `crates/*/*`). Cargo reads both forms identically — the member set is the
  same 13 crates, measured — but Dependabot's cargo file fetcher cannot expand the two-level form:
  `expand_workspaces` (`cargo/lib/dependabot/cargo/file_fetcher.rb`) lists exactly ONE directory
  level, so for `crates/*/*` it fetches `crates/` and gets `crates/libs`, `crates/services`,
  `crates/bindings`, then drops all three because `File.fnmatch?("crates/*/*", "crates/libs")` is
  false. It finds **zero** members and builds its sandbox from the only in-tree crates still
  reachable — the five declared with `path =` in `[workspace.dependencies]`. Cargo then re-resolves
  that 5-member workspace and rewrites the lock at **176 packages against 543**, which is the
  recurring truncated `rs/Cargo.lock` the entry above describes: SMA-601 gates the SYMPTOM, this is
  the CAUSE. It also reds the job outright — `cargo update -p serde:1.0.228` reports `Locking 0
  packages` there, because serde 1.0.229 needs `serde_core =1.0.229` and `serde_core` is not in the
  `-p` set, so Dependabot raises `Failed to update serde!` and every `cargo in /rs` run from
  2026-08-17 on exited 1 (SMA-604). serde is not special: it is only the first dependency in the
  group that needs a companion package unlocked with it. Nothing else in the repo can see this
  regression — `cargo metadata` is identical either way, and so is every Moon task — so
  `repo:affected-smoke`'s **A9** (`ci/affected-graph/cargo_moon_parity.py`) now asserts it by
  TRANSCRIBING Dependabot's expander rather than restating the rule: it fails if a `members` entry
  resolves to zero members, and separately if any crate directory no entry reaches. Reverting the
  line to `crates/*/*` reds it with 14 rows (MEASURED). Since SMA-663, every entry is a LITERAL
  crate path. So **every new crate** needs its own `members` line. `cargo new` adds it. A9 reds
  if one is missing. A8 and A9 are the two halves of one story: A8 catches a truncated lock once
  it exists, A9 removes the thing that writes one. **No glob at all (SMA-663).** A glob can
  match a dot-directory. `napi build` stages its output in `.<crate>.napi-stage-<random>`
  beside the crate, with no `Cargo.toml`. A concurrent `cargo metadata` then exits 101.
  `repo:affected-smoke`'s **A11** reds on any `*`, `?` or `[` in `members`.
- **The wasm-bindgen family does not move through dependabot (SMA-683).** `js-sys`, `web-sys`
  and `wasm-bindgen-futures` pin `wasm-bindgen` with `=`. Dependabot updates one package at a
  time. `cargo update -p wasm-bindgen` then locks 0 packages (MEASURED, spec M0). Since SMA-680
  the release PR does not move it either.
  **The normal path is `.github/workflows/wasm-lockstep.yml` (SMA-693).** Every Tuesday at
  06:17 UTC it runs the four-package `cargo update -p` on `main`. When the lock changes, it
  regenerates the five artifacts on Linux in a build container, and opens or updates ONE pull
  request on the bot branch `deps/wasm-bindgen-lockstep`. Read the `rs/Cargo.lock` diff of that
  pull request before the merge: nothing enforces this review. Do not push to the bot branch;
  the next run refuses a branch that a person changed. To bring the pull request up to date with
  `main`, run the workflow again. Do not use "Update branch" on it: a merge into the bot branch
  makes the next run refuse. If a run refuses, close the pull request or delete the branch. To
  start a run now: `gh workflow run wasm-lockstep.yml --ref main`. `ci/wasm-lockstep/README.md`
  holds the trust model and the refusal codes.
  Use the manual runbook below only when the workflow cannot help. There are three such cases:
  - The workflow refuses the lock change: a new transitive dependency, a newer `syn`, `R-EDGE` or
    `R-RUN2` (see below).
  - The build fails because the pinned `wasm-pack` does not support the new 0.2.z.
  - The `reqwest` case below.

  Use a normal `feature/sma-NNN-<slug>` PR.

  **`R-EDGE` with no family move (SMA-738).** Three causes are possible:
  - The lock on `main` holds a reference that cargo now writes in another form.
  - The run made a reference that is not in the lock.
  - The run moved a reference to another source only, with the same name and version.

  Run the four-package `cargo update -p` locally and read the edge diff. Check if it only
  re-points edges between versions that are already in the lock. If it does, commit the lock in a
  normal `feature/sma-NNN-<slug>` PR. If it does not, open an issue.

  **`R-RUN2` (SMA-738).** Container run 2 changed `rs/Cargo.lock` after the `lock` step judged
  it. The `stage` step compares the staged lock with the `lock_sha256` output of the `lock` step.
  To find the change:
  - Reproduce run 2 locally in the pinned image, as in M2 (`ci/wasm-lockstep/README.md`).
  - Diff the lock before and after run 2.
  - A benign change is, for example, a lock repair by `wasm-pack`. For a benign change, open an
    issue. Then use the manual runbook below for the bump.
  - If the change is not benign, treat the family release as hostile. Do not merge it.

  Before you start:
  - Put the proto shims on `PATH`.
  - In a fresh worktree, run `proto install` and `pnpm -C ts install`.
  - Check network access (`wasm-pack` downloads `wasm-bindgen-cli`, and the first `generate-wasm`
    run downloads binaryen through proto).
  - Unlock 1Password for commit signing.
  ```bash
  ( cd rs && cargo update -p wasm-bindgen -p js-sys -p web-sys -p wasm-bindgen-futures )
  git diff -- rs/Cargo.lock   # the family entries (seven at M0) plus any new dep, crates.io only, and dependency edges re-pointed between locked versions
  moon run paigasus-kernel-ts:generate-wasm
  moon run paigasus-kernel-ts:test   # the drift gate, before the push
  git add rs/Cargo.lock .prototools rs/crates/bindings/paigasus-wasm/paigasus_wasm*
  git commit -m "build(deps): move wasm-bindgen to <version> and regenerate the wasm glue"
  ```
  Push the branch, then open the PR.
  Read the `git diff` BEFORE `generate-wasm`. That task compiles the new proc-macro and build
  scripts on your machine, where your `gh` token and signing agent are available. ONE host per
  PR regenerates the artifacts. A family bump from the `wasm-lockstep` workflow regenerates on
  Linux inside its build container; a kernel or binding edit regenerates on the author's host.
  So the binary changes host between PRs (SMA-634 F12). `CI` never regenerates; it only
  compares. If the pinned `wasm-pack` does not support the new 0.2.z, bump it in `.prototools`
  in the same PR (the invariant above `wasm-bindgen` in `rs/Cargo.toml`). Record its error text
  here when a bump first shows it. It is not measured.

  `workerd-entry.js` is hand-written. After a wasm-bindgen move, run
  `paigasus-kernel-workerd-smoke-ts:test` and `paigasus-kernel-ts:test`. The lockstep updater's PR
  runs both in CI.

  **The `reqwest` case (INFERRED).** A new `reqwest` can need newer wasm crates. Then a cargo PR
  (usually `cargo-minor-patch`) moves `wasm-bindgen` and fails `committed-wasm.test.ts`. Follow
  these steps in order:
  1. Merge every other open cargo PR.
  2. Let dependabot rebase this PR (its head commit changes), or comment `@dependabot rebase`.
  3. Run `gh pr checkout <N>` (it keeps the `dependabot/*` branch name the pre-push hook needs).
  4. Run `git fetch origin`. Then read `git diff origin/main...HEAD -- rs/Cargo.lock`. Every
     changed entry must have a crates.io source. The wasm family entries must be among the
     changes. A group PR also holds `reqwest` and other bumps. Then
     run `generate-wasm` and the test. Stage the five artifacts and `.prototools`
     with `git add .prototools rs/crates/bindings/paigasus-wasm/paigasus_wasm*`.
     Commit and push.
  5. If the branch goes stale again: run the merge-only `update-branch` call, then `git pull`.
     Run `generate-wasm` again if the merge changed `rs/Cargo.lock`, `.prototools`, the
     kernel, the wasm binding, or the five artifacts.
     Then run the test. If the five artifacts changed, stage, commit and push them as in
     step 4.
  6. For a `Cargo.lock` conflict, do not edit the lock by hand. Comment `@dependabot recreate`.
     Dependabot then writes a new lock on the current `main`. This deletes the glue commit.
     Wait for the new head commit. Then run `gh pr checkout <N> --force` and do step 4 again.
  The merge-only `update-branch` call:
  `gh api -X PUT repos/<owner>/<repo>/pulls/<N>/update-branch -f expected_head_sha=<sha>`.
  Except in step 6, never use `--rebase`, `@dependabot recreate` or `[dependabot skip]`. Each one
  deletes the glue commit.
  A conflict or a merge can let git replace the five files. That breaks the pnpm hard link. Run
  `rm -rf ts/node_modules && pnpm -C ts install` after (ts/CLAUDE.md rule).
  Finish before the next Monday 06:00 UTC dependabot run (INFERRED). A new run can supersede a
  grouped PR.
- **binaryen's `wasm-opt` is pinned in the crate, not in the root `.prototools` (SMA-435).** The
  pin is `rs/crates/bindings/paigasus-wasm/.prototools`, and the plugin is
  `.proto/plugins/binaryen.toml`. proto reads `.prototools` files upwards from the working
  directory. So the bare `proto install` of `ci.yml` at the repository root does not read the pin.
  CI does not download the 111 MB Linux tarball. `ts/packages/paigasus-kernel/scripts/optimize-wasm.mjs`
  runs every `proto` call from the crate directory, runs `wasm-opt -O`, and appends a
  `paigasus.wasm-opt` marker section. `generate-wasm` (the committed binary) and `prebuild.yml`
  (the published binary) call it.
  - To bump binaryen: change the version in the nested `.prototools`, run
    `moon run paigasus-kernel-ts:generate-wasm`, and commit the five artifacts. Check 5 of
    `tests/committed-wasm.test.ts` fails until you do.
  - Never optimize a binary two times. `wasm-opt -O` is deterministic but not idempotent: a second
    run changes the bytes again. The script refuses an input that has the marker or that has no
    `name` section.
  - Never remove `wasm-opt = false` from the `release` or the `profiling` profile in
    `paigasus-wasm/Cargo.toml`. wasm-pack then downloads a binaryen that no file pins. Checks 6
    and 7 fail.
  - The first `proto install wasm-opt` adds `~/.proto/shims/wasm-opt` to the shim-first `PATH` of the
    developer. Outside this crate directory the shim has no configured version. So another wasm-pack
    project on the same host can find this shim instead of its own binaryen.

## Postgres fences

- **A fence locks the lease row first, then checks the expiry in a new statement.** Do not put
  `expires_at > clock_timestamp()` in the statement that waits for the row lock. Postgres READ
  COMMITTED evaluates that `WHERE` before the wait. It evaluates it again only if the other
  transaction changed the row. So a waiter on an unchanged row acts on an expired lease
  (SMA-790 Task 15: heartbeat, first claim and run commit). Use `lock_live_lease` in
  `rs/crates/services/paigasus-agent-host/src/adapters/persistence/lease_store/mod.rs`.

## Container images

- Container images (SMA-500) live behind
  `ci/images/run.sh {build,smoke,all,build-oci,load-oci,rehearse,chisel-self-test,context-check}` and
  `.github/workflows/images.yml`, **not** Moon — a `repo:*` task would have to join `ci.yml`'s
  `T=(…)` array (a `--release` build on every affected PR) or become a `T_EXEMPT` entry.
  The console images (SMA-513) use the same script: `build-console [iam|gateway|agents]` and
  `all-consoles`. The workflow is **not a required check**. So a broken image build makes
  `main` red, not the PR.
- The egress-proxy sidecar (SMA-921) is the fourth service image, but it is **not a release key**:
  `chains.toml` has no row for it. `ci/images/run.sh build egress-proxy` and
  `ci/images/run.sh smoke egress-proxy` take it; `build-oci` refuses it, and the SBOM floor skips
  it. It runs as uid **65533** (`--build-arg RUN_UID=65533`, set for that key only in `build_one`),
  because it refuses the worker uid 65532. `smoke_kind_for_key` routes it to the cargo smoke before
  `kind_for_key`, which must stay unaware of it. The smoke starts the agent-host image to migrate
  the database and mounts the key from a named volume that uid 65533 owns. `assert_uid` takes the
  expected uid. The `images.yml` path filter does not list the sidecar crate: start the workflow by
  hand for a sidecar-only change.
- The Bash tool sandbox (SMA-925) has a root file system image, `images/agent-sandbox/Dockerfile`. It
  is not a service image: no release chain, no SBOM. `ci/images/run.sh build-sandbox-rootfs
  [--target test]`, `export-sandbox-rootfs` and `smoke-sandbox-rootfs` take it. The base digest and
  the snapshot.debian.org date are pinned in the Dockerfile. `smoke agent-host-sandbox` runs two
  rows of the release agent-host image: the shipped profile `ops/seccomp/agent-host-sandbox.json`
  (gauge 1) and the Docker default (gauge 0). The rows need a Linux host. On Docker Desktop for
  macOS the host bind mount of the exported root file system (a `fakeowner` mount) makes row 1 fail at
  the step `check_exec` with `Permission denied`. The same rows pass with the root file system in
  a Docker volume. `console-selftest.sh` W1 must list `agent-host-sandbox` as a cargo key.
- The `pull_request` filter of `images.yml` lists the image build inputs. For `rs/` these are
  `rs/Dockerfile`, `rs/docker/**` (the chisel dpkg status generator, its self-test and its
  fixtures, SMA-665), `rs/Cargo.{lock,toml}`, `rs/rust-toolchain.toml` and `rs/.dockerignore`. For
  `ts/` these are `ts/Dockerfile`, `ts/.dockerignore`, `ts/pnpm-lock.yaml`,
  `ts/pnpm-workspace.yaml`, `ts/package.json`, `ts/.npmrc`, `ts/apps/*/lib/config.ts`,
  `ts/apps/*/next.config.ts`, `ts/apps/*/package.json`,
  and `ts/packages/paigasus-kernel/package.json`. It also lists five smoke-runtime entries
  (SMA-675, the second clause of RUNBOOK-containers.md section 1):
  `ts/packages/paigasus-auth/src/core/session.ts`, `ts/apps/*/app/*console*/layout.tsx`,
  `ts/apps/iam-console/app/*console*/orgs/page.tsx`,
  `ts/apps/gateway-console/app/*console*/overview/page.tsx` and
  `ts/apps/agents-console/app/*console*/overview/page.tsx`. It also lists `ci/images/**`, the
  workflow, `.prototools`, `.proto/plugins/crane.toml` and `.proto/plugins/syft.toml`. A PR that changes one of these
  runs the workflow automatically. The rule for a `ts/` entry is in RUNBOOK-containers.md section 1.
  A file that is already a Moon task `input` stays off this filter, even if `ts/Dockerfile` reads
  it too, because a bad edit there already reds the ordinary `moon ci` build — this is why the
  five committed wasm artifacts, `paigasus-wasm/package.json`,
  `paigasus-node-bindings/package.json` and the napi crate's `index.js`/`index.d.ts` are absent.
  The two hand-written files `workerd-entry.js` and `workerd-entry.d.ts` are absent too (SMA-432).
  The two napi glue files are `paigasus-kernel-ts:test` inputs since SMA-667, and
  `tests/committed-napi-glue.test.ts` holds them to the generator.
  `@paigasus/next-config` is off the filter too (SMA-671): it is a Moon input, the unit tests and
  `standalone-runtime.test.ts` pin the base paths, and `chart.yml` is the second control.
- The filter does not list `rs/**` or `ts/**`. A PR that changes `rs/**` or `ts/**` but no
  listed input can still break an image build. Start the workflow manually for such a PR with
  `workflow_dispatch`. (`gh workflow run images.yml --ref <branch>` returns 404 until `images.yml`
  is on `main`.)
- Staged-tree parity of the console images gates in `images.yml` only (SMA-671). The job makes a
  host build of the three consoles on each leg and sets `CONSOLE_PARITY_REQUIRED: '1'` on its two
  console smoke steps; unset means "not required", so `release.yml` needs no host build. It gates
  amd64 on a filtered PR and both legs on `main`. A PR that changes only `ts/apps/*/moon.yml` does
  not run it, so a `moon.yml`-side staging drift shows first on `main`. Row W1 of
  `ci/images/console-selftest.sh` pins the two `env` lines and the step order.
- The runtime base is a `chisel cut` of Ubuntu 24.04 into `FROM scratch`. Four traps, all
  measured: `libgcc-s1_libs` is REQUIRED (Rust panic unwinding links `libgcc_s.so.1`) and its
  absence fails at container START, not build; `ca-certificates_data` is the right variant
  (`-with-certs` adds ~120 PEMs nothing reads); there is **no `/etc/passwd`**, so `USER` must be
  numeric; and `chisel cut --root DIR` does not create `DIR`. `/etc/nsswitch.conf` is also absent
  and that is FINE — glibc falls back to a compiled-in `files dns` default and the NSS modules
  ship in `libc6_libs`. The smoke suite pins this by reaching Postgres at a CONTAINER
  HOSTNAME rather than an IP literal; public-name resolution was verified once by hand during
  design and is NOT covered continuously.
- `FROM rust:X.Y.Z` does **not** pin the compiler: `rust-toolchain.toml` is inside the build
  context and rustup honours it over the image, so a channel bump silently changes the compiler
  behind a pinned-looking `FROM`. `rs/Dockerfile` sets `RUSTUP_TOOLCHAIN` and
  `ci/images/run.sh` asserts the two agree. The related invariant — builder glibc ≤ runtime
  glibc (bookworm 2.36 ≤ noble 2.39) — is also asserted there; inverting it fails at container
  start with `GLIBC_2.4x not found`.
- Exec-form `ENTRYPOINT`/`HEALTHCHECK` do **not** expand `ARG`/`ENV`, which is why one
  parameterized `rs/Dockerfile` installs both binaries to the fixed path
  `/usr/local/bin/paigasus-service`. Service identity comes from `paigasus_logging::init`, not
  `argv[0]`.
- `rs/Dockerfile` builds the services with **`cargo auditable`**, which is what makes the image
  SBOM list the Rust crates. MEASURED (SMA-658, 2026-09-20): a plain `cargo build` gives `cargo=0`.
  The OS-package half comes from SMA-665. syft 1.52.0 reads Debian packages only from
  `/var/lib/dpkg/status`, `/var/lib/dpkg/status.d/*` or `.deb` files, and it cannot read the
  chisel manifest. So the cut adds the `base-files_chisel` slice (it writes
  `/var/lib/chisel/manifest.wall`, which stays in the image), and `rs/docker/chisel-dpkg-status.sh`
  turns that manifest into `status.d` data: one stanza and one `.md5sums` file for each package.
  The `.md5sums` files are NOT optional. MEASURED (SMA-665 M2): without them, syft also lists
  `libgcc_s.so.1` as a package `gcc-14` with a `pkg:deb` purl and no arch, and the cargo SBOM floor
  fails. That floor compares the SBOM's `pkg:deb` entries with `chisel-manifest-<key>-<arch>.txt`
  of the same build. A syft bump that adds a chisel cataloger (anchore/syft#5091) reds that floor
  ON PURPOSE, because each package then appears twice: remove the generator in the same PR
  (SMA-665 D6).
- The generator self-test is the `chisel-dpkg-status-test` stage of `rs/Dockerfile`.
  `ci/images/run.sh chisel-self-test` builds it with `--target`, through `build_rs_with_retry`.
  That helper makes up to three attempts (two retries) when a `rootfs` step fails (SMA-875), as do
  `build` and `build-oci`. Keep it ABOVE the final `FROM scratch`: a build with no `--target` builds
  the last stage, and `assert_pins` reads the last `FROM` as the final stage. Its fixtures are in
  `rs/docker/fixtures/`, because the build context is `rs/`. The generator runs under dash: no pipe,
  no bash syntax.
