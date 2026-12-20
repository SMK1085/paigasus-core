// SPDX-License-Identifier: Apache-2.0
//
// The (console) layout reads the organization cookie on the server (SMA-975), so the first paint
// already shows the remembered organization.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const LAYOUT = fileURLToPath(new URL('../../app/(console)/layout.tsx', import.meta.url));

describe('the (console) layout', () => {
  it('passes the organization cookie of the request to OrgSwitcherShell', () => {
    const source = readFileSync(LAYOUT, 'utf8').replace(/^\s*\/\/.*$/gm, '');
    expect(source).toMatch(/rememberedOrg=\{parseOrgCookie\(\(await cookies\(\)\)\.get\(ORG_COOKIE\)\?\.value\)\}/);
  });
});
