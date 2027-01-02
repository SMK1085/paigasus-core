# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. release-plz does not process this crate, because its Cargo
manifest sets `publish = false` (SMA-658, spec § 3.1).

## [0.18.0] - 2027-01-02

### Added

- The detection of the framework of the external agents (SMA-1052, #866). The gateway asks each agent that is due for a
  fixed list of paths, and reports at most one result to the agent host. After a fault of the agent, it normally sends no
  report, and the stored result stays. One detection sends at most 10 `GET` requests, one after the other, with no
  credential. The gateway follows no redirect and calls no URL from an answer. The address rules of a call apply. The
  result is for display only.
- The setting `agents.probe.detection` (default `true`) (#866). `agents.probe.enabled = false` also stops the detection.
- The gateway follows a change feed of the external agent routes (SMA-1175, #857). It asks the agent host each 30 s which
  organizations changed, and loads these again. As a repair, it also loads one organization again each 2 s. With `[nats]`
  in the agent host, `[iam_events.nats]` in the gateway and the NATS grants for `agents.route.changed`, a change normally
  applies in about 1 s. Without the event, it applies in a little more than 30 s. See
  `docs/ops/RUNBOOK-external-agents.md`, "How a change reaches the gateway".
- Metrics `gateway_agent_route_events_total`, `gateway_agent_route_pulls_total`, `gateway_agent_routes_behind` and
  `gateway_agent_routes_verified_age_seconds` (#857).

### Changed

- `gateway_agent_probes_total`, `gateway_agent_probe_claims_total` and `gateway_agent_probe_duration_seconds` have the new
  label `kind` (`health` or `detection`) (#866). `gateway_agent_observation_reports_total` has the new kind `framework`.
- `gateway_agent_probe_worker_pauses_total` counts the pauses of two workers, one for each kind of probe (#866).
- `gateway_agent_routes_oldest_entry_age_seconds` shows the largest time since the gateway knew that an entry was current
  (#857). Before, it showed the age of the oldest entry.

### Upgrade notes

- No setting must change, and there is no migration.
- Update the agent host to 0.14.0 on all replicas first. With an older agent host, the gateway makes no detection, and it
  loads the routes of each organization in memory again each 30 s, as before.
- **Before the update, check that the identity of the gateway has the action `ReadAgentRoutes` at Root,** for example
  through the role `agent_gateway`. With a binding at an organization only, each read of the change feed fails.
- **With `[agents]` on, the detection starts with the update.** Each external agent that is not archived gets the requests,
  also a disabled agent. That is normally 10 requests in a day for each agent, and up to about 270 for an agent whose
  detection never completes. To prevent this, set `detection = false` in `[agents.probe]`.
- Change each query, dashboard and alert of your own that reads one of the three probe metrics: sum over `kind`, or select
  `kind="health"`.
- The NATS event is optional. Its grants are in `docs/ops/RUNBOOK-nats.md`, section 12. The `nsc` commands there are not
  tested.
- Before you remove an old private key after a key rotation, check the new condition 6 in step 8 of
  `docs/ops/RUNBOOK-model-credentials.md`, section 5. It uses the new metrics.
- Before a rollback to 0.17.0, remove the key `agents.probe.detection` and the variable `GATEWAY_AGENTS__PROBE__DETECTION`.
  Version 0.17.0 refuses them.

## [0.17.0] - 2027-01-02

### Added

- The health probe of the external agents (SMA-1047, #852). With `[agents]` on, each replica gets the agents that are due
  from the agent host, sends one `GET` to each and reports the result. The request has no credential and no header of a
  caller, and the gateway follows no redirect and reads no body. The address rules of a call apply to it too.
- The gateway reports to the agent host whether an agent accepted or refused the credential at a real call (#852). It does
  so also with the probe off.
- The block `[agents.probe]` with `enabled` (default `true`), `max_parallel` (16) and `timeout_ms` (5000) (#852). See
  `docs/ops/RUNBOOK-external-agents.md`, section 6.
- With usage on, one usage record of the kind `judge` for each request to the tool policy judge that left the gateway
  (SMA-1173, #855; SMA-1171, #854). It has the reported or estimated tokens, when there are any. It has no price, and it
  names no person. See `docs/ops/RUNBOOK-gateway-usage.md`, "Judge calls".
- Metrics `gateway_agent_probe*` and `gateway_agent_observation_reports_total`.

### Upgrade notes

- No setting must change, and there is no migration.
- **With `[agents]` on, the health probe starts with the update.** Each external agent that is not archived gets the
  requests, also a disabled agent. To prevent this, set `enabled = false` in `[agents.probe]` before the update.
- A health path must need no credential and must answer with a 2xx status. Otherwise the gateway reports the agent as not
  reachable. Calls to that agent continue to work. An agent with no health path gets `GET /`, and each HTTP answer counts
  as reachable.
- Update the agent host to 0.13.0 first. With an older agent host, the gateway makes no probe, and calls work as before.
- With usage on, there is no setting to turn the judge records off. One judge call each second adds about 3.3 GB of records
  each month. The judge runs only for an organization that turns it on.
- When the queue of the usage store is at least half full, it takes no new judge records, as for the records of refused
  requests. The alert `GatewayUsageStoreDrops` can then fire with the reason `system_shed`.
- Use gateway console 0.14.0 or later. An older one shows a wrong price note for a judge call.
- The procedure to erase the usage data of one principal has new steps for the judge records. Use the new text of
  `docs/ops/RUNBOOK-gateway-usage.md`.
- Before a rollback to 0.16.0, remove `[agents.probe]` and each variable `GATEWAY_AGENTS__PROBE__*`. Version 0.16.0
  refuses the block. After the rollback, the last probe results stay and get old. Version 0.16.0 can read the judge records
  that are in the store. The new erase procedure stays necessary for them.

## [0.16.0] - 2027-01-01

### Added

- One audit record for each request on `POST /agents/{label}/ag-ui` that passed the authentication, also for a request
  that the gateway then refuses (SMA-1044, #848). The record holds no message text, tool argument, state, credential or
  agent URL. By default the gateway writes it as the log line `agent call record`.
- The block `[agents.call_log]`, **off by default**. With it, the gateway sends the records through Redis to the
  JetStream stream `GATEWAY_AGENT_CALLS` in place of the log line. An operator makes the stream and the NATS user. See
  `docs/ops/RUNBOOK-external-agents.md`, "The call record".
- Metrics `gateway_agent_call_log_*` and four alert rules for the record path.

### Upgrade notes

- No setting must change, and there is no migration.
- **With `[agents]` on, the gateway writes two new log lines at the level `info`.** `agent call started` comes before each
  call to an agent, also with `[agents.call_log]` on. `agent call record` comes for each record, also for each request over
  the rate limit, and only with `[agents.call_log]` off. The record line holds text that the caller selects: the client run
  id, an unknown label and the names of dropped fields. There is no limit on these lines.
- The lines `agent run ended` and `agent call refused` have the new field `call_id`.
- A call continues when the gateway cannot write its record. A gateway stop loses the records of the calls that are
  still open.
- This version does not do the health probes of the external agents. The agent host 0.13.0 has the calls for them.
- Before a rollback to 0.15.0, remove `[agents.call_log]` and each variable `GATEWAY_AGENTS__CALL_LOG__*`. Version 0.15.0
  refuses the block.

## [0.15.0] - 2027-01-01

### Added

- The Postgres store for the usage records, `[usage.store]` with `kind = "postgres"` (SMA-1148, #831). It needs Postgres
  15 or newer and a database that belongs to the gateway only. The gateway makes the tables itself. **Usage stays off by
  default.** A database that is down stops no start and no model call.
- The usage reads: `UsageService` on an optional gRPC port, with the settings `grpc_addr` and `[grpc_tls]` (SMA-1156, #839;
  SMA-1158, #840, #841). IAM authorizes each read. The gateway advertises `gateway.usage` only when usage is on and
  `grpc_addr` is set.
- The model setting "Ask for usage" (SMA-1155, #835). For a chat stream of a model with the setting, the gateway asks the
  vendor for the usage and removes the usage record from the answer, unless the client set `include_usage` to `true`. It
  does this only with usage on or with `[limits]`. The token budget then uses the reported numbers. A request that has
  `stream`, `stream_options` or `include_usage` twice, or in another letter case, gets 400. This needs IAM 0.17.0.
- Metrics and alert rules for the store, the reads and the certificate of the gRPC port.

### Upgrade notes

- With usage off and no model with the setting, no setting must change. The gateway then opens no new port and no
  database connection.
- To turn usage on, read `docs/ops/RUNBOOK-gateway-usage.md`. Each replica uses at most 6 database connections.
- With usage on, the gateway refuses the address of the store as a target of models, MCP servers and agents. A store on
  loopback refuses all loopback targets. Until the store name resolved one time, an agent URL with the port or the host
  name of the store is also refused.
- The gRPC port carries access tokens. Set `[grpc_tls]`, or put a TLS proxy in front of it. Permit only the gateway
  console to reach it.
- **With usage on, a certificate or key in `[grpc_tls]` that the gateway cannot use at the start stops the whole gateway,
  also the model calls.** To recover, remove `grpc_addr` and `[grpc_tls]`, and also
  `GATEWAY_GRPC_ADDR` and each variable `GATEWAY_GRPC_TLS__*`.
- The setting "Ask for usage" was not tested against a real vendor. Turn it on for one model first. See
  `docs/ops/RUNBOOK-model-credentials.md`, section 12.3.
- Before a rollback to 0.14.0, remove `[usage]` and each variable `GATEWAY_USAGE__*`. Version 0.14.0 refuses the keys of
  the store, and it does not start with `usage.enabled = true`. It ignores `grpc_addr`. A rollback was not tested.

## [0.14.0] - 2026-12-31

### Added

- The capture of one usage record for each model request, with the tokens, the cost and the outcome (SMA-1122, #815).
  **It is off, and this version cannot turn it on: it has no usage store, so `[usage] enabled = true` stops the start.**
  With the capture off, the gateway makes no record, and the four metrics `gateway_usage_*` do not exist.
- The setting `usage.enabled` (`GATEWAY_USAGE__ENABLED`), default `false`.

### Upgrade notes

- There is no migration and no setting to change. Do not set `usage.enabled` to `true`.
- The answers and the charge of the token budget do not change.
- A rollback to 0.13.0 needs no change. Version 0.13.0 ignores the setting `usage.enabled`. A rollback was not tested.

## [0.13.0] - 2026-12-31

### Added

- The gateway opens the stored credential of an external agent and sends it as `Authorization: Bearer` with each call
  to this agent (SMA-1045, #810). The credential needs agent host 0.12.0 with the public key of the gateway. An agent
  with no credential gets its calls as before. The gateway uses the private keys of `model_credentials`, and there is
  no new setting.
- The answer 502 `agent-credential-unavailable` when the credential does not open. The agent then gets no call. The
  metric `gateway_agent_credential_open_failures_total` and the alert `GatewayAgentCredentialOpenFailure` show it. The
  label `outcome` of the run metrics has the new value `credential_unavailable`.
- `model-credentials reseal` also covers the credentials of the external agents in the agent host. For an agent host,
  the command needs IAM 0.14.0 and agent host 0.12.0.

### Changed

- **`model-credentials reseal` needs one more argument (#810):** `--agent-host-credential-file <path|->`, or
  `--no-agent-host` when no agent host exists. Without it, the exit code is 1 when the gateway has `[agents.host]`,
  and 2 when it does not. The output has a heading for each store. Change a script that runs the command or reads its
  output.
- The gateway decodes a list of agent routes up to 8 MiB. The limit was 4 MiB.
- The text of `agent-credential-refused` says "the authentication of the gateway", because the agent can also refuse a
  call with no credential.
- Dependency updates, with tokio 1.55.1 and redis 1.8.6 (#812).

### Upgrade notes

- There is no migration and no new setting. A gateway 0.12.0 starts with the configuration of this version.
- Set the first credential only when each gateway has this version. After a rollback to 0.12.0, each agent with a
  credential gives 404 `agent-not-found`. The credentials stay in the agent host, and they work again with 0.13.0.
- **Before you remove an old gateway key, run `model-credentials reseal` of this version.** The command of 0.12.0 and
  earlier covers only the vendor keys in IAM. Its exit code 0 is no proof for the agent credentials. See
  `docs/ops/RUNBOOK-model-credentials.md` section 5.
- **For an agent with an `http` URL, the credential goes over the network with no encryption.** The gateway permits
  `http` only to an address in `[[agents.private_target]]`. Use `https` when you can.
- **Known limit of the external agents:** the gateway refuses each request with `resume`, so nobody can answer an
  approval of an agent (SMA-1083).

## [0.12.0] - 2026-12-30

### Added

- The routes `GET /agents/{label}` and `POST /agents/{label}/ag-ui` (SMA-1040, #764). A person or a service account
  can call a registered external agent over AG-UI through the gateway. The caller needs the action `InvokeAgent`, for
  example from the role `agent_user`. **The routes exist only with `[agents] enabled = true`, and the default is off.**
  Read `docs/ops/RUNBOOK-external-agents.md` section 1 before you turn it on.
- The limits of a run (SMA-1043, #768), all in `[agents]` and all with a default: `max_request_bytes`,
  `connect_timeout_ms`, `first_byte_timeout_ms`, `sse_idle_timeout_ms`, `keepalive_secs`, `sse_max_stream_secs`,
  `max_event_bytes`, `max_streams_per_org` and `max_streams_per_principal`. See `gateway.toml.example`.
- The metrics `gateway_agent_runs_total`, `gateway_agent_run_duration_seconds`, `gateway_agent_streams_open` and
  `gateway_agent_events_total`.
- `paigasus-gateway model-credentials reseal --help` prints the usage with exit code 0 (#780). Use it to check that a
  deployed gateway has the command. `--help` with other arguments is an error with exit code 1.

### Changed

- The summary of `model-credentials reseal` has the label `candidates at the start, for each old key id:`. The old
  label was `candidates for each old key id:`. A write run shows this list also when `remaining` is 0. Change a
  script that reads the old label.
- The log lines of the crates `hyper_util`, `reqwest` and `rustls` have the level `info`, for each value of `log_level`
  that does not name them (#764). At `debug`, these crates write the address of a target. `RUST_LOG` replaces this rule.
- With `[agents]` on, the MCP clients and the model clients refuse the IP address of the agent host, for each port.

### Upgrade notes

- There is no migration and no new required setting. With `[agents]` off, the gateway starts with the configuration of
  0.11.0.
- A gateway 0.11.0 refuses the new keys of `[agents]`. Before a rollback, remove them from the configuration.
- **Known limits of the external agents:** the gateway sends no credential to an agent (SMA-1045). It refuses each
  request with `resume`, so nobody can answer an approval of an agent (SMA-1083). The thread key has no rotation. Each
  replica counts its own open runs.

## [0.11.0] - 2026-12-29

### Added

- The group `[agents]` for external agents (SMA-1063, #760). It is off by default, and the gateway then opens no
  connection to the agent host. With it on, the gateway reads the routes of the external agents from the agent host
  and keeps them in a cache. **There is no route to call an agent yet.** With it on, the gateway needs agent host
  0.11.0, IAM 0.13.0, `[agents.host]`, `agents.thread_key_file` and a credential of its own with the role
  `agent_gateway`. See `gateway.toml.example`.
- The metrics `gateway_agent_route_loads_total` and `gateway_agent_routes_oldest_entry_age_seconds`.

### Fixed

- The MCP proxy keeps `mcp.sse_max_stream_secs` and `mcp.sse_idle_timeout_ms` when the client does not read
  (SMA-1104, #766). Before this version, such a client kept the connection to the MCP server open. The idle time
  does not run while the gateway waits for a slow client. A client that does not read keeps its stream slot until it
  reads the rest or closes the connection. See `docs/ops/RUNBOOK-tool-policies.md`.

## [0.10.0] - 2026-12-28

### Added

- The command `paigasus-gateway model-credentials reseal` (SMA-994, #746). It opens each vendor key that is
  sealed to an old gateway key, and seals the same vendor key to the new gateway key. The vendor keys do not
  change. `--dry-run` writes nothing. The command needs IAM 0.12.0 or later, so deploy IAM first. The image
  has the binary at `/usr/local/bin/paigasus-service`. See `docs/ops/RUNBOOK-model-credentials.md` section 5
  for the rotation and the exit codes.

## [0.9.0] - 2026-12-27

### Changed

- **BREAKING (SMA-1036, #736):** the gateway does not start when `iam.tls` has the mode `tls` (the default)
  and `iam.grpc_addr` does not start with `https://`. This includes a loopback address. Older versions
  accept `http://` in this mode, ignore the TLS settings and send the credentials in plain text.
  **Before you deploy this version, check `iam.grpc_addr`.** If it does not start with `https://`:
  - IAM serves TLS, or has a TLS proxy: use the `https://` address.
  - IAM is on the same host: use a loopback address (for example `http://127.0.0.1:9090`), and set
    `mode = "loopback_insecure"` in `[iam.tls]`.
  - IAM is plain text on another host: turn on TLS in IAM first. Then deploy this version together
    with the new address. See `docs/ops/RUNBOOK-chart.md` section 13.

  A gateway that used `http://` to another host sent API keys, user tokens and its service
  credential in plain text. Replace the service credential (`iam.service_credential_file`), and
  decide if you must replace the API keys.

## [0.8.0] - 2026-12-25

### Added

- The MCP protocol version `2026-07-28` on `/mcp/{label}`, beside `2025-06-18` and `2025-11-25`
  (SMA-934, #717). The gateway proxies `server/discover`, `tools/list` and `tools/call`. The tool policy
  decides each request before it goes upstream. The gateway refuses `inputResponses`, and it sends no
  client capabilities upstream. A tool that needs a capability gets the reason `mcp-capability-removed`.
- The settings `[mcp] modern_enabled` (default `true`) and `[mcp] list_ttl_max_ms`.
  `modern_enabled = false` turns off the new protocol version for the proxy and the export.
- The gateway obeys `api_support` of a model (SMA-996, #719). A call on an API that the model does not
  support gets 400 `model-api-unsupported`. A model with no stored value supports both APIs.

### Changed

- The MCP message metrics have the new label `era`, new classes and the new outcome `legacy_upstream`.
- **Known limit.** Each `2026-07-28` request has its own history session. A session-scoped history rule
  (`[tool_history]`) does not count across these requests. See `docs/tool-policies/tenant-guide.md`.
- **Deploy IAM first (SMA-1014).** Deploy IAM 0.10.0 before this version. Roll back the gateway first. With an older IAM, each
  route load fails with the log kind `unsupported`, and model calls get 503. The key test gives 503
  with the cause `load_unsupported`.
- The gateway reads the model routes of one caller scope (`GetScopeModelRoutes`), not of the whole
  organization. The size of one answer has a bound: 41142000 bytes at the `[models]` ceilings of
  IAM, and about 2 MB at the defaults. The decode limit stays 64 MiB.
- The gateway makes one load for each active scope every 30 s, and again after a flush. An active
  scope is a scope that a request read in the last 3600 s.
- The vendor key test reads one credential (`GetRouteCredential`). The gateway no longer calls
  `GetModelRoutes`.
- At most 8 route loads run at the same time, at most 4 of them for the refresh. The target is 300
  active scopes for each gateway at the default limits.
- **Behaviour change.** In an IAM outage, a scope that is not in the cache gets 503
  `model-registry-unavailable`, also when another scope of its organization is in the cache.
- The log line `the model routes could not be loaded` has the new field `scope` and the new kind
  `unsupported`. The new warning `a model with no usable credential was left out` names the model
  id.
- See `docs/ops/RUNBOOK-model-credentials.md` sections 1.1 and 4.5.

## [0.7.0] - 2026-12-23

### Added

- The route `POST /v1/model-credentials/test` (SMA-995, #705). It tests a stored vendor key: the
  gateway opens the key one time, sends `GET /v1/models` to the server of the key and reads only the
  status. The answer holds an outcome, for example `accepted`, `rejected` or `unreachable`, and no key
  and no vendor text. Only a person with a `Bearer` sign-in token and `ManageModels` at the scope of the
  key can use it. An API key and the `DPoP` scheme are refused. See
  `docs/ops/RUNBOOK-model-credentials.md` section 11.
- Each gateway process runs at most 2 tests at the same time for each organization, and at most 8 in
  total. More tests get 429 `rate-limited`.
- The capability `gateway.credential.test` (18). The gateway always reports it.
- The error codes `model-credential-test-not-found` (404) and
  `model-credential-test-caller-unsupported` (401 or 403).
- The metric `gateway_model_credential_tests_total{provider,outcome}`, and the log line
  `model credential test finished`.

## [0.6.0] - 2026-12-22

### Changed

- **BREAKING (SMA-986, bring your own key):** the gateway has no operator key. Each call uses the
  vendor key of the caller's organization. IAM stores the key sealed to the gateway's X25519
  public key, and the gateway reads the model routes of the organization from IAM
  (`GetModelRoutes`). A call to a model that the caller does not have gets 404
  `model-not-configured`. There is no fallback key. **Before you deploy this version, every
  organization that called models with the operator key must make its vendor keys and models in
  IAM.** A root key cannot call a model (403 `model-scope-invalid`). A team key or a project key
  can call only the models of its own scope and the models that it received as a grant. See
  `docs/ops/RUNBOOK-model-credentials.md`.
- **BREAKING:** deploy IAM BEFORE this gateway. An old IAM sends the model state 0
  (`MODEL_STATE_UNSPECIFIED`), and this gateway then fails closed for every organization.
- **BREAKING:** `upstream.openai.api_key`, `upstream.anthropic.api_key` and the variables
  `GATEWAY_UPSTREAM__OPENAI__API_KEY` and `GATEWAY_UPSTREAM__ANTHROPIC__API_KEY` are removed. A
  value that is still set gives a boot warning and is ignored. The boot does not fail.
- **BREAKING:** `[model_credentials] private_key_files` (at least one absolute path to a raw
  32-byte X25519 private key) and `iam.service_credential_file` are required at all times. A key
  file that does not load stops the boot. The boot log shows the key ids.
- `[iam_events.nats]` replaces `[tool_policy.nats]`. The old table is a deprecated alias with a
  boot warning. Both tables together stop the boot. The subscription also flushes the cached model
  routes.
- `GET /v1/models` is always mounted. It answers from the active models of the caller and makes no
  upstream call. A request with an `anthropic-version` header gets the Anthropic format, else the
  OpenAI format.
- The gateway decodes a `GetModelRoutes` answer of up to 64 MiB (the tonic default is 4 MiB). At
  the `[models]` ceilings of IAM, the route set of one owner scope encodes to about 35 MB. An
  organization with a larger answer gets the log kind `unavailable` (SMA-1014 tracks an org-wide
  bound).
- At boot, the gateway always resolves its dependency hosts (IAM, Redis, NATS) for the address
  rules of the model clients. It tries each name 3 times, then the boot fails. A deployment whose
  DNS is late at start restarts until the names resolve.

### Added

- `[[models.private_target]]`: the private address ranges that one organization may reach with a
  model `base_url`. A model `base_url` must be `https`, or `http` to such a range only.
- The error codes `model-scope-invalid` (403), `model-not-configured` (404),
  `model-protocol-mismatch` (400), `model-credential-disabled` (403),
  `model-credential-unavailable` (503) and `model-registry-unavailable` (503).
- The metrics `gateway_model_route_lookups_total{outcome}` (`hit`, `not_configured`, `disabled`,
  `protocol_mismatch`, `registry_unavailable`) and
  `gateway_model_credential_open_failures_total{reason}` (`unknown_key_id`, `aad_mismatch`,
  `format`, `internal`).
- Tool policies and the decision log see the org model name. The decision context also records
  `vendor_model`, the model credential id and its generation.

## [0.5.0] - 2026-12-19

### Added

- The new key `iam.call_timeout_ms` (default 2000, range 100 to 30000) limits each
  authentication and authorization call to IAM. A call that exceeds it gives a `503` with the code
  `iam-unavailable`. Before, an IAM that accepted the connection and then did not answer held each
  request with no limit. The audited check of the decision export gets 2 s more, because IAM waits
  up to 2 s for its audit write after the decision. The policy fetches use
  `tool_policy.load_timeout_ms`. They take only the TCP connect limit and the TLS handshake limit
  from this key. One request can make more than one IAM call in sequence, so the total wait can be
  more than one limit. A config with no such key still loads.
- Tool-call interception logs a warn event `tool interception: an upstream record broke a rule`
  for each rule that fires. The fields are `rule`, `class` and `record`. The event holds no
  record content. At most 256 events are logged for one stream. See
  `docs/ops/RUNBOOK-tool-policies.md` section 13 (SMA-762).
- The MCP gateway (SMA-756, #614). The gateway forwards MCP streamable HTTP traffic between a client
  and the MCP servers that an organization registers in IAM. The routes are `POST`, `GET` and
  `DELETE` on `/mcp/{label}`, and `GET /mcp/{label}/tools` for the tool export. The gateway applies
  the tool policy of the tenant to `tools/list`, `tools/call` and the results. It refuses private,
  loopback and link-local server addresses, and it follows no redirect. The MCP routes are off by
  default. The new table `[mcp]` turns them on with `enabled = true`. This needs
  `[tool_policy] enabled = true` with `source = { kind = "iam" }`, or the gateway does not start. The
  gateway resolves its own dependency hosts at boot, and a host that does not resolve stops the
  boot. A caller needs the IAM action `InvokeMcpTool` (role `mcp_user`). The export needs
  `ManageToolCatalog`. The new errors are `mcp-server-not-found` (404), `mcp-registry-unavailable`
  (503), `mcp-upstream-unavailable` (502), `mcp-upstream-unauthorized` (502) and
  `mcp-protocol-unsupported` (400). There are six new `gateway_mcp_*` metrics and two alerts. See
  `docs/ops/RUNBOOK-tool-policies.md` section 14.
- The tool policy of the gateway now receives `context.request.key`. It is the ID of the API key,
  or an empty string for an OIDC caller. A tenant policy and the tool grants of IAM 0.7.0 can read
  it. Roll out this gateway before a tenant writes a policy that reads the key. A gateway without
  this change does not send the key, and such a policy then errors. An errored `forbid` denies the
  call (SMA-926, #610; SMA-917, #656).
- The kernel now filters the tool grant rules of IAM (`@id` starts with `grant/`) for each scope
  and key. A decision with 200 grant rules took about 1.3 ms at p99 on the test machine. The
  decision does not change.
  The cache holds at most 4096 pairs of scope and key for each compiled set (SMA-917, #656).
- The route `POST /v1/agent-tool-calls/screen`. The agent host sends one tool call, and the
  gateway runs the detectors and the judge for the organization of the key. Only an API key with
  the IAM action `ScreenToolCalls` (role `agent_host`) can use it. `GET` on the same path answers
  204 after the same checks. The route is always on. The new optional table `[agent_screen]` has the
  key `judge_failure_severity` (default `medium`). The judge tokens of a screen are charged to the
  organization budget, and a screen takes no request slot (SMA-793, #580).
- The route `GET /v1/decisions/agent` exports the agent decision records of the own organization as
  JSON lines. It is on when `[decision_log.export]` is present. The query keys are `since`,
  `until`, `principal` and `agent`. The agent host writes the records to
  `gateway.decision.<org>.agent`. The export reads them with the same NATS identity as
  `GET /v1/decisions/trace` (SMA-793, #580). A record can now have the basis `approval` with the
  PRN of the approver (#647).
- The gateway logs the TLS provider and the key-exchange groups once at boot (SMA-912, #606).

### Changed

- Tool-call interception no longer removes an OpenAI chat record that holds tool data without a
  notice. Before, a malformed record that held a `tool_calls` or `function_call` key was removed
  when nothing was held, and the client got no call and no notice. Now such a record fails the
  stream. With `on_failure = "block"` the client gets the `(malformed)` notice. With
  `on_failure = "allow"` the record that fails the stream (malformed or deviating) now reaches the
  client as received, after the switch comment `: paigasus-interception pass-through`. Before, it
  was removed, which could change the arguments of a call. An oversized record is still removed.
  The `records_dropped` counter counts the same records as before (SMA-762).
- The same rule now applies to the Anthropic Messages stream. Before, a malformed record that
  held a `tool_use` block or an `input_json_delta` was removed when nothing was held, with no
  notice. Now it fails the stream. With `on_failure = "block"` the client gets the `(malformed)`
  notice in a text block. With `on_failure = "allow"` the record reaches the client as received,
  after the switch comment (SMA-762). A malformed `input_json_delta` of an open server-tool block
  (for example `server_tool_use`) is not client tool data. When the gateway can parse the record
  strictly, it does not make a notice block, so the next block of the provider (for example
  `web_search_tool_result`) keeps its index and reaches the client (SMA-762). An ambiguous record
  does not get this exception: a duplicate key at any level (also an escaped key that decodes to a
  client `tool_use` sign) or a case-folded key. A server-tool delta that is not valid JSON does not
  get it either. This is a known limit. Under `on_failure = "block"`, that record makes a notice
  block at the next index, and the gateway rejects the next provider block. Under
  `on_failure = "allow"`, the record reaches the client and the stream switches to pass-through
  (SMA-762).
- The same rule now applies to the OpenAI Responses stream. Before, a malformed record that held
  a client-run call item (for example a `function_call`) or its arguments was removed when nothing
  was held, with no notice. Now it fails the stream. With `on_failure = "block"` the client gets
  the `(malformed)` notice in a message item, before `response.completed`. With
  `on_failure = "allow"` the record reaches the client as received, after the switch comment
  (SMA-762). The upstream `response.completed` may leave out the index of the notice item. The
  gateway then inserts the notice item into `output` at that index. Before, it rejected that
  terminal event, and the client got no `response.completed`. The notice item also gets its
  `response.output_item.done` before a later item starts (SMA-762).
- A deviating record that holds tool data now also gives the notice, in all three stream
  formats. Before, such a record was removed with no notice when no hold was open. Examples are a
  call id over 1024 bytes, a call in choice 1 of an `n = 2` stream, and one Ollama record that
  holds a whole call with incomplete arguments. With `on_failure = "block"` the client now gets
  the `(malformed)` notice, which names the call `unknown`. With `on_failure = "allow"` this is
  a change too. Before, the record was removed. Now it reaches the client as received, after the
  switch comment (SMA-762).
- A `tool_calls` or `function_call` key does not count as tool data when its value is `null`, an
  empty array or an empty object. vLLM sends `"tool_calls":null` in every text delta. A text
  record of that kind that fails for another reason is dropped as before. It gives no notice and
  no blocked call (SMA-762).
- `/readyz` now calls the IAM gRPC health check `grpc.health.v1.Health/Check`. Before, it sent a
  sentinel `IntrospectApiKey`. Only `SERVING` gives `200`. `NOT_SERVING` and every error give `503`
  with `{"status":"not_ready","dependency":"iam"}`. This includes `Unauthenticated`,
  `PermissionDenied` and a DPoP quota refusal, which gave `200` before. The call uses
  `iam.call_timeout_ms`. The gateway logs one line for each change of the result. IAM 0.7.0 sets
  `NOT_SERVING` while its database is down, so every gateway replica leaves readiness. An older
  IAM answers `SERVING` with a database that is down. The check follows the one IAM replica that
  the connection uses. A proxy in front of IAM must pass the `grpc.health.v1.Health` service
  (SMA-937, #645).
- The metric `gateway_tool_policy_decisions_total` and the decision record now give the real
  `basis` for a tool result that the request side replaces or blocks. The value can be `policy`,
  `errored_forbid` or `unavailable`. Before, the metric always gave `policy` (SMA-793, #596).
- The gateway now uses the `aws-lc-rs` TLS provider in place of `ring`. A TLS peer that supports
  it negotiates the post-quantum group `X25519MLKEM768`. Other peers use a classical group. The
  first ClientHello grows from about 293 to about 1458 bytes. A middlebox that drops a large
  ClientHello breaks the connection to IAM, to the upstream, to Redis or to NATS (SMA-912, #606).
- The warn line `chat request scope names no organization` is now limited to one line for each
  endpoint in 10 s. It has the new field `suppressed`. The counter
  `gateway_limit_unscoped_requests_total` still counts every request. A new alert,
  `GatewayLimitUnscopedRequests`, fires when the counter increases (SMA-729, #600; #616).
- The default of `tool_policy.detectors.max_scan_bytes` is now the largest request cap of the routes
  in use. With `[mcp] enabled = true`, this includes `mcp.max_request_bytes` (SMA-756, #614).

### Fixed

- The IAM channel now sends an HTTP/2 keep-alive PING after 10 s without traffic. It closes the
  connection when no answer comes within 5 s, and the next call opens a new connection. Before,
  a silent connection loss made every call wait for the call limit until TCP gave up. The idle
  PING is on because the call limit drops the stream before a PING is due. There is no config key.
  A proxy between the gateway and IAM must allow one PING in 10 s. The policy fetches share the
  channel and gain the same recovery.
- The metric `gateway_iam_calls_total` now uses `result="unavailable"` for the codes `Cancelled` and
  `Unknown`. A call gets one of them when the peer closes the connection during the call.
  The alert `GatewayIamDependencyUnavailable` reads only this label. Before, such a call counted as
  `error` and did not raise the alert.
- A tool-history result that the gateway observes on the MCP path is now written after its call
  event. Before, a failed reservation could lose the result (#616).

## [0.4.0] - 2026-12-04

### Added

- Three routes for the Anthropic Messages API: `POST /v1/messages`, `POST /v1/messages/count_tokens`
  and `GET /v1/models`. They forward to Anthropic with the key of the operator. All three
  routes use the same authentication and limit admission as the OpenAI routes. Only
  `POST /v1/messages` applies the tool-call policy and the budget charge. `count_tokens` and
  `models` are pass-through routes. They charge zero tokens. Two new tables
  turn them on: `[upstream.anthropic]` and `[messages]`. With `[messages] enabled = false`, the
  default, the routes answer 404. See `docs/ops/RUNBOOK-anthropic-messages.md` (SMA-750).
- The signed webhook detector. An operator registers up to 8 providers in
  `[[tool_policy.detectors.webhook]]`. The gateway sends each tool call to the providers that the
  tenant opted in to, with an HMAC signature, and checks the signature of the answer. A failure of
  a provider gives a `detector_error` finding for that call. The new counter
  `gateway_tool_policy_webhook_failures_total{provider, reason}` counts the failures. A tenant
  opts in with the new `webhooks` setting of IAM. See `docs/ops/RUNBOOK-tool-policies.md` section
  11 and `docs/tool-policies/webhook-protocol.md` (SMA-856).
- Rollout note: add a provider to every gateway pod before a tenant opts in. Roll out the new IAM
  before the new gateway. An older IAM ignores the `webhooks` setting and gives every tenant an
  empty list. Then no provider runs, and no finding shows it (SMA-856).
- The judge model. An operator configures one OpenAI-compatible model in
  `[tool_policy.detectors.judge]`. The pipeline sends a tool call to the judge when its highest
  earlier severity is in `[min_severity, max_severity]` (default `low` to `medium`), or when its
  tool is in `always_tools`. A block verdict gives the finding `judge_block` (detector `judge`,
  severity `high`, version `p1`). A failure gives `detector_error` with detector `judge`, the
  configured `failure_severity` (default `high`) and the failure as its version. A bounded cache
  keeps the verdicts. The tokens are charged to the tenant budget by default (`billing =
  "tenant"`), also in mode `log_only`. No default model ships: no tested chat model passed the
  benchmark rule (`docs/evals/2026-11-29-sma-857-judge-bench.md`). See
  `docs/ops/RUNBOOK-tool-policies.md` section 12 (SMA-857).
- `judge.max_argument_bytes` (default 65536, 1024 to 1048576) bounds the call arguments that go
  to the judge. The gateway does not cut the arguments. A call with larger arguments sends no
  request and gets `detector_error` version `too_large` at the `failure_severity` (SMA-857).
- The judge opt-in. A tenant opts in with the new IAM setting `judge` (gRPC
  `PutToolPolicySettingsRequest.judge`, REST `judge`). With the file policy source, an
  `[[tool_policy.org]]` entry sets `judge = true`. The flag is part of the version token of the
  policy cache (SMA-857).
- New metrics: `gateway_tool_policy_judge_calls_total{outcome}` (15 fixed outcomes) and
  `gateway_tool_policy_judge_tokens_total{billing}`. `gateway_tokens_charged_total` gets the new
  `source="judge"`. `gateway_tool_policy_detector_seconds{stage="judge"}` measures the judge
  stage. With a judge, `gateway_tool_policy_findings_total` primes four more judge triples
  (SMA-857).
- A new alert, `GatewayJudgeFailing`: the judge failure outcomes are more than 20 % of the judge
  calls for 10 minutes (SMA-857).
- The counter `gateway_cache_tokens_total{route, kind}`. It counts the cached input tokens that the
  upstream reported. The kind is `read` or `write`, and the OpenAI routes report only `read`. The
  gateway counts them only with a `[limits]` table.
- The holds that queue behind a decision are now decided together in one batch, in completion
  order. A hold waits for at most one decision before its own decision starts. A hold that a
  timeout ruled on during the batch is skipped (SMA-857).
- Rollout note: roll out the new IAM and the new gateway to every gateway pod before a tenant
  opts in to the judge. An old gateway reads no `judge` field, so it ignores the opt-in and gives
  no `not_configured` finding. A rollback of
  migration m0018 drops every judge opt-in, and no finding shows it (SMA-857).
- The key `max_response_bytes` (default 33554432, env `GATEWAY_MAX_RESPONSE_BYTES`, minimum 1). It
  caps the non-stream upstream read of chat, with tool interception on or off. Responses and messages use their own `max_held_bytes`.
- The error code `upstream-response-too-large`: a 502 of type `api_error`. It is not retryable, and
  the answer has `x-should-retry: false` (SMA-759).
- A new table, `[tool_history]`, keeps the history of tool calls for each session. A tool policy can
  then use history conditions (`count_within`, `sum_within`, `formerly`). It is off unless the table
  exists. `backend` is `memory` (one replica, default) or `redis` (shared across replicas). With
  `redis`, set `GATEWAY_TOOL_HISTORY__REDIS_URL`. `deadline` limits one store call and must be
  shorter than `tool_interception.decide_timeout_secs`. The gateway also links the requests of one
  session. The history body is in the sorted-set member, to meet the p99 limit. IAM must set
  `[tool_policies] history_conditions = true` before a tenant saves a history rule
  (SMA-753, SMA-867).
- Tool-call detectors with a finding and a severity. The table `[tool_policy.detectors]` is
  optional and has the keys `enabled`, `timeout_ms` and `max_scan_bytes`. The built-in detectors
  run on each tool call, and a policy can read their findings (SMA-855).
- A new route, `GET /v1/decisions/trace`, lets a tenant export the tool decision trace of its own
  organization. It is on when the table `[decision_log.export]` is present, and the gateway then
  advertises the capability `gateway.decision.trace`. The settings are `url`, `creds_file`,
  `ca_file`, `max_events` (1 to 64000), `max_range_days` (1 to 30), `max_concurrent` (1 to 64) and
  `timeout_secs` (1 to 3600). The route takes a Bearer credential only. `HEAD` is 405. The gateway
  asks IAM through `AuthorizeAudited` first. It needs the NATS identity `gateway-decision-exporter`.
  `max_concurrent` has a maximum of 32 consumers of the NATS budget (SMA-802).
- The decision log writes a relaxed replay schema for the decision trace, and the export command
  reads it (SMA-815).
- The decision log keeps a generation record. The gateway detects a Redis reset and a restore of the
  decision log with it (SMA-821).

### Changed

- `[tool_policy.detectors] timeout_ms` now bounds only the built-in and webhook stages. The judge
  has its own budget, `judge.timeout_ms` (default 1250). With `[tool_policy] enabled = true`, the
  boot checks `2 × (detectors.timeout_ms + judge.timeout_ms) + history_ms + 250 <=
  decide_timeout_secs × 1000` (SMA-857).
- **Breaking for a webhook configuration:** `judge_block` is now a reserved finding kind. A
  webhook provider that returns `judge_block` now gets a `check` failure for that call, and a
  webhook that declares `judge_block` in `kinds` fails at boot (SMA-857 D13).
- The gateway now caps the non-stream upstream body. A body over the cap gives a 502
  `upstream-response-too-large`. Three deployments change with no config change (SMA-759):
  1. Chat with interception off: an answer over 32 MiB changes from 200 to 502.
  2. Responses and messages with interception off: an answer over `max_held_bytes` changes from
     200 to 502.
  3. Interception on with `on_failure = "allow"`: a 2xx over the cap changes from a forwarded 200
     to a 502.
  With interception on and `on_failure = "block"`, a 2xx over the cap is a 502
  `tool-interception-malformed-response`.
- The gateway charges a 2xx body over the cap an estimate of the completion tokens. It computes the
  estimate from the bytes read, about bytes / 4. It charges the cap when the `Content-Length` check
  refused the body. A non-2xx body over the cap is not charged (SMA-759).
- Rollback: raise the key of the route. For chat, raise `max_response_bytes`. It has no effect on
  streams. For responses and messages, raise `max_held_bytes`. It also raises the stream hold limit
  (SMA-759). For chat with interception on and `on_failure = "block"`, a body over
  `[tool_interception].max_held_bytes` is still refused through the interception check. So raising
  `max_response_bytes` alone does not change that. With `on_failure = "allow"`, the gateway
  forwards that body without a rewrite, so raising `max_response_bytes` restores the forward.
- The OpenAI upstream client no longer follows redirects. An upstream 3xx answer now gives a 502
  `UpstreamUnavailable` (SMA-750).
- `gateway_tool_policy_overhead_seconds` no longer includes the wait time of the late stages (the
  webhook providers and the judge). `gateway_tool_policy_detector_seconds{stage="webhook"}`
  measures the webhook time (SMA-856).

### Fixed

- The gateway keeps tool arguments and raw content out of its `Debug` output (SMA-760).
- The gateway reads the host of the IAM address from the URI authority. The check for a loopback
  address no longer reads a loopback address from the path or from the user information of the
  address (SMA-787).

## [0.3.0] - 2026-11-20

### Added

- A new setting, `[dpop] enabled` (`GATEWAY_DPOP__ENABLED`), turns on the DPoP scheme on the
  protected routes. It is off by default. With it on, a client sends `Authorization: DPoP <token>`
  and one `DPoP` proof header. The gateway skips the API-key leg. It sends the proof, the method
  and the path to IAM, and sends the same token and proof on the self-query. Turn DPoP on in IAM
  first (SMA-700).
- With DPoP on, every 401 carries one `WWW-Authenticate: DPoP` line. A bad proof is 401
  `invalid-dpop-proof`. The DPoP quota of IAM is 429 `rate-limited` with `Retry-After`. The
  metric `gateway_iam_calls_total` gets the result label `denied`, not `unavailable`. With DPoP
  off, no response changes (SMA-700).

- A new table, `[limits]`, sets a rate limit and a token budget for `POST /v1/chat/completions`. It
  is off unless the table exists. The settings are `principal_requests_per_minute`,
  `org_requests_per_minute`, `tokens_per_period` and `budget_period` (`daily`, `weekly` or
  `monthly`). The `[[limits.org]]` entries set a limit or `exempt = true` for one organization.
  `backend` is `memory` (default) or `redis`. With `redis`, set `GATEWAY_LIMITS__REDIS_URL`. If
  Redis is unavailable after boot, the gateway admits requests with no limit and logs it. A
  refusal is 429 `rate-limited` (with `Retry-After`) or 429 `budget-exhausted` (SMA-677).
- A new table, `[tool_interception]`, holds each tool call of a chat completion until its
  arguments are complete. The gateway asks the decider and replaces a blocked call with an
  assistant notice. It is off by default. A decision is an SSE comment `: paigasus-decision` or,
  for a non-stream answer, the header `paigasus-tool-decisions`. With `on_failure = "block"`, a
  non-stream answer that the gateway cannot check is 502 `tool-interception-malformed-response`
  (SMA-749).
- A new route, `POST /v1/responses`, serves the OpenAI Responses API with the same tool call
  interception. It is off by default (`[responses] enabled = false`), and the route answers 404
  then. With interception on, a request for server-side state is 400
  `responses-stateful-not-supported` (SMA-769).
- A new table, `[tool_policy]`, makes Cedar `InvokeTool` decisions. It is off by default and needs
  `[tool_interception]`. The mode of an organization is `off`, `log_only` or `enforce`.
  `on_policy_unavailable` is `open` or `closed`, and it has no default. The platform floor is
  always enforced. The policies come from a directory (`source.kind = "file"`) or from IAM
  (`source.kind = "iam"`). With `iam`, the gateway needs `iam.service_credential_file`, reads the
  mode and the fail mode of each organization from IAM, and refuses `[[tool_policy.org]]` entries.
  An optional `[tool_policy.nats]` table receives policy invalidation events (SMA-752, SMA-775).
- A blocked `computer_call_output` in `enforce` mode refuses the request with 400
  `tool-result-unreplaceable` (SMA-776).
- A new table, `[decision_log]`, records each tool policy decision in a Redis stream. A relay
  publishes the records to the NATS JetStream stream `GATEWAY_DECISIONS`. It is off by default. It
  needs `[tool_policy]`, `redis_url`, `digest_key`, `digest_key_id` and `[decision_log.nats]`. A
  Redis or NATS outage at boot does not stop the gateway. The release also adds a trace export
  command, metrics and alerts for the log (SMA-755).

### Changed

- The HTTP client of the gateway uses `reqwest` 0.13 with the operating-system trust store. The
  image no longer has a compiled-in Mozilla root list. On Linux, an empty system store with no
  `extra_ca_bundle_path` is a client build error (SMA-809).
- The gateway refuses to boot when `tool_policy.nats.ca_file` is set and the URL is plain
  `nats://`. `async-nats` 0.53 makes a root certificate imply TLS (SMA-809).

### Fixed

- The gateway charges the last SSE record of a stream that ends without a blank line. Before this
  fix, the token budget missed that usage (SMA-730).
- A blocked `shell_call_output` now becomes one schema-valid chunk, with the notice in `stderr`
  and exit code 1. The upstream accepts it (SMA-776).

## [0.2.0] - 2026-10-01

### Added

- The gateway chat surface accepts an OIDC access token from an interactive user, not only an
  API key. IAM authorizes `InvokeModel` against the user's own token and an organization scope.
  The `org_admin` role does not carry `InvokeModel`: a person needs a `gateway_user` grant to
  call the chat surface (SMA-635).
- A new request header, `paigasus-org`, names the organization for an OIDC caller. The header is
  optional when the caller reaches exactly one organization through its memberships and role
  grants: the gateway then infers that organization. The gateway ignores the header for an API
  key: an API key's scope comes from the key itself. The gateway logs one warning for each
  request that carries the header with an API key (SMA-635).
- The gateway returns two new error responses. It returns `invalid-org-header` (400) when
  `paigasus-org` is not exactly one organization UUID in the 36-character form. It returns
  `org-required` (400) when the caller sends no header and reaches zero or more than one
  organization. Both name the header `paigasus-org` in the response `param` field (SMA-635).

### Changed

- The `invalid-api-key` error message reads "Invalid credential." instead of "Invalid API key."
  The error code stays `invalid-api-key`. The message changed because this error now also covers
  a rejected user bearer, not only a rejected API key (SMA-635).

## [0.1.0] - 2026-09-20

### Added

- The first released container image: `ghcr.io/smk1085/paigasus-gateway` and
  `docker.io/smaschek/paigasus-gateway` (SMA-658).
