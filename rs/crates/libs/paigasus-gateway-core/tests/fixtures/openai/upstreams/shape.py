# SPDX-License-Identifier: Apache-2.0
"""Wire-shape signature of a recorded stream or body, and the selection of runs (SMA-762 spec § 5.2).

A record shape holds the key paths of one JSON record, and the values of a few small keys.
It never holds text or an argument value. A stream signature is the list of record shapes,
with consecutive equal shapes merged. Only the standard library is used.

    python3 -I shape.py <file>                       print the signature as JSON
    python3 -I shape.py --select <scratch>/<server> --into <upstreams>/<server>
    python3 -I shape.py --self-test
"""

import argparse
import hashlib
import json
import pathlib
import re
import shutil
import sys
import tempfile

VALUE_KEYS = frozenset({"object", "finish_reason", "role", "type", "index"})
CAPTURE_NAME = re.compile(r"^(?P<cell>.+)__r(?P<run>\d+)\.(?P<ext>sse|json)$")


def records(raw: bytes) -> list[str]:
    """The `data:` payload of each SSE event. Comment lines and other fields are ignored."""
    out = []
    for event in re.split(r"\r?\n\r?\n", raw.decode("utf-8", "replace")):
        data = []
        # An SSE line ends at CRLF, CR or LF only. `str.splitlines()` also splits at U+2028,
        # U+2029, U+0085, \x0b, \x0c and \x1c-\x1e, which can occur inside a JSON string.
        for line in re.split(r"\r\n|\r|\n", event):
            if line.startswith("data:"):
                v = line[5:]
                data.append(v[1:] if v.startswith(" ") else v)
        if data:
            out.append("\n".join(data))
    return out


def _walk(value, path: str, out: set[str]) -> None:
    if isinstance(value, dict):
        if path:
            out.add(path)
        for k, v in value.items():
            _walk(v, f"{path}.{k}" if path else k, out)
    elif isinstance(value, list):
        sub = path + "[]"
        out.add(sub)
        for v in value:
            _walk(v, sub, out)
    else:
        out.add(path)
        key = path.rsplit(".", 1)[-1]
        if key in VALUE_KEYS:
            out.add(f"{path}={json.dumps(value)}")


def shape(record: str):
    text = record.strip()
    if text == "[DONE]":
        return "DONE"
    try:
        value = json.loads(text)
    except json.JSONDecodeError:
        return ["NOT_JSON"]
    out: set[str] = set()
    _walk(value, "", out)
    return sorted(out)


def signature(raw: bytes, kind: str) -> list:
    if kind == "body":
        return shape(raw.decode("utf-8", "replace"))
    merged: list = []
    for rec in records(raw):
        s = shape(rec)
        if not merged or merged[-1] != s:
            merged.append(s)
    return merged


def _kind(ext: str) -> str:
    return "stream" if ext == "sse" else "body"


def select(scratch: pathlib.Path, into: pathlib.Path) -> list[str]:
    """Keep r1 of each cell, and each later run with a new signature. Error files are not copied.
    A kept file with a manifest entry of the same sha256 keeps that entry (its computed fields and
    rule annotations); only the recording fields change. A changed capture gets a new stub entry.
    Then, for each cell in the scratch set, each destination capture that this run did not keep is
    removed: the file, its `.request.json` sidecar and its manifest entry (also when the file is
    already gone). Each removal adds the line `removed <name> (<K> rule decisions)`. The manifest
    `run` must equal the run in the name (1 without a suffix); if not, another cell owns the file
    and it stays. A suffixed name with no entry stays too, with the line
    `kept <name> (no manifest entry; cannot tell its cell)`. Cells that are not in the scratch set,
    entries of other directories, and `.error.json` files stay."""
    cells: dict[tuple[str, str], dict[int, pathlib.Path]] = {}
    for f in sorted(scratch.iterdir()):
        m = CAPTURE_NAME.match(f.name)
        if m:
            cells.setdefault((m["cell"], m["ext"]), {})[int(m["run"])] = f
    status: dict[str, int] = {}
    runs_file = scratch / "runs.jsonl"
    if runs_file.exists():
        for line in runs_file.read_text().splitlines():
            if line.strip():
                row = json.loads(line)
                status[row["file"]] = row["status"]
    into.mkdir(parents=True, exist_ok=True)
    manifest_path = into.parent / "manifest.json"
    manifest = json.loads(manifest_path.read_text()) if manifest_path.exists() else {}
    captures = manifest.setdefault("captures", [])
    lines = []
    kept_names: set[str] = set()
    for (cell, ext), by_run in sorted(cells.items()):
        seen: list = []
        kept: list[int] = []
        dropped: list[int] = []
        first = min(by_run)
        for n in sorted(by_run):
            sig = signature(by_run[n].read_bytes(), _kind(ext))
            if n == first or sig not in seen:
                seen.append(sig)
                kept.append(n)
                new = f"{cell}.{ext}" if n == 1 else f"{cell}__r{n}.{ext}"
                src = by_run[n]
                shutil.copyfile(src, into / new)
                req = src.with_name(src.name + ".request.json")
                if req.exists():
                    shutil.copyfile(req, into / (new + ".request.json"))
                else:
                    # No request for this response: an old sidecar would pair it with another request.
                    (into / (new + ".request.json")).unlink(missing_ok=True)
                key = f"{into.name}/{new}"
                entry = {
                    "file": key,
                    "kind": _kind(ext),
                    "sha256": hashlib.sha256(src.read_bytes()).hexdigest(),
                    "http_status": status.get(src.name),
                    "run": n,
                }
                old = next((c for c in captures if c.get("file") == key), None)
                if old is not None and old.get("sha256") == entry["sha256"]:
                    # The same capture again: keep its computed fields and its approved rule
                    # decisions, and update only the recording fields. An unknown status keeps
                    # the recorded one.
                    old.update({k: v for k, v in entry.items() if v is not None})
                else:
                    captures[:] = [c for c in captures if c.get("file") != key]
                    captures.append(entry)
            else:
                dropped.append(n)
        lines.append(f"{cell}.{ext}: kept r{kept} dropped r{dropped}")
        kept_names.update(f"{cell}.{ext}" if n == 1 else f"{cell}__r{n}.{ext}" for n in kept)
    # Remove what an earlier selection left for a cell of this scratch set. A name is stale when it
    # fits the cell, this run did not keep it, and the manifest `run` of its entry equals the run in
    # the name (1 without a suffix). A different `run` means another cell owns the file. A suffixed
    # name with no entry is kept and reported. Other directories and non-capture files stay.
    prefix = f"{into.name}/"
    for cell, ext in sorted(cells):
        pattern = re.compile(rf"^{re.escape(cell)}(?:__r(\d+))?\.{re.escape(ext)}$")
        names = {f.name for f in into.iterdir() if f.is_file()}
        names |= {c["file"][len(prefix) :] for c in captures if str(c.get("file", "")).startswith(prefix)}
        for name in sorted(names):
            m = pattern.match(name)
            if not m or name in kept_names:
                continue
            key = prefix + name
            entry = next((c for c in captures if c.get("file") == key), None)
            if entry is None and m[1] is not None:
                # Only a suffixed name on disk: it can be the run-1 file of another cell.
                lines.append(f"kept {name} (no manifest entry; cannot tell its cell)")
                continue
            if entry is not None and entry.get("run") != (int(m[1]) if m[1] is not None else 1):
                continue  # The recorded run differs: the file belongs to another cell.
            rules = entry.get("rules") if entry else None
            decisions = sum(1 for r in rules if isinstance(r, dict) and "decision" in r) if isinstance(rules, list) else 0
            (into / name).unlink(missing_ok=True)
            (into / (name + ".request.json")).unlink(missing_ok=True)
            captures[:] = [c for c in captures if c.get("file") != key]
            lines.append(f"removed {name} ({decisions} rule decisions)")
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")
    return lines


def _chunk(delta: dict, finish=None, obj="chat.completion.chunk") -> str:
    c = {"id": "x", "object": obj, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}
    return "data: " + json.dumps(c) + "\n\n"


def _stream(n_reason: int, text: str, args: str, extra_key: bool = False, obj="chat.completion.chunk") -> bytes:
    s = _chunk({"role": "assistant", "content": ""}, obj=obj)
    for _ in range(n_reason):
        d: dict = {"reasoning_content": "think " + text}
        if extra_key:
            d["reasoning"] = "x"
        s += _chunk(d, obj=obj)
    s += _chunk({"content": text}, obj=obj)
    s += _chunk({"tool_calls": [{"index": 0, "function": {"name": "get_weather", "arguments": args}}]}, obj=obj)
    s += _chunk({}, "tool_calls", obj=obj) + "data: [DONE]\n\n"
    return s.encode()


def self_test() -> int:
    fails = []

    def check(cond: bool, what: str) -> None:
        if not cond:
            fails.append(what)

    base = signature(_stream(3, "aaa", '{"city":"Paris"}'), "stream")
    check(base == signature(_stream(3, "bbbb", '{"city":"Lima","unit":"c"}'), "stream"), "text and args ignored")
    check(base == signature(_stream(7, "aaa", '{"city":"Paris"}'), "stream"), "reasoning count ignored")
    check(base != signature(_stream(3, "aaa", "{}", extra_key=True), "stream"), "extra key differs")
    check(base != signature(_stream(3, "aaa", "{}", obj="chat.completion"), "stream"), "object value differs")
    check(base[-1] == "DONE", "DONE record")

    # A U+2028 inside a JSON string is not an SSE line end: the record must still parse.
    ls = chr(0x2028)

    def sep_stream(args: dict) -> bytes:
        call = {"index": 0, "function": {"name": "f", "arguments": args}}
        rec = {"choices": [{"index": 0, "delta": {"tool_calls": [call]}, "finish_reason": None}]}
        return ("data: " + json.dumps(rec, ensure_ascii=False) + "\n\n").encode()

    sep = sep_stream({"a": f"x{ls}y\u0085z\x0b"})
    check(len(records(sep)) == 1 and ls in records(sep)[0], "line separators stay inside the record")
    check(signature(sep, "stream") != [["NOT_JSON"]], "U+2028 record parses")
    check(signature(sep, "stream") != signature(sep_stream({"a": f"x{ls}y", "b": 1}), "stream"), "extra key differs")
    body = signature(b'{"choices":[{"message":{"content":"hi"}}]}', "body")
    check(body == ["choices[]", "choices[].message", "choices[].message.content"], "body shape")
    with tempfile.TemporaryDirectory() as d:
        scratch, into = pathlib.Path(d) / "s", pathlib.Path(d) / "u" / "vllm"
        scratch.mkdir()
        runs = {1: _stream(3, "a", "{}"), 2: _stream(5, "b", "{}"), 3: _stream(3, "a", "{}", extra_key=True)}
        for n, raw in runs.items():
            (scratch / f"x__r{n}.sse").write_bytes(raw)
            (scratch / f"x__r{n}.sse.request.json").write_text("{}")
        (scratch / "x__r1.sse.error.json").write_text("{}")
        rows = [{"file": f"x__r{n}.sse", "status": 200, "bytes": 1, "sha256": "0", "run": n} for n in runs]
        (scratch / "runs.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
        select(scratch, into)
        got = sorted(p.name for p in into.iterdir())
        check(got == ["x.sse", "x.sse.request.json", "x__r3.sse", "x__r3.sse.request.json"], f"select kept {got}")
        m = json.loads((into.parent / "manifest.json").read_text())["captures"]
        check([c["file"] for c in m] == ["vllm/x.sse", "vllm/x__r3.sse"] and m[0]["http_status"] == 200, "manifest stubs")
        # A second selection into another server directory keeps the first server's entries.
        select(scratch, into.parent / "ollama")
        m = json.loads((into.parent / "manifest.json").read_text())["captures"]
        want = ["vllm/x.sse", "vllm/x__r3.sse", "ollama/x.sse", "ollama/x__r3.sse"]
        check(sorted(c["file"] for c in m) == sorted(want), f"second server keeps first: {[c['file'] for c in m]}")
        # Selecting an unchanged capture again keeps its computed fields and rule decisions.
        mp = into.parent / "manifest.json"
        doc = json.loads(mp.read_text())
        for c in doc["captures"]:
            if c["file"] == "vllm/x.sse":
                c.update({"verdict": "pass", "rules": [{"rule": "r", "decision": "accepted"}], "run": 9})
        mp.write_text(json.dumps(doc))
        rows[0]["status"] = 201
        (scratch / "runs.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
        select(scratch, into)
        m = {c["file"]: c for c in json.loads(mp.read_text())["captures"]}
        x = m["vllm/x.sse"]
        check(x.get("verdict") == "pass" and x.get("rules") == [{"rule": "r", "decision": "accepted"}], f"kept {x}")
        check(x["run"] == 1 and x["http_status"] == 201, f"recording fields updated {x}")
        check(len(m) == 4, f"no duplicate entry {sorted(m)}")
        # A changed capture replaces the entry with a stub: its old decisions do not apply.
        (scratch / "x__r1.sse").write_bytes(_stream(3, "a", "{}") + b": changed\n\n")
        select(scratch, into)
        x = {c["file"]: c for c in json.loads(mp.read_text())["captures"]}["vllm/x.sse"]
        check("verdict" not in x and "rules" not in x, f"changed capture gets a stub {x}")
    # An earlier selection must not leave outputs behind when a new scratch drops a run.
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        scratch, into = root / "s", root / "u" / "vllm"
        scratch.mkdir()
        into.mkdir(parents=True)
        same = _stream(3, "a", "{}")
        for n in (1, 3):
            (scratch / f"x__r{n}.sse").write_bytes(same)
        (scratch / "auto-think__r1.json").write_bytes(b'{"choices":[]}')
        old_names = [
            "x.sse",
            "x.sse.request.json",
            "x__r3.sse",
            "x__r3.sse.request.json",
            "x__r3.sse.error.json",
            "y__r3.sse",
            "y__r3.sse.request.json",
            "auto-think__n2.json",
        ]
        for name in old_names:
            (into / name).write_text("old")
        rules = [{"rule": "a", "decision": "accepted"}, {"rule": "b", "decision": "rejected"}, {"rule": "c"}]
        old = [
            {"file": "vllm/x.sse", "kind": "stream", "sha256": "0", "run": 1},
            {"file": "vllm/x__r3.sse", "kind": "stream", "sha256": "0", "run": 3, "rules": rules},
            {"file": "vllm/y__r3.sse", "kind": "stream", "sha256": "0", "run": 3},
            {"file": "vllm/auto-think__n2.json", "kind": "body", "sha256": "0", "run": 1},
            {"file": "ollama/x__r3.sse", "kind": "stream", "sha256": "0", "run": 3},
        ]
        mp = into.parent / "manifest.json"
        mp.write_text(json.dumps({"captures": old}))
        lines = select(scratch, into)
        names = {p.name for p in into.iterdir()}
        files = {c["file"] for c in json.loads(mp.read_text())["captures"]}
        check("x__r3.sse" not in names and "x__r3.sse.request.json" not in names, f"stale capture removed {sorted(names)}")
        check("vllm/x__r3.sse" not in files, f"stale entry removed {sorted(files)}")
        check("removed x__r3.sse (2 rule decisions)" in lines, f"removal line {lines}")
        check("x.sse" in names and "vllm/x.sse" in files, "kept x stays")
        check("x.sse.request.json" not in names, "old sidecar removed when the new source has none")
        check("x__r3.sse.error.json" in names, "error file stays")
        check({"y__r3.sse", "y__r3.sse.request.json"} <= names and "vllm/y__r3.sse" in files, "cell not in scratch stays")
        check("ollama/x__r3.sse" in files, "other directory entry stays")
        check("auto-think__n2.json" in names and "vllm/auto-think__n2.json" in files, "auto-think does not match n2")
        check(sum("removed" in line for line in lines) == 1, f"one removal only {lines}")
        # A stale entry whose file is already gone is removed too. A name that another cell keeps stays.
        doc = json.loads(mp.read_text())
        doc["captures"].append({"file": "vllm/x__r2.sse", "kind": "stream", "sha256": "0", "run": 2})
        mp.write_text(json.dumps(doc))
        lines = select(scratch, into)
        files = {c["file"] for c in json.loads(mp.read_text())["captures"]}
        check("vllm/x__r2.sse" not in files and "removed x__r2.sse (0 rule decisions)" in lines, f"missing file {lines}")
        for name in ("foo__r1.sse", "foo__r2.sse", "foo__r2__r1.sse"):
            (scratch / name).write_bytes(same)
        select(scratch, into)
        check((into / "foo__r2.sse").exists(), "name kept by cell foo__r2 is not removed by cell foo")
    # Another cell's run-1 file looks like run 2 of this cell. The manifest `run` field tells them apart.
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        scratch, into = root / "s", root / "u" / "vllm"
        scratch.mkdir()
        into.mkdir(parents=True)
        (scratch / "foo__r1.sse").write_bytes(_stream(3, "a", "{}"))
        for name in ("foo__r2.sse", "foo__r2.sse.request.json", "foo__r5.sse", "foo.sse"):
            (into / name).write_text("old")
        old = [{"file": "vllm/foo__r2.sse", "kind": "stream", "sha256": "0", "run": 1}]
        mp = into.parent / "manifest.json"
        mp.write_text(json.dumps({"captures": old}))
        lines = select(scratch, into)
        files = {c["file"] for c in json.loads(mp.read_text())["captures"]}
        names = {p.name for p in into.iterdir()}
        check({"foo__r2.sse", "foo__r2.sse.request.json"} <= names, f"other cell file stays {sorted(names)}")
        check("vllm/foo__r2.sse" in files, f"other cell entry stays {sorted(files)}")
        check(not any(line.startswith("removed foo__r2") for line in lines), f"no removal of foo__r2 {lines}")
        check("foo__r5.sse" in names, "suffixed file with no entry stays")
        check("kept foo__r5.sse (no manifest entry; cannot tell its cell)" in lines, f"kept line {lines}")
    for f in fails:
        print(f"self-test FAILED: {f}", file=sys.stderr)
        return 1
    print("shape self-test: all checks passed")
    return 0


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("file", nargs="?", type=pathlib.Path)
    p.add_argument("--select", type=pathlib.Path, metavar="SCRATCH")
    p.add_argument("--into", type=pathlib.Path)
    p.add_argument("--self-test", action="store_true")
    a = p.parse_args()
    if a.self_test:
        return self_test()
    if a.select:
        if not a.into:
            print("--select requires --into", file=sys.stderr)
            return 2
        print("\n".join(select(a.select, a.into)))
        return 0
    if not a.file:
        p.print_usage(sys.stderr)
        return 2
    kind = _kind(a.file.suffix.lstrip("."))
    print(json.dumps(signature(a.file.read_bytes(), kind)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
