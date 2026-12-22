# SPDX-License-Identifier: Apache-2.0
# SMA-1018: split the CI tasks over parallel jobs, write a Moon execution plan and check both.
#
# usage: shards.py --write-plan FILE --shard NAME TARGETS...
#        shards.py --check | --self-test | --negative-control
#
# Exit codes: 0 ok, 2 input or infrastructure error, 3 assertion failure (run.sh maps it to 1).
# CI runs `--write-plan` with plain python3: keep the top-level imports to the standard library
# and ci_targets.py. The other modes also need PyYAML, imported where it is used. run.sh takes
# it from the small project ci/workflow-credentials, which has no package that needs a build.
import argparse
import copy
import json
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "affected-graph"))

from ci_targets import (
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
# A string literal compared with matrix.shard, on either side.
SHARD_LITERAL_RE = re.compile(r"matrix\.shard\s*[=!]=\s*'([^']*)'|'([^']*)'\s*[=!]=\s*matrix\.shard")
CHECK_STEP_LINES = tuple(f"bash ci/ci-shards/run.sh{flag}" for flag in (" --self-test", " --negative-control", ""))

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
        env:
          SHARD: ${{ matrix.shard }}
        run: |
          T=(:build :test)
          python3 ci/ci-shards/shards.py --write-plan plan.json --shard "$SHARD" "${T[@]}"
          moon ci --plan plan.json
      - name: Validate commit messages (commitlint parity gate)
        if: matrix.shard == 'rest' && github.event_name == 'pull_request'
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
"""

DELETE = object()
CHECK_STEP = ("jobs", "shard", "steps", 0)
MOON_STEP = ("jobs", "shard", "steps", 1)
FINAL_STEP = ("jobs", "ci", "steps", 0)
COMMIT_STEP = ("jobs", "shard", "steps", 2)
GUARD_STEP = ("jobs", "shard", "steps", 3)
CODEGEN_STEP = ("jobs", "shard", "steps", 4)
OWNERS_STEP = ("jobs", "shard", "steps", 5)
OTHER_STEP = ("jobs", "shard", "steps", 6)
CHECK_LINES = "bash ci/ci-shards/run.sh --self-test\nbash ci/ci-shards/run.sh --negative-control\nbash ci/ci-shards/run.sh\n"
WRITE_LINE = "python3 ci/ci-shards/shards.py --write-plan plan.json\n"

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
    ("SHARD literal", "moon step.env.SHARD", (*MOON_STEP, "env", "SHARD"), "rest"),
    ("SHARD absent", "moon step.env.SHARD", (*MOON_STEP, "env"), DELETE),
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
    ("final RESULT", "final step.env.RESULT", (*FINAL_STEP, "env", "RESULT"), "success"),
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
    ("moon run without T", "moon step.run", (*MOON_STEP, "run"), WRITE_LINE),
    ("moon run without plan", "moon step.run", (*MOON_STEP, "run"), "T=(:build)\nmoon ci\n"),
    ("moon run commented plan", "moon step.run", (*MOON_STEP, "run"), "T=(:build)\n# " + WRITE_LINE),
    ("moon run absent", "moon step.run", (*MOON_STEP, "run"), DELETE),
    *(
        (f"check run without line {index}", "shard check step.run", (*CHECK_STEP, "run"),
         "".join(line for at, line in enumerate(CHECK_LINES.splitlines(keepends=True)) if at != index))
        for index in range(3)
    ),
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

    def reports(label, needle, rows):
        expect(label, lambda: any(needle in row for row in rows()))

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

    def lines_of(step):
        run = step.get("run")
        return run.splitlines() if isinstance(run, str) else []

    def named_step(steps, label, name):
        found = [index for index, step in enumerate(steps) if step.get("name") == name]
        if len(found) != 1:
            rows.append(f"the {label} must exist once in jobs.shard, found {len(found)} (name {name!r})")
            return None
        absent(label, steps[found[0]], "if", "continue-on-error", "shell")
        return found[0]

    shard = job("shard")
    if shard is not None:
        exact("jobs.shard", shard, "name", "moon ci (${{ matrix.shard }})")
        strategy = shard.get("strategy")
        exact("jobs.shard.strategy", strategy, "fail-fast", False)
        exact("jobs.shard.strategy", strategy, "matrix", {"shard": list(shards)})
        absent("jobs.shard", shard, "if", "needs", "continue-on-error", "defaults")
        steps = steps_of("shard", shard)
        if steps is not None:
            check_at = named_step(steps, "shard check step", CHECK_STEP_NAME)
            moon_at = named_step(steps, "moon step", MOON_STEP_NAME)
            if check_at is not None and moon_at is not None and check_at > moon_at:
                rows.append("the shard check step must be before the moon step")
            if moon_at is not None:
                exact("moon step.env", steps[moon_at].get("env"), "SHARD", "${{ matrix.shard }}")
                # A local text control: this check runs outside the Moon plan.
                lines = [line for line in lines_of(steps[moon_at]) if not line.lstrip().startswith("#")]
                if not any(line.startswith("T=(") for line in lines):
                    rows.append("moon step.run has no line that starts with `T=(`")
                if not any("ci/ci-shards/shards.py --write-plan" in line for line in lines):
                    rows.append("moon step.run does not call `ci/ci-shards/shards.py --write-plan`")
            if check_at is not None:
                lines = lines_of(steps[check_at])
                rows.extend(f"shard check step.run has no line `{want}`" for want in CHECK_STEP_LINES if want not in lines)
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
                absent(f"step {name!r} step", found[0], "continue-on-error")

    for job_id, value in jobs.items():
        if job_id != "ci" and isinstance(value, dict) and value.get("name") == "moon ci":
            rows.append(f"jobs.{job_id}.name: only the job `ci` can have the name `moon ci`")
    absent("ci.yml", doc, "defaults")

    final = job("ci")
    if final is not None:
        exact("jobs.ci", final, "name", "moon ci")
        if final.get("needs") not in (["shard"], "shard"):
            rows.append(f"jobs.ci.needs must be ['shard'], got {final.get('needs')!r}")
        exact("jobs.ci", final, "if", "always()")
        absent("jobs.ci", final, "continue-on-error", "defaults")
        steps = steps_of("ci", final)
        if steps is not None and len(steps) != 1:
            rows.append(f"jobs.ci.steps must have exactly one step, found {len(steps)}")
        elif steps is not None:
            step = steps[0]
            exact("final step.env", step.get("env"), "RESULT", "${{ needs.shard.result }}")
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
        print(f"negative control: {len(plans) + 1 + len(WORKFLOW_MUTATIONS)} mutations reported")
    return failures


def write_plan(path: str, shard: str, args: list[str]) -> None:
    bad = [arg for arg in args if not arg.startswith(":") or len(arg) == 1]
    if bad or not args:
        raise PlanError(f"targets must be `:name` arguments, got {bad or 'none'}")
    os.environ["PROTO_REPORTER"] = "text"
    jobs = build_jobs(_eligibility(moon_payload()), [arg[1:] for arg in args])
    plan = render_plan(jobs, shard)
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(json.dumps(plan, indent=2) + "\n", encoding="utf-8")
    for name, tasks in zip(SHARDS, jobs, strict=True):
        print(f"{name}: {len(tasks)} tasks")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="shards.py")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--self-test", action="store_true")
    mode.add_argument("--negative-control", action="store_true")
    mode.add_argument("--write-plan", metavar="FILE")
    parser.add_argument("--shard", metavar="NAME")
    parser.add_argument("targets", nargs="*", metavar=":TARGET")
    args = parser.parse_args(argv)
    if args.write_plan is not None and args.shard is None:
        parser.error("--write-plan needs --shard")
    try:
        if args.write_plan is not None:
            write_plan(args.write_plan, args.shard, args.targets)
            return 0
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
