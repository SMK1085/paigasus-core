// SPDX-License-Identifier: Apache-2.0
//
// The parts that the loaders of the usage pages and of the logs page have in common (SMA-1149,
// SMA-1162): the scope of a request, the filter lists and the errors that replace the page.
import 'server-only';
import type { CallOptions } from '@connectrpc/connect';
import type { NavEntryState } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ListUsageFacetsResponse, UsageClient, UsageFacet } from '@paigasus/sdk/usage';
import { UsageCalls, UsageVisibility } from '@paigasus/sdk/usage/types';
import type { UsageResult } from '../../../lib/usage';
import { optionName } from './names';
import type { CallsChoice, UsageQuery } from './query';
import type { ReportView } from './view';

export type UsageScope =
  | { readonly kind: 'organization'; readonly orgId: string }
  | { readonly kind: 'team'; readonly orgId: string; readonly teamId: string }
  | { readonly kind: 'project'; readonly orgId: string; readonly projectId: string };

export type FacetView = { readonly value: string; readonly label: string };

export type FacetsView = {
  readonly models: readonly FacetView[];
  readonly keys: readonly FacetView[];
  readonly teams: readonly FacetView[];
  readonly projects: readonly FacetView[];
  readonly failed: boolean;
  /** The view that the lists are for. null: no answer told it. */
  readonly view: ReportView['visibility'] | null;
};

export type UsageLoadDeps = {
  readonly state: NavEntryState['state'];
  readonly client: UsageClient | null;
  readonly options: CallOptions;
  readonly now: Date;
};

export const CALLS: Readonly<Record<CallsChoice, UsageCalls>> = { user: UsageCalls.USER, system: UsageCalls.SYSTEM, all: UsageCalls.ALL };

export function scopePrnOf(scope: UsageScope): string {
  if (scope.kind === 'organization') return organizationPrn(scope.orgId);
  return scope.kind === 'team' ? teamPrn(scope.orgId, scope.teamId) : projectPrn(scope.orgId, scope.projectId);
}

/** The scope that the report asks for. A project of the query wins over a team (D5). */
export function reportScope(page: UsageScope, query: UsageQuery): UsageScope {
  if (page.kind !== 'organization') return page;
  if (query.project !== null) return { kind: 'project', orgId: page.orgId, projectId: query.project };
  return query.team !== null ? { kind: 'team', orgId: page.orgId, teamId: query.team } : page;
}

export const timestamp = (date: Date): { seconds: bigint; nanos: number } => ({ seconds: BigInt(Math.floor(date.getTime() / 1000)), nanos: 0 });

/** The options of one list, with the selected value added when the list does not hold it. */
function options(entries: readonly FacetView[], selected: string | null): readonly FacetView[] {
  const list = entries.filter((entry) => entry.value !== '');
  return selected === null || list.some((entry) => entry.value === selected) ? list : [...list, { value: selected, label: optionName(selected) }];
}

const byId = (facet: UsageFacet): FacetView => ({ value: facet.id, label: optionName(facet.name === '' ? facet.id : facet.name) });

/** An unknown visibility is the own view (D6). */
const viewOf = (answer: ListUsageFacetsResponse): ReportView['visibility'] => (answer.visibility === UsageVisibility.SCOPE ? 'scope' : 'own');

/** `answer` is null when the call failed. Each list then holds the selected value only. */
export function facetsView(answer: ListUsageFacetsResponse | null, query: UsageQuery): FacetsView {
  // The filter sends a model name, so each name is in the list one time.
  const names = [...new Set((answer?.models ?? []).map((facet) => facet.name))];
  return {
    models: options(
      names.map((name) => ({ value: name, label: optionName(name) })),
      query.model,
    ),
    keys: options(
      (answer?.apiKeys ?? []).map((facet) => ({ value: facet.id, label: optionName(`${facet.name} (${facet.keyPrefix})`) })),
      query.key,
    ),
    teams: options((answer?.teams ?? []).map(byId), query.team),
    projects: options((answer?.projects ?? []).map(byId), query.project),
    failed: answer === null,
    view: answer === null ? null : viewOf(answer),
  };
}

export type PageRefusal = { readonly kind: 'page-error'; readonly error: PaigasusError } | { readonly kind: 'unavailable' };

/** The errors that replace the page or its report part, whichever call gave them. */
export function pageRefusal(error: PaigasusError): PageRefusal | null {
  if (error.presentation === 'forbidden' || error.presentation === 'not-found' || error.presentation === 'relogin') return { kind: 'page-error', error };
  // Unimplemented presents as `generic`, not as `disabled`: a gateway with no UsageService.
  if (error.presentation === 'disabled' || (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented')) return { kind: 'unavailable' };
  return null;
}

/**
 * The lists for the bar. They are the lists of the page scope, so a user can go from one team to
 * another one (D4). An administrator of a team or a project can have only the own view there. Then
 * a second call asks for the scope of the report, so the lists agree with the numbers.
 */
export async function listsFor(
  first: UsageResult<ListUsageFacetsResponse>,
  query: UsageQuery,
  { samePlace, reportIsScope, again }: { readonly samePlace: boolean; readonly reportIsScope: boolean; readonly again: () => Promise<UsageResult<ListUsageFacetsResponse>> },
): Promise<FacetsView> {
  if (!first.ok) return facetsView(null, query);
  if (samePlace || viewOf(first.value) === 'scope') return facetsView(first.value, query);
  const second = await again();
  if (second.ok && viewOf(second.value) === 'scope') return facetsView(second.value, query);
  // A denial here says that the own view is the right one, unless the report says otherwise.
  if (!reportIsScope && !second.ok && second.error.presentation === 'forbidden') return facetsView(first.value, query);
  return facetsView(null, query);
}
