// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { BarChart, type BarChartPoint } from '../src/components/bar-chart';
import { expectNoAxeViolations } from './axe';

const series = [
  { label: 'Succeeded', tone: 'primary' },
  { label: 'Failed or refused', tone: 'destructive' },
] as const;

const points = [
  { label: '28 Dec 2026, 13:00 UTC', shortLabel: '13:00', values: [1200, 0] },
  { label: '28 Dec 2026, 14:00 UTC', shortLabel: '14:00', values: [600, 300] },
  { label: '28 Dec 2026, 15:00 UTC', shortLabel: '15:00', values: [null, null] },
];

const chart = <BarChart title="Requests for each hour" series={series} points={points} xLabel="Hour (UTC)" yLabel="Requests" />;

const axisLabels = (container: HTMLElement): string[] => [...container.querySelectorAll('[data-slot="x-tick"]')].map((t) => t.textContent ?? '');

function dayPoints(count: number): BarChartPoint[] {
  return Array.from({ length: count }, (_, i) => ({ label: `day ${String(i)}`, shortLabel: `d${String(i)}`, values: [i] }));
}

describe('BarChart', () => {
  it('has a table with every number', () => {
    render(chart);
    const table = screen.getByRole('table', { name: 'Requests for each hour' });
    expect(
      within(table)
        .getAllByRole('columnheader')
        .map((c) => c.textContent),
    ).toEqual(['Hour (UTC)', 'Succeeded', 'Failed or refused']);
    expect(within(table).getAllByRole('rowheader')).toHaveLength(3);
    expect(within(table).getByRole('row', { name: /13:00 UTC/ })).toHaveTextContent('1,200');
    expect(within(table).getByRole('row', { name: /15:00 UTC/ })).toHaveTextContent(/No value.*No value/);
  });

  it('keeps zero and no value different in the table', () => {
    render(chart);
    const cells = within(screen.getByRole('row', { name: /13:00 UTC/ })).getAllByRole('cell');
    expect(cells.map((c) => c.textContent)).toEqual(['1,200', '0']);
  });

  it('tells a screen reader the unit of the values', () => {
    render(<BarChart title="Spend" series={[{ label: 'Cost', tone: 'primary' }]} points={dayPoints(2)} xLabel="Day (UTC)" yLabel="USD" />);
    expect(screen.getByText('Unit: USD').closest('[aria-hidden="true"]')).toBeNull();
  });

  it('gives each number to a screen reader one time', () => {
    const { container } = render(chart);
    const readable = container.cloneNode(true) as HTMLElement;
    readable.querySelectorAll('[aria-hidden="true"]').forEach((node) => node.remove());
    expect(readable.textContent?.match(/1,200/g)).toHaveLength(1);
    expect(screen.getByRole('table').closest('.sr-only')).not.toBeNull();
  });

  it('stacks the second series on the first', () => {
    const { container } = render(chart);
    const bars = [...container.querySelectorAll('rect[data-series]')];
    expect(bars).toHaveLength(3); // 1200, 600, 300: no bar for 0 or null
    const [, low, high] = bars.map((b) => ({ y: Number(b.getAttribute('y')), h: Number(b.getAttribute('height')) }));
    expect(high!.y + high!.h).toBeCloseTo(low!.y);
    expect(low!.h / high!.h).toBeCloseTo(2);
  });

  describe('a bucket with no value', () => {
    const one = [{ label: 'Cost', tone: 'primary' }] as const;
    const bucket = (values: (number | null)[]) => [{ label: 'a', shortLabel: 'a', values }];
    const marks = (container: HTMLElement) => [...container.querySelectorAll('[data-slot="no-value"]')];

    it('has a mark below the base line, with a title', () => {
      const { container } = render(<BarChart title="t" series={one} points={bucket([null])} xLabel="x" yLabel="y" />);
      const [mark] = marks(container);
      expect(marks(container)).toHaveLength(1);
      expect(mark!.querySelector('title')).toHaveTextContent('a: No value');
      // A bar goes up from the base line (200). The mark is below it, so it is not a small value.
      expect(Number(mark!.getAttribute('y'))).toBeGreaterThan(200);
      expect(mark).toHaveClass('fill-muted-foreground');
      expect(container.querySelectorAll('rect[data-series]')).toHaveLength(0);
      expect(screen.getByRole('listitem')).toHaveTextContent('No value');
    });

    it('is different from zero, which draws nothing', () => {
      const { container } = render(<BarChart title="t" series={one} points={bucket([0])} xLabel="x" yLabel="y" />);
      expect(marks(container)).toHaveLength(0);
      expect(container.querySelectorAll('rect[data-series]')).toHaveLength(0);
      expect(screen.queryByRole('list')).toBeNull();
    });

    it('has a mark and a bar when one series of the stack has no value', () => {
      const { container } = render(<BarChart title="t" series={series} points={bucket([null, 5])} xLabel="x" yLabel="y" />);
      expect(container.querySelectorAll('rect[data-series]')).toHaveLength(1);
      expect(marks(container)).toHaveLength(1);
      expect(marks(container)[0]!.querySelector('title')!.textContent).toBe('Succeeded, a: No value');
      expect(within(screen.getByRole('list')).getByText('No value in one or more series')).toBeInTheDocument();
    });

    it('has one title for the bucket when no series has a value', () => {
      const { container } = render(<BarChart title="t" series={series} points={bucket([null, null])} xLabel="x" yLabel="y" />);
      expect(marks(container).map((m) => m.textContent)).toEqual(['a: No value']);
    });
  });

  it('makes a small value visible', () => {
    const { container } = render(
      <BarChart
        title="t"
        series={[{ label: 's', tone: 'muted' }]}
        points={[...dayPoints(1), { label: 'a', shortLabel: 'a', values: [1_000_000] }, { label: 'b', shortLabel: 'b', values: [1] }]}
        xLabel="x"
        yLabel="y"
      />,
    );
    const heights = [...container.querySelectorAll('rect[data-series]')].map((b) => Number(b.getAttribute('height')));
    expect(heights).toHaveLength(2);
    expect(Math.min(...heights)).toBe(1);
    expect(container.querySelector('rect[data-series="0"]')).toHaveClass('fill-muted-foreground');
  });

  it('uses the token classes', () => {
    const { container } = render(chart);
    expect(container.querySelector('rect[data-series="0"]')).toHaveClass('fill-primary');
    expect(container.querySelector('rect[data-series="1"]')).toHaveClass('fill-destructive');
    expect(container.querySelector('line')).toHaveClass('stroke-border');
    for (const text of container.querySelectorAll('svg text')) expect(text).toHaveClass('fill-muted-foreground');
    expect(container.innerHTML).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(|oklch\(/i);
  });

  it('has one tab stop, the data disclosure, and none in the drawing', async () => {
    const user = userEvent.setup();
    const { container } = render(
      <>
        <button type="button">before</button>
        {chart}
        <button type="button">after</button>
      </>,
    );
    const drawings = [...container.querySelectorAll('svg')];
    expect(drawings).toHaveLength(4); // the chart and the three marks of the legend
    for (const svg of drawings) {
      expect(svg).toHaveAttribute('aria-hidden', 'true');
      expect(svg).toHaveAttribute('focusable', 'false');
      expect(svg.querySelector('[tabindex], button, a')).toBeNull();
    }
    await user.tab();
    expect(screen.getByRole('button', { name: 'before' })).toHaveFocus();
    await user.tab();
    expect(screen.getByText('Show data').closest('summary')).toHaveFocus();
    await user.tab();
    expect(screen.getByRole('button', { name: 'after' })).toHaveFocus();
  });

  it('shows the one table to all users when the disclosure opens', async () => {
    const user = userEvent.setup();
    const { container } = render(chart);
    const details = container.querySelector('details')!;
    const table = screen.getByRole('table', { name: 'Requests for each hour' });
    const holder = details.nextElementSibling!;
    expect(details.open).toBe(false);
    // The table is not in <details>, so a screen reader reads it when the disclosure is closed.
    expect(table.closest('details')).toBeNull();
    expect(holder).toContainElement(table);
    // CSS hides the table while the disclosure is closed, and shows it while it is open.
    expect(details).toHaveClass('peer');
    expect(holder).toHaveClass('sr-only', 'peer-open:not-sr-only');
    await user.click(screen.getByText('Show data'));
    expect(details.open).toBe(true);
    expect(container.querySelectorAll('table')).toHaveLength(1);
  });

  it('has no scroll container, which Chromium makes a tab stop also while it is hidden', () => {
    const { container } = render(chart);
    for (const node of container.querySelectorAll('*')) expect(node.getAttribute('class') ?? '').not.toMatch(/\boverflow-(x-|y-)?(auto|scroll)\b/);
  });

  it('takes the name of the disclosure from dataLabel', () => {
    const { container } = render(<BarChart title="t" series={series} points={points} xLabel="x" yLabel="y" dataLabel="Show the numbers" />);
    expect(container.querySelector('summary')).toHaveTextContent('Show the numbers');
  });

  it('names the series, the bucket and the value of each bar segment for hover', () => {
    const { container } = render(<BarChart title="t" series={series} points={points} xLabel="x" yLabel="y" />);
    expect([...container.querySelectorAll('rect[data-series] > title')].map((t) => t.textContent)).toEqual([
      'Succeeded, 28 Dec 2026, 13:00 UTC: 1,200',
      'Succeeded, 28 Dec 2026, 14:00 UTC: 600',
      'Failed or refused, 28 Dec 2026, 14:00 UTC: 300',
    ]);
  });

  it('shows a legend for two series', () => {
    render(chart);
    expect(
      within(screen.getByRole('list'))
        .getAllByRole('listitem')
        .map((i) => i.textContent),
    ).toEqual(['Succeeded', 'Failed or refused', 'No value in one or more series']);
  });

  it('shows no legend for one series', () => {
    render(<BarChart title="t" series={[{ label: 'Only', tone: 'primary' }]} points={dayPoints(3)} xLabel="x" yLabel="y" />);
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('uses formatValue at the axis and in the table', () => {
    const { container } = render(<BarChart title="t" series={series} points={points} xLabel="x" yLabel="y" formatValue={(v) => `$${String(v)}`} />);
    expect(container.querySelector('svg[viewBox="0 0 640 240"]')).toHaveTextContent('$2000');
    expect(screen.getByRole('table')).toHaveTextContent('$1200');
  });

  it('does not round a small value to zero', () => {
    render(<BarChart title="t" series={[{ label: 's', tone: 'primary' }]} points={[{ label: 'a', shortLabel: 'a', values: [0.000025] }]} xLabel="x" yLabel="USD" />);
    expect(screen.getByRole('cell')).toHaveTextContent('0.000025');
  });

  it.each([
    [48, 8],
    [366, 8],
  ])('shows at most 8 labels at the horizontal axis for %d points', (count, limit) => {
    const { container } = render(<BarChart title="t" series={[{ label: 's', tone: 'primary' }]} points={dayPoints(count)} xLabel="x" yLabel="y" />);
    const labels = axisLabels(container);
    expect(labels.length).toBeLessThanOrEqual(limit);
    expect(labels[0]).toBe('d0');
  });

  it('keeps a long value label inside the drawing', () => {
    const format = (v: number): string => `USD ${new Intl.NumberFormat('en-US').format(v)}.00`;
    const { container } = render(<BarChart title="t" series={series} points={[{ label: 'a', shortLabel: 'a', values: [90_000_000, 0] }]} xLabel="x" yLabel="y" formatValue={format} />);
    const tick = [...container.querySelectorAll('[data-slot="y-tick"]')].at(-1)!;
    // The text ends at x. About 7 units for each character at this font size.
    expect(Number(tick.getAttribute('x'))).toBeGreaterThanOrEqual(format(100_000_000).length * 7);
  });

  it('sizes the axis text in viewBox units, so the left margin holds the widest label', () => {
    const format = (v: number): string => `${new Intl.NumberFormat('en-US').format(v)}.000000`;
    const { container } = render(<BarChart title="t" series={series} points={[{ label: 'a', shortLabel: 'a', values: [90_000_000, 0] }]} xLabel="x" yLabel="y" formatValue={format} />);
    const drawing = container.querySelector('svg[viewBox="0 0 640 240"]')!;
    const fontSize = Number(drawing.getAttribute('font-size'));
    expect(fontSize).toBe(12);
    // A rem size does not scale with the viewBox. A large default font size of the browser then cuts
    // the labels.
    for (const node of [drawing, ...drawing.querySelectorAll('*')]) expect(node.getAttribute('class') ?? '').not.toMatch(/\btext-(xs|sm|base|lg|\d*xl|\[)/);
    const ticks = [...drawing.querySelectorAll('[data-slot="y-tick"]')];
    const widest = Math.max(...ticks.map((t) => t.textContent.length));
    // A digit of a common sans-serif font is at most 0.64 of the font size.
    for (const tick of ticks) expect(Number(tick.getAttribute('x'))).toBeGreaterThanOrEqual(widest * fontSize * 0.64);
  });

  it.each([
    ['no points', []],
    ['zeros', [{ label: 'a', shortLabel: 'a', values: [0, 0] }]],
    ['one value', [{ label: 'a', shortLabel: 'a', values: [5] }]],
    ['not finite', [{ label: 'a', shortLabel: 'a', values: [Number.NaN, -1] }]],
  ])('draws no NaN with %s', (name, p) => {
    const { container } = render(<BarChart title="t" series={series} points={p} xLabel="x" yLabel="y" />);
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(container.querySelectorAll('rect[data-series]')).toHaveLength(name === 'one value' ? 1 : 0);
    expect(container.querySelectorAll('[data-slot="y-tick"]').length).toBeGreaterThan(0);
  });

  it('renders on the server without client code', () => {
    expect(renderToStaticMarkup(chart)).toContain('<figure');
    expect(readFileSync(join(process.cwd(), 'src/components/bar-chart.tsx'), 'utf8')).not.toContain("'use client'");
  });

  it('has no axe violation', async () => {
    const { container } = render(chart);
    await expectNoAxeViolations(container);
  });
});
