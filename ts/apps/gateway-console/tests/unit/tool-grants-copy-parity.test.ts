// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel has two copies of `copy.ts` and `revalidation.ts`: one in iam-console and one
// in this app. The code of each pair must be the same. Only comments may differ. The panel files
// are not compared, because their props and imports differ on purpose.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const here = path.dirname(fileURLToPath(import.meta.url));
const appRoot = path.resolve(here, '../..');
const iamRoot = path.resolve(appRoot, '../iam-console');

const PAIRS = [
  ['copy.ts', 'app/(console)/orgs/_tools/copy.ts', 'app/(console)/tool-grants/copy.ts'],
  ['revalidation.ts', 'app/(console)/orgs/_tools/revalidation.ts', 'app/(console)/tool-grants/revalidation.ts'],
] as const;

/** The code of a file with no comments and no layout. */
function codeOf(source: string): string {
  return ts.transpileModule(source, {
    compilerOptions: {
      target: ts.ScriptTarget.ESNext,
      module: ts.ModuleKind.ESNext,
      removeComments: true,
    },
  }).outputText;
}

describe('the Tools panel copies', () => {
  it('ignores a comment and nothing else', () => {
    expect(codeOf('// a\nexport const x = "//y"; /* b */')).toBe(codeOf('export const x = "//y";'));
    expect(codeOf('export const x = "a";')).not.toBe(codeOf('export const x = "b";'));
  });

  for (const [name, iamPath, gatewayPath] of PAIRS) {
    it(`${name} has the same code in iam-console and gateway-console`, () => {
      const iam = readFileSync(path.join(iamRoot, iamPath), 'utf8');
      const gateway = readFileSync(path.join(appRoot, gatewayPath), 'utf8');
      expect(codeOf(gateway), `${name}: the gateway-console copy differs from iam-console`).toBe(codeOf(iam));
    });
  }
});
