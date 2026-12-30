// SPDX-License-Identifier: Apache-2.0
import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act } from 'react';
import { hydrateRoot } from 'react-dom/client';
import { renderToString } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Sparkline } from '../../src/charts/sparkline';
import type { SparklineProps } from '../../src/charts/types';
import { expectNoAxeViolations } from '../axe';
import { axisTexts, drawing, marks, movePointer, openTooltip, stubWidth } from './support';

const FIRST = 'var(--pgs-chart-1)';
const SUMMARY = 'Requests, from 1 to 4';

function chart(props: Partial<SparklineProps> = {}) {
  return <Sparkline values={[1, 4, 2]} summary={SUMMARY} {...props} />;
}

const num = (node: Element, name: string): number => Number(node.getAttribute(name));

/** The x and y of all points of the line and all dots. */
function vertices(container: HTMLElement): [number, number][] {
  const lines = marks(container, 'line', FIRST).flatMap((node) =>
    [...(node.getAttribute('d') ?? '').matchAll(/[ML]\s*(-?[\d.e+-]+)[ ,](-?[\d.e+-]+)/g)].map((match) => [Number(match[1]), Number(match[2])] as [number, number]),
  );
  const dots = marks(container, 'dot', FIRST).map((node) => [num(node, 'cx'), num(node, 'cy')] as [number, number]);
  return [...lines, ...dots];
}

const paints = (container: HTMLElement): string[] =>
  [drawing(container), ...drawing(container).querySelectorAll('*')].flatMap((node) => ['fill', 'stroke'].flatMap((name) => node.getAttribute(name) ?? []));

const TOKEN = /^(none|currentColor|var\(--pgs-[a-z0-9-]+\))$/;

let restoreWidth: (() => void) | undefined;

afterEach(() => {
  restoreWidth?.();
  restoreWidth = undefined;
});

describe('Sparkline', () => {
  it('draws one line in the colour', () => {
    const { container, rerender } = render(chart());
    expect(marks(container, 'line', FIRST)).toHaveLength(1);
    rerender(chart({ color: 3 }));
    expect(marks(container, 'line', 'var(--pgs-chart-3)')).toHaveLength(1);
    expect(marks(container, 'line', FIRST)).toHaveLength(0);
  });

  it('gives the summary to a screen reader and hides the drawing', () => {
    const { container } = render(chart());
    const text = screen.getByText(SUMMARY);
    expect(text.closest('[aria-hidden="true"]')).toBeNull();
    expect(text).toHaveClass('sr-only');
    expect(drawing(container).closest('[aria-hidden="true"]')).not.toBeNull();
  });

  it('has no axis, legend, table, tooltip or tab stop', async () => {
    const user = userEvent.setup();
    const { container } = render(chart());
    expect(axisTexts(container)).toEqual([]);
    expect(container.querySelector('table, ul, details, .ts-chart-tooltip')).toBeNull();
    expect(container.querySelector('.ts-chart__grid line, .ts-chart__axes line')).toBeNull();
    await user.tab();
    expect(document.body).toHaveFocus();
  });

  it.each([
    [[1, 2, null, 5], 1],
    [[5], 1],
  ])('draws a gap, and a dot for one value, for %j', (values, dots) => {
    const { container } = render(chart({ values }));
    expect(marks(container, 'dot', FIRST)).toHaveLength(dots);
    for (const dot of marks(container, 'dot', FIRST)) expect(num(dot, 'r')).toBe(2);
  });

  it('breaks the line at a gap', () => {
    const { container } = render(chart({ values: [1, 2, null, 5, 6] }));
    expect(marks(container, 'line', FIRST)).toHaveLength(2);
  });

  it.each([[[3, 3, 3]], [[0, 0]], [[4.2e9, 4.2e9]]])('draws the equal values %j as a line in the middle', (values) => {
    const { container } = render(chart({ values }));
    const found = vertices(container);
    expect(found.length).toBeGreaterThan(1);
    for (const [, y] of found) expect(y).toBeCloseTo(16);
  });

  it('uses the whole height and the whole width', () => {
    const { container } = render(chart({ values: [1, 4, 2] }));
    const xs = vertices(container).map(([x]) => x);
    const ys = vertices(container).map(([, y]) => y);
    expect([Math.min(...xs), Math.max(...xs)]).toEqual([2, 158]);
    expect([Math.min(...ys), Math.max(...ys)]).toEqual([2, 30]);
  });

  it('changes nothing during a hover', async () => {
    const { container } = render(chart());
    const before = drawing(container).outerHTML;
    await movePointer(container, 80, 16);
    expect(openTooltip(container)).toBeNull();
    expect(drawing(container).outerHTML).toBe(before);
  });

  it('uses only colour tokens', async () => {
    const { container } = render(chart({ values: [1, null, 4, 2] }));
    expect(paints(container).filter((paint) => !TOKEN.test(paint))).toEqual([]);
    await movePointer(container, 80, 16);
    expect(paints(container).filter((paint) => !TOKEN.test(paint))).toEqual([]);
    expect(drawing(container).outerHTML).not.toMatch(/#[0-9a-f]{3,8}\b|rgb\(|oklch\(|Canvas/i);
  });

  const cases = [60, 160, 320, 1000].flatMap((width) => [[1e-9, -4.2e9, 4.2e9]].map((values) => [width, values] as const));

  it.each(cases)('stays inside the drawing at %s px', (width, values) => {
    restoreWidth = stubWidth(width);
    const { container } = render(chart({ values }));
    expect(container.innerHTML).not.toMatch(/NaN|Infinity/);
    expect(drawing(container).getAttribute('viewBox')).toBe(`0 0 ${String(width)} 32`);
    const found = vertices(container);
    expect(found.length).toBeGreaterThan(0);
    for (const [, y] of found) {
      expect(y).toBeGreaterThanOrEqual(0);
      expect(y).toBeLessThanOrEqual(32);
    }
  });

  it('takes no focus on a click, and the link still gets the click', async () => {
    const user = userEvent.setup();
    const onClick = vi.fn((event: { preventDefault: () => void }) => event.preventDefault());
    const { container } = render(
      <a href="/x" onClick={onClick}>
        {chart()}
      </a>,
    );
    await user.click(drawing(container));
    expect(onClick).toHaveBeenCalledTimes(1);
    expect(container.contains(document.activeElement) && document.activeElement?.localName === 'svg').toBe(false);
    expect(fireEvent.mouseDown(drawing(container))).toBe(false);
  });

  it.each([[[]], [[null, null]], [[Number.NaN]]])('keeps an empty box of the same height for %j', (values) => {
    const { container } = render(chart({ values }));
    expect(container.querySelector('svg.ts-chart')).toBeNull();
    expect(container.querySelector('[aria-hidden="true"]')).toHaveStyle({ height: '32px' });
    expect(screen.getByText(SUMMARY)).toBeInTheDocument();
  });

  it('works in a card that is one link', async () => {
    const user = userEvent.setup();
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    render(<a href="/x">Requests {chart()}</a>);
    expect(screen.getByRole('link')).toHaveAccessibleName(`Requests ${SUMMARY}`);
    await user.tab();
    expect(screen.getByRole('link')).toHaveFocus();
    await user.tab();
    expect(document.body).toHaveFocus();
    // React reports no invalid nesting.
    expect(error).not.toHaveBeenCalled();
    error.mockRestore();
  });

  /* A <p> and an inline <a> allow only phrasing content, so no <div> can be in a sparkline. */
  it.each([
    ['a paragraph', 'p'],
    ['a link', 'a'],
  ] as const)('has no div in %s, on the server and in the browser', async (_name, Parent) => {
    const tree = <Parent>Requests {chart()}</Parent>;
    const html = renderToString(tree);
    expect(html).toContain('ts-chart__line');
    expect(html).not.toContain('<div');
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    const view = render(tree);
    expect(drawing(view.container)).not.toBeNull();
    expect(view.container.querySelectorAll('div div, p div, a div')).toHaveLength(0);
    view.unmount();
    // The HTML parser closes a <p> at a <div>. So parse the server text, then hydrate it.
    const host = document.createElement('div');
    host.innerHTML = html;
    document.body.append(host);
    expect(host.firstElementChild!.querySelector('svg.ts-chart')).not.toBeNull();
    const root = await act(async () => {
      await Promise.resolve();
      return hydrateRoot(host, tree);
    });
    expect(host.querySelectorAll('div')).toHaveLength(0);
    expect(error).not.toHaveBeenCalled();
    act(() => root.unmount());
    host.remove();
    error.mockRestore();
  });

  it('keeps HTML in the summary as text', () => {
    const summary = '"><img src=x onerror=alert(1)>';
    const html = renderToString(chart({ summary }));
    const host = document.createElement('div');
    host.innerHTML = html;
    expect(host.querySelector('img')).toBeNull();
    expect(host.querySelector('svg')).toHaveAttribute('aria-label', summary);
    const { container } = render(chart({ summary }));
    expect(container.querySelector('img')).toBeNull();
  });

  it('follows new data, and removes the drawing with no value', () => {
    const { container, rerender } = render(chart({ values: [1, 4, 2] }));
    rerender(chart({ values: [1, null, 2] }));
    expect(marks(container, 'dot', FIRST)).toHaveLength(2);
    rerender(chart({ values: [null] }));
    expect(container.querySelector('svg')).toBeNull();
    rerender(chart({ values: [1, 4, 2] }));
    expect(marks(container, 'line', FIRST)).toHaveLength(1);
  });

  it('draws on the server and hydrates with no error', async () => {
    const html = renderToString(chart());
    expect(html).toContain('ts-chart__line');
    expect(readFileSync(join(process.cwd(), 'src/charts/sparkline.tsx'), 'utf8')).toContain("'use client'");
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
