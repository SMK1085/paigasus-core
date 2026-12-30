// SPDX-License-Identifier: Apache-2.0
//
// SMA-1133 — `paigasus/no-table-library-import`. Only packages/paigasus-ui/src/data-table/ imports
// the table library (ADR-0038). This file proves that the rule reports each specifier shape, and
// that `libraryRules` applies it to each app and package file except the table layer.
import { fileURLToPath } from 'node:url';
import { ESLint, RuleTester, type Linter } from 'eslint';
import tseslint from 'typescript-eslint';
import { describe, expect, it } from 'vitest';
import { libraryRules, noTableLibraryImport } from '../src/eslint.mjs';

// RuleTester looks for global describe/it. This package's vitest config does not set
// `globals: true`, so give it vitest's functions explicitly.
RuleTester.describe = describe;
RuleTester.it = it;

// The TypeScript parser, because `import type` and `import('x').Y` are TypeScript-only syntax.
const ruleTester = new RuleTester({ languageOptions: { parser: tseslint.parser } });

const FILE = 'apps/iam-console/app/probe.ts';
const valid = (code: string) => ({ code, filename: FILE });
const invalid = (code: string, specifier: string) => ({
  code,
  filename: FILE,
  errors: [{ messageId: 'tableLibrary', data: { specifier } }],
});

ruleTester.run('paigasus/no-table-library-import', noTableLibraryImport, {
  valid: [
    valid("import { x } from '@tanstack/react-tablex';"),
    valid("import plugin from '@tanstack/eslint-plugin-query';"),
    valid("import { Chart } from '@tanstack/charts';"),
    valid("import { DataTable } from '@paigasus/ui/data-table';"),
    valid("import { a } from './react-table';"),
    valid('export const x = 1;'),
    valid('declare const name: string;\nconst m = import(name);'),
    valid('declare const name: string;\nconst m = import(`@tanstack/${name}`);'),
  ],
  invalid: [
    invalid("import { useTable } from '@tanstack/react-table';", '@tanstack/react-table'),
    invalid("import type { ColumnDef } from '@tanstack/react-table';", '@tanstack/react-table'),
    invalid("import x from '@tanstack/table-core';", '@tanstack/table-core'),
    invalid("import '@tanstack/react-table/legacy';", '@tanstack/react-table/legacy'),
    invalid("export * from '@tanstack/table-core';", '@tanstack/table-core'),
    invalid("export { useTable } from '@tanstack/react-table';", '@tanstack/react-table'),
    invalid("const m = await import('@tanstack/react-table');", '@tanstack/react-table'),
    invalid('const m = await import(`@tanstack/react-table`);', '@tanstack/react-table'),
    invalid("type T = import('@tanstack/table-core').Row<unknown>;", '@tanstack/table-core'),
  ],
});

/** ESLint's default parser cannot parse TypeScript; attach the TypeScript parser, no typed rules. */
const TS_PARSER_CONFIG: Linter.Config = { files: ['**/*.{ts,tsx}'], languageOptions: { parser: tseslint.parser } };

/** The ts workspace root — `files` globs in the preset are relative to it. */
const TS_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

const PROBE = "import { useTable } from '@tanstack/react-table';\nexport const x = useTable;\n";

async function lint(filePath: string): Promise<Linter.LintMessage[]> {
  const eslint = new ESLint({ cwd: TS_ROOT, overrideConfigFile: true, overrideConfig: [TS_PARSER_CONFIG, ...libraryRules] });
  const [result] = await eslint.lintText(PROBE, { filePath, warnIgnored: false });
  // A missing result means that ESLint did not lint the path. That would prove nothing.
  expect(result, `ESLint did not lint ${filePath}`).toBeDefined();
  return result?.messages ?? [];
}

describe('libraryRules scope', () => {
  it.each(['apps/iam-console/app/x.tsx', 'packages/paigasus-ui/src/components/x.tsx', 'packages/paigasus-ui/tests/data-table/x.test.tsx', 'apps/iam-console/tests/unit/x.test.tsx'])(
    'refuses the import in %s',
    async (filePath) => {
      const messages = await lint(filePath);
      expect(messages.map((m) => m.ruleId)).toEqual(['paigasus/no-table-library-import']);
    },
  );

  it('allows the import in the table layer', async () => {
    expect(await lint('packages/paigasus-ui/src/data-table/features.ts')).toEqual([]);
  });
});
