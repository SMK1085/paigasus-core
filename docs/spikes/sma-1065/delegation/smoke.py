# SPDX-License-Identifier: Apache-2.0
"""One run on each named agent, to see that the stack works. Arguments: scenario, agents."""
import sys, json
import client, dlib
for agent in sys.argv[2:]:
    run = client.new_token(""); tok = dlib.new_delegation()
    r = dlib.run_agent(agent, dlib.body(client.new_token("thr"), run, sys.argv[1]), tok, f"smoke-{run}")
    print(agent, r["status"], r["seconds"], r["error"], dlib.event_types(r)[-6:])
    for e in r["events"]:
        if e.get("type") in ("RUN_ERROR", "TOOL_CALL_RESULT"): print("   ", json.dumps(e)[:400])
    for c in dlib.stub_calls(run):
        print("   call", c["task"], "hdr" if c["token_header"]==tok else c["token_header"], "meta" if c["token_meta"]==tok else c["token_meta"], c.get("outcome"), {k:v for k,v in c["meta"].items() if k!="io.paigasus/delegation"})
