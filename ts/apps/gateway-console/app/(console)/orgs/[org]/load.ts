// SPDX-License-Identifier: Apache-2.0
//
// The loader of /gateway/orgs/[org] (SMA-636 spec § 4.2). URLs use UUIDs because a PRN holds no
// slug. GetOrganization comes first: when IAM denies it, the page is the 403 view and nothing else
// runs. The PRN comes from the URL, so an invalid-input answer (IAM's prn-mismatch) or a not-found
// answer means the URL names no such node: not-found.
//
// Then, in parallel: the Projects list — ListTeams (limit 51), then ListProjects (limit 51) for
// each SHOWN team, at most 8 calls in flight — since SMA-676, the "Model access for people"
// section (people-model-access/load.ts), and, since SMA-1095, the numbers of the stat cards
// (stats.ts). Any such failure is that section's or that card's own; the page stays 200. The
// service accounts are on the API keys page (keys/load.ts).
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, isUuid, organizationPrn, parseTenancyPrn, type IamClients, type IamResult } from '@paigasus/console-core';
import { mapWithLimit } from '../../../../lib/concurrency';
import { REQUEST_LIMIT, pageOf } from '../../../../lib/paging';
import { lifecycleOf, lifecycleView, type NodeLifecycle } from '../../node-status';
import { loadPeopleModelAccess, type PeopleModelAccessDeps } from '../../people-model-access/load';
import type { PeopleModelAccessView } from '../../people-model-access/view';
import { loadOrganizationStats, type OrganizationStats, type OrganizationStatsDeps } from './stats';

/** § 4.2: the org page makes at most this many ListProjects calls at once. */
export const PROJECT_CALLS_IN_FLIGHT = 8;

type Tenancy = IamClients['tenancy'];
type ProjectsAnswer = Awaited<ReturnType<Tenancy['listProjects']>>;

export type SettingsParams = { readonly saOffset: number; readonly keyOffset: number; readonly sa: string | null; readonly tools: string | null };

export type ProjectLink = { readonly projectId: string | null; readonly name: string; readonly slug: string };
export type TeamGroup = { readonly teamId: string | null; readonly name: string; readonly projects: readonly ProjectLink[]; readonly moreProjects: boolean };
export type ProjectsView = { readonly kind: 'error'; readonly error: PaigasusError } | { readonly kind: 'ok'; readonly teams: readonly TeamGroup[]; readonly moreTeams: boolean };

export type OrganizationSettings =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | {
      readonly kind: 'ok';
      readonly orgId: string;
      readonly orgPrn: string;
      readonly organization: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle };
      readonly projects: ProjectsView;
      readonly people: PeopleModelAccessView;
      readonly stats: OrganizationStats;
    };

/** The page head both the org page and the playground page load first (SMA-635 spec § 6.1). */
export type OrganizationHead =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly orgId: string; readonly orgPrn: string; readonly organization: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle } };

export type OrganizationSettingsDeps = PeopleModelAccessDeps & OrganizationStatsDeps & { readonly tenancy: Pick<Tenancy, 'getOrganization' | 'listTeams' | 'listProjects'> };

function idOf(prn: string, kind: 'team' | 'project'): string | null {
  const ref = parseTenancyPrn(prn);
  return ref?.kind === kind ? ref.id.toLowerCase() : null;
}

/** The links one ListProjects answer to a REQUEST_LIMIT request gives: the rows shown, and whether more exist. */
export function projectLinks(received: ProjectsAnswer['projects']): { readonly projects: readonly ProjectLink[]; readonly moreProjects: boolean } {
  const page = pageOf(received, 0);
  return { projects: page.rows.map((project) => ({ projectId: idOf(project.prn, 'project'), name: project.name, slug: project.slug })), moreProjects: page.nextOffset !== null };
}

function failure<T>(results: readonly IamResult<T>[]): PaigasusError | null {
  for (const result of results) {
    if (!result.ok) return result.error;
  }
  return null;
}

async function loadProjects(tenancy: Pick<Tenancy, 'listTeams' | 'listProjects'>, orgPrn: string): Promise<ProjectsView> {
  const teams = await callIam(() => tenancy.listTeams({ orgPrn, limit: REQUEST_LIMIT, offset: 0n }));
  if (!teams.ok) return { kind: 'error', error: teams.error };
  const shown = pageOf(teams.value.teams, 0);
  const lists = await mapWithLimit(shown.rows, PROJECT_CALLS_IN_FLIGHT, (team) => callIam(() => tenancy.listProjects({ teamPrn: team.prn, limit: REQUEST_LIMIT, offset: 0n })));
  const failed = failure(lists);
  if (failed !== null) return { kind: 'error', error: failed };
  const groups = shown.rows.map((team, index): TeamGroup => {
    const list = lists[index];
    const received: ProjectsAnswer['projects'] = list?.ok === true ? list.value.projects : [];
    return { teamId: idOf(team.prn, 'team'), name: team.name, ...projectLinks(received) };
  });
  return { kind: 'ok', teams: groups, moreTeams: shown.nextOffset !== null };
}

/**
 * The URL's UUID and GetOrganization: a value that is not a UUID, an invalid-input answer (IAM's
 * prn-mismatch) and a not-found answer are all not-found; any other failure is the page's error,
 * which PageError renders as the 403 view for a denial.
 */
export async function loadOrganizationHead(tenancy: Pick<Tenancy, 'getOrganization'>, org: string): Promise<OrganizationHead> {
  if (!isUuid(org)) return { kind: 'not-found' };
  const orgId = org.toLowerCase();
  const orgPrn = organizationPrn(orgId);
  const got = await callIam(() => tenancy.getOrganization({ prn: orgPrn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' || got.error.presentation === 'not-found' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const organization = got.value.organization;
  if (organization === undefined) return { kind: 'not-found' };
  return { kind: 'ok', orgId, orgPrn, organization: { name: organization.name, slug: organization.slug, lifecycle: lifecycleOf(organization) } };
}

export async function loadOrganizationSettings(deps: OrganizationSettingsDeps, params: { readonly org: string }): Promise<OrganizationSettings> {
  const head = await loadOrganizationHead(deps.tenancy, params.org);
  if (head.kind !== 'ok') return head;
  // SMA-676: the people section runs in parallel with the Projects list and the stat numbers. D14:
  // controls need the org and its ancestors active, which is the lifecycle view's 'active'.
  const lifecycle = lifecycleView(head.organization.lifecycle);
  const [projects, people, stats] = await Promise.all([
    loadProjects(deps.tenancy, head.orgPrn),
    loadPeopleModelAccess(deps, { orgPrn: head.orgPrn, orgActive: lifecycle === 'active' }),
    loadOrganizationStats(deps, { prn: head.orgPrn, archived: lifecycle === 'archived' || lifecycle === 'archived-parent' }),
  ]);
  return { kind: 'ok', orgId: head.orgId, orgPrn: head.orgPrn, organization: head.organization, projects, people, stats };
}
