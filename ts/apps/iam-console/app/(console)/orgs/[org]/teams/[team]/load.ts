// SPDX-License-Identifier: Apache-2.0
//
// The loaders of the team routes (spec § 5.2, SMA-931 spec § 7.1). `loadTeam` comes first on every route:
// when IAM denies it, the page is the 403 view and nothing else runs. The PRN comes from the URL, so an
// invalid-input answer (IAM's prn-mismatch, the `get_team` handler in tenancy.rs) means that the URL names
// no such node (ruling T18.a). `sameNode` is a second guard for the organization.
import 'server-only';
import { PAGE_SIZE, childCountLabel, nextOffset } from '../../../../../../lib/paging';
import {
  callIam,
  isUuid,
  loadToolGrant,
  organizationPrn,
  parseTenancyPrn,
  teamPrn,
  toolPoliciesCapabilityOf,
  type IamClients,
  type IamResult,
  type MayI,
  type ToolGrantDeps,
  type ToolGrantView,
} from '@paigasus/console-core';
import type { ServiceState } from '@paigasus/discovery/types';
import { loadMemberRows, type MemberRowsDeps } from '../../../_members/load';
import { memberCountLabel } from '../../../_members/model';
import type { NodeAccess } from '../../../node-tabs';
import { sameNode, type NodeResult } from '../../../node-ref';
import { lifecycleOf, lifecycleView, type NodeLifecycle } from '../../../../node-status';
import type { OrganizationNode, OverviewData } from '../../load';

export type TeamNode = OrganizationNode & { readonly teamId: string };
export type ProjectRow = { readonly prn: string; readonly projectId: string | null; readonly slug: string; readonly name: string; readonly lifecycle: NodeLifecycle };
export type ProjectList = { readonly rows: readonly ProjectRow[]; readonly offset: number; readonly nextOffset: number | null };

/** The node here is the TEAM: `prn`, `name`, `slug` and `lifecycle` are the team's; `orgId` is from the URL. */
export async function loadTeam(deps: { readonly tenancy: Pick<IamClients['tenancy'], 'getTeam'> }, params: { readonly org: string; readonly team: string }): Promise<NodeResult<TeamNode>> {
  if (!isUuid(params.org) || !isUuid(params.team)) return { kind: 'not-found' };
  const orgId = params.org.toLowerCase();
  const teamId = params.team.toLowerCase();
  const prn = teamPrn(orgId, teamId);
  const got = await callIam(() => deps.tenancy.getTeam({ prn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const team = got.value.team;
  if (team === undefined || !sameNode(team.orgPrn, 'organization', orgId)) return { kind: 'not-found' };
  return { kind: 'ok', node: { orgId, teamId, prn, name: team.name, slug: team.slug, lifecycle: lifecycleOf(team) } };
}

/** The permission questions of a team node (SMA-1097). They select the tabs and the overview rows. */
export async function loadTeamAccess(deps: { readonly mayI: MayI; readonly iam: ServiceState }, node: TeamNode): Promise<NodeAccess> {
  const [rename, archive, restore, canListMembers, canListProjects, canCreateProject, tools] = await Promise.all([
    deps.mayI('RenameTeam', node.prn),
    deps.mayI('ArchiveTeam', node.prn),
    deps.mayI('RestoreTeam', node.prn),
    deps.mayI('ListMemberships', node.prn),
    deps.mayI('ListProjects', node.prn),
    deps.mayI('CreateProject', node.prn),
    // Without the capability the tab is hidden and IAM gets no question.
    toolPoliciesCapabilityOf(deps.iam) ? deps.mayI('ReadToolGrants', node.prn) : false,
  ]);
  return { settings: rename || archive || restore, members: canListMembers, childList: { tab: canListProjects || canCreateProject, list: canListProjects }, tools };
}

export async function loadTeamOverview(
  deps: MemberRowsDeps & { readonly tenancy: Pick<IamClients['tenancy'], 'listProjects' | 'listMemberships'>; readonly mayI: MayI },
  node: TeamNode,
): Promise<OverviewData> {
  const access = await loadTeamAccess(deps, node);
  const projectsShown = access.childList.tab;
  // A hidden row reads no list. A count that fails shows no count, and the row stays.
  const projects = projectsShown ? await callIam(() => deps.tenancy.listProjects({ teamPrn: node.prn, limit: PAGE_SIZE, offset: 0n })) : null;
  let memberCount: string | null = null;
  if (access.members) {
    const loaded = await loadMemberRows(deps, node.prn);
    if (loaded.ok) memberCount = memberCountLabel(loaded.value.rows.length, loaded.value.truncated);
  }
  return {
    general: access.settings,
    members: { shown: access.members, count: memberCount },
    children: { shown: projectsShown, count: projects?.ok === true ? childCountLabel(projects.value.projects.length, 'project') : null },
    tools: access.tools,
  };
}

/** The Tools tab of a team (SMA-917). ManageToolGrants is asked at the PARENT, the organization. */
export async function loadTeamTools(deps: ToolGrantDeps, node: TeamNode): Promise<ToolGrantView> {
  return loadToolGrant(deps, { subject: { kind: 'node', prn: node.prn }, managePrn: organizationPrn(node.orgId), writable: lifecycleView(node.lifecycle) === 'active' });
}

export async function loadTeamGeneral(deps: { readonly mayI: MayI }, node: TeamNode): Promise<{ canRename: boolean; canArchive: boolean; canRestore: boolean }> {
  const [canRename, canArchive, canRestore] = await Promise.all([deps.mayI('RenameTeam', node.prn), deps.mayI('ArchiveTeam', node.prn), deps.mayI('RestoreTeam', node.prn)]);
  return { canRename, canArchive, canRestore };
}

export async function loadProjectList(
  deps: { readonly tenancy: Pick<IamClients['tenancy'], 'listProjects'>; readonly mayI: MayI },
  node: TeamNode,
  offset: number,
): Promise<{ projects: IamResult<ProjectList>; canCreateProject: boolean }> {
  const [projects, canCreateProject] = await Promise.all([
    callIam(() => deps.tenancy.listProjects({ teamPrn: node.prn, limit: PAGE_SIZE, offset: BigInt(offset) })),
    deps.mayI('CreateProject', node.prn),
  ]);
  const list: IamResult<ProjectList> = projects.ok
    ? {
        ok: true,
        value: {
          rows: projects.value.projects.map((project): ProjectRow => {
            const ref = parseTenancyPrn(project.prn);
            return { prn: project.prn, projectId: ref?.kind === 'project' ? ref.id.toLowerCase() : null, slug: project.slug, name: project.name, lifecycle: lifecycleOf(project) };
          }),
          offset,
          nextOffset: nextOffset(offset, projects.value.projects.length),
        },
      }
    : projects;
  return { projects: list, canCreateProject };
}
