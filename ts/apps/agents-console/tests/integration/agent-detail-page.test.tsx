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
import { agentPrn } from '../../lib/agent-prn';
import { operatorHost } from './host-fake';
import { operatedInbox } from './operator-support';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { forbiddenMock, notFoundMock } = vi.hoisted(() => ({
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), forbidden: forbiddenMock, notFound: notFoundMock, usePathname: () => '/orgs' }));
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
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z">2023-11-14 22:13 UTC</time>');
    // compact_at_tokens is absent.
    expect(html).toContain('Compact at (tokens)</dt><dd class="min-w-0 break-words">Default<');
    expect(methods()).toEqual(['GetAgent', 'ListInboxes']);
    const request = env.agents.registryCalls[0]?.request as SentRequest;
    expect(request.agentPrn).toBe(agentPrn(ORG, AGENT));
    expect((env.agents.registryCalls[1]?.request as SentRequest).pageSize).toBe(50);
  });

  it('says "No tools" and "No domains" for an agent with neither', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent({ tools: [], egressDomains: [] }) }), listInboxes: () => ({ inboxes: [] }) });
    const html = await renderPage();
    expect(html).toContain('No tools');
    expect(html).toContain('No domains');
  });

  it('says so when the agent has no inboxes', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [] }) });
    expect(await renderPage()).toContain('This agent has no inboxes.');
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
    expect(html).toContain('2023-11-15 22:13 UTC');
  });

  it('says that agents are not available, with no call, when the host has no registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: [] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).toContain('The agent host does not answer, or its version is too old for this page. If this continues, ask your administrator.');
    expect(html).not.toContain('Try again');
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
    const row = (id: string, principal: string): Record<string, unknown> =>
      operatedInbox({ inboxPrn: `prn:pgs:agents::${ORG}:inbox/${id}`, agentPrn: agentPrn(ORG, AGENT), principalPrn: principal, access: 1 });
    const link = (id: string, principal: string): string => `<a href="/agents/orgs/${ORG}/inboxes/${id}">${principal}</a>`;

    beforeEach(() => {
      env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: ['agents.registry', 'agents.operations'] });
    });

    it('links each inbox that the caller may open, and asks for the inboxes of this agent, all of them', async () => {
      env.agents.setHandlers({
        getAgent: () => ({ agent: agent() }),
        listInboxes: () => ({ inboxes: [inbox(ID_1, PRINCIPAL_1)] }),
        ...operatorHost({ inboxes: [row(ID_1, PRINCIPAL_1)] }),
      });
      const html = await renderPage();
      expect(html).toContain(link(ID_1, PRINCIPAL_1));
      const sent = env.agents.operatorCalls.filter((call) => call.method === 'ListOperatedInboxes').map((call) => call.request as { agentPrn: string; needsAttention: boolean; orgPrn: string });
      expect(sent).toEqual([expect.objectContaining({ agentPrn: agentPrn(ORG, AGENT), needsAttention: false, orgPrn: organizationPrn(ORG) })]);
    });

    it('shows a plain principal, with no link, for an inbox that an org_admin may list and may not open', async () => {
      // ReadAgents lists both inboxes. The caller owns one. GetOperatedInbox refuses the other.
      env.agents.setHandlers({
        getAgent: () => ({ agent: agent() }),
        listInboxes: () => ({ inboxes: [inbox(ID_1, PRINCIPAL_1), inbox(ID_2, PRINCIPAL_2)] }),
        ...operatorHost({ inboxes: [row(ID_1, PRINCIPAL_1)] }),
      });
      const html = await renderPage();
      expect(html).toContain(link(ID_1, PRINCIPAL_1));
      expect(html).toContain(PRINCIPAL_2);
      expect(html).not.toContain(link(ID_2, PRINCIPAL_2));
      expect(html).not.toContain(`/inboxes/${ID_2}`);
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

  it('shows the inboxes as text, with no link, for a host with only agents.registry', async () => {
    env.agents.setHandlers({ getAgent: () => ({ agent: agent() }), listInboxes: () => ({ inboxes: [inbox('0190a1e0-0000-7000-8000-000000000001', PRINCIPAL_1)] }) });
    const html = await renderPage();
    expect(html).toContain(PRINCIPAL_1);
    expect(html).not.toContain('/inboxes/');
  });
});
