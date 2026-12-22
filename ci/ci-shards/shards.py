# SPDX-License-Identifier: Apache-2.0
# SMA-1018: split the CI tasks over parallel jobs and write a Moon execution plan.
#
# usage: shards.py --write-plan FILE --shard NAME TARGETS...
#        shards.py --self-test
#
# Exit codes: 0 ok, 1 self-test failure, 2 input or infrastructure error.
# Keep the imports to the standard library and ci_targets.py: CI runs this with plain python3.
import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "affected-graph"))

from ci_targets import MoonOutputError, _eligibility, moon_payload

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
    rejects("entry in rest", "rest", lambda: build_jobs(fixture(), TARGETS, table(rest=("repo:deny",))))

    # Raw Moon JSON: a task with no `options` is eligible, so it stays in `rest`.
    def raw_rest():
        raw = {pid: {name: {"options": {"runInCI": ok}} for name, ok in row.items()} for pid, row in fixture().items()}
        del raw["x-rs"]["build"]["options"]
        return build_jobs(_eligibility(raw), TARGETS)[4]

    expect("absent options", lambda: "x-rs:build" in raw_rest())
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
    mode.add_argument("--self-test", action="store_true")
    mode.add_argument("--write-plan", metavar="FILE")
    parser.add_argument("--shard", metavar="NAME")
    parser.add_argument("targets", nargs="*", metavar=":TARGET")
    args = parser.parse_args(argv)
    if args.self_test:
        failures = self_test()
        for failure in failures:
            print(f"FAIL {failure}", file=sys.stderr)
        print(f"self-test: {len(failures)} failures")
        return 1 if failures else 0
    if args.shard is None:
        parser.error("--write-plan needs --shard")
    try:
        write_plan(args.write_plan, args.shard, args.targets)
    except (PlanError, MoonOutputError, OSError, json.JSONDecodeError, subprocess.CalledProcessError) as error:
        detail = " ".join(f"{error} {getattr(error, 'stderr', None) or ''}".split())
        print(f"shards.py: {type(error).__name__}: {detail}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
