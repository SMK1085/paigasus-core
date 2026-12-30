// SPDX-License-Identifier: Apache-2.0
//
// /iam/users/[user] (SMA-1118, design section 5): one user for Root, read-only. IAM has no `GetUser` over
// gRPC, so `BatchGetUsers` with no scope finds the person and `FindUserByEmail` gives the identities.
// Four reads then run in parallel. Each one has its own result, so a failure stays in its card. The
// number of calls does not depend on the number of rows that the page shows.
import 'server-only';
import { callIam, cedarCapabilityOf, parsePrincipalPrn, parseTenancyPrn, principalPrn, type IamClients, type IamResult } from '@paigasus/console-core';
import type { ServiceState } from '@paigasus/discovery/types';
import { readBounded } from '../../../../lib/bounded-read';
import { timestampIso } from '../../../../lib/time';
import { toUserRow, type UserRow } from '../../../../lib/users';

export type Identity = { readonly id: string; readonly issuer: string; readonly subject: string; readonly linkedAt: string | null };
/** null when IAM answered with another user for this email, or the user has no email. */
export type Identities = { readonly createdAt: string | null; readonly identities: readonly Identity[] } | null;
export type GrantRow = { readonly id: string; readonly roleKey: string; readonly scopePrn: string };
export type MembershipRow = { readonly id: string; readonly nodePrn: string; readonly since: string | null };
export type Cut<T> = { readonly rows: readonly T[]; readonly truncated: boolean };
export type UserPageData = {
  readonly user: UserRow;
  readonly identities: IamResult<Identities>;
  /** null when IAM does not report `iam.authz.cedar`: it then has no ListRoleGrants. */
  readonly grants: IamResult<readonly GrantRow[] | null>;
  readonly memberships: IamResult<Cut<MembershipRow>>;
  /** Organization id to name. */
  readonly orgNames: IamResult<ReadonlyMap<string, string>>;
};
export type UserPageDeps = {
  readonly users: Pick<IamClients['users'], 'batchGetUsers' | 'findUserByEmail'>;
  readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>;
  readonly tenancy: Pick<IamClients['tenancy'], 'listMemberships' | 'listOrganizations'>;
  readonly iam: ServiceState;
};

async function readIdentities(users: UserPageDeps['users'], email: string, id: string): Promise<IamResult<Identities>> {
  if (email === '') return { ok: true, value: null };
  const result = await callIam(() => users.findUserByEmail({ email }));
  if (!result.ok) return result;
  const found = result.value.user;
  // The call finds by email, so the answer can be another person. Their identities must not show here.
  if (found === undefined || parsePrincipalPrn(found.prn)?.id !== id) return { ok: true, value: null };
  return {
    ok: true,
    value: {
      createdAt: timestampIso(found.audit?.createdAt),
      identities: found.externalIdentities.map((identity) => ({ id: identity.id, issuer: identity.issuer, subject: identity.subject, linkedAt: timestampIso(identity.audit?.createdAt) })),
    },
  };
}

/** A request with only a principal returns every grant (authz proto, ListRoleGrantsRequest, D6). */
async function readGrants(authz: UserPageDeps['authz'], iam: ServiceState, prn: string): Promise<IamResult<readonly GrantRow[] | null>> {
  // As on the Members pages: with no capability, or with a degraded IAM, the console makes no call.
  if (!cedarCapabilityOf(iam)) return { ok: true, value: null };
  const result = await callIam(() => authz.listRoleGrants({ principalPrn: prn }));
  if (!result.ok) return result;
  return { ok: true, value: result.value.grants.map((grant) => ({ id: grant.id, roleKey: grant.roleKey, scopePrn: grant.scopePrn })) };
}

async function readMemberships(tenancy: UserPageDeps['tenancy'], prn: string): Promise<IamResult<Cut<MembershipRow>>> {
  return readBounded((limit, offset) =>
    callIam(async () => {
      const { memberships } = await tenancy.listMemberships({ filter: { case: 'principalPrn', value: prn }, limit, offset });
      return memberships.map((membership) => ({ id: membership.id, nodePrn: membership.nodePrn, since: timestampIso(membership.audit?.createdAt) }));
    }),
  );
}

/** A list cut at the cap gives no name for the rest. The page then shows the id of those organizations. */
async function readOrgNames(tenancy: UserPageDeps['tenancy']): Promise<IamResult<ReadonlyMap<string, string>>> {
  const result = await readBounded((limit, offset) => callIam(async () => (await tenancy.listOrganizations({ limit, offset })).organizations));
  if (!result.ok) return result;
  const names = new Map<string, string>();
  for (const organization of result.value.rows) {
    const ref = parseTenancyPrn(organization.prn);
    if (ref !== null) names.set(ref.orgId, organization.name);
  }
  return { ok: true, value: names };
}

/** `null` in `value` means that no user has this id. `userId` must be a UUID. */
export async function loadUserPage(deps: UserPageDeps, userId: string): Promise<IamResult<UserPageData | null>> {
  const prn = principalPrn(userId);
  const id = userId.toLowerCase();
  const found = await callIam(() => deps.users.batchGetUsers({ scopePrn: '', principalPrns: [prn] }));
  if (!found.ok) return found;
  // A service account and an unknown id give no user.
  const summary = found.value.users.find((user) => parsePrincipalPrn(user.prn)?.id === id);
  if (summary === undefined) return { ok: true, value: null };
  const user = toUserRow(summary);

  const [identities, grants, memberships, orgNames] = await Promise.all([
    readIdentities(deps.users, user.email, id),
    readGrants(deps.authz, deps.iam, prn),
    readMemberships(deps.tenancy, prn),
    readOrgNames(deps.tenancy),
  ]);
  return { ok: true, value: { user, identities, grants, memberships, orgNames } };
}
