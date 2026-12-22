# ci-shards

SMA-1018: CI runs the tasks of `T` in parallel jobs. `shards.py` holds the table (`SHARDS`),
writes the Moon execution plan of one job and checks the plan and `ci.yml`.

```bash
bash ci/ci-shards/run.sh                     # --check: the real plan and ci.yml
bash ci/ci-shards/run.sh --self-test         # the rule tables, on fixtures
bash ci/ci-shards/run.sh --negative-control  # each planted break must be reported
python3 ci/ci-shards/shards.py --write-plan <file> --shard <name> :build :test ...
```

`--write-plan` needs plain `python3` only. The other modes take PyYAML from the locked project
`ci/workflow-credentials`, through `ci/python-env/run.sh`.

## Move a task

1. Change the table `SHARDS` in `shards.py`. A task is in one shard at most.
2. To move a task to `rest`, remove it from the table. `rest` takes no entry.
3. A `test-e2e` task stays in `rest`. A shard must not be empty.
4. Update the self-test rows that name the task.

## Add a shard

1. Add the shard to `SHARDS`, before `rest`. The order of the table is the job order.
2. Add the name to `matrix.shard` of the `shard` job in `ci.yml`, in the same order.
3. A rename of a shard also changes the `if:` literals in `ci.yml` and `SHARD_IF_STEPS`. Cache
   keys and artifact names use `matrix.shard`, so they follow.
4. Update `HEALTHY`, the `job ...` rows and the job numbers in the self-test.

## Exit codes of run.sh

| Code | Meaning |
|---|---|
| 0 | pass |
| 1 | the repository is wrong: a row names the rule |
| 2 | input or infrastructure error, for example a table entry that is not a CI task |

`shards.py` gives 3 for an assertion failure. `run.sh` maps it to 1.

## Limits

- The check reads the Moon step text for two lines only. It does not parse the shell.
- It finds a shard literal in a step `if:` only next to `==` or `!=`.
  It does not parse `matrix['shard']`, `contains()` or `startsWith()`.
- A step before the shard check can change the files that the check reads.
- The second task reader uses `parse_t` and `_eligibility` of `ci_targets.py`, as the plan does.
  The floor (`REQUIRED_REPO_TASKS` and `repo:actionlint` in `rest`) covers only those tasks.
