# SMA-1018: split the `moon ci` job into parallel jobs

Status: draft for review. Date: 2026-12-22. Depends on PR 696 (SMA-1016).

## 1. Intent

Full CI runs took 64 to 89 minutes on 2026-12-22. One job on one 4-CPU runner runs all 199 CI
tasks. The `heavy-integration` lock makes the large test suites run one after another. One Rust
suite already uses all four CPUs, so more overlap on the same runner does not help: run
51147994920 tried it and took 94 minutes. The work needs more runners.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A full run is much shorter. Estimate: 25 to 40 minutes. This is not measured.
- G2. Every CI task still runs in exactly one job, and a gate proves it.
- G3. The required check keeps the name `moon ci`. No ruleset change is necessary.
- G4. The design stays valid on Moon v3. The upgrade changes flags, not the design.

Non-goals: the upgrade to Moon v3, one shared Postgres for the tests, faster `images`,
`prebuild` or `wheels` workflows, removal of the `heavy-integration` lock.

Anti-goals:

- A suite that no job runs, with a green check.
- A check that is green because a job was skipped or cancelled.
- A different command for local work. `moon ci :build :test …` in `CLAUDE.md` stays valid.

## 3. Facts

Measured on moon 2.6.6 in a throwaway workspace on 2026-12-22, unless marked READ.

| # | Fact |
|---|---|
| F1 | `moon ci --plan p.json --job N` runs only the affected tasks of `targets.jobs[N]`, and their dependencies. `--base`, `--stdin` and `--include-relations` work with it. |
| F2 | `moon run --plan p.json --job N` runs all tasks of the job. |
| F3 | The plan needs `pipeline.jobTotal`, or the `--job-total` option. Without it, Moon exits 1. |
| F4 | An unknown project, an unknown task, or a job index out of range makes Moon exit 1. |
| F5 | **A job with an empty task list exits 0 and runs nothing.** Moon does not protect against it. |
| F6 | `moon ci` has no `--query`. `moon exec --query 'taskTag!=heavy'` did not exclude the tagged task. |
| F7 | READ, v3 alpha release notes and migration guide: `--include-relations` is removed and is the default. The plan fields `affected.includeRelations`, `graph.upstream` and `graph.downstream` are replaced. No change is listed for `targets.jobs`, `pipeline.jobTotal`, `--plan`, `--job` or `--base`. JSON output omits fields that have their default value. |
| F8 | Moon v3 was not run. The newest version is `3.0.0-alpha.2` (2026-12-19). |
| F9 | Task time per group in four full runs: IAM 14 to 29 min, agent host and egress proxy 14 to 25, gateway and `gateway-core` 15 to 23, `sandbox-e2e` 13 to 16. All other tasks: 69 to 107 min in total, up to four at a time. |

## 4. Approaches

- **A. A computed execution plan (selected by Sven, 2026-12-22).** A script asks Moon for all CI
  tasks. Four jobs own a fixed list. The fifth job gets all other tasks. Task names do not
  change, and a new project is in the fifth job automatically. Cost: one script and one gate.
- **B. A new task name, such as `:test-heavy`.** No script. But the local `moon ci :test` no
  longer runs the heavy suites, and several gates pin the current names.
- **C. `moon ci --job N --job-total M` with no plan.** Least code. The Moon docs do not say how
  it divides the tasks, and they do not mention weight. Two heavy suites can be in one job.

## 5. Design

### 5.1 The jobs

`ci.yml` has two jobs:

- `shard`, a matrix job with the name `moon ci (<shard>)` and `fail-fast: false`.
- `ci`, the final job, with the name `moon ci`.

| Shard | Tasks |
|---|---|
| `iam` | `paigasus-iam-rs:test` |
| `agent-host` | `paigasus-agent-host-rs:test`, `paigasus-egress-proxy-rs:test` |
| `gateway` | `paigasus-gateway-rs:test`, `paigasus-gateway-core-rs:test` |
| `sandbox` | `paigasus-agent-host-rs:sandbox-e2e` |
| `rest` | every other CI task, all `test-e2e` tasks included |

The browser tests are then on a runner with no heavy Rust suite. The lock stays, because local
runs need it.

The final job has `needs: [shard]` and `if: always()`. It passes only when `needs.shard.result`
is exactly `success`. It has no checkout and no secret. A skipped or cancelled matrix therefore
fails the required check.

### 5.2 The plan script

`ci/ci-shards/shards.py` holds the table of 5.1 (`SHARDS`) and has these modes:

- `--write-plan <file> <targets…>` reads `moon query tasks`, writes the plan and prints the job
  size of each shard. The plan holds only `pipeline.jobTotal` and `targets.jobs`.
- `--index <shard>` prints the index for `--job`.
- `--check`, `--self-test` and `--negative-control` are for the gate (5.4).

Rules of `--write-plan`:

- A task is a CI task when its name is in `T` and its `runInCI` is not `false` or `skip`. A
  missing `runInCI` means the default, `true` (F7).
- `rest` is computed as all CI tasks minus the tasks of the other shards.
- It exits 2 when a table entry is not a CI task, when an entry is in two shards, when any job is
  empty (F5), when a `test-e2e` task is outside `rest`, or when the Moon output does not parse.

### 5.3 The workflow steps

All shards run the same setup steps. Two steps replace today's `moon ci` step:

1. "Plan the CI jobs" holds the single-line `T=(…)` array and calls `--write-plan`. The file is
   `.moon/cache/ci-plan.json`: Moon needs a relative path, and Git ignores that directory. The
   step deletes a restored file first.
2. "moon ci (affected graph)" keeps its name, its `id` and its three event branches. Each branch
   adds `--plan .moon/cache/ci-plan.json --job "$JOB"` in place of `"${T[@]}"`.

| Step | Shards |
|---|---|
| Setup, toolchains, caches, JS install, lockfile integrity, user namespaces | all |
| Playwright install, commitlint, config-only guard, codegen drift, CODEOWNERS | `rest` |
| Prune and save of the Rust cache | `rest` |
| Diagnostics, JUnit and Playwright artifacts | all, with the shard in the artifact name |

The lockfile step stays in all shards, because each shard can repair an inconsistent lock before
a check sees it, and because check 8f forbids an `if:` on it.

**Caches.** Only `rest` saves the Rust cache, on a push to `main`. The Moon cache key gets the
shard name, so each shard restores its own results. An entry is 160 to 370 MB today. Five shards
can make up to five entries for each push, in a 10 GB budget. The first CI runs must measure the
new sizes. If the entries evict the Rust cache, the four heavy shards save only their own task
results.

**Timeout.** 60 minutes for each shard, 5 minutes for the final job.

### 5.4 The gates

A new task `repo:ci-shards` runs `--self-test`, `--negative-control` and `--check`. `--check`
asserts, with the real `ci.yml` and the real Moon output:

- The union of all jobs is the set of CI tasks, and no task is in two jobs.
- The matrix list in `ci.yml` is equal to the shard names of the table.
- The final job has the name `moon ci`, `needs: [shard]`, `if: always()` and the exact result
  test. No `continue-on-error` is in either job.

Its `inputs` must select it when any `moon.yml`, `.moon/**`, `ci.yml` or `ci/ci-shards/**` changes.

Existing pins that change:

| Pin | Change |
|---|---|
| `ci_targets.py` `MOON_CI_BRANCH_BLOCK` and its anchor | the new block, located by the step name, not by the `T=(…)` line |
| `ci/actionlint/run.sh` check 8b allowlist | one `"${T[@]}"` line (the plan step), plus the three exact `moon` lines |
| Check 8d | the expected arguments of the four event paths |
| `ci/affected-graph/run.sh` `ci-include-relations` | the new invocation text |
| `SELF_SCHEDULED_GATES`, `T`, the `CLAUDE.md` target block | the new gate `:ci-shards` |

### 5.5 Moon v3

At the upgrade, delete `--include-relations` from two lines and from their pins. The script needs
no change. The rest of the v3 work (`mutex` to `lock`, the Python and `uv` toolchain keys, query
options in the gates) is a separate PR.

## 6. Proof

- Each rule of 5.2 and 5.4 has a fixture that fails when the rule is removed.
- On the PR, the task lists of the five shards are compared with the task list of the same
  commit without the split. They must be equal.
- One scratch run with a failing test in a heavy shard must make `moon ci` red. One cancelled
  shard must do the same.
- Time: one full run without a Rust cache and one with it, compared with F9 and with 64 to 89
  minutes. The PR reports the numbers, also when they are worse than the estimate.

## 7. Risks

- R1. Each shard compiles shared crates again. The total runner time goes up. The wall time must
  still go down.
- R2. The test-only dependencies of the heavy suites may be absent from the cache that `rest`
  saves. The heavy shards then compile them in every run. Measure this before any change.
- R3. `rest` can become the slowest job. If it does, the clippy tasks are the next split.
- R4. The job limit of the GitHub account can make shards wait when several PRs run at once.
- R5. The rollback is one revert, because the required check name does not change.
