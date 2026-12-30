// SPDX-License-Identifier: Apache-2.0
//
// Structure of src/data-table/ (SMA-1133): the root export reaches no layer file, the runtime exports
// are a fixed list, and each file but index.ts and types.ts is a client module. Each guard has a
// negative control.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve, sep } from 'node:path';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

// `process.cwd()`, not `import.meta.url`: see tests/no-next-imports.test.ts.
const PACKAGE_DIR = process.cwd();
const LAYER_DIR = join(PACKAGE_DIR, 'src', 'data-table');
const NO_DIRECTIVE = ['index.ts', 'types.ts'];

/** The entry and each file that it reaches through relative imports. It throws on an import that it cannot resolve. */
function reachedFiles(entry: string): string[] {
  const found = new Set([entry]);
  // A Set iterator also visits the entries that the loop adds.
  for (const file of found) {
    for (const { fileName: spec } of ts.preProcessFile(readFileSync(file, 'utf8'), true, true).importedFiles) {
      if (!spec.startsWith('.')) continue;
      const base = resolve(dirname(file), spec);
      const target = [base, `${base}.ts`, `${base}.tsx`, join(base, 'index.ts'), join(base, 'index.tsx')].find((path) => /\.tsx?$/.test(path) && existsSync(path));
      if (target === undefined) throw new Error(`${file}: cannot follow the import ${spec}`);
      found.add(target);
    }
  }
  return [...found];
}

const layerFilesOf = (files: readonly string[]): string[] => files.filter((file) => file.includes(`${sep}data-table${sep}`));

/** True when the first line after the SPDX line and the blank lines is the client directive. */
function hasDirective(text: string): boolean {
  const first = text.split('\n').find((line) => line.trim() !== '' && !line.startsWith('// SPDX-License-Identifier:'));
  return first === "'use client';";
}

describe('the surface of the table layer', () => {
  it('the root reaches no table layer file', () => {
    const reached = reachedFiles(join(PACKAGE_DIR, 'src', 'index.ts'));
    expect(reached).toContain(join(PACKAGE_DIR, 'src', 'components', 'table.tsx'));
    expect(layerFilesOf(reached)).toEqual([]);
  });

  it('the walk finds a layer file from a root that imports the layer (negative control)', () => {
    const reached = reachedFiles(join(PACKAGE_DIR, 'tests', 'fixtures', 'imports-data-table.ts'));
    expect(layerFilesOf(reached)).toContain(join(LAYER_DIR, 'index.ts'));
  });

  it('the runtime exports are DataTable and defineDataTable', async () => {
    expect(Object.keys(await import('../../src/data-table/index')).sort()).toEqual(['DataTable', 'defineDataTable']);
  });

  it('each layer file has the client directive, but index.ts and types.ts do not', () => {
    const files = readdirSync(LAYER_DIR).sort();
    expect(files).toEqual(expect.arrayContaining(NO_DIRECTIVE));
    const without = files.filter((name) => !hasDirective(readFileSync(join(LAYER_DIR, name), 'utf8')));
    expect(without).toEqual(NO_DIRECTIVE);
  });

  it('sees a missing directive (negative control)', () => {
    const spdx = '// SPDX-License-Identifier: Apache-2.0\n';
    expect(hasDirective(`${spdx}'use client';\n\nexport const a = 1;\n`)).toBe(true);
    expect(hasDirective(`${spdx}export const a = 1;\n`)).toBe(false);
    expect(hasDirective(`${spdx}export const a = 1;\n'use client';\n`)).toBe(false);
  });

  it('types.ts has no runtime code and no library import', () => {
    const text = readFileSync(join(LAYER_DIR, 'types.ts'), 'utf8');
    expect(text).not.toMatch(/from '@tanstack/);
    expect(text).not.toMatch(/export (const|function)/);
  });
});
