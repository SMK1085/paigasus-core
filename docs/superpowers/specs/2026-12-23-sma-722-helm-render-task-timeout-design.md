# SMA-722: bound the whole `repo:helm-render` task with a moon `options.timeout`

- Linear: SMA-722 (follow-up of SMA-679)
- Size: small change (one `moon.yml` option, documentation, one code comment)
- Date: 2026-12-23
- Status: approved by Sven on 2026-12-23 (900 s, no pin)

## Problem

SMA-679 put a 30 s limit on each `helm` and `git` call inside `ci/helm-render/helm_render.py`.
These helm processes still have no limit:

- `resolve_helm` in `ci/helm-render/run.sh`: `"$bin" version --short`. It is the first helm
  process in each of the three modes, so a helm that hangs on start hangs there.
- The helm calls in the seven chart scripts under `charts/paigasus/tests/`.

A hang there holds the `rest` CI job until its job limit, and nothing names the cause.

## What changed since the issue was filed

The issue says `timeout-minutes: 30`. SMA-1018 split the graph into five jobs, and `ci.yml` now has
`timeout-minutes: 120` for each. So today a hang costs up to two hours, not 30 minutes. The
"30-minute" text in `ci/helm-render/README.md` and in a comment of `helm_render.py` is stale.

## Measured facts (2026-12-23)

Task time on CI runners, from the job logs of the five most recent uncached runs found:

| Run | `repo:helm-render` |
|---|---|
| 51361830453 | 2 min 15 s |
| 51362657732 | 2 min 32 s |
| 51402228848 | 3 min 24 s |
| 51385873416 | 3 min 30 s |
| 51403058646 | 4 min 10 s |

The README says "about 2 s per mode" (2026-09-22, a Mac figure). That is no longer true. On the
development Mac, with the three modes running at the same time: self-test 12 s, negative control
59 s, real run 108 s. The README gets sequential times from verification step 2, not these.

One `helm template` of the chart takes 0.05-0.10 s on helm 4.3.2 (the same Mac, three runs).

Behavior of moon 2.6.6 at a task timeout, in a throwaway workspace with `timeout: 4`:

1. The unit is seconds. The task stops at the limit and `moon exec` exits 1.
2. In the report, the ACTION has the status `failed`. Its `task-execution` operation has the
   status `timed-out` and a `null` exit code.
3. `stdout.log` and `stderr.log` under `.moon/cache/states/` are both EMPTY (0 bytes) after the
   timeout. Moon also empties the logs of an earlier healthy run, so they are not stale.
   `lastRun.json` has `exitCode: -1`.
4. The output that the task wrote before the limit IS in the console output, with
   `buffer-only-failure` (this repository's style) and with `stream`. The task's stdout goes to
   moon's stdout and its stderr to moon's stderr, so their relative order in a log is not a safe
   signal.
5. Moon does not stop the process tree of the task. Its top process gets parent pid 1, and its
   children stay under it. In the hang tests even the shell that moon started stayed alive
   (corrected during implementation). Moon does not wait for these processes, although they still
   hold the output pipes.

## Goals

1. A hang in `resolve_helm` or in a chart script ends the task as `timed-out`, far before the
   120-minute job limit.
2. A slow but healthy run does not reach the limit.
3. A hang inside `helm_render.py` still ends through its own 30 s limit, which names the render.
4. The README holds the value, its sizing, and how to find the mode or chart script that hung.

## Non-goals

- A limit for a direct `bash ci/helm-render/run.sh` call. Only moon enforces this option.
- Making the task faster.
- Timeouts on other `repo:*` tasks.
- Stopping the orphan processes (fact 5). A CI runner is destroyed after the job. On a development
  machine the README says how to stop them.

## Approaches

- **A. `options.timeout` on the task (chosen).** One line. It bounds every path in the task,
  including paths that a later edit adds. It does not name the hung command itself, so the README
  must say how to read the output.
- **B. A bash watchdog around each helm call.** It names the call. But macOS has no `timeout`
  binary, and about 40 call sites in seven scripts need a wrapper that works on bash 3.2. A new
  call without the wrapper is unbounded again.
- **C. Run each chart script from Python with `subprocess.run(timeout=…)`.** It names the script,
  but `resolve_helm` stays unbounded, and it replaces pinned lines of `run.sh`.

B and C cost much more for a failure that nobody has seen yet.

## Design

### D1. The option

`moon.yml`, task `helm-render`, after `inputs`:

```yaml
    options:
      timeout: 900
```

The comment above the task gets a short paragraph: what the option bounds, and a pointer to the
README for the sizing. The four `script:` lines do not change, so `SELF_SCHEDULED_GATES` does not
change.

### D2. The value: 900 s

- The slowest measured healthy run is 250 s.
- The limits inside the module can add at most 8 × 30 s = 240 s. This is an upper bound: a timeout
  in the negative control (7 × 30 s) ends the task before the real run.
- 250 + 240 = 490 s. The task limit must be above this, or it hides the named cause (goal 3).
- 900 s is 1.8 times that sum and 3.6 times the slowest healthy run. The task gets slower
  with each new chart script row, so it needs room.
- 900 s is one eighth of the 120-minute job limit.

### D3. Documentation

`ci/helm-render/README.md`:

- A new section "Task timeout" with the value, the sizing, the measured table, and a rule: when a
  green CI run takes more than 450 s (half of the limit), measure again and raise the value. Look
  at the time when you add a chart script or change the helm version.
- The diagnosis in the same section:
  1. `timed-out` with no exit code means that moon stopped the task. The state logs are empty.
     Read the task output in the job log.
  2. Slow or hung? Compare the time of recent green runs with the table. If they are near the
     limit, the task is probably slow. That does not rule out a hang in this run, so do step 3
     also. On a development machine, a `helm` process that is minutes old is a hang.
  3. Find the LAST STDOUT MARKER, not the last line. Stderr lines can come later or earlier, and
     `traceback stand-in` is normal in every green run.

     | Last stdout marker | Where the task was |
     |---|---|
     | none | setup of `--self-test` (`resolve_helm`, `resolve_python`), or the module self-test, which prints only at its end |
     | `== helm-render self-test passed ==` | setup of `--negative-control`, or its first fixture |
     | `negative-control OK [<fixture>]` | the next fixture in `FIXTURE_TABLE` |
     | `== helm-render negative control passed …` | setup of the real run, or the module, which prints its rows only at its end |
     | `--- [6 <script>]`, with or without `  ok [<row>]` lines below it | that chart script, in the row after the last `ok` row |

     A helm call inside the module has its own 30 s limit. So where the table gives the setup or
     the module, a hang is most probably in the setup.
  4. On a development machine, stop the top orphan process (parent pid 1) first, then its children.
     If you stop only `helm`, the script continues with its next helm call.
- Residual risk 6 (the gap that this issue closes) becomes: a direct `run.sh` call has no task
  limit, and moon leaves the `run.sh` process tree alive after a timeout.
- Residual risk 7: 240 s is an upper bound, and it must fit in the task timeout.
- Residual risk 10: the render time on helm 4.3.2.
- "about 2 s per mode" gets the measured sequential times.

`ci/helm-render/helm_render.py`: the comment on `HELM_TIMEOUT_S` points to the README's
"Task timeout" section in place of the 30-minute job limit, and gets the new render time. It does
not repeat the number 900. No code changes.

Root `CLAUDE.md`, moon-diagnosis Step 2 says the state logs are "the only place task output
exists". That is wrong for a timed-out task. One sentence is added there: for `timed-out`, both
logs are empty (measured on moon 2.6.6), so read the console output. The comment above "Upload moon
diagnostics" in `ci.yml` makes the same claim. It stays: it explains why the step exists, and that
reason is still true for every task that is not timed out.

### D4. Nothing pins the option

No gate fails if a later edit deletes `timeout: 900`. A pin needs a new check in
`ci/affected-graph/ci_targets.py`, a new key in `EXPECTED_FINDING_KEYS`, and self-test rows. The
loss from a deleted option is a slow red, not a false green. So this spec does not add a pin.

The new `moon.yml` comment must not name the Python package manager (gate A14 scans that file).

## Verification

1. **Hang tests (AC 1).** In a throwaway clone, with the `bin=` line of `resolve_helm` changed to a
   stub `helm`: (a) the stub hangs on `version`, with a limit of 10 s; (b) the stub calls the real
   helm, but hangs when `env.sh` calls it, with a limit that is long enough to reach `env.sh`. Each
   must give the `timed-out` operation status. The last stdout marker must be none for (a) and
   `--- [6 env.sh]` for (b); without that check, a limit that is too short looks like a pass.
   Record the elapsed time and the moon exit code. Stop the orphans after each test.
2. **Healthy run.** `moon run repo:helm-render --force` passes with `timeout: 900`, and
   `moon query tasks` shows the value 900 for the task.
3. **Other gates.** `repo:affected-smoke` (system bash 3.2), `repo:actionlint` (Homebrew bash 5,
   when its pipe preflight passes), `repo:moon-diagnosis-exec` (it reads `CLAUDE.md`) and
   `repo:input-liveness`.
4. **CI.** The PR changes `ci/helm-render/**`, so CI runs the task. Record its time in the PR.

## Acceptance criteria

1. A hang in `resolve_helm` or in a chart script ends the task with the `timed-out` operation
   status after 900 s, before the 120-minute job limit.
2. `ci/helm-render/README.md` holds the value, the sizing and the diagnosis path.

## Challenge changelog

Verdict: **APPROVE WITH CHANGES** (spec-challenger, 2026-12-23), no blocker.

Folded:

- The diagnosis used "the last line", but every green run writes `traceback stand-in` to stderr. It
  now uses the last stdout marker, with a table that also covers the fixture and module states.
- "Stop the orphan `helm`" was wrong: `run.sh` survives and continues. Fact 5 and the text now say
  to stop `run.sh` first.
- The diagnosis had no case for a task that is slow but not hung. It has one now.
- 8 × 30 s is an upper bound, not a possible case. The render time was measured again on 4.3.2.
  The Mac times will be sequential. The 450 s rule is precise and says when to look.
- The hang tests change `resolve_helm` in a clone, not `proto` on `PATH`, and assert the marker.
- The Python comment points to the README, so 900 is in two places, not three.
- Two questions were answered by a new probe: moon empties old logs, and it does not wait for an
  orphan that holds the output pipe.

Not done:

- The `ci.yml` comment about the state logs: reason in D3.

## Decisions for Sven (both answered: approved as recommended)

1. Is 900 s right? A smaller value (600 s) ends a hang sooner, but leaves only 110 s above the
   490 s sum.
2. Is it right to leave the option without a pin (D4)?
