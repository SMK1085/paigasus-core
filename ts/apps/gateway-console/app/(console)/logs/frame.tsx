// SPDX-License-Identifier: Apache-2.0
//
// The part of a logs page below its head (SMA-1162), in this order: the line of a member, the filter
// bar with its message, the line of the calls, the line of the old range, the line of the loss, then the
// table, the empty state or the error. SERVER component. A page AWAITS it as a function (see
// error-tail.tsx).
import type { ReactElement, ReactNode } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { EmptyState, Pager, SectionCard, type PagerProps } from '@paigasus/ui';
import { USAGE_COPY } from '../usage/copy';
import { FilterBar } from '../usage/filter-bar';
import { UsageSectionError } from '../usage/usage-error';
import { LOGS_COPY } from './copy';
import type { LogsLoad } from './load';
import { LogsTable } from './logs-table';
import { logsHref, olderHref, type LogsQuery } from './query';

/** The gateway removes single requests after a time that the operator sets. */
const OLD_RANGE_MS = 31 * 86_400_000;

export type LogsFrameProps = {
  readonly load: Exclude<LogsLoad, { kind: 'unavailable' | 'page-error' }>;
  /** The full path, for example /gateway/orgs/<id>/logs. */
  readonly path: string;
  readonly node: boolean;
  readonly now: Date;
};

// A link with no prefetch: each view of the list costs two calls.
function Link({ href, children }: { readonly href: string; readonly children: ReactNode }): ReactElement {
  return (
    <ZoneLink href={href} prefetch={false} className="text-sm underline">
      {children}
    </ZoneLink>
  );
}

function callsLine(query: LogsQuery, path: string): ReactNode {
  if (query.usage.calls === 'system') return USAGE_COPY.systemCalls;
  if (query.usage.calls === 'all') return USAGE_COPY.allCalls;
  return (
    <>
      {LOGS_COPY.userCalls} <Link href={logsHref(path, { ...query.usage, calls: 'system' }, query.filter)}>{LOGS_COPY.systemNotIncluded}</Link>
    </>
  );
}

function results(load: Extract<LogsLoad, { kind: 'ok' }>, path: string, own: boolean): ReactElement {
  const { query } = load;
  const first = logsHref(path, query.usage, query.filter);
  const pager: PagerProps = {
    label: LOGS_COPY.pagerLabel,
    previousHref: query.pageToken === null && query.at === null ? null : first,
    previousLabel: LOGS_COPY.newest,
    nextHref: load.nextToken === null ? null : olderHref(path, query, load.range, load.nextToken),
    nextLabel: LOGS_COPY.older,
    prefetch: false,
  };
  if (load.rows.length > 0) {
    return (
      <SectionCard title={LOGS_COPY.tableLabel}>
        <LogsTable rows={load.rows} pager={pager} own={own} mark={query.usage.calls !== 'system'} />
      </SectionCard>
    );
  }
  const filtered = logsHref(path, query.usage, query.filter) !== path;
  return (
    <>
      <EmptyState title={USAGE_COPY.empty} {...(filtered ? { action: <Link href={path}>{USAGE_COPY.removeFilters}</Link> } : {})} />
      <Pager {...pager} />
    </>
  );
}

export async function LogsFrame({ load, path, node, now }: LogsFrameProps): Promise<ReactElement> {
  const { query, facets } = load;
  const ok = load.kind === 'ok' ? load : null;
  // The list tells the view. With no list, the answer of the filter lists tells it. An unknown view
  // gets the bar of the own view, but not its line, which can be false for an administrator.
  const view = ok === null ? facets.view : ok.visibility;
  const own = view !== 'scope';
  const badPage = load.kind === 'refused' && load.badPage;
  return (
    <>
      {view === 'own' ? <p className="text-sm">{USAGE_COPY.member}</p> : null}
      <FilterBar
        path={path}
        query={query.usage}
        logs={query.filter}
        facets={facets}
        own={own}
        unknown={view === null}
        node={node}
        message={load.kind === 'refused' && !load.badPage ? load.message : null}
      />
      {badPage ? (
        <p role="alert" className="text-sm">
          {LOGS_COPY.badPage} <Link href={logsHref(path, query.usage, query.filter)}>{LOGS_COPY.newest}</Link>
        </p>
      ) : null}
      {ok === null || own ? null : (
        <p data-testid="calls-line" className="text-muted-foreground text-sm">
          {callsLine(query, path)}
        </p>
      )}
      {ok === null || ok.range.since.getTime() >= now.getTime() - OLD_RANGE_MS ? null : <p className="text-muted-foreground text-sm">{LOGS_COPY.retention}</p>}
      {ok === null || ok.loss === null ? null : (
        <p role="status" className="text-sm">
          {ok.loss}
        </p>
      )}
      {ok === null ? null : results(ok, path, own)}
      {load.kind === 'section-error' ? await UsageSectionError({ error: load.error, title: LOGS_COPY.errorTitle }) : null}
    </>
  );
}
