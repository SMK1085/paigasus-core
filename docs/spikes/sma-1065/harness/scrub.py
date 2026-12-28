# SPDX-License-Identifier: Apache-2.0
"""Makes the committed fixtures from the run records, and proves that they are clean.

Commands:
  collect [--out DIR] [--select FILE]
                       Copy and scrub the records of SPIKE_HOME into DIR. FILE holds the
                       patterns of the records to copy. `--select ''` copies with no
                       selection.
  scan PATH...         Stop with an error if a file holds a forbidden text.
  control              Prove that `scan` refuses each pattern and `collect` replaces it.

Spec section 8, "Fixtures". This module uses only the standard library.
`collect` scrubs and scans each record, also the records that it does not copy. It
writes into a staging directory first. It replaces DIR only after the scan passed.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime
import fnmatch
import hashlib
import io
import json
import os
import platform
import pwd
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import urllib.parse
from collections import Counter, defaultdict
from pathlib import Path

HARNESS_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(HARNESS_DIR))

import common  # noqa: E402

SPIKE_DIR = HARNESS_DIR.parent
REPO_DIR = HARNESS_DIR.parents[3]
DEFAULT_OUT = SPIKE_DIR / "fixtures"
DEFAULT_SELECT = SPIKE_DIR / "fixtures-select.txt"
# `stream.sse` holds the same frames as `frames.ndjson`. It is copied only for the
# records that are evidence on the level of bytes.
STREAM_LABELS = ("c1-", "rec-", "check5-")
SIZE_LIMIT = 2_000_000
# The base port of the proxy in common.py. It gives the port offset of a record.
PROXY_BASE_PORT = 18101
REDACTED = "<redacted>"
MOCK_KEYS = ("sk-spike-not-a-key", "ls-spike-not-a-key")

# Header values that stay. Each other header keeps its name only.
# `host` is 127.0.0.1 and a port. The `x-spike-*` and session headers prove what the
# proxy forwarded. `traceparent`, `allow` and `vary` are signals of section 9.
HEADER_ALLOW = re.compile(
    r"user-agent|x-stainless-.*|anthropic-version|anthropic-beta|content-type|content-length"
    r"|accept|accept-encoding|connection|transfer-encoding|server|cache-control|allow|vary|host"
    r"|traceparent|x-app|x-spike-.*|x-amzn-bedrock-agentcore-runtime-session-id"
)

# A path separator: plain, JSON-escaped (one or more levels) or URL-encoded.
SEP = r"(?:\\*/|%(?:25)*2F|\\+u002F)"
# The rest of one path segment. The slash is written as \x2f: `_p` replaces each "/" of a
# pattern with SEP, and that must not occur inside this character class.
SEG = r"[^\x2f\\\"'\s%<>,;:(){}\[\]]+"

# The start of a word. A JSON escape (\n) or a URL escape (%20) before it is also a start.
_ESCAPE_END = r"|(?<=\\[nrtbf])|(?<=%[0-9A-Fa-f]{2}))"
WORD = r"(?:(?<![A-Za-z0-9])" + _ESCAPE_END
LETTER = r"(?:(?<![A-Za-z])" + _ESCAPE_END

# --- Secrets that are text --------------------------------------------------------

KEY_PATTERNS = [
    ("api-key", re.compile(WORD + r"(?:sk|ls|rk|pk)-[A-Za-z0-9_-]{8,}", re.I)),
    ("api-key", re.compile(WORD + r"lsv2_[A-Za-z0-9_]{10,}", re.I)),
    ("api-key", re.compile(WORD + r"(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}")),
    ("api-key", re.compile(WORD + r"github_pat_[A-Za-z0-9_]{20,}")),
    ("api-key", re.compile(WORD + r"AKIA[0-9A-Z]{16}")),
    ("api-key", re.compile(WORD + r"AIza[A-Za-z0-9_-]{30,}")),
    ("api-key", re.compile(WORD + r"xox[abprs]-[A-Za-z0-9-]{10,}")),
    ("api-key", re.compile(r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*")),
    ("private-key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?:[A-Za-z0-9+/=\s]|\\+[nrt/])*")),
]

_QUOTE = r"(?:\\*[\"'])"
_HEADER_END = _QUOTE + r"?\s*[:=]\s*\[?\s*(?:b?" + _QUOTE + r")?"
_NOT_A_VALUE = r"(?!<redacted>|null\b|None\b|true\b|false\b)"
# Group 1 is the text before the value, group 2 is the value.
CREDENTIAL_PATTERNS = [
    (
        "authorization-header",
        re.compile(
            LETTER + r"((?:proxy-)?authorization|x-api-key|api[-_]?key)(" + _HEADER_END + r")"
            + _NOT_A_VALUE
            + r"((?:(?:Bearer|Basic|Token)\s+(?!<redacted>))?[^\"'\\<>{}\[\],;\s]+)",
            re.I,
        ),
    ),
    (
        "cookie-header",
        re.compile(
            LETTER + r"((?:set-)?cookie)(" + _HEADER_END + r")" + _NOT_A_VALUE + r"([^\"'\\<>{}\[\]\s][^\"'\\<>{}\[\]\r\n]*)",
            re.I,
        ),
    ),
    (
        "bearer-value",
        re.compile(LETTER + r"(Bearer)(\s+)(?=[A-Za-z._~+/=-]*[0-9-])([A-Za-z0-9._~+/=-]{8,})", re.I),
    ),
]

# The local part does not start at the "n" of a JSON escape.
EMAIL = re.compile(
    r"(?<!\\)[A-Za-z0-9._+-]+(?:@|%40|\\+u0040)[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", re.I
)
_OCTET = r"(?:25[0-5]|2[0-4][0-9]|1?[0-9]?[0-9])"
IPV4 = re.compile(r"(?<![0-9.])(?!127\.0\.0\.1(?![0-9]))(?:" + _OCTET + r"\.){3}" + _OCTET + r"(?![0-9]|\.[0-9])")
IPV6 = re.compile(WORD + r"(?:fe80|f[cd][0-9a-f]{2}):(?::?[0-9a-f]{1,4}){2,7}(?![\w:])", re.I)


# A pattern can match only if the folded text holds one of its words. The test of the
# words is much faster than the pattern. A pattern that is not here always runs.
NEEDS: dict[re.Pattern, tuple[str, ...]] = {
    EMAIL: ("@", "%40", "u0040"),
    IPV6: ("fe80", "fc", "fd"),
    **{p: ("sk-", "ls-", "rk-", "pk-", "lsv2_", "gh", "github_pat_", "akia", "aiza", "xox", "eyj")
       for name, p in KEY_PATTERNS if name == "api-key"},
    **{p: ("private key",) for name, p in KEY_PATTERNS if name == "private-key"},
    **{p: ("authorization", "api-key", "api_key", "apikey") for name, p in CREDENTIAL_PATTERNS if name == "authorization-header"},
    **{p: ("cookie",) for name, p in CREDENTIAL_PATTERNS if name == "cookie-header"},
    **{p: ("bearer",) for name, p in CREDENTIAL_PATTERNS if name == "bearer-value"},
}


def may_match(pattern: re.Pattern, folded: str) -> bool:
    words = NEEDS.get(pattern)
    return words is None or any(word in folded for word in words)


# --- Local names --------------------------------------------------------------------


def local_names() -> list[tuple[str, str, re.Pattern]]:
    """(scan name, marker, pattern) of the user and the host. Read at run time."""
    found: list[tuple[str, str, re.Pattern]] = []
    entry = pwd.getpwuid(os.getuid())
    users = {entry.pw_name, os.environ.get("USER") or "", os.environ.get("LOGNAME") or ""}
    full_name = entry.pw_gecos.split(",")[0].strip()
    if " " in full_name:
        users.add(full_name)
    for user in sorted(users, key=len, reverse=True):
        if len(user) >= 3 and user.lower() not in ("root", "user"):
            escaped = r"(?:\s|%20|\+)+".join(re.escape(part) for part in user.split())
            compiled = re.compile(escaped, re.I)
            NEEDS[compiled] = (user.split()[0].casefold(),)
            found.append(("user-name", "<USER>", compiled))
    hosts = set()
    for host in (socket.gethostname(), platform.node()):
        hosts.update({host, host.split(".")[0]})
    for host in sorted(hosts, key=len, reverse=True):
        # A short generic name would match "MacOS" and similar words.
        if len(host) >= 4 and host.lower() not in ("localhost", "macbook"):
            pattern = WORD + re.escape(host) + r"(?![A-Za-z0-9])"
            compiled = re.compile(pattern, re.I)
            NEEDS[compiled] = (host.casefold(),)
            found.append(("host-name", "<HOST>", compiled))
    return found


def path_pattern(path: str) -> re.Pattern:
    parts = []
    for part in path.strip("/").split("/"):
        forms = {re.escape(part), re.escape(urllib.parse.quote(part, safe=""))}
        parts.append("(?:" + "|".join(sorted(forms)) + ")")
    return re.compile(SEP + SEP.join(parts) + r"(?![A-Za-z0-9_.-]*[A-Za-z0-9_-])", re.I)


def known_paths(home: Path) -> list[tuple[re.Pattern, str]]:
    """The exact directories of this machine, the longest first."""
    pairs = []
    user_home = pwd.getpwuid(os.getuid()).pw_dir
    for directory, marker in ((home, "<SPIKE_HOME>"), (REPO_DIR, "<REPO>"), (Path(user_home), "<HOME>")):
        forms = {os.path.abspath(directory), os.path.realpath(directory)}
        # macOS: /tmp and /var are links into /private.
        forms |= {f.removeprefix("/private") for f in forms if f.startswith(("/private/tmp", "/private/var"))}
        forms |= {"/private" + f for f in forms if f.startswith(("/tmp/", "/var/"))}
        pairs += [(form, marker) for form in forms if form.count("/") >= 2]
    pairs.sort(key=lambda pair: (-len(pair[0]), pair[0]))
    return [(path_pattern(form), marker) for form, marker in pairs]


def _p(text: str, need: str) -> re.Pattern:
    """A path pattern. `need` is a word that each match holds."""
    compiled = re.compile(text.replace("/", SEP), re.I)
    NEEDS[compiled] = (need,)
    return compiled


# Paths that are left after the exact directories: an other user, an other scratch
# directory. The order is important.
GENERIC_PATHS = [
    (_p(f"(?:/private)?/tmp/claude-[0-9]+/(?:{SEG}/){{1,3}}scratchpad", "scratchpad"), "<SCRATCH>"),
    (_p(f"(?:/private)?/var/folders/{SEG}/{SEG}(?:/T(?![A-Za-z0-9]))?", "folders"), "<TMP>"),
    (_p("/var/folders(?=/)", "folders"), "<TMP>"),
    (_p("(?:/private)?/tmp(?=/)", "tmp"), "<TMP>"),
    (_p("/opt/homebrew", "homebrew"), "<HOMEBREW>"),
    (_p(f"/Users/{SEG}", "users"), "<HOME>"),
    (_p(f"/home/{SEG}", "home"), "<HOME>"),
    (_p("/Users(?=/)", "users"), "<HOME>"),
    (_p("/home(?=/)", "home"), "<HOME>"),
    (_p("/private(?=/)", "private"), "<PRIVATE>"),
]


# --- Scrub ----------------------------------------------------------------------------


class Scrubber:
    """Replaces each forbidden text. It counts the replacements for each pattern."""

    def __init__(self, home: Path) -> None:
        self.paths = known_paths(home) + GENERIC_PATHS
        self.names = local_names()
        self.counts: Counter = Counter()

    def _sub(self, name: str, pattern: re.Pattern, replacement, text: str) -> str:
        def apply(match: re.Match) -> str:
            new = replacement(match) if callable(replacement) else replacement
            if new != match.group(0):
                self.counts[name] += 1
            return new

        if not may_match(pattern, text.casefold()):
            return text
        return pattern.sub(apply, text)

    def text(self, text: str) -> str:
        for pattern, marker in self.paths:
            text = self._sub(f"path {marker}", pattern, marker, text)
        for name, pattern in KEY_PATTERNS:
            text = self._sub(name, pattern, lambda m: m.group(0) if m.group(0) in MOCK_KEYS else "<KEY>", text)
        for name, pattern in CREDENTIAL_PATTERNS:
            text = self._sub(name, pattern, lambda m: m.group(1) + m.group(2) + REDACTED, text)
        text = self._sub("email", EMAIL, "<EMAIL>", text)
        text = self._sub("ip", IPV4, "<IP>", text)
        text = self._sub("ip", IPV6, "<IP>", text)
        for name, marker, pattern in self.names:
            text = self._sub(name, pattern, marker, text)
        return text

    def headers(self, headers: dict) -> dict:
        out = {}
        for name, value in headers.items():
            if HEADER_ALLOW.fullmatch(name.lower()) or value == REDACTED:
                out[name] = value
            else:
                out[name] = REDACTED
                self.counts["header not on the allow list"] += 1
        return out

    def value(self, obj):
        """Scrubs a parsed JSON value: header dicts first, then each string."""
        if isinstance(obj, str):
            return self.text(obj)
        if isinstance(obj, list):
            return [self.value(item) for item in obj]
        if not isinstance(obj, dict):
            return obj
        out = {}
        for key, item in obj.items():
            if key == "headers" and isinstance(item, dict):
                item = self.headers(item)
            elif key == "response_headers" and isinstance(item, dict) and isinstance(item.get("text-tool"), dict):
                item = {**item, "text-tool": self.headers(item["text-tool"])}
            out[self.text(key)] = self.value(item)
        return out

    def file(self, path: Path) -> bytes:
        """The scrubbed content of one record file or verdict file."""
        raw = path.read_bytes()
        if path.suffix == ".json":
            try:
                obj = json.loads(raw)
            except ValueError:
                pass
            else:
                # The text pass also finds a secret that is only in the escaped form.
                return self.text(json.dumps(self.value(obj), indent=2) + "\n").encode()
        # Streams stay byte for byte, except where a marker is.
        return self.text(raw.decode("utf-8", "surrogateescape")).encode("utf-8", "surrogateescape")

    def lines(self, lines: list[dict]) -> bytes:
        return "".join(self.text(json.dumps(self.value(line))) + "\n" for line in lines).encode()


# --- Collect ----------------------------------------------------------------------------

MARKER = re.compile(r"\[run:([0-9a-f]{16})\]")
LABEL_TOKEN = re.compile(r"(?:^|-)([0-9a-f]{16})(?:-|$)")


def run_tokens(record: Path) -> list[str]:
    """The run tokens of a record: the markers in the requests, and the token of the label."""
    found = set(LABEL_TOKEN.findall(record.name))
    for name in ("request.json", "upstream-request.json"):
        path = record / name
        if path.is_file():
            found.update(MARKER.findall(path.read_text(errors="replace")))
    return sorted(found)


def record_offset(record: Path) -> int | None:
    try:
        headers = json.loads((record / "request.json").read_text())["headers"]
        return int(headers["host"].rsplit(":", 1)[1]) - PROXY_BASE_PORT
    except (OSError, ValueError, KeyError, IndexError):
        return None


def model_lines_by_token(home: Path) -> dict[tuple[str, str], list[tuple[int, dict]]]:
    """(agent, token) to the numbered lines. The end line of a request has no token."""
    groups: dict[str, list[tuple[int, dict]]] = defaultdict(list)
    for number, line in enumerate(common.read_ndjson(home / "records" / "model-requests.ndjson")):
        groups[line.get("id") or f"line-{number}"].append((number, line))
    index = defaultdict(list)
    for group in groups.values():
        keys = {(line.get("agent"), line["run"]) for _, line in group if line.get("run")}
        for key in keys:
            index[key] += group
    return index


def lines_by_token(path: Path) -> dict[str, list[tuple[int, dict]]]:
    index = defaultdict(list)
    for number, line in enumerate(common.read_ndjson(path)):
        index[line.get("run")].append((number, line))
    return index


def walk_strings(obj):
    if isinstance(obj, str):
        yield obj
    elif isinstance(obj, dict):
        for item in obj.values():
            yield from walk_strings(item)
    elif isinstance(obj, list):
        for item in obj:
            yield from walk_strings(item)


def verdict_evidence(home: Path, records: set[tuple[str, str]]) -> dict[tuple[str, str], list[str]]:
    """(agent, label) to the verdict files that name the record in `evidence`."""
    named = defaultdict(set)
    base = home / "verdicts"
    for path in sorted(base.glob("**/*.json")):
        try:
            verdict = json.loads(path.read_text())
        except ValueError:
            continue
        if not isinstance(verdict, dict):
            continue
        for text in walk_strings(verdict.get("evidence")):
            for key in ((verdict.get("agent"), text), tuple(text.split("/", 1))):
                if key in records:
                    named[key].add(path.relative_to(base).as_posix())
    return {key: sorted(value) for key, value in named.items()}


def versions(home: Path) -> dict:
    """Versions from the installed environments, the Cargo lockfile and the Rust cache."""
    out: dict = {"operating_system": platform.system(), "venvs": {}}
    for venv in sorted(p for p in (home / "venvs").glob("*") if p.is_dir()):
        packages = {}
        for info in venv.glob("lib/python*/site-packages/*.dist-info"):
            name, _, version = info.name.removesuffix(".dist-info").rpartition("-")
            packages[name.lower().replace("_", "-")] = version
        config = venv / "pyvenv.cfg"
        python = re.search(r"^version(?:_info)?\s*=\s*(\S+)", config.read_text(), re.M) if config.is_file() else None
        out["venvs"][venv.name] = {
            "python": python.group(1) if python else None,
            "packages": dict(sorted(packages.items())),
        }
    servers = [v["packages"].get("uvicorn") for v in out["venvs"].values()]
    out["asgi_server"] = {"uvicorn": sorted({s for s in servers if s})}

    lock = home / "helikon-build" / "Cargo.lock"
    if not lock.is_file():
        lock = SPIKE_DIR / "agents" / "helikon" / "Cargo.lock.pinned"
    crates = defaultdict(set)
    if lock.is_file():
        for name, version in re.findall(r'^name = "([^"]+)"\nversion = "([^"]+)"', lock.read_text(), re.M):
            if "helikon" in name or name.startswith("ag-ui") or name in ("axum", "tokio"):
                crates[name].add(version)
    out["cargo"] = {name: sorted(value) for name, value in sorted(crates.items())}

    target = Path(os.environ.get("SPIKE_CARGO_TARGET") or home / "cargo-target")
    info = target / ".rustc_info.json"
    found = re.search(r"rustc \d+\.\d+\.\d+[^\\\"]*", info.read_text()) if info.is_file() else None
    version = found.group(0).strip() if found else None
    compiler = shutil.which("rustc")
    if version is None and compiler:
        # A build with SPIKE_CARGO_TARGET has no cache in SPIKE_HOME.
        answer = subprocess.run([compiler, "--version"], capture_output=True, text=True)
        version = answer.stdout.strip() if answer.returncode == 0 else None
    out["rustc"] = version or "not recorded"
    return out


def size_table(entries: list[dict]) -> dict:
    """Bytes for each check, agent and file name, to decide what to cut."""
    by_check: Counter = Counter()
    by_agent: Counter = Counter()
    by_file: Counter = Counter()
    for entry in entries:
        check = re.match(r"[A-Za-z0-9]*", entry["label"]).group(0)
        for name, info in entry["files"].items():
            by_check[check] += info["size"]
            by_agent[entry["agent"]] += info["size"]
            by_file[name] += info["size"]
    return {
        "by_check": dict(sorted(by_check.items())),
        "by_agent": dict(sorted(by_agent.items())),
        "by_file": dict(sorted(by_file.items())),
    }


def is_our_manifest(path: Path) -> bool:
    """True for a manifest that this script wrote."""
    try:
        return "dropped_columns" in json.loads(path.read_text())
    except (OSError, ValueError):
        return False


def clear_output(out: Path) -> None:
    """Removes the content of an earlier collect. It refuses an other directory."""
    if not out.exists():
        out.mkdir(parents=True)
        return
    children = list(out.iterdir())
    if children and not is_our_manifest(out / "manifest.json"):
        raise SystemExit(f"collect: {out} is not empty and has no manifest of this script. Nothing was deleted.")
    for child in children:
        if child.is_dir() and not child.is_symlink():
            shutil.rmtree(child)
        else:
            child.unlink()


# `dropped` is a table, one row for each record, to keep the manifest small.
DROPPED_COLUMNS = ("agent", "label", "bytes", "sha256", "run_tokens", "reason")


def dropped_records(manifest: dict) -> list[dict]:
    return [dict(zip(manifest["dropped_columns"], row, strict=True)) for row in manifest["dropped"]]


def read_patterns(select: Path) -> list[str]:
    lines = (line.strip() for line in select.read_text().splitlines())
    patterns = [line for line in lines if line and not line.startswith("#")]
    if not patterns:
        raise SystemExit(f"collect: {select.name} holds no pattern")
    return patterns


def record_hash(files: dict[str, bytes]) -> str:
    """One sha256 over the files in name order: name, NUL, size, NUL, content."""
    digest = hashlib.sha256()
    for name in sorted(files):
        digest.update(f"{name}\0{len(files[name])}\0".encode() + files[name])
    return digest.hexdigest()


def write_files(directory: Path, files: dict[str, bytes]) -> None:
    for name, data in files.items():
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


def dump_manifest(manifest: dict) -> str:
    """JSON with one line for each record and for each verdict file."""
    parts = []
    for key, value in sorted(manifest.items()):
        if key in ("fixtures", "dropped", "verdict_files") and value:
            compact = {"separators": (",", ":"), "sort_keys": True}
            if isinstance(value, dict):
                rows = [f"{json.dumps(k)}:{json.dumps(v, **compact)}" for k, v in sorted(value.items())]
                text = "{\n" + ",\n".join(rows) + "\n}"
            else:
                text = "[\n" + ",\n".join(json.dumps(item, **compact) for item in value) + "\n]"
        else:
            text = json.dumps(value, indent=1, sort_keys=True)
        parts.append(f"{json.dumps(key)}: {text}")
    return "{\n" + ",\n".join(parts) + "\n}\n"


def build(home: Path, stage: Path, rest: Path, size_limit: int, select: Path | None) -> tuple[dict, dict]:
    """Writes the fixtures into `stage`, and all other scrubbed record files into `rest`.

    Returns the manifest and a report for the console.
    """
    scrubber = Scrubber(home)
    records = {
        (path.parent.name, path.name): path
        for path in sorted((home / "records").glob("*/*"))
        if path.is_dir()
    }
    if not records:
        raise SystemExit(f"collect: no record in {home.name}/records")
    patterns = read_patterns(select) if select else []
    evidence = verdict_evidence(home, set(records))
    models = model_lines_by_token(home)
    progress: dict = {}
    effects: dict = {}

    entries: dict[tuple[str, str], dict] = {}
    contents: dict[tuple[str, str], dict[str, bytes]] = {}
    offsets = set()
    starts = []
    for (agent, label), record in records.items():
        tokens = run_tokens(record)
        if agent not in progress:
            progress[agent] = lines_by_token(home / "progress" / f"{agent}.ndjson")
            effects[agent] = lines_by_token(home / "effects" / f"{agent}.ndjson")
        files = {
            path.name: scrubber.file(path)
            for path in sorted(record.iterdir())
            if path.is_file() and not path.name.startswith(".")
        }
        for name, index in (
            ("model-requests.ndjson", {t: models.get((agent, t), []) for t in tokens}),
            ("progress.ndjson", progress[agent]),
            ("effects.ndjson", effects[agent]),
        ):
            lines = {number: line for t in tokens for number, line in index.get(t, [])}
            if lines:
                files[name] = scrubber.lines([lines[number] for number in sorted(lines)])
        offset = record_offset(record)
        if offset is not None:
            offsets.add(offset)
        with contextlib.suppress(OSError, ValueError, KeyError):
            starts.append(json.loads((record / "close.json").read_text())["start_epoch_ms"])
        contents[agent, label] = files
        entries[agent, label] = {
            "agent": agent,
            "label": label,
            "run_tokens": tokens,
            "verdicts": evidence.get((agent, label), []),
            "files": {
                name: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
                for name, data in sorted(files.items())
            },
        }

    other: dict[str, bytes] = {}
    base = home / "verdicts"
    for path in sorted(base.glob("**/*")):
        if path.is_file() and not path.name.startswith("."):
            data = scrubber.file(path)
            relative = path.relative_to(base).as_posix()
            other[f"verdicts/{relative}"] = data
            if path.parent.name == "signals":
                other[f"{path.stem}/signals.json"] = data

    def copied(key) -> dict[str, bytes]:
        stream = key[1].startswith(STREAM_LABELS)
        return {name: data for name, data in contents[key].items() if name != "stream.sse" or stream}

    def size_of(key) -> int:
        return sum(len(data) for data in copied(key).values())

    verdict_bytes = sum(len(data) for data in other.values())
    matches: dict[str, list] = {pattern: [] for pattern in patterns}
    first: dict[tuple[str, str], str] = {}
    reason = "not selected"
    if select:
        for key in sorted(entries):
            for pattern in patterns:
                if fnmatch.fnmatchcase(f"{key[0]}/{key[1]}", pattern):
                    matches[pattern].append(key)
                    first.setdefault(key, pattern)
        kept = set(first)
    else:
        # Keep each record that a verdict names. Add other records while the limit permits.
        reason = f"no verdict names it in evidence, and the fixtures would pass {size_limit} bytes"
        kept = set(evidence)
        total = verdict_bytes + sum(size_of(key) for key in kept)
        for key in sorted(entries):
            if key not in kept and total + size_of(key) <= size_limit:
                kept.add(key)
                total += size_of(key)

    write_files(stage, other)
    dropped = []
    for key in sorted(entries):
        files = copied(key) if key in kept else {}
        write_files(stage / key[0] / key[1], files)
        write_files(rest / key[0] / key[1], {n: d for n, d in contents[key].items() if n not in files})
        for name, info in entries[key]["files"].items():
            if key in kept and name not in files:
                info["copied"] = False
        if key not in kept:
            size = sum(len(data) for data in contents[key].values())
            dropped.append([*key, size, record_hash(contents[key]), entries[key]["run_tokens"], reason])

    fixtures = [entries[key] for key in sorted(kept)]
    record_bytes = sum(size_of(key) for key in kept)
    total = verdict_bytes + record_bytes
    all_bytes = verdict_bytes + sum(len(d) for files in contents.values() for d in files.values())
    written = [
        {**entry, "files": {n: i for n, i in entry["files"].items() if i.get("copied", True)}}
        for entry in fixtures
    ]
    date = None
    if starts:
        date = datetime.datetime.fromtimestamp(min(starts) / 1000, datetime.UTC).date().isoformat()
    manifest = {
        "note": "The files were scrubbed. Where a marker is, for example <HOME> or <redacted>, "
        "the text is not byte for byte as received. "
        "`stream.sse` is copied only for labels that start with " + ", ".join(STREAM_LABELS) + ". "
        "A file with `copied: false` is not here: the manifest gives its size and sha256. "
        "A record in `dropped` is not here. Its sha256 is over its scrubbed files in name order "
        "(name, NUL, size, NUL, content). The hashes belong to this capture run: a new run has "
        "new tokens and times.",
        "capture_date": date,
        "port_offsets": sorted(offsets),
        "versions": versions(home),
        "selection": {"file": select.name, "sha256": hashlib.sha256(select.read_bytes()).hexdigest()}
        if select
        else None,
        "size": {
            "limit_bytes": size_limit,
            "written_bytes_without_manifest": total,
            "verdict_file_bytes": verdict_bytes,
            "all_records_bytes": all_bytes,
            "over_limit": total > size_limit,
            "records_found": len(entries),
            "records_written": len(fixtures),
            **size_table(written),
        },
        "replacements": [{"pattern": k, "count": v} for k, v in sorted(scrubber.counts.items())],
        "verdict_files": {
            name: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            for name, data in sorted(other.items())
        },
        "fixtures": fixtures,
        "dropped_columns": list(DROPPED_COLUMNS),
        "dropped": dropped,
    }
    manifest = scrubber.value(manifest)
    (stage / "manifest.json").write_text(dump_manifest(manifest))

    named = defaultdict(set)
    for key, verdicts in evidence.items():
        for verdict in verdicts:
            named[verdict].add(key)
    report = {
        # Bytes of each pattern. A record counts for the first pattern that selects it.
        "patterns": [
            (p, len(matches[p]), sum(size_of(k) for k, f in first.items() if f == p)) for p in patterns
        ],
        "verdicts_with_no_record": sorted(v for v, keys in named.items() if not keys & kept),
    }
    return manifest, report


def collect(home: Path, out: Path, size_limit: int = SIZE_LIMIT, select: Path | None = None) -> int:
    out = out.resolve()
    # The staging directory is never in the repository: an unclean file must not get there.
    with tempfile.TemporaryDirectory(prefix="scrub-stage-") as temp:
        stage = Path(temp) / "fixtures"
        rest = Path(temp) / "not-copied"
        stage.mkdir()
        rest.mkdir()
        manifest, report = build(home, stage, rest, size_limit, select)
        hits = scan([stage])
        if any(rest.rglob("*")):
            hits += [(f"(not copied) {shown}", line, name) for shown, line, name in scan([rest])]
        if hits:
            print_hits(hits)
            print(f"collect: the scan found {len(hits)} hits. {out} did not change.", file=sys.stderr)
            return 1
        clear_output(out)
        shutil.copytree(stage, out, dirs_exist_ok=True)

    size = manifest["size"]
    manifest_bytes = (out / "manifest.json").stat().st_size
    with_manifest = size["written_bytes_without_manifest"] + manifest_bytes
    print(
        f"collect: {size['records_written']} of {size['records_found']} records, "
        f"{with_manifest} bytes with the manifest. Scan of all records: clean."
    )
    print(
        f"  manifest: {manifest_bytes} bytes. Verdict and signals files: {size['verdict_file_bytes']} bytes. "
        f"Records: {size['written_bytes_without_manifest'] - size['verdict_file_bytes']} bytes."
    )
    print(f"replacements: {json.dumps(manifest['replacements'])}")
    if manifest["port_offsets"] not in ([], [0]):
        print(f"WARNING: the records use port offsets {manifest['port_offsets']}, not only 0.")
    if select:
        print("size by pattern (bytes, records that match; a record counts for its first pattern):")
        for pattern, count, bytes_ in report["patterns"]:
            print(f"  {bytes_:>9} {count:>4}  {pattern}")
        unmatched = [pattern for pattern, count, _ in report["patterns"] if not count]
        print(f"patterns that match nothing: {json.dumps(unmatched)}")
        print(f"verdicts with evidence and no copied record: {json.dumps(report['verdicts_with_no_record'])}")
    if with_manifest > size_limit:
        print(
            f"WARNING: {with_manifest} bytes are more than the limit of {size_limit}. "
            f"All records are {size['all_records_bytes']} bytes. "
            f"{len(manifest['dropped'])} records are only in `dropped` of the manifest."
        )
        for name in ("by_check", "by_agent", "by_file"):
            print(f"  {name}: {json.dumps(size[name])}")
    elif manifest["dropped"]:
        print(f"{len(manifest['dropped'])} records are only in `dropped` of the manifest.")
    return 0


# --- Scan -----------------------------------------------------------------------------

SCAN_PATHS = [
    ("path /Users/", _p("/Users/", "users")),
    ("path /home/", _p("/home/", "home")),
    ("path /private/", _p("/private/", "private")),
    ("path /var/folders/", _p("/var/folders/", "folders")),
    ("path /tmp/", _p("/tmp/", "tmp")),
    ("path /opt/homebrew", _p("/opt/homebrew", "homebrew")),
]


def decoded(line: str) -> str:
    """Removes JSON escapes and URL encoding, two levels."""
    for _ in range(2):
        line = re.sub(r"\\+u([0-9a-fA-F]{4})", lambda m: chr(int(m.group(1), 16)), line)
        line = re.sub(r"\\+/", "/", line)
        line = urllib.parse.unquote(line)
    return line


def scan_line(line: str, names: list) -> list[str]:
    patterns = SCAN_PATHS + KEY_PATTERNS + CREDENTIAL_PATTERNS
    patterns += [("email", EMAIL), ("ip", IPV4), ("ip", IPV6)]
    patterns += [(name, pattern) for name, _, pattern in names]
    hits = set()
    for form in {line, decoded(line)}:
        folded = form.casefold()
        for name, pattern in patterns:
            if name in hits or not may_match(pattern, folded):
                continue
            # The two mock keys are the only permitted keys.
            if any(name != "api-key" or m.group(0) not in MOCK_KEYS for m in pattern.finditer(form)):
                hits.add(name)
    return sorted(hits)


def scan(paths: list[Path]) -> list[tuple[str, int, str]]:
    """(file, line, pattern name) of each hit. Line 0 is the name of the file."""
    files: list[tuple[Path, str]] = []
    for root in paths:
        if root.is_file():
            files.append((root, root.name))
        elif root.is_dir():
            files += [(p, p.relative_to(root).as_posix()) for p in sorted(root.rglob("*")) if not p.is_dir()]
        else:
            raise SystemExit(f"scan: not found: {root}")
    if not files:
        raise SystemExit("scan: no file to read. An empty scan is not a proof.")
    names = local_names()
    hits = []
    for path, shown in files:
        if path.is_symlink():
            hits.append((shown, 0, "symbolic link"))
            continue
        hits += [(shown, 0, name) for name in scan_line("/" + shown, names) if not name.startswith("path ")]
        text = path.read_bytes().decode("utf-8", "replace")
        for number, line in enumerate(text.split("\n"), 1):
            hits += [(shown, number, name) for name in scan_line(line, names)]
    return hits


def print_hits(hits: list[tuple[str, int, str]]) -> None:
    # The matched text is not printed: the output can go into a log.
    for shown, number, name in hits[:200]:
        print(f"{shown}:{number}: {name}")
    if len(hits) > 200:
        print(f"... and {len(hits) - 200} more hits")
    print(f"by pattern: {json.dumps(Counter(name for _, _, name in hits), sort_keys=True)}")


def run_scan(paths: list[Path]) -> int:
    hits = scan(paths)
    if hits:
        print_hits(hits)
        return 1
    print("scan: no hit")
    return 0


# --- Control --------------------------------------------------------------------------


def planted() -> list[tuple[str, str]]:
    """(expected pattern name, example). The examples are made at run time."""
    s = "/"
    user = pwd.getpwuid(os.getuid()).pw_name
    token = "Q7" * 12
    examples = [
        ("path /Users/", f"{s}Users{s}somebody{s}x.py"),
        ("path /home/", f"{s}home{s}somebody{s}x.py"),
        ("path /private/", f"{s}private{s}etc{s}hosts"),
        ("path /var/folders/", f"{s}var{s}folders{s}ab{s}cd{s}T{s}x"),
        ("path /tmp/", f"{s}tmp{s}session-1{s}x"),
        ("path /opt/homebrew", f"{s}opt{s}homebrew{s}bin"),
        ("user-name", f"owner={user}"),
        ("api-key", "sk-" + "ant-api03-" + token),
        ("api-key", "sk-" + "proj-" + token),
        ("api-key", "lsv2_" + "pt_" + token),
        ("api-key", "ghp_" + token),
        ("api-key", "AKIA" + "Q7" * 8),
        ("api-key", "eyJ" + token + ".eyJ" + token + "." + token),
        ("private-key", "-----BEGIN " + "PRIVATE KEY-----"),
        ("authorization-header", "authorization: " + "Bearer " + token),
        ("authorization-header", "'x-api-key': '" + token + "'"),
        ("authorization-header", '"api_key": "' + token + '"'),
        ("authorization-header", '"Authorization": "' + "Bearer " + MOCK_KEYS[0] + '"'),
        ("cookie-header", "set-cookie: session=" + token),
        ("bearer-value", "Bearer " + token),
        ("email", "some.body" + "@" + "example.org"),
        ("ip", ".".join(["192", "168", "7", "9"])),
        ("ip", ".".join(["8", "8", "4", "4"])),
        ("ip", "fe80" + "::1c2d:3e4f"),
    ]
    # A word directly after a line end. In JSON text, the letter "n" is then before it.
    examples += [(name, "\n" + text) for name, text in examples if not name.startswith("path ")]
    examples += [("host-name", f"on {h}.") for h in [socket.gethostname()] if local_names_has("host-name")]
    return examples


def local_names_has(kind: str) -> bool:
    return any(name == kind for name, _, _ in local_names())


def forms(name: str, text: str) -> dict[str, str]:
    """The plain form, the JSON-escaped form, the URL-encoded form and upper case."""
    out = {
        "plain": text,
        "json": json.dumps(json.dumps(text).replace("/", "\\/")),
        "url": urllib.parse.quote(text, safe=""),
    }
    if name.startswith("path ") or name in ("user-name", "host-name", "email"):
        out["upper"] = text.upper()
    return out


def control() -> int:
    failures: list[str] = []
    checks = 0

    def expect(ok: bool, what: str) -> None:
        nonlocal checks
        checks += 1
        if not ok:
            failures.append(what)

    with tempfile.TemporaryDirectory(prefix="scrub-control-") as temp:
        root = Path(temp).resolve()

        # 1. The scan refuses each example, in each form.
        for number, (name, example) in enumerate(planted()):
            for form, text in forms(name, example).items():
                path = root / "scan" / f"{number}-{form}.txt"
                path.parent.mkdir(exist_ok=True)
                path.write_text(f"first line\n{text}\n")
                hits = scan([path])
                expect(any(line >= 2 and hit == name for _, line, hit in hits), f"scan passed {name} ({form})")
        clean = root / "clean.txt"
        clean.write_text(f"{MOCK_KEYS[0]} {MOCK_KEYS[1]} 127.0.0.1:18100 <HOME>/x authorization: <redacted>\n")
        expect(not scan([clean]), "scan refused the clean control text")

        # The whole name of an other user goes away, also with letters and digits of SEP.
        for folder in ("Users", "home"):
            planted_path = "/".join(["", folder, "fu" + "250", "x.py"])
            replaced = Scrubber(root).text(planted_path)
            expect(replaced == "<HOME>/x.py", f"a part of the user name stays after /{folder}")

        # 2. `collect` replaces each example in a made-up SPIKE_HOME.
        home = root / "spike-home"
        token = "0123456789abcdef"
        record = home / "records" / "agent-x" / f"ctl-{token}"
        record.mkdir(parents=True)
        # The scrub does not decode a URL. For a URL-encoded credential, the scan stops `collect`.
        in_url = ("authorization-header", "cookie-header", "bearer-value", "private-key")
        secrets = [
            text
            for name, example in planted()
            for form, text in forms(name, example).items()
            if not (form == "url" and (name in in_url or (name == "ip" and ":" in example)))
        ]
        own = [str(home / "logs" / "agent.log"), str(Path.home() / "x.py"), str(REPO_DIR / "rs"), str(Path.home())]
        secrets += [text for path in own for text in forms("path ", path).values()]
        secrets.append(json.dumps({"authorization": "Bearer " + "Z9" * 12, "cookie": "a=" + "Z9" * 12}))
        traceback = 'Traceback:\n  File "' + "\n".join(secrets) + '", line 1'
        event = {"type": "RUN_ERROR", "message": traceback}
        headers = {"host": "127.0.0.1:18101", "openai-organization": "org-planted-value", "user-agent": "ua"}
        request = {"headers": headers, "body": {"m": f"[run:{token}]"}, "body_text": f"[run:{token}]"}
        for name, obj in (
            ("request.json", request),
            ("upstream-request.json", request),
            ("response-head.json", {"status": 200, "headers": {"set-cookie": "planted-cookie", "server": "uvicorn"}}),
            ("error.json", {"error": traceback}),
            ("close.json", {"start_epoch_ms": 0}),
        ):
            common.write_json(record / name, obj)
        (record / "stream.sse").write_bytes(b"data: " + json.dumps(event).encode() + b"\n\n: raw " + traceback.encode())
        common.append_ndjson(record / "frames.ndjson", {"t_ms": 1, "kind": "event", "text": json.dumps(event)})
        line = {"id": "1", "agent": "agent-x", "run": token, "headers": headers, "body": traceback}
        common.append_ndjson(home / "records" / "model-requests.ndjson", line)
        common.append_ndjson(home / "records" / "model-requests.ndjson", {"id": "1", "phase": "end"})
        common.append_ndjson(home / "progress" / "agent-x.ndjson", {"run": token, "tool": traceback})
        common.append_ndjson(home / "effects" / "agent-x.ndjson", {"run": token, "tool": traceback})
        verdict = {"agent": "agent-x", "evidence": [record.name], "reason": traceback}
        common.write_json(home / "verdicts" / "check" / "agent-x.json", verdict)

        out = root / "out"
        with contextlib.redirect_stdout(io.StringIO()):
            expect(collect(home, out) == 0, "collect failed")
        written = [p for p in out.rglob("*") if p.is_file()]
        expect(len(written) == 11, f"collect wrote {len(written)} files, not 11")
        if written:
            expect(not scan([out]), "scan refused the output of collect")
            everything = "\n".join(p.read_text(errors="replace") for p in written)
            values = [e for name, e in planted() if name not in ("authorization-header", "cookie-header", "private-key")]
            values += [str(home), str(Path.home()), "Z9" * 12, "org-planted-value", "planted-cookie", "Q7" * 12]
            for index, value in enumerate(values):
                expect(value.lower() not in everything.lower(), f"collect kept planted value {index}")
            for marker in ("<SPIKE_HOME>", "<HOME>", "<REPO>", "<TMP>", "<KEY>", "<EMAIL>", "<IP>", "<USER>", REDACTED):
                expect(marker in everything, f"no marker {marker} in the output")
            for path in written:
                if path.suffix in (".json", ".ndjson"):
                    parts = [path.read_text()] if path.suffix == ".json" else path.read_text().splitlines()
                    try:
                        for part in parts:
                            json.loads(part)
                    except ValueError:
                        expect(False, f"{path.name} is not JSON after the scrub")
            manifest = json.loads((out / "manifest.json").read_text())
            expect(manifest["fixtures"][0]["verdicts"] == ["check/agent-x.json"], "evidence is not in the manifest")
            model = (out / "agent-x" / record.name / "model-requests.ndjson").read_text().splitlines()
            expect(len(model) == 2, "the end line of the model request is not in the fixture")

            # The same input gives the same output. An old file goes away.
            first = {p.relative_to(out): p.read_bytes() for p in written}
            (out / "old.txt").write_text("old")
            with contextlib.redirect_stdout(io.StringIO()):
                collect(home, out)
            second = {p.relative_to(out): p.read_bytes() for p in out.rglob("*") if p.is_file()}
            expect(first == second, "two collects of the same input differ")

        # 3. A record that no verdict names is dropped over the limit, and it is listed.
        spare = home / "records" / "agent-x" / "spare"
        spare.mkdir()
        common.write_json(spare / "close.json", {"start_epoch_ms": 0})
        with contextlib.redirect_stdout(io.StringIO()):
            collect(home, out, size_limit=1)
        manifest = json.loads((out / "manifest.json").read_text())
        expect([d["label"] for d in dropped_records(manifest)] == ["spare"], "the dropped record is not listed")
        expect((out / "agent-x" / record.name).is_dir(), "an evidence record was dropped")

        # 4. A URL-encoded credential stops `collect`, and the output does not change.
        before = {p.relative_to(out): p.read_bytes() for p in out.rglob("*") if p.is_file()}
        common.write_json(spare / "error.json", {"error": urllib.parse.quote("Authorization: Bearer " + "Z9" * 12)})
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            status = collect(home, out, size_limit=SIZE_LIMIT)
        after = {p.relative_to(out): p.read_bytes() for p in out.rglob("*") if p.is_file()}
        expect(status == 1 and before == after, "collect wrote a URL-encoded credential")

        # 5. A selection copies only its records. The others get one hash in the manifest.
        common.write_json(spare / "error.json", {"error": "clean"})
        (spare / "stream.sse").write_text(": clean\n\n")
        chosen = home / "records" / "agent-x" / "rec-one"
        chosen.mkdir()
        (chosen / "stream.sse").write_text(": kept\n\n")
        select = root / "select.txt"
        select.write_text(f"# a comment\n\n*/ctl-*\nagent-x/rec-[no]*\n*/no-such-*\n")
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            expect(collect(home, out, select=select) == 0, "collect with a selection failed")
        manifest = json.loads((out / "manifest.json").read_text())
        expect([d["label"] for d in dropped_records(manifest)] == ["spare"], "the record that is not selected")
        expect(dropped_records(manifest)[0]["reason"] == "not selected", "no reason `not selected`")
        files = {name: (spare / name).read_bytes() for name in ("close.json", "error.json", "stream.sse")}
        expect(dropped_records(manifest)[0]["sha256"] == record_hash(files), "wrong hash of a dropped record")
        expect(not (out / "agent-x" / "spare").exists(), "a record that is not selected was copied")
        expect((out / "verdicts" / "check" / "agent-x.json").is_file(), "no verdict file")
        expect((out / "agent-x" / "rec-one" / "stream.sse").is_file(), "no stream.sse of a rec- record")
        expect(not (out / "agent-x" / record.name / "stream.sse").exists(), "stream.sse was copied")
        entry = next(f for f in manifest["fixtures"] if f["label"] == record.name)
        stream = entry["files"]["stream.sse"]
        expect(stream.get("copied") is False and len(stream["sha256"]) == 64, "no hash of stream.sse")
        expect(manifest["selection"]["sha256"] == hashlib.sha256(select.read_bytes()).hexdigest(), "selection hash")
        expect('patterns that match nothing: ["*/no-such-*"]' in output.getvalue(), "unmatched pattern")

        # 6. A secret in a file that is not copied stops `collect`: in a record that is not
        # selected, and in a `stream.sse` that is not copied.
        secret = urllib.parse.quote("Authorization: Bearer " + "Z9" * 12)
        for directory, name in ((spare, "error.json"), (record, "stream.sse")):
            old = (directory / name).read_bytes()
            (directory / name).write_text(json.dumps({"error": secret}))
            before = {p.relative_to(out): p.read_bytes() for p in out.rglob("*") if p.is_file()}
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                status = collect(home, out, select=select)
            after = {p.relative_to(out): p.read_bytes() for p in out.rglob("*") if p.is_file()}
            expect(status == 1 and before == after, f"collect passed a secret in {name} that it does not copy")
            (directory / name).write_bytes(old)

        # 7. `collect` does not delete a directory that it did not make.
        foreign = root / "foreign"
        foreign.mkdir()
        (foreign / "keep.txt").write_text("x")
        try:
            clear_output(foreign)
        except SystemExit:
            pass
        expect((foreign / "keep.txt").is_file(), "clear_output deleted a foreign directory")

    for failure in failures:
        print(f"control FAILED: {failure}", file=sys.stderr)
    print(f"control: {checks - len(failures)} of {checks} checks passed")
    return 1 if failures else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    parser_collect = commands.add_parser("collect")
    parser_collect.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser_collect.add_argument("--select", help="file with patterns; '' for no selection")
    commands.add_parser("scan").add_argument("paths", nargs="+", type=Path)
    commands.add_parser("control")
    args = parser.parse_args()
    if args.command == "collect":
        if args.select is None:
            select = DEFAULT_SELECT if DEFAULT_SELECT.is_file() else None
        else:
            select = Path(args.select) if args.select else None
        if select and not select.is_file():
            parser.error("the selection file is not there")
        return collect(common.SPIKE_HOME, args.out, select=select)
    if args.command == "scan":
        return run_scan(args.paths)
    return control()


if __name__ == "__main__":
    sys.exit(main())
