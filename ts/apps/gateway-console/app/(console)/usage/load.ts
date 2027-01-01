// SPDX-License-Identifier: Apache-2.0
//
// The loader of the usage pages (SMA-1149). One report call and one facets call, at the same time.
// Nothing runs when the gateway has no usage or when there is no address. A bad query runs the facets
// call only, so the filter bar keeps its lists and knows the view. The gateway selects the view. This
// loader asks no mayI().
import 'server-only';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ListUsageFacetsResponse } from '@paigasus/sdk/usage';
import { UsageBreakdownOrder, UsageDimension } from '@paigasus/sdk/usage/types';
import { callUsage, type UsageResult } from '../../../lib/usage';
import { USAGE_COPY } from './copy';
import { CALLS, listsFor, pageRefusal, reportScope, scopePrnOf, timestamp, type FacetsView, type UsageLoadDeps, type UsageScope } from './lists';
import { listRange, parseUsageQuery, type RawQuery, type UsageQuery, type UsageRange } from './query';
import { reportView, type ReportView } from './view';

export type { FacetsView, FacetView, UsageLoadDeps, UsageScope } from './lists';

export type UsageLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'refused'; readonly query: UsageQuery; readonly facets: FacetsView; readonly message: string }
  | { readonly kind: 'section-error'; readonly query: UsageQuery; readonly facets: FacetsView; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly query: UsageQuery; readonly facets: FacetsView; readonly range: UsageRange; readonly scope: UsageScope; readonly report: ReportView };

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
