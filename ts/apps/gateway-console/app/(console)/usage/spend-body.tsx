// SPDX-License-Identifier: Apache-2.0
//
// The cards, the chart and the tables of the Spend page (SMA-1150). It gets plain data. A value is a
// sum of priced requests only, and a missing price is never $0. No table goes to a chart: a ranking of
// the spend by model would show the numbers of the table "By model" again.
import type { ReactElement } from 'react';
import { SectionCard, StatCard, StatGrid } from '@paigasus/ui';
import { StackedBarChart } from '@paigasus/ui/charts';
import { USAGE_COPY } from './copy';
import { averageUsd, estimateSpendUsd, formatCount, formatUsd, noPriceNote } from './format';
import type { UsageRange } from './query';
import { SpendKeyTable, SpendModelTable, SpendNameTable } from './spend-tables';
import type { BreakdownRowView, PointView, ReportView } from './view';

/**
 * The value of one bucket. When the period has no spend (no request has a price), no bucket has a
 * value, as the card "Spend" has none. Else a bucket has its sum. A bucket with no sum has no value
 * when a request in it has no price. It is 0 when nothing in it has a cost: no request, or only
 * requests with no tokens, for example refused ones.
 */
function barValue(point: PointView, noSpend: boolean): number | null {
  if (noSpend) return null;
  if (point.totals.costUsd !== null) return Number(point.totals.costUsd);
  return point.totals.noPrice > 0 ? null : 0;
}

/** `titlePrefix` changes "By model" to "Spend by model", for a page with both usage and spend (D15). */
export function SpendBody({ report, range, titlePrefix }: { readonly report: ReportView; readonly range: UsageRange; readonly titlePrefix?: string }): ReactElement {
  const { totals, points, breakdowns } = report;
  const note = noPriceNote(totals);
  const noSpend = totals.costUsd === null;
  const open = range.open ? { description: range.bucket === 'day' ? USAGE_COPY.lastDay : USAGE_COPY.lastHour } : {};
  const title = (by: string): string => (titlePrefix === undefined ? `By ${by}` : `${titlePrefix} by ${by}`);
  const table = (by: string, rows: readonly BreakdownRowView[] | undefined, Table: typeof SpendModelTable): ReactElement | null =>
    rows === undefined ? null : (
      <SectionCard title={title(by)}>
        <Table label={title(by)} rows={rows} />
      </SectionCard>
    );
  // The own view has only "By model".
  const own = report.visibility === 'own';
  return (
    <>
      <StatGrid>
        <StatCard label="Spend" value={formatUsd(totals.costUsd)} {...(note === null ? {} : { note })} />
        <StatCard label="Average for each priced request" value={averageUsd(totals)} />
        <StatCard label="Requests with no price" value={formatCount(totals.noPrice)} />
        <StatCard label="Spend from estimates" value={estimateSpendUsd(totals)} />
      </StatGrid>
      <SectionCard title="Spend" {...open}>
        <StackedBarChart
          title="Spend"
          valueLabel="USD"
          format="usd"
          bucket={range.bucket}
          emptyTitle={totals.noPrice > 0 ? 'No price' : 'No data'}
          series={[{ label: 'Spend', color: 1 }]}
          points={points.map((point) => ({ at: point.at, values: [barValue(point, noSpend)] }))}
        />
      </SectionCard>
      {table('model', breakdowns.model, SpendModelTable)}
      {own ? null : table('API key', breakdowns.key, SpendKeyTable)}
      {own ? null : table('team', breakdowns.team, SpendNameTable)}
      {own ? null : table('project', breakdowns.project, SpendNameTable)}
      {own ? null : table('user', breakdowns.principal, SpendNameTable)}
    </>
  );
}
