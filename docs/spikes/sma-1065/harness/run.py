# SPDX-License-Identifier: Apache-2.0
"""Process manager of the SMA-1065 spike.

Commands: setup, up, down, restart, status, check, collect, all.
This module uses only the standard library.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

HARNESS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(HARNESS_DIR))

import common  # noqa: E402

SPIKE_DIR = HARNESS_DIR.parent
AGENTS_DIR = SPIKE_DIR / "agents"
CHECKS_DIR = HARNESS_DIR / "checks"
HOME_DIR = common.SPIKE_HOME.resolve()
PIDS_PATH = HOME_DIR / "pids.json"
LOGS_DIR = HOME_DIR / "logs"

VENVS = ("harness", "strands", "langgraph")
HELIKON_BINARY = "sma-1065-helikon-agent"
AGENT_NAMES = [name for name, spec in common.AGENTS.items() if spec.process not in ("stub", "delegation")]

START_TIMEOUT_S = 60
FREE_TIMEOUT_S = 15
STOP_TIMEOUT_S = 10


def venv_python(venv: str) -> str:
    return str(HOME_DIR / "venvs" / venv / "bin" / "python")


def cargo_target() -> Path:
    return Path(os.environ.get("SPIKE_CARGO_TARGET") or HOME_DIR / "cargo-target").resolve()


def allow_env() -> dict[str, str]:
    """The whole environment of a child process. Nothing else passes through."""
    deny = f"http://{common.HOST}:{common.DENY_PORT}"
    local = f"{common.HOST},localhost"
    return {
        "PATH": "/usr/bin:/bin",
        "SPIKE_HOME": str(HOME_DIR),
        "SPIKE_PORT_OFFSET": str(common.PORT_OFFSET),
        "SPIKE_DENY_URL": deny,
        "HOME": str(HOME_DIR / "home"),
        "TMPDIR": str(HOME_DIR / "tmp"),
        "ANTHROPIC_API_KEY": "sk-spike-not-a-key",
        "OPENAI_API_KEY": "sk-spike-not-a-key",
        "HTTP_PROXY": deny,
        "HTTPS_PROXY": deny,
        "http_proxy": deny,
        "https_proxy": deny,
        "NO_PROXY": local,
        "no_proxy": local,
        "PYTHONDONTWRITEBYTECODE": "1",
        "LANG": "C.UTF-8",
    }


# Process table


def agent_argv(name: str) -> list[str]:
    spec = common.AGENTS[name]
    if spec.process == "helikon":
        command = [str(cargo_target() / "debug" / HELIKON_BINARY)]
    else:
        command = [venv_python(spec.process), str(AGENTS_DIR / f"{spec.process}_agent.py")]
    command += [
        "--name", name,
        "--port", str(spec.port),
        "--variant", spec.variant or "default",
        "--model-format", spec.model_format,
        "--model-base", f"{common.MOCK_URL}/{name}",
    ]
    if name == "langgraph-l1":
        command.append("--otel")
    return command


def process_table(only: list[str] | None = None) -> list[tuple[str, list[int], list[str]]]:
    """(name, ports, argv) of each process, in the start order."""

    def module(file: str) -> list[str]:
        return [venv_python("harness"), str(HARNESS_DIR / file)]

    stub_ports = [spec.port for spec in common.AGENTS.values() if spec.process == "stub"]
    table = [
        ("deny", [common.DENY_PORT], module("deny_listener.py")),
        ("mock", [common.MOCK_PORT], module("mock_model.py")),
        ("stubs", stub_ports, module("stubs.py")),
    ]
    table += [
        (name, [common.AGENTS[name].port], agent_argv(name))
        for name in AGENT_NAMES
        if only is None or name in only
    ]
    table.append(("proxy", [common.PROXY_PORT], module("proxy.py")))
    return table


# Ports
#
# The deny listener ignores a connection that sends no data. So these probes
# make no record in `deny.ndjson`.


def accepts(port: int) -> bool:
    try:
        with socket.create_connection((common.HOST, port), timeout=0.5):
            return True
    except OSError:
        return False


def wait_until(condition, timeout_s: float) -> bool:
    deadline = time.monotonic() + timeout_s
    while not condition():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.1)
    return True


# Processes


def read_pids() -> dict[str, dict]:
    try:
        return json.loads(PIDS_PATH.read_text())
    except FileNotFoundError:
        return {}


def is_ours(entry: dict) -> bool:
    """True if the PID is alive and still runs the recorded command line.

    The system can give an old PID to a different process. A dead child that
    waits for its parent has a different command line also.
    """
    found = subprocess.run(
        ["/bin/ps", "-ww", "-o", "command=", "-p", str(entry["pid"])],
        capture_output=True,
        text=True,
    )
    return found.stdout.strip() == " ".join(entry["argv"])


def send_signal(entries: list[dict], number: int) -> None:
    for entry in entries:
        if is_ours(entry):
            try:
                os.kill(entry["pid"], number)
            except ProcessLookupError:
                pass


def stop(entries: list[dict]) -> None:
    send_signal(entries, signal.SIGTERM)
    if not wait_until(lambda: not any(is_ours(e) for e in entries), STOP_TIMEOUT_S):
        send_signal(entries, signal.SIGKILL)
        wait_until(lambda: not any(is_ours(e) for e in entries), STOP_TIMEOUT_S)


def log_path(name: str) -> Path:
    return LOGS_DIR / f"{name}.log"


def spawn(name: str, argv: list[str]) -> subprocess.Popen:
    LOGS_DIR.mkdir(parents=True, exist_ok=True)
    with log_path(name).open("ab") as log:
        return subprocess.Popen(
            argv,
            cwd=HOME_DIR,
            env=allow_env(),
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )


def start(name: str, ports: list[int], argv: list[str], pids: dict) -> None:
    """Starts one process, records it, and waits for its ports.

    The record comes before the wait, so that `down` can always stop the process.
    """
    process = spawn(name, argv)
    pids[name] = {"pid": process.pid, "port": ports[0], "argv": argv}
    common.write_json(PIDS_PATH, pids)

    def ready() -> bool:
        return process.poll() is not None or all(accepts(port) for port in ports)

    if not wait_until(ready, START_TIMEOUT_S):
        raise RuntimeError(f"{name} did not open its port in {START_TIMEOUT_S} s")
    if process.poll() is not None:
        raise RuntimeError(f"{name} stopped with status {process.returncode}")


def log_tail(name: str, lines: int = 25) -> str:
    try:
        text = log_path(name).read_text(errors="replace")
    except FileNotFoundError:
        return ""
    return "\n".join(text.splitlines()[-lines:])


# Commands


def run_tool(command: list[str], **kwargs) -> None:
    print("+", " ".join(command), flush=True)
    subprocess.run(command, check=True, **kwargs)


def find_tool(name: str) -> str:
    path = shutil.which(name)
    if path is None:
        raise SystemExit(f"setup needs '{name}' on PATH")
    return path


def setup() -> int:
    uv, cargo = find_tool("uv"), find_tool("cargo")
    for venv in VENVS:
        pins = SPIKE_DIR / f"pins-{venv}.txt"
        directory = HOME_DIR / "venvs" / venv
        marker = directory / ".pins-sha256"
        digest = hashlib.sha256(pins.read_bytes()).hexdigest()
        if marker.is_file() and marker.read_text() == digest:
            print(f"venv {venv}: up to date")
            continue
        if directory.exists():
            shutil.rmtree(directory)
        run_tool([uv, "venv", "--python", "3.13", str(directory)])
        run_tool([
            uv, "pip", "install", "--python", venv_python(venv),
            "--only-binary", ":all:", "--require-hashes", "-r", str(pins),
        ])
        marker.write_text(digest)

    # Cargo writes into its source directory, so it builds a copy. `shutil.copy`
    # gives new file times, and Cargo then sees each change.
    build = HOME_DIR / "helikon-build"
    if build.exists():
        shutil.rmtree(build)
    shutil.copytree(AGENTS_DIR / "helikon", build, copy_function=shutil.copy)
    shutil.copy(build / "Cargo.lock.pinned", build / "Cargo.lock")
    env = {**os.environ, "CARGO_TARGET_DIR": str(cargo_target())}
    run_tool([cargo, "build", "--locked", "-j", "6"], cwd=build, env=env)
    return 0


def up(only: list[str] | None = None) -> int:
    busy = [port for _, ports, _ in process_table() for port in ports if accepts(port)]
    if busy:
        print(f"up: port in use: {', '.join(map(str, busy))}. No process started.", file=sys.stderr)
        return 2
    alive = [name for name, entry in read_pids().items() if is_ours(entry)]
    if alive:
        print(f"up: processes of an earlier run are alive: {', '.join(alive)}. Run 'down'.", file=sys.stderr)
        return 2

    table = process_table(only)
    missing = sorted({argv[0] for _, _, argv in table if not Path(argv[0]).is_file()})
    if missing:
        print(f"up: not found: {', '.join(missing)}. Run 'setup'.", file=sys.stderr)
        return 2

    for directory in (HOME_DIR / "home", HOME_DIR / "tmp"):
        if directory.exists():
            shutil.rmtree(directory)
        directory.mkdir(parents=True)

    pids: dict[str, dict] = {}
    try:
        for name, ports, argv in table:
            try:
                start(name, ports, argv, pids)
            except (OSError, RuntimeError) as error:
                print(f"up: {error}\n--- {log_path(name)} ---\n{log_tail(name)}", file=sys.stderr)
                down()
                return 1
            print(f"{name}: pid {pids[name]['pid']}, port {', '.join(map(str, ports))}", flush=True)
    except BaseException:
        down()
        raise
    return 0


def down() -> int:
    pids = read_pids()
    stop(list(pids.values()))
    left = [name for name, entry in pids.items() if is_ours(entry)]
    if left:
        print(f"down: still alive: {', '.join(left)}", file=sys.stderr)
        return 1
    PIDS_PATH.unlink(missing_ok=True)
    print(f"down: {len(pids)} recorded processes are stopped")
    return 0


def restart_agent(name: str) -> None:
    """Stops one recorded process and starts it again with the same command line."""
    pids = read_pids()
    if name not in pids:
        raise RuntimeError(f"{name} is not in {PIDS_PATH.name}")
    entry = pids[name]
    port = entry["port"]
    stop([entry])
    if is_ours(entry):
        raise RuntimeError(f"{name} did not stop")
    if not wait_until(lambda: not accepts(port), FREE_TIMEOUT_S):
        raise RuntimeError(f"port {port} of {name} is not free after {FREE_TIMEOUT_S} s")
    start(name, [port], entry["argv"], pids)


def restart(name: str) -> int:
    try:
        restart_agent(name)
    except (OSError, RuntimeError) as error:
        print(f"restart: {error}\n{log_tail(name)}", file=sys.stderr)
        return 1
    print(f"{name}: restarted, pid {read_pids()[name]['pid']}")
    return 0


def status() -> int:
    pids = read_pids()
    if not pids:
        print("no recorded process")
    for name, entry in pids.items():
        state = "alive" if is_ours(entry) else "not alive"
        print(f"{name}: pid {entry['pid']}, port {entry['port']}, {state}")
    return 0


def run_script(script: Path, *args: str) -> int:
    """Runs a harness script with the harness interpreter and the allow list."""
    for directory in (HOME_DIR / "home", HOME_DIR / "tmp"):
        directory.mkdir(parents=True, exist_ok=True)
    env = {**allow_env(), "PYTHONPATH": str(HARNESS_DIR)}
    command = [venv_python("harness"), str(script), *args]
    return subprocess.run(command, cwd=HOME_DIR, env=env).returncode


def check(names: list[str]) -> int:
    scripts = [CHECKS_DIR / f"{name}.py" for name in names]
    missing = [script.stem for script in scripts if not script.is_file()]
    if missing:
        print(f"check: no script for: {', '.join(missing)}", file=sys.stderr)
        return 2
    result = 0
    for script in scripts:
        print(f"check {script.stem}", flush=True)
        status_of_script = run_script(script)
        result = result or status_of_script
    return result


def collect() -> int:
    return run_script(HARNESS_DIR / "scrub.py", "collect")


# These files are no check, or must run after the other checks.
NO_CHECK = {"resume_client"}
LAST_CHECKS = ("records_credentials",)


def all_checks() -> list[str]:
    """Each check by name. A check that reads the records of the others runs last."""
    names = sorted(p.stem for p in CHECKS_DIR.glob("*.py") if not p.name.startswith("_"))
    names = [name for name in names if name not in NO_CHECK]
    return sorted(names, key=lambda name: (name in LAST_CHECKS, name))


def run_all() -> int:
    setup()
    result = up()
    if result:
        return result
    try:
        result = check(all_checks())
        collected = collect()
        result = result or collected
    finally:
        stopped = down()
    return result or stopped


def agent_list(text: str) -> list[str]:
    names = [name for name in text.split(",") if name]
    unknown = [name for name in names if name not in AGENT_NAMES]
    if unknown:
        raise argparse.ArgumentTypeError(f"unknown agent: {', '.join(unknown)}")
    return names


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("setup", "down", "status", "collect", "all"):
        commands.add_parser(name)
    commands.add_parser("up").add_argument("--only", type=agent_list, help="agent names, with commas")
    commands.add_parser("restart").add_argument("agent", choices=AGENT_NAMES)
    commands.add_parser("check").add_argument("names", nargs="*", help="no name: all checks")
    args = parser.parse_args()

    if args.command == "up":
        return up(args.only)
    if args.command == "restart":
        return restart(args.agent)
    if args.command == "check":
        return check(args.names or all_checks())
    plain = {"setup": setup, "down": down, "status": status, "collect": collect, "all": run_all}
    try:
        return plain[args.command]()
    except subprocess.CalledProcessError as error:
        print(f"{args.command}: a command failed with status {error.returncode}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
