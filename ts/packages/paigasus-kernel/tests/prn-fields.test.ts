// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { prnBuild, prnParse } from '@paigasus/kernel/napi';
import { prnFieldsCases } from './corpus';

describe('kernel PRN fields + build parity (napi)', () => {
  it('corpus is present and non-empty', () => {
    expect(prnFieldsCases.length).toBeGreaterThan(0);
  });

  it.each(prnFieldsCases)('prn-fields($prn)', ({ prn, service, region, org, resource_type, resource_id }) => {
    expect(prnParse(prn)).toEqual({ ok: true, service, region, org, resourceType: resource_type, resourceId: resource_id });
    expect(prnBuild(service, region, org, resource_type, resource_id)).toBe(prn);
  });
});
