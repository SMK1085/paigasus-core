// SPDX-License-Identifier: Apache-2.0
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { chartColor, NO_VALUE_COLOR } from '../../src/charts/colors';

/*
 * axe does not check contrast in jsdom. This test calculates it from the token layer for the colours
 * of the charts (SMA-1123), in light and in dark. A mark of a chart needs 3:1 against the surface
 * (WCAG 1.4.11). These numbers do not prove that the palette looks right. A person decides that.
 */
const css = readFileSync(join(process.cwd(), 'src/styles/tokens.css'), 'utf8');

type Oklch = [number, number, number];

/** The value of a token in each theme block: light, system dark, explicit dark. */
function values(name: string): Oklch[] {
  return [...css.matchAll(new RegExp(`--pgs-${name}: oklch\\(([\\d.]+) ([\\d.]+) ([\\d.]+)\\);`, 'g'))].map((m) => [Number(m[1]), Number(m[2]), Number(m[3])]);
}

/** The relative luminance of an oklch colour. */
function luminance([l, c, h]: Oklch): number {
  const a = c * Math.cos((h * Math.PI) / 180);
  const b = c * Math.sin((h * Math.PI) / 180);
  const long = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const medium = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const short = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const clip = (v: number): number => Math.min(1, Math.max(0, v));
  const red = clip(4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short);
  const green = clip(-1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short);
  const blue = clip(-0.0041960863 * long - 0.7034186147 * medium + 1.707614701 * short);
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function contrast(x: Oklch, y: Oklch): number {
  const [low, high] = [luminance(x), luminance(y)].sort((p, q) => p - q) as [number, number];
  return (high + 0.05) / (low + 0.05);
}

/** The angle between two hues, 0 to 180 degrees. */
function hueDistance(x: number, y: number): number {
  const d = Math.abs(x - y) % 360;
  return Math.min(d, 360 - d);
}

const NUMBERS = [1, 2, 3, 4, 5, 6, 7, 8] as const;
const TOKENS = [...NUMBERS.map((n) => `chart-${String(n)}`), 'chart-other', 'chart-no-data'];

describe.each([
  [0, 'light'],
  [1, 'system dark'],
  [2, 'explicit dark'],
])('the chart colours, theme block %d (%s)', (block) => {
  const of = (name: string): Oklch => values(name)[block]!;

  it.each(TOKENS)('%s has one value in each theme block and can be seen on each surface', (token) => {
    expect(values(token)).toHaveLength(3);
    for (const surface of ['background', 'card', 'popover']) expect(contrast(of(token), of(surface)), `${token} on ${surface}`).toBeGreaterThanOrEqual(3);
  });

  it('gives each neighbour a different lightness', () => {
    for (const n of NUMBERS.slice(0, -1)) expect(Math.abs(of(`chart-${String(n + 1)}`)[0] - of(`chart-${String(n)}`)[0]), `chart-${String(n)}`).toBeGreaterThanOrEqual(0.1);
  });

  it('gives no categorical colour the hue of the destructive colour', () => {
    for (const n of NUMBERS) expect(hueDistance(of(`chart-${String(n)}`)[2], of('destructive')[2]), `chart-${String(n)}`).toBeGreaterThanOrEqual(45);
  });
});

describe('the token layer', () => {
  it('has the same values in the two dark blocks', () => {
    for (const token of TOKENS) expect(values(token)[1], token).toEqual(values(token)[2]);
  });

  it('gives the chart tokens no Tailwind alias', () => {
    expect(css).not.toContain('--color-chart-');
  });
});

describe('chartColor', () => {
  it.each([
    [undefined, 0, 'var(--pgs-chart-1)'],
    [undefined, 7, 'var(--pgs-chart-8)'],
    [undefined, 8, 'var(--pgs-chart-other)'],
    ['danger', 0, 'var(--pgs-destructive)'],
    ['other', 0, 'var(--pgs-chart-other)'],
    [3, 0, 'var(--pgs-chart-3)'],
  ] as const)('gives %s at position %d as %s', (color, position, expected) => {
    expect(chartColor(color, position)).toBe(expected);
  });

  it('has the colour of a missing value', () => {
    expect(NO_VALUE_COLOR).toBe('var(--pgs-chart-no-data)');
  });
});
