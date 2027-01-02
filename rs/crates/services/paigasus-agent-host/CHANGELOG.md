# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. release-plz does not process this crate, because its Cargo
manifest sets `publish = false`.

## [0.14.0] - 2027-01-02

### Added

- The framework of an external agent (SMA-1050, #862). The agent host stores the detected value with its evidence and a
  short history, and a value that an admin declares. The declared value is the shown one. Both are for display only.
- The gRPC call `SetDeclaredFramework` and the REST route `PUT /v1/external-agents/{agent}/declared-framework` (#862). They
  need the right `ManageExternalAgents`.
- The work for the detection of the gateway (SMA-1052, #866). An agent is due after its registration, after a change of its
  URL, and one time in the new setting `external_agents.detection_period_secs` (default 86400, range 3600 to 604800).
- The change feed of the external agent routes (SMA-1175, #857): the gRPC call `ListAgentRouteChanges`, and with `[nats]`
  the event `agents.route.changed` after each change. A lost event stops no write.
- The metric `agent_host_agent_route_events_total` (#857), and the new kind `framework` of
  `agent_host_agent_observation_reports_total` (#862).

### Fixed

- The egress proxy did not start when `EGRESS_PROXY_VAULT__PRIMARY_KEY_ID` had only digits (#859).

### Upgrade notes

- **This version has three migrations:** `m0019_create_agent_route_feed`, `m0020_add_agent_framework` and
  `m0021_add_agent_detection_work`. Version 0.13.0 does not start after them. Make a backup of the database first.
- From a version before 0.13.0, stop all old pods first.
- If you set `external_agents.claim_secs`, use 53 or more. A lower value can end the claim of a detection too early.
- The egress-proxy sidecar of this version waits for m0021. Update the agent host first, or both together.
- Replace all replicas before you update the gateway, before an admin declares a framework and before an admin changes the
  URL of an external agent.
- With `[nats]`, the identity of the agent host needs the grant to publish `agents.route.changed`. Without it, only the event
  is missing. See `docs/ops/RUNBOOK-nats.md`, section 12.
- After a restore or a failover of the database, set a new epoch. See `docs/ops/RUNBOOK-external-agents.md`, "After a restore
  or a failover of the agent host database".
- For a rollback to 0.13.0, stop the host and the sidecar, and run the SQL blocks of the README in this order: m0021, m0020,
  m0019. **The blocks delete the declared frameworks and the detection results.** Also remove
  `external_agents.detection_period_secs` and `AGENT_HOST_EXTERNAL_AGENTS__DETECTION_PERIOD_SECS` when they are set.
  Version 0.13.0 refuses them.

## [0.13.0] - 2027-01-01

Part 1 of the health probe of the external agents (SMA-1047). **No gateway calls the new RPCs yet**, so the status of each
external agent stays "not checked".

### Added

- The gRPC calls `ClaimAgentProbes` and `ReportAgentObservations` (SMA-1047, #846). A gateway gets the due agents with the
  first one and reports the results with the second one. Each call needs the action `ReportAgentObservations` at Root, which
  the role `agent_gateway` holds.
- The observation of an external agent has the new fields `credential_result` and `credential_checked_at` (gRPC:
  `credential_check_time`).
- The settings `external_agents.health_period_secs` and `external_agents.claim_secs`, each with the default 60.
- The metrics `agent_host_agent_observation_reports_total` and `agent_host_agent_probe_lag_seconds`.

### Changed

- An archive of an external agent stops its health probes. A new URL, a new credential or a removed credential sets the
  credential result to "not known".

### Upgrade notes

- **Migration `m0018_add_agent_probe_work`** adds five columns and one index to `agent_observation`. Version 0.12.0 does
  not start after it.
- The egress-proxy sidecar of this version waits for m0018. Update the agent host first.
- For a rollback, stop the host and the sidecar, and run the SQL block of m0018 in the README. It deletes the credential
  results and the probe schedule. It deletes no value of an admin.
- Before a rollback, also remove the two new settings when you set them. Version 0.12.0 refuses them.

## [0.12.0] - 2026-12-31

Before this version, deploy IAM 0.14.0 or later. It knows the action `ResealAgentCredentials`. With an older IAM, only
the two reseal calls fail.

### Added

- One stored bearer credential for each external agent (SMA-1045, #800). The host seals it to the public key of the
  gateway and stores only the sealed value. It cannot open it, and no answer shows it. `credential_set` of an agent
  shows only if there is one. Set, replace and remove it with `PUT` and `DELETE` on
  `/v1/external-agents/{agent}/credential`, at the registration, or over gRPC. See the README, "The credential of an
  external agent".
- The setting `external_agents.recipient_public_key_file`, the absolute path of the public key of the gateway (32
  bytes). **There is no default, and the host then refuses each new credential.** The chart value is
  `agentHost.externalAgents.recipientPublicKeySecret`.
- The capability `agents.external.credential` (22). The host reports it when `grpc_addr` and the new setting are set.
- The gRPC calls `ListExternalAgentCredentialsToReseal` and `ResealExternalAgentCredential` for a rotation of the
  gateway key. They need the action `ResealAgentCredentials` at Root.
- The error reasons `agent-credential-decision-required`, `agent-credential-not-configured`,
  `agent-credential-sealing-failed` and `agent-credential-changed`.

### Changed

- `ListAgentRoutes` leaves out an agent with a credential when the gateway does not say that it can use the
  credential. Gateway 0.12.0 and earlier do not say it, so they answer 404 for such an agent. The metric
  `agent_host_agent_routes_skipped_total` counts it.
- A change of the URL of an agent with a credential needs a decision: a new credential, or no credential. An archive
  removes the credential.
- Dependency updates, with tokio 1.55.1 and lettre 0.11.27 (#812).

### Upgrade notes

- **There is a migration, m0017.** It adds two columns to `agent_external`. Each existing external agent has no
  credential. The new version of the egress sidecar waits for this migration. **An older agent host does not start on
  a database with this migration.**
- Set the first credential only after three steps: replace all replicas of the agent host, deploy gateway 0.13.0 on
  all replicas, and then set the public key. An older replica gives the route without the credential, so the gateway
  calls the agent without it. See `docs/ops/RUNBOOK-agent-host.md`, "The credentials of external agents".
- A rollback to 0.11.1 needs the SQL block of the README, section "Rollback", `#### m0017`. **The block deletes each
  stored credential.** First remove the new setting: 0.11.1 does not start with it, and the chart refuses the value
  with an image tag up to 0.11.1.

## [0.11.1] - 2026-12-30

### Fixed

- A model stream that starts with a UTF-8 byte order mark does not stop a worker task (RUSTSEC-2026-0733, SMA-1115,
  #779). The new Helikon releases guard the parser: `paigasus-helikon` 0.15.0, the Anthropic provider 0.5.17 and the
  OpenAI provider 0.6.19.

### Changed

These changes come with the new Helikon releases.

- The deny rules for shell commands also read the commands inside substitutions, for example `echo $(sudo id)`. An agent
  without an approval handler can get more denials.
- Responses API: a tool call whose item ends with the status `incomplete` or `in_progress` does not run, and the run
  fails with `ToolCallsNotRun`. Before this version, a cut call could run with partial arguments. Look for a WARN line
  with the log target `paigasus::openai::responses`.
- Chat Completions API: a turn is complete when the body is cut after a complete turn.

### Upgrade notes

- There is no migration and no new configuration. A rollback to 0.11.0 is possible, and the fault of the byte order mark
  then comes back.

## [0.11.0] - 2026-12-29

Before this version, deploy IAM 0.13.0. It knows the actions `ManageExternalAgents` and `ReadAgentRoutes`.
With an older IAM, the API of the external agents answers 503. The other APIs do not change.

### Added

- The registry of external agents (SMA-1039, #759): `ExternalAgentService`, the REST routes below
  `/v1/external-agents` and a change record. An external agent runs on a different server. The host
  does not run it and does not call its address. See the README, "External agents".
- `AgentRouteService.ListAgentRoutes` for the gateway. It returns the enabled external agents of an
  organization.
- The capability `agents.external` (19). The host reports it when `grpc_addr` is set.
- The setting `external_agents.max_per_org` (default 50, range 1 to 500).
- TLS for the gRPC port (SMA-1064, #758). The new section `[grpc_tls]` has the keys `cert_path` and `key_path`.
  With it, the gRPC port serves only TLS 1.3. Without it, the port stays plain text. The host reads the files
  again every 60 s. A certificate that the host cannot use stops the start. **All clients must change together
  with this setting.** Private CAs need gateway-console 0.9.0 and agents-console 0.10.0. See
  `docs/ops/RUNBOOK-chart.md` section 14.
- The metrics `agent_host_grpc_tls_certificate_expiry_timestamp_seconds`,
  `agent_host_grpc_tls_reload_failures_total` and `agent_host_grpc_tls_handshake_failures_total`, only with
  `[grpc_tls]`. The metric `agent_host_agent_routes_skipped_total`.
- The warning `unknown configuration key` at the start, for each top-level key that the host does not read
  (SMA-1064, #763). A misspelt `[grpc_tls]` gives a plain-text port and this warning.

### Changed

- The name of an agent and the label of an external agent share one name space. `CreateAgent` and
  `UpdateAgent` answer `agent-name-taken` when an active external agent has the name. The text says it.

### Upgrade notes

- **There is a migration, m0016.** It adds a column to `agent` and to `inbox` and three tables. Hosted
  agents keep each value. The new version of the egress sidecar waits for this migration.
- Stop the old pods before the new pod applies m0016, or use the `Recreate` strategy (the chart does).
  A write of an old pod can deadlock with the migration. The README, `#### m0016`, gives the details.
- Replace all replicas before you register the first external agent. An old replica shows an external
  agent as an agent with no model.
- A rollback to 0.10.1 needs the SQL block of the README, section "Rollback", `#### m0016`. The block
  deletes the external agents and their change record.

## [0.10.1] - 2026-12-27

### Fixed

- **Behaviour change.** A model that sends no data before `gateway.read_timeout_ms` ends now pauses only
  its own runs (#734). The agents on the other models continue. Before this version, 3 such faults in a
  row paused all agents of the host. The number of faults and the length of the pause do not change.

### Upgrade notes

- The error text of this fault now starts with `the model gave no output before the read timeout ended: `.
  Change your log searches if they use the start of the old text.
- Watch the metric `agent_host_worker_models_paused` and the alert `AgentHostModelRunsPaused` for this fault.
- If the gateway hangs, the models pause one at a time.
- Keep `stream_idle_timeout_secs` of the gateway (default 300) larger than the read timeout of the host. If
  it is smaller, the gateway ends the call first, and that fault still pauses all agents. See section 13.5
  of `docs/ops/RUNBOOK-model-credentials.md`.
- There is no migration and no new configuration. A rollback to 0.10.0 is safe.

## [0.10.0] - 2026-12-27

Before this version, deploy gateway 0.8.0 with `[responses] enabled = true`.

### Added

- An agent can use a model that supports only the Responses API (SMA-1033, #729). The host calls the
  gateway on `/v1/responses`. All other models stay on their route.
- Each request on this route has `store: false`. The host sends the encrypted reasoning items back only to
  the same provider name and model name.

### Changed

- **Behaviour change.** `CreateAgent` and `UpdateAgent` accept such a model. They do not answer
  `model-api-unsupported` any more.
- The host uses Helikon 0.14.9. Its guards of the tool `Bash` read more shell forms, so they deny a few
  more commands. Some of these commands are harmless.

### Upgrade notes

- **Agents that waited start after the upgrade.** 0.9.0 did not serve a model with `api_support`
  `RESPONSES`. If you used that value to stop agents, stop them in another way before the upgrade. See
  section 13.2 of `docs/ops/RUNBOOK-model-credentials.md`.
- A reasoning model can send no data while it thinks. If that time is longer than
  `gateway.read_timeout_ms` (default 60000), the call fails as a host fault. After 3 such faults in a row,
  all agents of the host pause. Increase the value for a slow model.
- The output limits include the reasoning tokens. This is also true for `context.summary_max_tokens`.
- There is no migration. A rollback to 0.9.0 is safe. The agents on a Responses-only model then wait again.
- No agent of this version ran against a live vendor yet. The tests use a fake gateway.

## [0.9.0] - 2026-12-25

Deploy IAM 0.10.0 and gateway 0.8.0 before this version.

### Added

- An agent can use a model with the provider `openai` or `openai_compatible` (SMA-996, #722). The host
  calls the gateway on `/v1/chat/completions`. Anthropic models stay on `/v1/messages`.
- `CreateAgent` and `UpdateAgent` refuse a model that supports only the Responses API with
  `model-api-unsupported`.
- The gauge `agent_host_worker_models_paused`, and the alert `AgentHostModelRunsPaused` in the chart
  (#723).

### Changed

- **Behaviour change.** A gateway answer 403 or 404 pauses only the runs of that model (#722). A quota or
  budget refusal does the same, and it no longer uses the attempts of the event (#723). All other host
  faults still pause the host.
- The optional arguments of the tools `memory`, `send_message` and `schedule_follow_up` accept `null`.
  The tool schemas change for all providers. An agent with one of these tools gets one prompt cache miss
  for each thread after the upgrade.
- The run error of a quota refusal names the gateway budget and the vendor account limit (#726).
- The pause gauges are at most 15 seconds late after a pause ends (#723).
- The host ignores `OPENAI_ORG_ID` and `OPENAI_PROJECT_ID`, so their values do not reach the gateway. It
  removes `OPENAI_ADMIN_KEY` from its environment at the start (#723).

### Upgrade notes

- A rollback to 0.8.0 is safe for agents with an Anthropic model. An agent with an OpenAI-family model
  then fails its runs until you change the model.
- The converted tool schemas are checked live with `gpt-4.1-mini` only. Other models, streamed calls and
  `openai_compatible` servers are not checked.

## [0.8.0] - 2026-12-22

### Added

- Agent timers in a run. A run gets the timer tools `schedule_follow_up`, `create_schedule`,
  `list_timers` and `cancel_timer` when the agent definition lists them. The tools come as a set:
  a definition that lists `schedule_follow_up` or `create_schedule` must also list `list_timers`
  and `cancel_timer`. Else the registry refuses the definition with `invalid-agent-field`. The run
  commit writes the timer changes in the new step 5c, for the outcomes `completed`, `deferred`
  and `stopped`. A `failed` run writes none.
- The timer status `paused`, and the migration `m0015_add_timer_paused`. The egress sidecar waits
  for it. A manual rollback block is in the README, section "Rollback".
- The operator RPCs `ListTimers`, `PauseTimer`, `ResumeTimer` and `CancelTimer` of
  `OperatorService`. The owner and an admin can call them. An admin of a person's inbox does not
  see the fields `note` and `failure`.
- The error reason `timer-not-active` (936, 409, `FAILED_PRECONDITION`). It covers a pause, a
  resume and a cancel on a timer in a wrong status.
- The capability `agents.timers` (14). The host reports it when `grpc_addr` is set.
- The gRPC call `AgentService.GetAgentOptions` (SMA-1001). It gives the models, the tools and the
  permitted egress domains of a new agent in an organization. It needs `ManageAgents`. It gives only
  the models that `CreateAgent` accepts for that organization.
- The capability `agents.authoring` (17). The host reports it when `grpc_addr` is set.
- The counter `agent_host_timer_operator_changes_total{action,result}`.

### Changed

- A `paused` timer counts against `timers.max_active_per_inbox`, with an `active` timer. The text
  of the refusal says so. `list_timers` shows a paused timer, and its empty answer is now "There
  are no timers."
- The archive of an agent cancels its paused timers.
- The description of the counter `agent_host_timer_cancel_not_active_total` says "not live".
- **BREAKING (SMA-986):** `[[models]]` is removed. A configuration that still has `[[models]]`
  stops the boot with `[[models]] is no longer read: make the models in IAM (ModelService) and
  remove [[models]] from agent-host.toml`. The host reads the models of its gateway key from IAM
  (`ListAvailableModels`) at boot and then every 30 s. It needs `[gateway]` and `[iam]`.
  `max_output_tokens` and `context_window_tokens` come from the IAM model.
- An agent can use only a model with the provider `anthropic`. `CreateAgent` and `UpdateAgent`
  refuse another provider with `model-provider-unsupported`.
- The host sends the org model name as `model`. The gateway maps the name to the vendor model.
- Deploy IAM and the new gateway before this agent host (`docs/ops/RUNBOOK-model-credentials.md`).

### Upgrade notes

- Do not list a timer tool in an agent definition before the console with the Timers tab is
  deployed. Until then, the four operator RPCs are the only control of an agent timer.
- Run m0015 before a definition lists a timer tool. Replace all replicas before an operator pauses
  a timer. An old replica ignores a `paused` row, and its archive does not cancel it.

## [0.7.0] - 2026-12-21

### Added

- `GetOperatedInbox` sets the new field `caller_can_approve`. It is true only when the caller owns
  the inbox and the OIDC token comes from a client in `approvals.approver_clients`. It is false for
  an admin, also of a service-account inbox, and on a host with no `[approvals]`. The agents console
  uses it to show the link to the approvals only to a caller who can decide.

### Changed

- `ListOperatedInboxes` with `needs_attention` no longer lists an inbox of an archived agent. No
  worker reads the events of such an agent, so its dead events and open approvals can not clear.
  The counts of such an inbox stay, and the list without the filter still shows it.

## [0.6.0] - 2026-12-19

The published image was built from commit ee080348. It also contains #669 and #671.

### Added

- `GET /v1/service-info` reports `agents.registry` when `grpc_addr` is set (SMA-799). The agents
  console needs this capability. `grpc_addr` needs `[iam]`, with TLS for an address that is not
  loopback.
- The operator API of the agents console (SMA-799). The gRPC service `OperatorService` lists the inboxes,
  events and runs of an organization, and it replays a dead event. The list of inboxes has a
  filter for inboxes that need attention. `ApprovalService` has the RPCs `ListPendingApprovals`
  and `DecidePendingApproval`: the approval queue and the decision of a deferred call. The
  capabilities are `agents.operations` (11) and `agents.approvals` (12). The new reasons are
  `event-not-dead` (931) and `replay-ends-approval` (932). The counter
  `agent_host_event_replays_total` counts the replays. The access rule decides who sees private
  data of an inbox. The owner sees it. An admin sees it only for the inbox of a service account.
  Another admin sees no private data. The content of an approval (the tool, the prompt and the
  arguments) is absent for every admin. The migration `m0014` adds the dead reason and the replay
  facts. See "Operator API" in the README.
- The memory RPCs of `OperatorService` (SMA-799): `ListMemoryFiles`, `GetMemoryFile`, `PutMemoryFile` and
  `DeleteMemoryFile`. Only the owner of an inbox, or an admin of a service-account inbox, reads
  and changes the content. Another admin (the role `agent_admin`) sees paths and sizes. The new
  reasons are `memory-conflict` (933), `invalid-memory-file` (934) and `memory-limit-reached`
  (935). The new capability is `agents.memory` (number 13). The host reports it when `grpc_addr`
  is set and `memory.backend` is `postgres`. The counter `agent_host_memory_edits_total` counts
  the writes. These RPCs add no migration.
- The migration `m0014_add_replay` (SMA-799, #669). It adds the columns `dead_reason`,
  `replay_count`, `replayed_at` and `replayed_by` to `inbox_event`. It adds the CHECK
  `inbox_event_dead_reason_status` and five indexes. It fills `dead_reason` for old dead events. The
  host checks the migrations at every boot, but it applies m0014 only once, in one transaction. It
  locks `inbox_event` against reads and writes until it ends. The index builds lock `run` and
  `run_event` against writes. An older binary does not start on a database that has m0014. The new
  columns are nullable or have a default, so a pod of the older binary that already runs keeps
  working. The egress sidecar of this release waits for m0014. Deploy the agent host first, or
  together with the sidecar. Stop the old pods before the new pod applies m0014. See "m0014" under
  "Rollback" in the README and "Upgrade order for migration m0014" in
  `docs/ops/RUNBOOK-agent-host.md`.
- No new required config key is in #669 or #671. The code of the config does not change.
- Deferred tool call approvals (SMA-795): the `[approvals]` section, the gRPC `ApprovalService`,
  the reply routes and the approval metrics.
- `approvals.approver_clients` (required when `[approvals]` is set), step 2a of the reply, and the
  counter `agent_host_approval_refusals_total` (SMA-954). See "The approver clients" in the README.
- The credential vault (SMA-919). The gRPC service `CredentialService` makes, reads, lists,
  updates, re-seals and deletes credentials. It needs `[iam]` and the new `[egress]` section. The
  migration `m0012_create_credential` adds the tables `credential` and `credential_token` and the
  column `agent.egress_domains`. The sidecar has no released image yet. An older binary does not
  start on a database that has m0012. See "Credentials" and "Rollback" in the README.
- The agent API field `egress_domains`, on REST and gRPC.
- The control reply of the egress sidecar has a new shape (SMA-921). A reply is `ok` with one of
  `sealed`, `registered` or `unregistered`, or `error` with a `code`. The agent host maps `ok.sealed`
  to a sealed blob. It maps another `ok` answer to `Unavailable`. It maps the new codes `capacity`,
  `refused` and `store_unavailable` to a refusal with the code text, like the existing codes.
- The IAM actions `ManageCredentials` and `ReadCredentials`.
- The Bash tool in an OS sandbox (SMA-925, #655, #657). The new section `[sandbox]` turns it on.
  It needs `[egress]`, and so `[iam]`. The sandbox is an unprivileged user namespace with a
  read-only root file system, a Landlock rule set and a seccomp filter. Only Linux builds it. The
  sandbox has no network of its own. Its only way out is a relay to the run proxy of the egress
  sidecar. Without `[sandbox]`, the host has no Bash tool, and an agent that lists `Bash` gets
  409 `sandbox-not-configured` on REST and `FAILED_PRECONDITION` on gRPC. At boot, the host
  locks and wipes `sandbox.workspace_dir` and runs a probe. A taken lock stops the boot. A failed
  probe does not: every run then gets a refused Bash tool, and the alert
  `AgentHostSandboxUnavailable` can fire. See section 7 of `docs/ops/RUNBOOK-agent-host.md`.
- The migration `m0013_create_pending_tool_call` (SMA-795). It adds the table
  `pending_tool_call`, the columns `timer.deferral_id` and `inbox_event.parked_on`, and the run
  status `deferred`. It runs at every boot. An older binary does not start on a database that has
  m0013. See "m0013: pending tool calls" in the README for the rollback steps.
- `[approvals]` needs `[iam]` and `outbox.enabled = true`. With `worker.enabled = true`, it also
  needs `timers.enabled = true` (SMA-795). Without `[approvals]`, a deferred tool call stays a
  deny.

### Changed

- A request with the header `paigasus-agent-egress` cannot make an admin write (SMA-954). The admin
  writes change agents, inboxes, credentials, delivery settings, channels and webhook secrets, or
  redrive a delivery. REST gives 403 for a method other than `GET` or `HEAD`. gRPC gives
  `PERMISSION_DENIED` for a method that is not on the read allowlist. The event route
  `POST /v1/inboxes/{inbox}/events` still accepts such a request.
- A reply from a token of another client is 403 `approval-forbidden`. IAM must be upgraded first.
- The boot refuses `egress.allow_domains` when `egress.allowed_ports` has no 443 (SMA-921, #624).
  The sidecar uses an egress domain on port 443 only, and it refuses to start in this case.
- A call to a tool name that the agent does not have no longer reaches the permission policy.
  The policy makes no decision record for it, and the model gets `unknown tool: <name>`. Before,
  the policy denied the call with the code `TOOL_NOT_AVAILABLE`. This comes from
  `paigasus-helikon-core` 0.9.4 (SMA-903, #649).

### Fixed

- One timer now bounds each IAM call (#616). Two timers of the same length could give
  `Cancelled` instead of `DeadlineExceeded`, so the error code was not stable. An IAM call that
  runs too long gives 503 `iam-unavailable`.
- The Langfuse user id and session id are now on every span of a run or a compaction that starts
  after the host knows the user. A run that ends before the model call also has them (#616).

## [0.5.0] - 2026-12-11

### Added

- Trace export over OTLP/HTTP to one or more named exporters, for example Tempo and Langfuse
  (SMA-798). Config: `[telemetry.traces]` with `exporters[]`. Each exporter has its own sampling,
  `capture_content`, headers file and `extra_ca_bundle_path`. With no exporter, the host exports
  no traces. `OTEL_*` environment variables do not change this config.
- Spans: `agent_host.run` for each run, with the Helikon `invoke_agent`, `chat` and
  `execute_tool` spans below it, and spans for the commit and the outbox write. Root spans for the
  timer fire, compaction and outbox delivery. A timer fire carries its `traceparent` to the run.
  Each run root carries `langfuse.user.id` and `langfuse.session.id`.
- The run span status comes from the run class. ERROR log events do not reach the exporters.
- The counters `agent_host_trace_spans_dropped_total{exporter,reason}` and
  `agent_host_trace_export_failures_total{exporter}`.
- Shutdown waits for the trace flush within the shutdown deadline. See section 5 of
  `docs/ops/RUNBOOK-agent-host.md`.

### Changed

- rustls uses the aws-lc-rs provider, with post-quantum key exchange (SMA-912).
- `RUST_LOG` filters only the JSON log, not the trace export.

## [0.4.0] - 2026-12-10

### Added

- The first release of the image paigasus-agent-host (SMA-911).
- The metric `agent_host_lease_lost_total` now starts at zero for every value of its `operation`
  label (12 values). The first lost lease of each kind is now visible to `increase()`.
- The event screen `injection_markers`. It is on by default. It flags an inbox event that holds an
  injection marker, and the event goes to `dead`. Config: `[screen]` with `adapter` and
  `min_severity` (default `medium`). To switch it off, set `AGENT_HOST_SCREEN__ADAPTER=allow_all`.
- The gateway model. An agent can name a `[[models]]` entry. The agent host calls Claude
  through the gateway route `POST /v1/messages`, with the `[gateway]` and `[[models]]` config sections.
- The context policy of an agent: `prompt_cache` (`off`, `5m` or `1h`) and `overhead_budget_tokens`.
  The REST and gRPC agent APIs read and write it as the optional `context`. The defaults are `5m` and
  16000. The migration `m0007_add_context_policy` stores it. An older binary does not start on a
  database that has m0007. See "Rollback" in the README.
- The prompt cache. With `5m` or `1h`, a request of a gateway model has up to three `cache_control`
  breakpoints. The run row gets `cache_creation_input_tokens`.
- The metrics `agent_host_input_tokens_total{kind, phase}`, `agent_host_output_tokens_total{phase}`,
  `agent_host_run_overhead_tokens` and `agent_host_overhead_budget_breaches_total`.
- The host-fault class. A fault of the host or of the gateway link gives the attempt back and never
  moves an event to `dead`. The run row has `error_class = 'host_fault'`.
- The config keys `worker.host_fault_pause_after` and `worker.host_fault_pause_secs`. The worker
  pool pauses its claims after host faults in a row.
- Thread compaction. The context policy has four new fields: `compaction` (`summarize`, `rotate` or
  `off`), `compact_at_tokens`, `verbatim_runs` and `summary_max_tokens`. The host runs a flush turn
  and a summary call, or rotates the thread. The migration `m0008_add_compaction` stores the policy,
  the guard state of a thread and the cover of a `compacted` session event. An older binary does not
  start on a database that has m0008. Roll back m0008 before m0007. See "Rollback" in the README.
  Upgrade rule: stop every pod of the previous release before the first new pod serves (a
  `Recreate` rollout). The previous release has no `compaction` field, so you cannot set it to
  `off` before the upgrade. After the rollout, an operator can set `compaction = off` on chosen
  agents. An old pod reads a `compacted` row with Helikon `project`. It then drops the
  newest verbatim runs and puts the summary in the system role. The upgrade turns on `summarize`
  for every existing agent, which adds flush and summary model calls. A stored `compacted` row is
  not a valid Helikon compaction log. After m0008, an update of an agent on a model with too small
  a room is refused with `InvalidField("compact_at_tokens")` until `compaction = off`.
  The bound `summary_max_tokens` at most `max_output_tokens` applies only to `summarize`. m0008 gives
  every existing agent 4096. An agent on a model with a smaller output can change to `off` or
  `rotate`. An update that keeps `summarize` is refused with `InvalidField("summary_max_tokens")`.
  After a compaction that does not bring the context below the threshold, the host waits.
  The wait ends at the stored size plus one fifth of the threshold, or at five sixths of the room,
  whichever is lower. The host waits only while the context is below that wait end. If five sixths
  of the room is below the threshold, the host uses the threshold instead. Then a run at or above the
  threshold starts the next compaction at once. The host checks the size only between runs, so one
  run can still grow past the room.
- The counter `agent_host_compactions_total{policy, outcome}`. The `phase` label of the token
  counters has the new values `flush` and `summary`. The label `operation` of
  `agent_host_lease_lost_total` has the new values `flush`, `compaction`, `close_thread` and
  `compaction_guard`. `agent_host_commit_outcome_unknown_total` also counts compaction writes.
- The label `class="host_fault"` of `agent_host_runs_total` and the gauge
  `agent_host_worker_host_fault_paused`.
- The boot probe of the gateway. A failed probe writes one `warn` line and does not stop the boot.
- The organization rule of the gateway models. After the migration, the boot reads the active
  agents. Two active agents on a gateway model in different organizations stop the boot with
  `GatewayAgentsOrgMismatch`.
- The agent API refuses a create or an update that breaks the organization rule of the gateway
  models. The answer is 409 with the new reason `gateway-org-taken` (`ERROR_REASON_GATEWAY_ORG_TAKEN`
  = 918), and the API writes nothing. An advisory lock in the transaction of the write serializes
  these writes.
- The CloudEvents ingress `POST /v1/inboxes/{inbox}/events`. It is mounted only when `[iam]` is set.
- The inbox tables `thread`, `inbox_lease`, `run`, `run_event` and `inbox_event`.
- The inbox lease, the lease heartbeat and the claim of a batch of events.
- The NATS JetStream source of the inbox, with the `[nats]` section and its channels.
- The route `GET /v1/service-info`.
- The config keys `worker`, `lease`, `claim`, `ingress`, `iam`, `mid_run` and `nats`.
- The `timer` table (migration `m0004_create_timer`), for follow-ups and cron schedules.
- The scheduler loop. It fires due timers into the inbox, with one transaction for each row.
- The four timer tools `schedule_follow_up`, `create_schedule`, `list_timers` and `cancel_timer`.
  Nothing registers them for a run before SMA-790.
- The `[timers]` config section, with the creation budget.
- The event type `agents.timer.fired`.
- The outbox (SMA-792). The tool `send_message` queues a message to the principal of the inbox.
  The run commit writes it, and the outbox dispatcher sends it to the webhook and email channels of
  the principal, at least once, in order per inbox and channel. The migration `m0009_create_outbox`
  adds the outbox and settings tables and `run.report`. See "Outbox" in the README.
- The settings API of the delivery channels: the REST routes under
  `/v1/orgs/{org}/principals/{principal}/delivery` and the gRPC service `DeliverySettingsService`.
  Two new error codes: `delivery-precondition-failed` (412) and `target-not-allowed` (400).
- The `[outbox]` config section, with `[outbox.webhook]` and `[outbox.smtp]`.
- The outbox metrics `agent_host_outbox_messages_total`, `agent_host_outbox_undeliverable_total`,
  `agent_host_outbox_recent_skipped_total`, `agent_host_outbox_deliveries_total`,
  `agent_host_outbox_channel_faults_total`, `agent_host_outbox_oldest_pending_age_seconds`,
  `agent_host_outbox_dead_deliveries` and `agent_host_run_reports_total`.

### Changed

- The window rule now uses the finish reason of the last model call. A run and a flush record the
  finish reason and the usage of each model call with a wrapper around the model. The wrapper does
  not change the request, so the prompt cache does not change. A normal end of the turn no longer
  closes the thread, also at or above `context_window_tokens`. A tool-call turn that `Length` cuts
  at the window now closes the thread. Before, the run failed as `deterministic` and the thread
  stayed open. So each later event on the thread could fail in the same way. A flush in this case
  now ends `context_exceeded` and commits its memory changes before the close. An unknown finish
  (`Other`) is handled like no finish. The usage then decides. `MalformedOutput` and
  `ContentFilter` are normal ends.
- A model call that ends with `Length` and fills the context window now closes the thread. A run or
  a flush closes the thread also when the last call has no recorded finish, or an unknown `Other`
  finish. A normal `Stop` at the window leaves the thread open. The Anthropic stop
  `model_context_window_exceeded` maps to `Length`. Before, the host committed the cut output as a
  `completed` run, and the thread stayed open. Now the host checks the last model call. If its input
  tokens and output tokens are at least `context_window_tokens`, the host treats the end as
  `ContextLengthExceeded`. A run fails as `deterministic` and closes the thread. A flush or a
  summary ends as `context_exceeded`, so a cut summary does not replace the history. A summary
  needs the `Length` finish. A normal `max_tokens` stop below the window keeps its end.
- A flush turn that ends `context_exceeded` now commits its memory changes before the host closes
  the thread. This applies to a stop at the window and to the 400 error. Before, the host closed the
  thread and the memory that the earlier calls of the turn wrote was lost.
- An unknown `prompt_cache` or `compaction` value in the REST agent API is now `invalid-agent-field`
  with the `field` `context.prompt_cache` or `context.compaction`. A value that is not a string gives
  the same answer. Before, the answer was `invalid-request-schema`. gRPC is not changed.
- A shutdown or a lost lease now stops the store reads of the worker. These are the agent read and
  the memory read before a run, the session read before a model loop, and the guard, tail and memory
  reads of a compaction. Before, a read that waited on a lock held the worker. Then the 10 s drain
  could stop the worker before the release, and the attempt was not given back. Now a shutdown
  during a read before a run releases the lease and gives the attempt back
  (`agent_host_runs_total{class="shutdown"}`). A lost lease during such a read drops the lease
  (`class="discarded"`). During a compaction read, a shutdown releases the lease and a lost lease
  drops it.
- **Breaking for a config with `[[models]]`:** each `[[models]]` entry needs the new key
  `context_window_tokens`. It must be at least `max_output_tokens` plus 2 and at most 2000000. The
  service does not start without it. An existing config must add the key before the new image
  starts. An older binary ignores the key.
- A model turn that is cut or malformed has the Helikon core 0.9 classes. A stream with tool calls
  and no finish event is transient. A turn with tool calls that ends with a length limit, a content
  filter or malformed output is deterministic. Malformed output with no tool call is also
  deterministic.
