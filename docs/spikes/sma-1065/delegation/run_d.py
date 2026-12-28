# SPDX-License-Identifier: Apache-2.0
"""Process manager of the delegation check. Commands: up, down, check <name>...

It uses the functions of `harness/run.py`. The virtual environment `langgraph` must
come from `delegation/pins-langgraph-d.txt`, which adds the MCP adapter package.
"""

from __future__ import annotations

import sys
from pathlib import Path

DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(DIR.parent / "harness"))

import common  # noqa: E402
import run  # noqa: E402

SHORT_TIMEOUT_S = "10"


def table() -> list[tuple[str, list[int], list[str]]]:
    def module(path: Path) -> list[str]:
        return [run.venv_python("harness"), str(path)]

    rows = [
        ("deny", [common.DENY_PORT], module(run.HARNESS_DIR / "deny_listener.py")),
        ("mock", [common.MOCK_PORT], module(run.HARNESS_DIR / "mock_model.py")),
        ("stub-mcp", [common.STUB_MCP_PORT], module(DIR / "stub_mcp.py")),
    ]
    for name, spec in common.AGENTS.items():
        if spec.process != "delegation":
            continue
        framework = name.split("-")[0]
        argv = [
            run.venv_python(framework), str(DIR / f"{framework}_a.py"),
            "--name", name, "--port", str(spec.port), "--variant", spec.variant,
            "--model-base", f"{common.MOCK_URL}/{name}", "--gateway-url", common.STUB_MCP_URL,
        ]
        if name.endswith("-short"):
            argv += ["--mcp-timeout", SHORT_TIMEOUT_S]
        rows.append((name, [spec.port], argv))
    rows.append(("proxy", [common.PROXY_PORT], module(run.HARNESS_DIR / "proxy.py")))
    return rows


def up() -> int:
    for directory in (run.HOME_DIR / "home", run.HOME_DIR / "tmp"):
        directory.mkdir(parents=True, exist_ok=True)
    pids: dict[str, dict] = {}
    for name, ports, argv in table():
        try:
            run.start(name, ports, argv, pids)
        except (OSError, RuntimeError) as error:
            print(f"up: {error}\n{run.log_tail(name)}", file=sys.stderr)
            run.down()
            return 1
        print(f"{name}: pid {pids[name]['pid']}", flush=True)
    return 0


def main() -> int:
    command, names = sys.argv[1], sys.argv[2:]
    if command == "up":
        return up()
    if command == "down":
        return run.down()
    if command == "check":
        if not names:
            print("usage: run_d.py check <check name> [...]", file=sys.stderr)
            return 2
        result = 0
        for name in names:
            script = DIR / f"{name}.py"
            env_path = f"{DIR}:{run.HARNESS_DIR}"
            import subprocess
            status = subprocess.run(
                [run.venv_python("harness"), str(script)], cwd=run.HOME_DIR,
                env={**run.allow_env(), "PYTHONPATH": env_path},
            ).returncode
            result = result or status
        return result
    return 2


if __name__ == "__main__":
    sys.exit(main())
