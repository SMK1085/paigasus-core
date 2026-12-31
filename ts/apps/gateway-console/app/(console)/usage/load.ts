// SPDX-License-Identifier: Apache-2.0
//
// The loader of the usage pages (SMA-1149). One report call and one facets call, at the same time.
// Nothing runs when the gateway has no usage, when there is no address, or when the query is bad.
// The gateway selects the view. This loader asks no mayI().
import 'server-only';
import type { CallOptions } from '@connectrpc/connect';
import type { NavEntryState } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ListUsageFacetsResponse, UsageClient, UsageFacet } from '@paigasus/sdk/usage';
import { UsageCalls, UsageDimension } from '@paigasus/sdk/usage/types';
import { callUsage } from '../../../lib/usage';
import { USAGE_COPY } from './copy';
import { optionName } from './names';
import { parseUsageQuery, type CallsChoice, type RawQuery, type UsageQuery, type UsageRange } from './query';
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

/** `answer` is null when the call failed or was not made. Each list then holds the selected value only. */
function facetsView(answer: ListUsageFacetsResponse | null, query: UsageQuery, failed: boolean): FacetsView {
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
    failed,
  };
}

function refusalOf(error: PaigasusError, query: UsageQuery, facets: FacetsView): UsageLoad {
  if (error.presentation === 'forbidden' || error.presentation === 'not-found' || error.presentation === 'relogin') return { kind: 'page-error', error };
  // Unimplemented presents as `generic`, not as `disabled`: a gateway with no UsageService.
  if (error.presentation === 'disabled' || (error.transport.kind === 'grpc' && error.transport.codeName === 'Unimplemented')) return { kind: 'unavailable' };
  if (error.presentation === 'invalid-input') return { kind: 'refused', query, facets, message: USAGE_COPY.refused };
  return { kind: 'section-error', query, facets, error };
}

/** `principals: true` also asks for the breakdown by principal (Spend). */
export async function loadUsage(deps: UsageLoadDeps, page: UsageScope, raw: RawQuery, { principals = false }: { readonly principals?: boolean } = {}): Promise<UsageLoad> {
  const { client } = deps;
  if (deps.state === 'absent' || client === null) return { kind: 'unavailable' };
  const parsed = parseUsageQuery(raw, deps.now, { node: page.kind !== 'organization' });
  if (!parsed.ok) return { kind: 'refused', query: parsed.query, facets: facetsView(null, parsed.query, false), message: parsed.message };

  const { query, range } = parsed;
  const scope = reportScope(page, query);
  const times = { since: timestamp(range.since), until: timestamp(range.until) };
  const calls = CALLS[query.calls];
  const [report, facetList] = await Promise.all([
    callUsage('GetUsageReport', () =>
      client.getUsageReport(
        {
          scopePrn: scopePrnOf(scope),
          ...times,
          filter: { calls, teamId: query.team ?? '', apiKeyId: query.key ?? '', modelName: query.model ?? '' },
          breakdowns: [...breakdownsOf(scope, principals)],
          breakdownLimit: 0,
        },
        deps.options,
      ),
    ),
    // The facets use the scope of the page, so a user can go from one team to another one (D4).
    callUsage('ListUsageFacets', () => client.listUsageFacets({ scopePrn: scopePrnOf(page), ...times, calls }, deps.options)),
  ]);

  const facets = facetsView(facetList.ok ? facetList.value : null, query, !facetList.ok);
  if (!report.ok) return refusalOf(report.error, query, facets);
  return { kind: 'ok', query, facets, range, scope, report: reportView(report.value, range) };
}
