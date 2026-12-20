// SPDX-License-Identifier: Apache-2.0
//
// The residue assertion of a token-leak spec must name each unread response with `describeUnread`
// (method, origin and path, status, type, error name). A bare `method + url` line has no status and
// can hold a query value. This test pins the call site, because the specs run only in the e2e tier.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const e2eDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../e2e');

describe('the residue assertion of the token-leak specs', () => {
  for (const spec of ['token-leak.spec.ts', 'api-key-token.spec.ts']) {
    it(`${spec} names an unread response with describeUnread`, () => {
      const lines = readFileSync(path.join(e2eDir, spec), 'utf8')
        .split('\n')
        .filter((line) => line.includes('expectsBody && !response.bodyRead') && line.includes('.toEqual([])'));
      expect(lines.length, `${spec} has no residue assertion`).toBeGreaterThan(0);
      for (const line of lines) expect(line).toContain('.map(describeUnread)');
    });
  }
});
