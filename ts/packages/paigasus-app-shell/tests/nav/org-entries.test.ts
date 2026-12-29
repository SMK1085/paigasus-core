// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { orgNavRows, withOrganization } from '../../src/nav/org-entries';
import type { NavEntry } from '../../src/nav/rows';
import type { NavEntryState } from '../../src/nav/state';
import { ZoneLinkError } from '../../src/zone/errors';
import { SESSION, ZONES } from '../support/providers';

const AVAILABLE: NavEntryState = { state: 'available' };
const ORG = '0b9f4e2a-1c3d-4e5f-8a7b-9c0d1e2f3a4b';
const HOME: NavEntry = { zone: 'gateway', href: '/gateway/overview', label: 'Home', state: AVAILABLE };
const MODELS: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '/models', label: 'Models', state: AVAILABLE, group: 'Organization' };
const ORG_HOME: NavEntry = { zone: 'gateway', href: '/gateway/orgs', orgSuffix: '', label: 'Overview', state: AVAILABLE, group: 'Organization' };

describe('withOrganization (SMA-1094)', () => {
  it('completes the path of an organization entry', () => {
    const nav = withOrganization([HOME, ORG_HOME, MODELS], ORG);
    expect(nav.entries.map((e) => e.href)).toEqual(['/gateway/overview', `/gateway/orgs/${ORG}`, `/gateway/orgs/${ORG}/models`]);
    expect(nav.selected).toBe(true);
  });

  it('keeps the id as written', () => {
    expect(withOrganization([MODELS], ORG.toUpperCase()).entries[0]?.href).toBe(`/gateway/orgs/${ORG.toUpperCase()}/models`);
  });

  it.each([null, undefined, '', 'not-a-uuid', '../x', `${ORG}/x`])('selects no organization for %j', (orgId) => {
    const nav = withOrganization([HOME, ORG_HOME, MODELS], orgId);
    expect(nav.selected).toBe(false);
    expect(nav.entries).toHaveLength(3);
    // The empty text is in every string, so it is not a useful probe.
    if (typeof orgId === 'string' && orgId !== '') {
      for (const entry of nav.entries) expect(entry.href).not.toContain(orgId);
    }
  });

  it('throws for a suffix without a leading slash, and withholds the href', () => {
    const bad = () => withOrganization([{ ...MODELS, orgSuffix: 'models' }], ORG);
    expect(bad).toThrow(ZoneLinkError);
    expect(bad).not.toThrow('/gateway/orgs');
  });
});

describe('orgNavRows (SMA-1094)', () => {
  const ADMIN = { scopePrn: 'prn:paigasus:iam::org/o1', roleKey: 'org.admin' };
  const ABSENT: NavEntryState = { state: 'absent' };
  const DEGRADED: NavEntryState = { state: 'degraded', service: 'gateway', reason: 'timeout' };
  const run = (entries: readonly NavEntry[], orgId: string | null = null) => orgNavRows('test', entries, orgId, ZONES, SESSION, 'gateway');

  it('keeps the organization rows with an organization', () => {
    const nav = run([HOME, MODELS], ORG);
    expect(nav.rows.map((row) => row.entry.href)).toEqual(['/gateway/overview', `/gateway/orgs/${ORG}/models`]);
    expect(nav.noteGroups).toEqual([]);
  });

  it('drops the organization rows and records their group once with no organization', () => {
    const nav = run([HOME, ORG_HOME, MODELS]);
    expect(nav.rows.map((row) => row.entry)).toEqual([HOME]);
    expect(nav.noteGroups).toEqual(['Organization']);
  });

  it('records no group when every organization entry is absent', () => {
    expect(
      run([
        { ...ORG_HOME, state: ABSENT },
        { ...MODELS, state: ABSENT },
      ]).noteGroups,
    ).toEqual([]);
  });

  it('records no group for an entry that `requires` a grant the session lacks', () => {
    expect(run([{ ...MODELS, requires: ADMIN }]).noteGroups).toEqual([]);
  });

  it('records no group for an entry of an unconfigured zone', () => {
    expect(run([{ ...MODELS, zone: 'billing', href: '/billing/orgs' }]).noteGroups).toEqual([]);
  });

  it('applies the zone rules with no organization', () => {
    expect(() => run([{ ...MODELS, href: '/iam/orgs' }])).toThrow(ZoneLinkError);
    expect(() => run([{ ...MODELS, zone: 'iam', href: '/iam/orgs' }])).toThrow(ZoneLinkError);
  });

  it('records the group of a degraded entry and returns no degraded row', () => {
    const nav = run([{ ...MODELS, state: DEGRADED }]);
    expect(nav.rows).toEqual([]);
    expect(nav.noteGroups).toEqual(['Organization']);
  });
});
