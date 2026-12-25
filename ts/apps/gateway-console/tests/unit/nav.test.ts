// SPDX-License-Identifier: Apache-2.0
//
// buildNavEntries (spec § 10.2): every zone-map and service-state combination for the gateway's
// two entries — Overview (always present, self zone) and IAM (present only when the zone map
// names an `iam` zone). Every entry's state went through navStateOf().
import { describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';

const navStateOf = vi.hoisted(() => vi.fn());
vi.mock('@paigasus/app-shell', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/app-shell')>();
  navStateOf.mockImplementation(actual.navStateOf);
  return { ...actual, navStateOf };
});

const { GATEWAY_BASE_PATH, buildConsoleEntries, buildNavEntries, iamManageHref } = await import('../../lib/nav');

const ZONES = { iam: '/iam', gateway: '/gateway' };

const available = (service: string, capabilities: string[] = []): ServiceState => ({ state: 'available', service, descriptor: { service, version: '1.0.0', capabilities }, capabilities });
const degraded = (service: string): ServiceState => ({ state: 'degraded', service, reason: 'timeout', descriptor: null, capabilities: [] });
const absent = (service: string): ServiceState => ({ state: 'absent', service });

const byLabel = (entries: ReturnType<typeof buildNavEntries>) => Object.fromEntries(entries.map((entry) => [entry.label, entry]));

describe('buildNavEntries', () => {
  it('is /gateway', () => {
    expect(GATEWAY_BASE_PATH).toBe('/gateway');
  });

  it.each([
    ['available', available('gateway')],
    ['degraded', degraded('gateway')],
    ['absent', absent('gateway')],
  ])("always lists Overview, tracking the gateway's own %s state", (_label, gateway) => {
    const entries = buildNavEntries({ gateway });
    const overview = byLabel(entries)['Overview'];
    expect(overview).toBeDefined();
    expect(overview?.state).toEqual(navStateOf(gateway));
  });

  it("Overview's href is /gateway/overview, and the nav holds no other console (SMA-783)", () => {
    const entries = buildNavEntries({ gateway: available('gateway') });
    expect(entries.map((e) => [e.label, e.zone, e.href])).toEqual([['Overview', 'gateway', '/gateway/overview']]);
  });

  it('takes EVERY entry’s state from navStateOf()', () => {
    navStateOf.mockClear();
    const entries = buildNavEntries({ gateway: available('gateway') });
    expect(navStateOf).toHaveBeenCalledTimes(entries.length);
    expect(navStateOf.mock.results.map((r) => r.value as unknown)).toEqual(entries.map((e) => e.state));
  });
});

describe('buildConsoleEntries (SMA-783)', () => {
  it('gives each entry the path that takes an organization id, under its own base path (SMA-975)', () => {
    const entries = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: available('agents'), zones: { iam: '/identity', gateway: '/gateway', agents: '/workers' } });
    expect(entries.map((entry) => entry.orgsPath)).toEqual(['/identity/orgs', '/gateway/orgs', '/workers/orgs']);
  });

  it("lists AI Gateway at /gateway/overview whatever zones['gateway'] says", () => {
    const entries = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: { gateway: '/somewhere-else' } });
    expect(byLabel(entries)['AI Gateway']?.href).toBe('/gateway/overview');
  });

  it('includes the IAM entry when the zone map has an iam key', () => {
    const entries = byLabel(buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: ZONES }));
    expect(entries['IAM']).toBeDefined();
  });

  it('omits the IAM entry when the zone map has no iam key, even when the IAM service is available', () => {
    const entries = byLabel(buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: {} }));
    expect(entries['IAM']).toBeUndefined();
  });

  it("the IAM entry's href is `${zones['iam']}/orgs`, honouring a non-default mount prefix", () => {
    const entries = byLabel(buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: { iam: '/identity' } }));
    expect(entries['IAM']?.href).toBe('/identity/orgs');
  });

  it.each([
    ['available', available('iam')],
    ['degraded', degraded('iam')],
    ['absent', absent('iam')],
  ])("gives the IAM entry the IAM service's own %s state", (_label, iam) => {
    const entries = byLabel(buildConsoleEntries({ iam, gateway: available('gateway'), agents: absent('agents'), zones: ZONES }));
    expect(entries['IAM']?.state).toEqual(navStateOf(iam));
  });

  it('adds Agents last, linked to the overview of the agents zone, when the zone map has it', () => {
    const entries = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: available('agents', ['agents.registry']), zones: { ...ZONES, agents: '/agents' } });
    expect(entries.map((e) => [e.label, e.zone, e.href, e.state.state])).toEqual([
      ['IAM', 'iam', '/iam/orgs', 'available'],
      ['AI Gateway', 'gateway', '/gateway/overview', 'available'],
      ['Agents', 'agents', '/agents/overview', 'available'],
    ]);
  });

  it('gives the Agents entry the state of the agent host: absent, or degraded with a reason', () => {
    const zones = { ...ZONES, agents: '/agents' };
    expect(byLabel(buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones }))['Agents']?.state).toEqual({ state: 'absent' });
    expect(byLabel(buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: degraded('agents'), zones }))['Agents']?.state).toEqual({
      state: 'degraded',
      service: 'agents',
      reason: 'timeout',
    });
  });

  it('gives the same entries, in the same order, as before when the zone map has no agents zone', () => {
    const without = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: available('agents'), zones: ZONES });
    expect(without).toEqual([
      { zone: 'iam', href: '/iam/orgs', label: 'IAM', state: { state: 'available' }, orgsPath: '/iam/orgs' },
      { zone: 'gateway', href: '/gateway/overview', label: 'AI Gateway', state: { state: 'available' }, orgsPath: '/gateway/orgs' },
    ]);
  });

  it('orders IAM first, AI Gateway second, the same order as the IAM zone', () => {
    const entries = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: ZONES });
    expect(entries.map((e) => e.label)).toEqual(['IAM', 'AI Gateway']);
  });

  it('takes EVERY console entry’s state from navStateOf()', () => {
    navStateOf.mockClear();
    const entries = buildConsoleEntries({ iam: available('iam'), gateway: available('gateway'), agents: absent('agents'), zones: ZONES });
    expect(navStateOf).toHaveBeenCalledTimes(entries.length);
    expect(navStateOf.mock.results.map((r) => r.value as unknown)).toEqual(entries.map((e) => e.state));
  });
});

describe('iamManageHref (SMA-636 spec § 4.4)', () => {
  const ORG = '0190a100-0000-7000-8000-00000000000a';
  const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
  const PROJECT = '0190a1c3-0000-7000-8000-0000000000a1';

  it('points an organization at the IAM zone, honouring a non-default mount prefix', () => {
    expect(iamManageHref(ZONES, { kind: 'organization', orgId: ORG })).toBe(`/iam/orgs/${ORG}`);
    expect(iamManageHref({ iam: '/identity' }, { kind: 'organization', orgId: ORG })).toBe(`/identity/orgs/${ORG}`);
  });

  it('points a project at its team route in the IAM zone', () => {
    expect(iamManageHref(ZONES, { kind: 'project', orgId: ORG, teamId: TEAM, projectId: PROJECT })).toBe(`/iam/orgs/${ORG}/teams/${TEAM}/projects/${PROJECT}`);
  });

  it('points a team at its route in the IAM zone', () => {
    expect(iamManageHref(ZONES, { kind: 'team', orgId: ORG, teamId: TEAM })).toBe(`/iam/orgs/${ORG}/teams/${TEAM}`);
    expect(iamManageHref({ gateway: '/gateway' }, { kind: 'team', orgId: ORG, teamId: TEAM })).toBeNull();
  });

  it('is null with no IAM zone in the map, and for a project whose team is not known', () => {
    expect(iamManageHref({ gateway: '/gateway' }, { kind: 'organization', orgId: ORG })).toBeNull();
    expect(iamManageHref(ZONES, { kind: 'project', orgId: ORG, teamId: null, projectId: PROJECT })).toBeNull();
  });
});
