# Limits of long AG-UI streams Implementation Plan (SMA-1043)

**Goal:** A long run, a broken run and an interrupted run of an external agent each have a correct end: the client gets one final event, and the gateway holds no stream longer than its limits.

**Architecture:** The relay task of `application/agent_run.rs` (#764) gets three clocks (total, idle, keep-alive) and waits for the end of its route in `AgentRouteCache::ended`. The stream caps use the `StreamCounter` of the MCP route with a gauge of their own. `EventFilter` drops the comments of the agent.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 7.3, 8.3, 8.5, 8.7 and 8.8.

**Base:** `feature/sma-1040-agent-ag-ui-route` (#764).

## Not in this plan

`resume` stays refused for each caller until SMA-1083. The interrupt outcome of `RUN_FINISHED` passes with no change.

## Global Constraints

- One final event for each stream. After the end of the run, the gateway adds no error.
- The limits hold for a client that does not read, and the memory of a stream has a limit.
- No text of the agent in an error, a log line or a metric label.

## Decisions

1. **The idle limit has the code `agent-stream-limit`** and an outcome of its own, `idle_limit`. The spec names no code for it.
2. **A comment or a part of an event of the agent is not an event** (section 8.7: "a run with no event"). A dropped event is one.
3. The time in which the gateway waits for a slow client does not count for the idle limit.
4. The keep-alive counts from the last frame to the client. So an agent that sends only dropped events gives comments too.
5. `keepalive_secs` is 1 to 55, so that a wrong value cannot bring the cut at 60 s or 300 s back.
6. A run takes its place in the stream caps after the check of the body, and holds it until the client stream ends. So the number of clients that do not read has a limit too. The caps count for each replica, as for MCP.
7. A stream waits for a change of the routes and for the age of the entry. The refresh task loads the entry. Only when the entry is too old, the stream loads it one time (3 s at most) before it ends, because a slow refresh of other orgs can come too late. The wait is a read of the cache entry, so the org of an open stream does not become idle.
8. After the final event, the gateway sends no comment and waits 5 s at most for the agent to close. The time is a constant, and late events do not make it longer.
9. A new reason, `agent-route-changed` (948), as section 7.3 names it.

## Tasks

- [x] **Task 1: the reason** in `error.proto`, the bindings and the presentation table.
- [x] **Task 2: the filter** drops comments. `SseSplitter::with_comments` goes away.
- [x] **Task 3: `AgentRouteCache::ended`.**
- [x] **Task 4: the relay**: the idle limit, the keep-alive, the end of the route.
- [x] **Task 5: the settings and the stream caps.**
- [x] **Task 6: the metrics**: three outcomes, `gateway_agent_streams_open`, `gateway_agent_events_total`.
- [x] **Task 7: the runbooks and `gateway.toml.example`.**
