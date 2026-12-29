// SPDX-License-Identifier: Apache-2.0
//
// Structure of app/(approval)/ (SMA-795, plan D3). The approval path holds the token, so nothing
// here may call the IAM runtime (callIam logs the path), read the request path, or log. SMA-799
// moved the approval view out of this directory into two packages. The same ban reads the moved
// files too, and each file that they reach through relative imports, so a move cannot hide a call.
// A negative control proves each check can fail on an
// inline source string.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const GROUP_DIR = fileURLToPath(new URL('../../app/(approval)', import.meta.url));
// The files that left this directory (SMA-799). The list is exact, so a new shared file must be named
// here before it escapes the ban.
const UI_SRC_DIR = fileURLToPath(new URL('../../../../packages/paigasus-ui/src', import.meta.url));
const MOVED_UI_DIR = path.join(UI_SRC_DIR, 'approval');
const CORE_SRC_DIR = fileURLToPath(new URL('../../../../packages/paigasus-console-core/src', import.meta.url));
const MOVED_CORE_FILE = path.join(CORE_SRC_DIR, 'approval-view.ts');
const BANNED = ['callIam', 'requestPath', 'iamClients', 'myScopes', 'discovery', 'mayI', 'logger', 'requestCorrelationId'] as const;

function sourceFiles(dir: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) found.push(...sourceFiles(full));
    else if (/\.tsx?$/.test(entry.name)) found.push(full);
  }
  return found.sort();
}

/**
 * The given files and each file that they reach through relative imports. A new import is thus in the
 * scan too. It throws on a relative import that it cannot resolve or that leaves the package source.
 */
function withRelativeImports(files: readonly string[], packageSrc: string): string[] {
  const found = new Set(files);
  // A Set iterator also visits the entries that the loop adds.
  for (const file of found) {
    for (const { fileName: spec } of ts.preProcessFile(readFileSync(file, 'utf8'), true, true).importedFiles) {
      if (!spec.startsWith('.')) continue;
      const base = path.resolve(path.dirname(file), spec);
      const target = [base, `${base}.ts`, `${base}.tsx`, path.join(base, 'index.ts'), path.join(base, 'index.tsx')].find((c) => /\.tsx?$/.test(c) && existsSync(c));
      if (target === undefined || !target.startsWith(packageSrc + path.sep)) throw new Error(`${file}: cannot scan the import ${spec}`);
      found.add(target);
    }
  }
  return [...found].sort();
}

// The moved files and their relative imports, each in its own package.
function movedFiles(): string[] {
  return [...withRelativeImports(sourceFiles(MOVED_UI_DIR), UI_SRC_DIR), ...withRelativeImports([MOVED_CORE_FILE], CORE_SRC_DIR)];
}

function violationsOf(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const out: string[] = [];
  const visit = (node: ts.Node): void => {
    if (ts.isIdentifier(node) && (BANNED as readonly string[]).includes(node.text)) out.push(`${file}: names ${node.text}`);
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && ts.isIdentifier(node.expression.expression) && node.expression.expression.text === 'console') {
      out.push(`${file}: calls console.${node.expression.name.text}`);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return out;
}

// A page or layout that does not await connection() is prerendered at build time, when the runtime
// config does not exist. Only a call counts: an import alone does not.
function callsConnection(text: string): boolean {
  const source = ts.createSourceFile('x.tsx', text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  let found = false;
  const visit = (node: ts.Node): void => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'connection') found = true;
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

// The gateway wrapper is a client component: the shared form takes a function that a server page
// cannot pass. Without the directive the wrapper becomes a server component and the build breaks, or
// the form loses its state. The directive is the first statement, after the leading comment lines.
const WRAPPER = path.join(GROUP_DIR, 'approvals/[token]/decision-form.tsx');

function startsWithUseClient(text: string): boolean {
  const source = ts.createSourceFile('x.tsx', text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const first = source.statements[0];
  return first !== undefined && ts.isExpressionStatement(first) && ts.isStringLiteral(first.expression) && first.expression.text === 'use client';
}

describe('app/(approval) structure', () => {
  it('the wrapper decision-form.tsx starts with the directive use client', () => {
    expect(startsWithUseClient(readFileSync(WRAPPER, 'utf8'))).toBe(true);
  });

  it('the directive check fails on a source without it, or with it after an import', () => {
    expect(startsWithUseClient(`// SPDX\nimport { a } from 'a';\nexport const x = a;`)).toBe(false);
    expect(startsWithUseClient(`import { a } from 'a';\n'use client';\nexport const x = a;`)).toBe(false);
    expect(startsWithUseClient(`// SPDX\n'use client';\n\nexport const x = 1;`)).toBe(true);
  });

  it.each(['layout.tsx', 'approvals/[token]/page.tsx'])('%s calls connection()', (file) => {
    expect(callsConnection(readFileSync(path.join(GROUP_DIR, file), 'utf8'))).toBe(true);
  });

  it('the connection() check fails on a source with no call, or with an import only', () => {
    expect(callsConnection(`import { connection } from 'next/server';\nexport default async function P() { return null; }`)).toBe(false);
    expect(callsConnection(`export default async function P() { await connection(); return null; }`)).toBe(true);
  });

  it('has source files to check', () => {
    expect(sourceFiles(GROUP_DIR).length).toBeGreaterThanOrEqual(5);
  });

  it('has the moved files to check: three in @paigasus/ui and one in @paigasus/console-core', () => {
    expect(sourceFiles(MOVED_UI_DIR).map((file) => path.basename(file))).toEqual(['approval-details.tsx', 'decision-form.tsx', 'state.ts']);
    expect(readFileSync(MOVED_CORE_FILE, 'utf8').length).toBeGreaterThan(0);
  });

  it('scans the files that the moved files import', () => {
    const scanned = movedFiles().map((file) => path.relative(UI_SRC_DIR, file));
    expect(scanned).toEqual(expect.arrayContaining(['components/button.tsx', 'components/date-time.tsx', 'lib/date-time.ts', 'lib/cn.ts']));
  });

  it('the moved files and their imports name no IAM runtime identifier and call no console method', () => {
    const violations = movedFiles().flatMap((file) => violationsOf(path.basename(file), readFileSync(file, 'utf8')));
    expect(violations).toEqual([]);
  });

  it('names no IAM runtime identifier and calls no console method', () => {
    const violations = sourceFiles(GROUP_DIR).flatMap((file) => violationsOf(path.relative(GROUP_DIR, file), readFileSync(file, 'utf8')));
    expect(violations).toEqual([]);
  });

  describe('the checker fails on each broken shape (negative controls)', () => {
    it.each(BANNED.map((name) => [name] as const))('flags %s', (name) => {
      expect(violationsOf('x.ts', `import { ${name} } from '../lib/console';\nvoid ${name};`).length).toBeGreaterThan(0);
    });
    it.each(['log', 'warn', 'error', 'info'])('flags console.%s', (method) => {
      expect(violationsOf('x.ts', `console.${method}('x');`)).toEqual([`x.ts: calls console.${method}`]);
    });
    it('accepts a clean source', () => {
      expect(violationsOf('x.ts', `export const a = 1;`)).toEqual([]);
    });
  });
});
