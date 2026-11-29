// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { prnCanonicalize, prnParse } from '@paigasus/kernel/napi';
import { prnCanonicalCases } from './corpus';

describe('kernel PRN canonical parity (napi)', () => {
  it('corpus is present and non-empty', () => {
    expect(prnCanonicalCases.length).toBeGreaterThan(0);
  });

  it.each(prnCanonicalCases)('prn($input)', ({ input, error_kind, canonical }) => {
    if (error_kind === '') {
      expect(prnParse(input).ok).toBe(true);
      expect(prnCanonicalize(input)).toBe(canonical);
    } else {
      expect(prnParse(input)).toEqual({ ok: false, errorKind: error_kind });
      expect(() => prnCanonicalize(input)).toThrow(error_kind);
    }
  });
});
