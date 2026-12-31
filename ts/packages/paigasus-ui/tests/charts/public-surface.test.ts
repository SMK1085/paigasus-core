// SPDX-License-Identifier: Apache-2.0
import { existsSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import * as charts from '../../src/charts/index';

/*
 * The guards of the public surface of the charts (SMA-1123).
 * - The package root reaches no chart, so a page with no chart loads no chart code.
 * - The public types come from types.ts, which imports nothing from the chart library. So no public
 *   prop can have a library type.
 */
const SRC = join(process.cwd(), 'src');

type Read = (path: string) => string | undefined;

const SPECIFIER = /(?:\bfrom\s*|\bimport\s*\(?\s*)['"]([^'"]+)['"]/g;
const EXTENSIONS = ['', '.ts', '.tsx', '/index.ts', '/index.tsx'];

/** All files that the relative imports and re-exports of `entry` reach. `read` gives undefined for no file. */
function reachable(entry: string, read: Read): ReadonlySet<string> {
  const seen = new Set<string>();
  const visit = (path: string, text: string): void => {
    if (seen.has(path)) return;
    seen.add(path);
    for (const match of text.matchAll(SPECIFIER)) {
      const specifier = match[1]!;
      if (!specifier.startsWith('.')) continue;
      const base = resolve(dirname(path), specifier);
      const next = EXTENSIONS.map((extension) => `${base}${extension}`).find((candidate) => read(candidate) !== undefined);
      if (next === undefined) throw new Error(`${path} imports "${specifier}", which has no file.`);
      visit(next, read(next)!);
    }
  };
  visit(entry, read(entry)!);
  return seen;
}

const readDisk: Read = (path) => (existsSync(path) && statSync(path).isFile() ? readFileSync(path, 'utf8') : undefined);

function importsChartLibrary(text: string): boolean {
  return [...text.matchAll(SPECIFIER)].some((match) => /^@tanstack\/(charts|react-charts)(\/|$)/.test(match[1]!));
}

/** The files from which `text` re-exports a type, or everything. */
function typeExportSources(text: string): string[] {
  const statements = text.matchAll(/export\s+(type\s+)?(\{[^}]*\}|\*(?:\s+as\s+\w+)?)\s*from\s*['"]([^'"]+)['"]/g);
  return [...statements].filter(([, type, names]) => type !== undefined || names!.startsWith('*') || /\btype\s/.test(names!)).map((match) => match[3]!);
}

describe('the public surface of the charts', () => {
  it('reaches no chart from the package root', () => {
    const files = [...reachable(join(SRC, 'index.ts'), readDisk)];
    expect(files.length).toBeGreaterThan(30);
    expect(files.filter((file) => file.includes('src/charts/'))).toEqual([]);
  });

  it('finds an indirect import (negative control)', () => {
    const files = new Map([
      ['/p/src/index.ts', "export { A } from './components/a';\n"],
      ['/p/src/components/a.ts', "import { Line } from '../charts/line';\n"],
      ['/p/src/charts/line.ts', 'export const Line = 1;\n'],
    ]);
    expect([...reachable('/p/src/index.ts', (path) => files.get(path))]).toContain('/p/src/charts/line.ts');
  });

  it('has no library import in types.ts', () => {
    expect(importsChartLibrary(readFileSync(join(SRC, 'charts/types.ts'), 'utf8'))).toBe(false);
    expect(importsChartLibrary("import type { ChartDefinition } from '@tanstack/charts';\n")).toBe(true);
  });

  it('exports types only from types.ts', () => {
    const sources = typeExportSources(readFileSync(join(SRC, 'charts/index.ts'), 'utf8'));
    expect(sources.length).toBeGreaterThan(0);
    expect(sources.filter((source) => source !== './types')).toEqual([]);
    expect(typeExportSources("export type { ChartDefinition } from '@tanstack/charts';\nexport * from './line';\nexport { type X, y } from './y';\n")).toEqual(['@tanstack/charts', './line', './y']);
  });

  it('exports exactly the public names', () => {
    expect(Object.keys(charts).sort()).toEqual(['LineChart', 'RankingChart', 'Sparkline', 'StackedBarChart']);
  });
});
