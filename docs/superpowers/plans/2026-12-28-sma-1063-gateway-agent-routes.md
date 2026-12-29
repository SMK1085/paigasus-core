# SMA-1063: the gateway reads the routes of the external agents

**Goal:** the gateway reads the routes of the external agents of an organization from the agent host,
keeps them in a cache, and fails closed. No HTTP route: SMA-1040 adds `/agents/{label}`.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 6.2, 7 and 16.

- [x] Test first, in IAM: a key with the scope of one org and the role `agent_gateway` at Root reads the
      routes of a second org, and can claim on the Root node. The design depends on it.
- [x] `config.rs`: the group `[agents]` with `enabled`, `host.*`, `denied_targets`,
      `extra_ca_bundle_path`, `thread_key_file` and `private_target`. One shared rule checks the address
      and the TLS mode of `[iam]` and of `[agents.host]`. The limits of 8.7 come with SMA-1040 and
      SMA-1043, and `probe.enabled` comes with SMA-1047: a key with no effect is not in the config.
- [x] `domain/agent_routes.rs`: the route, the route set of one org, the port `AgentRouteSource`.
- [x] `application/agent_routes.rs`: the cache (refresh 30 s, maximum stale time 300 s, idle eviction
      3600 s, load timeout 3000 ms). It has no open mode.
- [x] `adapters/agent_host/`: the gRPC source, and the name lookup in the background. No call leaves the
      gateway before the name resolves.
- [x] `runtime.rs`, `main.rs`: check the files at the start, start the tasks. `/readyz` does not change.
- [x] Metrics `gateway_agent_route_loads_total{result}` and
      `gateway_agent_routes_oldest_entry_age_seconds`.
- [x] T1 and T2 with the real binary, a fake IAM and a fake agent host. The part of T1 and T2 that calls
      `POST /agents/x/ag-ui` moves to SMA-1040, which adds that route. T3 is a test of the agent
      host crate, which SMA-1039 adds.
- [x] `gateway.toml.example` and `docs/ops/RUNBOOK-observability.md`.
