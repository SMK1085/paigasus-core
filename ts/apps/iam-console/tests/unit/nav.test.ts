// SPDX-License-Identifier: Apache-2.0
//
// buildNavEntries (spec § 5.4, § 6.6, § 9.2; SMA-629 spec § 6.1): every IAM state, with and without
// `iam.audit` and `iam.deadletters`, with each mayI question allowed and denied; the gateway absent,
// degraded and available; and every entry's state went through navStateOf().
import { describe, expect, it, vi } from 'vitest';
import type { NavEntry } from '@paigasus/app-shell';
import type { ServiceState } from '@paigasus/discovery/types';

const navStateOf = vi.hoisted(() => vi.fn());
vi.mock('@paigasus/app-shell', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/app-shell')>();
  navStateOf.mockImplementation(actual.navStateOf);
  return { ...actual, navStateOf };
});

const { buildConsoleEntries, buildNavEntries } = await import('../../lib/nav');

const ZONES = { iam: '/iam', gateway: '/gateway' };
const iamUp = (capabilities: string[]): ServiceState => ({ state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities }, capabilities });
const iamDown = (capabilities: string[]): ServiceState => ({ state: 'degraded', service: 'iam', reason: 'timeout', descriptor: { service: 'iam', version: '1', capabilities }, capabilities });
const IAM_DOWN = iamDown(['iam.audit']);
const IAM_ABSENT: ServiceState = { state: 'absent', service: 'iam' };
const GATEWAY_ABSENT: ServiceState = { state: 'absent', service: 'gateway' };
const GATEWAY_DOWN: ServiceState = { state: 'degraded', service: 'gateway', reason: 'network', descriptor: null, capabilities: [] };
const AGENTS_ABSENT: ServiceState = { state: 'absent', service: 'agents' };
const AGENTS_DOWN: ServiceState = { state: 'degraded', service: 'agents', reason: 'network', descriptor: null, capabilities: [] };
const AGENTS_UP: ServiceState = { state: 'available', service: 'agents', descriptor: { service: 'agents', version: '1', capabilities: ['agents.registry'] }, capabilities: ['agents.registry'] };
const GATEWAY_UP: ServiceState = { state: 'available', service: 'gateway', descriptor: { service: 'gateway', version: '1', capabilities: [] }, capabilities: [] };
const DEGRADED: NavEntry['state'] = { state: 'degraded', service: 'iam', reason: 'timeout' };

const byLabel = (entries: ReturnType<typeof buildNavEntries>) => Object.fromEntries(entries.map((entry) => [entry.label, entry]));

describe('buildNavEntries', () => {
  it('lists Organizations, Audit and Dead letters, in that order, with full-path hrefs when everything is available, and no other console', () => {
    const entries = buildNavEntries({ iam: iamUp(['iam.audit', 'iam.deadletters']), auditAllowed: true, deadLettersAllowed: true, usersAllowed: false, accessAllowed: false });
    expect(entries.map((e) => [e.label, e.zone, e.href, e.state.state])).toEqual([
      ['Organizations', 'iam', '/iam/orgs', 'available'],
      ['Audit', 'iam', '/iam/audit', 'available'],
      ['Dead letters', 'iam', '/iam/dead-letters', 'available'],
    ]);
  });

  it('groups Organizations under Directory, and Audit and Dead letters under Administration (SMA-783)', () => {
    const entries = buildNavEntries({ iam: iamUp(['iam.audit', 'iam.deadletters']), auditAllowed: true, deadLettersAllowed: true, usersAllowed: false, accessAllowed: false });
    expect(entries.map((e) => [e.label, e.group])).toEqual([
      ['Organizations', 'Directory'],
      ['Audit', 'Administration'],
      ['Dead letters', 'Administration'],
    ]);
  });

  it('shows Users in Directory only when usersAllowed', () => {
    const on = buildNavEntries({ iam: iamUp([]), auditAllowed: false, deadLettersAllowed: false, usersAllowed: true, accessAllowed: false });
    expect(on.map((e) => [e.label, e.href, e.group])).toEqual([
      ['Organizations', '/iam/orgs', 'Directory'],
      ['Users', '/iam/users', 'Directory'],
    ]);
    const off = buildNavEntries({ iam: iamUp([]), auditAllowed: false, deadLettersAllowed: false, usersAllowed: false, accessAllowed: false });
    expect(off.map((e) => e.label)).toEqual(['Organizations']);
  });

  it('shows Roles and Policies in the group Access, between Directory and Administration', () => {
    const entries = buildNavEntries({ iam: iamUp(['iam.authz.cedar', 'iam.audit']), auditAllowed: true, deadLettersAllowed: false, usersAllowed: true, accessAllowed: true });
    expect(entries.map((e) => [e.label, e.href, e.group])).toEqual([
      ['Organizations', '/iam/orgs', 'Directory'],
      ['Users', '/iam/users', 'Directory'],
      ['Roles', '/iam/roles', 'Access'],
      ['Policies', '/iam/policies', 'Access'],
      ['Audit', '/iam/audit', 'Administration'],
    ]);
  });

  it('omits Roles and Policies when mayI says no, and makes them absent without iam.authz.cedar', () => {
    const input = { auditAllowed: false, deadLettersAllowed: false, usersAllowed: false };
    for (const label of ['Roles', 'Policies']) {
      expect(byLabel(buildNavEntries({ ...input, iam: iamUp(['iam.authz.cedar']), accessAllowed: false }))[label]).toBeUndefined();
      expect(byLabel(buildNavEntries({ ...input, iam: iamUp([]), accessAllowed: true }))[label]?.state).toEqual({ state: 'absent' });
      expect(byLabel(buildNavEntries({ ...input, iam: IAM_DOWN, accessAllowed: true }))[label]?.state).toEqual(DEGRADED);
    }
  });

  it('makes Audit absent when IAM does not report iam.audit', () => {
    const entries = byLabel(buildNavEntries({ iam: iamUp([]), auditAllowed: true, deadLettersAllowed: false, usersAllowed: false, accessAllowed: false }));
    expect(entries['Audit']?.state).toEqual({ state: 'absent' });
    expect(entries['Organizations']?.state).toEqual({ state: 'available' });
  });

  it('omits Audit when mayI says no', () => {
    const entries = byLabel(buildNavEntries({ iam: iamUp(['iam.audit']), auditAllowed: false, deadLettersAllowed: false, usersAllowed: false, accessAllowed: false }));
    expect(entries['Audit']).toBeUndefined();
  });

  it('disables the IAM entries with a reason when IAM is degraded', () => {
    const entries = byLabel(buildNavEntries({ iam: IAM_DOWN, auditAllowed: true, deadLettersAllowed: true, usersAllowed: false, accessAllowed: false }));
    expect(entries['Organizations']?.state).toEqual(DEGRADED);
    expect(entries['Audit']?.state).toEqual(DEGRADED);
    expect(entries['Dead letters']?.state).toEqual(DEGRADED);
  });

  it('makes the IAM entries absent when IAM is absent', () => {
    const entries = byLabel(buildNavEntries({ iam: IAM_ABSENT, auditAllowed: true, deadLettersAllowed: true, usersAllowed: false, accessAllowed: false }));
    expect(entries['Organizations']?.state).toEqual({ state: 'absent' });
    expect(entries['Audit']?.state).toEqual({ state: 'absent' });
    expect(entries['Dead letters']?.state).toEqual({ state: 'absent' });
  });

  it('takes EVERY entry’s state from navStateOf()', () => {
    navStateOf.mockClear();
    const entries = buildNavEntries({ iam: iamUp(['iam.audit', 'iam.deadletters']), auditAllowed: true, deadLettersAllowed: true, usersAllowed: false, accessAllowed: false });
    expect(navStateOf).toHaveBeenCalledTimes(entries.length);
    expect(navStateOf.mock.results.map((r) => r.value as unknown)).toEqual(entries.map((e) => e.state));
  });
});

describe('buildConsoleEntries (SMA-783)', () => {
  it('gives each entry the path that takes an organization id, under its own base path (SMA-975)', () => {
    const entries = buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_UP, zones: { iam: '/iam', gateway: '/ai', agents: '/workers' } });
    expect(entries.map((entry) => entry.orgsPath)).toEqual(['/iam/orgs', '/ai/orgs', '/workers/orgs']);
  });

  it('lists IAM first, then AI Gateway, with full-path hrefs', () => {
    const entries = buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_ABSENT, zones: ZONES });
    expect(entries.map((e) => [e.label, e.zone, e.href, e.state.state])).toEqual([
      ['IAM', 'iam', '/iam/orgs', 'available'],
      ['AI Gateway', 'gateway', '/gateway/', 'available'],
    ]);
  });

  it('adds Agents last, linked to the overview of the agents zone, when the zone map has it', () => {
    const entries = buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_UP, zones: { ...ZONES, agents: '/agents' } });
    expect(entries.map((e) => [e.label, e.zone, e.href, e.state.state])).toEqual([
      ['IAM', 'iam', '/iam/orgs', 'available'],
      ['AI Gateway', 'gateway', '/gateway/', 'available'],
      ['Agents', 'agents', '/agents/overview', 'available'],
    ]);
  });

  it('gives the Agents entry the state of the agent host: absent, or degraded with a reason', () => {
    const zones = { ...ZONES, agents: '/agents' };
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_ABSENT, zones }))['Agents']?.state).toEqual({ state: 'absent' });
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_DOWN, zones }))['Agents']?.state).toEqual({ state: 'degraded', service: 'agents', reason: 'network' });
  });

  it('gives the same entries, in the same order, as before when the zone map has no agents zone', () => {
    const without = buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_UP, zones: ZONES });
    expect(without).toEqual([
      { zone: 'iam', href: '/iam/orgs', label: 'IAM', state: { state: 'available' }, orgsPath: '/iam/orgs' },
      { zone: 'gateway', href: '/gateway/', label: 'AI Gateway', state: { state: 'available' }, orgsPath: '/gateway/orgs' },
    ]);
  });

  it('gives the AI Gateway entry the gateway’s own state: absent, or degraded with a reason', () => {
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_ABSENT, agents: AGENTS_ABSENT, zones: ZONES }))['AI Gateway']?.state).toEqual({ state: 'absent' });
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_DOWN, agents: AGENTS_ABSENT, zones: ZONES }))['AI Gateway']?.state).toEqual({
      state: 'degraded',
      service: 'gateway',
      reason: 'network',
    });
  });

  it('leaves out the AI Gateway entry when gateway is not a zone, honouring a non-default prefix when it is', () => {
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_ABSENT, zones: { iam: '/iam' } }))['AI Gateway']).toBeUndefined();
    expect(byLabel(buildConsoleEntries({ iam: iamUp([]), gateway: GATEWAY_UP, agents: AGENTS_ABSENT, zones: { iam: '/iam', gateway: '/ai' } }))['AI Gateway']?.href).toBe('/ai/');
  });

  it('takes EVERY entry’s state from navStateOf()', () => {
    navStateOf.mockClear();
    const entries = buildConsoleEntries({ iam: IAM_DOWN, gateway: GATEWAY_UP, agents: AGENTS_ABSENT, zones: ZONES });
    expect(navStateOf).toHaveBeenCalledTimes(entries.length);
    expect(navStateOf.mock.results.map((r) => r.value as unknown)).toEqual(entries.map((e) => e.state));
  });
});

// SMA-629 spec § 6.1, § 7.2, AC 1 and AC 2. The matrix: the mayI answer × the key present or absent ×
// IAM up, degraded or absent. `undefined` means no entry at all.
describe('the Dead letters entry', () => {
  it.each<[string, ServiceState, boolean, NavEntry['state'] | undefined]>([
    ['allowed, IAM up with the key', iamUp(['iam.deadletters']), true, { state: 'available' }],
    ['allowed, IAM up without the key (an older IAM, AC 2)', iamUp(['iam.audit']), true, { state: 'absent' }],
    ['allowed, IAM degraded with the key', iamDown(['iam.deadletters']), true, DEGRADED],
    ['allowed, IAM degraded without the key (the § 8 exception)', iamDown([]), true, DEGRADED],
    ['allowed, IAM absent', IAM_ABSENT, true, { state: 'absent' }],
    ['denied, IAM up with the key', iamUp(['iam.deadletters']), false, undefined],
    ['denied, IAM up without the key', iamUp([]), false, undefined],
    ['denied, IAM degraded', iamDown(['iam.deadletters']), false, undefined],
    ['denied, IAM absent', IAM_ABSENT, false, undefined],
  ])('%s', (_label, iam, allowed, expected) => {
    const entry = byLabel(buildNavEntries({ iam, auditAllowed: true, deadLettersAllowed: allowed, usersAllowed: false, accessAllowed: false }))['Dead letters'];
    expect(entry?.state).toEqual(expected);
    if (expected !== undefined) expect(entry?.href).toBe('/iam/dead-letters');
  });
});
