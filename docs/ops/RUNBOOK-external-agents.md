# RUNBOOK: external agents on the gateway (SMA-1040, SMA-1043)

This runbook is for the platform operator. It explains the group `[agents]` of the gateway and the routes
`GET /agents/{label}` and `POST /agents/{label}/ag-ui`. The design is
`docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`. The permissions are in
`RUNBOOK-agent-permissions.md`. Each setting is in `gateway.toml.example`. The record of each call is in
[section 9](#9-the-call-record) (SMA-1044). The health probe of the agents is in
[section 6](#6-the-health-probe) (SMA-1047).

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

   The stream must end with `RUN_FINISHED`. A new agent or a change of an agent can take a little more than 30 s to
   reach the gateway ([How a change reaches the gateway](#how-a-change-reaches-the-gateway)).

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
| 404 `agent-not-found` | The label does not exist, the agent is disabled, it has no path `interactive`, or the caller has no `InvokeAgent` on it. The client cannot see which. The log line `agent call refused` has the `reason`. An older gateway, which cannot send a credential, also gives this answer for each agent with a credential. The metric `agent_host_agent_routes_skipped_total` of the agent host counts these agents (section 8). |
| 503 `agent-registry-unavailable` | For 300 s, the gateway did not know that the routes in memory are current. Or the routes of the organization are not in memory, and the gateway could not load them in 3 s. Section 7 has the causes. Or a name in the list of refused addresses did not resolve since the start. Look for `does not resolve` in the log: it names the config key. |
| 400 `agent-input-refused` | The run input breaks a rule, it is too large, or its `protocolVersion` has a major number that is not 1. The text names the rule. |
| 502 `agent-credential-unavailable` | The gateway could not open the stored credential of the agent. It did not call the agent. See the alert [`GatewayAgentCredentialOpenFailure`](RUNBOOK-observability.md#gatewayagentcredentialopenfailure--the-gateway-cannot-open-the-credential-of-an-external-agent-warning). |
| 502 `agent-credential-refused` | The agent answered 401 or 403: the credential is missing or wrong. Compare `credential_set` of the agent with the settings of the agent. Then set the credential again (section 8). |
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
| `agent-registry-unavailable` | `registry_unavailable` | For 300 s, the gateway did not know that the route is current, and one more wait of at most 3 s did not help (section 7). |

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

## 6. The health probe

Each gateway replica with `[agents] enabled = true` probes the external agents (SMA-1047). The agent host
says which agents are due and stores each result. The agents console shows one status for each agent, with the
time of the last check.

### What the probe sends

One `GET` with `user-agent: paigasus-gateway-probe` and `accept: */*`. It has no credential, no cookie and no
header of a caller. It follows no redirect, and it reads no body. The address rules are the rules of a call:
`[[agents.private_target]]` and `denied_targets` apply to it too. A disabled agent is probed. An archived
agent is not probed. An agent with no call since the start of the gateway is probed too.

| The agent has | Target | The agent is reachable with |
|---|---|---|
| a health path | the origin of the agent URL and the health path | a 2xx status only |
| no health path | the origin of the agent URL and the path `/` | each HTTP answer, also 401, 404 and a redirect |

**The health route must need no credential.** A health path that answers 401 gives the reason `http-401`, and
the agent is not reachable. With no health path, a 401 is an answer, and the agent is reachable. A probe never
changes the credential result: only a real call does.

### The settings

| Setting in `[agents.probe]` | Default | Effect |
|---|---|---|
| `enabled` | `true` | With `false`, the gateway makes no health probe and no [detection probe](#the-detection-of-the-framework). It still reports the credential result of real calls. |
| `max_parallel` | 16 | The most health probes that are open at the same time. Range 1 to 64. |
| `timeout_ms` | 5000 | The time limit of one health probe. Range 500 to 30000. |
| `detection` | `true` | With `false`, the gateway makes no detection probe. The stored results stay. |

Each replica has its own places. A replica claims only as many agents as it has free places, so each claimed
probe starts at once. With the default values and agents that all end at the time limit, one replica completes
at least 192 probes in a minute. Above that load, the agents wait in the agent host, in the order of their due
time. When the metric `agent_host_agent_probe_lag_seconds` of the agent host is above one period, set a larger
`max_parallel` or add one replica.

### The reason of an agent that is not reachable

| Reason | Cause |
|---|---|
| `address-refused` | The gateway does not permit the scheme or the address for the organization, or the URL has user info. The probe makes no connection. |
| `dns-failed` | The host name does not resolve. |
| `connect-failed` | The connection failed, or it ended before a valid answer, also during the TLS handshake. Also each DNS fault that the gateway cannot tell from a connection fault. |
| `tls-failed` | The TLS handshake or the certificate failed. |
| `timeout` | No answer in `timeout_ms`, or no connection in `agents.connect_timeout_ms`. |
| `redirect` | The health path answered with a 3xx status. |
| `http-<status>` | The health path answered with a different status that is not 2xx. |

**A fault of the gateway gives no result.** The gateway makes no claim while a name in the list of refused
addresses did not resolve since the start. It sends no result for a target that can be a server of such a name.
In these cases, the metrics `gateway_agent_probe_worker_pauses_total` and `gateway_agent_probes_total` show it,
and the stored status of the agent does not change.

### The time until a status changes

With the default values, a status changes at most 93 s after the agent changed: at most 66 s until the agent
host gives the agent again, 15 s until the next claim, 3 s for the claim call (`agents.host.call_timeout_ms`),
5 s for the probe, and 1 s plus 3 s until the report arrives. This is true while the replicas have free places
and the report task is not behind. The report calls run one after the other, with at most 100 entries each.
When many results and call reports wait, or a report call is slow, a result waits for each call before its
own, so the time is longer.

**An old probe result stays.** When no gateway probes, or a report fails, the console shows the last probe
result. It has no state for an old result. Read the time of the last check. A real call can still change the
credential result, and with it the status, also when the probe is off.

### The credential result of a call

The gateway also reports what an agent did with its credential at a real call. A 200 answer gives "accepted". A
401 or a 403 gives "refused". Each other result gives no report. A replica compares each value with
the last value that it sent for the agent in the last 60 s. It sends an equal value at most one time in 60 s,
and it sends a different value at once. When it sent no value in that time, it compares with the stored
credential result of the agent. The gateway has this value from its last load of the routes of the organization. A
report that changes the stored result gets a change number, as a write of the agent does, so each replica loads the
organization again in the times of [How a change reaches the gateway](#how-a-change-reaches-the-gateway): about 1 s
with the event, and a little more than 30 s without it. This load ends no stream, and no call waits for it. Such a report
waits in the agent host for the writes of other agents, each for a short time. When it waits longer than the time
limit of the report call (`agents.host.call_timeout_ms`, 3 s by default), the gateway counts the complete group of
that call as `failed` in `gateway_agent_observation_reports_total` and drops it, with the health results in it. It
sends a dropped credential result again only after the 60 s, and only when another call gives it. So
accepted, refused, accepted in 60 s gives three reports when the stored result is "not known", and two when it is
"accepted". A call never waits for a report.

### The detection of the framework

The gateway also finds out which framework an agent uses (SMA-1052). **The result is for display only.** It never
changes a route, a grant, a limit or a request to IAM. A framework that an admin set stays the shown value.

One detection sends at most 10 requests, one after the other. Each one is a `GET` with no credential, at the
origin of the URL of the agent, under the same address rules as a call:

- `/.well-known/paigasus-helikon.json`, `/openapi.json`, `/info`, `/.well-known/agent-card.json` and
  `/.well-known/agent.json`. The gateway reads at most 256 KiB of each body. A larger body gives no signal.
- `/ping`, `/health`, `/docs`, `/ok` and `/version`. The gateway reads only the status.

Each request has a time limit of 5 s. The gateway follows no redirect, and it calls no URL from an answer. A
replica makes at most 4 detections at the same time. They take no place of a health probe.

**The agent host says when an agent is due.** That is after the registration, after a change of the URL, and one
time in `external_agents.detection_period_secs` of the agent host (default 86400 s, plus or minus 10 %). So an
agent normally gets 10 detection requests in a day.

**A short fault does not change a good result.** A connection fault, a time limit and a refused address end the
detection. The status 408, 429 or 5xx (but not 501) is a fault too, and the detection goes on with the next path. After
a fault, the gateway reports only a signal with a high confidence, and only when it has a version or when each
document had a final answer. Else it sends no report, the stored result stays, and the agent is due again after
about one hour. An agent with no connection gets one detection request in each hour. An agent whose detection never
completes gets up to about 270 detection requests in a day. A fault on `/ok` or `/version` does not count, because
no rule reads these paths yet. Each other status is a final answer. So an agent that answers each path, and that
matches no rule, gets the result "unknown" also when it had a different result before.

The report holds the identifier of each rule that matched, and a version or a fixed text. It holds no document
of the agent. Each report replaces the stored result, so one report holds all signals of one detection.

| Gateway | Agent host | Effect |
|---|---|---|
| with the detection | with the detection | The gateway detects and reports. |
| with the detection | 0.13.0 and earlier, with the probe calls | The agent host gives no detection work. The health probe works as before. |
| with the detection | with no probe calls | The gateway asks again after 300 s, as for the health probe. Calls work as before. |
| 0.17.0 and earlier | with the detection | The gateway asks only for health probes. There is no detection. |

Deploy the agent host first. Its migration `m0021` has a rollback in the README of the agent host. Before a rollback
of the gateway to 0.17.0 or earlier, remove the key `agents.probe.detection` when it is set: an older gateway does not
start with a key that it does not know.

### Metrics, faults and the rollout

The metrics are in `RUNBOOK-observability.md`, section 2.3. A failed claim and a failed report are a warning in
the log. The gateway does not send a failed report again. A defect of the probe does not stop the gateway: the
log line `a task of the external agents ended` and `gateway_agent_probe_worker_pauses_total{reason="task_ended"}`
show it. Restart the gateway to start the probe again.

Deploy the agent host before the gateway. With an older agent host, the gateway gets no probe work. It waits
300 s before it asks again, and it drops each report.

## 7. Know these points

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
- After you disable or change an agent, new calls normally stop in about 1 s with the event and in a little more than
  30 s without it. The limit is 300 s, for example when the agent host is down. An open stream ends in the same times,
  with `agent-route-changed` or `agent-registry-unavailable`. See
  [How a change reaches the gateway](#how-a-change-reaches-the-gateway). A change of only the description or the
  health path ends no stream.
- **Each change of `entry_paths` ends the open runs of that agent**, also when `interactive` stays in the list. Make
  such a change when no important run is open. A new credential, a removed credential and a new URL also end them
  (section 8).
- **An outage of the agent host of about 5 minutes ends each open run.** The gateway cannot see then if an agent was
  disabled.
- **`agent-registry-unavailable` does not always mean that the agent host is down.** It can also come when the gateway
  cannot load the routes of one organization, or when a load waited too long for its place. See
  [The limits of the route cache](#the-limits-of-the-route-cache).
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

- The gateway makes one record for each call. With `[agents]` on, an update writes new log lines with the
  default setting. See [section 9](#9-the-call-record).

### How a change reaches the gateway

The gateway keeps the routes of each organization in memory after the first call for it (SMA-1175). The agent host
gives each change a number. The gateway learns of a change in two ways:

- **The change feed.** Each 30 s, a gateway replica asks the agent host which organizations changed. This is one call,
  for any number of organizations. Then it loads only the changed organizations again.
- **The event.** After each write, the agent host sends a message on the NATS subject `agents.route.changed`. It is a
  hint that makes the change fast. The change feed finds each change whose event was lost.

| Case | Time until a change applies |
|---|---|
| The event arrives | About 1 s when few organizations change. |
| The event is lost, or the deployment has no event | At most 30 s, and the time of two calls to the agent host (at most 3 s each). |
| Many organizations change at the same time | Add the wait for one of 4 places: (changed organizations in front) / 4 × (answer time of the agent host). |
| The gateway cannot load the routes, the wait is long, or the agent host is down | A new call: at most 300 s after the gateway last knew that the routes were current. An open stream: 300 s to 303 s. When a read of the change feed starts during the first load of the organization, each of these times can be up to 3 s longer. Then the gateway fails closed with `agent-registry-unavailable`. |
| A change with no number, for example SQL by hand | (organizations in memory) × 2 s: 2.8 hours at 5000 organizations. One case has no time limit: "No repair read for some organizations" in [the limits of the route cache](#the-limits-of-the-route-cache). |

- While the gateway cannot load a changed organization, it uses the old routes for new calls. So in the worst case, a
  disabled agent stays callable for 300 s. In this time, each new call for that organization waits up to 3 s for the new
  routes before it gets the old ones. After a reset
  ([After a restore or a failover of the agent host database](#after-a-restore-or-a-failover-of-the-agent-host-database)),
  this holds for each organization that still waits for its load.
- The last row is the **repair read**: each 2 s, the gateway loads the organization with the oldest routes again. With
  few organizations in memory, this read can find a change before the change feed does. So a fast change is no proof
  that the event works.
- When the agent host is back after an outage, one good read of the change feed makes the routes of all unchanged
  organizations usable again. The gateway does not load them again.

### What the event needs

- The agent host has a `[nats]` section, and the gateway has an `[iam_events.nats]` table. Without one of them, there is
  no event, and the change feed alone gives the times above. This is a correct setup.
- The NATS grants for `agents.route.changed`. The commands are in
  [`RUNBOOK-nats.md` section 12](RUNBOOK-nats.md#12-the-route-change-event-of-the-external-agents-sma-1175).

A lost event, a NATS outage or a missing grant changes only the speed. No write and no call fails because of it.

### The rollout order of the change feed

1. The NATS grants and the new credentials files, if the deployment uses the event.
2. The agent host, with the egress sidecar. See
   [`RUNBOOK-agent-host.md`, "Upgrade order for migration m0019"](RUNBOOK-agent-host.md#upgrade-order-for-migration-m0019-the-change-feed-of-the-agent-routes).
3. The gateway.

Before you upgrade the gateway, check that its identity has the action `ReadAgentRoutes` at Root. The read of the
change feed asks IAM at Root. The load of one organization asks at that organization. With a binding at an
organization only, each read of the change feed fails, and only the repair read, one organization each 2 s, keeps an
entry usable.

**A gateway with an agent host that has no change feed** (a wrong order, or a rollback of the agent host) uses the
**polled mode**. It loads each organization in memory again each 30 s, as before SMA-1175. The log has one line:
`the agent host does not serve ListAgentRouteChanges`. The polled mode has a ceiling: one replica keeps about 1200 /
(answer time in seconds) organizations current. Above it, open streams end with `agent-registry-unavailable`. A
rollback of the agent host brings all organizations into this mode at the same time. Upgrade the agent host: the
gateway then leaves the polled mode with its next read of the change feed, and no restart is necessary.

### After a restore or a failover of the agent host database

Do this step after each restore of the database, and after each failover to a replica that can have lost commits:

```sql
UPDATE agent_route_head SET epoch = gen_random_uuid();
```

Run it in the database of the agent host, on the primary. After a restore, run it before you start the agent host. If the
table does not exist, the backup is older than migration m0019. Then start the agent host: the migration makes a new
epoch.

**Why.** The restored database gives numbers again that a gateway already knows. Without this step, a gateway finds
the restore in two ways: its next read of the change feed has a number above the new head, or one of its loads gives a
head number below the number that the gateway already had. But when the new numbers pass the old ones before that read
and that load, the gateway does not see that changes are missing. Then only the repair read finds them: 2.8 hours at
5000 organizations. A new epoch makes each gateway see the difference at its next read.

**What you see.** The gateway calls this a reset. When a read of the change feed finds it, as after this step,
`gateway_agent_route_pulls_total{result="reset"}` increases by 1, and the log has the line `the cursor of the gateway
does not fit the change numbers of the agent host: each agent route is loaded again`. When a load finds it, the counter
does not increase. The log then has the line `a load of agent routes gave a head number below the cursor of the
gateway: each agent route is loaded again`. That line means that the head went back and nobody set a new epoch: do the
step now.

**The cost.** Each gateway replica loads each organization in memory again, 4 at the same time. With more than about 1200 / (answer time in seconds)
organizations, the open streams of the others end with `agent-registry-unavailable`, and their new calls get the 503
until the load is done. A restart of the gateway is no better: it ends each stream.

### The limits of the route cache

Each limit is for one gateway replica.

- **Many changes.** When more than about 1200 / (answer time in seconds) organizations in memory change in 300 s, the
  gateway cannot load all of them in time. The others fail closed until their load is done. A restore of the database
  has the same effect. A reseal run does not cause this: it has no deadline and ends no stream.
- **Many first calls.** The first load for an organization uses one of 4 places. When more than 4 / (answer time in
  seconds) organizations make their first call in each second, a first call can get the 503
  `agent-registry-unavailable`. This can occur after a restart of a gateway with thousands of active organizations. A
  later call works.
- **A failure of the link.** When the agent host refuses the connection or the credential, or its name does not
  resolve, all reloads pause for 5 s. Then the gateway tries again. The agent host gives the same codes when IAM
  refuses one organization, or when it cannot read a row of one organization. When a different call was good after the
  last such failure of the organization, only the reloads of this organization pause.
- **Organizations whose loads hang.** When the last two loads of an organization failed, and the link works, its loads
  can hold a place for a long time. All such organizations together get at most one of the 4 places for reloads. The
  cost shows near the ceiling of the polled mode. Measured in a test with a simulated clock, in the polled
  mode, with 12 such organizations and an answer time of 1 s: in 1000 s, 35 of 800 and 235 of 1000 open streams of
  other organizations ended. A known limit: a call that times out is not a failure of the link. So when each call to
  the agent host times out, each organization that the gateway tried two times in that outage counts here. After the
  agent host answers again, these organizations share the one place until each had a good load. So they are current
  later than the organizations that the gateway did not try. In the polled mode this can be all organizations.
- **An event with a number above the head.** Such an event is false, or from before a restore of the database. The
  gateway loads the organization again each 5 s until the next complete read of the change feed. That read, normally
  at most about 30 s later, drops the number, and the next good load makes the routes current. Until then, a load
  that gives a higher head than the one before it, because a different change was written, starts the next load at
  once. A load that already ran when the event came does the same.
- **No repair read for some organizations.** While 3 or more changed organizations hang for good, an organization
  whose last two loads failed gets no repair read. A change with no number then stays hidden for it, with no time
  limit, until fewer than 3 changed organizations hang. Its numbered changes still apply.
- **Loads that fail at once, but not because of the link.** The gateway tries each such organization again each 5 s.
  5000 such organizations would give up to 1000 calls each second. This number is calculated, not measured.

### The metrics of the route cache

The catalog rows, with each label value, are in `RUNBOOK-observability.md` (the `gateway_agent_route*` rows) and in
[`RUNBOOK-agent-host.md` section 2.15](RUNBOOK-agent-host.md#215-the-external-agents). No alert rule uses these metrics.

| What you see | What it means | What to do |
|---|---|---|
| `gateway_agent_routes_verified_age_seconds` is above 90 | The gateway cannot read the change feed. The calls of an organization fail closed when neither the feed nor a good load of its routes kept its entry current for 300 s. Exception: in the polled mode the value also grows, but the calls work. | Look at the `result` of `gateway_agent_route_pulls_total`. |
| `gateway_agent_route_pulls_total` does not increase for `ok` | Another `result` increases. `unsupported`: the agent host has no change feed. `unavailable`, `unresolved`, `timeout` or `decode`: the read failed. | For `unsupported`, upgrade the agent host. Else check the agent host, the network and the role `agent_gateway`. The log line `the changes of the agent routes could not be read` has the cause. For `unresolved`, look for `the name in agents.host.grpc_addr does not resolve`. |
| `gateway_agent_route_pulls_total{result="reset"}` increases | The change numbers of the agent host do not fit. The gateway loads each organization again. | This is normal after a restore, or after a new epoch. If nobody did one, look for a failover of the database, and do the SQL step above. A reset that a load found does not count here. It has the log line `a load of agent routes gave a head number below the cursor of the gateway`: the head went back and the epoch is the old one, so do the SQL step above. |
| `gateway_agent_route_pulls_total{result="stale"}` increases | The gateway dropped one answer and asked again at once. | Nothing. |
| `gateway_agent_routes_behind{kind="route"}` stays above 0 | Changed organizations wait for a load. Each one fails closed 300 s after its routes were last known to be current. | Find the organization and the cause in the log line `the agent routes could not be loaded`. When the link to the agent host fails, there is one line with the cause and no organization: `the agent host refused a reload of agent routes: the reloads pause and try again`. When only one organization gets such a failure, the first line with its id comes after its second failure or later. If there are many organizations, wait. |
| `gateway_agent_routes_behind{kind="reseal"}` is above 0 | The gateway still has old sealed credentials in memory. They work while it has the old private key. An organization whose agent got a new credential result of a call counts here too, for a short time: this load has no time limit and ends no stream. | Do not remove the old private key yet. This value at 0 is not sufficient: an organization that also has a route change counts in `route`. All conditions are in the list ([step 8 of the key rotation](RUNBOOK-model-credentials.md#step-8-remove-the-old-private-key-from-the-gateways)). |
| `gateway_agent_routes_behind{kind="polled"}` is above 0 | The gateway is in the polled mode, or it leaves it now. | Upgrade the agent host. After the upgrade, the value goes to 0. |
| `gateway_agent_route_events_total{result="invalid"}` increases | A message on the subject is not a route change event. The gateway reads the change feed, so no change is lost. | Find out who publishes on the subject. Compare the versions of the agent host and the gateway. |
| `agent_host_agent_route_events_total{result="published"}` increases, and no series of `gateway_agent_route_events_total` does | The events do not arrive. | Check the grants ([`RUNBOOK-nats.md` section 12](RUNBOOK-nats.md#12-the-route-change-event-of-the-external-agents-sma-1175)) and the two NATS sections. |
| `agent_host_agent_route_events_total{result="dropped"}` increases | The agent host could not hand the event to its NATS client. The change feed finds the change. | Check NATS and the connection of the agent host. |
| `agent_host_agent_route_events_total{result="off"}` increases | The agent host has no `[nats]` section. | Nothing, if the deployment has no event on purpose. |

- **`published` does not mean that the NATS server accepted the event.** It means that the agent host handed the event to
  its NATS client. A refusal shows only in the log of the agent host: `the NATS server reported an error`.
- **`applied` does not count changes.** It also counts a repeated event while the gateway still has the old routes.
  `ignored` is normal: each replica gets each event, also for an organization that it does not have in memory.

## 8. The credential of an agent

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

After a write, a gateway can call the agent with the **old state** for about 1 s with the event, and for a little more
than 30 s without it. When the gateway cannot load the routes, this time is at most 300 s
([How a change reaches the gateway](#how-a-change-reaches-the-gateway)). So wait 300 s before you rely on the new state.
The old state means:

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

## 9. The call record

The gateway makes one record for each request to `POST /agents/{label}/ag-ui` that passed the authentication
(SMA-1044). A refused request also gives a record. `GET /agents/{label}` gives no record, and a request that
the authentication refuses gives no record. The design is
`docs/superpowers/specs/2027-01-01-sma-1044-agent-call-record-design.md`.

The record holds no message text, tool argument, state or credential. It holds no URL or address of the agent,
no error text of the agent and no `threadId` of the client.

### What an update changes with the default setting

**An update of a gateway with `[agents] enabled = true` writes two new log lines.** The record path
(`[agents.call_log]`) is off by default.

| Line | When | Content |
|---|---|---|
| `agent call started` | Immediately before the gateway calls the agent. | `agent_run_id`, `call_id`, `request_id`, `correlation_id`, `org`, `principal`, `agent` (the label of the registry), `agent_id`. It has no text of the caller. |
| `agent call record` | When a call ends, **only with the record path off**. | Each field of the record. |

- The gateway writes one line `agent call record` for each request on the agent route that passed the
  authentication. It does this also for a refused request and for a request over the request rate.
- **The line holds text that the caller selects:** `client_run_id` (the `runId` of the client) and a `label`
  that the registry did not confirm. Each reader of the log can see this text.
- **Nothing limits the volume of these lines.** One caller over the request rate can write as many lines as it
  sends requests.
- With the record path on, the gateway does not write the line `agent call record`.
- The lines `agent run ended` and `agent call refused` keep their names. They have the new field `call_id`.

### The schema

The message is `paigasus.gateway.v1.AgentCallEvent`
(`contracts/proto/paigasus/gateway/v1/agent_call.proto`). In the log line, the fields have the same names, with
these differences:

- `principal_prn` is `principal` in the line.
- `audit.created_at` is `created_at` in the line.
- The line has no `audit.creator`. Its `prn` is the same value as `principal`.

An enum is its short lower-case name (`no_right`). `dropped_fields` is one text that holds a JSON array.

An absent optional field is not in the line. An empty text is `""`, and an empty list is `"[]"`. The optional
fields of the line are `org_id`, `claimed_org_id`, `api_key_id`, `agent_id`, `route_generation`,
`agent_run_id`, `approval_id`, `reason`, `stream_end`, `first_byte_ms`, `request_bytes`, `request_id` and
`correlation_id`.

| Fields | Content |
|---|---|
| `call_id` | A UUIDv7 of the gateway. It is the identity of the record and the `Nats-Msg-Id`. |
| `audit.created_at`, `started_at` | The end of the call, and the start of the handler (after the authentication). |
| `org_id`, `claimed_org_id` | `org_id` only when the org is confirmed. If not, `claimed_org_id` holds the org that the caller named. Never both. |
| `principal_prn`, `credential_type`, `api_key_id`, `scope_prn` | The caller. `api_key_id` is empty for an OIDC caller. |
| `agent_id`, `label`, `protocol`, `route_generation`, `entry_path` | The agent. Without a route, `label` is the text of the caller only if it matches `[A-Za-z0-9_-]{1,64}`. Else it is empty. |
| `agent_run_id`, `operation`, `bound_thread_id` | The run. `operation` is `run`. `bound_thread_id` is the thread id that the agent sees. |
| `resume`, `approval_id` | `resume` is true when the parser refused the body for its `resume` key. `approval_id` is always empty until SMA-1083. |
| `dropped_fields`, `dropped_fields_omitted` | The names of the dropped top-level keys (at most 16 names of 64 bytes), and the number of the other names. |
| `status`, `reason`, `stream`, `stream_end` | The answer. See the tables below. `status` is 0 when no answer was sent. |
| `first_byte_ms`, `duration_ms` | `first_byte_ms` is the time to the answer headers of the agent, only for a stream. The authentication time is not in `duration_ms`. |
| `request_bytes`, `response_bytes`, `events`, `dropped_events` | The sizes and the event counts. |
| `client_run_id` | The `runId` of the client with no control character. Empty when the body did not pass the input rules. |
| `request_id`, `correlation_id`, `instance_id`, `sequence` | `sequence` counts from 1 for each `instance_id` and each confirmed org. Records with no confirmed org share one counter. |

A record with a confirmed org goes to the subject `gateway.agent_call.<org>`. Each other record goes to
`gateway.agent_call._none`. A person with no relation to an org can thus not write into the subject of that
org.

### `reason`: the call got no stream

| Value | Case | HTTP |
|---|---|---|
| `no_org` | The scope names no org. | 404 |
| `rate_limit` | The request rate of `[limits]`. | 429 |
| `stream_cap` | Too many open runs of the org or of the principal. | 429 |
| `registry_unavailable` | The routes cannot load, or the address list is not ready. | 503 |
| `iam_unavailable` | IAM is not available for the question. | 503 |
| `iam_rate_limit` | IAM refuses the question for its rate. | 429 |
| `caller_refused` | IAM refuses the credential of the caller. | 401 |
| `org_refused` | The caller has no known relation to the org. | 404 |
| `no_route` | The label is unknown, disabled or archived. The record cannot show which. | 404 |
| `protocol` | The agent does not use AG-UI. | 404 |
| `entry_path` | The agent has no path `interactive`. | 404 |
| `no_right` | The caller has no `InvokeAgent` on the agent. | 404 |
| `body_too_large` | The body is too large. | 400 |
| `input_refused` | The body cannot be read, or it breaks an input rule. A `resume` key is one case. | 400 |
| `credential_unavailable` | The stored credential of the agent does not open. | 502 |
| `address_refused` | The address of the agent is not permitted. | 502 |
| `connect`, `timeout`, `redirect`, `upstream_status`, `not_sse` | The agent failed before the stream. | 502 |
| `credential_refused` | The agent answered 401 or 403. | 502 |
| `client_closed` | The client closed the connection before an answer. | 0 |
| `internal` | Each other 500, and a panic of the handler. | 500, or 0 for a panic |
| `unclassified` | An error answer with no reason. This is a defect of the gateway. It writes an error log line. | The status of the answer |

### `stream_end`: how a started stream ended

`completed`, `agent_error`, `stream_limit`, `idle_limit`, `event_refused`, `broken`, `route_changed`,
`registry_unavailable`, `client_closed`. Section 4 gives the cause of each value.

- `completed` includes a run that ends with an interrupt. The record does not show the interrupt.
- **A panic of the relay task gives `stream_end = broken` in the record.** The log line `agent run ended` and
  the metric `gateway_agent_runs_total` have `client_closed` for this case. The error frame that the gateway
  sends then is not in `response_bytes`.

### Limits of the record

1. **The record is not a guarantee.** The cases below lose records. An absent record does not prove that no
   call occurred.
2. **A loss of Redis data is counted only in part.** A full loss adds 1 to
   `gateway_agent_call_log_redis_resets_total`. A value of 0 does not prove that nothing is lost. The number of
   lost records is not known, and a return of Redis to an older state is not found. No part of this repository
   looks for holes in `sequence`.
3. `response_bytes` counts the bytes that the gateway gave to the answer stream. It does not prove that the
   client got them. `duration_ms` can include 5 s of wait for the agent after its final event.
4. `approval_id` is empty until SMA-1083. Until then, `resume` is true only on a refused call. A body with a
   `resume` key and a second fault (bad JSON, or a key two times) can give `resume = false`.
5. A tool of an agent can run to its end after the record says `client_closed`.
6. `GET /agents/{label}` leaves no record.
7. The stream has no reader in the product. A tenant cannot read its records.
8. **The stream can hold a record two times.** JetStream removes a duplicate only in its window of 120 s.
   Remove duplicates by `call_id`.
9. **Each deploy with open streams loses their records.** The same is true for each other end of the process.
   No metric counts them. The line `agent call started` stays in the log.
10. **A caller can push out old records.** Each refused request gives a record. The limit for each subject
    decreases the harm to other orgs, but it does not isolate them, and the drop alert and the stalled-relay alert
    do not show this case. The sizes are in
    [`RUNBOOK-nats.md`, section 11](RUNBOOK-nats.md#11-the-gateway-agent-call-records-account-stream-and-identity-sma-1044).
11. A tenant does not see a record on `_none`.
12. With the record path off, the log grows with each request, and it holds text that a caller selects.
13. A client that closes the connection during the body read gives a record with `input_refused` and status 400,
    although no client got that answer. This is measured on macOS and on Linux. See the test
    `a_closed_client_gives_exactly_one_record`.

The stream keeps a record for 30 days at most, and for a shorter time when it is at a size limit.

### Failures

| Case | What the gateway does | What happens to calls |
|---|---|---|
| The record path is off | No Redis and no NATS for the records. The log lines. | Nothing |
| Redis is not available | Drop: `redis_unavailable`, `write_error` or `breaker_open`. | Nothing |
| The queue in the process is full | Drop: `queue_full`. | Nothing |
| The Redis backlog is at `stream_max_len` | Drop: `backlog_full`. | Nothing |
| NATS is not available | The records wait in Redis, to the backlog limit. | Nothing |
| The stream is absent | The relay waits and tries again. The records wait in Redis. The decision log goes on. `GatewayAgentCallLogRelayStalled` fires. | Nothing |
| The stream info grant is absent at a start of the relay | The same. | Nothing |
| The publish grant is absent | The broker refuses each publish. **The relay deletes each record** and counts `publish_rejected`. The drop alert fires. | Nothing |
| The inbox grant is absent or wrong | The relay gets no answer. The records wait in Redis. A connection that loses the grant after the relay found the stream can write a record two times. | Nothing |
| The credential file of the records is absent or bad | **The gateway does not start.** | No call |
| JetStream refuses a record for good | Drop: `publish_rejected`. | Nothing |
| The gateway gets the stop signal | The writer and the relay drain for 2 s. The records in the queue that are left count as `shutdown`. The records in Redis wait for the next start. | Open streams end as before |
| The process ends with open calls | The record of each open call is lost. No count. | |
| Redis loses all its data | The records in Redis are lost. `redis_resets_total` counts the event, not the records. | Nothing |
| Redis returns to an older state | Not found. | Nothing |

The metrics are in `RUNBOOK-observability.md`, section 2.3. The four alerts are in
[its section "Gateway agent call log"](RUNBOOK-observability.md#gateway-agent-call-log).

### The settings

The block `[agents.call_log]` has its own connection values. It reads no value of `[decision_log]`. It does
not need `[tool_policy]`.

| Setting | Default | Environment variable | Note |
|---|---|---|---|
| `enabled` | `false` | `GATEWAY_AGENTS__CALL_LOG__ENABLED` | Needs `[agents] enabled = true`. |
| `redis_url` | none | `GATEWAY_AGENTS__CALL_LOG__REDIS_URL` | Necessary when `enabled` is true. A secret value. |
| `key_prefix` | `paigasus:gateway` | `GATEWAY_AGENTS__CALL_LOG__KEY_PREFIX` | The Redis key is `<key_prefix>:agent_calls`. Not empty, and no space at the start or the end. |
| `stream_max_len` | `100000` | `GATEWAY_AGENTS__CALL_LOG__STREAM_MAX_LEN` | The backlog limit in Redis. At least 1. |
| `queue_capacity` | `4096` | `GATEWAY_AGENTS__CALL_LOG__QUEUE_CAPACITY` | The queue in the process. At least 1. |
| `nats.url` | none | `GATEWAY_AGENTS__CALL_LOG__NATS__URL` | The block `[agents.call_log.nats]` is necessary when `enabled` is true. A secret value. |
| `nats.creds_file` | none | `GATEWAY_AGENTS__CALL_LOG__NATS__CREDS_FILE` | Optional. Not empty. |
| `nats.ca_file` | none | `GATEWAY_AGENTS__CALL_LOG__NATS__CA_FILE` | Optional. It **replaces** the system roots. It needs a `tls://` URL. |

- **Only `creds_file` gives credentials to NATS.** The gateway does not use a `user:password` part of
  `nats.url` for the sign-in.
- An unknown key in the block is an error. The value checks apply also with `enabled = false`.
- The gateway refuses each model, MCP and agent address that is the address of the Redis or the NATS of the
  records. A name of the two that does not resolve does not stop the start. Until it resolves, the gateway
  refuses a target with the same port or the same host name.
- One Redis for the decision log and for the records is permitted. The keys differ. Two deployments must not
  use the same `key_prefix` on one Redis.
- The rules for the Redis and the NATS objects are in
  [`RUNBOOK-nats.md`, section 11](RUNBOOK-nats.md#11-the-gateway-agent-call-records-account-stream-and-identity-sma-1044).

### Turn the record path on

Do the steps in this order.

1. Permit 3 streams in the NATS account of the gateway.
2. Make the user `gateway-agent-call-publisher` with its two publish grants and its inbox grant. Give its new
   credential file to the gateway. The credential file of the decision log does not change.
3. Make the stream `GATEWAY_AGENT_CALLS` with the values of `ops/nats/subjects.env`. The gateway cannot make
   it.
4. Set `[agents.call_log]`: `enabled = true`, `redis_url`, and `[agents.call_log.nats]` with `url` and the new
   `creds_file`. Then restart the gateway.

One run of `PUSH=1 ops/nats/provision-decisions.sh` does steps 1 to 3. You then deploy the new credential
file.

- **The new credential file must exist before the switch goes on.** With a `creds_file` that does not exist,
  the gateway does not start, and no route works.
- If the stream is absent, the calls go on and the records wait in Redis. The stalled-relay alert fires.
- A deployment that makes its streams from files needs the same four steps in its own tools. This repository
  cannot make that change.

### Rollback

**Before you roll back to an older gateway, remove the block `[agents.call_log]`.** Also remove each
environment variable that starts with `GATEWAY_AGENTS__CALL_LOG__`. An older gateway refuses an unknown key in
`[agents]`. It does not start, and then no route works.

The records that are still in the Redis key `<key_prefix>:agent_calls` stay there. The older gateway does not
read that key. The gateway sends them after the next update, if Redis still has them.

### Find a lost record

The line `agent call started` is a second trace of a call. A call that the gateway refused before the call to
the agent has no such line.

1. Take `call_id`, `org` and the time from the line `agent call started`.
2. Exclude an open call. A run can be open for `sse_max_stream_secs` (3600 s by default). If the line
   `agent run ended` with this `call_id` is absent and the time is not over, wait.
3. Exclude a record that waits in Redis. Read `gateway_agent_call_log_backlog`. The relay samples this gauge
   each 15 s, thus one value of 0 can be old. Wait until the gauge is 0 for two sample intervals (30 s).
4. Read the records of the org from the stream (the query below). Look for `callId` with this value.
5. If it is absent, the record is lost or the stream removed it. The stream removes a record after 30 days,
   or before that at a size limit.

### Read the records of one org

Use the identity of the operator tool (`gateway-decision-provisioner.creds`). No other identity can read this
stream. That identity has no consumer grant, so the query reads one message for each request. Install `jq`
first. Set `NATS_URL` and `OUT_DIR` (the directory of the creds files). Set `RECORDS` to the absolute path of
an empty directory that only you can read.

```bash
RECORDS=/absolute/path/of/the/private/directory
ORG=0190a100-0000-7000-8000-0000000000a1   # your org UUID, or _none
seq=1
while :; do
  answer=$(nats --server "$NATS_URL" --creds "$OUT_DIR/gateway-decision-provisioner.creds" \
    --inbox-prefix _INBOX_GW_PROV req --raw '$JS.API.STREAM.MSG.GET.GATEWAY_AGENT_CALLS' \
    "{\"seq\":$seq,\"next_by_subj\":\"gateway.agent_call.$ORG\"}")
  [ "$(printf '%s' "$answer" | jq -r 'has("message")')" = true ] || break
  seq=$(printf '%s' "$answer" | jq -r '.message.seq')
  printf '%s' "$answer" | jq -r '.message.data' | base64 -d > "$RECORDS/record-$seq.binpb"
  seq=$((seq + 1))
done
printf '%s\n' "$answer"
```

The last line shows why the loop stopped. At the end of the records it is the error `no message found` (404).
Another error, for example a permission error, means that the read is not complete.

Decode one record. Run `buf` at the root of this repository, in the same shell. `<seq>` is a number from the
loop. Do not copy the records into the repository.

```bash
buf convert contracts --type paigasus.gateway.v1.AgentCallEvent \
  --from "$RECORDS/record-<seq>.binpb#format=binpb" --to -#format=json
```

The query and the command ran with nats-server 2.10.14, the `nats` CLI 0.5.1 of the image
`natsio/nats-box:0.20.2` and `buf` 1.75.0, on a stream that `provision-decisions.sh` made.
