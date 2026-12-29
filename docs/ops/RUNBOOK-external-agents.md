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
5. Set a request rate for each principal (`[limits]`). A caller can call random labels. For each one, the
   gateway asks IAM about an agent that does not exist. That makes one denied row in the audit log and one
   key in the decision cache of IAM, and the cache in memory (IAM with no Redis) has no maximum.
6. Make sure that no MCP server and no model endpoint has the IP address of the agent host. The MCP and model
   clients refuse that address for each port when `[agents]` is on. An example is one shared ingress in front
   of the agent host and an MCP server. When the agent host has a loopback address, for example behind a
   forwarder, these clients refuse the complete loopback range.

The gateway writes a warning when a dependency is on loopback, a private target exists and
`denied_targets` is empty.

**One dependency on loopback refuses all loopback agents.** The gateway does not compare the ports. So when
IAM, the agent host or one other name of the list resolves to a loopback address, each agent at a loopback
address is refused with the outcome `address`. An entry in `[[agents.private_target]]` does not change
this. It is important for a test on one machine: give the agents an address that is not loopback.

### The account for the link to the agent host

The calls are the same as in `RUNBOOK-tool-policies.md` section 1, steps 1 to 4. These points are different:

- The `role_key` in step 4 is `agent_gateway`. The role holds `ReadAgentRoutes` and
  `ReportAgentObservations`.
- The `scope_prn` of the key (step 3) is the PRN of the platform organization, although the role is at Root.
  IAM refuses a key with the scope Root with a 400.
- Write the token to the file of `agents.host.service_credential_file`. Give this account no other role.

### The role to seal the agent credentials again

- The role `agent_credential_resealer` holds only the action `ResealAgentCredentials`. You can grant it
  only at Root. `platform_admin` also has the action.
- A holder can replace the credential of each external agent. Give the role only to a service account of
  one key rotation. Never give it to the account of a gateway or to the account of the link
  (`agent_gateway`).
- The role is separate from `model_credential_resealer`. Use a different service account for each of the
  two roles, because a role belongs to the account and not to the API key.
- No service asks for this action yet. The agent host will use it (SMA-1045).
- Before you upgrade IAM, look for a policy of your own with the id `agent_credential_resealer`. IAM does
  not start when it finds one. See `operator_collision` in `RUNBOOK-observability.md`.

### TLS to the agent host

The gateway sends its key on this link. Use TLS when the agent host is not on loopback:

```toml
[agents.host]
grpc_addr = "https://agent-host.example.com:9096"
service_credential_file = "/run/secrets/paigasus-gateway-agent-host-key"
[agents.host.tls]
mode = "tls"
ca_cert_path = "/path/to/ca.pem"   # only for a private CA
```

The agent host serves TLS on its port `grpc_addr` when its configuration has the section `[grpc_tls]` with
`cert_path` and `key_path` (SMA-1064). An older agent host ignores the section. In the Helm chart, set `agentHost.grpcTls.existingSecret`. The name
in `grpc_addr` of the gateway must be in the certificate. An agent host with no `[grpc_tls]` serves plain
text, and the `https://` address then gives no connection.

## 2. Add an agent and its users

1. **Get the first administrator.** Without one, nobody can grant a role. See `authz.bootstrap_admins` in
   `RUNBOOK-chart.md` section 9.
2. **Let somebody register agents.** Grant `external_agent_registrar` at the organization. The role holds
   only `ManageExternalAgents`. `agent_admin` holds this action too.
3. **Register the agent** at the HTTP API of the agent host, with the bearer token of that person or
   service account: `POST /v1/external-agents`.

   ```json
   {"org": "<the organization PRN>", "label": "support", "url": "https://agent.example.com/run",
    "protocol": "ag_ui", "entry_paths": ["interactive"]}
   ```

   The answer is a 201. Keep the PRN in `agent`. **`entry_paths` is empty by default.** Without
   `interactive`, each call gives the 404 `agent-not-found`, and the log line `agent call refused` has the
   `reason` `entry_path`.
4. **Find the PRN of a person.** `POST /v1/users/find-by-email` of IAM with `{"email": "<the address>"}`
   gives the `prn`. The caller needs `GetUser` at Root, which a `platform_admin` has. IAM makes the user at
   the first login. Before that, the answer is a 404, unless an administrator made the user.
5. **Permit the call.** Grant `agent_user` to the person or to the service account, at the organization or at
   the agent. A grant at one agent needs the setting `authz.agent_grants_enabled` of IAM, which is off by
   default. When it is off, IAM answers 409 `agent-grants-disabled`. See `RUNBOOK-agent-permissions.md`
   section 2. The filter `agent_org_prn` of `GET /v1/authz/role-grants` lists the grants at the agents of an
   organization.
6. **Check the result** with the token of the caller. An API key gives the organization itself. A person with
   more than one organization must add the header `paigasus-org` with the UUID of the organization, not its
   PRN. `GET /agents/{label}` must answer 200. Then send one run:

   ```sh
   curl -N "$GATEWAY/agents/support/ag-ui" -H "Authorization: Bearer $TOKEN" \
     -H "Content-Type: application/json" -H "Accept: text/event-stream" \
     -d '{"threadId":"check-1","runId":"run-1","state":{},"tools":[],"context":[],"forwardedProps":{},
          "messages":[{"id":"m1","role":"user","content":"Hello"}]}'
   ```

   The stream must end with `RUN_FINISHED`. A new agent or a change of an agent can take 30 s to reach the
   gateway.

**Do not register an agent that waits for an approval in a run** before SMA-1083 and SMA-1072 are done. The
gateway passes the interrupt to the client, but it refuses each body with `resume` until SMA-1083. So nobody
can answer the question of the agent, and the open approval blocks the thread.

## 3. The thread key

The gateway changes the `threadId` of a client with this key, so two callers never share the state of an
agent. **There is no rotation.** After a change of the key, the agents do not find the state of an old
thread, and a second key would not help. If you lose the key, each conversation starts again.

An application that uses one service account for many end users gets no separation between them. Its thread
ids must be values that nobody can guess.

## 4. The answers

| Answer | Cause |
|---|---|
| 404 with no body | `[agents]` is off. |
| 404 `agent-not-found` | The label does not exist, the agent is disabled, it has no path `interactive`, or the caller has no `InvokeAgent` on it. The client cannot see which. The log line `agent call refused` has the `reason`. |
| 503 `agent-registry-unavailable` | The agent host does not answer and the routes in memory are older than 300 s. Or a name in the list of refused addresses did not resolve since the start. Look for `does not resolve` in the log: it names the config key. |
| 400 `agent-input-refused` | The run input breaks a rule, it is too large, or its `protocolVersion` has a major number that is not 1. The text names the rule. |
| 502 `agent-credential-refused` | The agent answered 401 or 403. |
| 502 `agent-unavailable` | Each other failure of the agent. The field `outcome` of the log line `agent run ended` has the class. `address` means that the address is not permitted. |
| An event `RUN_ERROR` with `agent-stream-limit`, `agent-event-refused` or `agent-unavailable` | The gateway ended the stream: the time limit, an event that is too large or not valid, a broken connection, or a stream that ended before the end of the run. |

## 5. Know these points

- A caller who names an org that they have no relation to gets the 404. The gateway does not load the routes
  of that org, and the call does not count for the request rate of the org.
- For an unknown label, the gateway asks IAM about an agent id that does not exist. So the answer takes the
  same time as for an agent with no right. The audit log of IAM can show a denied decision for such an id.
- A role at Root that cannot call an agent, for example `tool_policy_reader`, is no relation to an org. Only
  `platform_admin` is one.
- A key with the scope of a project can call an agent when its service account has the right at the org. The
  scope of the key does not limit the agents.
- `sse_max_stream_secs` ends the call to the agent also when the client does not read. The connection to such
  a client stays open until the client closes it. The gateway then holds only a few events for it.
- The shutdown of the gateway waits for the open streams, up to `sse_max_stream_secs`. A client that does not
  read can hold it for longer. Set the grace period of the platform to the time that you accept. After it, the platform stops the process and cuts the streams.
- At the log level `debug`, the HTTP and TLS crates write the address of an agent. The gateway keeps them at
  `info` for each value of `log_level` that does not name them. `RUST_LOG` replaces this rule: with it, add
  `hyper_util=info,reqwest=info,rustls=info`.
- After you disable an agent, new calls stop in 30 s at most, and in 300 s when the agent host is down. An
  open stream runs to its end or to `sse_max_stream_secs`.
- A revoke of `agent_user` stops the next call when IAM has one replica, or when its replicas share the Redis
  of `[authz.cache]`. Several replicas with the cache in memory, or a Redis that is down, can need
  `authz.policy_cache_ttl_secs` + `authz.refresh_interval_secs`: 31 s with the defaults. An open stream does
  not stop. These times need a reload that works. While PostgreSQL is down, or when a reload takes longer
  than 2 s, IAM decides on the old policies.
- When the agent host is down, the calls work for about 5 minutes with the routes in memory. After that,
  each call gives the 503 `agent-registry-unavailable`, also for a label that does not exist.
- When a client goes away, the gateway closes the connection to the agent. This does not always stop a tool
  that already runs in the agent. It can run to its end.
- After a stream that stopped in a tool call, the history of the client has a call with no result. The next
  turn gives the 400 `agent-input-refused` until the client adds a `tool` message for that call, for example
  with an error text.
- The `outcome` of the log line `agent run ended` and of `gateway_agent_runs_total` tells how the run ended.
  `completed` is a `RUN_FINISHED`, also with an interrupt. `agent_error` is a `RUN_ERROR` of the agent: look
  in the log of the agent, because the gateway does not pass its text. A client that goes away after the last
  event does not change the outcome.
- `completed` means that the gateway handed over the last event. It does not mean that the client received it:
  the client can have closed the connection before.
- The gateway does not see a close when the client sent a second request on the same connection. The call to
  the agent then ends at `sse_max_stream_secs`. SMA-1043 corrects this.
- The gateway sends no bytes while the agent is silent, until SMA-1043 adds a keep-alive. A client can have its
  own limit: the `fetch` of Node.js, which the console uses, ends an answer after 300 s with no byte. Such a
  run has the outcome `client_closed`.
- The MCP and model clients refuse the address of the agent host too, but only for a new connection. They keep
  open connections. So do not put the agent host in a private target of these clients.
- When the address of a platform service changes, the old address stays refused for 600 s. The new address is
  refused after the next lookup, 30 s at most.
