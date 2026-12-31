// SPDX-License-Identifier: Apache-2.0
//
// The IAM reads of the access card of an external agent (SMA-1073): who has the role `agent_user` at this
// agent or at its organization.
//
// IAM matches `scope_prn` exactly, so the organization needs a read of its own. Each list is read one time
// for people and one time for service accounts, because a grant does not say what its principal is.
//
// The list of the agent decides if the card shows. The list of the organization, the names and mayI() do
// not: a failed read of the organization gives `organizationKnown: false`, and a missing name gives the PRN.
// mayI() is cosmetic and fails open. IAM decides at each write.
import 'server-only';
import { callIam, cedarCapabilityOf, organizationPrn, type IamClients, type IamResult, type MayI } from '@paigasus/console-core';
import type { ServiceState } from '@paigasus/discovery/types';
import { PrincipalKind } from '@paigasus/sdk/iam/types';
import { agentPrn } from '../../../../../../../lib/agent-prn';
import { readBounded } from '../../../../../../../lib/bounded-read';
import type { AccessRow, AccessView } from './access-state';
import { AGENT_USER_ROLE } from './access-role';

export type ReadAccessDeps = {
  /** The IAM discovery state of this request. */
  readonly iam: ServiceState;
  readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>;
  readonly serviceAccounts: Pick<IamClients['serviceAccounts'], 'listServiceAccounts'>;
  readonly mayI: MayI;
  /** The email of each person that IAM shows to the caller, else the PRN. It does not throw for a failed read. */
  readonly personLabels: (prns: readonly string[]) => Promise<ReadonlyMap<string, string>>;
};
export type ReadAccessParams = { readonly orgId: string; readonly agentId: string; readonly orgArchived: boolean };

type Grant = { readonly id: string; readonly principalPrn: string; readonly principal: AccessRow['principal'] };
type Grants = { readonly rows: readonly Grant[]; readonly truncated: boolean };

async function grantsAt(authz: ReadAccessDeps['authz'], scopePrn: string): Promise<IamResult<Grants>> {
  const read = (principalKind: PrincipalKind) =>
    readBounded((limit, offset) => callIam(async () => (await authz.listRoleGrants({ scopePrn, roleKey: AGENT_USER_ROLE, principalKind, limit, offset })).grants));
  const [people, accounts] = await Promise.all([read(PrincipalKind.USER), read(PrincipalKind.SERVICE_ACCOUNT)]);
  if (!people.ok) return people;
  if (!accounts.ok) return accounts;
  // An IAM that does not know a filter ignores it, so the rows are checked here too.
  const rows = [...people.value.rows.map((row) => ({ row, principal: 'person' as const })), ...accounts.value.rows.map((row) => ({ row, principal: 'service-account' as const }))]
    .filter(({ row }) => row.roleKey === AGENT_USER_ROLE && row.scopePrn === scopePrn)
    .map(({ row, principal }) => ({ id: row.id, principalPrn: row.principalPrn, principal }));
  return { ok: true, value: { rows, truncated: people.value.truncated || accounts.value.truncated } };
}

/** The names of the service accounts that the organization owns, also of a disabled one. */
async function accountNames(deps: ReadAccessDeps, orgPrn: string): Promise<ReadonlyMap<string, string>> {
  const listed = await readBounded((limit, offset) => callIam(async () => (await deps.serviceAccounts.listServiceAccounts({ ownerPrn: orgPrn, limit, offset })).serviceAccounts));
  return new Map(listed.ok ? listed.value.rows.map((account) => [account.prn, account.name]) : []);
}

const compare = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

export async function readAccess(deps: ReadAccessDeps, params: ReadAccessParams): Promise<AccessView> {
  if (!cedarCapabilityOf(deps.iam)) return { kind: deps.iam.state === 'available' ? 'disabled' : 'unavailable' };
  const { orgId, orgArchived } = params;
  const orgPrn = organizationPrn(orgId);
  const prn = agentPrn(orgId, params.agentId);
  const [agentList, atOrg, mayGrant, mayRevoke] = await Promise.all([grantsAt(deps.authz, prn), grantsAt(deps.authz, orgPrn), deps.mayI('GrantRole', prn), deps.mayI('RevokeRole', prn)]);
  if (!agentList.ok) return agentList.error.presentation === 'forbidden' ? { kind: 'denied' } : { kind: 'error', error: agentList.error };

  const organizationKnown = atOrg.ok && !atOrg.value.truncated;
  const orgGrants = atOrg.ok ? atOrg.value.rows : [];
  const orgPrincipals = new Set(orgGrants.map((grant) => grant.principalPrn));
  const agentPrincipals = new Set(agentList.value.rows.map((grant) => grant.principalPrn));
  // After a cut, a principal of the organization can have a grant at the agent that this read did not get.
  const atAgent = agentList.value.truncated ? null : false;
  const found = [
    ...agentList.value.rows.map((grant) => ({ ...grant, atAgent: true, grantId: grant.id, atOrganization: orgPrincipals.has(grant.principalPrn) ? true : organizationKnown ? false : null })),
    ...orgGrants.filter((grant) => !agentPrincipals.has(grant.principalPrn)).map((grant) => ({ ...grant, atAgent, grantId: null, atOrganization: true })),
  ];
  const [people, accounts] = await Promise.all([
    deps.personLabels(found.filter((row) => row.principal === 'person').map((row) => row.principalPrn)),
    found.some((row) => row.principal === 'service-account') ? accountNames(deps, orgPrn) : new Map<string, string>(),
  ]);
  const rows = found
    .map(({ principalPrn, principal, atAgent, grantId, atOrganization }): AccessRow => ({
      principalPrn,
      name: (principal === 'person' ? people : accounts).get(principalPrn) ?? principalPrn,
      principal,
      atAgent,
      grantId,
      atOrganization,
    }))
    .sort((a, b) => compare(a.name, b.name) || compare(a.principalPrn, b.principalPrn));
  return { kind: 'ok', rows, canGrant: mayGrant && !orgArchived, canRevoke: mayRevoke && !orgArchived, readOnly: orgArchived, truncated: agentList.value.truncated, organizationKnown };
}
