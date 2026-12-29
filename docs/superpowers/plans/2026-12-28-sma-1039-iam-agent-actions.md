# SMA-1039, IAM part: actions and roles for external agents

**Goal:** IAM knows the actions that the external agent registry of the agent host needs, and two
narrow roles for them.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, section 6.3. The
action `InvokeAgent` and the role `agent_user` come with SMA-1073.

- [x] Add `ManageExternalAgents`, `ReadAgentRoutes` and `ReportAgentObservations` to `Action`, with
      the classes of section 6.3: write, read, write. Each one is refused for agent egress.
- [x] Declare the three actions in the Cedar schema, on the existing resource types.
- [x] Add the role `external_agent_registrar` (scope: org) and the role `agent_gateway` (scope: Root).
      Add `ManageExternalAgents` to `agent_admin`. Do not add an action to `tool_policy_reader`.
- [x] Raise `STARTER_POLICY_REVISION` from 17 to 18 and pin the new content hash.
- [x] Add rows to the policy table: each role on its own scope, on a different org, on an archived
      org, and each action that a role must not hold.
