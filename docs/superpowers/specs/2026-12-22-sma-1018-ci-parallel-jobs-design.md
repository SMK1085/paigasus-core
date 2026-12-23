# SMA-1018: split the `moon ci` job into parallel jobs

Status: approved by Sven on 2026-12-22. Amendment 1 (section 8) approved by Sven on 2026-12-23.
Date: 2026-12-22. Depends on PR 696 (SMA-1016).

## 1. Intent

Full CI runs took 64 to 89 minutes on 2026-12-22. One job on one 4-CPU runner runs all 199 CI
tasks. The `heavy-integration` lock makes the large test suites run one after another. One Rust
suite already uses all four CPUs, so more overlap on the same runner does not help: run
51147994920 tried it and took 94 minutes. The work needs more runners.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. A full run is much shorter. Estimate: 25 to 40 minutes. This is not measured.
- G2. Every CI target is in exactly one job, and a check proves it. Dependencies can run in
  several jobs.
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
| F1 | **Incomplete, see A1 in section 8.** `moon ci --plan p.json --job N` runs only the affected tasks of `targets.jobs[N]`, and their dependencies. `--base`, `--stdin` and `--include-relations` work with it. |
| F2 | `moon run --plan p.json --job N` runs all tasks of the job. |
| F3 | The plan needs `pipeline.jobTotal`, or the `--job-total` option. Without it, Moon exits 1. |
| F4 | An unknown project, an unknown task, or a job index out of range makes Moon exit 1. |
| F5 | **A job with an empty task list exits 0 and runs nothing.** Moon does not protect against it. |
| F5a | A job whose tasks are all unaffected exits 0 and writes no `ciReport.json`. This is the normal case for a heavy job. A report that the cache restored stays in place. |
| F5b | A missing plan file makes Moon exit 1. It leaves an old `ciReport.json` in place. |
| F5c | `ci --plan` writes `.moon/cache/ciReport.json`, the same path as today. The plan can be in `.moon/cache/`, and it can hold the job index in `pipeline.job`. |
| F6 | `moon ci` has no `--query`. `moon exec --query 'taskTag!=heavy'` did not exclude the tagged task. |
| F7 | READ, v3 alpha release notes and migration guide: `--include-relations` is removed and is the default. The plan fields `affected.includeRelations`, `graph.upstream` and `graph.downstream` are replaced. No change is listed for `targets.jobs`, `pipeline.jobTotal`, `--plan`, `--job` or `--base`. JSON output omits fields that have their default value. |
| F8 | Moon v3 was not run. The newest version is `3.0.0-alpha.2` (2026-12-19). |
| F9 | Task time per group in four full runs (three without a Rust cache, one with it): IAM 14 to 29 min, agent host and egress proxy 14 to 25, gateway and `gateway-core` 15 to 23, `sandbox-e2e` 13 to 16. All other tasks: 69 to 107 min in total, up to four at a time. |

## 4. Approaches

- **A. A computed execution plan (selected by Sven, 2026-12-22).** A script asks Moon for all CI
  tasks. Four jobs own a fixed list. The fifth job gets all other tasks. Task names do not
  change, and a new project is in the fifth job automatically. Cost: one script and one check.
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

The browser tests are then on a runner with none of the six heavy Rust tasks. One smaller
Docker suite, `repo:nats-permissions`, stays with them, as today. The lock stays, because local
runs need it.

The final job has `needs: [shard]` and `if: always()`. It passes only when `needs.shard.result`
is exactly `success`. It has no checkout and no secret. A skipped or cancelled matrix therefore
fails the required check.

### 5.2 The plan script

`ci/ci-shards/shards.py` holds the table of 5.1 (`SHARDS`). `--write-plan <file> --shard <name>
<targets...>` reads `moon query tasks` and writes the plan. The plan holds only
`pipeline.jobTotal`, `pipeline.job` and `targets.jobs`.

A task is a CI task when its name is in `T` and it is eligible. The script imports the
eligibility rule of `ci_targets.py` (`_eligibility`), so the repository has one rule. A missing
`runInCI` means the default, `true` (F7). `rest` is all CI tasks minus the tasks of the other
shards.

The script exits 2 when:

- the shard name is unknown, or the Moon output does not parse;
- a table entry is not a CI task, or is in two shards;
- a job is empty (F5);
- a name in `T` matches no task;
- a `test-e2e` task is outside `rest`.

### 5.3 The workflow steps

One step writes the plan and runs Moon, so no `if:` can separate the two parts. It keeps the
name "moon ci (affected graph)", its `id` and the single-line `T=(...)` array:

```bash
T=(:build :test ...)
rm -f .moon/cache/ciReport.json .moon/cache/ci-plan.json
python3 ci/ci-shards/shards.py --write-plan .moon/cache/ci-plan.json --shard "$SHARD" "${T[@]}"
if [ "$EVENT" = "pull_request" ]; then
  moon ci --plan .moon/cache/ci-plan.json --base origin/main --include-relations
elif ...
```

`SHARD` is `${{ matrix.shard }}`. The `rm` stops the upload of a report from an older commit
after a plan error (F5b).

| Step | Shards |
|---|---|
| Disk reclaim, checkout, main ref, toolchains, JS install, lockfile integrity, user namespaces, JUnit cleanup, shard check (5.4), disk report | all |
| Diagnostics, JUnit and Playwright artifacts, with the shard in the artifact name | all |
| Playwright install, commitlint, config-only guard, codegen drift, CODEOWNERS | `rest` |
| Prune and save of the Rust cache | `rest` |

Update the artifact names in `CLAUDE.md` and `rs/CLAUDE.md`.

**Caches.**

- Rust: all shards restore, only `rest` saves, on a push to `main`. The key gets a new segment,
  `sharded`. Without it, an exact hit on an entry of the old single job skips the save, and risk
  R2 stays hidden. The restore prefix stays.
- Moon: the key is `moon-<os>-<shard>-<sha>`, and the only restore key is `moon-<os>-<shard>-`.
  A fallback to the old prefix would copy a 160 to 370 MB entry into every shard. The first run
  after the merge therefore has no Moon cache.
- pnpm store and Python packages: only `rest` saves. The heavy shards restore. Otherwise a heavy
  shard with no work finishes first and saves an almost empty entry under the shared key.

**Timeout.** 120 minutes for each shard, as today. A run without a Rust cache passed 60 minutes
before the split, and a timeout of `rest` on `main` would keep the cache cold. Lower the limit
after the measurements of section 6. The final job gets 5 minutes.

### 5.4 The checks

**The shard check is a plain step in every shard, before the Moon step.** It is not a Moon task,
because the plan would then decide whether its own check runs. The lockfile step is the
precedent. It runs `shards.py --self-test`, `--negative-control` and `--check`. `--check` asserts:

- The plan covers exactly the tasks that a second reader finds: `parse_t` and the task reader of
  `ci_targets.py`. No task is in two jobs.
- A named floor is in `rest`: `REQUIRED_REPO_TASKS` and `repo:actionlint`. This finds a defect
  that both readers share.
- The matrix list in `ci.yml` is equal to the shard names of the table.
- The Moon step and the shard check have no `if:`, and `SHARD` is exactly `${{ matrix.shard }}`.
- The final job has the name `moon ci`, `needs: [shard]`, `if: always()` and the exact result
  test. No `continue-on-error` is in either job.

`repo:actionlint` pins the three lines of this step in the same way as check 8f pins the lockfile
step. So each of the two controls protects the other one.

Existing pins that change:

| Pin | Change |
|---|---|
| `ci_targets.py`, `MOON_CI_BRANCH_BLOCK` | the block starts after `T=(...)` as today, and gains the `rm` line and the `--write-plan` line |
| Check 8b in `ci/actionlint/run.sh` | it selects lines with `"${T[@]}"` or `--plan`, with one exact allowlist and one count for each kind |
| Check 8d | it sets `SHARD`, uses a stub for `python3` too, and asserts the full `T` in the `--write-plan` call and the arguments of the one `moon` call, on all four event paths |
| `ci-include-relations` in `ci/affected-graph/run.sh` | the new invocation text |
| Inputs of `repo:affected-smoke` | `ci/ci-shards/**/*`, with its entry in `T_AFFECTED_SMOKE_REQUIRED_INPUTS` |

The self-test tables of 8b and 8d change with them.

### 5.5 Moon v3

At the upgrade, delete `--include-relations` from two lines and from their pins. The script needs
no change. The rest of the v3 work (`mutex` to `lock`, the Python and `uv` toolchain keys, query
options in the gates) is a separate PR.

## 6. Proof

- Each rule of 5.2 and 5.4 has a fixture that fails when the rule is removed.
- Task lists: compare the split with the unsplit command on two scratch commits. One selects all
  six heavy tasks, and each heavy shard must be non-empty. One changes only a proto file. The
  union of the five lists must be equal to the unsplit list, compared as a set. Dependencies such
  as `contracts:generate` can run in several shards, so they are compared once. The PR itself
  cannot prove this, because it changes no input of a heavy task.
- One scratch run with a failing test in a heavy shard must make `moon ci` red. One cancelled
  shard must do the same.
- Time: one full run without a Rust cache and one with it, compared with F9 and with 64 to 89
  minutes. The PR reports the numbers, also when they are worse than the estimate.

## 7. Risks

- R1. Each shard compiles shared crates again. The total runner time goes up. The wall time must
  still go down.
- R2. The test-only dependencies of the heavy suites may be absent from the cache that `rest`
  saves. The heavy shards then compile them in every run. Measure this after the first save under
  the `sharded` key.
- R3. `rest` can become the slowest job. If it does, the clippy tasks are the next split.
- R4. The job limit of the GitHub account can make shards wait when several PRs run at once.
- R5. The rollback is one revert, because the required check name does not change.

## 8. Amendment 1 (2026-12-23): filter the plan, then run exactly the plan

The final review of the branch found that F1 is incomplete. The new facts are measured on moon
2.6.6 with a copy of the real task graph and `echo` commands. No real CI run is measured yet.

| # | Fact |
|---|---|
| A1 | `moon ci` also adds the direct dependents of affected tasks, when they are not in the job's own list. For a change of `paigasus-kernel/src/lib.rs`, `rest` runs 74 of 75 tasks, 5 of the 6 heavy tasks included. Coverage is correct. G1 and G2 fail. |
| A2 | `--downstream none` is not a fix. It loses 52 of 58 tasks for a change of `agents.proto`. |
| A3 | `moon query tasks --affected --downstream direct`, cut to the CI list and with dependencies added, gives the unsplit task set in 300 of 301 change sets. The exception is `.moon/tasks/rust.yml`: the build helper `paigasus-gateway-rs:e2e-bin`, which is not in `T`, runs only where a selected task needs it. |
| A4 | `moon exec --plan P --on-failure continue --ci` runs exactly the plan and its dependencies. It uses the Moon cache, continues after a failure and then exits 1. In 8 of 8 real runs the union was equal to the unsplit set, with no heavy task in `rest`. |
| A5 | `moon exec` with an empty job exits 1. It writes `runReport.json`, not `ciReport.json`. |
| A6 | The query reads the base only from `MOON_BASE`. An unknown base gives exit 1. An empty base gives exit 0 with a wrong answer. |
| A7 | READ: in v3, `moon ci` no longer adds direct dependents by default, its affected depth is `deep`, and the query option `--downstream` becomes `--dependents`. |

Changes to the design:

- **Script (5.2).** `--write-plan` gets `--base REV`. The script first checks the full table with
  the rules of 5.2. Then it cuts each job to the affected tasks of the query. It exits 2 on an
  empty base, a query error, or an answer without the key `tasks`. A missing `--base` means the
  full list, for the first push of a branch only.
- **Moon step (5.3).** The pull request path uses the base `origin/main`, and the push path uses
  `$BEFORE`. All paths run `moon exec --plan … --on-failure continue --ci`. When the job has no
  affected task, the step prints that and passes, and Moon does not start.
- **Run control (new).** After Moon, the same step compares the tasks in the report with the plan
  and its dependencies. A difference in either direction fails the step. It also runs after a
  failed Moon run, and the exit code of Moon is kept. Measured cost: 0.03 seconds. This control
  finds A1, a lost task, and a changed default in a later Moon version.
- **Reports.** The `rm` line, the diagnostics upload and the procedure in `CLAUDE.md` use
  `runReport.json` for CI runs. A local `moon ci` still writes `ciReport.json`.
- **Pins (5.4).** Checks 8b and 8d, `MOON_CI_BRANCH_BLOCK` and `ci-include-relations` follow the
  new block. The exit code lines of `ci/ci-shards/run.sh` and `shards.py` get a content pin in
  `repo:actionlint`, because one edit there can turn off the shard check.
- **Moon v3 (5.5).** The upgrade changes one option name in the script. `--include-relations` is
  no longer in `ci.yml`.
- **Proof (6).** The comparison also counts the heavy tasks in `rest`. The number must be 0.

Alternatives: `moon ci --force` runs exactly the plan, but it does not use the Moon cache. Leaving
the design as it is keeps the slow case for every change of a shared Rust crate.

<!-- moon-diagnosis:ok -->
