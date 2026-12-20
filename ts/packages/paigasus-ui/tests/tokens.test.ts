// SPDX-License-Identifier: Apache-2.0
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const css = readFileSync(join(import.meta.dirname, '../src/styles/tokens.css'), 'utf8');

describe('tokens', () => {
  it('defines the card surface once per theme block', () => {
    const values = [...css.matchAll(/--pgs-card: ([^;]+);/g)].map((m) => m[1]);
    // light, system dark, explicit dark
    expect(values).toEqual(['oklch(0.985 0.001 286.4)', 'oklch(0.21 0.006 285.9)', 'oklch(0.21 0.006 285.9)']);
    expect(css).toContain('--color-card: var(--pgs-card);');
    expect(css).toContain('--color-card-foreground: var(--pgs-card-foreground);');
  });

  it('gives the card text the foreground colour of the same theme block', () => {
    const read = (name: string): (string | undefined)[] => [...css.matchAll(new RegExp(`--pgs-${name}: ([^;]+);`, 'g'))].map((m) => m[1]);
    expect(read('card-foreground')).toHaveLength(3);
    expect(read('card-foreground')).toEqual(read('foreground'));
  });
});
