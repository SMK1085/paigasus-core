# SPDX-License-Identifier: Apache-2.0
"""Process manager of the SMA-1085 test. Commands: setup, up, down, drive [set...], collect.

It uses the functions of `harness/run.py` of SMA-1065.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys

import table  # isort: skip  (it sets the import path, so it is first)

import common
import run

BINARY = "sma-1085-helikon-agent"
PINS = {
    "harness": table.SPIKE_1065 / "pins-harness.txt",
    "strands": table.SPIKE_1065 / "pins-strands.txt",
    "langgraph": table.SPIKE_1065 / "delegation" / "pins-langgraph-d.txt",
}


def setup() -> int:
    uv, cargo = run.find_tool("uv"), run.find_tool("cargo")
    for venv, pins in PINS.items():
        python = run.venv_python(venv)
        if not os.path.exists(python):
            run.run_tool([uv, "venv", "--python", "3.13", str(run.HOME_DIR / "venvs" / venv)])
        run.run_tool(
            [uv, "pip", "install", "--python", python, "--only-binary", ":all:", "--require-hashes", "-r", str(pins)]
        )
    # Cargo writes into its source directory, so it builds a copy.
    build = run.HOME_DIR / "helikon-m"
    shutil.rmtree(build, ignore_errors=True)
    shutil.copytree(table.DIR / "agents" / "helikon", build, copy_function=shutil.copy)
    if (build / "Cargo.lock.pinned").exists():
        shutil.copy(build / "Cargo.lock.pinned", build / "Cargo.lock")
    locked = ["--locked"] if (build / "Cargo.lock").exists() else []
    run.run_tool(
        [cargo, "build", *locked, "-j", "3"], cwd=build, env={**os.environ, "CARGO_TARGET_DIR": str(run.cargo_target())}
    )
    return 0


def argv(agent: table.Agent) -> list[str]:
    if agent.framework == "helikon":
        command = [str(run.cargo_target() / "debug" / BINARY)]
    else:
        venv = "harness" if agent.framework == "hostile" else agent.framework
        command = [run.venv_python(venv), str(table.DIR / "agents" / f"{agent.framework}_m.py")]
    return [
        *command,
        "--name",
        agent.name,
        "--port",
        str(agent.port),
        "--token",
        agent.token,
        "--model-base",
        f"{common.MOCK_URL}/{agent.name}",
        "--gateway-url",
        f"{table.GATEWAY_URL}/mcp",
        *agent.extra,
    ]


def up() -> int:
    for name in ("home", "tmp"):
        (run.HOME_DIR / name).mkdir(parents=True, exist_ok=True)
    python = run.venv_python("harness")
    rows = [
        ("deny", common.DENY_PORT, [python, str(run.HARNESS_DIR / "deny_listener.py")]),
        ("mock", common.MOCK_PORT, [python, str(table.DIR / "mock.py")]),
        # The gateway is first: the agents read the tool list at their start.
        ("gateway", table.GATEWAY_PORT, [python, str(table.DIR / "gateway.py")]),
        *((a.name, a.port, argv(a)) for a in table.AGENTS.values()),
    ]
    if busy := [port for _, port, _ in rows if run.accepts(port)]:
        print(f"up: port in use: {busy}", file=sys.stderr)
        return 2
    pids: dict[str, dict] = {}
    for name, port, command in rows:
        try:
            run.start(name, [port], command, pids)
        except (OSError, RuntimeError) as error:
            print(f"up: {error}\n{run.log_tail(name)}", file=sys.stderr)
            run.down()
            return 1
        print(f"{name}: port {port}", flush=True)
    return 0


def script(name: str, *args: str) -> int:
    command = [run.venv_python("harness"), str(table.DIR / name), *args]
    return subprocess.run(command, cwd=run.HOME_DIR, env=run.allow_env(), check=False).returncode


def main() -> int:
    command, rest = (sys.argv[1] if len(sys.argv) > 1 else ""), sys.argv[2:]
    if command == "setup":
        return setup()
    if command == "up":
        return up()
    if command == "down":
        return run.down()
    if command == "drive":
        return script("drive.py", *rest)
    if command == "collect":
        return script("collect.py")
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
