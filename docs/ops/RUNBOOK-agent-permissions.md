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
An `org_admin` of the organization holds it.

Know these points:

- **IAM does not store agents.** It checks that the organization exists. It does not check that the
  agent exists. A grant at a wrong agent id has no effect.
- **A grant stays when an agent is deleted.** Revoke it with `DELETE /v1/authz/role-grants/{id}`. The agent
  host makes a new id for each agent, so an old grant gives no access to a new agent.
- **A grant at one agent does not make a principal a member of the organization.** The user directory
  of the organization does not show the principal because of such a grant. `CheckAgentPrincipals`
  does not count it.
- **An agent of an archived organization cannot be called.** The grants stay.

## 2. Upgrade

The new IAM adds the migration `m0027_role_grant_agent_scope` and the starter policy revision 19.

> **WARNING: do not grant a role at an agent before each IAM pod runs the new version.** An older pod
> cannot read such a grant. It then keeps its last policy snapshot, and it does not see a later grant
> or revoke of any role. A revoked right stays active on that pod until the pod stops.

1. Before the upgrade, look for a policy of your own with the id `agent_user`. The new system role uses
   this id.
2. Upgrade IAM, and wait until no old IAM pod runs.
3. Then grant `agent_user`.

## 3. Rollback

An older IAM does not start on a database that holds this migration. The error is `Migration file of
version 'm0027_role_grant_agent_scope' is missing`.

**You lose the grants at an agent.** The older IAM cannot read them. The grants at an organization stay.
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
