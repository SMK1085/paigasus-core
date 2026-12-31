// SPDX-License-Identifier: Apache-2.0
//
// The commands behind the actions of the access card (SMA-1073). The input comes from the browser and can
// have any shape, so a check comes first. IAM decides on access.
//
// The commands write PRNs in the canonical form, because IAM answers in that form. A comparison with the
// text of the browser can report a grant as gone although it exists.
//
// GRANT. IAM stores no agent, so it accepts a grant at an id that does not exist. The agent host knows the
// agents, so the command asks it first. An agent that is not found or is archived gets no grant.
//
// REVOKE. IAM revokes any grant by its id. So the command first reads the grants of this principal with
// this role at this agent, and it revokes only an id of that list.
import 'server-only';
import { z } from 'zod';
import { callIam, isUuid, organizationPrn, parseAgentPrn, parsePrincipalPrn, principalPrn, resultUnknown, type IamClients, type IamResult } from '@paigasus/console-core';
import type { ExternalAgentServiceClient } from '@paigasus/sdk/agents';
import { ErrorReason, type PaigasusError } from '@paigasus/sdk/errors';
import { agentPrn } from '../../../../../../../lib/agent-prn';
import { callAgents } from '../../../../../../../lib/agents';
import { toExternalRow } from '../../../../../../../lib/external-view';
import type { AccessFailure, AccessRefusal, AccessResult, PeopleAnswer } from './access-state';
import { AGENT_USER_ROLE } from './access-role';

type Authz = IamClients['authz'];

const grantInput = z.object({ agentPrn: z.string(), principalPrn: z.string() });
const revokeInput = grantInput.extend({ grantId: z.uuid() });
/** The same bounds as the user picker of the IAM console. */
const searchInput = z.object({ orgId: z.string().refine((value) => isUuid(value)), text: z.string().trim().min(2).max(200) });
const SEARCH_LIMIT = 20;

type Target = { readonly orgId: string; readonly agentId: string; readonly agentPrn: string; readonly principalPrn: string };

/** The two PRNs in their canonical form, or null when a text names no agent or no principal. */
function targetOf(input: { readonly agentPrn: string; readonly principalPrn: string }): Target | null {
  const agent = parseAgentPrn(input.agentPrn.trim());
  const principal = parsePrincipalPrn(input.principalPrn.trim());
  if (agent === null || principal === null) return null;
  const orgId = agent.orgId.toLowerCase();
  const agentId = agent.agentId.toLowerCase();
  return { orgId, agentId, agentPrn: agentPrn(orgId, agentId), principalPrn: principalPrn(principal.id) };
}

const failureOf = (failure: AccessFailure['failure'], error: PaigasusError): AccessFailure => ({ kind: 'failure', failure, presentation: error.presentation, correlationId: error.correlationId });

/** The refusal of a read that comes before the write. */
function readRefusal(error: PaigasusError): AccessRefusal {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  return failureOf(error.presentation === 'forbidden' ? 'forbidden' : 'not-checked', error);
}

/** The refusal of the write. */
function writeRefusal(error: PaigasusError): AccessRefusal {
  if (error.presentation === 'relogin') return { kind: 'relogin' };
  if (error.reason === ErrorReason.AGENT_GRANTS_DISABLED) return failureOf('grants-disabled', error);
  if (error.presentation === 'forbidden') return failureOf('forbidden', error);
  return failureOf(resultUnknown(error) ? 'unknown' : 'other', error);
}

/** The ids of the grants of one principal with this role at exactly this scope. */
async function grantIds(authz: Pick<Authz, 'listRoleGrants'>, principal: string, scopePrn: string): Promise<IamResult<readonly string[]>> {
  const listed = await callIam(() => authz.listRoleGrants({ principalPrn: principal, scopePrn, roleKey: AGENT_USER_ROLE }));
  if (!listed.ok) return listed;
  const own = listed.value.grants.filter((grant) => grant.roleKey === AGENT_USER_ROLE && grant.scopePrn === scopePrn && grant.principalPrn === principal);
  return { ok: true, value: own.map((grant) => grant.id) };
}

/** The refusal when the agent host does not confirm an active agent with this id, else null. */
async function agentRefusal(external: Pick<ExternalAgentServiceClient, 'getExternalAgent'>, target: Target): Promise<AccessRefusal | null> {
  const got = await callAgents('GetExternalAgent', () => external.getExternalAgent({ agentPrn: target.agentPrn }));
  if (!got.ok) return readRefusal(got.error);
  const agent = got.value.agent === undefined ? null : toExternalRow(target.orgId, got.value.agent);
  const none = { kind: 'failure', presentation: 'generic', correlationId: null } as const;
  if (agent === null || agent.id !== target.agentId) return { ...none, failure: 'not-checked' };
  return agent.archived ? { ...none, failure: 'archived' } : null;
}

export type GrantAccessDeps = { readonly authz: Pick<Authz, 'listRoleGrants' | 'grantRole'>; readonly external: Pick<ExternalAgentServiceClient, 'getExternalAgent'> };

export async function grantAccess(deps: GrantAccessDeps, input: unknown): Promise<AccessResult> {
  const parsed = grantInput.safeParse(input);
  const target = parsed.success ? targetOf(parsed.data) : null;
  if (target === null) return { kind: 'invalid' };
  const refused = await agentRefusal(deps.external, target);
  if (refused !== null) return refused;
  // IAM accepts a second grant and gives the existing one. This read is only for the text of the answer, so a
  // failed read does not stop the grant.
  const existing = await grantIds(deps.authz, target.principalPrn, target.agentPrn);
  if (existing.ok && existing.value.length > 0) return { kind: 'done', effect: 'already' };
  const granted = await callIam(() => deps.authz.grantRole({ principalPrn: target.principalPrn, roleKey: AGENT_USER_ROLE, scopePrn: target.agentPrn }));
  if (granted.ok) return { kind: 'done', effect: 'granted' };
  // The agent and its organization exist, so the principal is the part that IAM does not find.
  return granted.error.presentation === 'not-found' ? failureOf('principal-not-found', granted.error) : writeRefusal(granted.error);
}

/** After a removal, the principal can still have the role at the organization. The answer says so. */
export async function revokeAccess(deps: { readonly authz: Pick<Authz, 'listRoleGrants' | 'revokeRole'> }, input: unknown): Promise<AccessResult> {
  const parsed = revokeInput.safeParse(input);
  const target = parsed.success ? targetOf(parsed.data) : null;
  if (!parsed.success || target === null) return { kind: 'invalid' };
  const grantId = parsed.data.grantId.toLowerCase();
  const own = await grantIds(deps.authz, target.principalPrn, target.agentPrn);
  if (!own.ok) return readRefusal(own.error);
  // An empty list: another admin removed the grant first.
  if (own.value.length > 0) {
    if (!own.value.includes(grantId)) return { kind: 'failure', failure: 'changed', presentation: 'conflict', correlationId: null };
    const revoked = await callIam(() => deps.authz.revokeRole({ id: grantId }));
    if (!revoked.ok && revoked.error.presentation !== 'not-found') return writeRefusal(revoked.error);
  }
  const atOrg = await grantIds(deps.authz, target.principalPrn, organizationPrn(target.orgId));
  return { kind: 'done', effect: 'removed', atOrganization: atOrg.ok ? atOrg.value.length > 0 : null };
}

/** The people of ONE organization, by name or email. IAM gives only people that the caller may list there. */
export async function searchPeople(deps: { readonly users: Pick<IamClients['users'], 'searchUsers'> }, input: unknown): Promise<PeopleAnswer> {
  const parsed = searchInput.safeParse(input);
  if (!parsed.success) return { kind: 'unavailable' };
  const { orgId, text } = parsed.data;
  const found = await callIam(() => deps.users.searchUsers({ query: text, scopePrn: organizationPrn(orgId), limit: SEARCH_LIMIT }));
  if (!found.ok) {
    const { presentation } = found.error;
    return { kind: presentation === 'relogin' || presentation === 'forbidden' ? presentation : 'unavailable' };
  }
  return { kind: 'ok', people: found.value.users.map((user) => ({ prn: user.prn, name: user.displayName, email: user.email })) };
}
