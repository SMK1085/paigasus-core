// SPDX-License-Identifier: Apache-2.0
//
// The ONE createConsoleRuntime() call of lib/console.ts, read as TEXT. Its accessors are React cache()
// wrappers, a pass-through outside a server render. So no unit or integration test can see a second
// call, or a call that is not at module scope. The test also asserts that the call passes a fresh
// arrow and not the imported `authRuntime` binding, which can be uninitialized in the import cycle of
// lib/auth.ts and lib/console.ts (SMA-511).
import { readFileSync } from 'node:fs';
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
    ).toEqual(['currentSession', 'discovery', 'iamClientsForToken', 'myScopes']);
  });

  it('passes the auth runtime as a fresh arrow, not the imported binding', () => {
    expect(codeOnly).toMatch(/authRuntime:\s*\(\)\s*=>\s*authRuntime\(\)/);
  });
});
