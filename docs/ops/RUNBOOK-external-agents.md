# RUNBOOK: external agents on the gateway (SMA-1040)

This runbook is for the platform operator. It explains the group `[agents]` of the gateway and the routes
`GET /agents/{label}` and `POST /agents/{label}/ag-ui`. The design is
`docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`. The permissions are in
`RUNBOOK-agent-permissions.md`. Each setting is in `gateway.toml.example`.

## 1. Before you set `enabled = true`

1. Make the thread key: exactly 32 random bytes in a file. Each replica needs the same key.
2. Make a service account with the role `agent_gateway` at Root, and an API key for the link to the agent
   host. Do not use the IAM service credential of the gateway.
3. Set `denied_targets`. Name the real address of IAM, of the agent host, of the databases and of each other
   platform service. The gateway refuses the addresses that its own configured names resolve to. It cannot
   see an address behind a forwarder, and it does not know the pod addresses behind a Service name.
4. Set `[[agents.private_target]]` only for an org that has an agent at a private address. Give the org the
   smallest range. **Never use the pod range or the Service range of the cluster:** a tenant could then
   register a platform service as an agent.

The gateway writes a warning when a dependency is on loopback, a private target exists and
`denied_targets` is empty.

## 2. The thread key

The gateway changes the `threadId` of a client with this key, so two callers never share the state of an
agent. **There is no rotation.** After a change of the key, the agents do not find the state of an old
thread, and a second key would not help. If you lose the key, each conversation starts again.

An application that uses one service account for many end users gets no separation between them. Its thread
ids must be values that nobody can guess.

## 3. The answers

| Answer | Cause |
|---|---|
| 404 with no body | `[agents]` is off. |
| 404 `agent-not-found` | The label does not exist, the agent is disabled, it has no path `interactive`, or the caller has no `InvokeAgent` on it. The client cannot see which. The log line `agent call refused` has the `reason`. |
| 503 `agent-registry-unavailable` | The agent host does not answer and the routes in memory are older than 300 s. Or a name in the list of refused addresses did not resolve since the start. Look for `does not resolve` in the log: it names the config key. |
| 400 `agent-input-refused` | The run input breaks a rule, or it is too large. The text names the rule. |
| 502 `agent-credential-refused` | The agent answered 401 or 403. |
| 502 `agent-unavailable` | Each other failure of the agent. The field `outcome` of the log line `agent run ended` has the class. `address` means that the address is not permitted. |
| An event `RUN_ERROR` with `agent-stream-limit`, `agent-event-refused` or `agent-unavailable` | The gateway ended the stream: the time limit, an event that is too large or not valid, a broken connection, or a stream that ended before the end of the run. |

## 4. Know these points

- A caller who names an org that they have no relation to gets the 404. The gateway does not load the routes
  of that org, and the call does not count for the request rate of the org.
- For an unknown label, the gateway asks IAM about an agent id that does not exist. So the answer takes the
  same time as for an agent with no right. The audit log of IAM can show a denied decision for such an id.
- After you disable an agent, new calls stop in 30 s at most, and in 300 s when the agent host is down. An
  open stream runs to its end or to `sse_max_stream_secs`.
- When a client goes away, the gateway closes the connection to the agent. A tool that runs in the agent can
  run to its end.
- The MCP and model clients refuse the address of the agent host too, but only for a new connection. They keep
  open connections. So do not put the agent host in a private target of these clients.
- When the address of a platform service changes, the old address stays refused for 600 s. The new address is
  refused after the next lookup, 30 s at most.
