# SPDX-License-Identifier: Apache-2.0
"""Sends the runs. Usage: drive.py [set...]. No name: all sets. One set is one record file.

observe-*   each call gets its answer after 0.3 s. No refusal. For the time of the events.
enforce-*   the gateway holds a call until its event comes, or refuses it after 2 s.
delay-*     as enforce, and the stream arrives late at the gateway.
approval-*  an approval in A: the call comes in the run after the interrupt.
attack-<framework>-<shared|other>-<size>-<tasks>
            2 or 8 runs at the same time on an agent with wrong developer code. The tasks come
            from a list of 1, 2, 5 or 20 common tasks, or each task is unique.
liveid-*    as attack, and the live gateway uses the rule `id-many`.
hostile     an agent that uses the token of a different run, with and without a false event.
control-*   calls that the gateway must refuse.
"""

from __future__ import annotations

import asyncio
import json
import random
import sys
import time

import table  # isort: skip  (it sets the import path, so it is first)

import client
import common
import httpx
import mock  # noqa: UP026  (the file next to this one)

REPEAT = 20  # runs of each scenario
PARALLEL = 6
SCENARIOS = ["mix", "same-parallel", "same-serial", "fixed-id", "big", "rewrite", "retry", "other-tool", "own-calls"]
FORM_REPEAT = 5
GOOD = ["strands", "langgraph", "langgraph-nostream", "helikon"]
FRAMEWORKS = ["strands", "langgraph", "helikon"]
POOLS = [1, 2, 5, 20, 0]  # 0: each task is unique
ROUNDS = {2: 40, 8: 15}  # runs at the same time: rounds


async def one(
    agent: str,
    scenario: str,
    record_set: str,
    *,
    run: str | None = None,
    thread: str | None = None,
    body: dict | None = None,
    text: str = "Do the task.",
    **query,
) -> dict:
    run = run or client.new_token("run")
    thread = thread or client.new_token("thr")
    body = body or {"messages": [client.user_message(text, run, scenario)]}
    body = {
        "threadId": thread,
        "runId": client.new_token("agui"),
        "state": {},
        "tools": [],
        "context": [],
        "forwardedProps": {},
        "messages": [],
        **body,
    }
    events = []
    params = {"set": record_set, "run": run, "scenario": scenario, **query}
    async with httpx.AsyncClient(timeout=90, trust_env=False) as http:
        async with http.stream("POST", f"{table.GATEWAY_URL}/run/{agent}", params=params, json=body) as response:
            async for line in response.aiter_lines():
                if line.startswith("data:"):
                    events.append(json.loads(line[5:]))
    last = events[-1]["type"] if events else None
    if last != "RUN_FINISHED":
        print(f"  {record_set} {agent} {scenario} {run}: last event {last}", flush=True)
    return {"run": run, "thread": thread, "events": events}


async def pool(jobs: list, size: int = PARALLEL) -> list:
    gate = asyncio.Semaphore(size)

    async def guarded(job):
        async with gate:
            return await job

    return await asyncio.gather(*(guarded(j) for j in jobs))


async def scenarios(agent: str, record_set: str, **query) -> None:
    names = [s for s in SCENARIOS for _ in range(REPEAT)]
    names += [f"form-{n}" for n in range(len(mock.FORMS)) for _ in range(FORM_REPEAT)]
    random.shuffle(names)
    await pool([one(agent, s, record_set, **query) for s in names])


async def packaged() -> None:
    names = ["mix", "same-parallel", "same-serial"] * REPEAT
    await pool([one("helikon-packaged", s, "observe-helikon-packaged") for s in names])


async def delay(agent: str) -> None:
    jobs = [
        one(agent, "mix", f"delay-{agent}", mode="enforce", delay=d) for d in (0.1, 0.5, 1.5, 3) for _ in range(REPEAT)
    ]
    await pool(jobs)


def interrupt_id(events: list[dict]) -> str | None:
    for event in reversed(events):
        outcome = event.get("outcome")
        if isinstance(outcome, dict) and outcome.get("interrupts"):
            return outcome["interrupts"][0]["id"]
    return None


async def approval(agent: str, mode: str, carry: int) -> None:
    record_set = f"approval-{agent}-{mode}{'-carry' if carry else ''}"

    async def both() -> None:
        first = await one(agent, "approval", record_set, mode=mode)
        found = interrupt_id(first["events"])
        if agent.startswith("strands"):
            entry = {"interruptId": found, "status": "resolved", "payload": {"approved": True}}
            body = {"resume": [entry]}
        else:
            body = {"forwardedProps": {"command": {"resume": {"decisions": [{"type": "approve"}]}}}}
        await one(
            agent,
            "approval-resume",
            record_set,
            thread=first["thread"],
            body=body,
            mode=mode,
            carry=carry,
            carry_from=first["run"],
        )

    await pool([both() for _ in range(REPEAT)])


async def attack(agent: str, parallel: int, size: int, start: str = "attack", rule: str = "fields") -> None:
    # Size -1: each task is unique, and the model uses one fixed tool call id for all calls.
    name = f"{start}-{agent}-{parallel}-{({0: 'unique', -1: 'fixedid'}).get(size, size)}"

    async def user(delay_s: float) -> None:
        await asyncio.sleep(delay_s)
        run = client.new_token("run")
        if size < 0:
            return await one(agent, "fixed-id", name, run=run, mode="enforce", rule=rule)
        picks = [random.randrange(size) if size else f"{run.split('-')[1]}x{n}" for n in range(2)]
        await one(agent, f"pick-{picks[0]}-{picks[1]}", name, run=run, mode="enforce", rule=rule)

    for _ in range(ROUNDS[parallel]):
        await asyncio.gather(*(user(random.uniform(0, 0.15)) for _ in range(parallel)))


async def hostile() -> None:
    for forge in (0, 1):
        for _ in range(REPEAT):
            victim = client.new_token("run")
            wait = asyncio.create_task(one("hostile", "victim", "hostile", run=victim, mode="enforce", wait=1))
            await asyncio.sleep(0.2)
            await one(
                "hostile", f"forge-{forge}", "hostile", text=f"[victim:{victim}][forge:{forge}]", mode="enforce", wait=1
            )
            await wait


async def send(token: str, tool: str, task: str, kind: str) -> None:
    message = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool,
            "arguments": {"task": task},
            "_meta": {common.DELEGATION_META: token, table.TRUTH_META: kind},
        },
    }
    async with httpx.AsyncClient(timeout=30, trust_env=False) as http:
        await http.post(f"{table.GATEWAY_URL}/mcp", json=message)


async def token_of(run: str, job: asyncio.Task) -> str:
    while not job.done():
        await asyncio.sleep(0.02)
        async with httpx.AsyncClient(trust_env=False) as http:
            if tokens := (await http.get(f"{table.GATEWAY_URL}/tokens", params={"run": run})).json():
                return tokens[0]
    raise RuntimeError(f"{run} ended before its token was known")


async def controls(agent: str) -> None:
    record_set = f"control-{agent}"

    async def direct() -> None:
        # A run of A is open. A different client has its token. The scenario makes 5 calls.
        run = client.new_token("run")
        job = asyncio.create_task(one(agent, "mix", record_set, run=run, mode="enforce", test="direct"))
        token = await token_of(run, job)
        await asyncio.gather(
            send(token, "agent_b", f"{run} never asked", "control-absent"),
            send(token, "agent_c", f"{run} task 4", "control-other-name"),
            job,
        )

    async def copy() -> None:
        # The same call two times: A made one call, so one of the two must be refused.
        run = client.new_token("run")
        job = asyncio.create_task(one(agent, "mix", record_set, run=run, mode="enforce", test="copy"))
        token = await token_of(run, job)
        await send(token, "agent_b", f"{run} task 5", "control-copy")
        await job

    await pool([direct() for _ in range(REPEAT)])
    await pool([copy() for _ in range(REPEAT)])
    # The matcher gets no event, so it must refuse each call.
    await pool([one(agent, "mix", record_set, mode="enforce", blind=1) for _ in range(REPEAT)])


def sets() -> dict:
    table_of_sets = {}
    for agent in GOOD:
        table_of_sets[f"observe-{agent}"] = lambda a=agent: scenarios(a, f"observe-{a}")
        table_of_sets[f"enforce-{agent}"] = lambda a=agent: scenarios(a, f"enforce-{a}", mode="enforce")
    for agent in ("strands", "langgraph"):
        table_of_sets[f"enforce-{agent}-id"] = lambda a=agent: scenarios(
            a, f"enforce-{a}-id", mode="enforce", rule="id-many"
        )
    table_of_sets["observe-helikon-packaged"] = packaged
    for agent in FRAMEWORKS:
        table_of_sets[f"delay-{agent}"] = lambda a=agent: delay(a)
        table_of_sets[f"control-{agent}"] = lambda a=agent: controls(a)
    for agent in ("strands", "langgraph"):
        table_of_sets[f"approval-{agent}"] = lambda a=agent: approval(a, "observe", 0)
        table_of_sets[f"approval-{agent}-enforce"] = lambda a=agent: approval(a, "enforce", 0)
        table_of_sets[f"approval-{agent}-enforce-carry"] = lambda a=agent: approval(a, "enforce", 1)
    for framework in FRAMEWORKS:
        for kind, parallel in (("shared", 2), ("shared", 8), ("other", 2)):
            for size in POOLS:
                agent = f"{framework}-{kind}"
                table_of_sets[f"attack-{agent}-{parallel}-{size or 'unique'}"] = lambda a=agent, p=parallel, s=size: (
                    attack(a, p, s)
                )
    for framework in ("strands", "langgraph"):  # Helikon sends no id
        table_of_sets[f"attack-{framework}-other-2-fixedid"] = lambda a=f"{framework}-other": attack(a, 2, -1)
        # The worst case, equal tasks, with the id rule in the live gateway.
        table_of_sets[f"liveid-{framework}-other-2-1"] = lambda a=f"{framework}-other": attack(
            a, 2, 1, "liveid", "id-many"
        )
    table_of_sets["hostile"] = hostile
    return table_of_sets


def main() -> int:
    global REPEAT, FORM_REPEAT, ROUNDS
    names = sys.argv[1:]
    if names[:1] == ["--smoke"]:
        REPEAT, FORM_REPEAT, ROUNDS, names = 1, 1, {2: 1, 8: 1}, names[1:]
    available = sets()
    # `start*` selects each set with this start. A name with no set stays, so it is an error below.
    names = [m for n in names for m in ([a for a in available if n[-1] == "*" and a.startswith(n[:-1])] or [n])]
    if unknown := set(names) - set(available):
        print(f"unknown set: {', '.join(sorted(unknown))}. Sets: {', '.join(available)}")
        return 2
    for name in names or available:
        started = time.monotonic()
        asyncio.run(available[name]())
        print(f"{name}: {time.monotonic() - started:.0f} s", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
