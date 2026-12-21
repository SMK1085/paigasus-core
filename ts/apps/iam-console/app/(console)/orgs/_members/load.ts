// SPDX-License-Identifier: Apache-2.0
//
// The members loader (SMA-931 spec § 7.3). `loadMemberRows` reads the memberships and the role grants of a
// node and merges them (steps 1-3). `loadMembersPage` adds the user names, the filter, the sort, the page
// slice and the `mayI` questions. All IAM calls go through `callIam`.
import 'server-only';
import type { ServiceState } from '@paigasus/discovery/types';
import { PrincipalKind } from '@paigasus/sdk/iam/types';
import { ROOT_PRN, callIam, cedarCapabilityOf, organizationPrn, parseTenancyPrn, type IamClients, type IamResult, type MayI } from '@paigasus/console-core';
import { readBounded } from '../../../../lib/bounded-read';
import { PAGE_SIZE } from '../../../../lib/paging';
import { toUserRow, type UserRow } from '../../../../lib/users';
import { filterInvites, toInviteRow, type InviteRow } from './invites';
import { adminCount, filterMembers, mergeMembers, roleChoices, rowAffordances, sortMembers, withUsers, type MemberRow, type MergeInput, type RoleFilter, type RowAffordances } from './model';
import type { NodeLevel } from './roles';

/** BatchGetUsers takes at most 200 PRNs a call. */
export const BATCH_GET_MAX = 200;

export type MembersNode = { readonly level: NodeLevel; readonly prn: string; readonly name: string; readonly path: string };

export type MemberRowsDeps = {
  readonly tenancy: Pick<IamClients['tenancy'], 'listMemberships'>;
  readonly authz: Pick<IamClients['authz'], 'listRoleGrants'>;
  readonly iam: ServiceState;
};

export type MemberRows = { readonly rows: readonly MemberRow[]; readonly truncated: boolean; readonly rolesKnown: boolean; readonly grantApi: boolean };

/** Steps 1-3: memberships (a failure is the result), grants (a failure is only `rolesKnown = false`), merge. */
export async function loadMemberRows(deps: MemberRowsDeps, nodePrn: string): Promise<IamResult<MemberRows>> {
  const grantApi = cedarCapabilityOf(deps.iam);
  const readMemberships = (principalKind: PrincipalKind) =>
    readBounded((limit, offset) => callIam(async () => (await deps.tenancy.listMemberships({ filter: { case: 'nodePrn', value: nodePrn }, principalKind, limit, offset })).memberships));
  const readGrants = (principalKind: PrincipalKind) =>
    readBounded((limit, offset) => callIam(async () => (await deps.authz.listRoleGrants({ scopePrn: nodePrn, principalKind, limit, offset })).grants));
  const [userMemberships, saMemberships, userGrants, saGrants] = await Promise.all([
    readMemberships(PrincipalKind.USER),
    readMemberships(PrincipalKind.SERVICE_ACCOUNT),
    grantApi ? readGrants(PrincipalKind.USER) : Promise.resolve(null),
    grantApi ? readGrants(PrincipalKind.SERVICE_ACCOUNT) : Promise.resolve(null),
  ]);
  if (!userMemberships.ok) return userMemberships;
  if (!saMemberships.ok) return saMemberships;

  let grantLists: MergeInput['grants'] = null;
  let grantsTruncated = false;
  if (userGrants?.ok === true && saGrants?.ok === true) {
    grantLists = { user: [...userGrants.value.rows], 'service-account': [...saGrants.value.rows] };
    grantsTruncated = userGrants.value.truncated || saGrants.value.truncated;
    // A grant list cut at the cap is partial: a row with no grant may hold one past the cap. Roles are then
    // unknown, as for a failed read (spec § 7.3). `truncated` stays true, so the cap notice still shows.
    if (grantsTruncated) grantLists = null;
  }
  const rows = mergeMembers({
    memberships: { user: [...userMemberships.value.rows], 'service-account': [...saMemberships.value.rows] },
    grants: grantLists,
  });
  return {
    ok: true,
    value: {
      rows,
      truncated: userMemberships.value.truncated || saMemberships.value.truncated || grantsTruncated,
      rolesKnown: grantLists !== null,
      grantApi,
    },
  };
}

export type MembersPageDeps = MemberRowsDeps & {
  readonly users: Pick<IamClients['users'], 'batchGetUsers'>;
  readonly invitations: Pick<IamClients['invitations'], 'listInvitations'>;
  readonly mayI: MayI;
  readonly callerPrn: string | null;
};

export type InvitesView = { readonly rows: readonly InviteRow[]; readonly unavailable: boolean; readonly truncated: boolean; readonly canCancel: boolean; readonly canRenew: boolean };

/** The invite capability: IAM is available and reports `iam.invitation.links` (SMA-974 spec § 9.2). An IAM with only `iam.invitations` has no link, so the section is hidden and no call runs. */
function inviteCapabilityOf(iam: ServiceState): boolean {
  return iam.state === 'available' && iam.capabilities.includes('iam.invitation.links');
}

export type MembersQuery = { readonly q: string; readonly role: RoleFilter; readonly offset: number };

export type MembersPageView = {
  readonly node: MembersNode;
  readonly rows: readonly (MemberRow & { readonly actions: RowAffordances })[];
  readonly offset: number;
  readonly nextOffset: number | null;
  /** All merged rows. */
  readonly total: number;
  readonly roleChoices: readonly string[];
  readonly notices: { readonly truncated: boolean; readonly rolesUnavailable: boolean; readonly namesUnavailable: boolean };
  /**
   * `invite`: IAM gives invite links and the page can give a role (capability and `withRole`). The page then shows the invite dialog.
   * `orgPicker`: the page is a team or project and the caller may list its parent org, so the dialog also adds a member of that org.
   */
  readonly add: { readonly allowed: boolean; readonly withRole: boolean; readonly invite: boolean; readonly orgPicker: boolean };
  /** The "Invited" section. `null`: IAM has no invite capability, so no call ran. */
  readonly invites: InvitesView | null;
  readonly canSearchAll: boolean;
  readonly level: NodeLevel;
  readonly query: MembersQuery;
};

/** The row type of `MembersPageView['rows']`. */
export type MemberRowView = MembersPageView['rows'][number];

function chunks<T>(items: readonly T[], size: number): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += size) out.push(items.slice(i, i + size));
  return out;
}

export async function loadMembersPage(deps: MembersPageDeps, node: MembersNode, query: MembersQuery): Promise<IamResult<MembersPageView>> {
  const inviteCapability = inviteCapabilityOf(deps.iam);
  // A team or project has a parent org. The org picker asks whether the caller may list the members of that org.
  const parentOrg = node.level === 'organization' ? null : parseTenancyPrn(node.prn);
  const [loaded, invitesRead, canAttach, canDetach, canGrant, canRevoke, canSearchAll, canListOrg] = await Promise.all([
    loadMemberRows(deps, node.prn),
    // A failed invite read must not break the member table: its result is kept apart from `loaded`.
    inviteCapability ? readBounded((limit, offset) => callIam(async () => (await deps.invitations.listInvitations({ nodePrn: node.prn, limit, offset })).invitations)) : Promise.resolve(null),
    deps.mayI('AttachMembership', node.prn),
    deps.mayI('DetachMembership', node.prn),
    deps.mayI('GrantRole', node.prn),
    deps.mayI('RevokeRole', node.prn),
    deps.mayI('SearchUsers', ROOT_PRN),
    parentOrg === null ? Promise.resolve(false) : deps.mayI('ListMemberships', organizationPrn(parentOrg.orgId)),
  ]);
  if (!loaded.ok) return loaded;
  const { rows: merged, truncated, rolesKnown, grantApi } = loaded.value;

  // Step 4: name the user rows, in chunks of BATCH_GET_MAX, in parallel.
  const userPrns = merged.filter((row) => row.kind === 'user').map((row) => row.principalPrn);
  const found = new Map<string, UserRow>();
  const lookedUp = new Set<string>();
  let namesUnavailable = false;
  const answers = await Promise.all(
    chunks(userPrns, BATCH_GET_MAX).map(async (principalPrns) => ({
      principalPrns,
      result: await callIam(() => deps.users.batchGetUsers({ scopePrn: node.prn, principalPrns })),
    })),
  );
  for (const { principalPrns, result } of answers) {
    if (!result.ok) {
      namesUnavailable = true;
      continue;
    }
    for (const prn of principalPrns) lookedUp.add(prn);
    for (const summary of result.value.users) found.set(summary.prn, toUserRow(summary));
  }
  const named = withUsers(merged, found, lookedUp);

  // Step 5: filter, sort, slice. A role filter that the page cannot show or clear is ignored: with no
  // role data, or with a role key that is not one of the level's choices, the filter is "all".
  const inviteRows = invitesRead?.ok === true ? invitesRead.value.rows.map(toInviteRow) : [];
  const choices = [...new Set([...roleChoices(named), ...inviteRows.map((row) => row.roleKey)])].sort();
  const role: RoleFilter = !rolesKnown || (query.role.kind === 'role' && !choices.includes(query.role.roleKey)) ? { kind: 'all' } : query.role;
  const filtered = sortMembers(filterMembers(named, query.q, role));
  const slice = filtered.slice(query.offset, query.offset + PAGE_SIZE);
  const withRole = grantApi && rolesKnown && canGrant;
  const context = {
    level: node.level,
    rolesKnown,
    grantApi,
    canGrant,
    canRevoke,
    canDetach,
    isPlatformAdmin: canSearchAll,
    callerPrn: deps.callerPrn,
    adminCount: adminCount(named, node.level),
  };
  return {
    ok: true,
    value: {
      node,
      rows: slice.map((row) => ({ ...row, actions: rowAffordances(row, context) })),
      offset: query.offset,
      nextOffset: filtered.length > query.offset + PAGE_SIZE ? query.offset + PAGE_SIZE : null,
      total: merged.length,
      roleChoices: choices,
      notices: { truncated, rolesUnavailable: !rolesKnown, namesUnavailable },
      add: { allowed: canAttach, withRole, invite: inviteCapability && withRole, orgPicker: canListOrg },
      invites:
        invitesRead === null
          ? null
          : { rows: filterInvites(inviteRows, query.q, role), unavailable: !invitesRead.ok, truncated: invitesRead.ok && invitesRead.value.truncated, canCancel: canDetach, canRenew: canAttach },
      canSearchAll,
      level: node.level,
      query: { ...query, role },
    },
  };
}
