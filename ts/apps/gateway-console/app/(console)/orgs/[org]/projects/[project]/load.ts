// SPDX-License-Identifier: Apache-2.0
//
// The loader of /gateway/orgs/[org]/projects/[project] (SMA-636 spec § 4.1, § 4.2, D5: a flat
// route with no team segment). The project PRN is built from the URL's organization and project.
// IAM checks authorization first and the PRN second, so a URL that pairs one organization with
// another organization's project answers 403 or 404 and never shows the project (§ 4.1). The
// console does no pairing check of its own.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, isUuid, parseTenancyPrn, projectPrn, type IamClients } from '@paigasus/console-core';
import { lifecycleOf, type NodeLifecycle } from '../../../../node-status';
import { loadServiceAccountSection, type SectionDeps } from '../../../../service-accounts/load';
import type { SectionView } from '../../../../service-accounts/view';
import type { SettingsParams } from '../../load';

export type ProjectSettings =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | {
      readonly kind: 'ok';
      readonly orgId: string;
      readonly projectId: string;
      readonly projectPrn: string;
      readonly project: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle };
      /** The team's UUID from the project's team_prn, and its name when GetTeam answered. */
      readonly team: { readonly id: string | null; readonly name: string | null };
      /** The organization's name when GetOrganization answered, else null. */
      readonly organizationName: string | null;
      readonly section: SectionView;
    };

export type ProjectSettingsDeps = SectionDeps & { readonly tenancy: Pick<IamClients['tenancy'], 'getProject' | 'getTeam' | 'getOrganization'> };

type ProjectMessage = NonNullable<Awaited<ReturnType<IamClients['tenancy']['getProject']>>['project']>;

type ProjectNode =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly orgId: string; readonly projectId: string; readonly prn: string; readonly project: ProjectMessage };

/** GetProject for the URL's organization and project: the first call of each project page. */
async function loadProjectNode(tenancy: Pick<IamClients['tenancy'], 'getProject'>, org: string, projectSegment: string): Promise<ProjectNode> {
  if (!isUuid(org) || !isUuid(projectSegment)) return { kind: 'not-found' };
  const orgId = org.toLowerCase();
  const projectId = projectSegment.toLowerCase();
  const prn = projectPrn(orgId, projectId);

  const got = await callIam(() => tenancy.getProject({ prn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' || got.error.presentation === 'not-found' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const project = got.value.project;
  return project === undefined ? { kind: 'not-found' } : { kind: 'ok', orgId, projectId, prn, project };
}

/** The project's team and organization, each with its name when IAM answered. */
async function loadParents(tenancy: Pick<IamClients['tenancy'], 'getTeam' | 'getOrganization'>, project: ProjectMessage) {
  const teamRef = parseTenancyPrn(project.teamPrn);
  const [team, organization] = await Promise.all([callIam(() => tenancy.getTeam({ prn: project.teamPrn })), callIam(() => tenancy.getOrganization({ prn: project.orgPrn }))]);
  return {
    team: { id: teamRef?.kind === 'team' ? teamRef.id.toLowerCase() : null, name: team.ok ? (team.value.team?.name ?? null) : null },
    organizationName: organization.ok ? (organization.value.organization?.name ?? null) : null,
  };
}

/** The head of the project's Models tab: the settings head without the service accounts. */
export type ProjectHead =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | (Omit<Extract<ProjectSettings, { kind: 'ok' }>, 'section'> & { readonly teamPrn: string; readonly orgPrn: string });

export async function loadProjectHead(tenancy: ProjectSettingsDeps['tenancy'], org: string, project: string): Promise<ProjectHead> {
  const node = await loadProjectNode(tenancy, org, project);
  if (node.kind !== 'ok') return node;
  const { orgId, projectId, prn } = node;
  return {
    kind: 'ok',
    orgId,
    projectId,
    projectPrn: prn,
    teamPrn: node.project.teamPrn,
    orgPrn: node.project.orgPrn,
    project: { name: node.project.name, slug: node.project.slug, lifecycle: lifecycleOf(node.project) },
    ...(await loadParents(tenancy, node.project)),
  };
}

export async function loadProjectSettings(deps: ProjectSettingsDeps, params: SettingsParams & { readonly org: string; readonly project: string }): Promise<ProjectSettings> {
  const node = await loadProjectNode(deps.tenancy, params.org, params.project);
  if (node.kind !== 'ok') return node;
  const { orgId, projectId, prn, project } = node;
  const lifecycle = lifecycleOf(project);

  const [parents, section] = await Promise.all([
    loadParents(deps.tenancy, project),
    loadServiceAccountSection(deps, { ownerPrn: prn, lifecycle, saOffset: params.saOffset, keyOffset: params.keyOffset, sa: params.sa, tools: params.tools }),
  ]);
  return { kind: 'ok', orgId, projectId, projectPrn: prn, project: { name: project.name, slug: project.slug, lifecycle }, ...parents, section };
}
