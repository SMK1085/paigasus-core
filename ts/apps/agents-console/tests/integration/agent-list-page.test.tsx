// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]: the agents of one organization, with the REAL discovery(), myScopes() and
// agentClient(), a fake agent host and a fake IAM. next/navigation's forbidden() and notFound() are
// MOCKED, so a case asserts the SPECIFIC call.
import { PRIMARY_BUTTON_CLASS } from '@paigasus/ui';
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { agentPrn } from '../../lib/agent-prn';
import { operatorHost, tokenOf } from './host-fake';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { INBOX, OTHER_ORG, PRINCIPAL as OWNER_PRINCIPAL, flightOf, operatedInbox, operatorMethods, inboxPrnOf, resetHost, SECRETS } from './operator-support';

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
  // The anchor keeps every other prop, so a case can read `aria-current`. `prefetch` is not an attribute.
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode; prefetch?: boolean }) => (
    <a href={href} {...Object.fromEntries(Object.entries(rest).filter(([key]) => key !== 'prefetch'))}>
      {children}
    </a>
  ),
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
  env.agents.operatorCalls.length = 0;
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

describe('the organization page with a host that has operations', () => {
  const OPERATED = (): Record<string, unknown> => operatedInbox({ access: 2, principalPrn: OWNER_PRINCIPAL });

  beforeEach(() => {
    resetHost(env);
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => ({ inboxes: [operatedInbox(), OPERATED()] }),
    });
  });

  it('shows "Needs attention" first and "Agents" second, with a link to the inbox, the counts and the principal email', async () => {
    const html = await renderPage();
    expect(html.indexOf('data-testid="attention-section"')).toBeGreaterThan(0);
    expect(html.indexOf('data-testid="attention-section"')).toBeLessThan(html.indexOf('data-testid="agents-section"'));
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/inboxes/${INBOX}"><bdi>support</bdi></a>`);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=events&amp;status=dead">2</a>`);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=approvals">1</a>`);
    expect(html).toContain('owner@example.test');
    expect(html).toContain('Administrator');
    expect(html).toContain('data-testid="agent-table"');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toContain('<caption');
    expect((env.agents.operatorCalls[0]?.request as { needsAttention: boolean; orgPrn: string }).needsAttention).toBe(true);
    expect((env.agents.operatorCalls[0]?.request as { orgPrn: string }).orgPrn).toBe(organizationPrn(ORG));
  });

  it('links to the approvals page when the host has agents.approvals', async () => {
    expect(await renderPage()).toContain(`href="/agents/orgs/${ORG}/approvals"`);
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.operations'] });
    expect(await renderPage()).not.toContain('/approvals"');
  });

  it('says so when no inbox needs attention', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [] }) });
    expect(await renderPage()).toContain('No inbox needs attention.');
  });

  it('drops an inbox of another organization', async () => {
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG), agentName: 'other-org-agent' })] }) });
    const html = await renderPage();
    expect(html).not.toContain('other-org-agent');
  });

  it('shows the PRN of the principal, and the page, when BatchGetUsers fails', async () => {
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain(OWNER_PRINCIPAL);
    expect(html).toContain('data-testid="attention-table"');
  });

  it('shows an error state, never an empty list, when the host cannot reach IAM, and keeps the agent section', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toMatch(/data-testid="attention-section".*data-testid="section-error"/s);
    expect(html).not.toContain('No inbox needs attention.');
    expect(html).not.toContain('upstream text 4711');
    expect(html).toContain('data-testid="agent-table"');
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('shows the agent error in its section, and keeps the attention section', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
      listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }),
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(html).toMatch(/data-testid="agents-section".*data-testid="section-error"/s);
    expect(html).not.toContain('data-testid="page-error"');
  });

  it('shows the own inboxes, and no agent section, for a user with no ReadAgents', async () => {
    env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(html).not.toContain('data-testid="agents-section"');
    expect(html).not.toContain('Show archived agents');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('calls forbidden() when both answers are forbidden', async () => {
    env.agents.setHandlers({
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
      listOperatedInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    });
    await expect(renderPage()).rejects.toThrow('called forbidden()');
  });

  it('calls forbidden() when ListAgents is forbidden and the host has no agents.operations', async () => {
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '0.6.0', capabilities: ['agents.registry'] });
    env.agents.setHandlers({});
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('shows the sign-in link for the whole page when an answer is unauthenticated', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-presentation="relogin"');
    // The link, not the sentence "Sign in again to continue." of the copy.
    expect(html.match(/>Sign in again</g)).toHaveLength(1);
  });

  it('offers the first page of the inbox list for a page token that the host refuses, and keeps the agents', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)] }),
      listOperatedInboxes: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage(ORG, { inboxPageToken: 'stale' });
    expect(html).toContain('data-testid="attention-bad-token"');
    expect(html).toContain('data-testid="agent-table"');
    expect((env.agents.operatorCalls[0]?.request as { pageToken: string }).pageToken).toBe('stale');
  });

  it('pages the inboxes with its own token, and each pager keeps the token of the other section', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)], nextPageToken: 'agents-2' }),
      listOperatedInboxes: () => ({ inboxes: [operatedInbox()], nextPageToken: 'inboxes-2' }),
    });
    const html = await renderPage(ORG, { pageToken: 'agents-1', inboxPageToken: 'inboxes-1' });
    expect(html).toContain(`href="/agents/orgs/${ORG}?inboxes=attention&amp;pageToken=agents-1&amp;inboxPageToken=inboxes-2"`);
    expect(html).toContain(`href="/agents/orgs/${ORG}?inboxes=attention&amp;inboxPageToken=inboxes-1&amp;pageToken=agents-2"`);
  });

  it('has no private text and no whole proto message in any prop of the attention section', async () => {
    // The agent list passes Agent messages to a server component, as before. This case has no agent.
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const flight = await flightOf(await AgentListPage({ params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve({}) }));
    for (const secret of SECRETS) expect(flight.text).not.toContain(secret);
    expect(flight.protoMessages).toBe(0);
  });
});

describe('the organization page with a host that has only agents.registry (the released host 0.6.0)', () => {
  it('shows the agents, with no attention section and no call to OperatorService', async () => {
    resetHost(env, ['agents.registry']);
    env.agents.setHandlers({ listAgents: () => ({ agents: [agent(AGENT_1)] }), listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const html = await renderPage();
    expect(html).toContain('data-testid="agent-table"');
    expect(html).not.toContain('data-testid="attention-section"');
    expect(html).not.toContain('Needs attention');
    expect(html).not.toContain('/approvals"');
    expect(env.agents.operatorCalls).toEqual([]);
    expect(operatorMethods(env)).toEqual([]);
  });

  it('shows a page error for a failed ListAgents, as before', async () => {
    resetHost(env, ['agents.registry']);
    env.agents.setHandlers({
      listAgents: () => {
        throw new ConnectError('internal text', Code.Unavailable);
      },
    });
    expect(await renderPage()).toContain('data-testid="page-error"');
  });
});

describe('the inbox filter of the organization page', () => {
  const HEALTHY = (): Record<string, unknown> => operatedInbox({ deadEvents: 0n, openApprovals: 0n, principalPrn: OWNER_PRINCIPAL });
  const NEEDY = (): Record<string, unknown> => operatedInbox({ inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9'), agentName: 'needy', principalPrn: OWNER_PRINCIPAL });
  const forbiddenAgents = (): never => {
    throw agentsError(Code.PermissionDenied, 'forbidden');
  };
  const sent = (): { needsAttention: boolean; pageToken: string }[] =>
    env.agents.operatorCalls.filter((call) => call.method === 'ListOperatedInboxes').map((call) => call.request as { needsAttention: boolean; pageToken: string });

  beforeEach(() => {
    resetHost(env);
  });

  it('lists the healthy inbox of a user with no ReadAgents, because the default filter is "all"', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY()] }), listAgents: forbiddenAgents });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}"`);
    expect(html).toContain('Your inboxes');
    expect(html).not.toContain('data-testid="agents-section"');
    expect(sent().map((request) => request.needsAttention)).toEqual([false]);
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="inboxes-all"|data-testid="inboxes-all"[^>]*aria-current="page"/);
  });

  it('uses the default "all" also for an unknown value of the filter', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY()] }), listAgents: forbiddenAgents });
    await renderPage(ORG, { inboxes: 'everything' });
    await renderPage(ORG, { inboxes: ['all', 'attention'] });
    expect(sent().map((request) => request.needsAttention)).toEqual([false, false]);
  });

  it('keeps the filter that the query names, also for a user with no ReadAgents', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY()] }), listAgents: forbiddenAgents });
    const html = await renderPage(ORG, { inboxes: 'attention' });
    expect(sent().map((request) => request.needsAttention)).toEqual([true]);
    expect(html).toContain('No inbox needs attention.');
    expect(html).not.toContain('data-testid="attention-table"');
  });

  it('uses "attention" by default for a user who may read the agents, and hides the healthy inbox', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY(), NEEDY()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    const html = await renderPage();
    expect(sent().map((request) => request.needsAttention)).toEqual([true]);
    expect(html).toContain('needy');
    expect(html).not.toContain(`inboxes/${INBOX}"`);
    expect(html).toContain('Needs attention');
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="inboxes-attention"|data-testid="inboxes-attention"[^>]*aria-current="page"/);
  });

  it('shows the healthy inbox under "All inboxes" for a user who may read the agents', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY(), NEEDY()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    const html = await renderPage(ORG, { inboxes: 'all' });
    expect(sent().map((request) => request.needsAttention)).toEqual([false]);
    expect(html).toContain(`inboxes/${INBOX}"`);
    expect(html).toContain('needy');
    expect(html).toContain('data-testid="agents-section"');
  });

  it('has a link for each filter that keeps the other section and drops the inbox cursor', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    const html = await renderPage(ORG, { inboxes: 'all', archived: '1', pageToken: 'agents-1' });
    // The links of ZoneLink have no zone prefix: the real Next link adds it.
    expect(html).toContain(`href="/orgs/${ORG}?archived=1&amp;pageToken=agents-1&amp;inboxes=attention"`);
    expect(html).toContain(`href="/orgs/${ORG}?archived=1&amp;pageToken=agents-1&amp;inboxes=all"`);
    expect(html).not.toMatch(/inboxPageToken[^"]*"[^>]*data-testid="inboxes-/);
  });

  it('writes the filter into every link of the pagers', async () => {
    env.agents.setHandlers({
      listAgents: () => ({ agents: [agent(AGENT_1)], nextPageToken: 'agents-2' }),
      listOperatedInboxes: () => ({ inboxes: [NEEDY()], nextPageToken: 'inboxes-2' }),
    });
    const html = await renderPage(ORG, { inboxes: 'all' });
    expect(html).toContain(`href="/agents/orgs/${ORG}?inboxes=all&amp;inboxPageToken=inboxes-2"`);
    expect(html).toContain(`href="/agents/orgs/${ORG}?inboxes=all&amp;pageToken=agents-2"`);
    // The default filter is also in the link of the inbox pager, because the token of the host is bound to it.
    const byDefault = await renderPage();
    expect(byDefault).toContain(`href="/agents/orgs/${ORG}?inboxes=attention&amp;inboxPageToken=inboxes-2"`);
  });

  it('refuses the cursor of one filter under the other filter, as the host does', async () => {
    const host = operatorHost({ inboxes: Array.from({ length: 3 }, (_, i) => operatedInbox({ inboxPrn: inboxPrnOf(`0190a1e0-0000-7000-8000-00000000010${i}`), agentName: `agent-${i}` })) });
    env.agents.setHandlers({ ...host, listAgents: () => ({ agents: [] }) });
    const attentionToken = tokenOf('inboxes', [organizationPrn(ORG), '', 'attention'], 2);
    expect(await renderPage(ORG, { inboxes: 'attention', inboxPageToken: attentionToken })).toContain('agent-2');
    const html = await renderPage(ORG, { inboxes: 'all', inboxPageToken: attentionToken });
    expect(html).toContain('data-testid="attention-bad-token"');
  });

  it('has a fixed text for an empty list of all inboxes, by the section of the agents', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [] }), listAgents: forbiddenAgents });
    expect(await renderPage()).toContain('You have no inboxes in this organization.');
    env.agents.setHandlers({ ...operatorHost({ inboxes: [] }), listAgents: () => ({ agents: [] }) });
    expect(await renderPage(ORG, { inboxes: 'all' })).toContain('No inbox in this organization.');
  });
});

describe('the organization page when ListAgents is forbidden', () => {
  const forbiddenAgents = (): never => {
    throw agentsError(Code.PermissionDenied, 'forbidden');
  };

  beforeEach(() => {
    resetHost(env);
  });

  it('answers 200 with the text for no inboxes when the inbox list is ok and empty (the real host case)', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [] }), listAgents: forbiddenAgents });
    const html = await renderPage();
    expect(html).toContain('You have no inboxes in this organization.');
    expect(html).not.toContain('data-testid="agents-section"');
    expect(html).not.toContain('data-testid="page-error"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('shows the error of the inbox section, and no agent section and no 403, when the inbox list fails', async () => {
    env.agents.setHandlers({
      listAgents: forbiddenAgents,
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toMatch(/data-testid="attention-section".*data-testid="section-error"/s);
    expect(html).not.toContain('upstream text 4711');
    expect(html).not.toContain('data-testid="agents-section"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('offers the first page, and no 403, for an inbox page token that the host refuses', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [operatedInbox()] }), listAgents: forbiddenAgents });
    const html = await renderPage(ORG, { inboxPageToken: 'stale' });
    expect(html).toContain('data-testid="attention-bad-token"');
    expect(html).not.toContain('data-testid="agents-section"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });
});

describe('the organization page with operations and no registry', () => {
  it('has no agent section, no call to ListAgents, and the inbox section', async () => {
    resetHost(env, ['agents.operations', 'agents.approvals']);
    env.agents.setHandlers({ ...operatorHost({ inboxes: [operatedInbox()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    const html = await renderPage();
    expect(html).not.toContain('data-testid="agents-section"');
    expect(html).not.toContain('Agents are not available');
    expect(html).toContain('data-testid="attention-table"');
    expect(env.agents.registryCalls).toEqual([]);
  });

  it('keeps the agent section, with its text, for a host that has neither capability', async () => {
    resetHost(env, []);
    const html = await renderPage();
    expect(html).toContain('data-testid="agents-section"');
    expect(html).toContain('Agents are not available');
  });
});

describe('the link to archived agents', () => {
  beforeEach(() => {
    resetHost(env);
  });

  it('keeps the inbox filter that the query names in the link "Show archived agents"', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [operatedInbox()] }), listAgents: () => ({ agents: [agent(AGENT_1)] }) });
    expect(await renderPage(ORG, { inboxes: 'all' })).toContain(`href="/agents/orgs/${ORG}?archived=1&amp;inboxes=all"`);
    expect(await renderPage(ORG, { inboxes: 'all', archived: '1' })).toContain(`href="/agents/orgs/${ORG}?inboxes=all"`);
    expect(await renderPage()).toContain(`href="/agents/orgs/${ORG}?archived=1"`);
  });
});

describe('the Create agent link (SMA-1001)', () => {
  const LINK = `<a href="/agents/orgs/${ORG}/agents/new" class="${PRIMARY_BUTTON_CLASS} inline-block">Create agent</a>`;

  function arrange(capabilities: string[], allowed: boolean): { readonly asked: unknown[] } {
    const asked: unknown[] = [];
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities });
    env.agents.setHandlers({ listAgents: () => ({ agents: [] }) });
    env.iam.setHandlers({
      'authz.isAuthorized': (req) => {
        asked.push([req.action, req.resourcePrn]);
        return { allowed };
      },
    });
    return { asked };
  }

  it('shows with agents.authoring and ManageAgents, and asks IAM about the organization', async () => {
    const { asked } = arrange(['agents.registry', 'agents.authoring'], true);
    expect(await renderPage()).toContain(LINK);
    expect(asked).toEqual([['ManageAgents', organizationPrn(ORG)]]);
    // The organization page never reads the options of the host.
    expect(env.agents.registryCalls.map((call) => call.method)).toEqual(['ListAgents']);
  });

  it('is hidden without ManageAgents', async () => {
    arrange(['agents.registry', 'agents.authoring'], false);
    expect(await renderPage()).not.toContain('Create agent');
  });

  it('is hidden without agents.authoring, with no question to IAM', async () => {
    const { asked } = arrange(['agents.registry'], true);
    expect(await renderPage()).not.toContain('Create agent');
    expect(asked).toEqual([]);
  });

  it('is hidden without agents.registry, with no question to IAM', async () => {
    const { asked } = arrange(['agents.authoring'], true);
    expect(await renderPage()).not.toContain('Create agent');
    expect(asked).toEqual([]);
  });
});
