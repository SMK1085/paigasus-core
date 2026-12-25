// SPDX-License-Identifier: Apache-2.0
//
// Structure of src/approval/ (SMA-799). The approval view runs in a page whose path holds a token,
// so nothing here may call the IAM runtime, read the request path, log, or import next, the SDK or
// server-only. The gateway console reads these files with the same ban. A negative control proves
// each check can fail on an inline source string.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const APPROVAL_DIR = join(process.cwd(), 'src', 'approval');
const BANNED = ['callIam', 'requestPath', 'iamClients', 'myScopes', 'discovery', 'mayI', 'logger', 'requestCorrelationId'] as const;

function sourceFiles(dir: string): string[] {
  return readdirSync(dir)
    .filter((name) => /\.tsx?$/.test(name))
    .sort()
    .map((name) => join(dir, name));
}

function bannedModule(spec: string): boolean {
  return spec === 'next' || spec.startsWith('next/') || spec === 'server-only' || spec === '@paigasus/sdk' || spec.startsWith('@paigasus/sdk/') || spec.startsWith('@paigasus/console-core');
}

function violationsOf(file: string, text: string): string[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const out: string[] = [];
  const visit = (node: ts.Node): void => {
    if (ts.isIdentifier(node) && (BANNED as readonly string[]).includes(node.text)) out.push(`${file}: names ${node.text}`);
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && ts.isIdentifier(node.expression.expression) && node.expression.expression.text === 'console') {
      out.push(`${file}: calls console.${node.expression.name.text}`);
    }
    if ((ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) && node.moduleSpecifier !== undefined && bannedModule((node.moduleSpecifier as ts.StringLiteral).text)) {
      out.push(`${file}: imports ${(node.moduleSpecifier as ts.StringLiteral).text}`);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return out;
}

/**
 * True when the file has a 'use client' directive. A directive is a string statement in the directive
 * prologue: the run of string statements at the top of the file. A string later in the file is no directive.
 */
function isClientModule(text: string): boolean {
  const source = ts.createSourceFile('x.tsx', text, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  for (const statement of source.statements) {
    if (!ts.isExpressionStatement(statement) || !ts.isStringLiteral(statement.expression)) return false;
    if (statement.expression.text === 'use client') return true;
  }
  return false;
}

describe('src/approval structure', () => {
  it('has exactly the three shared files', () => {
    expect(sourceFiles(APPROVAL_DIR).map((f) => f.slice(APPROVAL_DIR.length + 1))).toEqual(['approval-details.tsx', 'decision-form.tsx', 'state.ts']);
  });

  it('names no IAM runtime identifier, calls no console method and imports no next, SDK or server-only', () => {
    const violations = sourceFiles(APPROVAL_DIR).flatMap((file) => violationsOf(file.slice(APPROVAL_DIR.length + 1), readFileSync(file, 'utf8')));
    expect(violations).toEqual([]);
  });

  it("only decision-form.tsx is a 'use client' module, so a server component can use the rest", () => {
    const clients = sourceFiles(APPROVAL_DIR)
      .filter((file) => isClientModule(readFileSync(file, 'utf8')))
      .map((file) => file.slice(APPROVAL_DIR.length + 1));
    expect(clients).toEqual(['decision-form.tsx']);
  });

  it("the package index has no 'use client' directive", () => {
    expect(isClientModule(readFileSync(join(process.cwd(), 'src', 'index.ts'), 'utf8'))).toBe(false);
  });

  describe('the checker fails on each broken shape (negative controls)', () => {
    it.each(BANNED.map((name) => [name] as const))('flags %s', (name) => {
      expect(violationsOf('x.ts', `import { ${name} } from '../lib/console';\nvoid ${name};`).length).toBeGreaterThan(0);
    });
    it.each(['log', 'warn', 'error', 'info'])('flags console.%s', (method) => {
      expect(violationsOf('x.ts', `console.${method}('x');`)).toEqual([`x.ts: calls console.${method}`]);
    });
    it.each(['next/link', 'next', 'server-only', '@paigasus/sdk/agents', '@paigasus/console-core'])('flags an import of %s', (spec) => {
      expect(violationsOf('x.ts', `import x from '${spec}';\nvoid x;`)).toEqual([`x.ts: imports ${spec}`]);
    });
    it('accepts a clean source', () => {
      expect(violationsOf('x.ts', `export const a = 1;`)).toEqual([]);
    });
    it('sees a use-client directive and the lack of one', () => {
      expect(isClientModule("'use client';\nexport const a = 1;")).toBe(true);
      expect(isClientModule('export const a = 1;')).toBe(false);
    });
    it('counts a directive after another directive, and never one after code', () => {
      expect(isClientModule("'use strict';\n'use client';\nexport const a = 1;")).toBe(true);
      expect(isClientModule("export const a = 1;\n'use client';")).toBe(false);
      expect(isClientModule("import { b } from 'b';\n'use client';\nexport const a = b;")).toBe(false);
    });
  });
});
