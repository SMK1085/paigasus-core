# ci-shards

SMA-1018: CI runs the tasks of `T` in parallel jobs. `shards.py` holds the table (`SHARDS`),
writes the Moon execution plan of one job, compares the Moon run with that plan, and checks the
table and `ci.yml`.

```bash
bash ci/ci-shards/run.sh                     # --check: the full table and ci.yml
bash ci/ci-shards/run.sh --self-test         # the rule tables, on fixtures
bash ci/ci-shards/run.sh --negative-control  # each planted break must be reported
python3 ci/ci-shards/shards.py --write-plan <file> --shard <name> [--base <rev>] :build :test ...
python3 ci/ci-shards/shards.py --is-empty <plan>
python3 ci/ci-shards/shards.py --check-run <plan> <report> --moon-exit <code>
```

The last three modes need plain `python3` only. The other modes take PyYAML from the locked project
`ci/workflow-credentials`, through `ci/python-env/run.sh`.

## How a job runs

<!-- moon-diagnosis:ok -->

1. `--write-plan` checks the full table with all rules. Then it cuts each job to the affected tasks
   of `moon query tasks --affected --downstream direct`. Without `--base`, each job keeps its full
   list. This is only for the first push of a branch. If `rest` has no task, but git shows a change
   from the merge base to HEAD, it exits 2: `repo:actionlint` has the input `**/*`, so each change
   selects it.
2. `--is-empty` tells the step that the job has no affected task. Moon then does not start. Any
   error of this call starts Moon.
3. `moon exec --plan … --on-failure continue --ci` runs exactly the list and its dependencies.
   `moon ci --plan` is not used: it also adds dependents of the affected tasks that are not in the
   list, so `rest` ran the heavy suites again.
4. `--check-run` always runs. It compares the tasks in `runReport.json` with the plan and its
   dependencies. A lost task, an extra task, a missing report or a report of an empty job is a
   failure. If Moon exited 0, each task must be `passed` or `cached`. After a Moon failure a
   `skipped` task is normal.

The step keeps the exit code of Moon. If only the control fails, the step exits 1.

## Move a task

1. Change the table `SHARDS` in `shards.py`. A task is in one shard at most.
2. To move a task to `rest`, remove it from the table. `rest` takes no entry.
3. A `test-e2e` task stays in `rest`. A shard must not be empty in the full table.
4. Update the self-test rows that name the task.

## Add a shard

1. Add the shard to `SHARDS`, before `rest`. The order of the table is the job order.
2. Add the name to `matrix.shard` of the `shard` job in `ci.yml`, in the same order.
3. A rename of a shard also changes the `if:` literals in `ci.yml` and `SHARD_IF_STEPS`. Cache
   keys and artifact names use `matrix.shard`, so they follow.
4. Update `HEALTHY`, the `job ...` rows and the job numbers in the self-test.

## Moon v3

The query option `--downstream` becomes `--dependents`. Change `AFFECTED_QUERY` in `shards.py`, its
self-test row, and `assert_affected_query` in `ci/affected-graph/run.sh`. JSON output omits default
values in v3. An absent `deps` already means "no dependency".

## Exit codes of run.sh

| Code | Meaning |
|---|---|
| 0 | pass |
| 1 | the repository is wrong: a row names the rule |
| 2 | input or infrastructure error, for example a table entry that is not a CI task |

`shards.py` gives 3 for an assertion failure. `run.sh` maps it to 1. `--check-run` gives 3 for a
difference and 2 for a file that it cannot read. `--is-empty` gives 0 for an empty job, 1 for a job
with tasks and 2 for an error.

## Limits

- The check of `ci.yml` compares the full text, the keys and the `env:` of the shard check step and
  of the Moon step. The text of the Moon step is `MOON_CI_BRANCH_BLOCK` in `ci_targets.py`. The
  check does not parse the shell. Check 8d of `repo:actionlint` runs the step with stubs.
- The `env:` of the job `shard` takes only the names in `SHARD_ENV_NAMES`. A name such as
  `SHELLOPTS` or `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER` can make a step pass without its
  work. The check does not compare the values.
- For the steps in `SHARD_IF_STEPS` the check compares the keys, the `if:` and the `env:`. It does
  not compare the `run:` text.
- `--check-run` compares the run with the plan. It cannot see a plan that was wrong before Moon
  started. The self-test of the filter and the pins of the query cover that. The guard of
  `--write-plan` finds an empty answer, but not an answer that only lacks some tasks.
- It finds a shard literal in a step `if:` only next to `==` or `!=`.
  It does not parse `matrix['shard']`, `contains()` or `startsWith()`.
- A step before the shard check can change the files that the check reads. A step before the Moon
  step can change the git refs, or the environment through `GITHUB_ENV`.
- The second task reader uses `parse_t` and `_eligibility` of `ci_targets.py`, as the plan does.
  The floor (`REQUIRED_REPO_TASKS` and `repo:actionlint` in `rest`) covers only those tasks.
