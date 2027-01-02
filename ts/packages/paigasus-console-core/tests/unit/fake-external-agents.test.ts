// SPDX-License-Identifier: Apache-2.0
//
// The rules of the fake registry of external agents (SMA-1041), against the rules of the real one
// (SMA-1039 spec 5.2, 5.3 and 6.1).
import { ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { AgentCredentialResult, AgentReachability } from '@paigasus/proto/agents';
import { AgentEntryPath, createFakeExternalAgents, errorInfoOf, ExternalAgentProtocol, type FakeExternalAgentSeed, type FakeExternalAgentsOptions } from '../../testing/index';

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

describe('createFakeExternalAgents: the credential', () => {
  const sealed = (over: Partial<FakeExternalAgentsOptions> = {}, seed: { credentialSet?: boolean; version?: bigint; archived?: boolean } = { credentialSet: true }) =>
    world({ seeds: [{ id: ID, label: 'planner', url: 'https://agent.example.com/run', ...seed }], ...over });
  const bare = (over: Partial<FakeExternalAgentsOptions> = {}) => sealed(over, {});
  const secret = (bearer: string) => ({ case: 'newCredential', value: { bearer } });
  const REMOVE = { case: 'removeCredential', value: true };
  const set = (fake: ReturnType<typeof world>, bearer: string, version = 1n) => fake.setExternalAgentCredential({ agentPrn: PRN, version, credential: { bearer } } as never);
  const clear = (fake: ReturnType<typeof world>, version = 1n) => fake.clearExternalAgentCredential({ agentPrn: PRN, version } as never);
  const update = (fake: ReturnType<typeof world>, over: Record<string, unknown>) => fake.updateExternalAgent({ agentPrn: PRN, version: 1n, ...over } as never);
  const registerWith = (fake: ReturnType<typeof world>, bearer: string) => fake.registerExternalAgent({ ...REGISTER, credential: { bearer } } as never);
  const stored = (fake: ReturnType<typeof world>) => fake.getExternalAgent({ agentPrn: PRN } as never).agent;
  const NO_KEY = { credentialsConfigured: false };
  const NEW_URL = 'https://b.example.com/';

  it.each<[string, () => unknown, string]>([
    ['an empty value', () => set(bare(), ''), 'invalid-agent-field:credential'],
    ['a value of 4096 bytes', () => set(bare(), 'x'.repeat(4096)), 'ok'],
    ['a value of 4097 bytes', () => set(bare(), 'x'.repeat(4097)), 'invalid-agent-field:credential'],
    ['the first and the last visible byte', () => set(bare(), '!~'), 'ok'],
    ['a value with a space', () => set(bare(), 'Bearer x'), 'invalid-agent-field:credential'],
    ['a value with a line end', () => set(bare(), 'a\n'), 'invalid-agent-field:credential'],
    ['a value with the byte 0x7F', () => set(bare(), 'a\u007f'), 'invalid-agent-field:credential'],
    ['a value that is not ASCII', () => set(bare(), '\u00e9'), 'invalid-agent-field:credential'],
    ['a set with no credential message', () => bare().setExternalAgentCredential({ agentPrn: PRN, version: 1n } as never), 'invalid-agent-field:credential'],
    ['a registration with a bad value', () => registerWith(bare(), 'a b'), 'invalid-agent-field:credential'],
    ['a registration with an empty credential message', () => registerWith(bare(), ''), 'invalid-agent-field:credential'],
    ['an update with a bad value', () => update(bare(), { url: NEW_URL, credentialChange: secret('a b') }), 'invalid-agent-field:credential'],
    ['an update with a value and no URL', () => update(bare(), { credentialChange: secret('k') }), 'invalid-agent-field:credential'],
    ['an update with a removal and no URL', () => update(sealed(), { credentialChange: REMOVE }), 'invalid-agent-field:credential'],
    ['a removal with the value false and no URL', () => update(sealed(), { credentialChange: { case: 'removeCredential', value: false } }), 'ok'],
    ['a removal with the value false and a new URL', () => update(sealed(), { url: NEW_URL, credentialChange: { case: 'removeCredential', value: false } }), 'agent-credential-decision-required'],
    ['a set on a host with no key', () => set(bare(NO_KEY), 'k'), 'agent-credential-not-configured'],
    ['an update with a value on a host with no key', () => update(bare(NO_KEY), { url: NEW_URL, credentialChange: secret('k') }), 'agent-credential-not-configured'],
    ['a registration with a value on a host with no key', () => registerWith(bare(NO_KEY), 'k'), 'agent-credential-not-configured'],
    ['a registration with no value on a host with no key', () => bare(NO_KEY).registerExternalAgent(REGISTER as never), 'ok'],
    // The host seals before it writes, so the seal comes before the limit and the label.
    ['a registration with a value, with no key, at the limit', () => registerWith(bare({ ...NO_KEY, limit: 1 }), 'k'), 'agent-credential-not-configured'],
    ['a set on an archived agent with no key', () => set(sealed(NO_KEY, { archived: true }), 'k'), 'agent-archived'],
    ['a set with an old version and no key', () => set(bare(NO_KEY), 'k', 2n), 'agent-version-mismatch'],
    ['an update with a value, an old version and no key', () => update(bare(NO_KEY), { version: 2n, url: NEW_URL, credentialChange: secret('k') }), 'agent-version-mismatch'],
    ['a set with a negative version', () => set(bare(), 'k', -1n), 'invalid-agent-field:version'],
    ['a clear with a negative version', () => clear(sealed(), -1n), 'invalid-agent-field:version'],
    ['a clear with an old version', () => clear(sealed(), 2n), 'agent-version-mismatch'],
    ['a clear on an archived agent', () => clear(sealed({}, { archived: true })), 'agent-archived'],
    ['a set by a caller with only ReadAgents', () => set(sealed({ mayManage: false }), 'k'), 'forbidden'],
    ['a clear by a caller with only ReadAgents', () => clear(sealed({ mayManage: false })), 'forbidden'],
    ['a new URL with a stored credential and no decision', () => update(sealed(), { url: NEW_URL }), 'agent-credential-decision-required'],
    ['the same URL in another form, with a stored credential', () => update(sealed(), { url: 'HTTPS://AGENT.example.com/run' }), 'ok'],
    ['a new URL with no stored credential', () => update(bare(), { url: NEW_URL }), 'ok'],
  ])('answers %s', (_label, run, expected) => {
    expect(refusal(run)).toBe(expected);
  });

  it('has no credential by default, and takes a version from the seed', () => {
    expect(stored(bare())).toMatchObject({ credentialSet: false, version: 1n });
    expect(stored(sealed({}, { version: 7n }))).toMatchObject({ credentialSet: false, version: 7n });
  });

  it('has no credential for a seed that is archived', () => {
    expect(stored(sealed({}, { archived: true, credentialSet: true }))).toMatchObject({ credentialSet: false });
  });

  it('gives credential_set to a caller with only ReadAgents', () => {
    expect(stored(sealed({ mayManage: false }))).toMatchObject({ credentialSet: true, addressRedacted: true });
  });

  it('stores the credential of a registration', () => {
    expect(registerWith(bare(), 'k').agent).toMatchObject({ credentialSet: true, version: 1n, routeGeneration: 1n });
  });

  it('sets a first credential', () => {
    expect(set(bare(), 'k').agent).toMatchObject({ credentialSet: true, version: 2n, routeGeneration: 2n });
  });

  it('replaces a stored credential in one step', () => {
    const fake = sealed();
    set(fake, 'k');
    expect(stored(fake)).toMatchObject({ credentialSet: true, version: 2n, routeGeneration: 2n });
  });

  it('clears a stored credential, also on a host with no key', () => {
    expect(clear(sealed(NO_KEY)).agent).toMatchObject({ credentialSet: false, version: 2n, routeGeneration: 2n });
  });

  it('keeps the version for a clear with no stored credential', () => {
    expect(clear(bare()).agent).toMatchObject({ credentialSet: false, version: 1n, routeGeneration: 1n });
    expect(update(bare(), { url: 'https://agent.example.com/run', credentialChange: REMOVE }).agent).toMatchObject({ version: 1n, routeGeneration: 1n });
  });

  it('makes one step of the version for fields and an intent', () => {
    expect(update(sealed(), { url: NEW_URL, description: 'x', credentialChange: secret('k') }).agent).toMatchObject({ url: NEW_URL, credentialSet: true, version: 2n, routeGeneration: 2n });
    expect(update(sealed(), { url: NEW_URL, credentialChange: REMOVE }).agent).toMatchObject({ url: NEW_URL, credentialSet: false, version: 2n, routeGeneration: 2n });
    // A credential alone, with the stored URL, is a change of the route.
    expect(update(sealed(), { url: 'https://agent.example.com/run', credentialChange: secret('k') }).agent).toMatchObject({ credentialSet: true, version: 2n, routeGeneration: 2n });
  });

  it('removes the credential with an archive', () => {
    expect(sealed().archiveExternalAgent({ agentPrn: PRN } as never).agent).toMatchObject({ credentialSet: false, version: 1n, routeGeneration: 1n });
  });

  it('never gives the value back', () => {
    const value = 'canary-value';
    const fake = bare();
    const text = (answer: unknown): string => JSON.stringify(answer, (_key, item: unknown) => (typeof item === 'bigint' ? String(item) : item));
    const failure = (run: () => unknown): string => {
      try {
        run();
        return 'ok';
      } catch (error) {
        const cause = ConnectError.from(error);
        return text({ message: cause.message, info: errorInfoOf(cause) });
      }
    };
    const answers = [
      text(registerWith(fake, value)),
      text(set(fake, value)),
      text(update(fake, { version: 2n, url: NEW_URL, credentialChange: secret(value) })),
      text(fake.getExternalAgent({ agentPrn: PRN } as never)),
      text(fake.listExternalAgents({ ...LIST } as never)),
      failure(() => set(fake, 'canary value')),
      failure(() => set(fake, value, 9n)),
      failure(() => set(bare(NO_KEY), value)),
    ];
    expect(answers.slice(5)).not.toContain('ok');
    expect(answers.join('\n')).not.toContain('canary');
  });
});

describe('createFakeExternalAgents: the observation', () => {
  const SEED: FakeExternalAgentSeed = {
    id: ID,
    label: 'planner',
    url: 'https://agent.example.com/run',
    healthPath: '/ping',
    credentialSet: true,
    reachability: AgentReachability.NOT_REACHABLE,
    reachabilityReason: 'http-401',
    lastCheckTime: 100n,
    lastSuccessTime: 90n,
    credentialResult: AgentCredentialResult.REFUSED,
    credentialCheckTime: 80n,
  };
  const at = (seconds: bigint) => ({ seconds, nanos: 0 });
  const PROBE = { reachability: AgentReachability.NOT_REACHABLE, reachabilityReason: 'http-401', lastCheckTime: at(100n), lastSuccessTime: at(90n) };
  const NO_PROBE = { reachability: AgentReachability.NOT_CHECKED, reachabilityReason: '' };
  const CREDENTIAL = { credentialResult: AgentCredentialResult.REFUSED, credentialCheckTime: at(80n) };
  const NO_CREDENTIAL = { credentialResult: AgentCredentialResult.NOT_KNOWN };
  const seeded = () => world({ seeds: [SEED] });

  it('gives each field of the observation, and no time before the first check', () => {
    expect(seeded().getExternalAgent({ agentPrn: PRN } as never).agent?.observation).toStrictEqual({ ...PROBE, ...CREDENTIAL });
    expect(world().getExternalAgent({ agentPrn: PRN } as never).agent?.observation).toStrictEqual({ ...NO_PROBE, ...NO_CREDENTIAL });
  });

  type Fake = ReturnType<typeof world>;
  const update = (fake: Fake, over: Record<string, unknown>) => fake.updateExternalAgent({ agentPrn: PRN, version: 1n, ...over } as never);

  it.each<[string, (fake: Fake) => { agent?: { observation?: unknown } | undefined }, object, object]>([
    ['a new description', (fake) => update(fake, { description: 'x' }), PROBE, CREDENTIAL],
    ['a new health path', (fake) => update(fake, { healthPath: '/live' }), NO_PROBE, CREDENTIAL],
    ['a new URL with a credential decision', (fake) => update(fake, { url: 'https://b.example.com/', credentialChange: { case: 'removeCredential', value: true } }), NO_PROBE, NO_CREDENTIAL],
    ['a set of the credential', (fake) => fake.setExternalAgentCredential({ agentPrn: PRN, version: 1n, credential: { bearer: 'k' } } as never), PROBE, NO_CREDENTIAL],
    ['a removal of the stored credential', (fake) => fake.clearExternalAgentCredential({ agentPrn: PRN, version: 1n } as never), PROBE, NO_CREDENTIAL],
    ['a disable', (fake) => fake.setExternalAgentEnabled({ agentPrn: PRN, enabled: false } as never), PROBE, CREDENTIAL],
  ])('resets the observation as the host does for %s', (_label, change, probe, credential) => {
    expect(change(seeded()).agent?.observation).toStrictEqual({ ...probe, ...credential });
  });
});
