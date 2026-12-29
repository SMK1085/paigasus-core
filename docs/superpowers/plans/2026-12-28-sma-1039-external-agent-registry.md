# SMA-1039, agent host part: the registry of external agents

**Goal:** An admin registers an external AG-UI agent in the agent host. A gateway reads the enabled
agents of an organization as routes. A hosted agent works as before.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 5, 6.1, 6.2
and 16. The IAM actions and roles have their own plan, `2026-12-28-sma-1039-iam-agent-actions.md`.

**Not in this part:** the credential (SMA-1045), the health probe and its reports (SMA-1047), the
framework (SMA-1050), the bound service account (SMA-1053), the gateway client (SMA-1063) and the
console pages (SMA-1041).

- [x] **Contract.** `ExternalAgentService`, `AgentRouteService`, `CAPABILITY_AGENTS_EXTERNAL = 19` and
      the reason `external-agent-limit-reached` in `contracts/proto/`. Generate the code.
- [x] **Migration `m0016_create_external_agent`.** `agent.kind` with its two checks, the unique
      constraint on `(org_id, id, kind)`, the label index, `agent_external`, `agent_observation`,
      `agent_change`, and the temporary column and foreign key of `inbox`. Change
      `REQUIRED_MIGRATION` in its two places. Test: a hosted row and an inbox row keep each value, an
      external row with a model is refused, an inbox of an external agent is refused, `down` and `up`
      work, and the README block of the rollback runs.
- [x] **Kind filters.** One test for each statement of section 5.5 in
      `tests/agent_kind_pg.rs`. Remove each filter one time and record that its test fails.
- [x] **Registry.** The types and the port `ExternalAgentRegistry` in `paigasus-agent-host-core`. The
      adapter `PgExternalAgentRegistry` writes the row, the observation and the change record in one
      transaction.
- [x] **Rules.** `application/external_agents`: the label, the URL, the health path, the entry paths,
      the authorization, and the reduced view for a caller that can only read.
- [x] **Transports.** The two gRPC services, the REST routes below `/v1/external-agents`, the
      capability, `[external_agents] max_per_org` and the boot wiring.
- [x] **Documents.** The README and the CHANGELOG of the agent host, the example configuration, the
      runbook.
