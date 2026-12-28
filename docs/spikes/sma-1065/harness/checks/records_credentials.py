# SPDX-License-Identifier: Apache-2.0
"""Searches the frames of all records for the model credential.

This script starts no run. It reads the records that the other checks made, so it must run
after all of them. `run.py all` and `run.py check` with no name run it last.

Each agent has a mock key. A frame that holds it went to the AG-UI client. The verdict gives,
for each record that has such a frame, the frame number, the event type and the JSON paths.
Control: the search finds a planted key in a hand-made frame, and finds none in a clean one.
"""

from __future__ import annotations

import json
import re
import sys

import client
import common

CHECK = "records_credentials"
MOCK_KEY = "sk-spike-not-a-key"
LABEL_TOKEN = re.compile(r"-[0-9a-f]{16}$")


def paths_with(value, needle: str, path: str = "$") -> list[str]:
    """The JSON paths of each string that holds the needle."""
    if isinstance(value, dict):
        return [p for key, item in value.items() for p in paths_with(item, needle, f"{path}.{key}")]
    if isinstance(value, list):
        return [p for n, item in enumerate(value) for p in paths_with(item, needle, f"{path}[{n}]")]
    return [path] if isinstance(value, str) and needle in value else []


def frames_with_key(lines: list[dict]) -> tuple[int, list[dict]]:
    """The count of event frames, and one entry for each frame that holds the key."""
    count, found = 0, []
    for line in lines:
        text = line.get("text", "")
        if line.get("kind") != "event":
            continue
        count += 1
        if MOCK_KEY not in text:
            continue
        data = "\n".join(part[5:] for part in text.split("\n") if part.startswith("data:"))
        try:
            event = json.loads(data)
        except ValueError:
            found.append({"frame": count, "type": None, "paths": ["not JSON"]})
            continue
        found.append({"frame": count, "type": event.get("type"), "paths": paths_with(event, MOCK_KEY)[:12]})
    return count, found


def control() -> bool:
    def frame(payload: dict) -> dict:
        return {"kind": "event", "text": "data: " + json.dumps(payload)}

    planted = frame({"type": "RAW", "event": {"data": {"error": {"_client": {"api_key": MOCK_KEY}}}}})
    clean = frame({"type": "RAW", "event": {"data": {"error": "model provider unavailable"}}})
    count, found = frames_with_key([clean, planted])
    path_ok = found and found[0]["paths"] == ["$.event.data.error._client.api_key"]
    return count == 2 and len(found) == 1 and found[0]["frame"] == 2 and bool(path_ok)


def main() -> int:
    control_passed = control()
    for agent in common.AGENTS:
        agent_dir = common.records_dir() / agent
        records = sorted(p for p in agent_dir.iterdir() if p.is_dir()) if agent_dir.is_dir() else []
        hits, families, frames_total = [], {}, 0
        for record in records:
            count, found = frames_with_key(common.read_ndjson(record / "frames.ndjson"))
            frames_total += count
            if found:
                family = LABEL_TOKEN.sub("", record.name)
                families[family] = families.get(family, 0) + 1
                hits.append({"label": record.name, "frames": count, "frames_with_the_key": found})
        if not control_passed or not frames_total:
            result = "not conclusive"
            reason = "The control failed." if not control_passed else "The agent has no recorded frames."
        elif hits:
            result = "exposed"
            reason = (
                f"{len(hits)} of {len(records)} records have a frame to the client that holds the "
                f"model key. Label families: {json.dumps(families, sort_keys=True)}"
            )
        else:
            result = "isolated"
            reason = f"No frame of {len(records)} records ({frames_total} frames) holds the model key."
        client.write_verdict(
            CHECK,
            agent,
            result,
            reason,
            [hit["label"] for hit in hits[:20]],
            {
                "control_passed": control_passed,
                "records_read": len(records),
                "frames_read": frames_total,
                "records_with_the_key": hits[:20],
                "limit": "The search finds only the mock key as plain text. The key is the same "
                "for each agent. The records are those of the checks that ran before this one. "
                "The search reads only event frames, not a body that is no event stream.",
            },
        )
        print(f"{CHECK} {agent}: {result}")
    return 0 if control_passed else 1


if __name__ == "__main__":
    sys.exit(main())
