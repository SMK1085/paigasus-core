// SPDX-License-Identifier: Apache-2.0
//
// The loader of the logs page (SMA-1162). One ListUsageRecords call and one facets call, at the same
// time. A bad query runs the facets call only. The facets of the scope can need a third call, after the
// first two, so no more than two reads of one person run at the same time. At most one BatchGetUsers
// call names the people. The gateway selects the view. This loader asks no mayI().
import 'server-only';
import { organizationPrn, type IamClients } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import type { ListUsageFacetsResponse } from '@paigasus/sdk/usage';
import { UsageOutcome } from '@paigasus/sdk/usage/types';
import { callUsage, type UsageResult } from '../../../lib/usage';
import { USAGE_COPY } from '../usage/copy';
import { CALLS, listsFor, pageRefusal, reportScope, scopePrnOf, timestamp, type FacetsView, type UsageLoadDeps, type UsageScope } from '../usage/lists';
import { emailsOf } from '../usage/principals';
import { listRange, type RawQuery, type UsageRange } from '../usage/query';
import { lossText, visibilityOf } from '../usage/view';
import { LOGS_COPY } from './copy';
import { parseLogsQuery, type LogsQuery, type ResultChoice } from './query';
import { isPerson, logRow, type LogRowView } from './view';

export const PAGE_SIZE = 50;

export type LogsLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  /** `badPage`: the link of the page is not valid, so the view offers the newest page. */
  | { readonly kind: 'refused'; readonly query: LogsQuery; readonly facets: FacetsView; readonly message: string; readonly badPage: boolean }
  | { readonly kind: 'section-error'; readonly query: LogsQuery; readonly facets: FacetsView; readonly error: PaigasusError }
  | {
      readonly kind: 'ok';
      readonly query: LogsQuery;
      readonly facets: FacetsView;
      readonly range: UsageRange;
      readonly scope: UsageScope;
      readonly visibility: 'scope' | 'own';
      readonly rows: readonly LogRowView[];
      readonly nextToken: string | null;
      readonly loss: string | null;
    };

export type LogsLoadDeps = UsageLoadDeps & { readonly users: Pick<IamClients['users'], 'batchGetUsers'> };

const OUTCOMES: Readonly<Record<ResultChoice, UsageOutcome>> = {
  succeeded: UsageOutcome.SUCCEEDED,
  'upstream-error': UsageOutcome.UPSTREAM_ERROR,
  'gateway-error': UsageOutcome.GATEWAY_ERROR,
  cancelled: UsageOutcome.CANCELLED,
  refused: UsageOutcome.REFUSED,
};

export async function loadLogs(deps: LogsLoadDeps, page: UsageScope, raw: RawQuery): Promise<LogsLoad> {
  const { client } = deps;
  if (deps.state === 'absent' || client === null) return { kind: 'unavailable' };
  const parsed = parseLogsQuery(raw, deps.now, { node: page.kind !== 'organization' });
  const { query } = parsed;
  const { usage, filter } = query;
  const range = parsed.ok ? parsed.range : listRange(deps.now);
  const scope = reportScope(page, usage);
  const times = { since: timestamp(range.since), until: timestamp(range.until) };
  const calls = CALLS[usage.calls];
  const facetsOf = (of: UsageScope): Promise<UsageResult<ListUsageFacetsResponse>> =>
    callUsage('ListUsageFacets', () => client.listUsageFacets({ scopePrn: scopePrnOf(of), ...times, calls }, deps.options));
  const lists = { samePlace: scopePrnOf(scope) === scopePrnOf(page), again: () => facetsOf(scope) };

  if (!parsed.ok) {
    const first = await facetsOf(page);
    // No list runs, so this answer also tells a caller with no right.
    const refusal = first.ok ? null : pageRefusal(first.error);
    if (refusal !== null) return refusal;
    const facets = await listsFor(first, usage, { ...lists, reportIsScope: false });
    return { kind: 'refused', query, facets, message: parsed.message, badPage: parsed.message === LOGS_COPY.badPage };
  }

  const [records, facetList] = await Promise.all([
    callUsage('ListUsageRecords', () =>
      client.listUsageRecords(
        {
          scopePrn: scopePrnOf(scope),
          ...times,
          filter: { calls, teamId: usage.team ?? '', projectId: usage.project ?? '', apiKeyId: usage.key ?? '', modelName: usage.model ?? '' },
          outcome: filter.result === null ? UsageOutcome.UNSPECIFIED : OUTCOMES[filter.result],
          onlyNoPrice: filter.noPrice,
          onlyEstimated: filter.estimated,
          requestId: filter.request?.toLowerCase() ?? '',
          pageSize: PAGE_SIZE,
          pageToken: query.pageToken ?? '',
        },
        deps.options,
      ),
    ),
    facetsOf(page),
  ]);

  if (!records.ok) {
    const refusal = pageRefusal(records.error);
    if (refusal !== null) return refusal;
  }
  const visibility = records.ok ? visibilityOf(records.value.visibility) : null;
  const facets = await listsFor(facetList, usage, { ...lists, reportIsScope: visibility === 'scope' });
  if (!records.ok) {
    const { error } = records;
    if (error.presentation !== 'invalid-input') return { kind: 'section-error', query, facets, error };
    const badPage = error.metadata['field'] === 'page_token';
    return { kind: 'refused', query, facets, message: badPage ? LOGS_COPY.badPage : USAGE_COPY.refused, badPage };
  }

  const answer = records.value;
  const view = visibilityOf(answer.visibility);
  // A call of a signed-in person has no team and no project, and the own view shows no caller. So only
  // the list of an organization in the view of an administrator asks IAM.
  const emails =
    view === 'scope' && scope.kind === 'organization'
      ? await emailsOf(
          deps.users,
          organizationPrn(scope.orgId),
          answer.records.filter(isPerson).map((record) => record.principalPrn),
        )
      : new Map<string, string>();
  return {
    kind: 'ok',
    query,
    facets,
    range: parsed.range,
    scope,
    visibility: view,
    rows: answer.records.map((record) => logRow(record, view, emails, scope)),
    nextToken: answer.nextPageToken === '' ? null : answer.nextPageToken,
    loss: lossText(answer.losses),
  };
}
