// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes: the inboxes of one organization, with the REAL discovery(), myScopes() and
// agentClient(), a fake agent host and a fake IAM. next/navigation's forbidden() and notFound() are
// MOCKED, so a case asserts the SPECIFIC call.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { operatorHost, tokenOf } from './host-fake';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { INBOX, OTHER_ORG, PRINCIPAL as OWNER_PRINCIPAL, flightOf, operatedInbox, inboxPrnOf, resetHost, SECRETS } from './operator-support';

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

const { default: InboxListPage } = await import('../../app/(console)/orgs/[org]/inboxes/page');

const ORG = '0190a100-0000-7000-8000-00000000000a';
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
  env.agents.registryCalls.length = 0;
  env.agents.operatorCalls.length = 0;
  env.iam.setHandlers({});
  resetHost(env);
});
afterEach(() => {
  resetDiscoveryForTest();
});

async function renderPage(org: string = ORG, query: Record<string, string | string[] | undefined> = {}): Promise<string> {
  const element = await InboxListPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

const HEALTHY = (): Record<string, unknown> => operatedInbox({ deadEvents: 0n, openApprovals: 0n, principalPrn: OWNER_PRINCIPAL });
const NEEDY = (): Record<string, unknown> => operatedInbox({ inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9'), agentName: 'needy', principalPrn: OWNER_PRINCIPAL });
const forbidden = (): never => {
  throw agentsError(Code.PermissionDenied, 'forbidden');
};
const sent = (): { needsAttention: boolean; pageToken: string }[] =>
  env.agents.operatorCalls.filter((call) => call.method === 'ListOperatedInboxes').map((call) => call.request as { needsAttention: boolean; pageToken: string });

const hosted = (...inboxes: Record<string, unknown>[]): void => {
  env.agents.setHandlers({ ...operatorHost({ inboxes }), listAgents: () => ({ agents: [] }) });
};

describe('the inbox list page', () => {
  it('lists every inbox by default, with one call and no ListAgents', async () => {
    hosted(HEALTHY(), NEEDY());
    const html = await renderPage();
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}"`);
    expect(html).toContain('needy');
    expect(html).toContain('>All inboxes</');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Inboxes<\/h1>/);
    expect(html).toMatch(/<table [^>]*aria-label="Inboxes"/);
    expect(sent().map((request) => request.needsAttention)).toEqual([false]);
    expect(env.agents.operatorCalls).toHaveLength(1);
    expect(env.agents.registryCalls).toEqual([]);
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="inboxes-all"|data-testid="inboxes-all"[^>]*aria-current="page"/);
  });

  it('shows the inboxes of a user who may not list agents', async () => {
    env.agents.setHandlers({ ...operatorHost({ inboxes: [HEALTHY()] }), listAgents: forbidden });
    const html = await renderPage();
    expect(html).toContain('data-testid="attention-table"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('sends needsAttention for ?inboxes=attention', async () => {
    hosted(HEALTHY(), NEEDY());
    const html = await renderPage(ORG, { inboxes: 'attention' });
    expect(sent().map((request) => request.needsAttention)).toEqual([true]);
    expect(html).toContain('>Needs attention</');
    expect(html).toMatch(/<table [^>]*aria-label="Inboxes that need attention"/);
    expect(html).not.toContain(`inboxes/${INBOX}"`);
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="inboxes-attention"|data-testid="inboxes-attention"[^>]*aria-current="page"/);
    expect(html).not.toMatch(/aria-current="page"[^>]*data-testid="inboxes-all"|data-testid="inboxes-all"[^>]*aria-current="page"/);
  });

  it('uses "all" for an unknown value and for an array', async () => {
    hosted(HEALTHY());
    await renderPage(ORG, { inboxes: 'everything' });
    await renderPage(ORG, { inboxes: ['all', 'attention'] });
    expect(sent().map((request) => request.needsAttention)).toEqual([false, false]);
  });

  it('shows the empty text and the Next link when the host has a next page and the console dropped all rows', async () => {
    env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG) })], nextPageToken: 'inboxes-2' }) });
    const html = await renderPage();
    expect(html).toMatch(/<h3[^>]*>You operate no inbox in this organization\.<\/h3>/);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes?inboxes=all&amp;inboxPageToken=inboxes-2"`);
    expect(html).not.toContain('No more rows.');
  });

  it('writes the filter into every pager link', async () => {
    env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [NEEDY()], nextPageToken: 'inboxes-2' }) });
    const first = await renderPage();
    expect(first).toContain(`href="/agents/orgs/${ORG}/inboxes?inboxes=all&amp;inboxPageToken=inboxes-2"`);
    expect(first).not.toContain('First page');
    const later = await renderPage(ORG, { inboxPageToken: 'inboxes-1' });
    expect(later).toContain(`href="/agents/orgs/${ORG}/inboxes?inboxes=all" class="hover:underline">First page`);
    expect(sent().at(-1)?.pageToken).toBe('inboxes-1');
  });

  it('refuses the cursor of one filter under the other filter, as the host does', async () => {
    const host = operatorHost({ inboxes: Array.from({ length: 3 }, (_, i) => operatedInbox({ inboxPrn: inboxPrnOf(`0190a1e0-0000-7000-8000-00000000010${i}`), agentName: `agent-${i}` })) });
    env.agents.setHandlers(host);
    const attentionToken = tokenOf('inboxes', [organizationPrn(ORG), '', 'attention'], 2);
    expect(await renderPage(ORG, { inboxes: 'attention', inboxPageToken: attentionToken })).toContain('agent-2');
    const html = await renderPage(ORG, { inboxes: 'all', inboxPageToken: attentionToken });
    expect(html).toContain('data-testid="bad-token"');
    expect(html).toMatch(/<h3[^>]*>This page link is not valid any more\.<\/h3>/);
  });

  it('has a fixed text for an empty list, by filter', async () => {
    hosted();
    expect(await renderPage()).toMatch(/<h3[^>]*>You operate no inbox in this organization\.<\/h3>/);
    expect(await renderPage(ORG, { inboxes: 'attention' })).toContain('No inbox needs attention.');
  });

  it('has filter links with no page token', async () => {
    hosted(HEALTHY());
    const html = await renderPage(ORG, { inboxPageToken: 'stale' });
    // The links of ZoneLink have no zone prefix: the real Next link adds it.
    expect(html).toContain(`href="/orgs/${ORG}/inboxes?inboxes=attention"`);
    expect(html).toContain(`href="/orgs/${ORG}/inboxes?inboxes=all"`);
    expect(html).not.toMatch(/inboxPageToken[^"]*"[^>]*data-testid="inboxes-/);
  });

  it('drops an inbox of another organization', async () => {
    hosted(operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG), agentName: 'other-org-agent' }));
    expect(await renderPage()).not.toContain('other-org-agent');
  });

  it('shows the PRN of the principal when BatchGetUsers fails', async () => {
    hosted(HEALTHY());
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain(OWNER_PRINCIPAL);
    expect(html).toContain('data-testid="attention-table"');
  });

  it('calls forbidden() when the host refuses the list', async () => {
    env.agents.setHandlers({ listOperatedInboxes: forbidden });
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
  });

  it('calls notFound(), with no call, for a segment that is not a UUID', async () => {
    await expect(renderPage('not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('shows the page error, never an empty list, when the host cannot reach IAM', async () => {
    env.agents.setHandlers({
      listOperatedInboxes: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('You operate no inbox');
    expect(html).not.toContain('upstream text 4711');
  });

  it('says that inboxes are not configured, with no call, without agents.operations', async () => {
    resetHost(env, ['agents.registry']);
    const html = await renderPage();
    expect(html).toContain('Inboxes are not configured on this host');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that agents are not available, with no call, when the probe fails', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('has no private text and no whole proto message in any prop', async () => {
    env.agents.setHandlers({ listOperatedInboxes: () => ({ inboxes: [operatedInbox()] }) });
    const flight = await flightOf(await InboxListPage({ params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve({}) }));
    // The row rendered, so the two checks below read a real row.
    expect(flight.text).toContain('support');
    for (const secret of SECRETS) expect(flight.text).not.toContain(secret);
    expect(flight.protoMessages).toBe(0);
  });
});
