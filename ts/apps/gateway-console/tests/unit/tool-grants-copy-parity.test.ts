// SPDX-License-Identifier: Apache-2.0
//
// The Tools panel has two copies of `copy.ts` and `revalidation.ts`: one in iam-console and one
// in this app. The code of each pair, types included, must be the same. Only comments and most
// layout may differ: an object or array on one line and on more lines is a difference here. The
// panel files are not compared, because their props and imports differ on purpose.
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

/** The source of a file with no comments and almost no layout. Types stay: a type is code here. */
function codeOf(source: string): string {
  const file = ts.createSourceFile('copy.ts', source, ts.ScriptTarget.ESNext, false, ts.ScriptKind.TS);
  return ts.createPrinter({ removeComments: true }).printFile(file);
}

describe('the Tools panel copies', () => {
  it('ignores a comment and layout, and nothing else', () => {
    expect(codeOf('// a\nexport const x = "//y"; /* b */')).toBe(codeOf('export const x   =\n"//y";'));
    expect(codeOf('export const x = "a";')).not.toBe(codeOf('export const x = "b";'));
  });

  it('sees a difference of a type only', () => {
    expect(codeOf('export const x: string = "a";')).not.toBe(codeOf('export const x: number | string = "a";'));
    expect(codeOf('export type T = { a: string };')).not.toBe(codeOf('export type T = { a: number };'));
    expect(codeOf('export function f(a: string): void {}')).not.toBe(codeOf('export function f(a: string): string {}'));
  });

  for (const [name, iamPath, gatewayPath] of PAIRS) {
    it(`${name} has the same code in iam-console and gateway-console`, () => {
      const iam = readFileSync(path.join(iamRoot, iamPath), 'utf8');
      const gateway = readFileSync(path.join(appRoot, gatewayPath), 'utf8');
      expect(codeOf(gateway), `${name}: the gateway-console copy differs from iam-console`).toBe(codeOf(iam));
    });
  }
});
