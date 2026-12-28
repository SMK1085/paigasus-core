// SPDX-License-Identifier: Apache-2.0
//
// The loaders of the project routes (spec § 5.2, SMA-931 spec § 7.1). A project PRN holds the org and the
// project, not the team, so [team] is checked through GetProject's team_prn. The PRN comes from the URL:
// an invalid-input answer (IAM's prn-mismatch, the `get_project` handler in tenancy.rs) is a 404 (T18.a).
import 'server-only';
import { callIam, isUuid, loadToolGrant, projectPrn, teamPrn, toolPoliciesCapabilityOf, type IamClients, type MayI, type ToolGrantDeps, type ToolGrantView } from '@paigasus/console-core';
import type { ServiceState } from '@paigasus/discovery/types';
import { loadMemberRows, type MemberRowsDeps } from '../../../../../_members/load';
import { memberCountLabel } from '../../../../../_members/model';
import type { NodeAccess } from '../../../../../node-tabs';
import { sameNode, type NodeResult } from '../../../../../node-ref';
import { lifecycleOf, lifecycleView } from '../../../../../../node-status';
import type { OverviewData } from '../../../../load';
import type { TeamNode } from '../../load';

export type ProjectNode = TeamNode & { readonly projectId: string };

/** The node here is the PROJECT: `prn`, `name`, `slug` and `lifecycle` are the project's; the ids are from the URL. */
export async function loadProject(
  deps: { readonly tenancy: Pick<IamClients['tenancy'], 'getProject'> },
  params: { readonly org: string; readonly team: string; readonly project: string },
): Promise<NodeResult<ProjectNode>> {
  if (!isUuid(params.org) || !isUuid(params.team) || !isUuid(params.project)) return { kind: 'not-found' };
  const orgId = params.org.toLowerCase();
  const teamId = params.team.toLowerCase();
  const projectId = params.project.toLowerCase();
  const prn = projectPrn(orgId, projectId);
  const got = await callIam(() => deps.tenancy.getProject({ prn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const project = got.value.project;
  if (project === undefined || !sameNode(project.teamPrn, 'team', teamId) || !sameNode(project.orgPrn, 'organization', orgId)) return { kind: 'not-found' };
  return { kind: 'ok', node: { orgId, teamId, projectId, prn, name: project.name, slug: project.slug, lifecycle: lifecycleOf(project) } };
}

/** The permission questions of a project node (SMA-1097). They select the tabs and the overview rows. */
export async function loadProjectAccess(deps: { readonly mayI: MayI; readonly iam: ServiceState }, node: ProjectNode): Promise<NodeAccess> {
  const [rename, archive, restore, canListMembers, tools] = await Promise.all([
    deps.mayI('RenameProject', node.prn),
    deps.mayI('ArchiveProject', node.prn),
    deps.mayI('RestoreProject', node.prn),
    deps.mayI('ListMemberships', node.prn),
    // Without the capability the tab is hidden and IAM gets no question.
    toolPoliciesCapabilityOf(deps.iam) ? deps.mayI('ReadToolGrants', node.prn) : false,
  ]);
  // A project has no child list.
  return { settings: rename || archive || restore, members: canListMembers, childList: { tab: false, list: false }, tools };
}

export async function loadProjectOverview(deps: MemberRowsDeps & { readonly tenancy: Pick<IamClients['tenancy'], 'listMemberships'>; readonly mayI: MayI }, node: ProjectNode): Promise<OverviewData> {
  const access = await loadProjectAccess(deps, node);
  let memberCount: string | null = null;
  if (access.members) {
    const loaded = await loadMemberRows(deps, node.prn);
    if (loaded.ok) memberCount = memberCountLabel(loaded.value.rows.length, loaded.value.truncated);
  }
  return { general: access.settings, members: { shown: access.members, count: memberCount }, children: { shown: false, count: null }, tools: access.tools };
}

/** The Tools tab of a project (SMA-917). ManageToolGrants is asked at the PARENT, the team. */
export async function loadProjectTools(deps: ToolGrantDeps, node: ProjectNode): Promise<ToolGrantView> {
  return loadToolGrant(deps, { subject: { kind: 'node', prn: node.prn }, managePrn: teamPrn(node.orgId, node.teamId), writable: lifecycleView(node.lifecycle) === 'active' });
}

export async function loadProjectGeneral(deps: { readonly mayI: MayI }, node: ProjectNode): Promise<{ canRename: boolean; canArchive: boolean; canRestore: boolean }> {
  const [canRename, canArchive, canRestore] = await Promise.all([deps.mayI('RenameProject', node.prn), deps.mayI('ArchiveProject', node.prn), deps.mayI('RestoreProject', node.prn)]);
  return { canRename, canArchive, canRestore };
}
