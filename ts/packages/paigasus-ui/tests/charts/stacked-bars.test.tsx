// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act } from 'react';
import { hydrateRoot } from 'react-dom/client';
import { renderToString } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { StackedBarChart } from '../../src/charts/stacked-bars';
import type { TimePoint, TimeSeriesProps } from '../../src/charts/types';
import { expectNoAxeViolations } from '../axe';
import { axisTexts, drawing, hover, marks, movePointer, openTooltip, stubWidth } from './support';

const series = [{ label: 'Succeeded' }, { label: 'Failed or refused', color: 'danger' }] as const;

const points: TimePoint[] = [
  { at: '2026-12-28T13:00:00Z', values: [1200, 0] },
  { at: '2026-12-28T14:00:00Z', values: [600, 300] },
  { at: '2026-12-28T15:00:00Z', values: [null, null] },
];

const FIRST = 'var(--pgs-chart-1)';
const DANGER = 'var(--pgs-destructive)';
const NO_DATA = 'var(--pgs-chart-no-data)';

function chart(props: Partial<TimeSeriesProps> = {}) {
  return <StackedBarChart title="Requests for each hour" valueLabel="Requests" bucket="hour" series={series} points={points} {...props} />;
}

const num = (node: Element, name: string): number => Number(node.getAttribute(name));

/** The bar of one colour in one bucket (0-based), from left to right. */
function bar(container: HTMLElement, color: string, bucket: number): SVGElement {
  const found = marks(container, 'bar', color).sort((a, b) => num(a, 'x') - num(b, 'x'));
  return found[bucket]!;
}

const center = (node: Element): number => num(node, 'x') + num(node, 'width') / 2;

function days(count: number): TimePoint[] {
  return Array.from({ length: count }, (_, index) => ({ at: new Date(Date.UTC(2026, 0, 1 + index)).toISOString(), values: [index] }));
}

let restoreWidth: (() => void) | undefined;

afterEach(() => {
  restoreWidth?.();
  restoreWidth = undefined;
});

describe('StackedBarChart', () => {
  it('stacks the second series on the first', () => {
    const { container } = render(chart());
    const low = bar(container, FIRST, 1);
    const high = bar(container, DANGER, 1);
    expect(num(high, 'y') + num(high, 'height')).toBeCloseTo(num(low, 'y'));
    expect(num(low, 'height') / num(high, 'height')).toBeCloseTo(2);
    // Zero is a value: it has a bar of height 0.
    expect(num(bar(container, DANGER, 0), 'height')).toBe(0);
  });

  it('marks a bucket with no value below the base line', () => {
    const { container } = render(chart());
    const found = marks(container, 'text', NO_DATA);
    expect(found).toHaveLength(1);
    const baseLine = num(bar(container, FIRST, 0), 'y') + num(bar(container, FIRST, 0), 'height');
    expect(num(found[0]!, 'y') + num(found[0]!, 'dy')).toBeGreaterThan(baseLine);
    // No bar for the bucket with no value.
    expect(marks(container, 'bar', FIRST)).toHaveLength(2);
    expect(within(screen.getByRole('list')).getByText('No value')).toBeInTheDocument();
  });

  it('marks a bucket with one null and draws the other series', () => {
    const { container } = render(chart({ points: [{ at: '2026-12-28T14:00:00Z', values: [null, 5] }] }));
    expect(marks(container, 'text', NO_DATA)).toHaveLength(1);
    expect(marks(container, 'bar', DANGER)).toHaveLength(1);
    expect(marks(container, 'bar', FIRST)).toHaveLength(0);
  });

  it('makes a small value visible', () => {
    const { container } = render(
      chart({
        series: [{ label: 's' }],
        points: [
          { at: '2026-12-28T13:00:00Z', values: [1_000_000] },
          { at: '2026-12-28T14:00:00Z', values: [1] },
        ],
      }),
    );
    const height = num(bar(container, FIRST, 1), 'height');
    expect(height).toBeGreaterThanOrEqual(1);
    expect(height).toBeLessThanOrEqual(2);
    // The table shows the true value.
    expect(within(screen.getByRole('row', { name: /14:00/ })).getByRole('cell')).toHaveTextContent(/^1$/);
  });

  it('shows both axis texts and the bucket labels', () => {
    const { container } = render(chart());
    const texts = axisTexts(container);
    expect(texts).toEqual(expect.arrayContaining(['Requests', 'Hour (UTC)', '28 Dec 13:00', '14:00']));
  });

  it.each([
    [undefined, 8],
    [320, 4],
  ])('shows few bucket labels at the width %s', (width, limit) => {
    if (width !== undefined) restoreWidth = stubWidth(width);
    const { container } = render(chart({ bucket: 'day', series: [{ label: 's' }], points: days(366) }));
    const labels = axisTexts(container).filter((text) => /^\d{1,2} [A-Z][a-z]{2}$/.test(text));
    expect(labels.length).toBeGreaterThan(0);
    expect(labels.length).toBeLessThanOrEqual(limit);
    expect(labels).toContain('1 Jan');
    if (width !== undefined) expect(drawing(container).getAttribute('viewBox')).toBe('0 0 320 240');
  });

  // The library measures the card at its old place. So the width must not depend on that place: else
  // the card grows over some frames. jsdom has no layout, so this test pins the classes only.
  it('gives the tooltip card a width that does not depend on its place', async () => {
    const { container } = render(chart());
    const tooltip = await hover(container, center(bar(container, FIRST, 1)), 100);
    expect(tooltip).toHaveClass('w-max!', 'max-w-[min(30rem,calc(100%-1rem))]!');
  });

  it('shows the whole bucket in the tooltip', async () => {
    const { container } = render(chart());
    const tooltip = await hover(container, center(bar(container, FIRST, 1)), 100);
    expect(tooltip).toHaveTextContent('28 Dec 2026, 14:00 UTC');
    expect(tooltip).toHaveTextContent(/Succeeded600/);
    expect(tooltip).toHaveTextContent(/Failed or refused300/);
  });

  it('shows the true value in the tooltip, not the raised one', async () => {
    const { container } = render(
      chart({
        series: [{ label: 's' }],
        points: [
          { at: '2026-12-28T13:00:00Z', values: [1_000_000] },
          { at: '2026-12-28T14:00:00Z', values: [1] },
        ],
      }),
    );
    const tooltip = await hover(container, center(bar(container, FIRST, 1)), 100);
    expect(tooltip).toHaveTextContent(/s1$/);
  });

  it('opens the tooltip at a bucket with no value', async () => {
    const { container } = render(chart());
    const mark = marks(container, 'text', NO_DATA)[0]!;
    const tooltip = await hover(container, num(mark, 'x'), 100);
    expect(tooltip).toHaveTextContent('28 Dec 2026, 15:00 UTC');
    expect(within(tooltip).getAllByText('No value', { ignore: false })).toHaveLength(2);
  });

  it('does not pin the tooltip and does not take the focus', async () => {
    const user = userEvent.setup();
    const { container } = render(chart());
    const x = center(bar(container, FIRST, 1));
    await hover(container, x, 100);
    // The click is at the bucket, so a tooltip that can be pinned would be pinned.
    await user.pointer({ keys: '[MouseLeft]', target: drawing(container), coords: { clientX: x, clientY: 100 } });
    expect(screen.queryByRole('dialog', { hidden: true })).toBeNull();
    expect(document.body).toHaveFocus();
    await user.tab();
    expect(screen.getByText('Show data').closest('summary')).toHaveFocus();
  });

  it('hides the drawing and its live region', async () => {
    const { container } = render(chart());
    const tooltip = await hover(container, center(bar(container, FIRST, 1)), 100);
    expect(drawing(container).closest('[aria-hidden="true"]')).not.toBeNull();
    expect(tooltip.closest('[aria-hidden="true"]')).not.toBeNull();
    for (const live of container.querySelectorAll('[aria-live], [role="status"]')) expect(live.closest('[aria-hidden="true"]')).not.toBeNull();
    expect(drawing(container)).toHaveAttribute('tabindex', '-1');
  });

  it('uses only colour tokens', () => {
    const { container } = render(chart());
    expect(drawing(container).outerHTML).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(|oklch\(/i);
  });

  it.each([
    ['a bar', 1],
    ['the mark of a missing value', 2],
  ])('uses only colour tokens during a hover over %s', async (_name, bucket) => {
    const { container } = render(chart());
    const x = bucket === 2 ? num(marks(container, 'text', NO_DATA)[0]!, 'x') : center(bar(container, FIRST, bucket));
    await hover(container, x, 100);
    const paints = [drawing(container), ...drawing(container).querySelectorAll('*')].flatMap((node) => ['fill', 'stroke'].flatMap((name) => node.getAttribute(name) ?? []));
    expect(paints.filter((paint) => !/^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/.test(paint))).toEqual([]);
  });

  it('keeps two series with the same label', () => {
    const { container } = render(chart({ series: [{ label: 'Same' }, { label: 'Same' }] }));
    expect(within(screen.getByRole('list')).getAllByText('Same')).toHaveLength(2);
    expect(within(screen.getByRole('table')).getAllByRole('columnheader', { name: 'Same' })).toHaveLength(2);
    const x = num(bar(container, FIRST, 1), 'x');
    expect(marks(container, 'bar', 'var(--pgs-chart-2)').some((node) => num(node, 'x') === x && num(node, 'height') > 0)).toBe(true);
  });

  it('keeps HTML in a label as text', async () => {
    const label = '<img src=x onerror=alert(1)>';
    const { container } = render(chart({ series: [{ label }] }));
    const tooltip = await hover(container, center(bar(container, FIRST, 1)), 100);
    expect(tooltip).toHaveTextContent(label);
    expect(container.querySelector('img')).toBeNull();
  });

  it('follows new data', () => {
    const { container, rerender } = render(chart());
    rerender(chart({ points: [{ at: '2026-12-28T16:00:00Z', values: [5, 0] }] }));
    expect(marks(container, 'bar', FIRST)).toHaveLength(1);
    expect(marks(container, 'text', NO_DATA)).toHaveLength(0);
    expect(within(screen.getByRole('table')).getAllByRole('rowheader')).toHaveLength(1);
    expect(screen.getByRole('table')).not.toHaveTextContent('13:00');
  });

  it('removes the tooltip text of old data', async () => {
    const { container, rerender } = render(chart());
    await hover(container, center(bar(container, FIRST, 1)), 100);
    rerender(chart({ points: [{ at: '2026-12-28T16:00:00Z', values: [5, 0] }] }));
    expect(container.querySelector('.ts-chart-tooltip')?.textContent ?? '').not.toContain('14:00');
  });

  it.each([
    ['no points', [], 0],
    ['zeros', [{ at: '2026-12-28T14:00:00Z', values: [0, 0] }], 2],
    ['one value', [{ at: '2026-12-28T14:00:00Z', values: [5, null] }], 1],
    ['not finite', [{ at: '2026-12-28T14:00:00Z', values: [Number.NaN, -1] }], 0],
  ] as const)('draws no NaN with %s', (name, data, bars) => {
    const { container } = render(chart({ points: data }));
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(container.querySelectorAll('.ts-chart__bar rect')).toHaveLength(bars);
    if (name === 'no points' || name === 'not finite') expect(screen.getByRole('heading', { name: 'No data' })).toBeInTheDocument();
  });

  it('draws on the server and hydrates with no error', async () => {
    const html = renderToString(chart());
    expect(html).toContain('ts-chart__bar');
    expect(readFileSync(join(process.cwd(), 'src/charts/stacked-bars.tsx'), 'utf8')).toContain("'use client'");
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const host = document.createElement('div');
    host.innerHTML = html;
    document.body.append(host);
    const root = await act(async () => {
      await Promise.resolve();
      return hydrateRoot(host, chart());
    });
    expect(error).not.toHaveBeenCalled();
    act(() => root.unmount());
    host.remove();
    error.mockRestore();
  });

  it('has no axe violation', async () => {
    const { container } = render(chart());
    await expectNoAxeViolations(container);
  });
});

/*
 * Seven daily buckets in a wide card (SMA-1123). A column is about 135 px wide, so the library
 * default of 48 px does not reach its edge. Values: 500, 0, no value, 1, 200, 300, 400.
 */
describe('StackedBarChart, the column of a bucket', () => {
  const week: TimePoint[] = [500, 0, null, 1, 200, 300, 400].map((value, index) => ({
    at: new Date(Date.UTC(2026, 0, 1 + index, 12)).toISOString(),
    values: [value],
  }));

  /** Renders the week. The grid lines of the y axis give the plot area. */
  function wide() {
    restoreWidth = stubWidth(1000);
    const view = render(chart({ bucket: 'day', series: [{ label: 'Requests' }], points: week }));
    const bars = marks(view.container, 'bar', FIRST).sort((a, b) => num(a, 'x') - num(b, 'x'));
    const [first, second] = [bars[0]!, bars[1]!];
    const step = center(second) - center(first);
    const grid = [...drawing(view.container).querySelectorAll('.ts-chart__grid line')];
    const heights = grid.map((line) => num(line, 'y1'));
    return {
      container: view.container,
      step,
      column: (index: number) => center(first) + index * step,
      top: Math.min(...heights),
      base: Math.max(...heights),
      left: num(grid[0]!, 'x1'),
    };
  }

  it.each([
    ['the value 0', 1, '2 Jan', '0'],
    ['no value', 2, '3 Jan', 'No value'],
    ['a short bar', 3, '4 Jan', '1'],
  ])('opens the tooltip far from the centre of a bucket with %s', async (_name, index, day, value) => {
    const { container, column, step, top, base } = wide();
    expect(step).toBeGreaterThan(120);
    for (const offset of [-(step / 2 - 2), -60, 60, step / 2 - 2]) {
      const tooltip = await hover(container, column(index) + offset, (top + base) / 2);
      expect(tooltip).toHaveTextContent(day);
      expect(within(tooltip).getByText(value)).toBeInTheDocument();
    }
  });

  it.each(['above the plot', 'below the axis', 'left of the axis'])('has no tooltip %s', async (place) => {
    const { container, column, top, base, left } = wide();
    const [x, y] = {
      'above the plot': [column(0), top - 4],
      'below the axis': [column(0), base + 12],
      'left of the axis': [left - 12, (top + base) / 2],
    }[place]! as [number, number];
    await movePointer(container, x, y);
    expect(openTooltip(container)).toBeNull();
    // A pointer that leaves the plot area closes an open tooltip.
    await hover(container, column(0), (top + base) / 2);
    await movePointer(container, x, y);
    expect(openTooltip(container)).toBeNull();
  });
});

/* The smallest bar (SMA-1123). Each case has a value that is too small for 1 px on its own. */
describe('StackedBarChart, a very small value', () => {
  const three = [{ label: 'a' }, { label: 'b', color: 2 }, { label: 'c', color: 3 }] as const;
  const buckets = (rows: number[][]): TimePoint[] => rows.map((values, index) => ({ at: new Date(Date.UTC(2026, 0, 1 + index)).toISOString(), values }));

  /** The plot area from the grid lines, and the height of each bar with a height above zero. */
  function drawn(rows: number[][], height?: number) {
    const series = three.slice(0, rows[0]!.length);
    const { container } = render(chart({ bucket: 'day', series, points: buckets(rows), ...(height === undefined ? {} : { height }) }));
    const lines = [...drawing(container).querySelectorAll('.ts-chart__grid line')].map((line) => num(line, 'y1'));
    const bars = ['var(--pgs-chart-1)', 'var(--pgs-chart-2)', 'var(--pgs-chart-3)'].flatMap((color) => marks(container, 'bar', color)).filter((node) => num(node, 'height') > 0);
    return {
      plot: Math.max(...lines) - Math.min(...lines),
      top: Math.min(...lines),
      highest: Math.min(...bars.map((node) => num(node, 'y'))),
      heights: bars.map((node) => num(node, 'height')),
      view: Number(drawing(container).getAttribute('viewBox')!.split(' ')[3]),
    };
  }

  it.each<[string, number[][], number | undefined]>([
    ['a highest bucket of 11', [[11], [0.001]], undefined],
    ['a highest bucket of 101', [[101], [0.001]], undefined],
    [
      'raised segments in the highest bucket of 100',
      [
        [99.998, 0.001, 0.001],
        [50, 0, 0],
      ],
      undefined,
    ],
    [
      'many raised segments',
      [
        [0.001, 0.001, 0.001],
        [100, 0, 0],
      ],
      undefined,
    ],
    ['the smallest height', [[100], [1]], 120],
    ['a height below the smallest one', [[100], [1]], 40],
  ])('has a bar of at least 1 px, below the top grid line, with %s', (_name, rows, height) => {
    const result = drawn(rows, height);
    expect(Math.min(...result.heights)).toBeGreaterThanOrEqual(0.999);
    // A small value stays small: it does not fill the plot.
    expect(Math.min(...result.heights)).toBeLessThan(2);
    // The large value has a bar that a reader can compare: the plot is not collapsed.
    expect(Math.max(...result.heights)).toBeGreaterThan(30);
    // The library does not clip a mark. So the domain must hold the raised segments.
    expect(result.highest).toBeGreaterThanOrEqual(result.top - 0.001);
  });

  it.each([
    [40, 120],
    [0, 120],
    [119, 120],
    [120, 120],
    [300, 300],
    [Number.NaN, 240],
  ])('draws the height %s as %s', (height, view) => {
    expect(drawn([[100], [1]], height).view).toBe(view);
  });
});

/*
 * The hour axis (SMA-1123). Only the first label of each day has the date. So a label that the library
 * hides must not take the date from the labels after it.
 */
describe('StackedBarChart, the day of each hour label', () => {
  const starts = [Date.UTC(2026, 11, 28, 14), Date.UTC(2027, 4, 30, 23)];
  const cases = starts.flatMap((start) => [320, 420, 470, 640, 1000].flatMap((width) => [24, 48, 72].map((count) => [new Date(start).toISOString(), width, count] as const)));

  it.each(cases)('from %s at %s px with %s buckets', (start, width, count) => {
    restoreWidth = stubWidth(width);
    const times = Array.from({ length: count }, (_, index) => new Date(Date.parse(start) + index * 3_600_000));
    const { container } = render(chart({ series: [{ label: 's' }], points: times.map((at, index) => ({ at: at.toISOString(), values: [index + 1] })) }));
    const centres = marks(container, 'bar', FIRST).map(center);
    let day: number | undefined;
    const labels = [...drawing(container).querySelectorAll('[data-ts-key^="x-tick-label"]')];
    expect(labels.length).toBeGreaterThan(1);
    for (const label of labels) {
      const x = num(label, 'x');
      const index = centres.reduce((best, centre, at) => (Math.abs(centre - x) < Math.abs(centres[best]! - x) ? at : best), 0);
      const dated = /^(\d{1,2}) [A-Z][a-z]{2} /.exec(label.textContent ?? '');
      if (dated) day = Number(dated[1]);
      expect(day, `"${label.textContent ?? ''}"`).toBe(times[index]!.getUTCDate());
    }
  });
});

/* The soft band behind the focused column (SMA-1123). */
describe('StackedBarChart, the band of the focused bucket', () => {
  /** The band that the reader can see. The library hides its layer with `visibility`. */
  function band(container: HTMLElement): SVGRectElement | null {
    const rect = container.querySelector<SVGRectElement>('rect.ts-chart__crosshair-band');
    return rect === null || rect.closest('[visibility="hidden"]') !== null ? null : rect;
  }
  const values = [500, 0, null, 200];
  const rows: TimePoint[] = values.map((value, index) => ({ at: new Date(Date.UTC(2026, 0, 1 + index, 12)).toISOString(), values: [value] }));

  function view(points: TimePoint[] = rows) {
    restoreWidth = stubWidth(1000);
    const result = render(chart({ bucket: 'day', series: [{ label: 'Requests' }], points }));
    const grid = [...drawing(result.container).querySelectorAll('.ts-chart__grid line')];
    const heights = grid.map((line) => num(line, 'y1'));
    const bars = marks(result.container, 'bar', FIRST).sort((a, b) => num(a, 'x') - num(b, 'x'));
    return {
      container: result.container,
      bars,
      step: (num(grid[0]!, 'x2') - num(grid[0]!, 'x1')) / (points.length + 0.2),
      left: num(grid[0]!, 'x1'),
      right: num(grid[0]!, 'x2'),
      top: Math.min(...heights),
      base: Math.max(...heights),
    };
  }

  it('has no band before a hover', () => {
    expect(band(view().container)).toBeNull();
  });

  it.each([
    ['a bar', 0],
    ['the value 0', 1],
    ['no value', 2],
  ])('covers the whole column of a bucket with %s, behind the bars', async (_name, index) => {
    const { container, step, left, top, base } = view();
    const column = left + step * (index + 0.6);
    await hover(container, column, (top + base) / 2);
    const rect = band(container)!;
    expect(num(rect, 'width')).toBeCloseTo(step);
    expect(center(rect)).toBeCloseTo(column);
    expect(num(rect, 'y')).toBeCloseTo(top);
    expect(num(rect, 'height')).toBeCloseTo(base - top);
    expect(rect).toHaveAttribute('fill', 'var(--pgs-chart-band)');
    // It paints below the marks, and it takes no pointer, no focus and no place for a screen reader.
    const firstMark = drawing(container).querySelector('.ts-chart__marks')!;
    expect(rect.compareDocumentPosition(firstMark) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    // The library sets no pointer rule, so the frame does. jsdom applies no Tailwind class.
    expect(rect.closest('[data-ts-focus-guide-layer]')).not.toBeNull();
    expect(container.querySelector('figure > div[aria-hidden="true"]')).toHaveClass('[&_[data-ts-focus-guide-layer]]:pointer-events-none');
    expect(rect.closest('[aria-hidden="true"]')).not.toBeNull();
    expect(rect.closest('[tabindex="0"]')).toBeNull();
    // The library clips the band to the plot.
    expect(rect.closest('[clip-path]')).not.toBeNull();
  });

  it.each(['above the plot', 'below the axis', 'left of the axis'])('goes away with the tooltip %s', async (place) => {
    const { container, step, left, top, base } = view();
    await hover(container, left + step / 2, (top + base) / 2);
    expect(band(container)).not.toBeNull();
    const [x, y] = { 'above the plot': [left + step / 2, top - 4], 'below the axis': [left + step / 2, base + 12], 'left of the axis': [left - 4, (top + base) / 2] }[place]! as [number, number];
    await movePointer(container, x, y);
    expect(openTooltip(container)).toBeNull();
    expect(band(container)).toBeNull();
  });

  it('is at least 6 px wide with 366 buckets', async () => {
    const points: TimePoint[] = days(366);
    const { container, left, top, base, step } = view(points);
    expect(step).toBeLessThan(3);
    await hover(container, left + step * 100.6, (top + base) / 2);
    expect(num(band(container)!, 'width')).toBeCloseTo(6);
  });
});
