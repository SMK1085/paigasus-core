# RUNBOOK: external agents on the gateway (SMA-1040, SMA-1043)

This runbook is for the platform operator. It explains the group `[agents]` of the gateway and the routes
`GET /agents/{label}` and `POST /agents/{label}/ag-ui`. The design is
`docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`. The permissions are in
`RUNBOOK-agent-permissions.md`. Each setting is in `gateway.toml.example`.

The two routes, and the limits of section 5, are in images later than gateway 0.11.0. Gateway 0.11.0 reads the
registry only, and it has no route to call an agent.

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
  only at Root. `platform_admin` also has the action. A Cedar policy of your own can also give it.
- A holder can replace the credential of each external agent. Give the role only to a service account of
  one key rotation. Never give it to the account of a gateway or to the account of the link
  (`agent_gateway`).
- Make the account in an organization that only platform administrators manage. An API key that exists
  before the grant also gets the right.
- The role is separate from `model_credential_resealer`. Use a different service account for each role. A
  role belongs to the account and not to the API key.
- The command `model-credentials reseal` of the gateway uses the role (SMA-1045). It sends the token of
  this account to the agent host, in the calls `ListExternalAgentCredentialsToReseal` and
  `ResealExternalAgentCredential`. The steps to make the account and to remove it are in
  [section 5 of `RUNBOOK-model-credentials.md`](RUNBOOK-model-credentials.md#step-3-make-two-new-service-accounts-for-the-run).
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
   the agent. For one agent, you can use the card **Who can call this agent** on the page of the agent in the
   agents console. A grant at one agent needs the setting `authz.agent_grants_enabled` of IAM, which is off by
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
gateway passes the interrupt to the client, but it refuses each body with `resume`, for each caller, until
SMA-1083. So nobody can answer the question of the agent. The tool does not run, and the open approval blocks the
thread.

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
| 404 `agent-not-found` | The label does not exist, the agent is disabled, it has no path `interactive`, or the caller has no `InvokeAgent` on it. The client cannot see which. The log line `agent call refused` has the `reason`. An older gateway, which cannot send a credential, also gives this answer for each agent with a credential. The metric `agent_host_agent_routes_skipped_total` of the agent host counts these agents (section 7). |
| 503 `agent-registry-unavailable` | The agent host does not answer and the routes in memory are older than 300 s. Or a name in the list of refused addresses did not resolve since the start. Look for `does not resolve` in the log: it names the config key. |
| 400 `agent-input-refused` | The run input breaks a rule, it is too large, or its `protocolVersion` has a major number that is not 1. The text names the rule. |
| 502 `agent-credential-unavailable` | The gateway could not open the stored credential of the agent. It did not call the agent. See the alert [`GatewayAgentCredentialOpenFailure`](RUNBOOK-observability.md#gatewayagentcredentialopenfailure--the-gateway-cannot-open-the-credential-of-an-external-agent-warning). |
| 502 `agent-credential-refused` | The agent answered 401 or 403: the credential is missing or wrong. Compare `credential_set` of the agent with the settings of the agent. Then set the credential again (section 7). |
| 502 `agent-unavailable` | Each other failure of the agent. The field `outcome` of the log line `agent run ended` has the class. `address` means that the scheme or the address is not permitted, or that the URL has user info (`user:password@`). |
| 429 `rate-limited` | The request rate of `[limits]`, or too many open runs of the caller or of the organization (section 5). For the open runs, the log line `agent call refused` has the `reason` `stream_cap`. |

After the first byte, the status is 200. Then the gateway ends a run with one `RUN_ERROR` event. The `code` has the
reason, and the field `outcome` of the log line `agent run ended` is more exact:

| `code` | `outcome` | Cause |
|---|---|---|
| `agent-stream-limit` | `stream_limit` | The run reached `sse_max_stream_secs`. |
| `agent-stream-limit` | `idle_limit` | The agent sent no event for `sse_idle_timeout_ms`. |
| `agent-event-refused` | `event_refused` | An event is too large, is not valid, or uses a name of the platform. |
| `agent-unavailable` | `broken` | The connection broke, or the agent closed the stream before the end of the run. |
| `agent-route-changed` | `route_changed` | The agent was disabled, archived or changed. |
| `agent-registry-unavailable` | `registry_unavailable` | The agent host does not answer, the routes in memory are 300 s old, and one more load failed. Or that load waited more than 3 s for its place (section 6). |

A client gets one final event: `RUN_FINISHED` or `RUN_ERROR` of the agent, or one of these. After the final event of
the agent, the gateway sends nothing more. It waits 5 s at most for the agent to close the stream, and then it ends the
run. This time is fixed.

## 5. The limits of a run

| Setting in `[agents]` | Default | Effect |
|---|---|---|
| `sse_idle_timeout_ms` | 600000 | The longest time with no event of the agent. |
| `keepalive_secs` | 15 | The gateway sends the comment `:` to the client after this time with no other frame. |
| `sse_max_stream_secs` | 3600 | The longest time of one run. |
| `max_streams_per_principal` | 10 | The open runs of one user or one service account, over all its keys and organizations. |
| `max_streams_per_org` | 100 | The open runs of one organization. |

- **A tool that sends no event for more than `sse_idle_timeout_ms` breaks its run.** An SSE comment of the agent is
  not an event. A Helikon agent sends comments, so for this limit it is equal to the other agents. An event that the
  gateway drops, for example `RAW`, is an event. When an agent has longer tools, increase the setting, or let the agent
  send an event from time to time. The time in which a slow client does not read does not count.
- The comments of the gateway keep the connection of the client open. `fetch` of Node.js ends an answer after 300 s
  with no byte, and many proxies do so after 60 s. The gateway drops the comments of the agent.
- **A closed client.** When a client closes its connection, the gateway closes the connection to the agent in less
  than 1 s. One case takes longer: the client sent more bytes after its request on the same HTTP/1.1 connection. Then
  the gateway sees the close at its next writes, normally in two times `keepalive_secs`. The settings of a proxy
  between the client and the gateway can add time.
- **Each replica counts its own runs.** With three replicas, an organization can have three times the value.
- A run takes its place in the count before the call to the agent. It gives the place back when the stream of the
  client ends. A client that does not read keeps its place, also after the gateway ended the run, until it closes the
  connection. The gauge `gateway_agent_streams_open` counts these places.
- After the final event, a run keeps its place for 5 s at most while the agent holds the connection. This matters only
  when the limit is very small.
- **A few callers can fill the places of an organization.** With the defaults, ten callers with 10 open runs each hold
  all 100 places of the organization in a replica. Clients that do not read hold their places too. Then each other
  caller of the organization gets the 429. Decrease `max_streams_per_principal` or increase `max_streams_per_org` when
  this is a risk. The log line `agent run ended` has the `principal` of each run, but only after its end.
- **The end of a stream does not stop a tool that runs.** The gateway closes the connection to the agent. A tool of
  Strands or LangGraph that runs can run to its end. This is true for each limit, for a disabled agent and for a
  client that stops.

## 6. Know these points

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
- After you disable or change an agent, new calls stop in 30 s at most, and in 300 s when the agent host is down. The
  same times are true for an open stream: the gateway ends it with `agent-route-changed` or
  `agent-registry-unavailable`. A change of only the description or the health path ends no stream.
- **Each change of `entry_paths` ends the open runs of that agent**, also when `interactive` stays in the list. Make
  such a change when no important run is open. A new credential, a removed credential and a new URL also end them
  (section 7).
- **An outage of the agent host of about 5 minutes ends each open run.** The gateway cannot see then if an agent was
  disabled.
- **`agent-registry-unavailable` does not always mean that the agent host is down.** It can also come when a load of
  the routes waited more than 3 s for its place. A replica does 8 loads at the same time.
- **Known limit (SMA-1106).** With about 1000 or more organizations with open runs in one replica and a slow agent host,
  the loads for the open runs can use all 8 places. Then a call for an organization whose routes are not in memory
  gets the 503 `agent-registry-unavailable` for a time.
- A revoke of `agent_user` stops the next call when IAM has one replica, or when its replicas share the Redis
  of `[authz.cache]`. Several replicas with the cache in memory, or a Redis that is down, can need
  `authz.policy_cache_ttl_secs` + `authz.refresh_interval_secs`: 31 s with the defaults. An open stream does
  not stop. These times need a reload that works. While PostgreSQL is down, or when a reload takes longer
  than 2 s, IAM decides on the old policies.
- When the agent host is down, the calls work for about 5 minutes with the routes in memory. After that,
  each call gives the 503 `agent-registry-unavailable`, also for a label that does not exist.
- After a stream that stopped in a tool call, the history of the client has a call with no result. The next
  turn gives the 400 `agent-input-refused` until the client adds a `tool` message for that call, for example
  with an error text.
- The `outcome` of the log line `agent run ended` and of `gateway_agent_runs_total` tells how the run ended.
  `completed` is a `RUN_FINISHED`, also with an interrupt. It means that the gateway handed over the last event, not
  that the client received it. `agent_error` is a `RUN_ERROR` of the agent: look
  in the log of the agent, because the gateway does not pass its text. A client that goes away after the last
  event does not change the outcome.
- The MCP and model clients refuse the address of the agent host too, but only for a new connection. They keep
  open connections. So do not put the agent host in a private target of these clients.
- When the address of a platform service changes, the old address stays refused for 600 s. The new address is
  refused after the next lookup, 30 s at most.

## 7. The credential of an agent

An external agent can have one bearer credential (SMA-1045). The agent host seals it to the public key of the
gateway and stores only the sealed blob. The gateway opens the blob for each call and sends
`Authorization: Bearer <credential>` to the registered URL. The caller never sees the credential, and the
gateway never sends the `Authorization` header of the caller to the agent.

**Without a credential, only the network protects the agent.** Each program that can reach the agent can
then call it.

### The rollout order

Deploy in this order: IAM, the agent host, the gateway, the public key setting of the agent host, the agents
console. The details are in
[`RUNBOOK-agent-host.md`, "The credentials of external agents"](RUNBOOK-agent-host.md#the-credentials-of-external-agents).

**Set the first credential only when each gateway is later than 0.12.0.** An older gateway answers 404
`agent-not-found` for each agent with a credential.

**A rollback of the gateway has the same result.** After a rollback to an older gateway, each agent with a
credential gives the 404. The credentials stay in the agent host. They work again when you deploy the newer
gateway.

### The rules of the value

- The value has 1 to 4096 bytes. Each byte is from `0x21` to `0x7E`. So a space and a line end are refused.
- Do not add the prefix `Bearer `. It has a space, so the agent host refuses it. The gateway adds the prefix.
- The agent host does not trim the value. A bad value gives 400 `invalid-agent-field` for the field `credential`.
- No answer shows the value. `credential_set` of the agent shows only if there is one.

### The routes

The routes are in the HTTP API of the agent host. The caller needs `ManageExternalAgents` at the organization:
the role `external_agent_registrar` or `agent_admin`. `{agent}` is the UUID at the end of the agent PRN.

| Purpose | Route |
|---|---|
| Set or replace | `PUT /v1/external-agents/{agent}/credential` with `{"version": <number>, "credential": "<value>"}` |
| Remove | `DELETE /v1/external-agents/{agent}/credential?version=<number>` |
| Set at the registration | `POST /v1/external-agents` with the field `credential` |
| Change the URL | `PATCH /v1/external-agents/{agent}` with `url` and `credential` |

`version` is the current version of the agent. An old version gives 409 `agent-version-mismatch`: read the agent
again, and look at its URL. The other errors are in `RUNBOOK-agent-host.md`, "The credentials of external agents".

**The credential belongs to one URL.** It never moves to a new URL. When you change the URL of an agent with a
credential, the body must have a decision: `"credential": "<value>"` sets a new one, and `"credential": null`
removes it. Without a decision, the answer is 400 `agent-credential-decision-required`.

### The time until a change works

After a write, a gateway can call the agent with the **old state** for at most 30 s. When the gateway cannot load the
routes, this time is at most 300 s. So wait 300 s before you rely on the new state. The old state means:

| Write | Calls in this time |
|---|---|
| The first credential of an agent | They can have no credential. |
| A new credential in place of an old one | They can have the old credential. |
| A removal | They can have the old credential. |

An agent that you register with its credential has no such time.

**A set, a removal and a new URL end the open runs of the agent** with `agent-route-changed`. A reseal
(a rotation of the gateway key) does not end them.

### Use the agents console

A person with `ManageExternalAgents` can set, replace and remove a credential in the agents console. For scripts,
use the HTTP API ([The routes](#the-routes)).

1. Prepare the agent as in item 1 of [Set or replace a credential](#set-or-replace-a-credential).
2. Open the page of the agent. Make sure that the URL is correct: the gateway sends the credential to it.
3. In the card **Credential**, click **Set credential** or **Replace credential**. Paste the value and confirm.
4. Wait 300 s. Then do item 7 of [Set or replace a credential](#set-or-replace-a-credential).
5. Send one run with the command of section 2, item 6. Set `GATEWAY` to the URL of the gateway and `TOKEN` to the
   token of a caller with the role `agent_user`. Replace `support` with the label of the agent. The stream must
   end with `RUN_FINISHED`.

- To remove a credential, use **Remove credential**. First read the warnings in
  [Remove a credential](#remove-a-credential). Only the warnings apply to the console, not the commands.
- A new URL needs a decision about the stored credential. Make the choice on the edit page.
- The card can say that the operator did not set up credentials. Then do step 3 in
  [`RUNBOOK-agent-host.md`, "The credentials of external agents"](RUNBOOK-agent-host.md#the-credentials-of-external-agents).
  The card also says this when the host is too old, or when `grpc_addr` is not set. To find the cause, read the
  item "No `agents.external.credential`" in
  [`RUNBOOK-agent-host.md`, "The agents console"](RUNBOOK-agent-host.md#the-agents-console).

### Set or replace a credential

1. Prepare the agent:
   - It has no credential yet: let the agent accept the new credential. It must still accept calls with no
     credential.
   - It has a credential: let the agent accept the new credential **and** the old one.
2. Work in an empty directory that only you can read, **outside each Git repository**. The commands write a token
   and the credential into files there. See "The working directory" in
   [`RUNBOOK-model-credentials.md`, "Before you start"](RUNBOOK-model-credentials.md#before-you-start).
   Then make the file `admin-header` with one line: `Authorization: Bearer <token>`. It is the token of a person with
   the right. Use the commands of "The administrator token" in the same section. Never type a token or a credential
   in a command.
3. Set the address of the agent host. From your machine, you can use a port forward in a second terminal:

   ```bash
   kubectl -n <namespace> port-forward deployment/<agent host deployment> 8086:8086
   ```

   ```bash
   AGENT_HOST_URL=http://127.0.0.1:8086
   AGENT_ID="<the UUID at the end of the agent PRN>"
   ```

4. Read the agent. **Make sure that `url` is the correct address:** the gateway sends the credential to it.

   ```bash
   curl -sS "$AGENT_HOST_URL/v1/external-agents/$AGENT_ID" -H @admin-header |
     jq '{label, url, version, credential_set, archived_at}'
   ```

5. Set the credential. Paste it at the prompt. The terminal does not show it. The commands send it from a file with
   mode 0600, and then delete the file:

   ```bash
   VERSION=<the version of item 4>
   (umask 077 && rm -f body.json &&
     stty -icanon && printf 'Agent credential: ' && IFS= read -rs AGENT_CREDENTIAL && stty icanon && echo &&
     [ -n "$AGENT_CREDENTIAL" ] &&
     printf '%s' "$AGENT_CREDENTIAL" |
       jq -Rsc --argjson version "$VERSION" '{version: $version, credential: .}' > body.json &&
     curl -sS --fail-with-body -X PUT \
       "$AGENT_HOST_URL/v1/external-agents/$AGENT_ID/credential" \
       -H @admin-header -H "Content-Type: application/json" --data @body.json
     rm -f body.json)
   ```

   The answer must have `"credential_set":true`. If you stop the commands with Ctrl-C, run `stty sane` and
   `rm -f body.json`.
6. Wait 300 s. Until then, keep the old state valid at the agent.
7. Let the agent refuse calls with no credential. For a replacement, revoke the old credential at the agent.
8. Send one run (section 2, item 6). The stream must end with `RUN_FINISHED`. Then delete `admin-header`.

### Remove a credential

After a removal, the gateway calls the agent **with no credential**. An agent that refuses such calls then gives 502
`agent-credential-refused`.

1. Do items 2 to 4 of "Set or replace a credential".
2. Remove the credential:

   ```bash
   VERSION=<the version of the agent>
   curl -sS --fail-with-body -X DELETE \
     "$AGENT_HOST_URL/v1/external-agents/$AGENT_ID/credential?version=$VERSION" -H @admin-header
   ```

3. The answer must have `"credential_set":false`. Then delete `admin-header`.

**A removal is not a revocation.** A person who can write in the database can put back an old blob. To revoke a
credential, revoke it at the agent.

An archive of the agent also removes the credential. A disabled agent keeps it.

### Limits

- **An agent must not put its request headers into a prompt or into an event.** The headers hold the credential.
  The gateway does not search the stream for it, so the caller would see it. Tell this to each person who builds an
  agent.
- **With an `http` URL, the credential goes over the network with no encryption.** The gateway permits `http` only
  to an address in `[[agents.private_target]]`. Use `https` when you can.
- The gateway key also protects these credentials. Before you change it or remove an old key, read
  [section 5 of `RUNBOOK-model-credentials.md`](RUNBOOK-model-credentials.md#5-rotate-the-gateway-key).
