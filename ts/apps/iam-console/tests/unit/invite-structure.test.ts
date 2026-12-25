// SPDX-License-Identifier: Apache-2.0
//
// The accept page holds a secret in its URL path (SMA-974 spec § 9.3, § 10). No code under app/(invite)/ may
// write the path, the request correlation or anything else to a log. So no file there names `requestPath`,
// `logger` or `requestCorrelationId`, and no file calls `console.*`. The check reads identifiers, not text, so
// a comment that names them is not a violation. The page and the layout call connection(): the route is
// rendered per request and is never prerendered into a cache. The negative controls at the bottom prove that
// the checker can fail.
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';

const INVITE_DIR = fileURLToPath(new URL('../../app/(invite)', import.meta.url));

const BANNED_IDENTIFIERS = ['requestPath', 'logger', 'requestCorrelationId'] as const;

/** The files that must call connection(): the group layout and the page. */
const MUST_CALL_CONNECTION = ['layout.tsx', 'invite/[token]/page.tsx'];

function sourceFiles(dir: string, prefix = ''): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`;
    if (entry.isDirectory()) found.push(...sourceFiles(path.join(dir, entry.name), relative));
    else if (/\.(ts|tsx)$/.test(entry.name)) found.push(relative);
  }
  return found.sort();
}

function parse(file: string, text: string): ts.SourceFile {
  return ts.createSourceFile(file, text, ts.ScriptTarget.ES2022, true, file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
}

function violationsOf(file: string, text: string): string[] {
  const source = parse(file, text);
  const violations: string[] = [];
  const visit = (node: ts.Node): void => {
    if (ts.isIdentifier(node) && (BANNED_IDENTIFIERS as readonly string[]).includes(node.text)) violations.push(`${file}: names ${node.text}`);
    if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'console') violations.push(`${file}: calls console.${node.name.text}`);
    ts.forEachChild(node, visit);
  };
  visit(source);
  return violations;
}

function callsConnection(file: string, text: string): boolean {
  let found = false;
  const visit = (node: ts.Node): void => {
    if (found) return;
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'connection') {
      found = true;
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(parse(file, text));
  return found;
}

describe('the accept page writes nothing to a log (SMA-974 spec § 10)', () => {
  const files = sourceFiles(INVITE_DIR);

  it('finds the files of the route group', () => {
    expect(files).toEqual(expect.arrayContaining(['layout.tsx', 'invite/[token]/page.tsx', 'invite/[token]/actions.ts', 'invite/[token]/load.ts', 'invite/[token]/commands.ts']));
  });

  it('no file names requestPath, logger or requestCorrelationId, and no file calls console.*', () => {
    expect(files.flatMap((file) => violationsOf(file, readFileSync(path.join(INVITE_DIR, file), 'utf8')))).toEqual([]);
  });

  it('the page and the layout call connection()', () => {
    for (const file of MUST_CALL_CONNECTION) expect(callsConnection(file, readFileSync(path.join(INVITE_DIR, file), 'utf8')), file).toBe(true);
  });

  describe('the checker fails on each broken shape (negative controls)', () => {
    it.each([
      ['a request path read', "import { requestPath } from '@paigasus/console-core';\nexport async function f() { return requestPath(); }", 'names requestPath'],
      ['a log line', "import { logger } from '@paigasus/console-core';\nexport function f() { logger.appEvent('x', {}); }", 'names logger'],
      ['a correlation read', "import { requestCorrelationId } from '@paigasus/console-core';\nexport const f = () => requestCorrelationId();", 'names requestCorrelationId'],
      ['a console call', 'export function f(token: string) { console.log(token); }', 'calls console.log'],
    ])('%s', (_label, source, message) => {
      expect(violationsOf('probe.tsx', source).join('\n')).toContain(message);
    });

    it('accepts a comment that names the logger', () => {
      expect(violationsOf('probe.ts', '// The logger never sees the token.\nexport const f = 1;')).toEqual([]);
    });

    it('sees a missing connection() call', () => {
      expect(callsConnection('probe.tsx', 'export default async function Page() { return null; }')).toBe(false);
      expect(callsConnection('probe.tsx', "import { connection } from 'next/server';\nexport default async function Page() { await connection(); return null; }")).toBe(true);
    });
  });
});
