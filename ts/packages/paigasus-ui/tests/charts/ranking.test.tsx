// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act } from 'react';
import { hydrateRoot } from 'react-dom/client';
import { renderToString } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RankingChart, TOOLTIP_MIN_ITEMS } from '../../src/charts/ranking';
import { textWidth } from '../../src/charts/ranking-items';
import type { ChartItem, ItemChartProps } from '../../src/charts/types';
import { expectNoAxeViolations } from '../axe';
import { axisTexts, drawing, hover, marks, movePointer, openTooltip, stubWidth, tooltipElement } from './support';

const FIRST = 'var(--pgs-chart-1)';
const OTHER = 'var(--pgs-chart-other)';
const NO_DATA = 'var(--pgs-chart-no-data)';

const items: ChartItem[] = [
  { label: 'gpt-6', value: 10 },
  { label: 'claude', value: 4 },
  { label: 'none', value: null },
  { label: 'Other', value: 3, color: 'other' },
];

const LONG = 'a-very-long-model-name-of-a-provider-'.repeat(2).slice(0, 60);
const WIDTHS = [320, 420, 470, 640, 1000];

function chart(props: Partial<ItemChartProps> = {}) {
  return <RankingChart title="Spend by model" valueLabel="USD" itemLabel="Model" format="usd" items={items} {...props} />;
}

const num = (node: Element, name: string): number => Number(node.getAttribute(name));
const middle = (node: Element): number => num(node, 'y') + num(node, 'height') / 2;

/** The bars of one colour, from top to bottom. */
const bars = (container: HTMLElement, color = FIRST): SVGElement[] => marks(container, 'bar', color).sort((a, b) => num(a, 'y') - num(b, 'y'));

/** The item labels, from top to bottom. They are the only axis texts that end at their position. */
function itemTexts(container: HTMLElement): SVGTextElement[] {
  const texts = [...drawing(container).querySelectorAll<SVGTextElement>('text[text-anchor="end"]')];
  return texts.filter((node) => node.closest('.ts-chart__marks') === null).sort((a, b) => num(a, 'y') - num(b, 'y'));
}

/** The texts at the value axis. They have the format "usd", so they start with "$". */
const valueTexts = (container: HTMLElement): string[] => axisTexts(container).filter((text) => text.startsWith('$'));

/** The plot area from the grid lines of the value axis. */
function plotArea(container: HTMLElement) {
  const lines = [...drawing(container).querySelectorAll('.ts-chart__grid line')];
  return {
    left: Math.min(...lines.map((line) => num(line, 'x1'))),
    right: Math.max(...lines.map((line) => num(line, 'x1'))),
    top: Math.min(...lines.map((line) => num(line, 'y1'))),
    base: Math.max(...lines.map((line) => num(line, 'y2'))),
  };
}

const viewBox = (container: HTMLElement): number[] => drawing(container).getAttribute('viewBox')!.split(' ').map(Number);

let restoreWidth: (() => void) | undefined;

afterEach(() => {
  restoreWidth?.();
  restoreWidth = undefined;
});

describe('RankingChart', () => {
  it('draws one bar for each value, in the order of the caller', () => {
    const { container } = render(chart());
    const first = bars(container);
    const other = bars(container, OTHER);
    expect(first).toHaveLength(2);
    expect(other).toHaveLength(1);
    expect(num(first[0]!, 'y')).toBeLessThan(num(first[1]!, 'y'));
    expect(num(first[1]!, 'y')).toBeLessThan(num(other[0]!, 'y'));
    expect(num(first[1]!, 'width') / num(first[0]!, 'width')).toBeCloseTo(0.4);
    // Square corners.
    expect(first[0]!.getAttribute('rx')).toBeNull();
  });

  it('keeps the position of an item with no value', () => {
    const { container } = render(chart());
    expect(itemTexts(container).map((node) => node.textContent)).toEqual(['gpt-6', 'claude', 'none', 'Other']);
    const found = marks(container, 'text', NO_DATA);
    expect(found).toHaveLength(1);
    expect(num(found[0]!, 'y')).toBeGreaterThan(middle(bars(container)[1]!));
    expect(num(found[0]!, 'y')).toBeLessThan(middle(bars(container, OTHER)[0]!));
    // It is at the base line of the bars, and it starts to the right of it.
    expect(num(found[0]!, 'x')).toBeCloseTo(num(bars(container)[0]!, 'x') + 6);
    expect(found[0]).toHaveAttribute('text-anchor', 'start');
    expect(within(screen.getByRole('list')).getByText('No value')).toBeInTheDocument();
  });

  it('has one legend entry only for a missing value', () => {
    render(chart({ items: [{ label: 'a', value: 1 }] }));
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('has the full label and the value in the table', () => {
    render(chart());
    const table = screen.getByRole('table');
    expect(
      within(table)
        .getAllByRole('columnheader')
        .map((head) => head.textContent),
    ).toEqual(['Model', 'USD']);
    expect(within(table).getByRole('row', { name: /gpt-6/ })).toHaveTextContent('$10.00');
    expect(within(table).getByRole('row', { name: /none/ })).toHaveTextContent('No value');
  });

  it('has the value label at the value axis, and no text at the item axis', () => {
    const { container } = render(chart());
    const texts = axisTexts(container);
    expect(texts).toContain('USD');
    expect(texts).not.toContain('Model');
  });

  it('cuts a long label at the axis only', async () => {
    const { container } = render(chart({ items: [{ label: LONG, value: 2 }, ...items.slice(1)] }));
    const [label] = itemTexts(container);
    expect(label!.textContent).toMatch(/…$/);
    expect(LONG.startsWith(label!.textContent.slice(0, -1))).toBe(true);
    expect(within(screen.getByRole('table')).getByRole('rowheader', { name: LONG })).toBeInTheDocument();
    const tooltip = await hover(container, num(bars(container)[0]!, 'x') + 5, middle(bars(container)[0]!));
    expect(tooltip).toHaveTextContent(LONG);
  });

  it('keeps the bars inside a narrow drawing', () => {
    restoreWidth = stubWidth(320);
    const { container } = render(
      chart({
        items: [
          { label: LONG, value: 100 },
          { label: 'b', value: 50 },
        ],
      }),
    );
    const bar = bars(container)[0]!;
    expect(viewBox(container)[2]).toBe(320);
    expect(num(bar, 'x') + num(bar, 'width')).toBeLessThanOrEqual(320);
    expect(num(bar, 'width')).toBeGreaterThan(100);
  });

  const names: Record<string, string[]> = {
    short: ['a', 'bb', 'c'],
    long: [LONG, `M${LONG}`, `${'W'.repeat(40)}`],
    mixed: ['gpt-6', LONG, '模型模型模型模型模型模型模型模型模型模型'],
  };

  it.each(WIDTHS.flatMap((width) => Object.keys(names).map((kind) => [width, kind] as const)))('fits the labels and the bars at %s px with %s names', (width, kind) => {
    restoreWidth = stubWidth(width);
    const { container } = render(chart({ items: names[kind]!.map((label, index) => ({ label, value: 1234.5 / (index + 1) })) }));
    const plot = plotArea(container);
    const labels = itemTexts(container);
    expect(labels).toHaveLength(3);
    for (const label of labels) {
      expect(textWidth(label.textContent)).toBeLessThanOrEqual(width * 0.4);
      // The label ends to the left of the plot, and it starts inside the drawing.
      expect(num(label, 'x')).toBeLessThan(plot.left);
      expect(num(label, 'x') - textWidth(label.textContent)).toBeGreaterThanOrEqual(0);
    }
    for (const bar of bars(container)) expect(num(bar, 'x') + num(bar, 'width')).toBeLessThanOrEqual(plot.right + 0.001);
    const texts = valueTexts(container).filter((text) => text !== '');
    expect(texts[0]).toBe('$0');
    // The top tick is the right edge of the plot. Its text ends inside the drawing.
    const top = [...drawing(container).querySelectorAll('text')].find((node) => node.textContent === texts.at(-1))!;
    expect(num(top, 'x')).toBeCloseTo(plot.right);
    expect(num(top, 'x') + textWidth(texts.at(-1)!) / 2).toBeLessThanOrEqual(width);
    // No value text covers a different one.
    const positions = [...drawing(container).querySelectorAll('text')]
      .filter((node) => node.textContent.startsWith('$'))
      .map((node) => ({ x: num(node, 'x'), half: textWidth(node.textContent) / 2 }))
      .sort((a, b) => a.x - b.x);
    for (let index = 1; index < positions.length; index += 1) expect(positions[index]!.x - positions[index - 1]!.x).toBeGreaterThanOrEqual(positions[index]!.half + positions[index - 1]!.half);
  });

  it('keeps only zero and the top value text when the ticks are too near, with each grid line', () => {
    restoreWidth = stubWidth(200);
    const { container } = render(chart({ items: [{ label: LONG, value: 0.00000125 }], format: 'number' }));
    const lines = drawing(container).querySelectorAll('.ts-chart__grid line');
    expect(lines.length).toBeGreaterThan(2);
    const texts = axisTexts(container).filter((text) => /^\d/.test(text));
    expect(texts).toHaveLength(2);
    expect(texts[0]).toBe('0');
  });

  it.each([320, 1000])('makes a small value visible at %s px', (width) => {
    restoreWidth = stubWidth(width);
    const { container } = render(
      chart({
        items: [
          { label: 'big', value: 1_000_000 },
          { label: 'small', value: 1 },
        ],
      }),
    );
    const small = num(bars(container)[1]!, 'width');
    expect(small).toBeGreaterThanOrEqual(0.999);
    expect(small).toBeLessThan(2);
    expect(within(screen.getByRole('row', { name: /small/ })).getByRole('cell')).toHaveTextContent('$1.00');
  });

  it.each<[string, number[]]>([
    ['one very small value', [1e-9]],
    ['a very large and a very small value', [4.2e9, 1e-9]],
    ['one value of 0.001 beside 50 values of 100', [0.001, ...Array.from({ length: 50 }, () => 100)]],
    ['zero only', [0]],
    ['the largest number', [Number.MAX_VALUE / 1e10]],
  ])('draws %s inside the drawing', (_name, values) => {
    const { container } = render(chart({ items: values.map((value, index) => ({ label: String(index), value })) }));
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    const plot = plotArea(container);
    for (const bar of bars(container)) {
      expect(num(bar, 'width')).toBeGreaterThanOrEqual(0);
      expect(num(bar, 'x') + num(bar, 'width')).toBeLessThanOrEqual(plot.right + 0.001);
    }
  });

  it('keeps two items with the same label', () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { container } = render(
      chart({
        items: [
          { label: 'same', value: 2 },
          { label: 'same', value: 1 },
        ],
      }),
    );
    expect(bars(container)).toHaveLength(2);
    expect(num(bars(container)[1]!, 'y')).toBeGreaterThan(num(bars(container)[0]!, 'y'));
    expect(itemTexts(container)).toHaveLength(2);
    expect(within(screen.getByRole('table')).getAllByRole('rowheader')).toHaveLength(2);
    expect(error).not.toHaveBeenCalled();
    expect(warn).not.toHaveBeenCalled();
    error.mockRestore();
    warn.mockRestore();
  });

  // "…" alone needs 9 px. The label space is smaller only in a drawing below 23 px.
  it('keeps the full label in the table when no label fits at the axis', () => {
    restoreWidth = stubWidth(20);
    const { container } = render(chart({ items: [{ label: LONG, value: 1 }] }));
    expect(itemTexts(container).map((node) => node.textContent)).toEqual(['']);
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(within(screen.getByRole('table')).getByRole('rowheader', { name: LONG })).toBeInTheDocument();
  });

  // A very long name must not make a card that covers the chart. The table has the complete name.
  it('limits the heading of the tooltip card to three lines', async () => {
    const label = 'an-extremely-long-deployment-name-'.repeat(6);
    const { container } = render(chart({ items: [{ label, value: 1 }, ...items.slice(1)] }));
    const tooltip = await hover(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    expect(within(tooltip).getByText(label)).toHaveClass('line-clamp-3');
    expect(within(screen.getByRole('table')).getByRole('rowheader', { name: label })).toBeInTheDocument();
  });

  it('keeps HTML in a label as text', async () => {
    const label = '<img src=x onerror=alert(1)>';
    const { container } = render(chart({ items: [{ label, value: 1 }, ...items.slice(1)] }));
    const tooltip = await hover(container, num(bars(container)[0]!, 'x') + 5, middle(bars(container)[0]!));
    expect(tooltip).toHaveTextContent(label);
    expect(container.querySelector('img')).toBeNull();
  });

  it('shows a label for each of 51 items', () => {
    const many = Array.from({ length: 51 }, (_, index) => ({ label: index === 50 ? 'Other' : `model-${String(index)}`, value: 51 - index }));
    const { container } = render(chart({ items: many }));
    const labels = itemTexts(container);
    expect(labels.map((node) => node.textContent)).toEqual(many.map((item) => item.label));
    expect(viewBox(container)[3]).toBe(1480);
    // Each label has its own space: the distance of two labels is more than the text height.
    for (let index = 1; index < labels.length; index += 1) expect(num(labels[index]!, 'y') - num(labels[index - 1]!, 'y')).toBeGreaterThan(20);
  });

  it('has the height of one item', () => {
    const { container } = render(chart({ items: [{ label: 'a', value: 1 }] }));
    expect(viewBox(container)[3]).toBe(80);
  });

  it.each([
    ['a value', 'gpt-6', '$10.00', 0],
    ['no value', 'none', 'No value', 2],
  ])('shows an item with %s in the tooltip', async (_name, label, value, position) => {
    const { container } = render(chart());
    const plot = plotArea(container);
    const tooltip = await hover(container, plot.left + 10, num(itemTexts(container)[position]!, 'y'));
    expect(tooltip).toHaveTextContent(label);
    expect(tooltip).toHaveTextContent(`USD${value}`);
    expect(tooltip.querySelectorAll('li')).toHaveLength(1);
  });

  it('opens the tooltip in the whole row, and only in the plot area', async () => {
    restoreWidth = stubWidth(1000);
    const { container } = render(chart());
    const plot = plotArea(container);
    const row = num(itemTexts(container)[1]!, 'y');
    const step = num(itemTexts(container)[1]!, 'y') - num(itemTexts(container)[0]!, 'y');
    for (const y of [row - step / 2 + 1, row, row + step / 2 - 1]) {
      const tooltip = await hover(container, plot.right - 2, y);
      expect(tooltip).toHaveTextContent('claude');
    }
    const outside: [number, number][] = [
      [plot.left - 12, row],
      [plot.left + 10, plot.top - 4],
      [plot.left + 10, plot.base + 12],
      [plot.right + 3, row],
    ];
    for (const [x, y] of outside) {
      await movePointer(container, x, y);
      expect(openTooltip(container)).toBeNull();
      await hover(container, plot.left + 10, row);
      await movePointer(container, x, y);
      expect(openTooltip(container)).toBeNull();
    }
  });

  /** The band that the reader can see. The library hides its layer with `visibility`. */
  function band(container: HTMLElement): SVGRectElement | null {
    const rect = container.querySelector<SVGRectElement>('rect.ts-chart__crosshair-band');
    return rect === null || rect.closest('[visibility="hidden"]') !== null ? null : rect;
  }

  it.each([
    ['a bar', 0],
    ['no value', 2],
  ])('shows the soft band behind the hovered row with %s', async (_name, position) => {
    restoreWidth = stubWidth(1000);
    const { container } = render(chart());
    expect(band(container)).toBeNull();
    const plot = plotArea(container);
    const row = num(itemTexts(container)[position]!, 'y');
    const step = num(itemTexts(container)[1]!, 'y') - num(itemTexts(container)[0]!, 'y');
    await hover(container, plot.right - 2, row);
    const rect = band(container)!;
    expect(rect).toHaveAttribute('fill', 'var(--pgs-chart-band)');
    // The library rounds its coordinates to two decimals.
    expect(middle(rect)).toBeCloseTo(row, 1);
    expect(num(rect, 'height')).toBeCloseTo(step, 1);
    expect(num(rect, 'x')).toBeCloseTo(plot.left);
    expect(num(rect, 'width')).toBeCloseTo(plot.right - plot.left);
    const firstMark = drawing(container).querySelector('.ts-chart__marks')!;
    expect(rect.compareDocumentPosition(firstMark) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it.each([
    ['a bar', 0],
    ['an item with no value', 2],
  ])('uses only colour tokens during a hover over %s, with no focus ring', async (_name, position) => {
    const { container } = render(chart());
    await hover(container, plotArea(container).left + 5, num(itemTexts(container)[position]!, 'y'));
    const nodes = [drawing(container), ...drawing(container).querySelectorAll('*')];
    const paints = nodes.flatMap((node) => ['fill', 'stroke'].flatMap((name) => node.getAttribute(name) ?? []));
    expect(paints.filter((paint) => !/^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/.test(paint))).toEqual([]);
    // The library draws its ring as a circle.
    expect(drawing(container).querySelector('circle')).toBeNull();
  });

  it('does not pin the tooltip and does not take the focus', async () => {
    const user = userEvent.setup();
    const { container } = render(chart());
    const bar = bars(container)[0]!;
    const [x, y] = [num(bar, 'x') + 5, middle(bar)];
    await hover(container, x, y);
    await user.pointer({ keys: '[MouseLeft]', target: drawing(container), coords: { clientX: x, clientY: y } });
    expect(screen.queryByRole('dialog', { hidden: true })).toBeNull();
    expect(document.body).toHaveFocus();
    expect(drawing(container)).toHaveAttribute('tabindex', '-1');
    expect(drawing(container).closest('[aria-hidden="true"]')).not.toBeNull();
    for (const live of container.querySelectorAll('[aria-live], [role="status"]')) expect(live.closest('[aria-hidden="true"]')).not.toBeNull();
    await user.tab();
    expect(screen.getByText('Show data').closest('summary')).toHaveFocus();
  });

  it('shows the empty state with no items', () => {
    const { container } = render(chart({ items: [] }));
    expect(screen.getByRole('heading', { name: 'No data' })).toBeInTheDocument();
    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.queryByText('Show data')).toBeNull();
    expect(container.querySelector<HTMLElement>('figure > div')!.style.height).toBe('120px');
  });

  it('shows the empty state and the table with no value at all', () => {
    const { container } = render(
      chart({
        items: [
          { label: 'a', value: null },
          { label: 'b', value: -1 },
        ],
      }),
    );
    expect(screen.getByRole('heading', { name: 'No data' })).toBeInTheDocument();
    expect(screen.getByText('Show data')).toBeInTheDocument();
    expect(within(screen.getByRole('table')).getAllByRole('cell', { name: 'No value' })).toHaveLength(2);
    expect(container.querySelector('svg.ts-chart')).toBeNull();
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('draws zero as no bar and not as "No value"', () => {
    const { container } = render(
      chart({
        items: [
          { label: 'a', value: 1 },
          { label: 'zero', value: 0 },
        ],
      }),
    );
    expect(num(bars(container)[1]!, 'width')).toBe(0);
    expect(marks(container, 'text', NO_DATA)).toHaveLength(0);
    expect(within(screen.getByRole('row', { name: /zero/ })).getByRole('cell')).toHaveTextContent('$0.00');
  });

  it('follows new data', () => {
    const { container, rerender } = render(chart());
    rerender(chart({ items: [{ label: 'new', value: 5 }] }));
    expect(bars(container)).toHaveLength(1);
    expect(marks(container, 'text', NO_DATA)).toHaveLength(0);
    expect(itemTexts(container).map((node) => node.textContent)).toEqual(['new']);
    expect(within(screen.getByRole('table')).getAllByRole('rowheader')).toHaveLength(1);
    expect(viewBox(container)[3]).toBe(80);
  });

  it('draws on the server and hydrates with no error', async () => {
    const html = renderToString(chart());
    expect(html).toContain('ts-chart__bar');
    expect(readFileSync(join(process.cwd(), 'src/charts/ranking.tsx'), 'utf8')).toContain("'use client'");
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

/** Our card inside the card element of the library. */
const content = (tooltip: HTMLElement): HTMLElement => tooltip.querySelector<HTMLElement>('.rounded-pgs')!;

/*
 * The place of the tooltip card (SMA-1130). The card is in the top layer of the page, so the viewport
 * is its limit, not the drawing. jsdom has no layout, so the test gives the card a size. The drawing is at
 * the top left of the viewport. The library then writes the real position to the style of the card.
 */
describe('RankingChart, the place of the tooltip', () => {
  const VIEWPORT = window.innerHeight;

  function sizeCard(width: number, height: number): void {
    Object.defineProperty(HTMLElement.prototype, 'offsetWidth', { configurable: true, get: () => width });
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, get: () => height });
  }

  afterEach(() => {
    delete (HTMLElement.prototype as { offsetWidth?: number }).offsetWidth;
    delete (HTMLElement.prototype as { offsetHeight?: number }).offsetHeight;
    window.innerHeight = VIEWPORT;
  });

  const list = (count: number): ChartItem[] => Array.from({ length: count }, (_, index) => ({ label: index % 2 === 1 ? LONG : `model-${String(index)}`, value: 100 - index }));

  /** Hovers one row and returns the card and the row in the pixels of the viewport. */
  async function place(container: HTMLElement, position: number, count: number, size: { width: number; height: number }) {
    const plot = plotArea(container);
    const step = (plot.base - plot.top) / (count + 0.2);
    const center = num(itemTexts(container)[position]!, 'y');
    const tooltip = await hover(container, plot.left + 5, center);
    const [left, top] = [Number.parseFloat(tooltip.style.left), Number.parseFloat(tooltip.style.top)];
    return { card: { left, top, right: left + size.width, bottom: top + size.height }, row: { top: center - step / 2, bottom: center + step / 2 }, tooltip };
  }

  // The card has 58, 78 or 98 pixels with a heading of one, two or three lines.
  it.each([4, 5, 6, 11].flatMap((count) => [58, 78, 98].map((height) => [count, height] as const)))('keeps the card below the hovered row: %s items, a card of %s pixels', async (count, height) => {
    restoreWidth = stubWidth(320);
    const size = { width: 240, height };
    sizeCard(size.width, size.height);
    const { container } = render(chart({ items: list(count) }));
    for (let position = 0; position < count; position += 1) {
      const { card, row } = await place(container, position, count, size);
      // The library rounds to two decimals.
      expect(card.top, `row ${String(position)}`).toBeGreaterThanOrEqual(row.bottom - 0.01);
    }
  });

  it.each([58, 78, 98])('puts a card of %s pixels above the row when the viewport ends below the chart', async (height) => {
    restoreWidth = stubWidth(320);
    const size = { width: 240, height };
    sizeCard(size.width, size.height);
    const { container } = render(chart({ items: list(8) }));
    window.innerHeight = viewBox(container)[3]!;
    const { card, row } = await place(container, 7, 8, size);
    expect(card.bottom).toBeLessThanOrEqual(row.top + 0.01);
    expect(card.top).toBeGreaterThanOrEqual(0);
  });

  // The library measures the card before React draws the new content. A fixed left side does not depend
  // on that width, so the card does not move to the side or leave the page.
  it('keeps the left side of the card at one place for each row and each card width', async () => {
    restoreWidth = stubWidth(640);
    const found = new Set<number>();
    for (const width of [144, 460, 608]) {
      sizeCard(width, 58);
      const { container, unmount } = render(chart({ items: list(8) }));
      for (let position = 0; position < 8; position += 1) found.add((await place(container, position, 8, { width, height: 58 })).card.left);
      unmount();
    }
    // The offset of the card: a half row.
    expect([...found]).toEqual([14]);
  });

  it('moves the card to the top layer, and limits it to the width of the drawing', async () => {
    restoreWidth = stubWidth(320);
    const { container } = render(chart({ items: list(4) }));
    const { tooltip } = await place(container, 0, 4, { width: 0, height: 0 });
    expect(tooltip.style.position).toBe('fixed');
    expect(tooltip).toHaveClass('w-max!');
    // The limit is on the content of the card, so it applies wherever the card is in the document. It is
    // the width of the drawing less 24 pixels.
    expect(content(tooltip)).toHaveStyle({ maxWidth: '296px' });
  });

  it('limits the card to 30rem in a wide drawing', async () => {
    restoreWidth = stubWidth(900);
    const { container } = render(chart({ items: list(4) }));
    const { tooltip } = await place(container, 0, 4, { width: 0, height: 0 });
    expect(content(tooltip)).toHaveStyle({ maxWidth: '480px' });
  });

  // A size container has no width from its content. Then the drawing gets no width in a parent that
  // takes its width from its content, such as `inline-block`.
  it('puts no size container around the drawing', () => {
    const { container } = render(chart());
    expect(container.querySelector('[class*="@container"]')).toBeNull();
  });
});

/*
 * A part of the drawing can be out of the viewport: a scrolled page or container, or a zoomed page. The
 * library hides a card in the top layer if its anchor point is out of the viewport. So the anchor point
 * must stay in the visible part (SMA-1130).
 */
describe('RankingChart, a drawing that is partly out of the viewport', () => {
  const original = { width: window.innerWidth, height: window.innerHeight };
  const ROW_HALF = 14;

  afterEach(() => {
    window.innerWidth = original.width;
    window.innerHeight = original.height;
    delete (window as { visualViewport?: unknown }).visualViewport;
    delete (HTMLElement.prototype as { offsetWidth?: number }).offsetWidth;
    delete (HTMLElement.prototype as { offsetHeight?: number }).offsetHeight;
  });

  function sizeCard(width: number, height: number): void {
    Object.defineProperty(HTMLElement.prototype, 'offsetWidth', { configurable: true, get: () => width });
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', { configurable: true, get: () => height });
  }

  const eight: ChartItem[] = Array.from({ length: 8 }, (_, index) => ({ label: index % 2 === 1 ? LONG : `model-${String(index)}`, value: 100 - index }));

  /** Hovers one row of a chart of 640 pixels at `origin`. `dy` is the distance from the centre of the row. */
  async function open(origin: { left: number; top: number }, position = 2, dy = 0) {
    restoreWidth = stubWidth(640);
    const view = render(chart({ items: eight }));
    const center = num(itemTexts(view.container)[position]!, 'y');
    await movePointer(view.container, 600, center + dy, origin);
    const tooltip = openTooltip(view.container);
    const card = tooltip === null ? null : { left: Number.parseFloat(tooltip.style.left), top: Number.parseFloat(tooltip.style.top) };
    const room = tooltip === null ? undefined : content(tooltip).style.maxWidth;
    return { ...view, tooltip, card, room, center: origin.top + center };
  }

  it('opens the card at the visible left side when the drawing starts left of the viewport', async () => {
    const found = new Set<number>();
    for (const width of [144, 460]) {
      sizeCard(width, 58);
      const { card, unmount } = await open({ left: -300, top: 0 });
      expect(card).not.toBeNull();
      found.add(card!.left);
      unmount();
    }
    // A half pixel inside the viewport, and the offset of the card.
    expect([...found]).toEqual([0.5 + ROW_HALF]);
  });

  it('follows the visual viewport of a zoomed page', async () => {
    Object.defineProperty(window, 'visualViewport', {
      configurable: true,
      value: { offsetLeft: 400, offsetTop: 0, width: 500, height: 400, addEventListener: () => undefined, removeEventListener: () => undefined },
    });
    sizeCard(200, 58);
    const { card, room } = await open({ left: 32, top: 0 });
    expect(card!.left).toBeCloseTo(400.5 + ROW_HALF);
    // From the left side of the card to 8 px before the right side of the viewport.
    expect(room).toBe('477.5px');
  });

  // Without this limit, the library moves a wide card to the left, by an amount that depends on its width.
  it('limits the card to the space at the right of its left side', async () => {
    window.innerWidth = 500;
    sizeCard(200, 58);
    const { card, room } = await open({ left: 32, top: 0 });
    expect(card!.left).toBe(32 + ROW_HALF);
    expect(room).toBe('446px');
  });

  it('keeps a card of 160 pixels in the viewport when only a narrow part of the drawing is visible', async () => {
    window.innerWidth = 500;
    sizeCard(160, 58);
    const { card, room } = await open({ left: 450, top: 0 });
    expect(card!.left).toBe(500 - 8 - 160);
    expect(room).toBe('160px');
  });

  it('opens the card below a row whose centre is above the viewport', async () => {
    sizeCard(200, 58);
    const probe = await open({ left: 0, top: 0 });
    const top = -probe.center - 6;
    probe.unmount();
    // The centre of the row is at -6. The pointer is in the visible part of the row.
    const { card, center } = await open({ left: 0, top }, 2, 10);
    expect(center).toBeCloseTo(-6);
    expect(card).not.toBeNull();
    expect(card!.top).toBeGreaterThanOrEqual(center + ROW_HALF - 0.5);
  });

  it('opens the card above a row whose centre is below the viewport', async () => {
    sizeCard(200, 58);
    const probe = await open({ left: 0, top: 0 });
    const top = window.innerHeight + 6 - probe.center;
    probe.unmount();
    const { card, center } = await open({ left: 0, top }, 2, -10);
    expect(card).not.toBeNull();
    expect(card!.top + 58).toBeLessThanOrEqual(center - ROW_HALF + 0.5);
  });
});

/*
 * The card is not for a screen reader: the table holds the same numbers. A browser with no popover
 * support gets the card at the end of the body, out of the hidden element of the frame (SMA-1130).
 */
describe('RankingChart, the tooltip and a screen reader', () => {
  afterEach(() => {
    delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
  });

  it.each([
    ['no popover support', false],
    ['popover support', true],
  ])('hides the card from a screen reader with %s', async (_name, popover) => {
    if (popover) Object.defineProperty(HTMLElement.prototype, 'showPopover', { configurable: true, value: () => undefined });
    const { container } = render(chart());
    const tooltip = await hover(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    expect(tooltip.parentElement === document.body).toBe(!popover);
    expect(tooltip).toHaveAttribute('aria-hidden', 'true');
    expect(screen.queryByRole('status')).toBeNull();
  });
});

/*
 * A chart of one to three items is too low for a card beside the hovered row (SMA-1130). So it has no
 * tooltip. The soft band stays. The table holds the values and the full names.
 */
describe('RankingChart, a small chart', () => {
  const small = (count: number): ChartItem[] =>
    [
      { label: LONG, value: 100 },
      { label: 'claude', value: null },
      { label: 'zero', value: 0 },
      { label: 'Other', value: 3, color: 'other' as const },
    ].slice(0, count);

  it('needs four items for a tooltip', () => {
    expect(TOOLTIP_MIN_ITEMS).toBe(4);
  });

  it.each([1, 2, 3])('has no tooltip with %s items, and keeps the soft band', async (count) => {
    const { container } = render(chart({ items: small(count) }));
    const plot = plotArea(container);
    for (const label of itemTexts(container)) {
      await movePointer(container, plot.left + 5, num(label, 'y'));
      expect(tooltipElement(container)).toBeNull();
      const rect = container.querySelector<SVGRectElement>('rect.ts-chart__crosshair-band')!;
      expect(rect.closest('[visibility="hidden"]')).toBeNull();
      expect(middle(rect)).toBeCloseTo(num(label, 'y'), 1);
    }
  });

  it.each([1, 2, 3])('has each value and each full name in the table with %s items', (count) => {
    render(chart({ items: small(count) }));
    const table = screen.getByRole('table');
    expect(
      within(table)
        .getAllByRole('rowheader')
        .map((head) => head.textContent),
    ).toEqual(small(count).map((item) => item.label));
    expect(within(table).getByRole('row', { name: new RegExp(LONG) })).toHaveTextContent('$100.00');
  });

  it('has a tooltip with four items', async () => {
    const { container } = render(chart({ items: small(4) }));
    const tooltip = await hover(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    expect(tooltip).toHaveTextContent(LONG);
  });

  it('removes the tooltip when new data has three items', async () => {
    const { container, rerender } = render(chart({ items: small(4) }));
    await hover(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    rerender(chart({ items: small(3) }));
    await movePointer(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    expect(openTooltip(container)).toBeNull();
  });

  it('shows the tooltip when new data has four items', async () => {
    const { container, rerender } = render(chart({ items: small(3) }));
    rerender(chart({ items: small(4) }));
    const tooltip = await hover(container, plotArea(container).left + 5, num(itemTexts(container)[0]!, 'y'));
    expect(tooltip).toHaveTextContent(LONG);
  });
});
