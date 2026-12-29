# SPDX-License-Identifier: Apache-2.0
# SMA-1018: split the CI tasks over parallel jobs, write a Moon execution plan and check both.
#
# usage: shards.py --write-plan FILE --shard NAME [--base REV] TARGETS...
#        shards.py --is-empty PLAN
#        shards.py --check-run PLAN REPORT --moon-exit CODE
#        shards.py --check | --self-test | --negative-control
#
# Exit codes: 0 ok, 2 input or infrastructure error, 3 assertion failure (run.sh maps it to 1).
# `--is-empty` is a question: 0 the job has no task, 1 it has tasks, 2 error.
# CI runs the first three modes with plain python3: keep the top-level imports to the standard
# library and ci_targets.py. The other modes also need PyYAML, imported where it is used. run.sh
# takes it from the small project ci/workflow-credentials, which has no package that needs a build.
import argparse
import contextlib
import copy
import io
import itertools
import json
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "affected-graph"))

from ci_targets import (
    MOON_CI_BRANCH_BLOCK,
    REQUIRED_REPO_TASKS,
    GateAssertionError,
    MoonOutputError,
    _eligibility,
    moon_payload,
    parse_t,
    read_input,
)

ROOT = Path(__file__).resolve().parents[2]
CI_YML = ROOT / ".github" / "workflows" / "ci.yml"
CHECK_STEP_NAME = "Shard check (every ci task is in exactly one job)"
MOON_STEP_NAME = "moon ci (affected graph)"
# Steps of the job `shard` that run in one shard only, with their exact `if:`.
SHARD_IF_STEPS = {
    "Validate commit messages (commitlint parity gate)": "matrix.shard == 'rest' && github.event_name == 'pull_request'",
    "Config-only TS guard (no tsconfig.json ⇒ must exclude build/typecheck)": "matrix.shard == 'rest'",
    "Codegen drift gate (committed generated code matches protos)": "matrix.shard == 'rest'",
    "CODEOWNERS up-to-date (drift gate)": "matrix.shard == 'rest'",
}
# The exact `env:` of these steps. A step that is not here has none.
SHARD_IF_ENV = {
    "Validate commit messages (commitlint parity gate)": {
        "BASE": "${{ github.event.pull_request.base.sha }}",
        "HEAD": "${{ github.event.pull_request.head.sha }}",
    },
}
# The names that the `env:` of the job `shard` can have. Add a name only if it cannot make a step
# pass without its work: `SHELLOPTS`, `BASH_ENV`, `PATH`, `MOON_*` and `CARGO_TARGET_*_RUNNER` can.
SHARD_ENV_NAMES = (
    "CARGO_PROFILE_DEV_DEBUG",
    "CARGO_PROFILE_TEST_DEBUG",
    "CARGO_PROFILE_DEV_STRIP",
    "CARGO_PROFILE_TEST_STRIP",
    "CARGO_INCREMENTAL",
)
# These names select the registry namespace of the built-in moon and proto plugins, so another value
# can load other plugins. The job can have them only with this exact value.
SHARD_ENV_VALUES = {
    "MOON_BUILTIN_REGISTRY_NAMESPACE": "titon",
    "PROTO_BUILTIN_REGISTRY_NAMESPACE": "titon",
}
# A string literal compared with matrix.shard, on either side.
SHARD_LITERAL_RE = re.compile(r"matrix\.shard\s*[=!]=\s*'([^']*)'|'([^']*)'\s*[=!]=\s*matrix\.shard")
# The affected tasks and their direct dependents: the set that `moon ci --include-relations` selects.
# Moon reads the base of this query from MOON_BASE only. repo:affected-smoke pins this line.
AFFECTED_QUERY = ("moon", "query", "tasks", "--affected", "--downstream", "direct")
# The two steps whose result decides the job must be exactly these texts and keys. An added line
# (`rc=0`, `exit 0`, a `trap`) or an added key can lose the result of the whole Moon run, and with it
# the report of each check that runs inside Moon. The block has one copy, in ci_targets.py.
T_LINE = re.compile(r"T=\(:[A-Za-z0-9_-]+(?: :[A-Za-z0-9_-]+)*\)")
MOON_STEP_LINES = ("set -euo pipefail", T_LINE, *(line.removeprefix(" " * 10) for line in MOON_CI_BRANCH_BLOCK))
MOON_STEP_ENV = {
    "EVENT": "${{ github.event_name }}",
    "BEFORE": "${{ github.event.before }}",
    "SHARD": "${{ matrix.shard }}",
    "PLAYWRIGHT_OUTCOME_DIR": "${{ runner.temp }}/playwright-outcomes",
}
CHECK_STEP_LINES = (
    "set -euo pipefail",
    *(f"bash ci/ci-shards/run.sh{flag}" for flag in (" --self-test", " --negative-control", "")),
)

# Job order is the order of this table. `rest` is computed: all CI tasks of no other shard.
SHARDS: dict[str, tuple[str, ...]] = {
    "iam": ("paigasus-iam-rs:test",),
    "agent-host": ("paigasus-agent-host-rs:test", "paigasus-egress-proxy-rs:test"),
    "gateway": ("paigasus-gateway-rs:test", "paigasus-gateway-core-rs:test"),
    "sandbox": ("paigasus-agent-host-rs:sandbox-e2e",),
    "rest": (),
}


class PlanError(Exception):
    """The table, the targets or the task list cannot give a correct plan -> rc 2."""


def build_jobs(eligible: dict[str, dict[str, bool]], targets: list[str], shards=SHARDS) -> list[list[str]]:
    """One sorted task list for each shard. `targets` are bare task names."""
    ci = {f"{pid}:{name}" for pid, row in eligible.items() for name, ok in row.items() if ok and name in targets}
    for target in targets:
        if not any(task.split(":", 1)[1] == target for task in ci):
            raise PlanError(f"target {target!r} matches no eligible task")
    owner: dict[str, str] = {}
    for shard, tasks in shards.items():
        if shard != "rest" and not tasks:
            raise PlanError(f"shard {shard!r} has no task in the table")
        if shard == "rest" and tasks:
            raise PlanError(f"shard `rest` is computed and takes no table entry: {', '.join(tasks)}")
        for task in tasks:
            if task in owner:
                raise PlanError(f"{task} is in two shards: {owner[task]!r} and {shard!r}")
            if task not in ci:
                raise PlanError(f"table entry {task} of shard {shard!r} is not a CI task")
            if shard != "rest" and task.endswith(":test-e2e"):
                raise PlanError(f"{task} must be in `rest`, not in shard {shard!r}")
            owner[task] = shard
    rest = ci - owner.keys()
    if not rest:
        raise PlanError("shard `rest` has no task")
    return [sorted(rest if shard == "rest" else tasks) for shard, tasks in shards.items()]


def render_plan(jobs: list[list[str]], shard: str, shards=SHARDS) -> dict:
    """The Moon execution plan for one shard."""
    names = list(shards)
    if shard not in names:
        raise PlanError(f"unknown shard {shard!r}; known shards: {', '.join(names)}")
    return {"pipeline": {"jobTotal": len(jobs), "job": names.index(shard)}, "targets": {"jobs": jobs}}


def affected_tasks(base: str, run=subprocess.run) -> set[str]:
    """The tasks that the changes since `base` select. An answer that cannot be read is an error."""
    if not base:
        raise PlanError("--base is empty: Moon would give a wrong answer with exit 0")
    env = {**os.environ, "MOON_BASE": base}
    # Moon also reads changed files from stdin, so stdin must be empty.
    done = run(AFFECTED_QUERY, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
    answer = json.loads(done.stdout)
    tasks = answer.get("tasks") if isinstance(answer, dict) else None
    if not isinstance(tasks, dict) or not all(isinstance(row, dict) for row in tasks.values()):
        raise PlanError("the answer of the affected query has no usable key `tasks`")
    return {f"{pid}:{name}" for pid, row in tasks.items() for name in row}


def has_change(base: str, run=subprocess.run) -> bool:
    """True when git shows a change from `base` to HEAD, with the comparison that Moon uses."""
    # Moon compares the merge base with HEAD, or `base` itself when there is no merge base.
    found = run(("git", "merge-base", base, "HEAD"), stdin=subprocess.DEVNULL, capture_output=True, text=True)
    if found.returncode not in (0, 1):
        raise PlanError(f"git merge-base {base} HEAD exited {found.returncode}: {found.stderr.strip()}")
    start = found.stdout.strip() if found.returncode == 0 else base
    argv = ("git", "diff", "--name-only", start, "HEAD", "--")
    return bool(run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True).stdout)


def filter_jobs(jobs: list[list[str]], affected: set[str]) -> list[list[str]]:
    """Each job, cut to the affected tasks. An empty job is normal here."""
    return [[task for task in tasks if task in affected] for tasks in jobs]


def job_of(plan) -> list[str]:
    """The task list of the job that the plan selects."""
    try:
        index, jobs = plan["pipeline"]["job"], plan["targets"]["jobs"]
        job = jobs[index] if type(index) is int and index >= 0 else None
    except (KeyError, IndexError, TypeError) as error:
        raise PlanError(f"the plan selects no job: {type(error).__name__}: {error}") from error
    if not isinstance(job, list) or not all(isinstance(task, str) for task in job):
        raise PlanError("the job of the plan is not a list of tasks")
    return job


def with_deps(tasks: list[str], projects: dict) -> set[str]:
    """`tasks` and all their dependencies. `projects` is the `tasks` object of `moon query tasks`."""
    wanted: set[str] = set()
    todo = list(tasks)
    while todo:
        task = todo.pop()
        if task in wanted:
            continue
        wanted.add(task)
        pid, _, name = task.partition(":")
        row = (projects.get(pid) or {}).get(name)
        if not isinstance(row, dict):
            raise PlanError(f"{task} is not in the Moon task list")
        for dep in row.get("deps") or []:
            # Moon writes an object with `target`, or only the target.
            target = dep.get("target") if isinstance(dep, dict) else dep
            if not isinstance(target, str):
                raise PlanError(f"a dependency of {task} has no target: {dep!r}")
            todo.append(target)
    return wanted


def compare_run(plan, report, projects: dict, moon_exit: int) -> list[str]:
    """Compare the tasks that ran with the plan. `report` is None when Moon wrote no report."""
    job = job_of(plan)
    if not job:
        return [] if report is None else ["the job has no task, but there is a Moon report"]
    if report is None:
        return [f"the job has {len(job)} tasks, but there is no Moon report"]
    actions = report.get("actions") if isinstance(report, dict) else None
    if not isinstance(actions, list) or not all(isinstance(action, dict) for action in actions):
        raise PlanError("the Moon report has no usable key `actions`")
    ran = [
        (match[1], action.get("status"))
        for action in actions
        if (match := re.fullmatch(r"RunTask\((.*)\)", str(action.get("label"))))
    ]
    wanted = with_deps(job, projects)
    names = {task for task, _ in ran}
    rows = [f"{task} is in the plan, but it is not in the report" for task in sorted(wanted - names)]
    rows += [f"{task} is in the report, but it is not in the plan" for task in sorted(names - wanted)]
    if moon_exit == 0:
        # After a failure Moon skips the dependents. With exit code 0, each task must have passed.
        rows += [f"Moon exited 0, but {task} is {status}" for task, status in ran if status not in ("passed", "cached")]
    return rows


HEAVY = tuple(task for tasks in SHARDS.values() for task in tasks)
TARGETS = ["build", "test", "deny", "sandbox-e2e", "test-e2e"]


def fixture() -> dict[str, dict[str, bool]]:
    """The base eligibility table of the self-test: a new copy on each call."""
    eligible: dict[str, dict[str, bool]] = {}
    for target in (*HEAVY, "repo:deny", "x-ts:test-e2e", "x-rs:build"):
        pid, name = target.split(":")
        eligible.setdefault(pid, {})[name] = True
    eligible["x-rs"]["test"] = False
    return eligible


# A healthy ci.yml, reduced to the parts that `check_workflow` reads.
HEALTHY = """\
on: push
jobs:
  shard:
    name: moon ci (${{ matrix.shard }})
    env:
      CARGO_INCREMENTAL: '0'
      MOON_BUILTIN_REGISTRY_NAMESPACE: titon
      PROTO_BUILTIN_REGISTRY_NAMESPACE: titon
    strategy:
      fail-fast: false
      matrix:
        shard: [iam, agent-host, gateway, sandbox, rest]
    steps:
      - name: Shard check (every ci task is in exactly one job)
        run: |
          set -euo pipefail
          bash ci/ci-shards/run.sh --self-test
          bash ci/ci-shards/run.sh --negative-control
          bash ci/ci-shards/run.sh
      - name: moon ci (affected graph)
        id: moon_ci
        env:
          EVENT: ${{ github.event_name }}
          BEFORE: ${{ github.event.before }}
          SHARD: ${{ matrix.shard }}
          PLAYWRIGHT_OUTCOME_DIR: ${{ runner.temp }}/playwright-outcomes
        run: |
          set -euo pipefail
          T=(:build :test)
@BLOCK@
      - name: Validate commit messages (commitlint parity gate)
        if: matrix.shard == 'rest' && github.event_name == 'pull_request'
        env:
          BASE: ${{ github.event.pull_request.base.sha }}
          HEAD: ${{ github.event.pull_request.head.sha }}
        run: moon run ts:commitlint
      - name: Config-only TS guard (no tsconfig.json ⇒ must exclude build/typecheck)
        if: matrix.shard == 'rest'
        run: moon run ts:check-config-only
      - name: Codegen drift gate (committed generated code matches protos)
        if: matrix.shard == 'rest'
        run: moon run contracts:generate
      - name: CODEOWNERS up-to-date (drift gate)
        if: matrix.shard == 'rest'
        run: moon sync code-owners
      - name: Other step
        if: matrix.shard == 'rest' || 'iam' != matrix.shard
        run: df -h /
  ci:
    name: moon ci
    needs: [shard]
    if: always()
    steps:
      - name: Result of the shard jobs
        env:
          RESULT: ${{ needs.shard.result }}
        run: |
          [ "$RESULT" = success ]
""".replace("@BLOCK@", "\n".join(MOON_CI_BRANCH_BLOCK))

DELETE = object()
CHECK_STEP = ("jobs", "shard", "steps", 0)
MOON_STEP = ("jobs", "shard", "steps", 1)
FINAL_STEP = ("jobs", "ci", "steps", 0)
COMMIT_STEP = ("jobs", "shard", "steps", 2)
GUARD_STEP = ("jobs", "shard", "steps", 3)
CODEGEN_STEP = ("jobs", "shard", "steps", 4)
OWNERS_STEP = ("jobs", "shard", "steps", 5)
OTHER_STEP = ("jobs", "shard", "steps", 6)
CHECK_RUN = "\n".join(CHECK_STEP_LINES) + "\n"
MOON_LINES = ("set -euo pipefail", "T=(:build :test)", *MOON_STEP_LINES[2:])
MOON_RUN = "\n".join(MOON_LINES) + "\n"


def broken_lines(label: str, needle: str, path: tuple, lines: tuple[str, ...]):
    """Rows for the mutation table: each line deleted, in a comment, twice and with `|| true`."""
    for index, line in enumerate(lines):
        for how, new in (("without", ()), ("commented", (f"# {line}",)), ("twice", (line, line)), ("suffixed", (f"{line} || true",))):
            text = "\n".join((*lines[:index], *new, *lines[index + 1:])) + "\n"
            yield f"{label} {how} line {index + 1}", needle, (*path, "run"), text


def before(line: str, new: str) -> str:
    """The run text of the Moon step with the line `new` before the first line `line`."""
    at = MOON_LINES.index(line)
    return "\n".join((*MOON_LINES[:at], new, *MOON_LINES[at:])) + "\n"


# (label, text that a row must hold, path in the healthy document, new value)
WORKFLOW_MUTATIONS = (
    ("shard job absent", "jobs.shard:", ("jobs", "shard"), DELETE),
    ("shard job not a mapping", "jobs.shard:", ("jobs", "shard"), ["x"]),
    ("shard name", "jobs.shard.name", ("jobs", "shard", "name"), "moon ci"),
    ("fail-fast", "strategy.fail-fast", ("jobs", "shard", "strategy", "fail-fast"), True),
    ("fail-fast 0", "strategy.fail-fast", ("jobs", "shard", "strategy", "fail-fast"), 0),
    ("strategy absent", "strategy.matrix", ("jobs", "shard", "strategy"), DELETE),
    ("dropped shard", "strategy.matrix", ("jobs", "shard", "strategy", "matrix", "shard"), ["iam", "agent-host", "gateway", "rest"]),
    ("shard order", "strategy.matrix", ("jobs", "shard", "strategy", "matrix", "shard"), ["agent-host", "iam", "gateway", "sandbox", "rest"]),
    ("matrix include", "strategy.matrix", ("jobs", "shard", "strategy", "matrix", "include"), []),
    ("matrix exclude", "strategy.matrix", ("jobs", "shard", "strategy", "matrix", "exclude"), [{"shard": "iam"}]),
    ("shard if", "jobs.shard.if", ("jobs", "shard", "if"), False),
    ("shard needs", "jobs.shard.needs", ("jobs", "shard", "needs"), []),
    ("shard continue-on-error", "jobs.shard.continue-on-error", ("jobs", "shard", "continue-on-error"), False),
    ("shard steps not a list", "jobs.shard.steps", ("jobs", "shard", "steps"), {"a": 1}),
    ("step not a mapping", "jobs.shard.steps", ("jobs", "shard", "steps", 0), "run"),
    ("check step absent", "shard check step must exist once", (*CHECK_STEP, "name"), "other"),
    ("check step twice", "shard check step must exist once", (*MOON_STEP, "name"), "Shard check (every ci task is in exactly one job)"),
    ("check step if", "shard check step.if", (*CHECK_STEP, "if"), False),
    ("check step continue-on-error", "shard check step.continue-on-error", (*CHECK_STEP, "continue-on-error"), False),
    ("moon step absent", "moon step must exist once", (*MOON_STEP, "name"), "other"),
    ("moon step twice", "moon step must exist once", (*CHECK_STEP, "name"), "moon ci (affected graph)"),
    ("moon step if", "moon step.if", (*MOON_STEP, "if"), False),
    ("moon step continue-on-error", "moon step.continue-on-error", (*MOON_STEP, "continue-on-error"), False),
    ("SHARD literal", "moon step.env must be", (*MOON_STEP, "env", "SHARD"), "rest"),
    ("SHARD absent", "moon step.env must be", (*MOON_STEP, "env"), DELETE),
    ("final job absent", "jobs.ci:", ("jobs", "ci"), DELETE),
    ("final job not a mapping", "jobs.ci:", ("jobs", "ci"), "x"),
    ("final name", "jobs.ci.name", ("jobs", "ci", "name"), "ci"),
    ("final needs", "jobs.ci.needs", ("jobs", "ci", "needs"), ["shard", "other"]),
    ("final needs absent", "jobs.ci.needs", ("jobs", "ci", "needs"), DELETE),
    ("final if success", "jobs.ci.if", ("jobs", "ci", "if"), "success()"),
    ("final if absent", "jobs.ci.if", ("jobs", "ci", "if"), DELETE),
    ("final continue-on-error", "jobs.ci.continue-on-error", ("jobs", "ci", "continue-on-error"), False),
    ("final steps not a list", "jobs.ci.steps", ("jobs", "ci", "steps"), "x"),
    ("final second step", "exactly one step", ("jobs", "ci", "steps"), [{"run": "true"}, {"run": "true"}]),
    ("final RESULT", "final step.env must be", (*FINAL_STEP, "env", "RESULT"), "success"),
    ("final run true", "final step.run", (*FINAL_STEP, "run"), "true"),
    ("final run with more", "final step.run", (*FINAL_STEP, "run"), '[ "$RESULT" = success ] || true'),
    ("final step if", "final step.if", (*FINAL_STEP, "if"), False),
    ("final step continue-on-error", "final step.continue-on-error", (*FINAL_STEP, "continue-on-error"), False),
    ("commit step if", "Validate commit messages (commitlint parity gate)' step.if", (*COMMIT_STEP, "if"), "matrix.shard == 'rest'"),
    ("guard step if", "step.if", (*GUARD_STEP, "if"), "matrix.shard == 'iam'"),
    ("codegen step if absent", "step.if", (*CODEGEN_STEP, "if"), DELETE),
    ("owners step if", "step.if", (*OWNERS_STEP, "if"), False),
    ("codegen step absent", "must exist once", (*CODEGEN_STEP, "name"), "other"),
    ("owners step twice", "step 'CODEOWNERS up-to-date (drift gate)' must exist once in jobs.shard, found 2", (*GUARD_STEP, "name"), "CODEOWNERS up-to-date (drift gate)"),
    ("codegen continue-on-error", "step.continue-on-error", (*CODEGEN_STEP, "continue-on-error"), True),
    ("unknown shard ==", "'rset' is not a shard", (*OTHER_STEP, "if"), "matrix.shard == 'rset'"),
    ("unknown shard !=", "'iam2' is not a shard", (*OTHER_STEP, "if"), "'iam2' != matrix.shard && always()"),
    ("second moon ci job", "jobs.other.name", ("jobs", "other"), {"name": "moon ci"}),
    ("final step shell", "final step.shell", (*FINAL_STEP, "shell"), "true {0}"),
    ("final step directory", "final step.working-directory", (*FINAL_STEP, "working-directory"), "x"),
    ("workflow defaults", "ci.yml.defaults", ("defaults",), {"run": {"shell": "true {0}"}}),
    ("shard defaults", "jobs.shard.defaults", ("jobs", "shard", "defaults"), {}),
    ("final job defaults", "jobs.ci.defaults", ("jobs", "ci", "defaults"), {}),
    ("moon step shell", "moon step.shell", (*MOON_STEP, "shell"), "true {0}"),
    ("check step shell", "shard check step.shell", (*CHECK_STEP, "shell"), "true {0}"),
    *broken_lines("moon run", "moon step.run line", MOON_STEP, MOON_LINES),
    *broken_lines("check run", "shard check step.run line", CHECK_STEP, CHECK_STEP_LINES),
    ("moon run rc=0 before the exit", "must be 'exit \"$rc\"', got 'rc=0'", (*MOON_STEP, "run"), before('exit "$rc"', "rc=0")),
    ("moon run early exit 0", "got 'exit 0'", (*MOON_STEP, "run"), before("rc=0", "exit 0")),
    ("moon run trap", "got \"trap 'exit 0' EXIT\"", (*MOON_STEP, "run"), before("rc=0", "trap 'exit 0' EXIT")),
    ("moon run new main ref", "got 'git update-ref", (*MOON_STEP, "run"),
     before('if [ "$EVENT" = "pull_request" ]; then', "git update-ref refs/remotes/origin/main HEAD")),
    ("moon run second T", "got 'T=(:build)'", (*MOON_STEP, "run"), before(MOON_LINES[2], "T=(:build)")),
    ("moon run T with a command", "moon step.run line 2", (*MOON_STEP, "run"), MOON_RUN.replace(":test)", ":test); exit 0")),
    ("moon run T with an expansion", "moon step.run line 2", (*MOON_STEP, "run"), MOON_RUN.replace(":test)", "$(exit 0))")),
    ("moon run line after the exit", "got 'true'", (*MOON_STEP, "run"), MOON_RUN + "true\n"),
    ("moon run second moon", "got 'moon ci :build'", (*MOON_STEP, "run"), before('exit "$rc"', "moon ci :build")),
    ("moon run exit 0", "got 'exit 0'", (*MOON_STEP, "run"), MOON_RUN.replace('\nexit "$rc"', "\nexit 0")),
    ("check run early exit 0", "got 'exit 0'", (*CHECK_STEP, "run"), "exit 0\n" + CHECK_RUN),
    ("check run last line true", "got 'true'", (*CHECK_STEP, "run"), CHECK_RUN + "true\n"),
    ("moon run absent", "moon step.run", (*MOON_STEP, "run"), DELETE),
    ("check run absent", "shard check step.run", (*CHECK_STEP, "run"), DELETE),
    # The keys that can lose a result. `SHELLOPTS: noexec` makes bash run nothing and exit 0.
    ("EVENT literal", "moon step.env must be", (*MOON_STEP, "env", "EVENT"), "push"),
    ("BEFORE literal", "moon step.env must be", (*MOON_STEP, "env", "BEFORE"), "HEAD"),
    ("BEFORE absent", "moon step.env must be", (*MOON_STEP, "env", "BEFORE"), DELETE),
    ("moon step SHELLOPTS", "moon step.env must be", (*MOON_STEP, "env", "SHELLOPTS"), "noexec"),
    ("moon step id", "moon step.id", (*MOON_STEP, "id"), "other"),
    ("moon step directory", "moon step.working-directory", (*MOON_STEP, "working-directory"), "x"),
    ("check step directory", "shard check step.working-directory", (*CHECK_STEP, "working-directory"), "x"),
    ("check step env", "shard check step.env", (*CHECK_STEP, "env"), {"SHELLOPTS": "noexec"}),
    ("shard SHELLOPTS", "jobs.shard.env.SHELLOPTS", ("jobs", "shard", "env", "SHELLOPTS"), "noexec"),
    ("shard MOON_BASE", "jobs.shard.env.MOON_BASE", ("jobs", "shard", "env", "MOON_BASE"), "HEAD"),
    ("shard moon namespace", "jobs.shard.env.MOON_BUILTIN_REGISTRY_NAMESPACE must be",
     ("jobs", "shard", "env", "MOON_BUILTIN_REGISTRY_NAMESPACE"), "other"),
    ("shard proto namespace", "jobs.shard.env.PROTO_BUILTIN_REGISTRY_NAMESPACE must be",
     ("jobs", "shard", "env", "PROTO_BUILTIN_REGISTRY_NAMESPACE"), "${{ vars.X }}"),
    ("shard env expression", "jobs.shard.env must be a mapping", ("jobs", "shard", "env"), "${{ fromJSON(vars.X) }}"),
    ("shard container", "jobs.shard.container", ("jobs", "shard", "container"), "x"),
    ("final step SHELLOPTS", "final step.env must be", (*FINAL_STEP, "env", "SHELLOPTS"), "noexec"),
    ("shard test runner", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER is unknown: add it to SHARD_ENV_NAMES",
     ("jobs", "shard", "env", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER"), "true"),
    ("commit step SHELLOPTS", "step.env must be", (*COMMIT_STEP, "env", "SHELLOPTS"), "noexec"),
    ("commit step BASE", "step.env must be", (*COMMIT_STEP, "env", "BASE"), "HEAD"),
    ("guard step env", "step.env must be absent", (*GUARD_STEP, "env"), {"SHELLOPTS": "noexec"}),
    ("codegen step shell", "step.shell must be absent", (*CODEGEN_STEP, "shell"), "true {0}"),
    ("owners step directory", "step.working-directory must be absent", (*OWNERS_STEP, "working-directory"), "x"),
    ("final job env", "jobs.ci.env", ("jobs", "ci", "env"), {"SHELLOPTS": "noexec"}),
    ("final job container", "jobs.ci.container", ("jobs", "ci", "container"), "x"),
    ("workflow env", "ci.yml.env", ("env",), {"SHELLOPTS": "noexec"}),
)


def load_yaml(text: str):
    """PyYAML is imported here only: `--write-plan` runs with plain python3."""
    import yaml

    try:
        return yaml.safe_load(text)
    except yaml.YAMLError as error:
        raise PlanError(f"YAML does not parse: {error}") from error


def mutate(doc, path, value):
    """A copy of `doc` with one change."""
    changed = copy.deepcopy(doc)
    node = changed
    for key in path[:-1]:
        node = node[key]
    if value is DELETE:
        del node[path[-1]]
    else:
        node[path[-1]] = value
    return changed


def self_test() -> list[str]:
    """Return the failure messages. An empty list is a pass."""
    failures: list[str] = []

    def expect(label, check):
        try:
            if not check():
                failures.append(f"{label}: wrong result")
        except Exception as error:  # a crash is a failure of this row only
            failures.append(f"{label}: {type(error).__name__}: {error}")

    def rejects(label, needle, call):
        try:
            call()
        except PlanError as error:
            if needle not in str(error):
                failures.append(f"{label}: message does not name {needle!r}: {error}")
        except Exception as error:
            failures.append(f"{label}: {type(error).__name__}: {error}")
        else:
            failures.append(f"{label}: no PlanError")

    def reports(label, needle, rows):
        expect(label, lambda: any(needle in row for row in rows()))

    def jobs():
        return build_jobs(fixture(), TARGETS)

    expect("job iam", lambda: jobs()[0] == ["paigasus-iam-rs:test"])
    expect("job agent-host", lambda: jobs()[1] == ["paigasus-agent-host-rs:test", "paigasus-egress-proxy-rs:test"])
    expect("job gateway", lambda: jobs()[2] == ["paigasus-gateway-core-rs:test", "paigasus-gateway-rs:test"])
    expect("job sandbox", lambda: jobs()[3] == ["paigasus-agent-host-rs:sandbox-e2e"])
    expect("job rest", lambda: jobs()[4] == ["repo:deny", "x-rs:build", "x-ts:test-e2e"])
    expect("plan", lambda: render_plan(jobs(), "gateway") == {"pipeline": {"jobTotal": 5, "job": 2}, "targets": {"jobs": jobs()}})

    def table(**changes):
        return {**SHARDS, **changes}

    def without(pid, name):
        eligible = fixture()
        del eligible[pid][name]
        return eligible

    def ineligible(pid, name):
        eligible = fixture()
        eligible[pid][name] = False
        return eligible

    def only_heavy():
        eligible = fixture()
        del eligible["repo"], eligible["x-ts"], eligible["x-rs"]
        return eligible

    iam = "paigasus-iam-rs:test"
    rejects("unknown shard", "no-such-shard", lambda: render_plan(jobs(), "no-such-shard"))
    rejects("heavy task absent", iam, lambda: build_jobs(without("paigasus-iam-rs", "test"), TARGETS))
    rejects("heavy task not eligible", iam, lambda: build_jobs(ineligible("paigasus-iam-rs", "test"), TARGETS))
    rejects("task in two shards", iam, lambda: build_jobs(fixture(), TARGETS, table(gateway=(iam,))))
    rejects("empty shard", "gateway", lambda: build_jobs(fixture(), TARGETS, table(gateway=())))
    rejects("empty rest", "rest", lambda: build_jobs(only_heavy(), ["test", "sandbox-e2e"]))
    rejects("unmatched target", "nope", lambda: build_jobs(fixture(), [*TARGETS, "nope"]))
    rejects("test-e2e outside rest", "x-ts:test-e2e", lambda: build_jobs(fixture(), TARGETS, table(iam=(iam, "x-ts:test-e2e"))))
    rejects("entry in rest", "computed", lambda: build_jobs(fixture(), TARGETS, table(rest=("repo:deny",))))

    # Raw Moon JSON: a task with no `options` is eligible, so it stays in `rest`.
    def raw_rest():
        raw = {pid: {name: {"options": {"runInCI": ok}} for name, ok in row.items()} for pid, row in fixture().items()}
        del raw["x-rs"]["build"]["options"]
        return build_jobs(_eligibility(raw), TARGETS)[4]

    expect("absent options", lambda: "x-rs:build" in raw_rest())

    # The affected filter.
    def answer(text):
        """A stand-in for subprocess.run that also holds the arguments of its last call."""
        def run(argv, **options):
            run.argv, run.options = argv, options
            return subprocess.CompletedProcess(argv, 0, stdout=text, stderr="")

        return run

    def no_query(*_args, **_options):
        raise AssertionError("the query must not run")

    two = '{"tasks": {"x-rs": {"build": {}, "lint": {}}, "paigasus-iam-rs": {"test": {}}}}'
    expect("affected tasks", lambda: affected_tasks("b", answer(two)) == {"x-rs:build", "x-rs:lint", iam})
    expect("affected nothing", lambda: affected_tasks("b", answer('{"tasks": {}}')) == set())
    expect("filtered jobs", lambda: filter_jobs(jobs(), {"x-rs:build", "x-rs:lint", iam}) == [[iam], [], [], [], ["x-rs:build"]])
    rejects("empty base", "--base is empty", lambda: affected_tasks("", no_query))
    for label, text in (("no tasks key", '{"options": {}}'), ("tasks null", '{"tasks": null}'), ("tasks a list", '{"tasks": []}'),
                        ("answer a list", "[]"), ("project a list", '{"tasks": {"x-rs": ["build"]}}')):
        rejects(f"affected {label}", "no usable key `tasks`", lambda text=text: affected_tasks("b", answer(text)))

    def query_call():
        run = answer(two)
        affected_tasks("some-rev", run)
        options = run.options
        return (
            run.argv == ("moon", "query", "tasks", "--affected", "--downstream", "direct")
            and options["env"]["MOON_BASE"] == "some-rev"
            and options["stdin"] == subprocess.DEVNULL
            and options["check"] is True
        )

    expect("affected query call", query_call)

    # The whole `--write-plan` mode, with stand-ins for both Moon calls.
    def raw_tasks():
        return {pid: {name: {"options": {"runInCI": ok}} for name, ok in row.items()} for pid, row in fixture().items()}

    def written(base, run, payload=raw_tasks, targets=TARGETS):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "plan.json")
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    write_plan(str(path), "rest", [f":{name}" for name in targets], base, payload, run)
            except Exception:
                if path.exists():
                    raise AssertionError("a plan was written after an error") from None
                raise
            return json.loads(path.read_text(encoding="utf-8"))

    def failed_query(argv, **_options):
        raise subprocess.CalledProcessError(1, argv)

    def raises(kind, call):
        try:
            call()
        except kind:
            return True
        return False

    def clean_base():
        if "MOON_BASE" in os.environ:
            raise AssertionError("MOON_BASE reached the call")
        return raw_tasks()

    def without_base():
        os.environ["MOON_BASE"] = "stale"
        try:
            return written(None, no_query, clean_base)
        finally:
            os.environ.pop("MOON_BASE", None)

    expect("write filtered", lambda: written("b", answer(two)) == render_plan([[iam], [], [], [], ["x-rs:build"]], "rest"))

    # The guard for a wrong but valid answer: no task of `rest`, but git shows a change.
    def guarded(tasks, merge_base=(0, "m\n"), diff="README.md\n", diff_from="m"):
        """A stand-in for the query and the two git calls."""
        def run(argv, **options):
            if argv == AFFECTED_QUERY:
                return subprocess.CompletedProcess(argv, 0, stdout=tasks, stderr="")
            if argv == ("git", "merge-base", "b", "HEAD"):
                return subprocess.CompletedProcess(argv, merge_base[0], stdout=merge_base[1], stderr="bad object")
            if argv == ("git", "diff", "--name-only", diff_from, "HEAD", "--") and options.get("check") is True:
                return subprocess.CompletedProcess(argv, 0, stdout=diff, stderr="")
            raise AssertionError(f"unexpected call {argv}")

        return run

    none = '{"tasks": {}}'
    only_iam = '{"tasks": {"paigasus-iam-rs": {"test": {}}}}'
    expect("write empty job", lambda: job_of(written("b", guarded(none, diff=""))) == [])
    rejects("guard empty answer", "selects no task of `rest`", lambda: written("b", guarded(none)))
    rejects("guard only a heavy task", "selects no task of `rest`", lambda: written("b", guarded(only_iam)))
    expect("guard no merge base, equal", lambda: job_of(written("b", guarded(none, (1, ""), "", "b"))) == [])
    rejects("guard no merge base, change", "selects no task of `rest`", lambda: written("b", guarded(none, (1, ""), diff_from="b")))
    rejects("guard git error", "exited 128", lambda: written("b", guarded(none, (128, ""))))
    expect("write without base", lambda: without_base() == render_plan(jobs(), "rest"))
    rejects("write empty base", "--base is empty", lambda: written("", no_query))
    rejects("full table before the query", "nope", lambda: written("b", no_query, targets=[*TARGETS, "nope"]))
    expect("write after a query error", lambda: raises(subprocess.CalledProcessError, lambda: written("b", failed_query)))
    expect("write after no JSON", lambda: raises(json.JSONDecodeError, lambda: written("b", answer("moon: hello"))))

    # The run control. x-rs:test needs x-rs:build (an object), which needs y-rs:gen (a string).
    graph = {"x-rs": {"test": {"deps": [{"target": "x-rs:build", "args": []}]}, "build": {"deps": ["y-rs:gen"]}, "lint": {}}, "y-rs": {"gen": {}}}
    all_three = ("x-rs:test", "x-rs:build", "y-rs:gen")

    def ran(tasks, **status):
        """A report. `status` maps a task name (the part after the colon) to a status."""
        actions = [{"label": "SyncWorkspace", "status": "passed"}]
        return {"actions": actions + [{"label": f"RunTask({task})", "status": status.get(task.split(":")[1], "passed")} for task in tasks]}

    def run_rows(tasks, report, moon_exit=0):
        return compare_run(render_plan([tasks, ["x-rs:lint"]], "a", {"a": (), "b": ()}), report, graph, moon_exit)

    expect("run equal", lambda: run_rows(["x-rs:test"], ran(all_three, gen="cached")) == [])
    expect("run empty job", lambda: run_rows([], None) == [])
    reports("run empty job with report", "there is a Moon report", lambda: run_rows([], ran([])))
    for code in (0, 1):
        reports(f"run without report {code}", "there is no Moon report", lambda code=code: run_rows(["x-rs:test"], None, code))
        reports(f"run missing dependency {code}", "y-rs:gen is in the plan", lambda code=code: run_rows(["x-rs:test"], ran(all_three[:2]), code))
        reports(f"run missing task {code}", "x-rs:test is in the plan", lambda code=code: run_rows(["x-rs:test"], ran(all_three[1:]), code))
        reports(f"run extra task {code}", "x-rs:lint is in the report", lambda code=code: run_rows(["x-rs:test"], ran((*all_three, "x-rs:lint")), code))
    expect("run skipped after a failure", lambda: run_rows(["x-rs:test"], ran(all_three, build="failed", test="skipped"), 1) == [])
    for status in ("skipped", "failed", "aborted", "timed-out", "invalid", None):
        reports(f"run {status} with exit 0", f"x-rs:test is {status}", lambda status=status: run_rows(["x-rs:test"], ran(all_three, test=status)))
    rejects("run unknown task", "x-rs:nope", lambda: run_rows(["x-rs:nope"], ran(all_three)))
    rejects("run no actions", "no usable key `actions`", lambda: run_rows(["x-rs:test"], {}))
    rejects("run bad dependency", "has no target", lambda: with_deps(["a:b"], {"a": {"b": {"deps": [{"id": "x"}]}}}))
    for label, plan in (("no pipeline", {"targets": {"jobs": [[]]}}), ("job out of range", {"pipeline": {"job": 1}, "targets": {"jobs": [[]]}}),
                        ("negative job", {"pipeline": {"job": -1}, "targets": {"jobs": [[]]}}), ("a list", []),
                        ("job not a list", {"pipeline": {"job": 0}, "targets": {"jobs": ["x"]}})):
        rejects(f"plan {label}", "plan", lambda plan=plan: job_of(plan))

    # The exit codes of the two modes, with real files.
    def mode(plan, report=None, *flags):
        with tempfile.TemporaryDirectory() as folder:
            paths = [str(Path(folder, name)) for name in ("plan.json", "report.json")]
            for path, text in zip(paths, (plan, report), strict=True):
                if text is not None:
                    Path(path).write_text(text, encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return main(["--check-run", *paths, *flags] if flags else ["--is-empty", paths[0]])

    empty, full = (json.dumps(render_plan([tasks], "a", {"a": ()})) for tasks in ([], ["x-rs:test"]))
    for label, want, args in (
        ("is-empty empty", 0, (empty,)), ("is-empty full", 1, (full,)), ("is-empty no plan", 2, (None,)), ("is-empty bad plan", 2, ("{",)),
        ("check-run empty", 0, (empty, None, "--moon-exit", "0")), ("check-run empty with report", 3, (empty, '{"actions": []}', "--moon-exit", "0")),
        ("check-run no report", 3, (full, None, "--moon-exit", "0")), ("check-run no plan", 2, (None, None, "--moon-exit", "0")),
        ("check-run bad report", 2, (full, "{", "--moon-exit", "0")),
    ):
        expect(label, lambda want=want, args=args: mode(*args) == want)

    # check_plan. The floor is an argument, so these rows bring their own `repo:actionlint`.
    def linted():
        eligible = fixture()
        eligible["repo"]["actionlint"] = True
        return eligible

    lint_targets = [*TARGETS, "actionlint"]
    floor = ["repo:actionlint"]

    def plan_rows(change=lambda jobs: None, eligible=None):
        planned = build_jobs(linted(), lint_targets)
        change(planned)
        return check_plan(planned, eligible or linted(), lint_targets, floor)

    expect("plan healthy", lambda: plan_rows() == [])
    reports("plan dropped task", "x-rs:build is in no job", lambda: plan_rows(lambda j: j[4].remove("x-rs:build")))
    reports("plan duplicated task", "is in 2 jobs", lambda: plan_rows(lambda j: j[4].append(iam)))
    reports("plan extra task", "x-rs:test is not", lambda: plan_rows(lambda j: j[4].append("x-rs:test")))
    reports("plan job count", "jobs", lambda: plan_rows(lambda j: j.pop()))

    def move_floor(jobs):
        jobs[4].remove("repo:actionlint")
        jobs[0].append("repo:actionlint")

    reports("plan floor not in rest", "floor task repo:actionlint", lambda: plan_rows(move_floor))

    def floor_only():
        eligible = linted()
        del eligible["repo"]["actionlint"]
        return plan_rows(lambda j: j[4].remove("repo:actionlint"), eligible)

    expect("plan floor only", lambda: floor_only() == ["floor task repo:actionlint is not in shard `rest`"])
    expect("real floor", lambda: {"repo:actionlint", *(f"repo:{name}" for name in REQUIRED_REPO_TASKS)} == set(repo_floor()))

    # check_selection: the job that each shard reads from its plan.
    deny = ["repo:deny"]

    def wrong(change):
        def render(planned, shard):
            plan = copy.deepcopy(render_plan(planned, shard))
            change(plan, shard)
            return plan

        return render

    def off_by_one(name):
        def change(plan, shard):
            if shard == name:
                plan["pipeline"]["job"] = (plan["pipeline"]["job"] + 1) % len(SHARDS)

        return wrong(change)

    expect("selection healthy", lambda: check_selection(jobs(), deny) == [])
    for name in SHARDS:
        reports(f"selection {name}", f"shard {name}:", lambda name=name: check_selection(jobs(), deny, off_by_one(name)))
    reports("selection jobTotal", "jobTotal", lambda: check_selection(jobs(), deny, wrong(lambda p, s: p["pipeline"].update(jobTotal=4))))
    reports("selection targets", "targets.jobs", lambda: check_selection(jobs(), deny, wrong(lambda p, s: p["targets"]["jobs"].pop())))
    # A render that changes the list object of its caller, not a copy.
    def grow(planned, shard):
        planned[-1].append("x-rs:lint")
        return render_plan(planned, shard)

    reports("selection shared list", "targets.jobs", lambda: check_selection(jobs(), deny, grow))
    reports("selection list", "shard iam: selects", lambda: check_selection([["x"], *jobs()[1:]], deny))
    reports("selection floor", "floor task repo:nope", lambda: check_selection(jobs(), ["repo:nope"]))

    # check_workflow.
    expect("workflow healthy", lambda: check_workflow(load_yaml(HEALTHY)) == [])
    expect("needs scalar", lambda: check_workflow(mutate(load_yaml(HEALTHY), ("jobs", "ci", "needs"), "shard")) == [])
    for label, document in (("no document", None), ("no jobs", {}), ("jobs a list", {"jobs": []})):
        reports(label, "`jobs`", lambda document=document: check_workflow(document))
    for label, needle, path, value in WORKFLOW_MUTATIONS:
        reports(label, needle, lambda path=path, value=value: check_workflow(mutate(load_yaml(HEALTHY), path, value)))

    # Real YAML text: other spellings of the same key.
    anchor = "      - name: moon ci (affected graph)\n"
    for label, line in (("quoted if", '        "if": false\n'), ("spaced if", "        if : false\n")):
        text = HEALTHY.replace(anchor, anchor + line)
        reports(label, "moon step.if", lambda text=text: check_workflow(load_yaml(text)))
    check_at = HEALTHY.index("      - name: Shard check")
    moon_at = HEALTHY.index(anchor)
    final_at = HEALTHY.index("  ci:\n")
    swapped = HEALTHY[:check_at] + HEALTHY[moon_at:final_at] + HEALTHY[check_at:moon_at] + HEALTHY[final_at:]
    reports("check after moon", "before the moon step", lambda: check_workflow(load_yaml(swapped)))
    return failures


def repo_floor() -> list[str]:
    """Tasks that must be in `rest`, whatever the two task readers find."""
    return [f"repo:{name}" for name in (*REQUIRED_REPO_TASKS, "actionlint")]


def check_plan(jobs: list[list[str]], eligible: dict[str, dict[str, bool]], targets: list[str], floor: list[str]) -> list[str]:
    """Compare the plan with a second reader of the task list. Do not use `build_jobs` here."""
    if len(jobs) != len(SHARDS):
        return [f"plan: {len(jobs)} jobs, but the table has {len(SHARDS)} shards"]
    wanted = {f"{pid}:{name}" for pid, row in eligible.items() for name, ok in row.items() if ok and name in targets}
    count = Counter(task for tasks in jobs for task in tasks)
    rows = [f"plan: {task} is in no job" for task in sorted(wanted - count.keys())]
    rows += [f"plan: {task} is not a CI task" for task in sorted(count.keys() - wanted)]
    rows += [f"plan: {task} is in {n} jobs" for task, n in sorted(count.items()) if n > 1]
    rest = jobs[list(SHARDS).index("rest")]
    rows += [f"floor task {task} is not in shard `rest`" for task in floor if task not in rest]
    return rows


def check_selection(jobs: list[list[str]], floor: list[str], render=None, shards=SHARDS) -> list[str]:
    """Render the plan of each shard and compare the job that it selects with a literal."""
    rows = []
    # A copy: the plan holds the list object `jobs`, so a render that changes it would compare equal.
    wanted = copy.deepcopy(jobs)
    for position, (name, entry) in enumerate(shards.items()):
        plan = (render or render_plan)(jobs, name)
        total, index = plan["pipeline"]["jobTotal"], plan["pipeline"]["job"]
        planned = plan["targets"]["jobs"]
        if total != len(shards):
            rows.append(f"shard {name}: jobTotal is {total}, not {len(shards)}")
        if planned != wanted:
            rows.append(f"shard {name}: targets.jobs of the plan is not the job list")
        if index != position:
            rows.append(f"shard {name}: job is {index}, not {position}")
        selected = planned[index] if 0 <= index < len(planned) else []
        if name == "rest":
            rows += [f"shard rest: floor task {task} is not selected" for task in floor if task not in selected]
        elif selected != sorted(entry):
            rows.append(f"shard {name}: selects {selected}, not {sorted(entry)}")
    return rows


def check_workflow(doc: dict, shards=SHARDS) -> list[str]:
    """The rows for a parsed ci.yml. A shape that cannot be read is a row, not a crash."""
    jobs = doc.get("jobs") if isinstance(doc, dict) else None
    if not isinstance(jobs, dict):
        return ["ci.yml: `jobs` is not a mapping"]
    rows: list[str] = []

    def exact(where, mapping, key, want):
        got = mapping.get(key) if isinstance(mapping, dict) else None
        if type(got) is not type(want) or got != want:
            rows.append(f"{where}.{key} must be {want!r}, got {got!r}")

    def absent(where, mapping, *keys):
        rows.extend(f"{where}.{key} must be absent" for key in keys if key in mapping)

    def job(job_id):
        value = jobs.get(job_id)
        if not isinstance(value, dict):
            rows.append(f"jobs.{job_id}: missing or not a mapping")
            return None
        return value

    def steps_of(job_id, value):
        steps = value.get("steps")
        if not isinstance(steps, list) or not all(isinstance(step, dict) for step in steps):
            rows.append(f"jobs.{job_id}.steps must be a list of mappings")
            return None
        return steps

    def exact_run(label, step, want):
        """Report the first line that differs. An item of `want` is a text or a pattern."""
        run = step.get("run")
        if not isinstance(run, str):
            rows.append(f"{label}.run is missing or not a text")
            return
        lines = run.splitlines()
        for number, (line, item) in enumerate(itertools.zip_longest(lines, want), 1):
            pattern = isinstance(item, re.Pattern)
            if line is None or not (item.fullmatch(line) if pattern else item == line):
                shown = f"a match of {item.pattern!r}" if pattern else repr(item)
                rows.append(f"{label}.run line {number} must be {shown}, got {line!r}")
                return

    def named_step(steps, label, name, *keys):
        found = [index for index, step in enumerate(steps) if step.get("name") == name]
        if len(found) != 1:
            rows.append(f"the {label} must exist once in jobs.shard, found {len(found)} (name {name!r})")
            return None
        step = steps[found[0]]
        absent(label, step, *sorted(str(key) for key in step.keys() - {"name", "run", *keys}))
        return found[0]

    shard = job("shard")
    if shard is not None:
        exact("jobs.shard", shard, "name", "moon ci (${{ matrix.shard }})")
        strategy = shard.get("strategy")
        exact("jobs.shard.strategy", strategy, "fail-fast", False)
        exact("jobs.shard.strategy", strategy, "matrix", {"shard": list(shards)})
        absent("jobs.shard", shard, "if", "needs", "continue-on-error", "defaults", "container")
        env = shard.get("env", {})
        if isinstance(env, dict):
            rows.extend(
                f"jobs.shard.env.{key} is unknown: add it to SHARD_ENV_NAMES in ci/ci-shards/shards.py, "
                "only if it cannot make a step pass without its work"
                for key in sorted(str(key) for key in env)
                if key not in SHARD_ENV_NAMES and key not in SHARD_ENV_VALUES
            )
            rows.extend(
                f"jobs.shard.env.{key} must be {value!r}, found {env[key]!r}"
                for key, value in SHARD_ENV_VALUES.items()
                if key in env and env[key] != value
            )
        else:
            rows.append(f"jobs.shard.env must be a mapping, got {env!r}")
        steps = steps_of("shard", shard)
        if steps is not None:
            check_at = named_step(steps, "shard check step", CHECK_STEP_NAME)
            moon_at = named_step(steps, "moon step", MOON_STEP_NAME, "id", "env")
            if check_at is not None and moon_at is not None and check_at > moon_at:
                rows.append("the shard check step must be before the moon step")
            if moon_at is not None:
                exact("moon step", steps[moon_at], "id", "moon_ci")
                exact("moon step", steps[moon_at], "env", MOON_STEP_ENV)
                exact_run("moon step", steps[moon_at], MOON_STEP_LINES)
            if check_at is not None:
                exact_run("shard check step", steps[check_at], CHECK_STEP_LINES)
            for step in steps:
                name = step.get("name")
                if name in SHARD_IF_STEPS:
                    continue
                for match in SHARD_LITERAL_RE.finditer(str(step.get("if", ""))):
                    literal = match[1] if match[1] is not None else match[2]
                    if literal not in shards:
                        rows.append(f"jobs.shard step {name!r}: {literal!r} is not a shard")
            for name, condition in SHARD_IF_STEPS.items():
                found = [step for step in steps if step.get("name") == name]
                if len(found) != 1:
                    rows.append(f"step {name!r} must exist once in jobs.shard, found {len(found)}")
                    continue
                exact(f"step {name!r} step", found[0], "if", condition)
                known = {"name", "if", "run"}
                if name in SHARD_IF_ENV:
                    known.add("env")
                    exact(f"step {name!r} step", found[0], "env", SHARD_IF_ENV[name])
                absent(f"step {name!r} step", found[0], *sorted(str(key) for key in found[0].keys() - known))

    for job_id, value in jobs.items():
        if job_id != "ci" and isinstance(value, dict) and value.get("name") == "moon ci":
            rows.append(f"jobs.{job_id}.name: only the job `ci` can have the name `moon ci`")
    absent("ci.yml", doc, "defaults", "env")

    final = job("ci")
    if final is not None:
        exact("jobs.ci", final, "name", "moon ci")
        if final.get("needs") not in (["shard"], "shard"):
            rows.append(f"jobs.ci.needs must be ['shard'], got {final.get('needs')!r}")
        exact("jobs.ci", final, "if", "always()")
        absent("jobs.ci", final, "continue-on-error", "defaults", "env", "container")
        steps = steps_of("ci", final)
        if steps is not None and len(steps) != 1:
            rows.append(f"jobs.ci.steps must have exactly one step, found {len(steps)}")
        elif steps is not None:
            step = steps[0]
            exact("final step", step, "env", {"RESULT": "${{ needs.shard.result }}"})
            run = step.get("run")
            exact("final step", {"run": run.strip() if isinstance(run, str) else run}, "run", '[ "$RESULT" = success ]')
            absent("final step", step, *sorted(str(key) for key in step.keys() - {"name", "env", "run"}))
    return rows


def real_inputs() -> tuple[dict[str, dict[str, bool]], list[str], dict]:
    """(eligibility, the targets of `T`, the parsed ci.yml) of this repository."""
    os.environ["PROTO_REPORTER"] = "text"
    os.chdir(ROOT)
    text = read_input(CI_YML, ".github/workflows/ci.yml")
    return _eligibility(moon_payload()), parse_t(text), load_yaml(text)


def check() -> list[str]:
    eligible, targets, doc = real_inputs()
    # The workflow rows are printed first, so a plan error cannot hide them.
    rows = check_workflow(doc)
    for row in rows:
        print(f"FAIL {row}", file=sys.stderr)
    jobs = build_jobs(eligible, targets)
    plan_rows = check_plan(jobs, eligible, targets, repo_floor()) + check_selection(jobs, repo_floor())
    for row in plan_rows:
        print(f"FAIL {row}", file=sys.stderr)
    return rows + plan_rows


def negative_control() -> list[str]:
    """Break the real plan and the healthy document in memory. Each break must give a row."""
    eligible, targets, _ = real_inputs()
    jobs = build_jobs(eligible, targets)
    floor = repo_floor()
    failures = [f"the real plan is not clean: {row}" for row in check_plan(jobs, eligible, targets, floor)]
    failures += [f"the real selection is not clean: {row}" for row in check_selection(jobs, floor)]

    def clamped(planned, shard):
        plan = render_plan(planned, shard)
        plan["pipeline"]["job"] = min(plan["pipeline"]["job"], 2)
        return plan

    if not any("shard rest: job is 2" in row for row in check_selection(jobs, floor, clamped)):
        failures.append("not reported: wrong job index")
    # The run control, on the real plan of `rest`.
    projects = moon_payload()
    rest_plan = render_plan(jobs, "rest")
    tasks = sorted(with_deps(jobs[-1], projects))
    runs = (
        ("clean run", None, tasks),
        ("lost task", "is not in the report", tasks[1:]),
        ("heavy task in rest", f"{jobs[0][0]} is in the report", [*tasks, jobs[0][0]]),
    )
    for label, needle, ran in runs:
        report = {"actions": [{"label": f"RunTask({task})", "status": "passed"} for task in ran]}
        rows = compare_run(rest_plan, report, projects, 0)
        if (rows != []) if needle is None else not any(needle in row for row in rows):
            failures.append(f"run control: wrong result for: {label}")
    healthy = load_yaml(HEALTHY)
    failures += [f"the healthy document is not clean: {row}" for row in check_workflow(healthy)]

    rest = list(SHARDS).index("rest")

    def changed(change):
        copied = copy.deepcopy(jobs)
        change(copied)
        return copied

    without_lint = copy.deepcopy(eligible)
    without_lint.get("repo", {}).pop("actionlint", None)
    moved = jobs[0][0]
    plans = (
        ("dropped task", "is in no job", changed(lambda j: j[rest].pop()), eligible),
        ("duplicated task", "is in 2 jobs", changed(lambda j: j[rest].append(moved)), eligible),
        ("unknown task", "is not a CI task", changed(lambda j: j[rest].append("no:such-task")), eligible),
        ("floor task in neither reader", "floor task repo:actionlint",
         changed(lambda j: j[rest].remove("repo:actionlint") if "repo:actionlint" in j[rest] else None), without_lint),
    )
    for label, needle, plan, table in plans:
        if not any(needle in row for row in check_plan(plan, table, targets, floor)):
            failures.append(f"not reported: {label}")
    for label, needle, path, value in WORKFLOW_MUTATIONS:
        if not any(needle in row for row in check_workflow(mutate(healthy, path, value))):
            failures.append(f"not reported: {label}")
    if not failures:
        print(f"negative control: {len(plans) + len(runs) + len(WORKFLOW_MUTATIONS)} mutations reported")
    return failures


def write_plan(path: str, shard: str, args: list[str], base: str | None = None, payload=moon_payload, run=subprocess.run) -> None:
    bad = [arg for arg in args if not arg.startswith(":") or len(arg) == 1]
    if bad or not args:
        raise PlanError(f"targets must be `:name` arguments, got {bad or 'none'}")
    os.environ["PROTO_REPORTER"] = "text"
    # Only `--base` sets the base. A value from the environment must not reach a Moon call.
    os.environ.pop("MOON_BASE", None)
    # First all rules on the full table, then the filter.
    full = build_jobs(_eligibility(payload()), [arg[1:] for arg in args])
    jobs = full if base is None else filter_jobs(full, affected_tasks(base, run))
    # repo:actionlint has the input `**/*`, so each change selects a task of `rest`.
    if base is not None and not jobs[list(SHARDS).index("rest")] and has_change(base, run):
        raise PlanError(f"git shows a change from {base} to HEAD, but the affected query selects no task of `rest`")
    plan = render_plan(jobs, shard)
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(json.dumps(plan, indent=2) + "\n", encoding="utf-8")
    for name, tasks, table in zip(SHARDS, jobs, full, strict=True):
        print(f"{name}: {len(tasks)} of {len(table)} tasks")
    print(f"tasks of this job ({shard}): {' '.join(job_of(plan)) or 'none'}")


def read_json(path: str):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def check_run(plan_path: str, report_path: str, moon_exit: int) -> list[str]:
    os.environ["PROTO_REPORTER"] = "text"
    plan = read_json(plan_path)
    report = read_json(report_path) if os.path.lexists(report_path) else None
    # The task list is necessary only when there are two sets to compare.
    projects = moon_payload() if job_of(plan) and report is not None else {}
    return compare_run(plan, report, projects, moon_exit)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="shards.py", allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--self-test", action="store_true")
    mode.add_argument("--negative-control", action="store_true")
    mode.add_argument("--write-plan", metavar="FILE")
    mode.add_argument("--is-empty", metavar="PLAN")
    mode.add_argument("--check-run", nargs=2, metavar=("PLAN", "REPORT"))
    parser.add_argument("--shard", metavar="NAME")
    parser.add_argument("--base", metavar="REV")
    parser.add_argument("--moon-exit", type=int, metavar="CODE")
    parser.add_argument("targets", nargs="*", metavar=":TARGET")
    args = parser.parse_args(argv)
    if args.write_plan is not None and args.shard is None:
        parser.error("--write-plan needs --shard")
    if args.check_run is not None and args.moon_exit is None:
        parser.error("--check-run needs --moon-exit")
    try:
        if args.write_plan is not None:
            write_plan(args.write_plan, args.shard, args.targets, args.base)
            return 0
        if args.is_empty is not None:
            return 1 if job_of(read_json(args.is_empty)) else 0
        if args.check_run is not None:
            rows = check_run(*args.check_run, args.moon_exit)
            for row in rows:
                print(f"FAIL {row}", file=sys.stderr)
            print(f"check-run: {len(rows)} differences between the plan and the Moon run")
            return 3 if rows else 0
        if args.self_test:
            failures = self_test()
            for failure in failures:
                print(f"FAIL {failure}", file=sys.stderr)
            print(f"self-test: {len(failures)} failures")
        elif args.negative_control:
            failures = negative_control()
            for failure in failures:
                print(f"FAIL {failure}", file=sys.stderr)
        else:
            failures = check()
            print(f"check: {len(failures)} failures")
        return 3 if failures else 0
    except GateAssertionError as error:
        print(f"shards.py: {error}", file=sys.stderr)
        return 3
    except (PlanError, MoonOutputError, ImportError, OSError, json.JSONDecodeError, subprocess.CalledProcessError) as error:
        detail = " ".join(f"{error} {getattr(error, 'stderr', None) or ''}".split())
        print(f"shards.py: {type(error).__name__}: {detail}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
