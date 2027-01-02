// SPDX-License-Identifier: Apache-2.0
//
// The external agents (SMA-1041): the section on the Agents page, the page and the edit page of one agent,
// the register page and the four Server Actions, with the REAL session, discovery and clients, a fake
// agent host with the rules of the registry, and a fake IAM.
import { inspect } from 'node:util';
import { createElement, type ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { AgentCredentialResult, AgentFrameworkConfidence, AgentFrameworkSignal, AgentReachability } from '@paigasus/sdk/agents';
import { ToastProvider } from '@paigasus/ui';
import { agentsError, createFakeExternalAgents, type FakeAgentsHandlers, type FakeExternalAgentSeed, type FakeExternalAgentsOptions } from '@paigasus/console-core/testing';
import { agentPrn } from '../../lib/agent-prn';
import { setRequestCookies } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { forbiddenMock, notFoundMock } = vi.hoisted(() => ({
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({
  ...(await importOriginal<typeof import('next/navigation')>()),
  forbidden: forbiddenMock,
  notFound: notFoundMock,
  usePathname: () => '/orgs',
  useRouter: () => ({ push: vi.fn(), refresh: vi.fn() }),
}));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children) }));

const actions = await import('../../app/(console)/orgs/[org]/agents/external/actions');
const { loadExternalAgent } = await import('../../app/(console)/orgs/[org]/agents/external/load');
const { default: AgentsPage } = await import('../../app/(console)/orgs/[org]/agents/page');
const { default: NewPage } = await import('../../app/(console)/orgs/[org]/agents/external/new/page');
const { default: DetailPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/page');
const { default: EditPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/edit/page');

const { default: CallPage } = await import('../../app/(console)/orgs/[org]/agents/external/[agent]/call/page');

const ORG = '0190a100-0000-7000-8000-000000000001';
const OTHER_ORG = '0190a100-0000-7000-8000-000000000002';
const AGENT = '0190a100-0000-7000-8000-0000000000b1';
const DISABLED = '0190a100-0000-7000-8000-0000000000b2';
const NEW = '0190a100-0000-7000-8000-0000000000b9';
const CAPS = ['agents.registry', 'agents.external'];
const CAPS_CREDENTIAL = [...CAPS, 'agents.external.credential'];
const AGENTS = `/agents/orgs/${ORG}/agents`;
const PRN = agentPrn(ORG, AGENT);
/** 2026-12-31T08:00:00Z. */
const CHECK = 1_798_704_000n;
const CHECK_ISO = '2026-12-31T08:00:00Z';

let env: IntegrationEnv;

function world(options: Partial<FakeExternalAgentsOptions> = {}, over: FakeAgentsHandlers = {}): void {
  env.agents.setHandlers({
    listAgents: () => ({ agents: [{ agentPrn: agentPrn(ORG, '0190a100-0000-7000-8000-0000000000a1'), orgPrn: organizationPrn(ORG), name: 'support', model: 'claude-sonnet-5-5' }] }),
    ...createFakeExternalAgents({
      orgId: ORG,
      hostedNames: () => ['support'],
      newId: () => NEW,
      seeds: [
        { id: AGENT, label: 'planner', description: 'Plans a trip.', url: 'https://agent.example.com:8443/private-name/run', healthPath: '/ping' },
        { id: DISABLED, label: 'old-one', url: 'http://old.example.com/', enabled: false, entryPaths: [] },
      ],
      ...options,
    }),
    ...over,
  });
}
const noAccess = (): never => {
  throw agentsError(Code.PermissionDenied, 'forbidden');
};
function allow(allowed: boolean): unknown[] {
  const asked: unknown[] = [];
  env.iam.setHandlers({
    'authz.isAuthorized': (req) => {
      asked.push([req.action, req.resourcePrn]);
      return { allowed };
    },
  });
  return asked;
}

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  forbiddenMock.mockClear();
  notFoundMock.mockClear();
  env.agentsHttp.setReachable(true);
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS });
  env.agents.registryCalls.length = 0;
  env.agents.externalCalls.length = 0;
  allow(true);
  world();
});
afterEach(() => {
  resetDiscoveryForTest();
});

const markup = (node: ReactNode): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {/* AppShell mounts it in the app. */}
      <ToastProvider>{node}</ToastProvider>
    </ZoneProvider>,
  );
const list = async (query: Record<string, string> = {}): Promise<string> => markup(await AgentsPage({ params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve(query) }));
const detail = async (agent = AGENT, org = ORG): Promise<string> => markup(await DetailPage({ params: Promise.resolve({ org, agent }) }));
const edit = async (agent = AGENT): Promise<string> => markup(await EditPage({ params: Promise.resolve({ org: ORG, agent }) }));
const register = async (): Promise<string> => markup(await NewPage({ params: Promise.resolve({ org: ORG }) }));
const methods = (): string[] => env.agents.externalCalls.map((call) => call.method);
const lastRequest = (): unknown => env.agents.externalCalls.at(-1)?.request;
/** The section only, so an assertion cannot match the hosted agents. */
const section = (html: string): string => html.slice(html.indexOf('data-testid="external-agents-section"'));

describe('the section "External agents"', () => {
  it('shows each agent with no path of the address, below the hosted agents', async () => {
    const html = await list();
    const external = section(html);
    expect(html.indexOf('support')).toBeLessThan(html.indexOf('data-testid="external-agents-section"'));
    expect(external).toContain(`href="${AGENTS}/external/${AGENT}"`);
    expect(external).toContain('https://agent.example.com:8443<');
    expect(html).not.toContain('private-name');
    expect(external).toContain('AG-UI');
    expect(external).toContain('Enabled');
    expect(external).toContain('Disabled');
    expect(external.match(/>unknown</g)).toHaveLength(2);
    expect(external.match(/Not checked/g)).toHaveLength(2);
    // The hosted table has no external agent.
    expect(html.slice(html.indexOf('data-testid="agent-table"'), html.indexOf('data-testid="external-agents-section"'))).not.toContain('planner');
    // An address is never a link.
    expect(html).not.toContain('href="http');
  });

  it.each([
    ['http-401', 'Not authorized'],
    ['timeout', 'Not reachable'],
  ])('shows one status for a refused credential and the reason %s: %s', async (reason, text) => {
    world({
      seeds: [
        {
          id: AGENT,
          label: 'planner',
          url: 'https://a.example.com/',
          reachability: AgentReachability.NOT_REACHABLE,
          reachabilityReason: reason,
          lastCheckTime: CHECK,
          credentialResult: AgentCredentialResult.REFUSED,
        },
      ],
    });
    const external = section(await list());
    expect(external).toContain(`>${text}<`);
    expect(external).toContain(`<time dateTime="${CHECK_ISO}"`);
    expect(external).not.toContain(reason);
  });

  it('shows "Reachable" for an observation with no credential field, as an old agent host sends it', async () => {
    const old = { agentPrn: PRN, orgPrn: organizationPrn(ORG), label: 'planner', url: 'https://a.example.com/', observation: { reachability: AgentReachability.REACHABLE } };
    world({}, { listExternalAgents: () => ({ agents: [old], nextPageToken: '' }) });
    expect(section(await list())).toContain('>Reachable<');
  });

  it('is absent, with no call and no error, on a host with no agents.external', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry'] });
    const html = await list();
    expect(html).toContain('support');
    expect(html).not.toContain('External agents');
    expect(html).not.toContain('Register external agent');
    expect(methods()).toEqual([]);
  });

  it('is absent when the host answers Unimplemented', async () => {
    world(
      {},
      {
        listExternalAgents: () => {
          throw new ConnectError('no', Code.Unimplemented);
        },
      },
    );
    expect(await list()).not.toContain('External agents');
  });

  it('has its own page token, and each list keeps the token of the other list', async () => {
    world({}, { listAgents: () => ({ agents: [], nextPageToken: 'h2' }), listExternalAgents: () => ({ agents: [], nextPageToken: 'e3' }) });
    const html = await list({ pageToken: 'h1', externalPageToken: 'e2', archived: '1' });
    expect(lastRequest()).toMatchObject({ orgPrn: organizationPrn(ORG), pageToken: 'e2', includeArchived: true, pageSize: 50 });
    expect(env.agents.registryCalls.at(-1)?.request).toMatchObject({ pageToken: 'h1' });
    expect(html).toContain(`href="${AGENTS}?archived=1&amp;externalPageToken=e2&amp;pageToken=h2"`);
    expect(html).toContain(`href="${AGENTS}?archived=1&amp;pageToken=h1&amp;externalPageToken=e3"`);
    expect(section(html)).toContain(`href="${AGENTS}?archived=1&amp;pageToken=h1"`);
  });

  it('offers the first page for a refused token, and shows an error in the section only', async () => {
    expect(section(await list({ externalPageToken: 'stale' }))).toContain('This page link is not valid any more.');
    world(
      {},
      {
        listExternalAgents: () => {
          throw new ConnectError('HOST-MESSAGE-4711', Code.Unavailable);
        },
      },
    );
    const html = await list();
    expect(html).toContain('support');
    expect(section(html)).toContain('data-testid="section-error"');
    expect(html).not.toContain('HOST-MESSAGE-4711');
  });

  it('gives the 403 page to a caller with neither ReadAgents nor ManageExternalAgents', async () => {
    world({ mayManage: false, mayRead: false }, { listAgents: noAccess });
    await expect(list()).rejects.toThrow('called forbidden()');
    // Also on a host with no registry of external agents.
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry'] });
    resetDiscoveryForTest();
    await expect(list()).rejects.toThrow('called forbidden()');
  });

  it('gives a caller with only ManageExternalAgents the section, the register link and a no-access text', async () => {
    world({ mayRead: false }, { listAgents: noAccess });
    const html = await list();
    const hosted = html.slice(html.indexOf('data-testid="agents-section"'), html.indexOf('data-testid="external-agents-section"'));
    expect(hosted).toContain('data-presentation="forbidden"');
    expect(hosted).toContain('You do not have access');
    expect(section(html)).toContain('planner');
    expect(section(html)).toContain(`href="${AGENTS}/external/new"`);
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('keeps the external agents when the hosted list fails, and gives one sign-in page for a lost session', async () => {
    const failed = (error: Error) => (): never => {
      throw error;
    };
    world({}, { listAgents: failed(new ConnectError('HOST-MESSAGE-4711', Code.Unavailable)) });
    const html = await list();
    expect(html).toMatch(/data-testid="agents-section"[\s\S]*data-testid="section-error"[\s\S]*data-testid="external-agents-section"/);
    expect(section(html)).toContain('planner');
    expect(html).not.toContain('4711');
    world({}, { listAgents: failed(agentsError(Code.Unauthenticated, 'unauthenticated')), listExternalAgents: failed(agentsError(Code.Unauthenticated, 'unauthenticated')) });
    const relogin = await list();
    expect(relogin).toContain('data-testid="page-error"');
    expect(relogin).not.toContain('data-testid="external-agents-section"');
  });

  it('pages through the external agents with the tokens of the registry', async () => {
    const id = (index: number): string => `0190a100-0000-7000-8000-${String(index).padStart(12, '0')}`;
    world({ seeds: Array.from({ length: 51 }, (_, index) => ({ id: id(index), label: `label-${String(index).padStart(2, '0')}`, url: 'https://a.example.com/' })) });
    const first = section(await list());
    expect(first).toContain('label-49');
    expect(first).not.toContain('label-50');
    const token = /externalPageToken=([^"&]+)"/.exec(first)?.[1] ?? '';
    expect(token).toMatch(/^external\./);
    const second = section(await list({ externalPageToken: token }));
    expect(second).toContain('label-50');
    expect(second).not.toContain('label-49');
    expect(second).not.toContain('externalPageToken=');
    expect(second).toContain(`href="${AGENTS}"`);
    // The token is bound to the filter.
    expect(section(await list({ externalPageToken: token, archived: '1' }))).toContain('This page link is not valid any more.');
  });

  it('shows the register link only with ManageExternalAgents', async () => {
    const asked = allow(true);
    expect(await list()).toContain(`href="${AGENTS}/external/new"`);
    expect(asked).toEqual([['ManageExternalAgents', organizationPrn(ORG)]]);
    allow(false);
    expect(await list()).not.toContain('Register external agent');
  });

  it('shows an archived agent only with the filter', async () => {
    world({ seeds: [{ id: AGENT, label: 'gone', url: 'https://a.example.com/', archived: true }] });
    expect(await list()).toMatch(/<h3[^>]*>This organization has no external agents\.<\/h3>/);
    expect(section(await list({ archived: '1' }))).toMatch(/gone[\s\S]*Archived/);
  });
});

describe('the page of an external agent', () => {
  it('shows the full address, the route and the controls to a caller who can manage', async () => {
    const html = await detail();
    expect(html).toMatch(/<h1[^>]*>planner<\/h1>/);
    expect(html).toContain('https://agent.example.com:8443/private-name/run');
    expect(html).toContain('/agents/planner/ag-ui');
    expect(html).toContain('/ping');
    expect(html).toContain('data-testid="external-agent-disable"');
    expect(html).toContain('data-testid="external-agent-archive"');
    expect(html).toContain(`href="${AGENTS}/external/${AGENT}/edit"`);
    expect(html).not.toContain('Bind inbox');
    expect(html).not.toContain('href="http');
    expect(methods()).toEqual(['GetExternalAgent']);
  });

  it('shows no path and no control to a caller with only ReadAgents, also when mayI() would say yes', async () => {
    world({ mayManage: false });
    const html = await detail();
    expect(html).toContain('https://agent.example.com:8443<');
    expect(html).not.toContain('private-name');
    expect(html).not.toContain('/ping');
    expect(html).not.toContain('data-testid="external-agent-disable"');
    expect(html).not.toContain('data-testid="external-agent-archive"');
    expect(html).not.toContain('/edit"');
  });

  it('offers Enable for a disabled agent, and says that no call is permitted', async () => {
    const html = await detail(DISABLED);
    expect(html).toContain('data-testid="external-agent-enable"');
    expect(html).toContain('None. The gateway permits no call.');
  });

  it('has no control for an archived agent', async () => {
    world({ seeds: [{ id: AGENT, label: 'gone', url: 'https://a.example.com/', archived: true }] });
    const html = await detail();
    expect(html).toContain('Archived at');
    expect(html).not.toMatch(/data-testid="external-agent-(enable|disable|archive)"/);
    expect(html).toContain('An archived agent has no credential.');
    expect(html).not.toMatch(/data-testid="external-credential-(set|remove)"/);
    expect(html).not.toContain('/edit"');
    expect(await edit()).toContain('This agent is archived. It cannot change.');
  });

  const credentialWorld = (credentialSet: boolean, options: Partial<FakeExternalAgentsOptions> = {}): void => {
    world({ seeds: [{ id: AGENT, label: 'planner', url: 'https://a.example.com/', credentialSet }], ...options });
  };
  const credentialRow = (html: string): string | undefined => /data-testid="external-agent-credential-state"[^>]*>([^<]*)</.exec(html)?.[1];

  it('shows to each reader if a credential is set', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS_CREDENTIAL });
    credentialWorld(true, { mayManage: false });
    const html = await detail();
    expect(credentialRow(html)).toBe('Set');
    expect(html).not.toContain('data-testid="external-credential"');
    credentialWorld(false, { mayManage: false });
    expect(credentialRow(await detail())).toBe('Not set');
  });

  it('offers Set, or Replace and Remove', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS_CREDENTIAL });
    credentialWorld(false);
    const without = await detail();
    expect(without).toMatch(/data-testid="external-credential-set"[^>]*>Set credential</);
    expect(without).not.toContain('data-testid="external-credential-remove"');
    expect(without).toContain('No credential is set. A call of the gateway to this agent has no credential.');
    credentialWorld(true);
    const stored = await detail();
    expect(stored).toMatch(/data-testid="external-credential-set"[^>]*>Replace credential</);
    expect(stored).toMatch(/data-testid="external-credential-remove"[^>]*>Remove credential</);
    expect(stored).toContain('A credential is set. The gateway sends it with each call to this agent.');
    expect(stored).not.toContain('The operator did not set up credentials for external agents.');
  });

  it('says that credentials are not set up, and keeps Remove', async () => {
    credentialWorld(true);
    const html = await detail();
    expect(html).toContain('The operator did not set up credentials for external agents.');
    expect(html).not.toContain('data-testid="external-credential-set"');
    expect(html).toContain('data-testid="external-credential-remove"');
  });

  it('has no password field in the server markup', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS_CREDENTIAL });
    const html = await detail();
    expect(html).toContain('data-testid="external-credential-set"');
    expect(html).not.toMatch(/type="password"/);
  });

  it('shows the text of an agent as text only', async () => {
    world({ seeds: [{ id: AGENT, label: 'planner', description: '<img src=x> https://evil.example.com', url: 'https://a.example.com/' }] });
    const html = await detail();
    expect(html).not.toContain('<img');
    expect(html).toContain('&lt;img src=x&gt;');
    expect(html).not.toContain('href="https://evil');
  });

  it('gives the 403 page for an unknown id, and the 404 page for a bad segment and another organization', async () => {
    await expect(detail(NEW)).rejects.toThrow('called forbidden()');
    await expect(detail('external')).rejects.toThrow('called notFound()');
    world({}, { getExternalAgent: () => ({ agent: { agentPrn: agentPrn(OTHER_ORG, AGENT), orgPrn: organizationPrn(OTHER_ORG), label: 'x', url: 'https://a.example.com/' } }) });
    await expect(detail()).rejects.toThrow('called notFound()');
  });

  it('is not available, with no call, on a host with no agents.external', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry'] });
    expect(await detail()).toContain('Agents are not available');
    expect(await edit()).toContain('Agents are not available');
    expect(await register()).toContain('Agents are not available');
    expect(methods()).toEqual([]);
  });
});

describe('the observed state on the page of an external agent', () => {
  const seeded = (over: Partial<FakeExternalAgentSeed> = {}, options: Partial<FakeExternalAgentsOptions> = {}): void => {
    world({ seeds: [{ id: AGENT, label: 'planner', url: 'https://a.example.com/', ...over }], ...options });
  };
  const card = (html: string): string => {
    const from = html.slice(html.indexOf('data-testid="external-agent-observed"'));
    return from.slice(0, from.indexOf('</dl>'));
  };
  /** The inner markup of one row of the card, or `undefined` for a row that is absent. */
  const row = (html: string, testId: string): string | undefined => new RegExp(`data-testid="${testId}"[^>]*>(.*?)</dd>`).exec(card(html))?.[1];
  /** The value of a row that has a label and no test id. */
  const labelled = (html: string, label: string): string | undefined => new RegExp(`>${label}</dt><dd[^>]*>(.*?)</dd>`).exec(card(html))?.[1];
  const textOf = (inner: string | undefined): string | undefined => inner?.replace(/<p[\s\S]*<\/p>/, '');

  const probed = (reason: string): Partial<FakeExternalAgentSeed> => ({ reachability: AgentReachability.NOT_REACHABLE, reachabilityReason: reason, lastCheckTime: CHECK });
  const called = (credentialResult: AgentCredentialResult, credentialSet: boolean): Partial<FakeExternalAgentSeed> => ({ credentialResult, credentialSet, credentialCheckTime: CHECK });
  const UNKNOWN_CAUSE = 'The health check failed. This console does not know the cause.';

  it.each<[string, Partial<FakeExternalAgentSeed>, string, string]>([
    ['address-refused', probed('address-refused'), 'external-agent-reason', 'The gateway does not permit the address of this agent.'],
    ['dns-failed', probed('dns-failed'), 'external-agent-reason', 'The host name of the agent does not resolve.'],
    ['connect-failed', probed('connect-failed'), 'external-agent-reason', 'The connection to the agent failed.'],
    ['tls-failed', probed('tls-failed'), 'external-agent-reason', 'The TLS connection to the agent failed. Check its certificate.'],
    ['timeout', probed('timeout'), 'external-agent-reason', 'The agent did not answer in time.'],
    ['redirect', probed('redirect'), 'external-agent-reason', 'The health path answered with a redirect. The gateway does not follow it.'],
    ['http-100', probed('http-100'), 'external-agent-reason', 'The health path answered with the HTTP status 100.'],
    ['http-599', probed('http-599'), 'external-agent-reason', 'The health path answered with the HTTP status 599.'],
    ['http-999', probed('http-999'), 'external-agent-reason', UNKNOWN_CAUSE],
    ['http-4010', probed('http-4010'), 'external-agent-reason', UNKNOWN_CAUSE],
    ['a code that the console does not know', probed('<b>x</b>'), 'external-agent-reason', UNKNOWN_CAUSE],
    ['a code with the name of an object member', probed('constructor'), 'external-agent-reason', UNKNOWN_CAUSE],
    ['refused, a credential is set', called(AgentCredentialResult.REFUSED, true), 'external-agent-credential-result', 'The agent refused the credential of the gateway at the last call'],
    ['refused, none is set', called(AgentCredentialResult.REFUSED, false), 'external-agent-credential-result', 'The agent asks for a credential, and none is set'],
    ['accepted, a credential is set', called(AgentCredentialResult.ACCEPTED, true), 'external-agent-credential-result', 'The agent accepted the credential of the gateway at the last call'],
    ['accepted, none is set', called(AgentCredentialResult.ACCEPTED, false), 'external-agent-credential-result', 'The agent accepted the last call, and no credential is set'],
    ['not known', {}, 'external-agent-credential-result', 'Not known'],
  ])('says for %s', async (_label, seed, testId, sentence) => {
    seeded(seed);
    const html = await detail();
    expect(textOf(row(html, testId))).toBe(sentence);
    expect(html).not.toContain('<b>x');
  });

  it('shows no cause with no reason code', async () => {
    seeded({ reachability: AgentReachability.REACHABLE, lastCheckTime: CHECK });
    const html = await detail();
    expect(row(html, 'external-agent-status')).toContain('>Reachable<');
    expect(row(html, 'external-agent-reason')).toBeUndefined();
  });

  it('shows the time of the last check, of the last success and of the credential result', async () => {
    seeded({ ...probed('timeout'), lastSuccessTime: CHECK - 3600n, ...called(AgentCredentialResult.ACCEPTED, true), credentialCheckTime: CHECK - 60n });
    const html = await detail();
    expect(labelled(html, 'Last check')).toContain(`<time dateTime="${CHECK_ISO}"`);
    expect(labelled(html, 'Last success')).toContain('<time dateTime="2026-12-31T07:00:00Z"');
    expect(row(html, 'external-agent-credential-result')).toContain('<time dateTime="2026-12-31T07:59:00Z"');
    // The host has framework values, so the framework has a card of its own (SMA-1054).
    expect(html).toContain('data-testid="external-agent-framework"');
  });

  it('shows the two facts, also when the status shows only one', async () => {
    seeded({ ...probed('timeout'), ...called(AgentCredentialResult.REFUSED, true) });
    const html = await detail();
    expect(row(html, 'external-agent-status')).toContain('>Not reachable<');
    expect(textOf(row(html, 'external-agent-credential-result'))).toBe('The agent refused the credential of the gateway at the last call');
  });

  it('shows a dash for each time before the first check', async () => {
    seeded();
    const html = await detail();
    expect(row(html, 'external-agent-status')).toContain('>Not checked<');
    expect(labelled(html, 'Last check')).toBe('—');
    expect(labelled(html, 'Last success')).toBe('—');
    expect(card(html)).not.toContain('<time');
  });

  it('shows the same card to a caller with only ReadAgents', async () => {
    const seed = { ...probed('http-401'), ...called(AgentCredentialResult.REFUSED, true) };
    seeded(seed);
    const admin = card(await detail());
    seeded(seed, { mayManage: false });
    expect(card(await detail())).toBe(admin);
    expect(admin).toContain('The health path answered with the HTTP status 401.');
  });
});

// SMA-1069. This file has no `gateway` entry in PAIGASUS_SERVICES. agent-call-page.test.tsx has one.
describe('the call page with no gateway entry', () => {
  it('gives the explanation, with no field and no error', async () => {
    const html = markup(await CallPage({ params: Promise.resolve({ org: ORG, agent: AGENT }) }));
    expect(html).toContain('The gateway is not configured');
    expect(html).not.toContain('<textarea');
    expect(html).not.toContain('data-testid="page-error"');
  });
});

describe('the edit page and the register page', () => {
  it('fills the form with the values of the agent', async () => {
    const html = await edit();
    expect(html).toContain('value="https://agent.example.com:8443/private-name/run"');
    expect(html).toContain('value="/ping"');
    expect(html).not.toContain('id="external-agent-label"');
  });

  it('has the credential part of the register form only as a text, before hydration', async () => {
    const text = 'The operator did not set up credentials for external agents.';
    expect(await register()).toContain(text);
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS_CREDENTIAL });
    resetDiscoveryForTest();
    const html = await register();
    expect(html).toContain('data-testid="external-agent-form"');
    expect(html).not.toContain(text);
    expect(html).not.toContain('type="password"');
  });

  it('says nothing about the credential in the edit form before a change of the URL', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: CAPS_CREDENTIAL });
    world({ seeds: [{ id: AGENT, label: 'planner', url: 'https://a.example.com/', credentialSet: true }] });
    const html = await edit();
    expect(html).toContain('data-testid="external-agent-form"');
    expect(html).not.toMatch(/type="(password|radio)"/);
    expect(html).not.toMatch(/credential/i);
  });

  it('gives the 403 page, and never a form with a redacted address, to a caller with only ReadAgents', async () => {
    world({ mayManage: false });
    await expect(edit()).rejects.toThrow('called forbidden()');
  });

  it('gives the register form, and the 403 page to a caller without ManageExternalAgents', async () => {
    expect(await register()).toContain('data-testid="external-agent-form"');
    allow(false);
    await expect(register()).rejects.toThrow('called forbidden()');
  });
});

const INPUT = { orgId: ORG, label: ' helper ', description: '', url: ' https://helper.example.com/run ', entryPaths: ['interactive' as const], allowSystemMessages: false, healthPath: '' };
const registerWith = (over: Record<string, unknown> = {}) => actions.registerExternalAgentAction({ ...INPUT, ...over });

describe('registerExternalAgentAction', () => {
  it('sends the trimmed values with the protocol AG-UI, and returns the id', async () => {
    expect(await registerWith()).toEqual({ kind: 'registered', agentId: NEW });
    expect(lastRequest()).toMatchObject({
      orgPrn: organizationPrn(ORG),
      label: 'helper',
      url: 'https://helper.example.com/run',
      protocol: 1,
      protocolVersion: '',
      entryPaths: [1],
      allowSystemMessages: false,
    });
    // Absent: the host enables a new agent.
    expect((lastRequest() as { enabled?: boolean }).enabled).toBeUndefined();
  });

  it.each([
    ['label', { label: 'a b' }],
    ['description', { description: 'a\u0007b' }],
    ['url', { url: 'ftp://a.example.com' }],
    ['url', { url: 'https://a.example.com/?token=x' }],
    ['healthPath', { healthPath: 'ping' }],
    [null, { orgId: 'x' }],
    [null, { entryPaths: ['other'] }],
  ])('refuses a wrong %s with no call: %j', async (field, over) => {
    expect(await registerWith(over)).toEqual({ kind: 'invalid', field });
    expect(methods()).toEqual([]);
  });

  it.each([
    ['label', { label: 'MCP' }],
    ['url', { url: 'https://user:pw@a.example.com/' }],
    ['healthPath', { healthPath: '/a/../b' }],
    ['entryPaths', { entryPaths: ['inbox'] }],
  ])('names the field %s that the host refuses', async (field, over) => {
    expect(await registerWith(over)).toEqual({ kind: 'invalid', field });
    expect(methods()).toEqual(['RegisterExternalAgent']);
  });

  it('says that a hosted or an external agent holds the label', async () => {
    expect(await registerWith({ label: 'support' })).toMatchObject({ kind: 'failure', failure: 'name-taken' });
    expect(await registerWith({ label: 'Planner' })).toMatchObject({ kind: 'failure', failure: 'name-taken' });
    expect(await registerWith({ label: 'Support' })).toMatchObject({ kind: 'registered' });
  });

  it('says that the organization is at its limit', async () => {
    world({ limit: 2 });
    expect(await registerWith()).toMatchObject({ kind: 'failure', failure: 'limit-reached' });
  });

  it('gives no message of the host, and `unknown` for a lost answer', async () => {
    world(
      {},
      {
        registerExternalAgent: () => {
          throw new ConnectError('HOST-MESSAGE-4711', Code.Unavailable);
        },
      },
    );
    const result = await registerWith();
    expect(result).toMatchObject({ kind: 'failure', failure: 'unknown' });
    expect(JSON.stringify(result)).not.toContain('4711');
  });
});

describe('the changes of an agent', () => {
  it('sends only the changed fields, with the version', async () => {
    expect(await actions.updateExternalAgentAction({ agentPrn: PRN, version: '1', changes: { description: 'New' } })).toEqual({ kind: 'done' });
    const sent = lastRequest() as Record<string, unknown>;
    expect(sent).toMatchObject({ agentPrn: PRN, version: 1n, description: 'New' });
    for (const absent of ['url', 'healthPath', 'entryPaths', 'allowSystemMessages', 'protocol']) expect(sent[absent]).toBeUndefined();
    expect(await actions.updateExternalAgentAction({ agentPrn: PRN, version: '2', changes: { entryPaths: [], healthPath: '' } })).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ entryPaths: { paths: [] }, healthPath: '' });
  });

  it('gives `version-mismatch` for an old version, and names a refused field', async () => {
    expect(await actions.updateExternalAgentAction({ agentPrn: PRN, version: '7', changes: { description: 'x' } })).toMatchObject({ failure: 'version-mismatch' });
    expect(await actions.updateExternalAgentAction({ agentPrn: PRN, version: '1', changes: { url: 'https://u@a.example.com/' } })).toEqual({ kind: 'invalid', field: 'url' });
  });

  it('disables with no version, enables with one, and archives', async () => {
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: false })).toEqual({ kind: 'done' });
    expect((lastRequest() as { version?: bigint }).version).toBeUndefined();
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: true, version: '1' })).toMatchObject({ failure: 'version-mismatch' });
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: true, version: '2' })).toEqual({ kind: 'done' });
    expect(await actions.archiveExternalAgentAction(PRN)).toEqual({ kind: 'done' });
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: true })).toMatchObject({ failure: 'archived' });
  });

  it('refuses input of another shape with no call', async () => {
    const wrong = { kind: 'invalid', field: null };
    expect(await actions.archiveExternalAgentAction('not-a-prn')).toEqual(wrong);
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: 'yes' } as never)).toEqual(wrong);
    // 2^63: the contract has an int64.
    for (const version of ['-1', '', 'x', '9223372036854775808', '9999999999999999999']) {
      expect(await actions.updateExternalAgentAction({ agentPrn: PRN, version, changes: {} }), version).toEqual(wrong);
      expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: true, version }), version).toEqual(wrong);
    }
    expect(await actions.updateExternalAgentAction(null as never)).toEqual(wrong);
    expect(methods()).toEqual([]);
  });

  it('sends the largest version that the contract permits', async () => {
    expect(await actions.setExternalAgentEnabledAction({ agentPrn: PRN, enabled: true, version: '9223372036854775807' })).toMatchObject({ failure: 'version-mismatch' });
    expect(lastRequest()).toMatchObject({ version: 9223372036854775807n });
  });

  it('gives `forbidden` for a caller with only ReadAgents', async () => {
    world({ mayManage: false });
    expect(await actions.archiveExternalAgentAction(PRN)).toMatchObject({ kind: 'failure', failure: 'forbidden' });
    expect(await registerWith()).toMatchObject({ kind: 'failure', failure: 'forbidden' });
  });

  it('gives `relogin`, with no call, when there is no session or the host refuses the token', async () => {
    world(
      {},
      {
        archiveExternalAgent: () => {
          throw agentsError(Code.Unauthenticated, 'unauthenticated');
        },
      },
    );
    expect(await actions.archiveExternalAgentAction(PRN)).toEqual({ kind: 'relogin' });
    env.agents.externalCalls.length = 0;
    setRequestCookies({});
    expect(await actions.archiveExternalAgentAction(PRN)).toEqual({ kind: 'relogin' });
    expect(await registerWith()).toEqual({ kind: 'relogin' });
    expect(methods()).toEqual([]);
  });
});

// SMA-1045. The credential of an external agent.
const SECRET = 'canary-cred-4711';
const URL_NEW = 'https://moved.example.com/run';
const stored = (over: Partial<FakeExternalAgentsOptions> = {}): void => world({ seeds: [{ id: AGENT, label: 'planner', url: 'https://a.example.com/', credentialSet: true }], ...over });
const withUrl = (credential: unknown) => actions.updateExternalAgentAction({ agentPrn: PRN, version: '1', changes: { url: URL_NEW, credential } as never });
const setWith = (credential: string, version = '1') => actions.setExternalAgentCredentialAction({ agentPrn: PRN, version, credential });
const clearAt = (version: string) => actions.clearExternalAgentCredentialAction({ agentPrn: PRN, version });
const sentCredential = (): unknown => (lastRequest() as { credential?: unknown }).credential;

describe('the credential of an external agent', () => {
  it('trims a pasted credential', async () => {
    expect(await registerWith({ credential: ` ${SECRET}\r\n` })).toEqual({ kind: 'registered', agentId: NEW });
    expect(lastRequest()).toMatchObject({ credential: { bearer: SECRET } });
  });

  it.each(['', '  '])('sends no credential for the empty field %j', async (credential) => {
    expect(await registerWith({ credential })).toEqual({ kind: 'registered', agentId: NEW });
    expect(sentCredential()).toBeUndefined();
  });

  it.each([
    ['a space', 'Bearer abc'],
    ['a line end', 'a\nb'],
    ['a letter that is not ASCII', 'é'],
    ['4,097 bytes', 'x'.repeat(4097)],
  ])('refuses a wrong credential with no call: %s', async (_name, credential) => {
    const refused = { kind: 'invalid', field: 'credential' };
    expect(await registerWith({ credential })).toEqual(refused);
    expect(await withUrl({ kind: 'set', value: credential })).toEqual(refused);
    expect(await setWith(credential)).toEqual(refused);
    expect(methods()).toEqual([]);
  });

  it('refuses an empty value of a set or of a decision, and accepts 4,096 bytes', async () => {
    expect(await setWith('')).toEqual({ kind: 'invalid', field: 'credential' });
    expect(await withUrl({ kind: 'set', value: '  ' })).toEqual({ kind: 'invalid', field: 'credential' });
    expect(methods()).toEqual([]);
    expect(await setWith('x'.repeat(4096))).toEqual({ kind: 'done' });
  });

  it('sends the decision with the new URL', async () => {
    stored();
    expect(await withUrl({ kind: 'set', value: ` ${SECRET} ` })).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ url: URL_NEW, credentialChange: { case: 'newCredential', value: { bearer: SECRET } } });
    stored();
    expect(await withUrl({ kind: 'remove' })).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ url: URL_NEW, credentialChange: { case: 'removeCredential', value: true } });
  });

  it.each([{ kind: 'remove' }, { kind: 'set', value: SECRET }])('refuses a credential with no URL change, with no call: $kind', async (credential) => {
    const result = await actions.updateExternalAgentAction({ agentPrn: PRN, version: '1', changes: { description: 'x', credential } as never });
    expect(result).toEqual({ kind: 'invalid', field: 'credential' });
    expect(methods()).toEqual([]);
  });

  it('sets and removes with the version', async () => {
    expect(await setWith(SECRET)).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ agentPrn: PRN, version: 1n, credential: { bearer: SECRET } });
    expect(await clearAt('2')).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ agentPrn: PRN, version: 2n });
    expect(methods()).toEqual(['SetExternalAgentCredential', 'ClearExternalAgentCredential']);
    expect(await setWith(SECRET, '1')).toMatchObject({ failure: 'version-mismatch' });
    expect(await clearAt('1')).toMatchObject({ failure: 'version-mismatch' });
  });

  it('refuses input of another shape with no call', async () => {
    const wrong = { kind: 'invalid', field: null };
    expect(await actions.setExternalAgentCredentialAction({ agentPrn: PRN, version: '1', credential: 7 } as never)).toEqual(wrong);
    expect(await setWith(SECRET, 'x')).toEqual(wrong);
    expect(await actions.clearExternalAgentCredentialAction({ agentPrn: 'no', version: '1' })).toEqual(wrong);
    expect(await withUrl({ kind: 'other' })).toEqual(wrong);
    expect(methods()).toEqual([]);
  });

  it('says that the host did not store the credential', async () => {
    const fake = createFakeExternalAgents({ orgId: ORG, newId: () => NEW, seeds: [{ id: AGENT, label: 'planner', url: 'https://a.example.com/' }] });
    env.agents.setHandlers({
      ...fake,
      registerExternalAgent: (req) => fake.registerExternalAgent({ ...req, credential: undefined }),
      updateExternalAgent: (req) => fake.updateExternalAgent({ ...req, credentialChange: { case: undefined } }),
    });
    expect(await registerWith({ credential: SECRET })).toEqual({ kind: 'registered', agentId: NEW, credentialMissing: true });
    expect(await withUrl({ kind: 'set', value: SECRET })).toEqual({ kind: 'done', credentialMissing: true });
  });

  it.each([
    ['agent-credential-decision-required', Code.InvalidArgument, 'credential-decision-required'],
    ['agent-credential-not-configured', Code.FailedPrecondition, 'credential-not-configured'],
    ['agent-credential-sealing-failed', Code.Unavailable, 'credential-sealing-failed'],
    ['agent-credential-changed', Code.Aborted, 'credential-changed'],
  ])('names the refusal %s', async (reason, code, failure) => {
    world(
      {},
      {
        setExternalAgentCredential: () => {
          throw agentsError(code, reason);
        },
      },
    );
    expect(await setWith(SECRET)).toMatchObject({ kind: 'failure', failure });
  });

  it('never returns or logs the credential', async () => {
    const lines: string[] = [];
    // `inspect` also shows a value in an object or in the `cause` of an error. It shows bytes as numbers
    // only, so bytes become text.
    const textOf = (arg: unknown): string => {
      if (typeof arg === 'string') return arg;
      return arg instanceof Uint8Array ? Buffer.from(arg).toString() : inspect(arg, { depth: null });
    };
    const capture = (...args: unknown[]): boolean => {
      lines.push(args.map(textOf).join(' '));
      return true;
    };
    const fail = (): never => {
      throw new ConnectError(SECRET, Code.Unavailable);
    };
    world({}, { setExternalAgentCredential: fail, registerExternalAgent: fail, updateExternalAgent: fail });
    const spies = [
      vi.spyOn(process.stdout, 'write').mockImplementation(capture),
      vi.spyOn(process.stderr, 'write').mockImplementation(capture),
      ...(['log', 'info', 'warn', 'error', 'debug', 'trace'] as const).map((level) => vi.spyOn(console, level).mockImplementation(capture)),
    ];
    try {
      const results = [await setWith(SECRET), await registerWith({ credential: SECRET }), await withUrl({ kind: 'set', value: SECRET })];
      expect(methods()).toEqual(['SetExternalAgentCredential', 'RegisterExternalAgent', 'UpdateExternalAgent']);
      expect(JSON.stringify(results)).not.toContain(SECRET);
      // The spies see the log lines of the three failed calls, so an absent value says something.
      expect(lines.filter((line) => line.includes('agents.call_failed'))).toHaveLength(3);
      expect(lines.join('\n')).not.toContain(SECRET);
    } finally {
      for (const spy of spies) spy.mockRestore();
    }
  });

  it('gives `relogin`, with no call, when there is no session', async () => {
    setRequestCookies({});
    expect(await setWith(SECRET)).toEqual({ kind: 'relogin' });
    expect(await clearAt('1')).toEqual({ kind: 'relogin' });
    expect(methods()).toEqual([]);
  });

  it.each([
    [true, true, true],
    [true, false, false],
    [false, true, false],
  ])('gives canSetCredential for the right %s and the capability %s', async (mayManage, capability, expected) => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: capability ? [...CAPS, 'agents.external.credential'] : CAPS });
    stored({ mayManage });
    expect(await loadExternalAgent({ orgId: ORG, agentId: AGENT })).toMatchObject({ kind: 'ok', canSetCredential: expected, agent: { credentialSet: true } });
  });
});

// SMA-1054. The framework of an external agent: detected, declared and unknown.
const NOTE = 'The detected value is a hint from signals of the agent. It is not verified.';
const HOSTILE = '<img src=x onerror=alert(1)><script>alert(2)</script>';
/** 2026-12-30T08:00:00Z. */
const FIRST_REPORT = 1_798_617_600n;
const DETECTION = {
  framework: 'strands',
  version: '1.2.3',
  confidence: AgentFrameworkConfidence.HIGH,
  firstTime: FIRST_REPORT,
  lastTime: CHECK,
  evidence: [{ signal: AgentFrameworkSignal.PROBE, ruleId: 'strands.ping-body', value: 'Strands/1.2', observeTime: CHECK }],
};
const framework = (over: Partial<FakeExternalAgentSeed> = {}, options: Partial<FakeExternalAgentsOptions> = {}): void =>
  world({ seeds: [{ id: AGENT, label: 'planner', url: 'https://agent.example.com/run', detection: DETECTION, ...over }], ...options });
const declare = (name: string, version = '1') => actions.setExternalAgentFrameworkAction({ agentPrn: PRN, version, change: { kind: 'set', name } });
const undeclare = (version: string) => actions.setExternalAgentFrameworkAction({ agentPrn: PRN, version, change: { kind: 'clear' } });
const card = (html: string): string => html.slice(html.indexOf('data-testid="external-agent-framework"'));
const text = (html: string): string => html.replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ');

describe('the framework of an external agent', () => {
  it('shows the detected value with "detected" and the confidence in the table', async () => {
    framework();
    const external = text(section(await list()));
    expect(external).toContain('Strands');
    expect(external).toContain('detected, high confidence');
    expect(external).toContain(NOTE);
  });

  it('shows the detected value, the version, the confidence, the evidence and the note on the page', async () => {
    framework();
    const html = text(card(await detail()));
    for (const part of [
      'Strands',
      'detected, high confidence',
      '1.2.3',
      'High',
      'Answer of a fixed path of the agent',
      'strands.ping-body',
      'Strands/1.2',
      '31 Dec 2026, 08:00 UTC',
      '30 Dec 2026, 08:00 UTC',
      NOTE,
    ]) {
      expect(html).toContain(part);
    }
    expect(html).toContain('No earlier value.');
  });

  it('shows the earlier detected values', async () => {
    framework({ history: [{ framework: 'langgraph', version: '0.4', confidence: AgentFrameworkConfidence.LOW, firstTime: FIRST_REPORT, lastTime: FIRST_REPORT }] });
    const html = text(card(await detail()));
    expect(html).toContain('LangGraph');
    expect(html).toContain('0.4');
    expect(html).toContain('Low');
    expect(html).not.toContain('No earlier value.');
  });

  it('shows the declared value as "set by an admin", and keeps the detected value on the page; a clear shows the detected value again', async () => {
    framework();
    expect(await declare('LangGraph fork')).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ agentPrn: PRN, version: 1n, framework: 'LangGraph fork' });

    let external = text(section(await list()));
    expect(external).toContain('LangGraph fork');
    expect(external).toContain('set by an admin');
    expect(external).not.toContain('detected, high');
    let html = text(card(await detail()));
    expect(html).toContain('LangGraph fork');
    expect(html).toContain('set by an admin');
    expect(html).toContain('Strands');
    expect(html).toContain('strands.ping-body');

    expect(await undeclare('2')).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ version: 2n, framework: '' });
    external = text(section(await list()));
    expect(external).toContain('detected, high confidence');
    expect(external).not.toContain('set by an admin');
    html = text(card(await detail()));
    expect(html).not.toContain('LangGraph fork');
    expect(html).not.toContain('set by an admin');
  });

  it('shows each evidence value, rule and version of the agent side as plain text', async () => {
    framework({
      detection: { ...DETECTION, version: HOSTILE, evidence: [{ signal: AgentFrameworkSignal.USER_AGENT, ruleId: HOSTILE, value: HOSTILE }] },
      history: [{ framework: HOSTILE, version: HOSTILE }],
    });
    const html = await detail();
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<script');
    expect(card(html)).toContain('<bdi>&lt;img src=x onerror=alert(1)&gt;&lt;script&gt;alert(2)&lt;/script&gt;</bdi>');
    expect(html).not.toContain('href="http');
  });

  it('shows a declared value with HTML as plain text, in the table and on the page', async () => {
    framework({ declaredFramework: HOSTILE });
    for (const html of [await list(), await detail()]) {
      expect(html).not.toContain('<img');
      expect(html).not.toContain('<script');
      expect(html).toContain('&lt;img src=x onerror=alert(1)&gt;');
    }
  });

  it('says why a value is unknown with no report, and what a person can do', async () => {
    framework({ detection: undefined });
    expect(text(section(await list()))).toContain('unknown');
    const html = text(card(await detail()));
    expect(html).toContain('The agent host has no detection result for this agent since its registration or its last change of the URL.');
    expect(html).toContain('A user who can manage external agents can set the value by hand.');
    expect(html).toContain(NOTE);
    // Detection from model calls does not exist (SMA-1053), so the page promises none.
    expect(html).not.toMatch(/model call|through the gateway/i);
  });

  it('says why a value is unknown when the last report identified no framework', async () => {
    framework({ detection: { framework: 'unknown', lastTime: CHECK } });
    const html = text(card(await detail()));
    expect(html).toContain('The last detection report did not identify a framework.');
    expect(html).toContain('A user who can manage external agents can set the value by hand.');
    expect(html).not.toContain('detected,');
  });

  it('offers set and clear to a caller who can manage', async () => {
    framework();
    let html = await detail();
    expect(html).toContain('data-testid="external-framework-set"');
    expect(html).not.toContain('data-testid="external-framework-clear"');
    framework({ declaredFramework: 'helikon' });
    html = await detail();
    expect(html).toContain('data-testid="external-framework-clear"');
    expect(text(card(html))).toContain('Helikon');
  });

  it('has no override control for a caller without ManageExternalAgents', async () => {
    framework({ declaredFramework: 'helikon' }, { mayManage: false });
    const html = await detail();
    expect(text(card(html))).toContain('set by an admin');
    expect(html).not.toMatch(/data-testid="external-framework-(set|clear)"/);
    expect(await declare('strands')).toMatchObject({ kind: 'failure', failure: 'forbidden' });
  });

  it('has no override control for an archived agent', async () => {
    framework({ archived: true, detection: undefined });
    const html = await detail();
    expect(html).not.toMatch(/data-testid="external-framework-(set|clear)"/);
    expect(text(card(html))).not.toContain('set the value by hand');
  });

  it('works with an older agent host: the framework is unknown, with no card and no control', async () => {
    framework({}, { frameworks: false });
    const external = text(section(await list()));
    expect(external).toContain('unknown');
    expect(external).not.toContain(NOTE);
    const html = await detail();
    expect(html).toContain('data-testid="external-agent-observed"');
    expect(html).toContain('>unknown<');
    expect(html).not.toContain('external-agent-framework');
    expect(html).not.toMatch(/external-framework-(set|clear)/);
  });

  it('gives a clear result when a host has no SetDeclaredFramework', async () => {
    framework({}, { frameworks: false });
    expect(await declare('strands')).toMatchObject({ kind: 'failure', failure: 'framework-not-supported' });
  });

  it('gives `version-mismatch` after a change of another admin, and `archived`', async () => {
    framework();
    expect(await declare('helikon')).toEqual({ kind: 'done' });
    expect(await declare('strands', '1')).toMatchObject({ failure: 'version-mismatch' });
    expect(await undeclare('1')).toMatchObject({ failure: 'version-mismatch' });
    await actions.archiveExternalAgentAction(PRN);
    expect(await declare('strands', '2')).toMatchObject({ failure: 'archived' });
  });

  it('trims a name, and refuses a wrong name with no call', async () => {
    framework();
    const refused = { kind: 'invalid', field: 'framework' };
    for (const name of ['', '   ', 'x'.repeat(65), 'a\nb']) expect(await declare(name), JSON.stringify(name)).toEqual(refused);
    expect(methods()).toEqual([]);
    expect(await declare(`  ${'\u{1F600}'.repeat(64)} `)).toEqual({ kind: 'done' });
    expect(lastRequest()).toMatchObject({ framework: '\u{1F600}'.repeat(64) });
  });

  it('refuses input of another shape with no call', async () => {
    const wrong = { kind: 'invalid', field: null };
    expect(await actions.setExternalAgentFrameworkAction({ agentPrn: PRN, version: '1', change: { kind: 'x' } } as never)).toEqual(wrong);
    expect(await actions.setExternalAgentFrameworkAction({ agentPrn: 'no', version: '1', change: { kind: 'clear' } })).toEqual(wrong);
    expect(await undeclare('x')).toEqual(wrong);
    expect(methods()).toEqual([]);
  });

  it('shows the name with no source mark for a source of a newer host', async () => {
    world(
      {},
      {
        getExternalAgent: () => ({
          agent: { agentPrn: PRN, orgPrn: organizationPrn(ORG), label: 'planner', url: 'https://a.example.com/', effectiveFramework: { framework: 'strands', source: 99 as never } },
        }),
      },
    );
    const html = text(card(await detail()));
    expect(html).toContain('Strands');
    expect(html).not.toContain('set by an admin');
    expect(html).not.toContain('detected,');
  });

  it('shows "Unknown" for a confidence of a newer host, not "None"', async () => {
    framework({ detection: { ...DETECTION, confidence: 99 as never } });
    const html = text(card(await detail()));
    expect(html).toContain('Confidence Unknown');
    expect(html).not.toContain('confidence');
  });
});
