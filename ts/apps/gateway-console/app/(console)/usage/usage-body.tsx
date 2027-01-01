// SPDX-License-Identifier: Apache-2.0
//
// The cards, the charts and the tables of the Usage page (SMA-1149). It gets plain data. Each table
// gets its rows only, and the charts get their points only: no ReportView goes to a client
// component as one prop.
import type { ReactElement } from 'react';
import { SectionCard, StatCard, StatGrid } from '@paigasus/ui';
import { StackedBarChart } from '@paigasus/ui/charts';
import type { ReportLinks } from '../logs/links';
import { USAGE_COPY } from './copy';
import { estimatedNote, formatCount } from './format';
import type { UsageRange } from './query';
import { KeyTable, ModelTable, NodeTable } from './usage-tables';
import type { BreakdownKind, BreakdownRowView, ReportView } from './view';

/** `titlePrefix` changes "By model" to "Usage by model", for a page with both usage and spend (D15). */
export function UsageBody({
  report,
  range,
  links,
  titlePrefix,
}: {
  readonly report: ReportView;
  readonly range: UsageRange;
  readonly links: ReportLinks;
  readonly titlePrefix?: string;
}): ReactElement {
  const { totals, points, breakdowns } = report;
  const note = estimatedNote(totals);
  const open = range.open ? { description: range.bucket === 'day' ? USAGE_COPY.lastDay : USAGE_COPY.lastHour } : {};
  const title = (by: string): string => (titlePrefix === undefined ? `By ${by}` : `${titlePrefix} by ${by}`);
  const table = (by: string, kind: BreakdownKind, rows: readonly BreakdownRowView[] | undefined, Table: typeof ModelTable): ReactElement | null =>
    rows === undefined ? null : (
      <SectionCard title={title(by)}>
        <Table label={title(by)} rows={rows} links={links.rows[kind] ?? {}} />
      </SectionCard>
    );
  // The own view has only "By model".
  const own = report.visibility === 'own';
  return (
    <>
      <StatGrid>
        <StatCard label="Requests" value={formatCount(totals.requests)} />
        <StatCard label="Failed" value={formatCount(totals.failed)} />
        <StatCard label="Refused" value={formatCount(totals.refused)} />
        <StatCard label="Tokens" value={formatCount(totals.tokens)} {...(note === null ? {} : { note })} />
      </StatGrid>
      <SectionCard title="Requests" {...open}>
        <StackedBarChart
          title="Requests"
          valueLabel="Requests"
          bucket={range.bucket}
          series={[
            { label: 'Succeeded', color: 1 },
            { label: 'Failed or refused', color: 'danger' },
          ]}
          points={points.map((point) => ({ at: point.at, values: [point.totals.succeeded, point.totals.failed + point.totals.refused] }))}
        />
        {totals.cancelled > 0 ? <p className="text-muted-foreground mt-2 text-sm">{USAGE_COPY.cancelled}</p> : null}
      </SectionCard>
      <SectionCard title="Tokens" {...open}>
        <StackedBarChart
          title="Tokens"
          valueLabel="Tokens"
          bucket={range.bucket}
          series={[{ label: 'Input' }, { label: 'Output' }]}
          // Input holds the cache tokens (D11).
          points={points.map((point) => ({ at: point.at, values: [point.totals.input + point.totals.cacheRead + point.totals.cacheWrite, point.totals.output] }))}
        />
      </SectionCard>
      {table('model', 'model', breakdowns.model, ModelTable)}
      {own ? null : table('API key', 'key', breakdowns.key, KeyTable)}
      {own ? null : table('team', 'team', breakdowns.team, NodeTable)}
      {own ? null : table('project', 'project', breakdowns.project, NodeTable)}
    </>
  );
}
