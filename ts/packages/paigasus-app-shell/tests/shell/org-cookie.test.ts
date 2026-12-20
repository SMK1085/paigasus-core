// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { ORG_COOKIE, parseOrgCookie, serializeOrgCookie } from '../../src/shell/org-cookie';

const A = '0190f5b4-0000-7000-8000-00000000000a';

describe('the organization cookie (SMA-975)', () => {
  it('has the __Host- name, so no other host can set it', () => {
    expect(ORG_COOKIE).toBe('__Host-pgs_org');
  });

  it.each([
    ['a lower-case UUID', A, A],
    ['an upper-case UUID', A.toUpperCase(), A],
    ['no cookie', undefined, null],
    ['an empty value', '', null],
    ['a value that is not a UUID', 'x; Path=/', null],
    ['a UUID with more text after it', `${A}/../x`, null],
    ['a UUID with a line end after it', `${A}\n`, null],
  ])('parses %s', (_name, value, expected) => {
    expect(parseOrgCookie(value)).toBe(expected);
  });

  it('serializes every attribute that a __Host- cookie needs', () => {
    expect(serializeOrgCookie(A)).toBe(`__Host-pgs_org=${A}; Path=/; Secure; SameSite=Lax; Max-Age=31536000`);
  });
});
