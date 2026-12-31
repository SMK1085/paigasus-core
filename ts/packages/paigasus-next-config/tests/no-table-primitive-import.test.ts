// SPDX-License-Identifier: Apache-2.0
//
// SMA-1138 — `paigasus/no-table-primitive-import`. An app uses `DataTable` of
// `@paigasus/ui/data-table`, not the `Table` primitives of the root of `@paigasus/ui`. This file
// proves that the rule reports each shape that names a primitive, and that `libraryRules` applies
// it to the app files only.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { ESLint, RuleTester, type Linter } from 'eslint';
import tseslint from 'typescript-eslint';
import { describe, expect, it } from 'vitest';
import { libraryRules, noTablePrimitiveImport, TABLE_PRIMITIVES } from '../src/eslint.mjs';

// RuleTester looks for global describe/it. This package's vitest config does not set
// `globals: true`, so give it vitest's functions explicitly.
RuleTester.describe = describe;
RuleTester.it = it;

// The TypeScript parser, because `import type` and `import('x').Y` are TypeScript-only syntax.
const ruleTester = new RuleTester({ languageOptions: { parser: tseslint.parser } });

const FILE = 'apps/iam-console/app/probe.ts';
const valid = (code: string) => ({ code, filename: FILE });
const invalid = (code: string, ...names: string[]) => ({
  code,
  filename: FILE,
  errors: names.map((name) => ({ messageId: 'tablePrimitive', data: { name } })),
});
const wholeRoot = (code: string) => ({ code, filename: FILE, errors: [{ messageId: 'wholeRoot' }] });

ruleTester.run('paigasus/no-table-primitive-import', noTablePrimitiveImport, {
  valid: [
    valid("import { Button, Pager } from '@paigasus/ui';"),
    valid("import { DataTable } from '@paigasus/ui/data-table';"),
    valid("import { Table } from './table';"),
    valid("import { Button as Table } from '@paigasus/ui';"),
    valid('export const Table = 1;'),
    valid("export { Button } from '@paigasus/ui';"),
    valid("type B = import('@paigasus/ui').ButtonProps;"),
    valid("type U = typeof import('@paigasus/ui');"),
    // A known limit: the rule does not examine a dynamic import().
    valid("const { ToastProvider } = await import('@paigasus/ui');"),
  ],
  invalid: [
    invalid("import { Table } from '@paigasus/ui';", 'Table'),
    invalid("import { TableHeader } from '@paigasus/ui';", 'TableHeader'),
    invalid("import { TableBody } from '@paigasus/ui';", 'TableBody'),
    invalid("import { TableRow } from '@paigasus/ui';", 'TableRow'),
    invalid("import { TableHead } from '@paigasus/ui';", 'TableHead'),
    invalid("import { TableCell } from '@paigasus/ui';", 'TableCell'),
    invalid("import { Button, TableRow as Row } from '@paigasus/ui';", 'TableRow'),
    invalid("import { 'TableRow' as Row } from '@paigasus/ui';", 'TableRow'),
    invalid("import type { TableCell } from '@paigasus/ui';", 'TableCell'),
    invalid("import { type TableHead } from '@paigasus/ui';", 'TableHead'),
    invalid("import { Table, TableBody } from '@paigasus/ui';", 'Table', 'TableBody'),
    invalid("export { TableHeader as Header } from '@paigasus/ui';", 'TableHeader'),
    wholeRoot("import * as ui from '@paigasus/ui';"),
    wholeRoot("export * from '@paigasus/ui';"),
    wholeRoot("export * as ui from '@paigasus/ui';"),
    invalid("export { 'Table' as T } from '@paigasus/ui';", 'Table'),
    invalid("export type { Table } from '@paigasus/ui';", 'Table'),
    invalid("type T = import('@paigasus/ui').Table;", 'Table'),
    invalid("type T = typeof import('@paigasus/ui').Table;", 'Table'),
  ],
});

/** ESLint's default parser cannot parse TypeScript; attach the TypeScript parser, no typed rules. */
const TS_PARSER_CONFIG: Linter.Config = { files: ['**/*.{ts,tsx}'], languageOptions: { parser: tseslint.parser } };

/** The ts workspace root — `files` globs in the preset are relative to it. */
const TS_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

const PROBE = "import { Table } from '@paigasus/ui';\nexport const x = Table;\n";

async function lint(filePath: string): Promise<Linter.LintMessage[]> {
  const eslint = new ESLint({ cwd: TS_ROOT, overrideConfigFile: true, overrideConfig: [TS_PARSER_CONFIG, ...libraryRules] });
  const [result] = await eslint.lintText(PROBE, { filePath, warnIgnored: false });
  // A missing result means that ESLint did not lint the path. That would prove nothing.
  expect(result, `ESLint did not lint ${filePath}`).toBeDefined();
  return result?.messages ?? [];
}

it('the rule has each exported component of table.tsx', () => {
  // Text, not an import: this package has no React.
  const source = readFileSync(new URL('../../paigasus-ui/src/components/table.tsx', import.meta.url), 'utf8');
  // A different export form, for example `export const`, would not be in the list of names below.
  const otherExports = source.split('\n').filter((line) => line.startsWith('export') && !line.startsWith('export function '));
  expect(otherExports).toEqual([]);
  const exported = [...source.matchAll(/^export function (\w+)/gm)].map((match) => match[1]);
  expect(exported).toHaveLength(6);
  expect([...TABLE_PRIMITIVES].sort()).toEqual(exported.sort());
});

describe('libraryRules scope', () => {
  it.each(['apps/gateway-console/app/x.tsx', 'apps/agents-console/tests/unit/x.test.tsx'])('refuses the import in %s', async (filePath) => {
    const messages = await lint(filePath);
    expect(messages.map((m) => m.ruleId)).toEqual(['paigasus/no-table-primitive-import']);
  });

  it.each(['packages/paigasus-app-shell/src/x.tsx', 'packages/paigasus-ui/src/index.ts'])('allows the import in %s', async (filePath) => {
    expect(await lint(filePath)).toEqual([]);
  });
});
