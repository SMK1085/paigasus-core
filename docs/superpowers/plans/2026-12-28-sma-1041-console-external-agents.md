# SMA-1041: external agents in the agents console

**Goal:** An admin registers, lists, opens, edits, enables, disables and archives an external agent
in `agents-console`.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 6.1, 12
and 17. The contract is `ExternalAgentService` in `paigasus.agents.v1`.

## Tasks

- [x] SDK: a client factory for `ExternalAgentService`, with its enums and types.
- [x] `console-core`: the action `ManageExternalAgents` for `mayI`, a fake `ExternalAgentService`
      with the rules of the host, and the dev world.
- [x] `agents-console`, reads: the capability `agents.external`, the section "External agents" on the
      Agents page with its own page token, and the detail page.
- [x] `agents-console`, writes: the register form, the edit form, and enable, disable and archive with
      a confirmation. Each action gets its client from `agentClientsForAction()`.
- [x] Tests: unit, integration and end to end (register, disable, archive), and the walks of the
      token leak, no-store and layout suites.
- [x] README and runbook text.

## Rules that the code must keep

- The host decides on access. `mayI` only hides a control.
- `address_redacted` is true for a caller with only `ReadAgents`. The edit page then has no form, so
  the console never writes a redacted address back.
- An update holds only the changed fields and the version that the page read.
- Text of an agent is plain text. No URL of an agent is a link.
- The label cannot change. An active hosted or external agent can hold a label.

## Left out

- The grant of the role `agent_user` on one agent. The contract on this branch has no such role. It
  comes with SMA-1073.
- Detection evidence and override, health probes and the stored credential.

## How to drop the base commits

This branch starts at `feature/sma-1096-agents-console-nav-frame-cards`. It has two merges of
`feature/sma-1039-external-agent-registry`: `1d0d2fdb` (the contract commit `17a7ad35`) and `59e456c8` (the
server, up to `533cd60e`). When both bases are on `main`, keep only the commits of this branch. A plain
rebase also takes the server commits of the second merge, so use a cherry-pick:

```bash
git fetch origin
git switch -c sma-1041-clean origin/main
git cherry-pick $(git rev-list --reverse --no-merges feature/sma-1041-console-external-agents ^1d0d2fdb ^533cd60e)
git push --force-with-lease origin sma-1041-clean:feature/sma-1041-console-external-agents
```

Then set the base of the pull request to `main`. If the contract changed before it merged, run
`moon run contracts:generate` and the checks again.

## Fixes after the review of the pull request

- [x] The Agents page is a 403 only when the host refuses both lists, so the role `external_agent_registrar` can use it.
- [x] A dialog that fails because the page is old refreshes the page when it closes.
- [x] Back after an edit does not open the old form, and no page of the history shows old values.
- [x] A version above the int64 range is invalid.
- [x] The fake registry has the rules of the real server: rights, page tokens, order of the checks, URL text, observation.
