# SMA-875 image build retry — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An `rs/Dockerfile` build retries (up to 3 attempts) only when a step of the `rootfs` stage failed, and each network call in that stage has its own retries and a time limit.

**Architecture:** Part A edits the `rootfs` `RUN` of `rs/Dockerfile`. Part B adds two functions to `ci/images/run.sh` (`rootfs_step_failed`, `build_rs_with_retry`) and routes `build_one`, `build_oci_service` and a new `chisel_self_test` through them. A new workflow-only self-test script (`ci/images/build-retry-selftest.sh`) proves the helper against real raw BuildKit logs and pins the call sites.

**Tech Stack:** bash (3.2 and 5 compatible), Docker BuildKit / buildx, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-11-29-sma-875-image-build-retry-design.md` (approved 2026-11-29). Read it before each task; section letters (A–D) and row numbers (1–9) below refer to it.

## Global Constraints

- Retry only when the log holds a failed `rootfs` step; every other failure returns after attempt 1.
- `RS_BUILD_ATTEMPTS=3`, `RS_BUILD_PAUSES=(30 60)`; no environment variable overrides them.
- Capture form, exactly: `rc=0; docker buildx build --progress=plain "$@" 2>&1 | tee "$log" || rc=$?`. Banned: `…; rc=$?`, `if …; then …; fi; rc=$?`, `… || true; rc=${PIPESTATUS[0]}`.
- Classifier anchored at line start, form `^ > \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] `; "at least one block" rule. Do not loosen the anchor to make a fixture pass.
- Warning text: `::warning::rs image build attempt X of 3 failed in the rootfs stage: <matched line>; retrying in N s`.
- Dockerfile limits: `timeout 180` on both `apt-get` calls and on `chisel cut`; apt `-o Acquire::Retries=3 -o Acquire::http::Timeout=20`; curl `-sSLf --connect-timeout 15 --max-time 120 --retry 5 --retry-all-errors --retry-max-time 150`.
- Gate-script rules: bash 3.2 compatible (no `mapfile`, `declare -A`, `local -n`, `${v,,}`), no here-string, no pipe into an early-exit reader (`grep -q`, `head`, `grep -m`, `awk … exit`). `PROTO_REPORTER=text` at the top of the new script.
- SPDX header `# SPDX-License-Identifier: Apache-2.0` on every new script. New script mode 100755.
- Fixture files: UTF-8, no directory named `build/`, no file named `chisel-manifest-*.txt`, no `uv`, `pip` or `.venv` tokens (A14).
- Self-test output: every captured line prefixed `    | `; exit 1 on a FAIL row, 2 on a loader error.
- Commits: conventional, scope `ci` (Dockerfile commit may use `rs`), end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`, never `--amend` a commit you did not make in this task.
- PATH for tools: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` on its own line, not in a command that also runs `git`.
- Never install host software (`brew install` etc.). Use Docker for anything missing.

## Review Focus

1. A raw log that holds successful `#N [rootfs …]` vertex lines and a failed builder step must NOT retry (F-builder; row 2 and the "matches any rootfs text" mutation).
2. The helper under `set -euo pipefail` (the production shape) must still retry; a helper that is right only with errexit off is wrong (every behaviour row runs in the production shape).
3. After a failed last attempt the helper returns the docker status (17 in the stub), never 0 or 1 (rows 4, 5 and the `return 1` mutation).
4. The log of a retried build holds only the last attempt, so `extract_chisel_manifest` sees one cut (row 1 compares the log to F-ok byte for byte).
5. A future edit that puts a direct `docker buildx build … | tee` back in `build_one` or `build_oci_service` must red the self-test (row 8 and its delete mutations).

---

### Task 1: Dockerfile network limits (spec A)

**Files:**
- Modify: `rs/Dockerfile:52-88` (the `rootfs` `RUN` and its comments)
- Modify: `rs/CLAUDE.md` (only the "Container images" lines that describe this `RUN`, if any)

**Interfaces:**
- Produces: a `rootfs` `RUN` whose network calls carry the Global Constraints limits. Task 2's fixtures are made from this Dockerfile.

- [ ] **Step 1: Confirm the curl version in the stage**

Run: `docker run --rm ubuntu:24.04@sha256:73b999393d07f2bf65a40373778a44dc9a6d54ad7718d29247d8ff9413c4d6a8 sh -c 'apt-get update >/dev/null && apt-get install -y --no-install-recommends curl >/dev/null && curl --version | sed -n 1p'`
Expected: `curl 8.x` (7.71 or later). If older, stop and report: `--retry-all-errors` is not available.

- [ ] **Step 2: Edit the `RUN`**

Apply the three limits from Global Constraints. Keep `set -eux`, the arch `case`, the sha384 check, the `>/tmp/cut.log 2>&1 || { cat /tmp/cut.log; exit 1; }` shape and the final `cat /tmp/cut.log` unchanged. Add one comment paragraph above the `RUN` (SMA-875): why each limit exists, that `chisel cut` has no retry option, and that `ci/images/run.sh build_rs_with_retry` retries the whole build when a `rootfs` step fails. Update the comment at Dockerfile:87-88 to name `ci/images/run.sh chisel-self-test` instead of the raw `images.yml` build.

- [ ] **Step 3: Prove the pins and a real build**

`assert_pins` greps the Dockerfile, among others for `chisel cut --release ubuntu-X.Y` (run.sh:128 onward). Read its greps first: a `timeout 180` prefix in front of `chisel cut` must still match each one. If a grep is anchored so that the prefix breaks it, keep the `chisel cut --release …` text on a line of its own that the grep matches; do not loosen the grep.
Run: `/bin/bash -c 'set -euo pipefail; ROOT="$PWD"; eval "$(awk "/^assert_pins\\(\\) \\{/,/^}/" ci/images/run.sh)"; assert_pins; echo PINS-OK'`
Expected: `PINS-OK` and no `::error::` line. (If `assert_pins` reads a global other than `ROOT`, set it in the same way and name it in the commit body.)
Run: `docker buildx build --progress=plain --no-cache-filter=rootfs --target chisel-dpkg-status-test -f rs/Dockerfile rs/`
Expected: exit 0, and the log shows the `timeout 180 apt-get …` and `curl … --retry-all-errors …` commands.

- [ ] **Step 4: Prove a stalled call fails**

Run the same build with `--add-host archive.ubuntu.com:10.255.255.1 --add-host security.ubuntu.com:10.255.255.1 --add-host ports.ubuntu.com:10.255.255.1` (a black-hole address, so connects stall).
Expected: the build fails in a `[rootfs …]` step within about 4 min, not later. Record the elapsed time for the PR body.

- [ ] **Step 5: Commit**

```bash
git add rs/Dockerfile rs/CLAUDE.md
git commit -m "fix(rs): bound and retry the network calls of the rootfs stage (SMA-875)"
```

### Task 2: The retry helper and its behaviour rows (spec B helpers, D rows 1–7, row 9 helper mutations)

**Files:**
- Create: `ci/images/fixtures/build-retry/F-rootfs.log`, `F-builder.log`, `F-dpkgtest.log`, `F-two.log`, `F-ok.log`
- Create: `ci/images/build-retry-selftest.sh` (mode 100755)
- Modify: `ci/images/run.sh` (constants near the other top-level constants; the two functions next to `extract_chisel_manifest`)

**Interfaces:**
- Consumes: Task 1's Dockerfile.
- Produces:
  - `RS_BUILD_ATTEMPTS=3` and `RS_BUILD_PAUSES=(30 60)`, each on its own top-level line in `run.sh`, exactly that text.
  - `rootfs_step_failed <log>` → exit 0 (a failed `rootfs` step is in the log) or 1.
  - `build_rs_with_retry <log> <buildx args…>` → returns 0, or the docker status of the last attempt. It adds `--progress=plain`, so callers must not pass it twice (remove it from callers in Task 3).
  - In the self-test: `extract_fn`, `count_line`, `drop_line`, `pin_rows`, `say_pass`, `say_fail`, `infra`, `run_retry <row> <outcomes> <want_rc> <want_calls> <want_sleeps>`, and `$T` (temp dir). Task 3 adds rows that use them.

- [ ] **Step 1: Make the five fixtures from real local builds**

Each is the raw `2>&1 | tee` output of a `docker buildx build --progress=plain …` run on this branch, no Actions prefix. Use `--no-cache-filter=rootfs` so the rootfs vertices run, not `CACHED`.
- F-rootfs: target `chisel-dpkg-status-test`, with `--add-host archive.ubuntu.com:0.0.0.0 --add-host security.ubuntu.com:0.0.0.0 --add-host ports.ubuntu.com:0.0.0.0` (fast refusal).
- F-builder: default target, `--no-cache-filter=rootfs --build-arg BIN=no-such-crate`. The `rootfs` vertices must run to `DONE` before the builder fails (the builder first compiles `cargo-auditable`, so this is the normal order). If the log shows a `rootfs` vertex as `CANCELED`, run it again; do not edit the log. Confirm: `grep -c '^#[0-9]* \[rootfs ' F-builder.log` prints more than 0, and `grep -c '^ > \[rootfs ' F-builder.log` prints 0.
- F-dpkgtest: target `chisel-dpkg-status-test` after a LOCAL, uncommitted edit that makes `rs/docker/chisel-dpkg-status-test.sh` `exit 1` at its top; revert the edit with `git checkout -- rs/docker/chisel-dpkg-status-test.sh` right after (it is not under test in this task).
- F-ok: target `chisel-dpkg-status-test`, no flags beyond the above.
- F-two: F-builder's summary block plus F-rootfs's summary block joined by hand into one log; its first line is a `# F-two: made by hand from F-builder and F-rootfs (SMA-875)` comment.
Check A14 and encoding: `file ci/images/fixtures/build-retry/*` shows text, and `grep -lwE 'uv|pip|\.venv' ci/images/fixtures/build-retry/*` prints nothing. If a log holds such a token, replace that word with `x` and note it in the fixture's first line.

- [ ] **Step 2: Write the self-test with rows 1–7 and the helper mutations (red first)**

Header and loader as in `ci/images/console-selftest.sh:1-30, 112-128` (`set -euo pipefail`, `export PROTO_REPORTER=text`, `HERE`, `REPO`, `RUN_SH`, `T="$(mktemp -d)"` with an EXIT trap, `FUNCS="rootfs_step_failed build_rs_with_retry"`). Copy the constants with `grep -E '^RS_BUILD_(ATTEMPTS|PAUSES)=' "$RUN_SH" > "$T/consts.sh"`; source it; `infra` when it holds not exactly 2 lines.

Stubs on a `$T/bin` PATH dir (files, not functions):
- `docker`: reads the next line of `$T/outcomes` (state file `$T/calls` counts calls), `cat`s `$REPO/ci/images/fixtures/build-retry/<name>.log`, exits 0 for `F-ok` and 17 otherwise. It also appends its argv to `$T/argv`.
- `sleep`: appends `$1` to `$T/sleeps`, exits 0.

`run_retry <row> "<F-a F-b …>" <want_rc> <want_calls> "<want_sleeps>"`: writes the outcomes, resets state, then
`set +e; ( PATH="$T/bin:$PATH"; set -euo pipefail; build_rs_with_retry "$T/$row.log" -f x . ) >"$T/$row.out" 2>&1; rc=$?; set -e`
and asserts rc, calls, the sleeps list (space-joined) and that `$T/argv` holds `--progress=plain` once per call.

Rows (spec D):
- R1 `run_retry R1 "F-rootfs F-ok" 0 2 "30"` plus `cmp "$T/R1.log" F-ok.log`, plus `$T/R1.out` holds `attempt 1 of 3 failed in the rootfs stage`.
- R2 `run_retry R2 "F-builder" 17 1 ""`.
- R3 `run_retry R3 "F-dpkgtest" 17 1 ""`.
- R4 `run_retry R4 "F-rootfs F-rootfs F-rootfs" 17 3 "30 60"`.
- R5 `run_retry R5 "F-rootfs F-builder" 17 2 "30"`.
- R6 `rootfs_step_failed` exit 0 for F-rootfs, F-two; exit 1 for F-builder, F-dpkgtest, F-ok (five sub-rows R6a–R6e).
- R7 the sourced constants: `RS_BUILD_ATTEMPTS` = 3, `${RS_BUILD_PAUSES[*]}` = `30 60`.

Helper mutations (row 9, inside the script, each a `sed` of the copied `$T/fn-*.sh` into `$T/mut-*.sh`, sourced in a subshell, with a "mutation did not apply" FAIL when `cmp` finds no change):
- M1 the classifier regex loses its `^ > ` anchor → R2 and R6c must red.
- M2 the loop never retries (the retry condition replaced by `false`) → R1 and R4 must red.
- M3 the loop retries everything (the `rootfs_step_failed` call replaced by `true`) → R2 must red.
- M4 `return "$rc"` replaced by `return 1` → R2 and R4 must red.
Each mutation row passes when its target rows FAIL under the mutation.

Run: `/bin/bash ci/images/build-retry-selftest.sh; echo rc=$?`
Expected: `infra` exit 2 with "no 'rootfs_step_failed() {' line" (the functions do not exist yet).

- [ ] **Step 3: Add the constants and the two functions to `run.sh`**

As specified in spec B and Global Constraints. `build_rs_with_retry`: `local log="$1"; shift`; attempt counter from 1 to `RS_BUILD_ATTEMPTS`; truncate with `: > "$log"`; the exact capture form; on rc 0 the format-change warning when no line matches `^#[0-9]+ \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] `, then `return 0`; the matched summary line for the warning comes from `grep -E … "$log" | sed -n 1p`. This pipe is allowed: `sed -n 1p` reads all of its input, so it is not an early-exit reader (ci/CLAUDE.md names it as the safe form). The pause is `${RS_BUILD_PAUSES[attempt-1]}`. `rootfs_step_failed`: one `grep -E` with the anchored pattern on the file, its status is the function's status (no pipe).

- [ ] **Step 4: Run the self-test under both bash versions**

Run: `/bin/bash ci/images/build-retry-selftest.sh; echo rc=$?` and `/opt/homebrew/bin/bash ci/images/build-retry-selftest.sh; echo rc=$?`
Expected: every row PASS, `rc=0`, under both. (If Homebrew bash hangs at 0% CPU, it is the 512-byte-pipe host state of root CLAUDE.md; run it in `docker run --rm -v "$PWD":/w -w /w bash:5 bash ci/images/build-retry-selftest.sh` instead and say so.)

- [ ] **Step 5: Commit**

```bash
git add ci/images/run.sh ci/images/build-retry-selftest.sh ci/images/fixtures/build-retry
git commit -m "feat(ci): retry an rs image build when the rootfs stage fails (SMA-875)"
```

### Task 3: Route every rs build through the helper, and pin the call sites (spec B callers, C, D row 8, row 9 call-site mutations)

**Files:**
- Modify: `ci/images/run.sh` — `build_one` (~535-582), `build_oci_service` (~682-715), new `chisel_self_test`, the dispatcher `case`, `USAGE` (~2697), the usage header (lines 11-20)
- Modify: `.github/workflows/images.yml:143-148` and a new step before it
- Modify: `ci/images/build-retry-selftest.sh` (row 8 and its mutations)
- Modify: `rs/CLAUDE.md` ("Container images" subcommand list and the comment that names the images.yml build, ~424-425)

**Interfaces:**
- Consumes: `build_rs_with_retry`, `pin_rows`, `count_line`, `extract_fn` from Task 2.
- Produces: `chisel_self_test` (no args) and the `chisel-self-test` subcommand.

- [ ] **Step 1: Write row 8 (red first)**

Add `build_one build_oci_service chisel_self_test` to the self-test's pin set (extract each with `extract_fn`; these are NOT sourced — add a second list `PIN_FUNCS` so the loader does not source functions that need globals). Rows with `pin_rows` (whole line, each gets its `-mut` row automatically):
- P1 in `fn-build_one.sh`: `build_rs_with_retry "$build_log" \`
- P2 in `fn-build_oci_service.sh`: `build_rs_with_retry "$build_log" \`
- P3 in `fn-chisel_self_test.sh`: `build_rs_with_retry "$build_log" \`
- P4 `count_line` of `docker buildx build \` is 0 in `fn-build_one.sh` and in `fn-build_oci_service.sh`.
- P5 `.github/workflows/images.yml` holds exactly one line `run: ci/images/run.sh chisel-self-test` (leading blanks allowed) and no line holding `--target chisel-dpkg-status-test`.
- P6 `.github/workflows/images.yml` holds exactly one line `run: ci/images/build-retry-selftest.sh`, and it comes before the line of P5 (compare `awk` line numbers).
If the exact continuation form differs (for example the call fits one line), pin the real line; it must still be a whole line that names `build_rs_with_retry "$build_log"`.

Run: `/bin/bash ci/images/build-retry-selftest.sh; echo rc=$?`
Expected: loader exit 2 for `chisel_self_test`, or P1–P6 FAIL. rc ≠ 0.

- [ ] **Step 2: Change the callers**

`build_one` and `build_oci_service`: replace `docker buildx build \ … "$ROOT/rs" 2>&1 | tee "$build_log"` with `build_rs_with_retry "$build_log" \` followed by the same flag lines minus `--progress=plain`, ending in `"$ROOT/rs"`. Keep both RETURN traps and the comments; add one sentence to each comment naming SMA-875 and the helper. `chisel_self_test`: a `mktemp` log as in `build_oci_service` (same self-disarming RETURN trap), `echo "== chisel dpkg status self-test =="`, then `build_rs_with_retry "$build_log" \` with `--no-cache-filter=chisel-dpkg-status-test --target chisel-dpkg-status-test -f "$ROOT/rs/Dockerfile" "$ROOT/rs"`. Dispatcher arm: `chisel-self-test) chisel_self_test ;;`, placed before `build-console`. Add it to `USAGE` and to the header, in the same order as the case block.

`images.yml`: the self-test step becomes `run: ci/images/run.sh chisel-self-test`, comment updated (SMA-875: the helper retries a `rootfs` failure). New step directly before it, `name: Build retry self-test`, `run: ci/images/build-retry-selftest.sh`, with a two-line comment naming SMA-875. Block-style YAML only.

`rs/CLAUDE.md`: add `chisel-self-test` to the subcommand list; fix the line that names the raw images.yml build.

- [ ] **Step 3: Run the self-test and the real subcommand**

Run: `/bin/bash ci/images/build-retry-selftest.sh; echo rc=$?`
Expected: every row PASS including P1–P6 and their `-mut` rows; rc=0.
Run: `bash ci/images/run.sh chisel-self-test; echo rc=$?`
Expected: rc=0 and the dpkg-status test output.
Run (end-to-end retry with real Docker; the subcommand takes no extra flags, so call the helper directly): `bash -c 'set -euo pipefail; source <(sed -n "/^RS_BUILD_ATTEMPTS=/p;/^RS_BUILD_PAUSES=/p" ci/images/run.sh); source <(awk "/^rootfs_step_failed\\(\\) \\{/,/^}/;/^build_rs_with_retry\\(\\) \\{/,/^}/" ci/images/run.sh); live_log="$(mktemp "${TMPDIR:-/tmp}/paigasus-live.XXXXXX")"; build_rs_with_retry "$live_log" --no-cache-filter=rootfs --add-host archive.ubuntu.com:0.0.0.0 --add-host security.ubuntu.com:0.0.0.0 --add-host ports.ubuntu.com:0.0.0.0 --target chisel-dpkg-status-test -f rs/Dockerfile rs/'; echo rc=$?`
Expected: two `::warning::… attempt 1 of 3 …` / `attempt 2 of 3` lines, 30 s and 60 s pauses, then a non-zero rc equal to the buildx exit status. Record the output for the PR body.

- [ ] **Step 4: Commit**

```bash
git add ci/images/run.sh ci/images/build-retry-selftest.sh .github/workflows/images.yml rs/CLAUDE.md
git commit -m "feat(ci): route every rs image build through the rootfs retry (SMA-875)"
```

### Task 4: Repo gates

**Files:**
- Modify: only what a gate below asks for (for example an allowlist entry), with the reason in the commit body.

- [ ] **Step 1: Run the gates this change can reach**

Run each and record the result:
- `/opt/homebrew/bin/bash ci/actionlint/run.sh` — first read its pipe-capacity preflight line; if it reports a small pipe (rc 2, "512 bytes"), run it in Linux Docker per the memory note (`docker run` with the repo mounted) and say so.
- `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"` then `moon run repo:input-liveness repo:affected-smoke` (affected-smoke needs system bash 3.2; if moon picks Homebrew bash and hangs, follow the "affected-smoke hang" memory: a bash-only shim dir).
- `/bin/bash ci/images/build-retry-selftest.sh` and `/bin/bash ci/images/console-selftest.sh` (the latter must stay green: it reads `run.sh` too).
- `shellcheck`-equivalent: `repo:actionlint` covers the workflow `run:` lines; for the new script run the pinned shellcheck: `bash ci/python-env/run.sh run py shellcheck ci/images/build-retry-selftest.sh` (if the wrapper has no such operation, skip and say so).
Expected: all green. A red gate: diagnose with systematic-debugging; do not loosen a check.

- [ ] **Step 2: Commit any gate fix**

```bash
git add <files the gate named>
git commit -m "ci(ci): <what the gate needed> (SMA-875)"
```
