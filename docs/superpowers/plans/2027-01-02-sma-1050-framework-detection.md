# SMA-1050: the framework of an external agent — plan

Spec: `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 5.2, 5.4, 10.3 and 17.
The classifier (SMA-1051) is done. The collection of the signals (SMA-1052, SMA-1053) and the console view
(SMA-1054) are not part of this plan.

## Result

The agent host stores what the gateway detected, with the evidence and a short history. An admin can declare a
different value. The answer shows both values and the effective one.

## Choices

| Question | Choice |
|---|---|
| Where is the data? | The detected value is in `agent_observation`. The declared value is in `agent_external`. The evidence and the history are JSON arrays in the same row. |
| Which report? | A third member of the `oneof` of `AgentObservationReport`. An old gateway does not send it. |
| The fence | The route generation only. A claim id can come with the probe of SMA-1052. |
| The times | The database clock of the host. The host ignores a time in a report. |
| A new history entry | The framework or the version changes. A new confidence adds none. At most 10 entries. |
| A report over a limit | The host refuses the whole entry and counts it as `ignored`. The other entries of the call are stored. |
| The known ids | `helikon`, `strands`, `langgraph`, `langchain`, `unknown`. The host checks them only at a write, so a later id is readable. |
| The declared value | A known id or a custom name of at most 64 characters. It has its own call, `SetDeclaredFramework`, with a necessary version. |
| The right | `ManageExternalAgents`, as for each other write of an admin. |
| The change record | The actions `set_declared_framework` and `clear_declared_framework`, with the name of the field and no value. |
| The routes | No framework value is a route value. A declared value takes no change number of SMA-1175 and gives no event. A report takes none either. |
| The proof | The routes have their own type, `RouteRecord`, and their own list of columns. It has no framework field. |
| A new URL | It clears the detection and its history. It keeps the declared value. |

## Steps

1. Contract: the messages, the call and the two change actions. Generate the code.
2. Core: `framework.rs` with the state after a report and the effective value.
3. Migration `m0020_add_agent_framework` and its rollback block in the README.
4. Store: the report, the declared value, and the reset in the URL change.
5. Application, gRPC and REST: the limits and the answers.
6. Documents: the README, and the upgrade order in `RUNBOOK-agent-host.md`.

## Acceptance criteria and tests

| Criterion | Test |
|---|---|
| 1, 2, 3 | `the_effective_framework_is_the_declared_or_the_detected_value` |
| 4 | `a_framework_report_over_a_limit_does_not_stop_the_other_entries`, `a_framework_report_within_the_limits_is_accepted_and_each_limit_is_a_rule` |
| 5 | `no_framework_value_reaches_a_route_or_iam`, `a_framework_report_is_stored_and_is_no_registry_change` |
| 6 | `a_gateway_key_cannot_change_an_agent` |
| 7 | `old_clients_keep_the_framework_values` |
