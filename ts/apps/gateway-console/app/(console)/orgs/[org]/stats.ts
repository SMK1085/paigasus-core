// SPDX-License-Identifier: Apache-2.0
//
// The numbers of the stat cards on the organization page (SMA-1095). Each number has one list call,
// and none has a call for each item. A failed call changes only its own card: "No access" for a
// denial, else "Not available". The numbers include archived service accounts and disabled models,
// as the lists do.
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { callIam, type IamClients } from '@paigasus/console-core';
import { PAGE_SIZE, REQUEST_LIMIT, pageOf } from '../../../../lib/paging';
import { MODELS_CAPABILITY, mayReadVendorKeys, type ModelsDeps } from '../../models/load';
import type { ProjectsView } from './load';

export type Stat = { readonly value: string | null; readonly note: 'No access' | 'Not available' | null };

/** null: the deployment does not have the capability, so the card is not rendered. */
export type OrganizationStats = { readonly models: Stat | null; readonly vendorKeys: Stat | null; readonly serviceAccounts: Stat };

export type OrganizationStatsDeps = {
  readonly iam: ModelsDeps['iam'];
  readonly mayI: ModelsDeps['mayI'];
  readonly models: Pick<IamClients['models'], 'listModels' | 'listModelCredentials'>;
  readonly serviceAccounts: Pick<IamClients['serviceAccounts'], 'listServiceAccounts'>;
};

const NO_ACCESS: Stat = { value: null, note: 'No access' };
const NOT_AVAILABLE: Stat = { value: null, note: 'Not available' };

const count = (value: string): Stat => ({ value, note: null });
const failed = (error: PaigasusError): Stat => (error.presentation === 'forbidden' ? NO_ACCESS : NOT_AVAILABLE);

async function loadServiceAccountStat(deps: OrganizationStatsDeps, ownerPrn: string): Promise<Stat> {
  const listed = await callIam(() => deps.serviceAccounts.listServiceAccounts({ ownerPrn, limit: REQUEST_LIMIT, offset: 0n }));
  if (!listed.ok) return failed(listed.error);
  const page = pageOf(listed.value.serviceAccounts, 0);
  return count(page.nextOffset === null ? String(page.rows.length) : `${String(PAGE_SIZE)}+`);
}

async function loadModelStat(deps: OrganizationStatsDeps, scopePrn: string): Promise<Stat> {
  const listed = await callIam(() => deps.models.listModels({ scopePrn }));
  return listed.ok ? count(String(listed.value.models.length)) : failed(listed.error);
}

/** The keys are read only on a clear yes to the permission question, as on the Models page. */
async function loadVendorKeyStat(deps: OrganizationStatsDeps, org: { readonly prn: string; readonly archived: boolean }): Promise<Stat> {
  const may = await mayReadVendorKeys(deps.mayI, { kind: 'organization', prn: org.prn, archived: org.archived });
  if (may !== true) return may === false ? NO_ACCESS : NOT_AVAILABLE;
  const listed = await callIam(() => deps.models.listModelCredentials({ scopePrn: org.prn }));
  return listed.ok ? count(String(listed.value.credentials.length)) : failed(listed.error);
}

/** The two model cards, in the order of loadModels: IAM not available first, then the capability. */
async function loadModelStats(deps: OrganizationStatsDeps, org: { readonly prn: string; readonly archived: boolean }): Promise<Pick<OrganizationStats, 'models' | 'vendorKeys'>> {
  if (deps.iam.state !== 'available') return { models: NOT_AVAILABLE, vendorKeys: NOT_AVAILABLE };
  if (!deps.iam.capabilities.includes(MODELS_CAPABILITY)) return { models: null, vendorKeys: null };
  const [models, vendorKeys] = await Promise.all([loadModelStat(deps, org.prn), loadVendorKeyStat(deps, org)]);
  return { models, vendorKeys };
}

export async function loadOrganizationStats(deps: OrganizationStatsDeps, org: { readonly prn: string; readonly archived: boolean }): Promise<OrganizationStats> {
  const [modelStats, serviceAccounts] = await Promise.all([loadModelStats(deps, org), loadServiceAccountStat(deps, org.prn)]);
  return { ...modelStats, serviceAccounts };
}

/** The Teams and Projects numbers, from the Projects list of the page. A "+" says that more exist. */
export function tenancyStats(projects: ProjectsView): { readonly teams: Stat; readonly projects: Stat } {
  if (projects.kind === 'error') {
    const stat = failed(projects.error);
    return { teams: stat, projects: stat };
  }
  const total = projects.teams.reduce((sum, team) => sum + team.projects.length, 0);
  const more = projects.moreTeams || projects.teams.some((team) => team.moreProjects);
  return { teams: count(`${String(projects.teams.length)}${projects.moreTeams ? '+' : ''}`), projects: count(`${String(total)}${more ? '+' : ''}`) };
}
