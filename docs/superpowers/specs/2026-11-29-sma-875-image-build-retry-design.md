# SMA-875 — retry the `rs/Dockerfile` image build when the `rootfs` stage fails

Linear: SMA-875. Size: a small change (short design). Revised after the adversarial challenge
(see "Challenge changelog" at the end).

## Intent

The image jobs show red when the Ubuntu archive or GitHub does not respond for a short time. The
PR has no defect, but a person must re-run the job. On PR 541 (2026-11-29) this happened three
times. The goal: a short outage of a network call in the `rootfs` stage gives no red check. A
real build defect still gives a red check. A defect outside the `rootfs` stage gives a red check
after one attempt, as today.

## Goals

- G1. Each network call in the `rootfs` stage (`apt-get update`, `apt-get install`, `curl`,
  `chisel cut`) retries on its own where the tool can, and has an upper time limit. So a stalled
  call fails, and does not run until the job timeout.
- G2. Every build of `rs/Dockerfile` through `ci/images/run.sh` retries the whole build up to 2
  more times, but only when the log shows a failed BuildKit step of the `rootfs` stage. This
  includes local runs (`run.sh build`, `ci/kind/run.sh images`): a retry does no harm there.
- G3. A failure with no failed `rootfs` step (the Rust builder, the `chisel-dpkg-status-test`
  stage, the final stage) stops after the first attempt, as today.
- G4. After the last attempt, the helper returns the exit status of the build, unchanged.
- G5. `extract_chisel_manifest` reads the log of the last (successful) attempt only.

## Non-goals

- A BuildKit cache for the `rootfs` stage (option C of the issue). It needs its own design.
- Retries for `ts/Dockerfile` (the console images). That file has no `rootfs` stage.
- Retries for the network calls of the builder stage: crates.io for `cargo install` and the build,
  the Dogwood git dependency (Dockerfile:36-45), the `rust:` base-image pull, and the
  `# syntax=docker/dockerfile:1` frontend pull. These stay as today (see Known residual).
- A count of retries in `$GITHUB_STEP_SUMMARY`. The `::warning::` annotation is enough for now.

## Anti-goals

- A loop that retries every failure. A Rust compile error must not take 3 times as long to show.
- A loop that hides a failure: the step must never end green after a failed last attempt.
- A manifest that holds `Fetching pool/...` lines from two attempts.

## Approaches (considered; Sven picked 1 on 2026-11-29)

1. **One helper in `ci/images/run.sh` (picked).** A function runs the `rs/Dockerfile` build, with a
   new log for each attempt, and classifies a failure from the log. `build_one`,
   `build_oci_service` and a new `chisel-self-test` subcommand call it. All callers get it:
   `images.yml`, `images-rehearsal.yml`, `release.yml`, and kind through `ci/kind/run.sh images`.
2. A separate wrapper script around each workflow step. Rejected: it retries the whole step, smoke
   tests included, and it cannot give each attempt its own log, because `run.sh` owns the `tee`.
3. A third-party retry action in the workflows. Rejected: a new pinned action, the same problems
   as 2, and the kind job (a script) does not get it.

Retry trigger (Sven picked on 2026-11-29): only a failure in the `rootfs` stage. "Any failure" was
rejected because a real Rust defect would then take about 3 times as long to show red. The rule
applies to the whole stage, literally: a deterministic failure in it (see Known residual) is also
retried.

## Design

### A. `rs/Dockerfile`, `rootfs` stage

- `apt-get update` and `apt-get install`: `timeout 180 apt-get -o Acquire::Retries=3
  -o Acquire::http::Timeout=20 …`. The `timeout` (coreutils, in `ubuntu:24.04`) is the hard upper
  limit; apt's own retries cover a short outage inside it.
- `curl`: `-sSLf --connect-timeout 15 --max-time 120 --retry 5 --retry-all-errors
  --retry-max-time 150`. (`--retry-all-errors` needs curl 7.71 or later; `ubuntu:24.04` ships 8.5.
  The builder confirms the curl version in the stage before relying on the flag.)
- `chisel cut`: `timeout 180 chisel cut …`. chisel has no retry option; part B covers it.
- A `timeout` exit (124) is a failed `RUN`, so BuildKit reports a failed `rootfs` step and part B
  retries it.
- Update the comment above the `RUN` to say why the options exist (SMA-875), and the comment at
  Dockerfile:87-88 that names the `images.yml` build.
- `assert_pins` in `ci/images/run.sh` reads this file. The builder confirms that it still passes.

### B. `ci/images/run.sh`

- Constants at top level: `RS_BUILD_ATTEMPTS=3`, `RS_BUILD_PAUSES=(30 60)` (the pause before
  attempt 2 and before attempt 3). No environment variable overrides them.
- `rootfs_step_failed <log>`: exit 0 when at least one line of the log matches the BuildKit error
  summary header of a `rootfs` step, otherwise exit 1. Other summary blocks in the same log do not
  matter ("at least one", not "the first" or "the only"). The pattern is anchored at line start,
  for example `^ > \[(linux/[^ ]+ )?rootfs [0-9]+/[0-9]+\] `. The builder takes the exact form from
  a real raw log (see D) and does not loosen the anchor to make a fixture pass. A vertex progress
  line (`#12 [rootfs 2/4] RUN …`) and the final stage's `COPY --from=rootfs` must not match.
- `build_rs_with_retry <log> <docker buildx build args…>`: it adds `--progress=plain` itself. For
  each attempt: truncate `<log>`, then run exactly
  `rc=0; docker buildx build --progress=plain "$@" 2>&1 | tee "$log" || rc=$?`. Forms that are
  banned, because they lose the status or stop on errexit: `…; rc=$?`, `if … ; then …; fi; rc=$?`,
  and `… || true; rc=${PIPESTATUS[0]}`. On rc 0: if the log holds no `#N [rootfs N/M]` vertex line,
  print a `::warning::` that the log format may have changed (the retry then cannot see a failure);
  return 0. On a failure: if `rootfs_step_failed` is true and attempts remain, print
  `::warning::rs image build attempt X of 3 failed in the rootfs stage: <matched line>; retrying in
  N s`, `sleep N`, and loop. Otherwise return `rc`.
- `build_one` and `build_oci_service` call `build_rs_with_retry "$build_log" <their flags>` in place
  of their direct `docker buildx build … | tee`. They keep every other flag as today. Their RETURN
  traps stay as they are: a called function does not fire its caller's RETURN trap.
- `chisel_self_test`: a new function, called from a new `chisel-self-test` case arm. It makes a
  `mktemp` log and uses the self-disarming RETURN trap of `build_oci_service`. It calls
  `build_rs_with_retry` with the flags of `images.yml:148` today
  (`--no-cache-filter=chisel-dpkg-status-test --target chisel-dpkg-status-test -f rs/Dockerfile`,
  context `rs/`, `$ROOT`-anchored).
- Add the subcommand to `USAGE` and to the usage header of `run.sh`, and to the subcommand list in
  the "Container images" section of `rs/CLAUDE.md`.
- The code follows this repo's gate-script rules: no early-exit reader after a pipe (check 13 of
  `repo:actionlint`), no here-string, bash 3.2 compatible.

### C. `.github/workflows/images.yml`

- The step "Chisel dpkg status generator self-test" runs `ci/images/run.sh chisel-self-test`.
  Update its comment (images.yml:144-146).
- A new step runs `ci/images/build-retry-selftest.sh`, before the first build step.

### D. Self-test: `ci/images/build-retry-selftest.sh` (mode 100755, SPDX header)

Same shape as `ci/images/console-selftest.sh`: it copies `rootfs_step_failed`,
`build_rs_with_retry` and the constant lines out of `run.sh` with awk, and it prefixes all captured
output with `    | `, so the runner makes no false annotation.

Fixtures (`ci/images/fixtures/build-retry/`, UTF-8, no `build/` directory name, no
`chisel-manifest-*.txt` name, no `uv`/`pip`/`.venv` tokens): FULL raw logs as `tee` writes them,
with no Actions timestamp prefix. The builder makes them with a real local build:

- F-rootfs: a `rootfs` network failure (for example `--add-host archive.ubuntu.com:0.0.0.0
  --add-host security.ubuntu.com:0.0.0.0 --add-host ports.ubuntu.com:0.0.0.0`).
- F-builder: a Rust builder failure after `rootfs` is done (for example `--build-arg
  BIN=no-such-crate`). It holds the successful `rootfs` vertex lines and the final stage's
  `COPY --from=rootfs` name, if BuildKit printed it.
- F-dpkgtest: a `chisel-dpkg-status-test` failure.
- F-two: a log with two summary blocks, one of them `rootfs`. The builder may make it from two real
  blocks by hand, and must say so in the fixture's header.
- F-ok: a successful build log.

The `docker` stub is a file on `PATH` (as in console-selftest.sh:414-493), with its state in files,
because a shell function on the left of `| tee` runs in a subshell. It prints a fixture per call,
from a script of outcomes, and exits 17 on a failure. A `sleep` stub on `PATH` records its
argument and does not wait.

Every behaviour row runs in the production call shape:
`set +e; ( set -euo pipefail; build_rs_with_retry … ); rc=$?; set -e`.

Rows:

1. F-rootfs, then F-ok: 2 docker calls, rc 0, one sleep of 30, the log equals F-ok only.
2. F-builder: 1 call, rc 17, no sleep.
3. F-dpkgtest: 1 call, rc 17, no sleep.
4. F-rootfs three times: 3 calls, rc 17, sleeps 30 then 60.
5. F-rootfs, then F-builder: 2 calls, rc 17 (each attempt is classified on its own log).
6. Classifier: `rootfs_step_failed` is true for F-rootfs and F-two, false for F-builder,
   F-dpkgtest and F-ok.
7. Constants: the copied lines give `RS_BUILD_ATTEMPTS=3` and pauses `30 60`.
8. Call sites (whole-line pins, as `pin_rows` P1a/P1b in console-selftest.sh:692-727): `build_one`,
   `build_oci_service` and `chisel_self_test` each hold the helper call line; neither `build_one`
   nor `build_oci_service` holds a direct `docker buildx build` line; the `images.yml` step runs
   `ci/images/run.sh chisel-self-test`.
9. Mutations, inside the script, so each run proves them again: a classifier that matches any
   `rootfs` text (rows 2 and 6 must red), a loop that never retries (rows 1 and 4 must red), a
   loop that retries everything (row 2 must red), a `return 1` in place of `return "$rc"` (rows 2
   and 4 must red), and the deletion of each pinned call line (row 8 must red).

Exit 1 on any FAIL, 2 on a loader error.

## Constraints and time budget

- The worst failing attempt: the normal `rootfs` time (about 1 min) plus one network call that
  runs to its limit (180 s), so about 4 min. The builder stage is cancelled when `rootfs` fails.
  The worst extra time for one build that succeeds on attempt 3: 2 × 4 min + 90 s ≈ 9.5 min.
- Measured on green `main` runs (2026-11-29): the kind step "Build and load the three images" takes
  9 to 12 min (limit 25 min, chart.yml:144). 12 + 9.5 = 21.5 min, so the limit stays. "Build both
  images as OCI archives" takes 9 to 13 min in an images job of 60 min (images.yml:97); the same
  holds for release.yml and images-rehearsal.yml (60 min each). If several builds in one job all
  need retries, the job can reach its timeout. That is red, as today, not a false green.
- A cancelled attempt loses the `cargo install cargo-auditable` compile (Dockerfile:29-30): it is
  not in a cache mount. The cache-mounted Rust build keeps its work.
- Conventional commits with scope `ci` (the Dockerfile edit can use `rs`).

## Left to the builder

- The exact classifier pattern, from the raw fixture logs.
- Whether the self-test needs a `moon.yml` task or only a workflow step (`console-selftest.sh` is a
  workflow step only; follow it unless a gate asks for more).
- Any registry that a new script or fixture needs (`repo:input-liveness`, A14).

## Known residual

- A deterministic failure in the `rootfs` stage is retried too, so it shows red about 3 times
  later, plus 90 s: a wrong Chisel checksum (Dockerfile:76), an unknown architecture
  (Dockerfile:67-71), a failed COPY of the generator, or a failed `chisel-dpkg-status.sh` RUN
  (Dockerfile:84-85). The stage is short, so the cost is a few minutes.
- A failed `ubuntu` base-layer pull inside the `[rootfs 1/N] FROM …` step is retried. A failed
  metadata lookup shows as `[internal] load metadata for docker.io/library/ubuntu:24.04` and is not
  retried. A `rust` base-layer pull failure, and the builder-stage network calls in the non-goals,
  are not retried.
- The time budget assumes one call runs to 180 s. The worst `curl` call is about 270 s
  (`--retry-max-time 150` plus `--max-time 120`). Slow calls under each limit add up, so one attempt
  can take longer than about 4 min. A job that runs too long goes red at its fixed timeout, never
  green.
- If BuildKit changes the format of its error summary, the loop stops retrying, and the step shows
  red as today. A successful build with no `rootfs` vertex line prints a `::warning::`. Row 6 pins
  the classifier to stored real logs, not to the live format.
- Open (not measured): whether a running builder step that BuildKit cancels prints only `CANCELED`
  and no summary block on the runner's buildx. "At least one rootfs block" works in both cases.
  Whether chisel v1.4.2 sets its own HTTP timeouts; the `timeout 180` covers both answers.

## Challenge changelog (spec-challenger, 2026-11-29, verdict APPROVE WITH CHANGES)

Folded in:

- BLOCKER, the self-test could not catch a classifier that matches too much: full raw-log fixtures,
  negative fixtures, an anchored pattern, the stub prints real fixtures.
- MAJOR, errexit differs between the test and production: the call shape and the capture form are
  now in the spec, with the banned forms.
- MAJOR, the constants were outside the test: row 7, a `sleep` stub, no environment override.
- MAJOR, no pin on the call sites: row 8 and the call-site mutations in row 9.
- MAJOR, a stalled call never fails: `timeout`, `--connect-timeout`, `--max-time`.
- MAJOR, the time budget was not derived: the section above, with measured durations.
- MINOR: the base-image non-goal corrected; "at least one block" rule and F-two; the intent narrowed
  and the builder-stage calls listed; a format-change warning; no false annotations; file-based
  stub state; exact status 17 and row 5; mutations inside the script; the `chisel_self_test`
  function shape and its docs; fixture hygiene; `--progress=plain` inside the helper; more facts in
  the warning.
- QUESTIONS, answered as calls of the coordinator: the whole `rootfs` stage is retried, literally
  (Sven's choice; listed under Known residual). Local runs get the retry (G2). No step-summary
  count (non-goal).

Rejected: none. The "no gate pins these lines" note needed no change; row 8 adds the pins.
