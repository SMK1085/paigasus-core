// SPDX-License-Identifier: Apache-2.0
//
// The links from the Usage and Spend tables to the Logs list (SMA-1164). A link keeps the range, the
// calls and the filters of the source page, and adds the filter of its row. So the list holds the
// records that the row counts. A row that the list cannot filter exactly gets no link: "Other", a row
// with no id, the unknown model, and a model name that two rows have. The table by model has no link
// at all when it has the row "Other". A person has no filter, so the table "By user" has no link. A plain module with no `server-only` and no `@connectrpc` import.
import { logsPath } from '../../../lib/node-tabs';
import type { UsageScope } from '../usage/lists';
import { MAX_MODEL, type UsageQuery, type UsageRange } from '../usage/query';
import { UNKNOWN, type BreakdownKind, type BreakdownRowView, type ReportView } from '../usage/view';
import { isRequestId as isUuid, rangeHref } from './query';

/** rowId to URL. A row that the list cannot filter is not in the map. */
export type RowLinks = Readonly<Record<string, string>>;
export type ReportLinks = {
  readonly rows: Readonly<Partial<Record<BreakdownKind, RowLinks>>>;
  /** The list of the requests with no price. null when there are none. */
  readonly noPrice: string | null;
};

/** The own view has only its table by model. The list of the own view has no other filter. */
const OWN_KINDS: readonly BreakdownKind[] = ['model'];
const SCOPE_KINDS: readonly BreakdownKind[] = ['model', 'key', 'team', 'project'];

function modelLinkable(row: BreakdownRowView, rows: readonly BreakdownRowView[]): boolean {
  // A model row of the tool policy judge has a name and no id. The unknown model has no name.
  if (row.other || (row.id === '' && row.name === UNKNOWN.model) || row.name.length > MAX_MODEL) return false;
  // The list filters by the name only, so it cannot give the records of one of two rows with one name.
  // "Other" holds the models after the first ones, and one of them can have this name.
  return !rows.some((other) => other.other) && rows.filter((other) => other.name === row.name).length === 1;
}

/** `page` is the scope of the page that shows the report, and `range` the range of that report. */
export function reportLinks(report: ReportView, page: UsageScope, query: UsageQuery, range: UsageRange): ReportLinks {
  const href = (kind: BreakdownKind, row: BreakdownRowView, rows: readonly BreakdownRowView[]): string | null => {
    if (kind === 'model') return modelLinkable(row, rows) ? rangeHref(logsPath(page), { ...query, model: row.name }, range) : null;
    if (!isUuid(row.id)) return null;
    // The page of a team reads no team and no project from its URL, so a project row goes to the
    // pages of that project.
    if (kind === 'project' && page.kind === 'team') return rangeHref(logsPath({ kind: 'project', orgId: page.orgId, projectId: row.id }), query, range);
    return rangeHref(logsPath(page), { ...query, [kind]: row.id }, range);
  };
  const rows: Partial<Record<BreakdownKind, RowLinks>> = {};
  for (const kind of report.visibility === 'own' ? OWN_KINDS : SCOPE_KINDS) {
    const entries = report.breakdowns[kind];
    if (entries === undefined) continue;
    rows[kind] = Object.fromEntries(
      entries.flatMap((row) => {
        const url = href(kind, row, entries);
        return url === null ? [] : [[row.rowId, url] as const];
      }),
    );
  }
  return { rows, noPrice: report.totals.noPrice > 0 ? rangeHref(logsPath(page), query, range, { noPrice: true }) : null };
}
