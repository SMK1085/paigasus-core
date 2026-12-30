// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/agents/[agent], with the REAL discovery(), myScopes() and agentClient(), a fake
// agent host and a fake IAM. forbidden() and notFound() of next/navigation are MOCKED, so a case
// asserts the SPECIFIC call.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { InboxAccess } from '@paigasus/sdk/agents';
import { agentPrn } from '../../lib/agent-prn';
import { operatorHost } from './host-fake';
import { flightOf, operatedInbox } from './operator-support';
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
  useRouter: () => ({ refresh: vi.fn() }),
}));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

const { default: AgentDetailPage } = await import('../../app/(console)/orgs/[org]/agents/[agent]/page');

const ORG = '0190a100-0000-7000-8000-00000000000a';
const OTHER_ORG = '0190a100-0000-7000-8000-00000000000b';
const AGENT = '0190a100-0000-7000-8000-0000000000a1';
const PRINCIPAL_1 = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
const PRINCIPAL_2 = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e2';
// 2023-11-14T22:13:20Z
const T = { seconds: 1_700_000_000n, nanos: 0 };

type SentRequest = { agentPrn: string; pageSize: number; pageToken: string };

let env: IntegrationEnv;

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
  env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry'] });
  env.agents.setHandlers({});
  env.agents.registryCalls.length = 0;
  env.agents.operatorCalls.length = 0;
  env.iam.setHandlers({});
});
afterEach(() => {
  resetDiscoveryForTest();
});

async function renderPage(org: string = ORG, agentId: string = AGENT, query: Record<string, string | string[] | undefined> = {}): Promise<string> {
  const element = await AgentDetailPage({ params: Promise.resolve({ org, agent: agentId }), searchParams: Promise.resolve(query) });
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

function agent(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    agentPrn: agentPrn(ORG, AGENT),
    orgPrn: organizationPrn(ORG),
    name: 'support',
    model: 'claude-sonnet-5-5',
    instructions: 'Be kind.',
    tools: ['search'],
    version: 4n,
    createTime: T,
    updateTime: T,
    egressDomains: ['example.com'],
    context: { promptCache: 2, overheadBudgetTokens: 2000, compaction: 1, verbatimRuns: 3, summaryMaxTokens: 1500 },
    ...over,
  };
}

function inbox(id: string, principalPrn: string): Record<string, unknown> {
  return { inboxPrn: `prn:pgs:agents::${ORG}:inbox/${id}`, agentPrn: agentPrn(ORG, AGENT), principalPrn, createTime: T };
}

const methods = (): string[] => env.agents.registryCalls.map((call) => call.method);

describe('the agent detail page', () => {
  it('shows the definition and the inboxes', async () => {
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent() }),
      listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1), inbox('0190a1e0-0000-7000-8000-000000000002', PRINCIPAL_2)] }),
    });

    const html = await renderPage();

    for (const text of ['claude-sonnet-5-5', 'Be kind.', 'search', 'example.com', 'Five minutes', 'Summarize', PRINCIPAL_1, PRINCIPAL_2]) expect(html).toContain(text);
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">14 Nov 2023, 22:13 UTC</time>');
    // compact_at_tokens is absent.
    expect(html).toContain('Compact at (tokens)</dt><dd class="min-w-0 break-words">Default<');
    expect(methods()).toEqual(['GetAgent', 'ListInboxes']);
    const request = env.agents.registryCalls[0]?.request as SentRequest;
    expect(request.agentPrn).toBe(agentPrn(ORG, AGENT));
    expect((env.agents.registryCalls[1]?.request as SentRequest).pageSize).toBe(50);
  });

  it('has the trail Home, organization, Agents, agent, and one h1', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [] }) });
    const html = await renderPage();
    const trail = html.slice(html.indexOf('aria-label="Breadcrumb"'), html.indexOf('</nav>'));
    // The links of ZoneLink have no zone prefix here: the real Next link adds it.
    expect(trail).toContain('<a href="/overview"><span class="[unicode-bidi:isolate]">Home</span></a>');
    expect(trail).toContain(`<a href="/orgs/${ORG}"><span class="[unicode-bidi:isolate]">${ORG}</span></a>`);
    expect(trail).toContain(`<a href="/orgs/${ORG}/agents"><span class="[unicode-bidi:isolate]">Agents</span></a>`);
    expect(trail).toContain('><span class="[unicode-bidi:isolate]">support</span></span></li></ol>');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
  });

  it('keeps the organization path for the link after a bind', async () => {
    env.iam.setHandlers({ 'authz.isAuthorized': () => ({ allowed: true, determiningPolicies: [], reason: '' }) });
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [] }) });
    const flight = await flightOf(await AgentDetailPage({ params: Promise.resolve({ org: ORG, agent: AGENT }), searchParams: Promise.resolve({}) }));
    expect(flight.text).toContain(`"orgHref":"/agents/orgs/${ORG}"`);
  });

  it('says "No tools" and "No domains" for an agent with neither', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent({ tools: [], egressDomains: [] }) }), listInboxes: () => ({ inboxes: [] }) });
    const html = await renderPage();
    expect(html).toContain('No tools');
    expect(html).toContain('No domains');
  });

  it('says so when the agent has no inboxes', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [] }) });
    expect(await renderPage()).toMatch(/<h3[^>]*>This agent has no inboxes\.<\/h3>/);
  });

  it('shows the definition and a section error when ListInboxes fails', async () => {
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent() }),
      listInboxes: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('claude-sonnet-5-5');
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text');
  });

  it('offers the first page for an inbox page token that the host refuses', async () => {
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent() }),
      listInboxes: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage(ORG, AGENT, { pageToken: 'stale' });
    expect(html).toContain('claude-sonnet-5-5');
    expect(html).toContain('This page link is not valid any more.');
    expect(html).toContain(`href="/agents/orgs/${ORG}/agents/${AGENT}"`);
    expect(html).not.toContain('data-testid="section-error"');
    expect((env.agents.registryCalls[1]?.request as SentRequest).pageToken).toBe('stale');
  });

  it('links to the next page of inboxes, and to the first page when the URL has a token', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1)], nextPageToken: 'abc' }) });
    const first = await renderPage();
    expect(first).toContain(`href="/agents/orgs/${ORG}/agents/${AGENT}?pageToken=abc"`);
    expect(first).not.toContain('First page');
    const later = await renderPage(ORG, AGENT, { pageToken: 'xyz' });
    expect(later).toContain('First page');
  });

  it('calls notFound(), and shows no agent text, for an agent of another organization', async () => {
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent({ orgPrn: organizationPrn(OTHER_ORG), name: 'secret-agent-name', instructions: 'secret instructions' }) }),
      listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1)] }),
    });
    await expect(renderPage()).rejects.toThrow('called notFound()');
    expect(notFoundMock).toHaveBeenCalledTimes(1);
    // The check comes before ListInboxes.
    expect(methods()).toEqual(['GetAgent']);
  });

  it('shows the definition and a section error, never forbidden(), when ListInboxes answers PermissionDenied', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry', 'agents.operations'] });
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent() }),
      listInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
      ...operatorHost({ inboxes: [] }),
    });
    const html = await renderPage();
    expect(html).toContain('claude-sonnet-5-5');
    expect(html).toContain('data-testid="section-error"');
    expect(forbiddenMock).not.toHaveBeenCalled();
    // A refused list gives no inbox to open, so the page asks no operator call.
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('calls notFound() when the answer names another agent of the same organization', async () => {
    env.agents.setHandlers({
      getAgent: () => ({ agent: agent({ agentPrn: agentPrn(ORG, '0190a100-0000-7000-8000-0000000000a2'), name: 'other-agent-name' }) }),
      listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1)] }),
    });
    await expect(renderPage()).rejects.toThrow('called notFound()');
    expect(methods()).toEqual(['GetAgent']);
  });

  it('writes no log line, and shows no agent text, for an agent of another organization', async () => {
    const written: string[] = [];
    vi.spyOn(process.stdout, 'write').mockImplementation((chunk) => {
      written.push(String(chunk));
      return true;
    });
    env.agents.setHandlers({ getAgent: () => ({ agent: agent({ orgPrn: organizationPrn(OTHER_ORG), name: 'secret-agent-name', instructions: 'secret instructions' }) }) });
    try {
      await expect(renderPage()).rejects.toThrow('called notFound()');
    } finally {
      vi.restoreAllMocks();
    }
    const log = written.join('');
    expect(log).not.toContain('secret-agent-name');
    expect(log).not.toContain('secret instructions');
    expect(log).not.toContain('agents.call_failed');
  });

  it('calls forbidden() for an unknown agent id', async () => {
    // No handler: the fake answers PermissionDenied with the reason `forbidden`, as the host does.
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
    expect(notFoundMock).not.toHaveBeenCalled();
  });

  it('shows the error state for an unavailable host', async () => {
    env.agents.setHandlers({
      getAgent: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text');
  });

  it('renders instructions as literal text in an element that keeps line breaks', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent({ instructions: '<img src=x onerror=alert(1)>\nline 2' }) }), listInboxes: () => ({ inboxes: [] }) });
    const html = await renderPage();
    expect(html).not.toContain('<img');
    expect(html).toContain('<div class="whitespace-pre-wrap break-words">&lt;img src=x onerror=alert(1)&gt;\nline 2</div>');
  });

  it('shows the archived badge and the archive time', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent({ archiveTime: { seconds: 1_700_086_400n, nanos: 0 } }) }), listInboxes: () => ({ inboxes: [] }) });
    const html = await renderPage();
    expect(html).toContain('Archived');
    expect(html).toContain('15 Nov 2023, 22:13 UTC');
  });

  it('says that agents are not available, with no call, when the host has no registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: [] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).toContain('The agent host does not answer, or its version is too old for this page. If this continues, ask your administrator.');
    expect(html).not.toContain('Try again');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('calls notFound(), with no call, for a path segment that is not a UUID', async () => {
    await expect(renderPage('not-a-uuid')).rejects.toThrow('called notFound()');
    await expect(renderPage(ORG, 'not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.registryCalls).toEqual([]);
  });

  describe('with agents.operations', () => {
    const ID_1 = '0190a1e0-0000-7000-8000-000000000001';
    const ID_2 = '0190a1e0-0000-7000-8000-000000000002';
    const ID_3 = '0190a1e0-0000-7000-8000-000000000003';
    const PRINCIPAL_3 = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e3';
    const OWNER = InboxAccess.OWNER;
    const ADMIN = InboxAccess.ADMIN;
    const SERVICE_ACCOUNT = InboxAccess.ADMIN_SERVICE_ACCOUNT;
    const row = (id: string, principal: string, access: InboxAccess): Record<string, unknown> =>
      operatedInbox({ inboxPrn: `prn:pgs:agents::${ORG}:inbox/${id}`, agentPrn: agentPrn(ORG, AGENT), principalPrn: principal, access });
    const link = (id: string, principal: string): string => `<a href="/agents/orgs/${ORG}/inboxes/${id}">${principal}</a>`;
    const listed = [inbox(ID_1, PRINCIPAL_1), inbox(ID_2, PRINCIPAL_2), inbox(ID_3, PRINCIPAL_3)];
    const serve = (visible: Record<string, unknown>[]): void => {
      env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: listed }), ...operatorHost({ inboxes: visible }) });
    };
    const operatedCalls = (): { agentPrn: string; needsAttention: boolean; orgPrn: string; pageSize: number; pageToken: string }[] =>
      env.agents.operatorCalls.filter((call) => call.method === 'ListOperatedInboxes').map((call) => call.request as never);

    beforeEach(() => {
      env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry', 'agents.operations'] });
    });

    it('makes exactly one call, for this agent, with a page size of 2', async () => {
      serve([row(ID_1, PRINCIPAL_1, OWNER)]);
      await renderPage();
      expect(operatedCalls()).toEqual([expect.objectContaining({ agentPrn: agentPrn(ORG, AGENT), needsAttention: false, orgPrn: organizationPrn(ORG), pageSize: 2, pageToken: '' })]);
    });

    it('links only the own inbox of a caller who is not an admin (a caller with ReadAgents lists three)', async () => {
      serve([row(ID_2, PRINCIPAL_2, OWNER)]);
      const html = await renderPage();
      expect(html).toContain(link(ID_2, PRINCIPAL_2));
      for (const [id, principal] of [
        [ID_1, PRINCIPAL_1],
        [ID_3, PRINCIPAL_3],
      ] as const) {
        expect(html).toContain(principal);
        expect(html).not.toContain(`/inboxes/${id}`);
      }
    });

    it('links no inbox for an org_admin-like caller with ReadAgents who has no own inbox and no admin access', async () => {
      serve([]);
      const html = await renderPage();
      expect(html).toContain(PRINCIPAL_1);
      expect(html).not.toContain('/inboxes/');
    });

    it('links every inbox for an admin who has no own inbox', async () => {
      serve([row(ID_1, PRINCIPAL_1, ADMIN), row(ID_2, PRINCIPAL_2, ADMIN), row(ID_3, PRINCIPAL_3, ADMIN)]);
      const html = await renderPage();
      for (const [id, principal] of [
        [ID_1, PRINCIPAL_1],
        [ID_2, PRINCIPAL_2],
        [ID_3, PRINCIPAL_3],
      ] as const)
        expect(html).toContain(link(id, principal));
      expect(operatedCalls()).toHaveLength(1);
    });

    it('links every inbox for an admin who owns the first inbox', async () => {
      serve([row(ID_1, PRINCIPAL_1, OWNER), row(ID_2, PRINCIPAL_2, ADMIN), row(ID_3, PRINCIPAL_3, ADMIN)]);
      const html = await renderPage();
      for (const [id, principal] of [
        [ID_1, PRINCIPAL_1],
        [ID_2, PRINCIPAL_2],
        [ID_3, PRINCIPAL_3],
      ] as const)
        expect(html).toContain(link(id, principal));
    });

    it('links the only inbox of an admin whose own inbox is the only one', async () => {
      env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [inbox(ID_1, PRINCIPAL_1)] }), ...operatorHost({ inboxes: [row(ID_1, PRINCIPAL_1, OWNER)] }) });
      expect(await renderPage()).toContain(link(ID_1, PRINCIPAL_1));
    });

    it('links every inbox when a row is the inbox of a service account that the admin may read', async () => {
      serve([row(ID_1, PRINCIPAL_1, SERVICE_ACCOUNT), row(ID_2, PRINCIPAL_2, ADMIN)]);
      const html = await renderPage();
      for (const [id, principal] of [
        [ID_1, PRINCIPAL_1],
        [ID_2, PRINCIPAL_2],
        [ID_3, PRINCIPAL_3],
      ] as const)
        expect(html).toContain(link(id, principal));
    });

    it('shows the rows with no link, and the page, when ListOperatedInboxes fails', async () => {
      env.agents.setHandlers({
        getAgent: () => ({ agent: agent() }),
        listInboxes: () => ({ inboxes: [inbox(ID_1, PRINCIPAL_1)] }),
        listOperatedInboxes: () => {
          throw new ConnectError('down', Code.Unavailable);
        },
      });
      const html = await renderPage();
      expect(html).toContain(PRINCIPAL_1);
      expect(html).not.toContain('/inboxes/');
      expect(html).not.toContain('data-testid="page-error"');
    });

    it('makes no call to OperatorService for an agent with no inbox', async () => {
      env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [] }) });
      await renderPage();
      expect(env.agents.operatorCalls).toEqual([]);
    });
  });

  describe('the Bind inbox button', () => {
    const BUTTON = /<button[^>]*data-testid="bind-inbox"[^>]*>Bind inbox<\/button>/;
    const serve = (over: Record<string, unknown> = {}): void => {
      env.agents.setHandlers({ getAgent: () => ({ agent: agent(over) }), listInboxes: () => ({ inboxes: [] }) });
    };

    // The host of these cases has agents.registry only, so no agents.authoring.
    it('shows with agents.registry and ManageAgents, and asks IAM about the organization', async () => {
      const asked: [string, string][] = [];
      env.iam.setHandlers({
        'authz.isAuthorized': (req) => {
          asked.push([req.action, req.resourcePrn]);
          return { allowed: true, determiningPolicies: [], reason: '' };
        },
      });
      serve();
      expect(await renderPage()).toMatch(BUTTON);
      expect(asked).toEqual([['ManageAgents', organizationPrn(ORG)]]);
    });

    it('is hidden without ManageAgents', async () => {
      env.iam.setHandlers({ 'authz.isAuthorized': () => ({ allowed: false, determiningPolicies: [], reason: '' }) });
      serve();
      expect(await renderPage()).not.toMatch(BUTTON);
    });

    it('is hidden for an archived agent', async () => {
      serve({ archiveTime: T });
      expect(await renderPage()).not.toMatch(BUTTON);
    });

    it('shows when ListInboxes fails', async () => {
      env.agents.setHandlers({
        getAgent: () => ({ agent: agent() }),
        listInboxes: () => {
          throw new ConnectError('down', Code.Unavailable);
        },
      });
      expect(await renderPage()).toMatch(BUTTON);
    });

    it('costs no ListServiceAccounts call for the render of the page', async () => {
      env.iam.calls.length = 0;
      serve();
      await renderPage();
      expect(env.iam.callsTo('serviceAccounts.listServiceAccounts')).toEqual([]);
    });
  });

  it('shows the inboxes as text, with no link, for a host with only agents.registry', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1)] }) });
    const html = await renderPage();
    expect(html).toContain(PRINCIPAL_1);
    expect(html).not.toContain('/inboxes/');
  });
});
