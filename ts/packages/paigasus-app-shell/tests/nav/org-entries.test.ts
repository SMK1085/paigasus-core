// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { withOrganization } from '../../src/nav/org-entries';
import type { NavEntry } from '../../src/nav/rows';
import type { NavEntryState } from '../../src/nav/state';
import { ZoneLinkError } from '../../src/zone/errors';

const AVAILABLE: NavEntryState = { state: 'available' };
const ORG = '0b9f4e2a-1c3d-4e5f-8a7b-9c0d1e2f3a4b';
const HOME: NavEntry = { zone: 'gateway', href: '/gateway/overview', label: 'Home', state: AVAILABLE };
const MODELS: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '/models', label: 'Models', state: AVAILABLE, group: 'Organization' };
const ORG_HOME: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '', label: 'Overview', state: AVAILABLE, group: 'Organization' };

describe('withOrganization (SMA-1094)', () => {
  it('completes the path of an organization entry', () => {
    const nav = withOrganization([HOME, ORG_HOME, MODELS], ORG);
    expect(nav.entries.map((e) => e.href)).toEqual(['/gateway/overview', `/gateway/orgs/${ORG}`, `/gateway/orgs/${ORG}/models`]);
    expect(nav.noteGroups).toEqual([]);
  });

  it('keeps the id as written', () => {
    expect(withOrganization([MODELS], ORG.toUpperCase()).entries[0]?.href).toBe(`/gateway/orgs/${ORG.toUpperCase()}/models`);
  });

  it.each([null, undefined, '', 'not-a-uuid', '../x', `${ORG}/x`])('removes organization entries for %j', (orgId) => {
    const nav = withOrganization([HOME, ORG_HOME, MODELS], orgId);
    expect(nav.entries).toEqual([HOME]);
    expect(nav.noteGroups).toEqual(['Organization']);
  });

  it('throws for a suffix without a leading slash, and withholds the href', () => {
    const bad = () => withOrganization([{ ...MODELS, orgSuffix: 'models' }], ORG);
    expect(bad).toThrow(ZoneLinkError);
    expect(bad).not.toThrow('/gateway/orgs');
  });
});
