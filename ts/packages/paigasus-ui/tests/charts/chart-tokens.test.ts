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

const clip = (v: number): number => Math.min(1, Math.max(0, v));

/** The linear sRGB parts of an oklch colour, in the gamut of sRGB. */
function linear([l, c, h]: Oklch): [number, number, number] {
  const a = c * Math.cos((h * Math.PI) / 180);
  const b = c * Math.sin((h * Math.PI) / 180);
  const long = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const medium = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const short = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    clip(4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short),
    clip(-1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short),
    clip(-0.0041960863 * long - 0.7034186147 * medium + 1.707614701 * short),
  ];
}

/** The relative luminance of an oklch colour. */
function luminance(color: Oklch): number {
  const [red, green, blue] = linear(color);
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function contrast(x: Oklch, y: Oklch): number {
  const [low, high] = [luminance(x), luminance(y)].sort((p, q) => p - q) as [number, number];
  return (high + 0.05) / (low + 0.05);
}

/*
 * The difference between two of the eight colours. The measure is the Euclidean distance in OKLab
 * (deltaE-OK). For a colour vision deficiency, the colour goes first through the matrix of Machado,
 * Oliveira and Fernandes (2009) at severity 1.0, in linear sRGB.
 */
const VISION = {
  normal: [
    [1, 0, 0],
    [0, 1, 0],
    [0, 0, 1],
  ],
  deuteranopia: [
    [0.367322, 0.860646, -0.227968],
    [0.280085, 0.672501, 0.047413],
    [-0.01182, 0.04294, 0.968881],
  ],
  protanopia: [
    [0.152286, 1.052583, -0.204868],
    [0.114503, 0.786281, 0.099216],
    [-0.003882, -0.048116, 1.051998],
  ],
  tritanopia: [
    [1.255528, -0.076749, -0.178779],
    [-0.078411, 0.930809, 0.147602],
    [0.004733, 0.691367, 0.3039],
  ],
} as const;

/** The smallest permitted distance between any two of the eight colours. */
const SMALLEST = { normal: 0.11, deuteranopia: 0.06, protanopia: 0.06, tritanopia: 0.06 } as const;
/** The smallest permitted angle between the hues of any two of the eight. */
const SMALLEST_HUE = 35;

function seen(color: Oklch, matrix: (typeof VISION)[keyof typeof VISION]): [number, number, number] {
  const rgb = linear(color);
  const [r, g, b] = matrix.map((row) => clip(row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2])) as [number, number, number];
  const long = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const medium = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const short = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * long + 0.793617785 * medium - 0.0040720468 * short,
    1.9779984951 * long - 2.428592205 * medium + 0.4505937099 * short,
    0.0259040371 * long + 0.7827717662 * medium - 0.808675766 * short,
  ];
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

  it.each(Object.keys(VISION) as (keyof typeof VISION)[])('gives any two of the eight a distance with %s vision', (vision) => {
    const points = NUMBERS.map((n) => seen(of(`chart-${String(n)}`), VISION[vision]));
    for (const [first, a] of points.entries())
      for (const [second, b] of points.entries())
        if (first < second) expect(Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]), `chart-${String(first + 1)} and chart-${String(second + 1)}`).toBeGreaterThanOrEqual(SMALLEST[vision]);
  });

  it('gives any two of the eight a different hue', () => {
    for (const first of NUMBERS)
      for (const second of NUMBERS)
        if (first < second)
          expect(hueDistance(of(`chart-${String(first)}`)[2], of(`chart-${String(second)}`)[2]), `chart-${String(first)} and chart-${String(second)}`).toBeGreaterThanOrEqual(SMALLEST_HUE);
  });

  it('gives each neighbour a different lightness', () => {
    for (const n of NUMBERS.slice(0, -1)) expect(Math.abs(of(`chart-${String(n + 1)}`)[0] - of(`chart-${String(n)}`)[0]), `chart-${String(n)}`).toBeGreaterThanOrEqual(0.1);
  });

  it('gives no categorical colour the hue of the destructive colour', () => {
    for (const n of NUMBERS) expect(hueDistance(of(`chart-${String(n)}`)[2], of('destructive')[2]), `chart-${String(n)}`).toBeGreaterThanOrEqual(45);
  });
});

/** The band colour in each theme block: an oklch colour and its opacity. */
const bands = [...css.matchAll(/--pgs-chart-band: oklch\(([\d.]+) ([\d.]+) ([\d.]+) \/ ([\d.]+)%\);/g)].map((m) => ({
  color: [Number(m[1]), Number(m[2]), Number(m[3])] as Oklch,
  alpha: Number(m[4]) / 100,
}));

/** The sRGB parts of a colour, as a browser mixes them. */
const encoded = (color: Oklch): number[] => linear(color).map((v) => (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055));
const decoded = (v: number): number => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);

/*
 * The band of the focused bucket is behind the bars. So each bar colour also needs 3:1 against the band
 * over each surface.
 */
describe.each([
  [0, 'light'],
  [1, 'system dark'],
  [2, 'explicit dark'],
])('the band of the focused bucket, theme block %d (%s)', (block) => {
  it('has a low opacity', () => {
    expect(bands).toHaveLength(3);
    expect(bands[block]!.alpha).toBeGreaterThan(0);
    expect(bands[block]!.alpha).toBeLessThanOrEqual(0.1);
  });

  it.each([...TOKENS, 'destructive'])('%s can be seen on the band over each surface', (token) => {
    const { color, alpha } = bands[block]!;
    for (const surface of ['background', 'card', 'popover']) {
      const under = encoded(values(surface)[block]!);
      const [red, green, blue] = encoded(color).map((v, part) => decoded(alpha * v + (1 - alpha) * under[part]!)) as [number, number, number];
      const behind = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
      const [low, high] = [luminance(values(token)[block]!), behind].sort((p, q) => p - q) as [number, number];
      expect((high + 0.05) / (low + 0.05), `${token} on the band over ${surface}`).toBeGreaterThanOrEqual(3);
    }
  });
});

describe('the token layer', () => {
  it('has the same values in the two dark blocks', () => {
    for (const token of TOKENS) expect(values(token)[1], token).toEqual(values(token)[2]);
    expect(bands[1]).toEqual(bands[2]);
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
