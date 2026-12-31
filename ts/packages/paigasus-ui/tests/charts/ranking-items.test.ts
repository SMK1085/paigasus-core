// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { fitLabel, prepareRanking, rankingHeight, textWidth } from '../../src/charts/ranking-items';

describe('prepareRanking', () => {
  it('uses colour 1, except for danger and other', () => {
    const rows = prepareRanking([
      { label: 'a', value: 1 },
      { label: 'b', value: 1, color: 4 },
      { label: 'c', value: 1, color: 'danger' },
      { label: 'd', value: 1, color: 'other' },
    ]);
    expect(rows.map((row) => row.color)).toEqual(['var(--pgs-chart-1)', 'var(--pgs-chart-1)', 'var(--pgs-destructive)', 'var(--pgs-chart-other)']);
  });

  it('cleans the values and keeps the order', () => {
    const rows = prepareRanking([10, null, -1, Number.NaN, 0].map((value, index) => ({ label: String(index), value })));
    expect(rows.map((row) => row.value)).toEqual([10, null, null, null, 0]);
    expect(rows.map((row) => row.label)).toEqual(['0', '1', '2', '3', '4']);
  });

  it('keeps items with the same label', () => {
    const rows = prepareRanking([
      { label: 'same', value: 1 },
      { label: 'same', value: 2 },
    ]);
    expect(rows.map((row) => row.index)).toEqual([0, 1]);
  });
});

describe('textWidth', () => {
  it.each([
    ['gpt-6', 35.1],
    // A digit of a system font is a little wider than 7 pixels.
    ['400', 21.3],
    ['——', 22],
    // The last character of a cut label.
    ['…', 9],
    ['MW', 22],
    ['AB', 16],
    ['', 0],
    ['模型', 28],
    ['😀', 15],
    // A combining mark and a joiner have no width of their own.
    ['e\u0301', 7],
    ['a\u200db', 14],
    // A Latin letter with an accent is as wide as its base letter.
    ['é', 7],
    ['Ŵ', 11],
    // Other letters of Latin, Greek and Cyrillic can be as wide as "W". The digraphs are wider.
    ['Щ', 11],
    ['\u01c4', 16],
  ])('estimates the width of "%s"', (text, width) => {
    expect(textWidth(text)).toBeCloseTo(width);
  });
});

describe('fitLabel', () => {
  it('keeps a label that fits', () => {
    expect(fitLabel('gpt-6', 36)).toBe('gpt-6');
  });

  it('gives no text when "…" alone does not fit', () => {
    expect(fitLabel('a long label', 8)).toBe('');
  });

  it('cuts a long label', () => {
    expect(fitLabel('a'.repeat(60), 72)).toBe(`${'a'.repeat(9)}…`);
  });

  it('does not cut an emoji in the middle', () => {
    // Each emoji is two UTF-16 code units and 15 pixels wide.
    expect(fitLabel('😀'.repeat(5), 40)).toBe('😀😀…');
  });

  it.each([0, 6, 7, 20, 33, 100])('is never wider than %s pixels', (pixels) => {
    for (const label of ['a'.repeat(30), 'MW%&'.repeat(10), '模型'.repeat(10), '😀'.repeat(10)]) expect(textWidth(fitLabel(label, pixels))).toBeLessThanOrEqual(pixels);
  });
});

describe('rankingHeight', () => {
  it.each([
    [1, 80],
    [11, 360],
    [51, 1480],
  ])('gives %s items the height %s', (count, height) => {
    expect(rankingHeight(count)).toBe(height);
  });
});
