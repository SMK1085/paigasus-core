// SPDX-License-Identifier: Apache-2.0
//
// lib/nav.ts: the entries of the primary nav, and the entries of the console switcher. The state
// of every entry comes from navStateOf().
import { describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';

const navStateOf = vi.hoisted(() => vi.fn());
vi.mock('@paigasus/app-shell', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/app-shell')>();
  navStateOf.mockImplementation(actual.navStateOf);
  return { ...actual, navStateOf };
});

const {
  AGENTS_BASE_PATH,
  agentsPath,
  approvalsPath,
  buildConsoleEntries,
  buildNavEntries,
  callExternalAgentPath,
  editExternalAgentPath,
  eventPath,
  externalAgentPath,
  inboxesPath,
  inboxPath,
  newExternalAgentPath,
  orgPath,
} = await import('../../lib/nav');

const { APPROVALS_CAPABILITY, OPERATIONS_CAPABILITY, REGISTRY_CAPABILITY } = await import('../../lib/capabilities');

const ZONES = { iam: '/iam', gateway: '/gateway', agents: '/agents' };

const available = (service: string): ServiceState => ({ state: 'available', service, descriptor: { service, version: '1.0.0', capabilities: [] }, capabilities: [] });
const degraded = (service: string): ServiceState => ({ state: 'degraded', service, reason: 'timeout', descriptor: null, capabilities: [] });
const absent = (service: string): ServiceState => ({ state: 'absent', service });

const SERVICES = { iam: available('iam'), gateway: available('gateway'), agents: available('agents') };

describe('buildNavEntries', () => {
  it('has the base path /agents', () => {
    expect(AGENTS_BASE_PATH).toBe('/agents');
  });

  const withCaps = (...capabilities: string[]): ServiceState => ({ state: 'available', service: 'agents', descriptor: { service: 'agents', version: '1.0.0', capabilities }, capabilities });
  const shown = (agents: ServiceState): string[] =>
    buildNavEntries({ agents })
      .filter((e) => e.state.state !== 'absent')
      .map((e) => e.label);

  it('lists Home, then the pages of the selected organization', () => {
    expect(buildNavEntries({ agents: withCaps('agents.approvals') }).map((e) => [e.label, e.href, e.orgSuffix, e.group])).toEqual([
      ['Home', '/agents/overview', undefined, undefined],
      ['Overview', '/agents/orgs', '', 'Organization'],
      ['Agents', '/agents/orgs', '/agents', 'Organization'],
      ['Inboxes', '/agents/orgs', '/inboxes', 'Organization'],
      ['Approvals', '/agents/orgs', '/approvals', 'Organization'],
    ]);
  });

  it('hides an entry whose capability is absent', () => {
    expect(shown(withCaps())).toEqual(['Home', 'Overview']);
    expect(shown(withCaps(APPROVALS_CAPABILITY))).toEqual(['Home', 'Overview', 'Approvals']);
    expect(shown(withCaps(REGISTRY_CAPABILITY))).toEqual(['Home', 'Overview', 'Agents']);
    expect(shown(withCaps(OPERATIONS_CAPABILITY))).toEqual(['Home', 'Overview', 'Inboxes']);
  });

  it('gives every entry the degraded state of the agent host', () => {
    for (const entry of buildNavEntries({ agents: degraded('agents') })) expect(entry.state).toEqual({ state: 'degraded', service: 'agents', reason: 'timeout' });
  });
});

describe('buildConsoleEntries', () => {
  it('gives each entry the path that takes an organization id, under its own base path (SMA-975)', () => {
    const entries = buildConsoleEntries({ ...SERVICES, zones: { iam: '/identity', gateway: '/models', agents: '/agents' } });
    expect(entries.map((entry) => entry.orgsPath)).toEqual(['/identity/orgs', '/models/orgs', '/agents/orgs']);
  });

  it('lists IAM, AI Gateway and Agents in that order when the map has all three zones', () => {
    const entries = buildConsoleEntries({ ...SERVICES, zones: ZONES });
    expect(entries.map((entry) => [entry.label, entry.zone, entry.href])).toEqual([
      ['IAM', 'iam', '/iam/orgs'],
      ['AI Gateway', 'gateway', '/gateway/overview'],
      ['Agents', 'agents', '/agents/overview'],
    ]);
  });

  it('lists only Agents when the map has only the agents zone, even when the other services are available', () => {
    const entries = buildConsoleEntries({ ...SERVICES, zones: { agents: '/agents' } });
    expect(entries.map((entry) => entry.label)).toEqual(['Agents']);
  });

  it('uses the base paths of the other zones from the map', () => {
    const entries = buildConsoleEntries({ ...SERVICES, zones: { iam: '/identity', gateway: '/models', agents: '/agents' } });
    expect(entries.map((entry) => entry.href)).toEqual(['/identity/orgs', '/models/overview', '/agents/overview']);
  });

  it('gives each entry the state of its own service', () => {
    const iam = degraded('iam');
    const gateway = absent('gateway');
    const agents = available('agents');
    const entries = buildConsoleEntries({ iam, gateway, agents, zones: ZONES });
    expect(entries.map((entry) => entry.state)).toEqual([{ state: 'degraded', service: 'iam', reason: 'timeout' }, { state: 'absent' }, { state: 'available' }]);
  });

  it('takes the state of EVERY entry from navStateOf()', () => {
    navStateOf.mockClear();
    const entries = buildConsoleEntries({ ...SERVICES, zones: ZONES });
    expect(navStateOf.mock.results.map((result) => result.value as unknown)).toEqual(entries.map((entry) => entry.state));
  });
});

describe('the paths of the operator pages', () => {
  it('are full paths, as the ingress sees them', () => {
    expect(orgPath('o')).toBe('/agents/orgs/o');
    expect(inboxPath('o', 'i')).toBe('/agents/orgs/o/inboxes/i');
    expect(eventPath('o', 'i', 'e')).toBe('/agents/orgs/o/inboxes/i/events/e');
    expect(agentsPath('o')).toBe('/agents/orgs/o/agents');
    expect(inboxesPath('o')).toBe('/agents/orgs/o/inboxes');
    expect(approvalsPath('o')).toBe('/agents/orgs/o/approvals');
  });
});

describe('the paths of an external agent (SMA-1041)', () => {
  it('are below the Agents page, so its menu entry stays active', () => {
    expect(newExternalAgentPath('o')).toBe('/agents/orgs/o/agents/external/new');
    expect(externalAgentPath('o', 'a')).toBe('/agents/orgs/o/agents/external/a');
    expect(editExternalAgentPath('o', 'a')).toBe('/agents/orgs/o/agents/external/a/edit');
    expect(callExternalAgentPath('o', 'a')).toBe('/agents/orgs/o/agents/external/a/call');
  });
});
