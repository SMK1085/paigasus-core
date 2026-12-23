# Parallel `moon ci` jobs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split the one `moon ci` job into five parallel jobs, with proof that no task is lost.

**Architecture:** `ci/ci-shards/shards.py` computes a Moon execution plan from `moon query tasks`. A matrix job in `ci.yml` runs one part of the plan on each runner. A final job with the name `moon ci` passes only when every shard succeeds.

**Tech Stack:** Python 3 standard library, PyYAML through `ci/python-env/run.sh run py`, bash 3.2, GitHub Actions, moon 2.6.6.

**Spec:** `docs/superpowers/specs/2026-12-22-sma-1018-ci-parallel-jobs-design.md`

## Global Constraints

- The required check name stays exactly `moon ci`. The matrix jobs are `moon ci (<shard>)`.
- Shards, in this order: `iam`, `agent-host`, `gateway`, `sandbox`, `rest`.
- The plan file is `.moon/cache/ci-plan.json` and holds only `pipeline.jobTotal`, `pipeline.job` and `targets.jobs`.
- `--base` and `--include-relations` stay on the command line.
- `T=(...)` stays one line in `ci.yml`. The `ci-targets` block in `CLAUDE.md` does not change.
- Timeout: 120 minutes for a shard, 5 minutes for the final job.
- Exit codes: 1 for an assertion failure, 2 for an infrastructure or input error.
- Every new file starts with the SPDX header. Python in `ci/` must pass `repo:ruff-ci`.
- No bare `uv`, `pip` or `.venv` token in a tracked file. No pipe into `grep -q`, `head` or `awk ... exit`.
- Run `repo:affected-smoke` with system bash 3.2. Do not use `--no-verify`. Do not push; the coordinator pushes.
- Commit scope `ci(repo)`, body lines at most 100 characters, no `#NNN` in the body.

## Review Focus

- A Moon output with no `options` on some tasks (v3 omits defaults): these tasks stay in the plan. Test in Task 1.
- A new heavy task with a renamed project: `--write-plan` exits 2, not a silent move to `rest`. Test in Task 1.
- `if:` on the Moon step in a quoted or spaced spelling (`"if":`, `if :`): the check reds. Test in Task 2.
- A PR where no heavy task is affected: the heavy shards are green and upload no report of an older commit. Test in Task 5.
- A cancelled or timed-out shard: the final job is red. Tests in Tasks 2 and 5.

## Files

| File | Responsibility |
|---|---|
| Create `ci/ci-shards/shards.py` | shard table, plan writer, workflow check, self-test, negative control |
| Create `ci/ci-shards/run.sh` | thin wrapper that runs the check modes through the Python wrapper |
| Create `ci/ci-shards/README.md` | how to move a task, how to add a shard, limits |
| Modify `.github/workflows/ci.yml` | matrix job and final job |
| Modify `ci/affected-graph/ci_targets.py`, `ci/affected-graph/run.sh` | block pin, include-relations check |
| Modify `ci/actionlint/run.sh`, `ci/actionlint/README.md` | checks 8b, 8d, new 8g |
| Modify `moon.yml` | input `ci/ci-shards/**/*` of `repo:affected-smoke` |
| Modify `CLAUDE.md`, `rs/CLAUDE.md`, `ts/CLAUDE.md`, `ci/CLAUDE.md` | artifact names, the shard rule |

---

### Task 1: The plan writer

**Files:** Create `ci/ci-shards/shards.py`.

**Interfaces:**
- Consumes from `ci/affected-graph/ci_targets.py` (add its directory to `sys.path`): `moon_payload()`, `_eligibility(projects) -> {pid: {task: bool}}`, `parse_t(text) -> list[str]`, `REQUIRED_REPO_TASKS`, `GateAssertionError`, `MoonOutputError`.
- Produces:
  - `SHARDS: dict[str, tuple[str, ...]]`, insertion-ordered. `SHARDS["rest"] == ()`.
  - `class PlanError(Exception)`
  - `build_jobs(eligible: dict[str, dict[str, bool]], targets: list[str], shards=SHARDS) -> list[list[str]]`, sorted within each job.
  - `render_plan(jobs: list[list[str]], shard: str, shards=SHARDS) -> dict`
  - CLI: `--write-plan FILE --shard NAME TARGETS...` and `--self-test`. Targets arrive as `:name`.

`--write-plan` must import only the standard library, because it runs with plain `python3`.

- [ ] **Step 1: Write the self-test table** in `self_test() -> list[str]` (failure messages). Base fixture `E`: the six heavy tasks, `repo:deny`, `x-ts:test-e2e`, `x-rs:build`, and `x-rs:test` with eligibility `False`. Targets: `build test deny sandbox-e2e test-e2e`.

```python
jobs = build_jobs(E, T)
expect(jobs[0] == ["paigasus-iam-rs:test"])
expect(jobs[1] == ["paigasus-agent-host-rs:test", "paigasus-egress-proxy-rs:test"])
expect(jobs[2] == ["paigasus-gateway-core-rs:test", "paigasus-gateway-rs:test"])
expect(jobs[3] == ["paigasus-agent-host-rs:sandbox-e2e"])
expect(jobs[4] == ["repo:deny", "x-rs:build", "x-ts:test-e2e"])   # x-rs:test is not eligible
expect(render_plan(jobs, "gateway") == {"pipeline": {"jobTotal": 5, "job": 2}, "targets": {"jobs": jobs}})
```

Each of these must raise `PlanError`, and the message must name the item: an unknown shard name; a heavy task absent from `E`; a heavy task with eligibility `False`; one task in two shards; a shard other than `rest` with an empty tuple; an empty `rest`; a target `nope` that matches no eligible task; a `test-e2e` task in the table of a heavy shard. One more row passes raw Moon JSON through `_eligibility` with `options` absent on `x-rs:build` and present on another task: `x-rs:build` stays in `rest`.

- [ ] **Step 2: Run** `python3 ci/ci-shards/shards.py --self-test`. Expected: rc 1, functions not implemented.
- [ ] **Step 3: Implement** the functions and the CLI. `PlanError`, `MoonOutputError`, `OSError`, `json.JSONDecodeError` and `subprocess.CalledProcessError` print one line on stderr and exit 2. Print `<shard>: <n> tasks` for each shard on stdout. Set `PROTO_REPORTER=text` in the environment before the Moon call.
- [ ] **Step 4: Run** the self-test (rc 0), then the real plan with the 36 names of `T`:
  `python3 ci/ci-shards/shards.py --write-plan .moon/cache/ci-plan.json --shard rest :build :test ...`
  Expected: rc 0, job sizes `1, 2, 2, 1` and a `rest` of 193 when the total is 199. Report other numbers with their reason.
- [ ] **Step 5: Commit** `ci(repo): add the plan writer for parallel ci jobs (SMA-1018)`.

---

### Task 2: The workflow check

**Files:** Modify `ci/ci-shards/shards.py`. Create `ci/ci-shards/run.sh`, `ci/ci-shards/README.md`.

**Interfaces:**
- Consumes: Task 1.
- Produces:
  - `check_plan(jobs, eligible, targets, floor) -> list[str]`
  - `check_workflow(doc: dict, shards=SHARDS) -> list[str]`, where `doc` is the parsed `ci.yml`. PyYAML reads `on:` as `True`.
  - CLI `--check` and `--negative-control`. `ci/ci-shards/run.sh` accepts the same three modes and runs them through `ci/python-env/run.sh run py`, with `PROTO_REPORTER=text` exported. A bare call means `--check`.

`check_plan` compares the plan with a second reader, written without `build_jobs`: every `pid:name` with an eligible name in `parse_t(ci.yml)`. It also requires each member of `REQUIRED_REPO_TASKS` and `repo:actionlint` in `rest`, as a literal floor.

`check_workflow` contract, for the job ids `shard` and `ci`:

| Rule | Required value |
|---|---|
| `jobs.shard.name` | `moon ci (${{ matrix.shard }})` |
| `jobs.shard.strategy` | `fail-fast: false`; `matrix` is exactly `{shard: [names of SHARDS in order]}` (no `include`, no `exclude`) |
| `jobs.shard.if`, `needs`, `continue-on-error` | absent |
| step "Shard check (every ci task is in exactly one job)" | exists once, before the Moon step, no `if`, no `continue-on-error` |
| step "moon ci (affected graph)" | exists once, no `if`, no `continue-on-error`, `env.SHARD` is exactly `${{ matrix.shard }}` |
| `jobs.ci` | `name: moon ci`, `needs: [shard]` (a scalar `shard` is also accepted), `if: always()`, no `continue-on-error`, exactly one step |
| the step of `jobs.ci` | `env.RESULT` is `${{ needs.shard.result }}`; `run` is exactly `[ "$RESULT" = success ]` after a strip; no `if`, no `continue-on-error` |

- [ ] **Step 1: Write the fixtures** in `self_test()`: one healthy document that gives `[]`, and one mutation for each table cell that gives at least one row naming the rule. Include `"if":` and `if :` on the Moon step from real YAML text, a dropped matrix entry, `if: success()` on `ci`, and `run: true` on `ci`. For `check_plan`: a dropped task, a duplicated task, and a missing `repo:actionlint` in both readers (only the floor can see it).
- [ ] **Step 2: Run** `bash ci/ci-shards/run.sh --self-test`. Expected: rc 1.
- [ ] **Step 3: Implement** both checks, the CLI and `run.sh` (`set -euo pipefail`). `--negative-control` mutates the real plan and the healthy document in memory, and exits 1 if one mutation is not reported.
- [ ] **Step 4: Run** the self-test and the control: rc 0. Run `--check`: rc 1, because `ci.yml` has no `shard` job yet. The plan part must report nothing.
- [ ] **Step 5: Commit** `ci(repo): check the parallel ci plan and its workflow (SMA-1018)`.

---

### Task 3: The workflow

**Files:** Modify `.github/workflows/ci.yml`.

**Interfaces:** Consumes the contract table of Task 2 and `--write-plan` of Task 1.

- [ ] **Step 1: Make the job `ci` the matrix job `shard`** as the contract requires. Keep `env:`, `runs-on` and `timeout-minutes: 120`. Add the job `ci` (`timeout-minutes: 5`, `permissions: {}`).
- [ ] **Step 2: Replace the run block of the Moon step** with exactly this text after the unchanged `T=(...)` line, and add `SHARD` to its `env:`:

```bash
          rm -f .moon/cache/ciReport.json .moon/cache/ci-plan.json
          python3 ci/ci-shards/shards.py --write-plan .moon/cache/ci-plan.json --shard "$SHARD" "${T[@]}"
          if [ "$EVENT" = "pull_request" ]; then
            moon ci --plan .moon/cache/ci-plan.json --base origin/main --include-relations
          elif [ -n "${BEFORE:-}" ] && ! grep -qE '^0+$' < <(printf '%s' "$BEFORE"); then
            moon ci --plan .moon/cache/ci-plan.json --base "$BEFORE" --include-relations
          else
            # Initial push with no usable base — run the whole graph to warm caches.
            moon run --plan .moon/cache/ci-plan.json
          fi
```

- [ ] **Step 3: Add the shard check step** directly after the lockfile step, no `if:`:

```yaml
      - name: Shard check (every ci task is in exactly one job)
        run: |
          set -euo pipefail
          bash ci/ci-shards/run.sh --self-test
          bash ci/ci-shards/run.sh --negative-control
          bash ci/ci-shards/run.sh
```

- [ ] **Step 4: Add `matrix.shard == 'rest'`** to: Playwright install, commitlint (with the pull request test), config-only guard, codegen drift, CODEOWNERS, prune and save of the Rust cache (with the present conditions). Correct the comments that call the Playwright and codegen steps unconditional: all `test-e2e` tasks are in `rest`, and the shard check enforces it.
- [ ] **Step 5: Caches.** Rust key: insert `sharded-` directly after `deps-only-`; the restore prefix does not change. Moon: key `moon-${{ runner.os }}-${{ matrix.shard }}-${{ github.sha }}`, one restore key `moon-${{ runner.os }}-${{ matrix.shard }}-`. pnpm and Python packages: `actions/cache` with `if: matrix.shard == 'rest'`, and a second step with `actions/cache/restore` (the SHA that the file pins today) for the other shards. The `path:` lists must be identical.
- [ ] **Step 6: Artifacts.** Append `-${{ matrix.shard }}` to `moon-diagnostics`, `nextest-junit` and `playwright-outcomes`. Update the three names in `CLAUDE.md`, `rs/CLAUDE.md` and `ts/CLAUDE.md`, outside the marker blocks.
- [ ] **Step 7: Run** `bash ci/ci-shards/run.sh` (rc 0) and `actionlint -shellcheck= .github/workflows/ci.yml` (rc 0).
- [ ] **Step 8: Commit** `ci(repo): run moon ci in five parallel jobs (SMA-1018)`.

---

### Task 4: The existing pins

**Files:** Modify `ci/affected-graph/ci_targets.py`, `ci/affected-graph/run.sh`, `ci/actionlint/run.sh`, `ci/actionlint/README.md`, `moon.yml`, `ci/CLAUDE.md`.

**Interfaces:** Consumes the exact step text of Task 3. Produces check 8g with `T_CI_SHARDS_STEP_REQUIRED` in `ci/actionlint/run.sh`.

- [ ] **Step 1: See the pins red.** Run `repo:affected-smoke` with bash 3.2 and `/bin/bash ci/actionlint/run.sh --self-test`. Record which rows fail now.
- [ ] **Step 2: `ci_targets.py`.** `MOON_CI_BRANCH_BLOCK` becomes the ten lines of Task 3 Step 2, copied from the file. The anchor stays the line after `T=(...)`. `EXPECTED_MOON_CI_INVOCATIONS` stays 2. Adapt the fixtures that edit `"${T[@]}"`: subsetting it in the `--write-plan` line must red, and removing `--plan` from a Moon line must red.
- [ ] **Step 3: `assert_include_relations`** selects `^[[:blank:]]*moon ci ` lines. It must find exactly the two real lines and no comment.
- [ ] **Step 4: Check 8b.** `T_INVOCATION_ALLOWLIST` holds the one `--write-plan` line. A second array, `PLAN_INVOCATION_ALLOWLIST`, holds the three Moon lines, selected by the literal ` --plan `. Each array has its own count. `invocation_allowlist_verdict` takes the literal as a parameter. Fixtures: a fourth Moon line, a deleted Moon line, `"${T[@]:0:5}"`, and a `VAR=x ` prefix must each red.
- [ ] **Step 5: Check 8d.** Set `SHARD=rest`. Add a `python3` stub that writes to the same log with the prefix `python3 `. Each event path must log exactly two lines, in order: the full `--write-plan` call with all of `T`, then the Moon call of that path. Run the block in the scratch directory, so that its `rm` touches no real file. Fixtures: a missing plan call, the two calls in the wrong order, a constant shard name, and a subset of `T` must each red.
- [ ] **Step 6: Check 8g.** Pin the shard check step with the rules of check 8f: location by name, the five later lines in order inside the step window, before the Moon step, no `if:`, no `continue-on-error:`. Give `cargo_lock_step_verdict` the required lines as arguments and call it twice; do not copy the function. Its self-test rows run for both tables. `SELF_TEST_COUNT` stays 16. Add the call site to `ACTIONLINT_SH_CALL_SITES` if check 8f has one there.
- [ ] **Step 7: Reachability.** Add `ci/ci-shards/**/*` to the inputs of `repo:affected-smoke` in `moon.yml` and to `T_AFFECTED_SMOKE_REQUIRED_INPUTS`.
- [ ] **Step 8: Documentation.** Update rows 8b and 8d and add 8g in `ci/actionlint/README.md`. Add one entry to `ci/CLAUDE.md`: a heavy suite moves by an edit of `SHARDS`, a new project goes to `rest`, and the four places to change with the Moon block.
- [ ] **Step 9: Run** `repo:affected-smoke` (bash 3.2, rc 0), `repo:input-liveness`, `repo:ruff-ci`, `repo:workflow-credentials`, and `/bin/bash ci/actionlint/run.sh --self-test` (only the two known false `cargo-lock-step` rows, also for the new table if the cause is the same). The full `repo:actionlint` gate has its verdict in CI.
- [ ] **Step 10: Mutation proof.** One at a time, on the real files: add `if: matrix.shard == 'rest'` to the Moon step; set `SHARD: rest`; drop `sandbox` from the matrix; delete the shard check step; set `run: true` in the final job. Each must red at least one check. Restore by removing the marked edit, not with `git checkout`.
- [ ] **Step 11: Commit** `ci(repo): move the workflow pins to the parallel jobs (SMA-1018)`.

---

### Task 5: Proof in CI (coordinator)

- [ ] **Step 1: Push and open the PR** after PR 696 is merged and `main` is merged into this branch. The heavy shards run no task on this PR. They must be green, with no `moon-diagnostics` artifact.
- [ ] **Step 2: Task lists.** On a scratch branch `feature/sma-1018-shards-scratch`, change one kernel source file and one `images/agent-sandbox` file. Compare the union of the five `runReport.json` task lists with `moon ci` on the unsplit `T`. Repeat with a change to only one `.proto` file. Every heavy shard must be non-empty on the first change.
- [ ] **Step 3: Red and cancelled.** On the scratch branch, a failing test in `paigasus-egress-proxy` must make `moon ci` red. Cancel one shard of another run: `moon ci` must be red.
- [ ] **Step 4: Measure** one full run without a Rust cache on the scratch PR: wall time, time of each shard, disk use, Moon cache sizes. Put the numbers in the PR body, also when they are worse than the estimate. Close the scratch PR and delete its branch.
- [ ] **Step 5: After the merge:** measure the first `sharded` Rust entry, the next warm run, and the compile time of the heavy shards (risk R2). Then propose the final timeout.

### Task 6: Filter the plan and check the run (spec section 8)

Do this task before Task 5.

**Files:** Modify `ci/ci-shards/shards.py`, `ci/ci-shards/README.md`, `.github/workflows/ci.yml`,
`ci/affected-graph/ci_targets.py`, `ci/affected-graph/run.sh`, `ci/actionlint/run.sh`,
`ci/actionlint/README.md`, `ci/CLAUDE.md`, `CLAUDE.md`, `contracts/moon.yml`.

**Interfaces:** Produces `--write-plan FILE --shard NAME [--base REV] TARGETS...` and
`--check-run PLAN REPORT`. The Moon step after `T=(...)`:

```bash
P=.moon/cache/ci-plan.json R=.moon/cache/runReport.json
rm -f .moon/cache/ciReport.json "$R" "$P"
if [ "$EVENT" = "pull_request" ]; then
  python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" --base origin/main "${T[@]}"
elif [ -n "$BEFORE" ] && git cat-file -e "$BEFORE^{commit}" 2>/dev/null; then
  python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" --base "$BEFORE" "${T[@]}"
else
  python3 ci/ci-shards/shards.py --write-plan "$P" --shard "$SHARD" "${T[@]}"
fi
rc=0
moon exec --plan "$P" --on-failure continue --ci || rc=$?
python3 ci/ci-shards/shards.py --check-run "$P" "$R" || rc=1
exit "$rc"
```

Keep the present condition of the push path if it differs. An empty job must not start Moon: the
implementer selects the form, and the checks must prove that a job with tasks cannot use it.

- [ ] **Step 1: Filter.** Fixtures first: a filtered job, an empty job, an empty base, a query
  error, an answer without `tasks`, and full-table rules that run before the filter.
- [ ] **Step 2: Run control.** Expected set: the job list plus its dependencies, from the Moon task
  JSON. Actual set: the `RunTask` rows of the report. Fixtures: equal, one extra task, one missing
  task, a missing report with a non-empty job, a report with skipped tasks.
- [ ] **Step 3: `ci.yml`**, with the diagnostics upload and its comments.
- [ ] **Step 4: Pins.** Checks 8b and 8d, `MOON_CI_BRANCH_BLOCK`, `ci-include-relations`.
- [ ] **Step 5: Content pins** for the mode call and the exit code lines of
  `ci/ci-shards/run.sh`, and for the exit lines of `shards.py`, in `repo:actionlint`.
- [ ] **Step 6: Documentation**, the report name in the diagnosis procedure included.
- [ ] **Step 7: Mutation proof and commit** `ci(repo): run exactly the affected plan of each job (SMA-1018)`.

<!-- moon-diagnosis:ok -->
