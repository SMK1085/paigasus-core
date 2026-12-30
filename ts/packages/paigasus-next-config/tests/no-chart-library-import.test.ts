// SPDX-License-Identifier: Apache-2.0
//
// SMA-1123, ADR-0037 — `paigasus/no-chart-library-import`. Only ts/packages/paigasus-ui/src/charts/
// may import the chart library. A console uses a wrapper of @paigasus/ui. This file proves that the
// rule reports each import form, and that `libraryRules` applies it to all other paths.
import { fileURLToPath } from 'node:url';
import { ESLint, RuleTester, type Linter } from 'eslint';
import tseslint from 'typescript-eslint';
import { describe, expect, it } from 'vitest';
import { libraryRules, noChartLibraryImport } from '../src/eslint.mjs';

// RuleTester looks for global describe/it. This package's vitest config does not set
// `globals: true`, so give it vitest's functions explicitly.
RuleTester.describe = describe;
RuleTester.it = it;

// The TypeScript parser, because `import type` and `import()` types are TypeScript-only syntax.
const ruleTester = new RuleTester({ languageOptions: { parser: tseslint.parser } });

const FILE = 'apps/gateway-console/app/probe.ts';
const valid = (code: string) => ({ code, filename: FILE });
const invalid = (code: string) => ({ code, filename: FILE, errors: [{ messageId: 'chartLibrary' }] });

ruleTester.run('paigasus/no-chart-library-import', noChartLibraryImport, {
  valid: [
    "import { StackedBarChart } from '@paigasus/ui/charts';",
    "import { x } from '@tanstack/charts-extra';",
    "import { useQuery } from '@tanstack/react-query';",
    'declare const name: string;\nconst m = import(name);',
  ].map(valid),
  invalid: [
    "import { barY } from '@tanstack/charts';",
    "import '@tanstack/charts';",
    "import type { ChartDefinition } from '@tanstack/charts';",
    "import { Chart } from '@tanstack/charts/react';",
    "export { barY } from '@tanstack/charts';",
    "export * from '@tanstack/charts/polar';",
    "const m = import('@tanstack/charts');",
    'const m = import(`@tanstack/charts`);',
    "type C = import('@tanstack/charts').ChartDefinition;",
    "import { Chart } from '@tanstack/react-charts';",
  ].map(invalid),
});

/** ESLint's default parser cannot parse TypeScript; attach the TypeScript parser, no typed rules. */
const TS_PARSER_CONFIG: Linter.Config = { languageOptions: { parser: tseslint.parser } };

/** The ts workspace root — `files` globs in the preset are relative to it. */
const TS_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

const PROBE = "import { barY } from '@tanstack/charts';\nexport const b = barY;\n";

async function ruleMessagesFor(filePath: string): Promise<string[]> {
  const eslint = new ESLint({ cwd: TS_ROOT, overrideConfigFile: true, overrideConfig: [TS_PARSER_CONFIG, ...libraryRules] });
  const [result] = await eslint.lintText(PROBE, { filePath, warnIgnored: false });
  return (result?.messages ?? []).filter((m) => m.ruleId === 'paigasus/no-chart-library-import').map((m) => m.message);
}

describe('libraryRules scope', () => {
  it.each([
    'apps/gateway-console/app/page.tsx',
    'apps/iam-console/tests/unit/a.test.ts',
    'packages/paigasus-app-shell/src/a.tsx',
    'packages/paigasus-ui/src/index.ts',
    'packages/paigasus-ui/src/components/a.tsx',
    'packages/paigasus-ui/tests/charts/a.test.tsx',
  ])('refuses the library in %s', async (filePath) => {
    expect(await ruleMessagesFor(filePath)).toHaveLength(1);
  });

  it('allows the library in the chart layer', async () => {
    expect(await ruleMessagesFor('packages/paigasus-ui/src/charts/line.tsx')).toEqual([]);
  });
});
