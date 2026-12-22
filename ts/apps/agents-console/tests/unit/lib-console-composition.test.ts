// SPDX-License-Identifier: Apache-2.0
//
// The ONE createConsoleRuntime() call of lib/console.ts, read as TEXT. Its accessors are React cache()
// wrappers, a pass-through outside a server render. So no unit or integration test can see a second
// call, or a call that is not at module scope. The test also asserts that the call passes a fresh
// arrow and not the imported `authRuntime` binding, which can be uninitialized in the import cycle of
// lib/auth.ts and lib/console.ts (SMA-511).
import { readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const source = readFileSync(new URL('../../lib/console.ts', import.meta.url), 'utf8');

// Without the comment lines. A comment of lib/console.ts names the call and the arrow, and a match in a
// comment would hide a change of the code.
const codeOnly = source
  .split('\n')
  .filter((line) => !line.trim().startsWith('//'))
  .join('\n');

describe('lib/console.ts composes the runtime exactly once, correctly', () => {
  it('calls createConsoleRuntime exactly once', () => {
    expect(codeOnly.match(/createConsoleRuntime\s*\(/g) ?? []).toHaveLength(1);
  });

  it('calls it at module scope, not inside a function', () => {
    expect(codeOnly).toMatch(/^export const \{[^}]*\} = createConsoleRuntime\(/m);
  });

  it('exports exactly the accessors that the app uses', () => {
    const names = /^export const \{([^}]*)\} = createConsoleRuntime\(/m.exec(codeOnly)?.[1] ?? '';
    expect(
      names
        .split(',')
        .map((name) => name.trim())
        .sort(),
    ).toEqual(['currentPrincipal', 'currentSession', 'discovery', 'iamClientsForAction', 'iamClientsForToken', 'mayI', 'myScopes', 'optionalSession']);
  });

  it('passes the auth runtime as a fresh arrow, not the imported binding', () => {
    expect(codeOnly).toMatch(/authRuntime:\s*\(\)\s*=>\s*authRuntime\(\)/);
  });

  // SMA-799: a new file of lib/ or app/ must not make a second runtime, because its accessors would be a
  // second memoization identity. Only lib/console.ts holds the call.
  it('has no other createConsoleRuntime call in lib/ or app/', () => {
    const root = fileURLToPath(new URL('../..', import.meta.url));
    const files = (dir: string): string[] =>
      readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
        if (entry.name === 'node_modules' || entry.name === '.next') return [];
        const full = path.join(dir, entry.name);
        return entry.isDirectory() ? files(full) : /\.tsx?$/.test(entry.name) ? [full] : [];
      });
    const callers = [...files(path.join(root, 'lib')), ...files(path.join(root, 'app'))]
      .filter((file) =>
        /createConsoleRuntime\s*\(/.test(
          readFileSync(file, 'utf8')
            .split('\n')
            .filter((line) => !line.trim().startsWith('//'))
            .join('\n'),
        ),
      )
      .map((file) => path.relative(root, file));
    expect(callers).toEqual(['lib/console.ts']);
  });
});
