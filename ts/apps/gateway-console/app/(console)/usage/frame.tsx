// SPDX-License-Identifier: Apache-2.0
//
// The parts that all usage pages have in common (SMA-1149), in this order: the line of a member, the
// filter bar with its message, the line of the calls, the line of the loss, then the cards or the
// error. SERVER component. A page AWAITS it as a function (see error-tail.tsx).
import type { ReactElement, ReactNode } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { EmptyState } from '@paigasus/ui';
import { USAGE_COPY } from './copy';
import { FilterBar } from './filter-bar';
import { formatCount } from './format';
import type { UsageLoad } from './load';
import { usageHref, type CallsChoice, type UsageRange } from './query';
import { UsageSectionError } from './usage-error';
import type { ReportView } from './view';

export type UsagePageKind = 'usage' | 'spend' | 'node';

export type UsageFrameProps = {
  readonly load: Exclude<UsageLoad, { kind: 'unavailable' | 'page-error' }>;
  /** The full path, for example /gateway/orgs/<id>/usage. */
  readonly path: string;
  readonly page: UsagePageKind;
  readonly children: (report: ReportView, range: UsageRange) => ReactNode;
};

/** The line that names what the numbers include. The own view has no such line. */
export function callsLine({
  page,
  calls,
  excludedSystem,
  systemHref,
}: {
  readonly page: UsagePageKind;
  readonly calls: CallsChoice;
  readonly excludedSystem: number;
  readonly systemHref: string;
}): ReactNode {
  if (calls === 'system') return page === 'spend' ? USAGE_COPY.systemSpend : USAGE_COPY.systemCalls;
  if (calls === 'all') return page === 'spend' ? USAGE_COPY.allSpend : USAGE_COPY.allCalls;
  if (excludedSystem === 0) return USAGE_COPY.userCalls;
  return (
    <>
      {USAGE_COPY.userCalls}{' '}
      <ZoneLink href={systemHref} prefetch={false} className="underline">
        {formatCount(excludedSystem)}
      </ZoneLink>{' '}
      {excludedSystem === 1 ? 'system call is' : 'system calls are'} not included.
    </>
  );
}

export function UsageUnavailable(): ReactElement {
  return (
    <p role="status" data-testid="usage-unavailable" className="text-sm">
      {USAGE_COPY.unavailable}
    </p>
  );
}

export async function UsageFrame({ load, path, page, children }: UsageFrameProps): Promise<ReactElement> {
  const { query, facets } = load;
  const ok = load.kind === 'ok' ? load : null;
  // The report tells the view. With no report, the answer of the lists tells it. An unknown view gets
  // the bar of the own view (D6), but not its line, which can be false for an administrator.
  const view = ok === null ? facets.view : ok.report.visibility;
  const own = view !== 'scope';
  // A link with no prefetch: each usage view costs two calls.
  const clear =
    usageHref(path, query) === path ? null : (
      <ZoneLink href={path} prefetch={false} className="text-sm underline">
        {USAGE_COPY.removeFilters}
      </ZoneLink>
    );
  return (
    <>
      {view === 'own' ? <p className="text-sm">{USAGE_COPY.member}</p> : null}
      <FilterBar path={path} query={query} facets={facets} own={own} unknown={view === null} node={page === 'node'} message={load.kind === 'refused' ? load.message : null} />
      {ok === null || own ? null : (
        <p data-testid="calls-line" className="text-muted-foreground text-sm">
          {callsLine({ page, calls: query.calls, excludedSystem: ok.report.excludedSystem, systemHref: usageHref(path, query, { calls: 'system' }) })}
        </p>
      )}
      {ok === null || ok.report.loss === null ? null : (
        <p role="status" className="text-sm">
          {ok.report.loss}
        </p>
      )}
      {ok === null ? null : ok.report.totals.requests === 0 ? <EmptyState title={USAGE_COPY.empty} {...(clear === null ? {} : { action: clear })} /> : children(ok.report, ok.range)}
      {load.kind === 'section-error' ? await UsageSectionError({ error: load.error, title: page === 'spend' ? USAGE_COPY.spendErrorTitle : USAGE_COPY.errorTitle }) : null}
    </>
  );
}
