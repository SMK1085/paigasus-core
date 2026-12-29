# SMA-1073, IAM part: the permission for one agent

**Goal:** a role grant can have the scope of one agent, and IAM decides `InvokeAgent` on an agent.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 6.3, 6.4
and 16. This plan needs the IAM part of SMA-1039 (`2026-12-28-sma-1039-iam-agent-actions.md`).

**Not in this plan:** the grant screens of the consoles, and the check in the gateway.

## Proof before the build

The spec says that the design of `Agent` has no prototype. So the first tests prove these points:

- [x] A Cedar entity that IAM does not store works in the engine with its organization as parent.
- [x] The role templates (`resource in ?resource`) permit an agent at its own scope and at its
      organization, and at no other scope.
- [x] The Postgres slice loader, the Redis slice cache and the decision cache work for an agent.

## Tasks

- [x] `paigasus-kernel`: the Cedar id of an agent is `<org>/<uuid>`. Regenerate the parity corpus.
- [x] `paigasus-iam-core`: `AgentId`, `NodeKind::Agent`, `GrantScope::Agent`. `TenancyNodeRef` stays
      as it is, so a membership, an API key or a service account can never name an agent.
- [x] Cedar schema: the entity `Pgs::Agents::Agent`. `InvokeAgent` with its declared context applies
      only to it. `GrantRole`, `RevokeRole` and `ListRoleGrants` apply to it too. No other action does.
- [x] The action `InvokeAgent` and the role `agent_user` (organization or agent). Revision 19.
- [x] Slice loader: an agent has the organization of its PRN as parent, and the status of it. An
      organization that does not exist, or a wrong form of the PRN, is a denial.
- [x] Migration `m0027_role_grant_agent_scope`: the kind `agent` in the two CHECK constraints.
- [x] `GrantRole`, `RevokeRole` and `ListRoleGrants` at an agent. The organization must exist.
- [x] The negative tests of section 16.
- [x] The upgrade and rollback note: `docs/ops/RUNBOOK-agent-permissions.md`.

## After the first review

- [x] The end of an organization membership deletes the agent grants of the principal in this
      organization. It is one transaction, with the events and the audit entries of a revoke.
- [x] The column `scope_agent_org_id`, with a foreign key and an index. It is not `scope_org_id`.
- [x] The list filter `agent_org_prn`: all agent grants of an organization, authorized with
      `ListRoleGrants` at the organization.
- [x] The setting `authz.agent_grants_enabled`, off by default. An older pod cannot read an agent grant,
      so the version that reads it ships one release before the first grant.
- [x] The policy load skips a grant with an unknown scope kind. It does this only when the policy
      template of the role is a `permit`, because a missing `forbid` gives a wider right.
- [x] The runbook: the three reserved ids, the effects on an old pod, the archived organization, the
      setting.

An organization, a principal and a service account cannot be deleted in IAM. So the end of the
membership is the only place that deletes agent grants.
