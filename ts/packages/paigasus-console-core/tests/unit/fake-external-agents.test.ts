// SPDX-License-Identifier: Apache-2.0
//
// The rules of the fake registry of external agents (SMA-1041), against the rules of the real one
// (SMA-1039 spec 5.2, 5.3 and 6.1).
import { ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { AgentReachability } from '@paigasus/proto/agents';
import { AgentEntryPath, createFakeExternalAgents, errorInfoOf, ExternalAgentProtocol, type FakeExternalAgentsOptions } from '../../testing/index';

const ORG = '0190a100-0000-7000-8000-00000000d002';
const ORG_PRN = `prn:pgs:iam:::organization/${ORG}`;
const ID = '0190a1f0-0000-7000-8000-00000000e101';
const PRN = `prn:pgs:agents::${ORG}:agent/${ID}`;
const world = (over: Partial<FakeExternalAgentsOptions> = {}) =>
  createFakeExternalAgents({ orgId: ORG, seeds: [{ id: ID, label: 'planner', url: 'https://agent.example.com/run', healthPath: '/ping' }], hostedNames: () => ['support'], ...over });

const REGISTER = {
  orgPrn: ORG_PRN,
  label: 'helper',
  description: '',
  url: 'https://helper.example.com',
  protocol: ExternalAgentProtocol.AG_UI,
  protocolVersion: '',
  entryPaths: [AgentEntryPath.INTERACTIVE],
  allowSystemMessages: false,
  healthPath: '',
};

const LIST = { orgPrn: ORG_PRN, includeArchived: false, pageSize: 0, pageToken: '' };

/** The reason and the field of the refusal, or `ok`. */
function refusal(run: () => unknown): string {
  try {
    run();
    return 'ok';
  } catch (error) {
    const info = errorInfoOf(ConnectError.from(error));
    return [info?.reason, info?.metadata['field']].filter((part) => part !== undefined).join(':');
  }
}
const register = (over: Record<string, unknown>, options: Partial<FakeExternalAgentsOptions> = {}): string => refusal(() => world(options).registerExternalAgent({ ...REGISTER, ...over } as never));

describe('createFakeExternalAgents', () => {
  it.each([
    ['a valid agent', {}, 'ok'],
    ['a label with a space', { label: 'a b' }, 'invalid-agent-field:label'],
    ['a reserved label', { label: 'MCP' }, 'invalid-agent-field:label'],
    ['a label of an external agent', { label: 'Planner' }, 'agent-name-taken'],
    ['a label of a hosted agent', { label: 'support' }, 'agent-name-taken'],
    // The index over both kinds is exact. Only the index over the external agents has no regard to case.
    ['a label of a hosted agent in another case', { label: 'Support' }, 'ok'],
    ['a URL with a query', { url: 'https://a.example.com/x?y=1' }, 'invalid-agent-field:url'],
    ['a URL with user info', { url: 'https://u:p@a.example.com/' }, 'invalid-agent-field:url'],
    ['a URL with another scheme', { url: 'ftp://a.example.com/' }, 'invalid-agent-field:url'],
    ['a URL whose scheme has no slashes', { url: 'http:a://b/x' }, 'invalid-agent-field:url'],
    ['a URL whose scheme has one slash', { url: 'https:/a://b/x' }, 'invalid-agent-field:url'],
    ['a URL with a scheme in capital letters', { url: 'HTTPS://a.example.com/x' }, 'ok'],
    ['a description with a line break', { description: 'a\nb' }, 'invalid-agent-field:description'],
    ['a health path with a dot segment', { healthPath: '/a/%2e%2E/b' }, 'invalid-agent-field:health_path'],
    ['an entry path that is not interactive', { entryPaths: [AgentEntryPath.INBOX] }, 'invalid-agent-field:entry_paths'],
  ])('answers a registration with %s', (_label, over, expected) => {
    expect(register(over)).toBe(expected);
  });

  it('refuses a registration at the limit', () => {
    expect(register({}, { limit: 1 })).toBe('external-agent-limit-reached');
    // The host counts before it writes, so the limit comes before a taken label.
    expect(register({ label: 'planner' }, { limit: 1 })).toBe('external-agent-limit-reached');
  });

  it('gives a caller with only ReadAgents the origin, and refuses each write', () => {
    const reader = world({ mayManage: false });
    expect(reader.getExternalAgent({ agentPrn: PRN } as never).agent).toMatchObject({ url: 'https://agent.example.com', healthPath: '', addressRedacted: true });
    expect(refusal(() => reader.updateExternalAgent({ agentPrn: PRN, version: 1n } as never))).toBe('forbidden');
    expect(refusal(() => reader.setExternalAgentEnabled({ agentPrn: PRN, enabled: false } as never))).toBe('forbidden');
    expect(refusal(() => reader.archiveExternalAgent({ agentPrn: PRN } as never))).toBe('forbidden');
  });

  it('gives a caller with only ManageExternalAgents the full address and each write', () => {
    const registrar = world({ mayRead: false });
    expect(registrar.getExternalAgent({ agentPrn: PRN } as never).agent).toMatchObject({ url: 'https://agent.example.com/run', addressRedacted: false });
    expect(registrar.listExternalAgents({ ...LIST } as never).agents).toHaveLength(1);
    expect(refusal(() => registrar.registerExternalAgent(REGISTER as never))).toBe('ok');
  });

  it('refuses each read to a caller with neither right', () => {
    const nobody = world({ mayManage: false, mayRead: false });
    expect(refusal(() => nobody.listExternalAgents({ ...LIST } as never))).toBe('forbidden');
    expect(refusal(() => nobody.getExternalAgent({ agentPrn: PRN } as never))).toBe('forbidden');
  });

  it('refuses a negative version as a field', () => {
    expect(refusal(() => world().updateExternalAgent({ agentPrn: PRN, version: -1n } as never))).toBe('invalid-agent-field:version');
    expect(refusal(() => world().setExternalAgentEnabled({ agentPrn: PRN, enabled: true, version: -1n } as never))).toBe('invalid-agent-field:version');
  });

  it('pages in the order of the id, with a token that is bound to the list, the organization and the filter', () => {
    const id = (index: number): string => `0190a1f0-0000-7000-8000-${String(index).padStart(12, '0')}`;
    const seeds = Array.from({ length: 101 }, (_, index) => ({ id: id(100 - index), label: `a-${String(100 - index)}`, url: 'https://a.example.com/' }));
    const fake = world({ seeds });
    const list = (over: Record<string, unknown> = {}) => fake.listExternalAgents({ ...LIST, ...over } as never);
    const first = list();
    expect(first.agents?.map((agent) => agent.label)).toEqual(Array.from({ length: 50 }, (_, index) => `a-${String(index)}`));
    expect(first.nextPageToken).toBe(`external.v1.${ORG}.0.${id(49)}`);
    expect(list({ pageToken: first.nextPageToken }).agents?.[0]?.label).toBe('a-50');
    const all = list({ pageSize: 100 });
    expect(all.agents).toHaveLength(100);
    const last = list({ pageSize: 100, pageToken: all.nextPageToken });
    expect(last).toMatchObject({ agents: [{ label: 'a-100' }], nextPageToken: '' });

    expect(refusal(() => list({ pageSize: 101 }))).toBe('invalid-pagination');
    expect(refusal(() => list({ pageToken: first.nextPageToken, includeArchived: true }))).toBe('invalid-cursor');
    // A token of the hosted list.
    expect(refusal(() => list({ pageToken: `v1.${ORG}.0.${id(49)}` }))).toBe('invalid-cursor');
    expect(refusal(() => list({ pageToken: 'external.' }))).toBe('invalid-cursor');
  });

  it('keeps an absent field in an update, and clears the entry paths with an empty set', () => {
    const fake = world();
    const { agent } = fake.updateExternalAgent({ agentPrn: PRN, version: 1n, entryPaths: { paths: [] } } as never);
    expect(agent).toMatchObject({ url: 'https://agent.example.com/run', healthPath: '/ping', entryPaths: [], version: 2n });
    expect(refusal(() => fake.updateExternalAgent({ agentPrn: PRN, version: 1n } as never))).toBe('agent-version-mismatch');
  });

  it('raises the version only for a change, and the route generation only for a value of the route', () => {
    const fake = world();
    expect(fake.updateExternalAgent({ agentPrn: PRN, version: 1n, healthPath: '/ping' } as never).agent).toMatchObject({ version: 1n, routeGeneration: 1n });
    expect(fake.updateExternalAgent({ agentPrn: PRN, version: 1n, description: 'x' } as never).agent).toMatchObject({ version: 2n, routeGeneration: 1n });
    expect(fake.updateExternalAgent({ agentPrn: PRN, version: 2n, url: 'https://b.example.com' } as never).agent).toMatchObject({ version: 3n, routeGeneration: 2n });
  });

  it('resets the observation for a new URL or a new health path, and only then', () => {
    const seen = (change: Record<string, unknown>) =>
      world({ seeds: [{ id: ID, label: 'planner', url: 'https://agent.example.com/run', healthPath: '/ping', reachability: AgentReachability.REACHABLE }] }).updateExternalAgent({
        agentPrn: PRN,
        version: 1n,
        ...change,
      } as never).agent;
    expect(seen({ description: 'x' })).toMatchObject({ version: 2n, observation: { reachability: AgentReachability.REACHABLE } });
    expect(seen({ url: 'https://b.example.com/' })).toMatchObject({ routeGeneration: 2n, observation: { reachability: AgentReachability.NOT_CHECKED } });
    expect(seen({ healthPath: '/live' })).toMatchObject({ version: 2n, routeGeneration: 1n, observation: { reachability: AgentReachability.NOT_CHECKED } });
  });

  it('disables with no version, and an archived agent takes no change and frees its label', () => {
    const fake = world();
    expect(fake.setExternalAgentEnabled({ agentPrn: PRN, enabled: false } as never).agent).toMatchObject({ enabled: false, version: 2n });
    fake.archiveExternalAgent({ agentPrn: PRN } as never);
    expect(refusal(() => fake.archiveExternalAgent({ agentPrn: PRN } as never))).toBe('ok');
    expect(refusal(() => fake.setExternalAgentEnabled({ agentPrn: PRN, enabled: true } as never))).toBe('agent-archived');
    expect(fake.listExternalAgents({ ...LIST } as never).agents).toEqual([]);
    expect(refusal(() => fake.registerExternalAgent({ ...REGISTER, label: 'planner' } as never))).toBe('ok');
  });

  it('answers an unknown id with forbidden', () => {
    expect(refusal(() => world().getExternalAgent({ agentPrn: `${PRN}0` } as never))).toBe('forbidden');
  });
});
