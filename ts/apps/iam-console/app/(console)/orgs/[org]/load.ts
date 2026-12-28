// SPDX-License-Identifier: Apache-2.0
//
// The loaders of the organization routes (spec § 5.2, SMA-931 spec § 7.1). URLs use UUIDs because a PRN
// holds no slug. `loadOrganization` comes first on every route: when IAM denies it, the page is the 403
// view and nothing else runs. The PRN comes from the URL, so an invalid-input answer (IAM's prn-mismatch,
// the `get_organization` handler in adapters/grpc/tenancy.rs) means that the URL names no such node.
import 'server-only';
import { PAGE_SIZE, childCountLabel, nextOffset } from '../../../../lib/paging';
import { callIam, isUuid, organizationPrn, parseTenancyPrn, type IamClients, type IamResult, type MayI } from '@paigasus/console-core';
import { lifecycleOf, type NodeLifecycle } from '../../node-status';
import { loadMemberRows, type MemberRowsDeps } from '../_members/load';
import { memberCountLabel } from '../_members/model';
import type { NodeAccess } from '../node-tabs';
import type { NodeResult } from '../node-ref';

export type TeamRow = { readonly prn: string; readonly teamId: string | null; readonly slug: string; readonly name: string; readonly lifecycle: NodeLifecycle };
export type TeamList = { readonly rows: readonly TeamRow[]; readonly offset: number; readonly nextOffset: number | null };
export type OrganizationNode = { readonly orgId: string; readonly prn: string; readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle };

export async function loadOrganization(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'getOrganization'> }, params: { readonly org: string }): Promise<NodeResult<OrganizationNode>> {
  if (!isUuid(params.org)) return { kind: 'not-found' };
  const orgId = params.org.toLowerCase();
  const prn = organizationPrn(orgId);
  const got = await callIam(() => deps.tenancy.getOrganization({ prn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const organization = got.value.organization;
  if (organization === undefined) return { kind: 'not-found' };
  return { kind: 'ok', node: { orgId, prn, name: organization.name, slug: organization.slug, lifecycle: lifecycleOf(organization) } };
}

export type OverviewData = {
  readonly general: boolean;
  readonly members: { readonly shown: boolean; readonly count: string | null };
  /** `shown`: the caller may list or create the children. `count` is separate: a failed count read hides no usable row. */
  readonly children: { readonly shown: boolean; readonly count: string | null };
  /** The Tools row (SMA-917). The organization has no Tools page, so its overview gives false. */
  readonly tools: boolean;
};

/** The permission questions of an organization node (SMA-1097). They select the tabs and the overview rows. */
export async function loadOrganizationAccess(deps: { readonly mayI: MayI }, node: OrganizationNode): Promise<NodeAccess> {
  const [rename, archive, restore, canListMembers, canListTeams, canCreateTeam] = await Promise.all([
    deps.mayI('RenameOrganization', node.prn),
    deps.mayI('ArchiveOrganization', node.prn),
    deps.mayI('RestoreOrganization', node.prn),
    deps.mayI('ListMemberships', node.prn),
    deps.mayI('ListTeams', node.prn),
    deps.mayI('CreateTeam', node.prn),
  ]);
  // The organization has no Tools page.
  return { settings: rename || archive || restore, members: canListMembers, childList: { tab: canListTeams || canCreateTeam, list: canListTeams }, tools: false };
}

export async function loadOrganizationOverview(
  deps: MemberRowsDeps & { readonly tenancy: Pick<IamClients['tenancy'], 'listTeams' | 'listMemberships'>; readonly mayI: MayI },
  node: OrganizationNode,
): Promise<OverviewData> {
  const access = await loadOrganizationAccess(deps, node);
  const teamsShown = access.childList.tab;
  // A hidden row reads no list. A count that fails shows no count, and the row stays.
  const teams = teamsShown ? await callIam(() => deps.tenancy.listTeams({ orgPrn: node.prn, limit: PAGE_SIZE, offset: 0n })) : null;
  let memberCount: string | null = null;
  if (access.members) {
    const loaded = await loadMemberRows(deps, node.prn);
    if (loaded.ok) memberCount = memberCountLabel(loaded.value.rows.length, loaded.value.truncated);
  }
  return {
    general: access.settings,
    members: { shown: access.members, count: memberCount },
    children: { shown: teamsShown, count: teams?.ok === true ? childCountLabel(teams.value.teams.length, 'team') : null },
    tools: access.tools,
  };
}

export async function loadOrganizationGeneral(deps: { readonly mayI: MayI }, node: OrganizationNode): Promise<{ canRename: boolean; canArchive: boolean; canRestore: boolean }> {
  const [canRename, canArchive, canRestore] = await Promise.all([deps.mayI('RenameOrganization', node.prn), deps.mayI('ArchiveOrganization', node.prn), deps.mayI('RestoreOrganization', node.prn)]);
  return { canRename, canArchive, canRestore };
}

export async function loadTeamList(
  deps: { readonly tenancy: Pick<IamClients['tenancy'], 'listTeams'>; readonly mayI: MayI },
  node: OrganizationNode,
  offset: number,
): Promise<{ teams: IamResult<TeamList>; canCreateTeam: boolean }> {
  const [teams, canCreateTeam] = await Promise.all([callIam(() => deps.tenancy.listTeams({ orgPrn: node.prn, limit: PAGE_SIZE, offset: BigInt(offset) })), deps.mayI('CreateTeam', node.prn)]);
  const list: IamResult<TeamList> = teams.ok
    ? {
        ok: true,
        value: {
          rows: teams.value.teams.map((team): TeamRow => {
            const ref = parseTenancyPrn(team.prn);
            return { prn: team.prn, teamId: ref?.kind === 'team' ? ref.id.toLowerCase() : null, slug: team.slug, name: team.name, lifecycle: lifecycleOf(team) };
          }),
          offset,
          nextOffset: nextOffset(offset, teams.value.teams.length),
        },
      }
    : teams;
  return { teams: list, canCreateTeam };
}
