// SPDX-License-Identifier: Apache-2.0
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

/*
 * axe does not check contrast in jsdom. This test calculates it from the token layer for the colours
 * of the bar chart, in light and in dark. A bar and an axis label need 3:1 against the surface
 * (WCAG 1.4.11). The axis text is small text and needs 4.5:1 (WCAG 1.4.3).
 */
const css = readFileSync(join(process.cwd(), 'src/styles/tokens.css'), 'utf8');

/** The value of a token in each theme block: light, system dark, explicit dark. */
function values(name: string): [number, number, number][] {
  return [...css.matchAll(new RegExp(`--pgs-${name}: oklch\\(([\\d.]+) ([\\d.]+) ([\\d.]+)\\);`, 'g'))].map((m) => [Number(m[1]), Number(m[2]), Number(m[3])]);
}

/** The relative luminance of an oklch colour. */
function luminance([l, c, h]: [number, number, number]): number {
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

function contrast(x: [number, number, number], y: [number, number, number]): number {
  const [low, high] = [luminance(x), luminance(y)].sort((p, q) => p - q) as [number, number];
  return (high + 0.05) / (low + 0.05);
}

describe.each([
  [0, 'light'],
  [1, 'system dark'],
  [2, 'explicit dark'],
])('the chart colours, theme block %d (%s)', (block) => {
  it.each(['background', 'card'])('can be seen on the %s', (surface) => {
    const under = values(surface)[block]!;
    for (const tone of ['primary', 'destructive', 'muted-foreground']) {
      expect(values(tone)).toHaveLength(3);
      expect(contrast(values(tone)[block]!, under), tone).toBeGreaterThanOrEqual(3);
    }
    expect(contrast(values('muted-foreground')[block]!, under)).toBeGreaterThanOrEqual(4.5);
  });
});
