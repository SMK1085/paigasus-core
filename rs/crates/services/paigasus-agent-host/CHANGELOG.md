# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. release-plz does not process this crate, because its Cargo
manifest sets `publish = false`.

## [Unreleased]

### Added

- The gateway model. An agent can name a `[[models]]` entry. The agent host calls Claude
  through the gateway route `POST /v1/messages`, with the `[gateway]` and `[[models]]` config sections.
- The config key `models.context_window_tokens`. It is required for each `[[models]]` entry. It must be
  greater than `max_output_tokens` and at most 2000000.
- The host-fault class. A fault of the host or of the gateway link gives the attempt back and never
  moves an event to `dead`. The run row has `error_class = 'host_fault'`.
- The config keys `worker.host_fault_pause_after` and `worker.host_fault_pause_secs`. The worker
  pool pauses its claims after host faults in a row.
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
