# RUNBOOK: permissions for one agent (SMA-1073)

This runbook is for the platform operator. It explains the role `agent_user`, the upgrade to the IAM
version that adds it, and the rollback.

## 1. The role

The role `agent_user` holds one action, `InvokeAgent`. You can grant it at two scopes:

| Scope | Effect |
|---|---|
| An organization | The principal can call each agent of the organization, also a later one. |
| One agent, `prn:pgs:agents::<org>:agent/<uuid>` | The principal can call only this agent. |

IAM refuses `agent_user` at a team, at a project and at Root. IAM refuses each other role at an agent.
The roles `org_admin`, `org_member`, `gateway_user` and `mcp_user` do not hold `InvokeAgent`.
`platform_admin` holds each action.

Grant it with `POST /v1/authz/role-grants` (`GrantRole`). The caller must hold `GrantRole` at the agent.
An `org_admin` of the organization holds it. A grant at one agent also needs the setting of section 2.

**In the console.** The page of an external agent in the agents console has the card **Who can call this
agent**. It shows who has the role at this agent and at the organization. **Give access** grants the role at
this agent to a person of the organization or to a service account. **Remove** revokes it. A role at the
organization changes on the Members page of the IAM console. The page of a user in the IAM console shows each
agent of that person. The consoles have no such card for a hosted agent, and no list of the grants at agents
that do not exist. Use the API for these.

**Find the grants.** The list by scope is an exact match, so `scope_prn=<organization>` does not show a
grant at an agent. Use `GET /v1/authz/role-grants?agent_org_prn=<organization>`, or the field
`agent_org_prn` of `ListRoleGrants`. It shows each grant at an agent of the organization, also when the
principal is not a member and when the agent does not exist. The caller must hold `ListRoleGrants` at the
organization. An `org_admin` holds it. Revoke a grant with `DELETE /v1/authz/role-grants/{id}`.

**The end of a membership.** When a membership in the organization is deleted, IAM also deletes the grants
of this principal at the agents of this organization. It is one transaction. IAM writes the event
`iam.role.revoked` and the audit entry `RevokeRole` for each grant. The detail of the entry names the
membership in `cascade_of`.

- IAM does not delete a grant at the organization, at a team or at a project. This is the same for each
  role. `agent_user` at the organization stays active until you revoke it. The member page of the IAM
  console revokes the grants at the organization before it deletes the membership.
- The end of a team or project membership deletes no grant.
- A grant that you make after the end of the membership is active. IAM does not ask for a membership.
  Look at the list by `agent_org_prn` after the call that removes the person has returned, not before.
  A grant that waits for the removal is active after it.
- IAM writes one event and one audit entry for each deleted grant. So the removal of a person with very
  many grants is slow. In one test, 50,000 grants took 18 seconds.
- You cannot remove a member of an archived organization. IAM answers 403. After the restore, the
  membership and the grants at the agents are active again. Remove the member then.

Know these points:

- **IAM does not store agents.** It checks that the organization exists. It does not check that the
  agent exists. A grant at a wrong agent id has no effect.
- **A grant stays when an agent is deleted.** Find it with `agent_org_prn`, and revoke it. The agent
  host makes a new id for each agent, so an old grant gives no access to a new agent.
- **A grant at one agent does not make a principal a member of the organization.** The user directory
  of the organization does not show the principal because of such a grant. `CheckAgentPrincipals`
  does not count it.
- **An agent of an archived organization cannot be called.** The grants stay. You cannot revoke a grant at
  an agent of an archived organization, also not as a platform admin. The grant is active again after the
  restore of the organization. Restore the organization, and revoke the grant immediately.
- **`IsAuthorized` for another principal does not check that this principal is active.** No system policy
  uses the status of the principal. So the answer for an archived service account can be `allowed: true`.
  IAM refuses the API key of this service account, so it cannot use the right.

## 2. Upgrade

The new IAM adds the migration `m0027_role_grant_agent_scope` and the starter policy revision 19.

A grant at one agent needs a setting. The default is off.

| Where | Name |
|---|---|
| IAM configuration | `agent_grants_enabled` in `[authz]` |
| Environment | `IAM_AUTHZ__AGENT_GRANTS_ENABLED` |
| Helm chart | `zones.iam.backend.agentGrants.enabled` |

When the setting is off, IAM refuses a grant at one agent with the code `agent-grants-disabled` (HTTP 409,
gRPC `FAILED_PRECONDITION`). A grant at an organization works. The setting does not change a grant that
exists. You can list it, revoke it and use it. No capability reports the setting. The agents console shows
**Give access** also when it is off, and then says that nothing is changed.

> **WARNING: do not turn the setting on before each IAM pod runs the new version.** A pod of a version
> before this one cannot read a grant at an agent. One such grant has these effects on that pod:
>
> - The pod keeps its last policy snapshot, for all organizations. It does not see a later grant or revoke
>   of any role. A person who lost `org_admin` can use it on that pod, and can grant it to themself again.
> - `POST /v1/authn/whoami` and each other call that reads the grants of this principal fail with HTTP 500.

1. Before the upgrade, look for a policy of your own with one of these ids. The new system roles use them:

   - `agent_user`
   - `external_agent_registrar`
   - `agent_gateway`

2. Upgrade IAM. Keep the setting off.
3. Wait until no old IAM pod runs.
4. Turn the setting on. This is a second change, not a part of the upgrade.
5. Then grant `agent_user` at an agent.

**The migration can stop with `deadlock detected`.** `m0027` locks `role_grant` and also `organization`. An
old pod can have an open transaction that writes `organization` and then `role_grant`, for example when it
makes an organization. PostgreSQL then stops one of the two. No data is lost. If it stops the migration,
start IAM again. The Helm chart runs one IAM pod, and ends the old pod before it makes the new one. So this
is possible only while the old pod completes its last requests.

**A later version.** From this version on, IAM does not stop its policy load when it finds a grant with a
scope kind that it does not know. It skips the grant, writes a warning, and adds to
`iam_authz_role_grants_skipped_total`. A skipped grant gives no right. IAM skips it only when the policy
template of the role is a `permit`. If the template is not a `permit`, the load fails, and IAM keeps its
last snapshot. The reads for one principal do not skip such a grant. They fail.

## 3. Rollback

An older IAM does not start on a database that holds this migration. The error is `Migration file of
version 'm0027_role_grant_agent_scope' is missing`.

First turn the setting of section 2 off, and wait until each IAM pod has the change. Then nobody makes a
new grant at an agent.

**You lose the grants at an agent**, also the grants of the agents console. The older IAM cannot read them. The grants at an organization stay.
After the next upgrade, an administrator must make the lost grants again. No agent becomes callable by
the rollback, because the older IAM does not know `InvokeAgent`.

1. Stop all IAM pods.
2. Record the grants. Run this query on the IAM database, and keep the result:

   ```sql
   SELECT principal_id, role_key, scope_node_prn FROM role_grant WHERE scope_kind = 'agent';
   ```

3. Run this SQL on the IAM database:

   ```sql
   BEGIN;
   DELETE FROM role_grant WHERE scope_kind = 'agent';
   ALTER TABLE role_grant
     DROP CONSTRAINT ck_role_grant_scope_kind,
     DROP CONSTRAINT ck_role_grant_scope,
     DROP COLUMN scope_agent_org_id,
     ADD CONSTRAINT ck_role_grant_scope_kind
       CHECK (scope_kind IN ('root', 'organization', 'team', 'project')),
     ADD CONSTRAINT ck_role_grant_scope
       CHECK (
         (scope_kind = 'root' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
         OR (scope_kind = 'organization' AND scope_org_id IS NOT NULL AND scope_team_id IS NULL AND scope_project_id IS NULL)
         OR (scope_kind = 'team' AND scope_org_id IS NULL AND scope_team_id IS NOT NULL AND scope_project_id IS NULL)
         OR (scope_kind = 'project' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NOT NULL)
       );
   DELETE FROM seaql_migrations WHERE version = 'm0027_role_grant_agent_scope';
   COMMIT;
   ```

4. Start the old IAM.

Do not delete only the row in `seaql_migrations`. An agent grant that stays in the table stops each
policy load of the old IAM.

With the Helm chart, do not use `helm rollback`. Do steps 2 to 5 of "The Helm chart" in section 4.5 of
`RUNBOOK-model-credentials.md`, and use the query and the SQL of this section at step 4.
