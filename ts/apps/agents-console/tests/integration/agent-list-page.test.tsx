// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the agents of one organization, with the REAL discovery(), myScopes() and
// agentClient(), a fake agent host and a fake IAM. next/navigation's forbidden() and notFound() are
// MOCKED, so a case asserts the SPECIFIC call.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { agentPrn } from '../../lib/agent-prn';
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

const { default: AgentListPage } = await import('../../app/(console)/orgs/[org]/page');

const ORG = '0190a100-0000-7000-8000-00000000000a';
const AGENT_1 = '0190a100-0000-7000-8000-0000000000a1';
const AGENT_2 = '0190a100-0000-7000-8000-0000000000a2';
const PRINCIPAL = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';
// 2023-11-14T22:13:20Z
const UPDATED = { seconds: 1_700_000_000n, nanos: 0 };

/** The fields of the ListAgents request that these cases read. The fake keeps the request as `unknown`. */
type SentRequest = { includeArchived: boolean; pageToken: string };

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
  env.iam.setHandlers({});
});
afterEach(() => {
  resetDiscoveryForTest();
});

async function renderPage(org: string = ORG, query: Record<string, string | string[] | undefined> = {}): Promise<string> {
  const element = await AgentListPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

function agent(id: string, over: Record<string, unknown> = {}): Record<string, unknown> {
  return { agentPrn: agentPrn(ORG, id), orgPrn: organizationPrn(ORG), name: 'support', model: 'claude-sonnet-5-5', version: 3n, updateTime: UPDATED, ...over };
}

describe('the agent list page', () => {
  it('shows name, model, version and update time, and links each name to its agent', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1), agent(AGENT_2, { name: 'billing', model: 'claude-haiku-5-5', version: 7n, archiveTime: UPDATED })] }) });

    const html = await renderPage();

    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT_1}">support</a>`);
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT_2}">billing</a>`);
    expect(html).toContain('claude-sonnet-5-5');
    expect(html).toContain('claude-haiku-5-5');
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z">2023-11-14 22:13 UTC</time>');
    expect(html).toContain('>7<');
    // Only the archived row has the badge.
    expect(html.match(/Archived/g)).toHaveLength(1);
    expect(html.indexOf('Archived')).toBeGreaterThan(html.indexOf('billing'));
    expect(html.indexOf('Archived')).toBeLessThan(html.indexOf('claude-haiku-5-5'));
  });

  it('calls the agent host for the organization with the page size', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
    await renderPage();
    expect(env.agents.registryCalls.map((call) => [call.method, call.request])).toEqual([
      ['ListAgents', expect.objectContaining({ orgPrn: organizationPrn(ORG), includeArchived: false, pageSize: 50, pageToken: '' })],
    ]);
  });

  it('shows the organization name from the scopes, and the UUID when it is not there', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
    expect(await renderPage()).toContain(`<h1 class="text-2xl font-semibold">${ORG}</h1>`);

    env.iam.setHandlers({
      'authn.whoAmI': () => ({ memberships: [{ id: '0190a1d4-0000-7000-8000-0000000000c1', principalPrn: PRINCIPAL, nodePrn: organizationPrn(ORG) }] }),
      'tenancy.getOrganization': (req) => ({ organization: { prn: req.prn, slug: 'acme', name: 'Acme' } }),
    });
    expect(await renderPage()).toContain('>Acme</h1>');
  });

  it('sends includeArchived true for ?archived=1, and false without it', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [], nextPageToken: 'abc' }) });

    const withFlag = await renderPage(ORG, { archived: '1' });
    const without = await renderPage(ORG, {});

    expect(env.agents.registryCalls.map((call) => (call.request as SentRequest).includeArchived)).toEqual([true, false]);
    expect(withFlag).toContain(`href="/agents/orgs/${ORG}?archived=1&amp;pageToken=abc"`);
    expect(without).toContain(`href="/agents/orgs/${ORG}?pageToken=abc"`);
  });

  it('links to the next page for a next page token, and to the first page when the URL has a token', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1)], nextPageToken: 'abc' }) });

    const first = await renderPage();
    expect(first).toContain(`href="/agents/orgs/${ORG}?pageToken=abc"`);
    expect(first).not.toContain('First page');

    const later = await renderPage(ORG, { pageToken: 'xyz', archived: '1' });
    expect((env.agents.registryCalls.at(-1)?.request as SentRequest | undefined)?.pageToken).toBe('xyz');
    expect(later).toContain('First page');
    expect(later).toContain(`href="/agents/orgs/${ORG}?archived=1" class="hover:underline">First page`);
  });

  it('shows no Next link for the last page', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1)], nextPageToken: '' }) });
    const html = await renderPage();
    expect(html).not.toContain('Next');
  });

  it('says so when the organization has no agents', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
    expect(await renderPage()).toContain('This organization has no agents.');
  });

  it('renders the text of an agent as text only', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1, { name: '<img src=x onerror=alert(1)>', model: '<b>m</b>' })] }) });
    const html = await renderPage();
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<b>m</b>');
    expect(html).toContain('&lt;img src=x onerror=alert(1)&gt;');
  });

  it('renders a long name and a long model id whole, with no cut', async () => {
    // The wrap itself is proven in a real browser: tests/e2e/layout.spec.ts. A class string proves nothing here.
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1, { name: 'n'.repeat(120), model: 'm'.repeat(120) })] }) });
    const html = await renderPage();
    expect(html).toContain('n'.repeat(120));
    expect(html).toContain('m'.repeat(120));
  });

  it('calls forbidden() when the host denies ReadAgents', async () => {
    // No handler: the fake answers PermissionDenied with the reason `forbidden`.
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
    expect(notFoundMock).not.toHaveBeenCalled();
  });

  it('says that agents are not available, with no call, when the host has no registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1.2.3', capabilities: [] });
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).toContain('The agent host does not answer, or its version is too old for this page. If this continues, ask your administrator.');
    expect(html).not.toContain('Try again');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('says that agents are not available, with no call, when the probe fails', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('shows the error state for an unavailable host', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text');
  });

  it('offers the first page for a page token that the host refuses', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage(ORG, { pageToken: 'stale', archived: '1' });
    expect(html).toContain('This page link is not valid any more.');
    expect(html).toContain(`href="/agents/orgs/${ORG}?archived=1"`);
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('shows the error state for another InvalidArgument reason', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-pagination');
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('This page link is not valid any more.');
  });

  it('calls notFound(), with no call, for a path segment that is not a UUID', async () => {
    await expect(renderPage('not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.registryCalls).toEqual([]);
  });
});
