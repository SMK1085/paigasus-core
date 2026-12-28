# Agent AG-UI route Implementation Plan (SMA-1040, the HTTP part)

**Goal:** The gateway serves `GET /agents/{label}` and `POST /agents/{label}/ag-ui`: a caller with the right starts an AG-UI run on an external agent and reads its events.

**Architecture:** An auth layer that only authenticates (`auth::require_agent_caller`), a handler (`adapters/http/agents.rs`), a use case (`application/agent_run.rs`), an egress client (`adapters/agent_client.rs`), and a deny list that resolves names while the gateway runs (`adapters/deny_list.rs`). The route cache (#760) and the run rules (#756) do not change.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 6.4, 7.5, 8 and 16.

## The base of this branch

The base is `feature/sma-1063-gateway-agent-routes` (#760). Two other branches are merged into this branch. When their pull requests are on `main`, rebase this branch and drop these commits:

| Merge | Pull request | Commits that go away |
|---|---|---|
| `c975f76b` | #756, AG-UI run rules | `a6a2252a`, `1b4f023e`, `8ceff776` |
| `eaba6f57` | #757, IAM agent permissions | `773c2d46`, `c8a1de39` |
| `3d21a841` | #757, a later state | `af7e1615`, `6c818936` |
| `56fd1b09` | #756, a later state | `a6a93860` |
| `fa0bbc15` | #759, a later state | `98d7c442`, `f601c270`, `533cd60e` |
| `46f97727` | #760, a later state (the base) | `b2549b73`, `997f74b1` |
| none (the base) | #759 and #760 | `6ffbade9`, `f386e980`, `17a7ad35`, `cb4f0a48`, `6181c31a`, `2c5e0700` |

Later merges of the same branches go away too.

Two counts depend on the order of the merges: the number of error reasons in `rs/crates/libs/paigasus-proto/src/error.rs` and in `ts/packages/paigasus-sdk/tests/presentation.test.ts`. #757 and #759 each add one reason to 177, and this branch adds seven: 186.

## Global Constraints

- One 404 `agent-not-found` for each case of section 8.8: the same status, body, headers and number of IAM calls.
- No header of the client gets to the agent. No address and no text of the agent gets to the client or into a log line.
- The gateway starts without the agent host and without DNS. Each route below `/agents` gives 503 until the deny list is complete.
- With `[agents] enabled = false`, nothing changes.

## Review Focus

1. A label that does not exist costs the same `InvokeAgent` call as a label that exists, on an agent id that the gateway computes.
2. The answer of IAM is about the caller, `InvokeAgent`, the agent PRN and `entry_path = interactive`, with the credential of the caller.
3. A person can name an org that they are not a member of. That request must not use the request rate of that org.
4. The address check runs for each call: the agent client keeps no idle connection.
5. A closed client connection drops the request to the agent, before and after the answer headers.
6. A refused address, a redirect, a 500 and an answer that is not SSE have one answer.

## Tasks

- [x] **Task 1: the reason codes** in `error.proto`, the bindings, `GatewayError`.
- [x] **Task 2: the settings** `max_request_bytes`, `connect_timeout_ms`, `first_byte_timeout_ms`, `sse_max_stream_secs`, `max_event_bytes`.
- [x] **Task 3: the deny list.** Names resolve in the background and again each 30 s. The agent client uses the list with all dependencies, the agent host and `denied_targets`. The MCP and model clients use a list with the agent host. The start warning of section 8.6.
- [x] **Task 4: the caller.** `require_agent_caller`, the org from an agent grant, the `InvokeAgent` question with its context, the request rate with no foreign org.
- [x] **Task 5: the agent client** and its address tests.
- [x] **Task 6: the use case and the routes**, the relay, the log line, the metrics.
- [x] **Task 7: the wiring** in `runtime.rs` and `main.rs`, T1 and T2 over HTTP.
- [x] **Task 8: the records of the spike and the official AG-UI SDK** through the route.
- [x] **Task 9: `gateway.toml.example` and the runbooks.**

## After the security review (2026-12-29)

- [x] The relay runs in a task of its own, so the time limit holds for a client that does not read.
- [x] `EventFilter` knows the end of the run. No event passes after it.
- [x] Only `platform_admin` at Root is a relation to each org. The route cache has at most 10,000 orgs.
- [x] The default log filter keeps the HTTP and TLS crates at `info`.
- [x] `absent_agent` is computed for each request.
- [x] The agent gets `protocolVersion` `"1.0"` when the client declares a 1.x version (decision of the owner).
- [x] A run that the agent ends with `RUN_ERROR` has the outcome `agent_error`. A client that goes away after the
      last event does not change the outcome.
- [x] The runbook: the accounts, the registration, the check of a new agent, TLS to the agent host, the times.
