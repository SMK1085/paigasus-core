// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act } from 'react';
import { hydrateRoot } from 'react-dom/client';
import { renderToString } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { LineChart } from '../../src/charts/line';
import type { TimePoint, TimeSeriesProps } from '../../src/charts/types';
import { expectNoAxeViolations } from '../axe';
import { axisTexts, drawing, hover, marks, movePointer, openTooltip, stubWidth } from './support';

const FIRST = 'var(--pgs-chart-1)';
const SECOND = 'var(--pgs-chart-2)';
const NO_DATA = 'var(--pgs-chart-no-data)';
const HOUR = 3_600_000;
const START = Date.UTC(2026, 11, 28, 20);

/** One point for each hour from 2026-12-28T20:00Z, with one value for each entry. */
function hours(values: readonly (number | null | readonly (number | null)[])[], start = START): TimePoint[] {
  return values.map((value, index) => ({ at: new Date(start + index * HOUR).toISOString(), values: Array.isArray(value) ? (value as (number | null)[]) : [value as number | null] }));
}

const points = hours([5, null, 7, null, null, 6, 6.5]);

function chart(props: Partial<TimeSeriesProps> = {}) {
  return <LineChart title="Latency for each hour" valueLabel="Seconds" bucket="hour" series={[{ label: 'p50' }]} points={points} {...props} />;
}

const num = (node: Element, name: string): number => Number(node.getAttribute(name));

/** The paths of one colour, in the order of the drawing. */
const paths = (container: HTMLElement, color: string): string[] => marks(container, 'line', color).map((node) => node.getAttribute('d') ?? '');

/** The x and y of all points of the lines of one colour. */
function vertices(container: HTMLElement, color: string): [number, number][] {
  return paths(container, color).flatMap((path) => [...path.matchAll(/[ML]\s*(-?[\d.e+-]+)[ ,](-?[\d.e+-]+)/g)].map((match) => [Number(match[1]), Number(match[2])] as [number, number]));
}

/** The plot area from the horizontal grid lines. */
function plot(container: HTMLElement) {
  const grid = [...drawing(container).querySelectorAll('.ts-chart__grid line')];
  const heights = grid.map((line) => num(line, 'y1'));
  return { left: num(grid[0]!, 'x1'), right: num(grid[0]!, 'x2'), top: Math.min(...heights), base: Math.max(...heights) };
}

let restoreWidth: (() => void) | undefined;

afterEach(() => {
  restoreWidth?.();
  restoreWidth = undefined;
});

describe('LineChart', () => {
  // The library measures the card at its old place. So the width must not depend on that place: else
  // the card grows over some frames. jsdom has no layout, so this test pins the classes only.
  it('gives the tooltip card a width that does not depend on its place', async () => {
    const { container } = render(chart());
    const tooltip = await hover(container, (plot(container).left + plot(container).right) / 2, (plot(container).top + plot(container).base) / 2);
    expect(tooltip).toHaveClass('w-max!', 'max-w-[min(30rem,calc(100%-1rem))]!');
  });

  it('breaks the line at a gap and shows single values as dots', () => {
    const { container } = render(chart());
    const dots = marks(container, 'dot', FIRST);
    expect(dots).toHaveLength(2);
    expect(dots.map((node) => num(node, 'r'))).toEqual([2, 2]);
    expect(paths(container, FIRST).at(-1)).toMatch(/L/);
    // Three segments. The first two have one point each, so they have no line. The last one has two points.
    expect(paths(container, FIRST)).toHaveLength(3);
    expect(paths(container, FIRST).map((path) => path.split('L').length - 1)).toEqual([0, 0, 1]);
  });

  it('marks each bucket with no value', () => {
    const { container } = render(chart());
    const found = marks(container, 'text', NO_DATA);
    expect(found).toHaveLength(3);
    const { base } = plot(container);
    for (const mark of found) expect(num(mark, 'y') + num(mark, 'dy')).toBeGreaterThan(base);
    expect(within(screen.getByRole('list')).getByText('No value')).toBeInTheDocument();
  });

  it('draws one line for each series in its colour', () => {
    const { container } = render(
      chart({
        series: [{ label: 'a' }, { label: 'b' }],
        points: hours([
          [1, 3],
          [2, 4],
        ]),
      }),
    );
    expect(marks(container, 'line', FIRST)).toHaveLength(1);
    expect(marks(container, 'line', SECOND)).toHaveLength(1);
    expect(within(screen.getByRole('list')).getAllByRole('listitem')).toHaveLength(2);
  });

  it.each([[[1000, 1010]], [[1000, null, 1010]]] as const)('starts the axis at zero with %j', (values) => {
    const { container } = render(chart({ points: hours(values) }));
    expect(axisTexts(container)).toContain('0');
  });

  it('keeps a negative value', () => {
    const { container } = render(chart({ points: hours([-5, 3]) }));
    expect(axisTexts(container).some((text) => text.startsWith('-'))).toBe(true);
    expect(within(screen.getByRole('table')).getByRole('cell', { name: '-5' })).toBeInTheDocument();
  });

  it('draws only negative values, and only zeros', () => {
    const negative = render(chart({ points: hours([-5, -3]) }));
    expect(negative.container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(marks(negative.container, 'line', FIRST)).toHaveLength(1);
    negative.unmount();
    const zeros = render(chart({ points: hours([0, 0]) }));
    expect(zeros.container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(marks(zeros.container, 'line', FIRST)).toHaveLength(1);
    expect(screen.queryByRole('heading', { name: 'No data' })).toBeNull();
  });

  it('shows the day at the first label of each day', () => {
    const { container } = render(chart());
    expect(axisTexts(container)).toEqual(expect.arrayContaining(['28 Dec 20:00', '29 Dec 00:00', 'Seconds', 'Hour (UTC)']));
  });

  it.each([640, 1000])('labels both ends, with no labels that touch, when buckets are left out, at %s px', (width) => {
    restoreWidth = stubWidth(width);
    // 24 hours, then one hour 11 days later.
    const list = [...hours(Array.from({ length: 24 }, () => 1)), { at: '2027-01-08T20:00:00Z', values: [2] }];
    const { container } = render(chart({ points: list }));
    const labels = [...drawing(container).querySelectorAll('[data-ts-key^="x-tick-label"]')].map((node) => [num(node, 'x'), (node.textContent ?? '').length] as const);
    expect(labels.length).toBeGreaterThan(1);
    labels.slice(1).forEach(([x, length], at) => expect(x - labels[at]![0]).toBeGreaterThanOrEqual(((length + labels[at]![1]) / 2) * 7 + 4));
  });

  it('shows the bucket in the tooltip, also where it has no value', async () => {
    const { container } = render(chart());
    const mark = marks(container, 'text', NO_DATA)[0]!;
    const { top, base } = plot(container);
    const tooltip = await hover(container, num(mark, 'x'), (top + base) / 2);
    expect(tooltip).toHaveTextContent('28 Dec 2026, 21:00 UTC');
    expect(within(tooltip).getByText('No value')).toBeInTheDocument();
  });

  it('shows all series of the bucket in the tooltip', async () => {
    const { container } = render(
      chart({
        series: [{ label: 'a' }, { label: 'b' }],
        points: hours([
          [1, 3],
          [2, null],
        ]),
      }),
    );
    const { right, top, base } = plot(container);
    const tooltip = await hover(container, right - 1, (top + base) / 2);
    expect(tooltip).toHaveTextContent(/a2/);
    expect(tooltip).toHaveTextContent(/bNo value/);
  });

  it('opens the tooltip far from a point, and only in the plot area', async () => {
    restoreWidth = stubWidth(1000);
    const { container } = render(chart({ points: hours([1, 2, 3]) }));
    const { left, top, base } = plot(container);
    const [first] = vertices(container, FIRST);
    const x = first![0] + 100;
    await hover(container, x, (top + base) / 2);
    for (const [outX, outY] of [
      [x, top - 4],
      [x, base + 12],
      [left - 12, (top + base) / 2],
    ] as const) {
      await movePointer(container, outX, outY);
      expect(openTooltip(container)).toBeNull();
      await hover(container, x, (top + base) / 2);
    }
  });

  it.each([
    ['a value', 6],
    ['a dot', 0],
    ['a bucket with no value', 1],
  ])('uses only colour tokens during a hover over %s', async (_name, index) => {
    const { container } = render(chart());
    const { left, right, top, base } = plot(container);
    await hover(container, left + ((right - left) * index) / (points.length - 1), (top + base) / 2);
    const paints = [drawing(container), ...drawing(container).querySelectorAll('*')].flatMap((node) => ['fill', 'stroke'].flatMap((name) => node.getAttribute(name) ?? []));
    expect(paints.filter((paint) => !/^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/.test(paint))).toEqual([]);
    expect(drawing(container).outerHTML).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(|oklch\(|Canvas/i);
  });

  /* The first and the last point are on the edges of the plot. So the pointer area is wider by the ring radius. */
  describe('the pointer beside the plot', () => {
    function view() {
      const result = render(chart({ points: hours([1, 2, 3]) }));
      const { left, right, top, base } = plot(result.container);
      return { ...result, left, right, y: (top + base) / 2 };
    }

    it.each([2, 6])('opens the first and the last bucket %s px outside', async (distance) => {
      const { container, left, right, y } = view();
      expect(await hover(container, left - distance, y)).toHaveTextContent('28 Dec 2026, 20:00 UTC');
      expect(await hover(container, right + distance, y)).toHaveTextContent('28 Dec 2026, 22:00 UTC');
    });

    it('has no tooltip 7 px outside', async () => {
      const { container, left, right, y } = view();
      for (const x of [left - 7, right + 7]) {
        await hover(container, left + 1, y);
        await movePointer(container, x, y);
        expect(openTooltip(container)).toBeNull();
      }
    });

    it('has no wider area above or below the plot', async () => {
      const { container, left } = view();
      const { top, base } = plot(container);
      for (const y of [top - 2, base + 2]) {
        await movePointer(container, left + 1, y);
        expect(openTooltip(container)).toBeNull();
      }
    });
  });

  it('shows the soft band behind the line with the tooltip', async () => {
    const { container } = render(chart());
    const band = (): SVGRectElement | null => {
      const rect = drawing(container).querySelector<SVGRectElement>('rect.ts-chart__crosshair-band');
      return rect === null || rect.closest('[visibility="hidden"]') !== null ? null : rect;
    };
    expect(band()).toBeNull();
    const { left, right, top, base } = plot(container);
    const x = left + (right - left) / (points.length - 1);
    await hover(container, x, (top + base) / 2);
    const rect = band()!;
    expect(rect).toHaveAttribute('fill', 'var(--pgs-chart-band)');
    expect(num(rect, 'x') + num(rect, 'width') / 2).toBeCloseTo(x);
    const firstMark = drawing(container).querySelector('.ts-chart__marks')!;
    expect(rect.compareDocumentPosition(firstMark) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it('has a band of at least 6 px with 366 days', async () => {
    restoreWidth = stubWidth(1000);
    const days = Array.from({ length: 366 }, (_, index) => ({ at: new Date(Date.UTC(2026, 0, 1 + index)).toISOString(), values: [index] }));
    const { container } = render(chart({ bucket: 'day', points: days }));
    const { left, right, top, base } = plot(container);
    await hover(container, left + (right - left) / 3, (top + base) / 2);
    expect(num(drawing(container).querySelector('rect.ts-chart__crosshair-band')!, 'width')).toBeCloseTo(6);
  });

  /** The focus rings that the reader can see. A ring is a circle with the radius 6. */
  const rings = (container: HTMLElement): SVGCircleElement[] =>
    [...drawing(container).querySelectorAll('circle')].filter((circle) => num(circle, 'r') === 6 && circle.closest('[visibility="hidden"]') === null);

  /** Two series. The second one has no value in the second bucket, and no series has one in the third. */
  function gaps() {
    const view = render(
      chart({
        series: [{ label: 'a' }, { label: 'b' }],
        points: hours([
          [2, 8],
          [4, null],
          [null, null],
          [6, 6],
        ]),
      }),
    );
    const { left, right, top, base } = plot(view.container);
    const column = (index: number): number => left + ((right - left) * index) / 3;
    return { ...view, column, top, base };
  }

  it('has no focus ring before a hover', () => {
    expect(rings(gaps().container)).toEqual([]);
  });

  it('draws no focus ring at a bucket with no value, and keeps the band and the tooltip', async () => {
    const { container, column, top, base } = gaps();
    for (const y of [top + 1, (top + base) / 2, base - 1]) {
      const tooltip = await hover(container, column(2), y);
      expect(tooltip).toHaveTextContent('28 Dec 2026, 22:00 UTC');
      expect(within(tooltip).getAllByText('No value')).toHaveLength(2);
      expect(drawing(container).querySelector('rect.ts-chart__crosshair-band')!.closest('[visibility="hidden"]')).toBeNull();
      expect(rings(container)).toEqual([]);
    }
  });

  it('puts the ring on the point that has a value, also with the pointer at the base line', async () => {
    const { container, column, top, base } = gaps();
    const point = vertices(container, FIRST).find(([x]) => Math.abs(x - column(1)) < 0.1)!;
    for (const y of [top + 1, base - 1]) {
      await hover(container, column(1), y);
      const found = rings(container);
      expect(found).toHaveLength(1);
      expect(found[0]).toHaveAttribute('stroke', FIRST);
      expect(found[0]).toHaveAttribute('fill', 'none');
      expect([num(found[0]!, 'cx'), num(found[0]!, 'cy')]).toEqual([expect.closeTo(point[0], 1), expect.closeTo(point[1], 1)]);
    }
  });

  it('puts one ring on the nearest series where all series have a value', async () => {
    const { container, column, base } = gaps();
    for (const color of [FIRST, SECOND]) {
      const point = vertices(container, color).find(([x]) => Math.abs(x - column(0)) < 0.1)!;
      await hover(container, column(0) + 2, point[1]);
      const found = rings(container);
      expect(found).toHaveLength(1);
      expect(found[0]).toHaveAttribute('stroke', color);
      expect(found[0]).toHaveAttribute('stroke-width', '2');
      expect(found[0]).toHaveAttribute('fill', 'none');
      expect(num(found[0]!, 'cy')).toBeCloseTo(point[1], 1);
      expect(num(found[0]!, 'cy')).toBeLessThan(base);
    }
  });

  it('puts one ring on a single value', async () => {
    const { container } = render(chart());
    const dot = marks(container, 'dot', FIRST)[0]!;
    const [x, y] = [num(dot, 'cx'), num(dot, 'cy')];
    await hover(container, x + 2, y);
    expect(rings(container)).toHaveLength(1);
    expect(rings(container)[0]).toHaveAttribute('stroke', FIRST);
  });

  const cases = [320, 420, 470, 640, 1000].flatMap((width) => [24, 48, 72].map((count) => [width, count] as const));

  it.each(cases)('shows the correct day for each hour label at %s px with %s hours', (width, count) => {
    restoreWidth = stubWidth(width);
    const times = hours(Array.from({ length: count }, (_, index) => index + 1));
    const { container } = render(chart({ points: times }));
    const centres = vertices(container, FIRST).map(([x]) => x);
    let day: number | undefined;
    const labels = [...drawing(container).querySelectorAll('[data-ts-key^="x-tick-label"]')];
    expect(labels.length).toBeGreaterThan(1);
    for (const label of labels) {
      const x = num(label, 'x');
      const index = centres.reduce((best, centre, at) => (Math.abs(centre - x) < Math.abs(centres[best]! - x) ? at : best), 0);
      const dated = /^(\d{1,2}) [A-Z][a-z]{2} /.exec(label.textContent ?? '');
      if (dated) day = Number(dated[1]);
      expect(day, `"${label.textContent ?? ''}"`).toBe(new Date(times[index]!.at).getUTCDate());
    }
  });

  it.each([[[1e-9, 4.2e9]], [[-4.2e9, 1]], [[0.001, 0.002]]])('draws the extreme values %j inside the drawing', (values) => {
    const { container } = render(chart({ points: hours(values) }));
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    const { top, base } = plot(container);
    for (const [, y] of vertices(container, FIRST)) {
      expect(y).toBeGreaterThanOrEqual(top - 0.001);
      expect(y).toBeLessThanOrEqual(base + 0.001);
    }
    const labels = [...drawing(container).querySelectorAll('[data-ts-key^="y-tick-label"]')].map((node) => node.textContent);
    expect(labels.length).toBeGreaterThan(1);
    expect(new Set(labels).size).toBe(labels.length);
  });

  it('draws the height 40 as 120', () => {
    const { container } = render(chart({ height: 40 }));
    expect(drawing(container).getAttribute('viewBox')).toBe('0 0 640 120');
  });

  it('uses the whole width for the times', () => {
    const { container } = render(chart({ points: hours([1, 2, 3]) }));
    const { left, right } = plot(container);
    const xs = vertices(container, FIRST).map(([x]) => x);
    expect(Math.min(...xs)).toBeCloseTo(left);
    expect(Math.max(...xs)).toBeCloseTo(right);
  });

  it('puts one time in the middle', () => {
    const { container } = render(chart({ points: hours([4]) }));
    const { left, right } = plot(container);
    expect(num(marks(container, 'dot', FIRST)[0]!, 'cx')).toBeCloseTo((left + right) / 2);
  });

  it('does not pin the tooltip and does not take the focus', async () => {
    const user = userEvent.setup();
    const { container } = render(chart());
    const { right, top, base } = plot(container);
    const y = (top + base) / 2;
    await hover(container, right - 1, y);
    await user.pointer({ keys: '[MouseLeft]', target: drawing(container), coords: { clientX: right - 1, clientY: y } });
    expect(screen.queryByRole('dialog', { hidden: true })).toBeNull();
    expect(document.body).toHaveFocus();
    await user.tab();
    expect(screen.getByText('Show data').closest('summary')).toHaveFocus();
    expect(drawing(container).closest('[aria-hidden="true"]')).not.toBeNull();
  });

  it('shows the empty state for no points', () => {
    render(chart({ points: [] }));
    expect(screen.getByRole('heading', { name: 'No data' })).toBeInTheDocument();
    expect(screen.queryByText('Show data')).toBeNull();
  });

  it('shows the empty state and the table for all null', () => {
    render(chart({ points: hours([null, null]) }));
    expect(screen.getByRole('heading', { name: 'No data' })).toBeInTheDocument();
    expect(screen.getByText('Show data')).toBeInTheDocument();
    expect(screen.getByRole('table')).toBeInTheDocument();
  });

  it('follows new data', () => {
    const { container, rerender } = render(chart());
    rerender(chart({ points: hours([1, 2]) }));
    expect(marks(container, 'dot', FIRST)).toHaveLength(0);
    expect(marks(container, 'text', NO_DATA)).toHaveLength(0);
    expect(within(screen.getByRole('table')).getAllByRole('rowheader')).toHaveLength(2);
  });

  it('draws on the server', () => {
    expect(renderToString(chart())).toContain('ts-chart__line');
    expect(readFileSync(join(process.cwd(), 'src/charts/line.tsx'), 'utf8')).toContain("'use client'");
  });

  it('hydrates with no error', async () => {
    const html = renderToString(chart());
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
