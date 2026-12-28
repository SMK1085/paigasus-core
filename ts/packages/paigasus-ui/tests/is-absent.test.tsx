// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { isAbsent } from '../src/lib/is-absent';

describe('isAbsent', () => {
  it.each([undefined, null, false, true, '', []])('is true for %j', (node) => {
    expect(isAbsent(node)).toBe(true);
  });

  it.each([0, 'x', <span key="a" />, ['x']])('is false for a node that React draws (%#)', (node) => {
    expect(isAbsent(node)).toBe(false);
  });
});
