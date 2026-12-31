// SPDX-License-Identifier: Apache-2.0

/*
 * The test helpers of the chart wrappers (SMA-1123). A test does not import the chart library. It
 * selects a mark by the class of the library and by the colour token.
 */
import { act, fireEvent, waitFor } from '@testing-library/react';
import { vi } from 'vitest';

/** The drawing of the chart. */
export function drawing(container: HTMLElement): SVGSVGElement {
  const svg = container.querySelector<SVGSVGElement>('svg.ts-chart');
  if (svg === null) throw new Error('The chart has no drawing.');
  return svg;
}

/** The elements of one mark type below .ts-chart__marks with this value in `fill` or `stroke`. */
export function marks(container: HTMLElement, type: 'bar' | 'line' | 'dot' | 'text', color: string): SVGElement[] {
  const roots = [...drawing(container).querySelectorAll(`.ts-chart__marks .ts-chart__${type}`)];
  const all = roots.flatMap((root) => [root, ...root.querySelectorAll('*')]);
  // The library can set the colour on a group, so a descendant inherits it.
  // A line has fill "none" and its colour in `stroke`.
  const colorOf = (node: Element): string | null => {
    const fill = node.closest('[fill]:not(svg)')?.getAttribute('fill');
    return fill === undefined || fill === null || fill === 'none' ? node.getAttribute('stroke') : fill;
  };
  const shape = { bar: 'rect', line: 'path', dot: 'circle', text: 'text' }[type];
  // A focus layer is not a mark of the data. It holds the focus rings, hidden until a focus.
  return all.filter((node) => node.localName === shape && node.closest('.ts-chart__focus-layer') === null && colorOf(node) === color) as SVGElement[];
}

/** The texts of the drawing that are not marks: the tick labels and the axis labels. */
export function axisTexts(container: HTMLElement): string[] {
  return [...drawing(container).querySelectorAll('text')].filter((node) => node.closest('.ts-chart__marks') === null).map((node) => node.textContent ?? '');
}

/**
 * Gives the drawing a rectangle of the size of its viewBox, and moves the pointer in scene pixels.
 * `origin` is the position of the drawing in the viewport.
 */
export async function movePointer(container: HTMLElement, x: number, y: number, origin = { left: 0, top: 0 }): Promise<void> {
  const svg = drawing(container);
  const [, , width, height] = (svg.getAttribute('viewBox') ?? '').split(' ').map(Number) as [number, number, number, number];
  svg.getBoundingClientRect = () => new DOMRect(origin.left, origin.top, width, height);
  await act(async () => {
    fireEvent.pointerMove(svg, { clientX: origin.left + x, clientY: origin.top + y });
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

/**
 * The tooltip element, open or not. A chart can move it to the top layer of the page. jsdom has no
 * popover, so the library then moves the element to the end of the body.
 */
export function tooltipElement(container: HTMLElement): HTMLElement | null {
  return container.querySelector<HTMLElement>('.ts-chart-tooltip') ?? document.querySelector<HTMLElement>('body > .ts-chart-tooltip');
}

/** The tooltip that the reader can see, or null. */
export function openTooltip(container: HTMLElement): HTMLElement | null {
  const tooltip = tooltipElement(container);
  return tooltip === null || tooltip.textContent === '' || tooltip.hidden ? null : tooltip;
}

/** Moves the pointer and waits for the tooltip. */
export async function hover(container: HTMLElement, x: number, y: number): Promise<HTMLElement> {
  await movePointer(container, x, y);
  return waitFor(() => {
    const tooltip = openTooltip(container);
    if (tooltip === null) throw new Error('The chart has no tooltip.');
    return tooltip;
  });
}

/** The library reads its width from getBoundingClientRect. Call it before render. Undo it in afterEach. */
export function stubWidth(width: number): () => void {
  const spy = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, width, 240));
  return () => spy.mockRestore();
}
