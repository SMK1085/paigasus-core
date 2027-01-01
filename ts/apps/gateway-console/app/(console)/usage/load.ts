// SPDX-License-Identifier: Apache-2.0
//
// The loader of the usage pages (SMA-1149). One report call and one facets call, at the same time.
// Nothing runs when the gateway has no usage or when there is no address. A bad query runs the facets
// call only, so the filter bar keeps its lists and knows the view. The gateway selects the view. This
// loader asks no mayI().
import 'server-only';
import type { CallOptions } from '@connectrpc/connect';
import type { NavEntryState } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ListUsageFacetsResponse, UsageClient, UsageFacet } from '@paigasus/sdk/usage';
import { UsageBreakdownOrder, UsageCalls, UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';
import { callUsage, type UsageResult } from '../../../lib/usage';
import { USAGE_COPY } from './copy';
import { optionName } from './names';
import { listRange, parseUsageQuery, type CallsChoice, type RawQuery, type UsageQuery, type UsageRange } from './query';
import { reportView, type ReportView } from './view';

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

export type UsageLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'refused'; readonly query: UsageQuery; readonly facets: FacetsView; readonly message: string }
  | { readonly kind: 'section-error'; readonly query: UsageQuery; readonly facets: FacetsView; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly query: UsageQuery; readonly facets: FacetsView; readonly range: UsageRange; readonly scope: UsageScope; readonly report: ReportView };

export type UsageLoadDeps = {
  readonly state: NavEntryState['state'];
  readonly client: UsageClient | null;
  readonly options: CallOptions;
  readonly now: Date;
};

const CALLS: Readonly<Record<CallsChoice, UsageCalls>> = { user: UsageCalls.USER, system: UsageCalls.SYSTEM, all: UsageCalls.ALL };

/** The dimensions for a scope: organization has team and project, team has project, project has none of them. */
export function breakdownsOf(scope: UsageScope, principals: boolean): readonly UsageDimension[] {
  return [
    UsageDimension.MODEL,
    UsageDimension.API_KEY,
    ...(scope.kind === 'organization' ? [UsageDimension.TEAM] : []),
    ...(scope.kind === 'project' ? [] : [UsageDimension.PROJECT]),
    ...(principals ? [UsageDimension.PRINCIPAL] : []),
  ];
}

function scopePrnOf(scope: UsageScope): string {
  if (scope.kind === 'organization') return organizationPrn(scope.orgId);
  return scope.kind === 'team' ? teamPrn(scope.orgId, scope.teamId) : projectPrn(scope.orgId, scope.projectId);
}

/** The scope that the report asks for. A project of the query wins over a team (D5). */
function reportScope(page: UsageScope, query: UsageQuery): UsageScope {
  if (page.kind !== 'organization') return page;
  if (query.project !== null) return { kind: 'project', orgId: page.orgId, projectId: query.project };
  return query.team !== null ? { kind: 'team', orgId: page.orgId, teamId: query.team } : page;
}

const timestamp = (date: Date): { seconds: bigint; nanos: number } => ({ seconds: BigInt(Math.floor(date.getTime() / 1000)), nanos: 0 });

/** The options of one list, with the selected value added when the list does not hold it. */
function options(entries: readonly FacetView[], selected: string | null): readonly FacetView[] {
  const list = entries.filter((entry) => entry.value !== '');
  return selected === null || list.some((entry) => entry.value === selected) ? list : [...list, { value: selected, label: optionName(selected) }];
}

const byId = (facet: UsageFacet): FacetView => ({ value: facet.id, label: optionName(facet.name === '' ? facet.id : facet.name) });

/** An unknown visibility is the own view (D6). */
const viewOf = (answer: ListUsageFacetsResponse): ReportView['visibility'] => (answer.visibility === UsageVisibility.SCOPE ? 'scope' : 'own');

/** `answer` is null when the call failed. Each list then holds the selected value only. */
function facetsView(answer: ListUsageFacetsResponse | null, query: UsageQuery): FacetsView {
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

/** The errors that replace the page or its report part, whichever call gave them. */
function pageRefusal(error: PaigasusError): UsageLoad | null {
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
async function listsFor(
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

export type UsageLoadOptions = {
  /** true: also ask for the breakdown by principal (Spend). */
  readonly principals?: boolean;
  /** The order of the rows of each breakdown. The Spend page asks for the cost (R21, R31). */
  readonly order?: UsageBreakdownOrder;
};

export async function loadUsage(deps: UsageLoadDeps, page: UsageScope, raw: RawQuery, { principals = false, order = UsageBreakdownOrder.REQUESTS }: UsageLoadOptions = {}): Promise<UsageLoad> {
  const { client } = deps;
  if (deps.state === 'absent' || client === null) return { kind: 'unavailable' };
  const node = page.kind !== 'organization';
  const parsed = parseUsageQuery(raw, deps.now, { node });
  const { query } = parsed;
  // A refused range gives no range for the lists. The longest preset holds each other preset.
  const range = parsed.ok ? parsed.range : listRange(deps.now);
  const scope = reportScope(page, query);
  const times = { since: timestamp(range.since), until: timestamp(range.until) };
  const calls = CALLS[query.calls];
  const facetsOf = (of: UsageScope): Promise<UsageResult<ListUsageFacetsResponse>> =>
    callUsage('ListUsageFacets', () => client.listUsageFacets({ scopePrn: scopePrnOf(of), ...times, calls }, deps.options));
  const lists = { samePlace: scopePrnOf(scope) === scopePrnOf(page), again: () => facetsOf(scope) };

  if (!parsed.ok) {
    const first = await facetsOf(page);
    // No report runs, so this answer also tells a caller with no right.
    const refusal = first.ok ? null : pageRefusal(first.error);
    if (refusal !== null) return refusal;
    return { kind: 'refused', query, facets: await listsFor(first, query, { ...lists, reportIsScope: false }), message: parsed.message };
  }

  const [report, facetList] = await Promise.all([
    callUsage('GetUsageReport', () =>
      client.getUsageReport(
        {
          scopePrn: scopePrnOf(scope),
          ...times,
          filter: { calls, teamId: query.team ?? '', apiKeyId: query.key ?? '', modelName: query.model ?? '' },
          breakdowns: [...breakdownsOf(scope, principals)],
          breakdownLimit: 0,
          breakdownOrder: order,
        },
        deps.options,
      ),
    ),
    facetsOf(page),
  ]);

  if (!report.ok) {
    const refusal = pageRefusal(report.error);
    if (refusal !== null) return refusal;
  }
  const view = report.ok ? reportView(report.value, parsed.range) : null;
  const facets = await listsFor(facetList, query, { ...lists, reportIsScope: view?.visibility === 'scope' });
  if (view !== null) return { kind: 'ok', query, facets, range: parsed.range, scope, report: view };
  const { error } = report as Extract<typeof report, { ok: false }>;
  return error.presentation === 'invalid-input' ? { kind: 'refused', query, facets, message: USAGE_COPY.refused } : { kind: 'section-error', query, facets, error };
}
