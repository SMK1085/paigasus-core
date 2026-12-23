// SPDX-License-Identifier: Apache-2.0
//
// The loaders of /gateway/orgs/[org]/teams/[team] (SMA-1019 spec § 5.1). loadTeamHead follows the
// project loader: the team PRN is built from the URL's organization and team, IAM checks it, and a
// URL that pairs one organization with another organization's team never shows the team. The
// console does no pairing check of its own.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, isUuid, organizationPrn, teamPrn, type IamClients } from '@paigasus/console-core';
import { REQUEST_LIMIT } from '../../../../../../lib/paging';
import { lifecycleOf, type NodeLifecycle } from '../../../../node-status';
import { projectLinks, type ProjectLink } from '../../load';

type Tenancy = IamClients['tenancy'];

export type TeamHead =
  | { readonly kind: 'not-found' }
  | { readonly kind: 'error'; readonly error: PaigasusError }
  | {
      readonly kind: 'ok';
      readonly orgId: string;
      readonly teamId: string;
      readonly teamPrn: string;
      readonly team: { readonly name: string; readonly slug: string; readonly lifecycle: NodeLifecycle };
      /** The organization's name when GetOrganization answered, else null. */
      readonly organizationName: string | null;
    };

export type TeamProjectsView = { readonly kind: 'error'; readonly error: PaigasusError } | { readonly kind: 'ok'; readonly projects: readonly ProjectLink[]; readonly moreProjects: boolean };

export async function loadTeamHead(tenancy: Pick<Tenancy, 'getTeam' | 'getOrganization'>, org: string, team: string): Promise<TeamHead> {
  if (!isUuid(org) || !isUuid(team)) return { kind: 'not-found' };
  const orgId = org.toLowerCase();
  const teamId = team.toLowerCase();
  const prn = teamPrn(orgId, teamId);

  const got = await callIam(() => tenancy.getTeam({ prn }));
  if (!got.ok) return got.error.presentation === 'invalid-input' || got.error.presentation === 'not-found' ? { kind: 'not-found' } : { kind: 'error', error: got.error };
  const found = got.value.team;
  if (found === undefined) return { kind: 'not-found' };

  const organization = await callIam(() => tenancy.getOrganization({ prn: organizationPrn(orgId) }));
  return {
    kind: 'ok',
    orgId,
    teamId,
    teamPrn: prn,
    team: { name: found.name, slug: found.slug, lifecycle: lifecycleOf(found) },
    organizationName: organization.ok ? (organization.value.organization?.name ?? null) : null,
  };
}

/** The team's projects. A failure is the section's own error; the page stays 200. */
export async function loadTeamProjects(tenancy: Pick<Tenancy, 'listProjects'>, prn: string): Promise<TeamProjectsView> {
  const list = await callIam(() => tenancy.listProjects({ teamPrn: prn, limit: REQUEST_LIMIT, offset: 0n }));
  if (!list.ok) return { kind: 'error', error: list.error };
  return { kind: 'ok', ...projectLinks(list.value.projects) };
}
