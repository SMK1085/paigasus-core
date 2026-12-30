// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes/[inbox], with the REAL discovery(), the real clients and a fake agent host
// and a fake IAM. forbidden() and notFound() of next/navigation are MOCKED, so a case asserts the
// SPECIFIC call.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { InboxAccess, InboxEventStatus, PendingApprovalHidden, TimerListFilter } from '@paigasus/sdk/agents';
import { operatorHost, tokenOf } from './host-fake';
import { agentPrn } from '../../lib/agent-prn';
import { cutText } from '../../lib/text';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import {
  AGENT,
  INBOX,
  ORG,
  OTHER_ORG,
  PRINCIPAL,
  REPLAYER,
  SECRET,
  SECRETS,
  eventSummary,
  flightOf,
  hiddenPending,
  inZone,
  MEMORY_CAPABILITIES,
  TIMER_CAPABILITIES,
  inboxPrnOf,
  operatedInbox,
  operatorMethods,
  pending,
  resetHost,
  run,
} from './operator-support';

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
  // The anchor keeps every other prop, so a test can read `aria-current`. `prefetch` is not an attribute.
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode; prefetch?: boolean }) => (
    <a href={href} {...Object.fromEntries(Object.entries(rest).filter(([key]) => key !== 'prefetch'))}>
      {children}
    </a>
  ),
}));

const { default: InboxPage } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/page');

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
  resetHost(env);
});
afterEach(() => {
  resetDiscoveryForTest();
  vi.restoreAllMocks();
});

type Query = Record<string, string | string[] | undefined>;

async function element(query: Query = {}, org: string = ORG, inbox: string = INBOX): Promise<ReactNode> {
  return await InboxPage({ params: Promise.resolve({ org, inbox }), searchParams: Promise.resolve(query) });
}
async function renderPage(query: Query = {}, org: string = ORG, inbox: string = INBOX): Promise<string> {
  return inZone(await element(query, org, inbox));
}

const lastRequest = <T,>(method: string): T => env.agents.operatorCalls.filter((call) => call.method === method).at(-1)?.request as T;

/** The `div` that has `attribute`, with all of its content. This app has no DOM in its tests. */
function divWith(html: string, attribute: string): string {
  const start = html.lastIndexOf('<div', html.indexOf(attribute));
  expect(html).toContain(attribute);
  let depth = 0;
  for (const tag of html.slice(start).matchAll(/<div[ >]|<\/div>/g)) {
    depth += tag[0] === '</div>' ? -1 : 1;
    if (depth === 0) return html.slice(start, start + tag.index + tag[0].length);
  }
  throw new Error(`no end of the div with ${attribute}`);
}

describe('the inbox page: the events tab', () => {
  beforeEach(() => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary()], access: InboxAccess.OWNER }),
    });
  });

  it('shows the header, the dead events by default, and reads only the data of its tab', async () => {
    const html = await renderPage();
    expect(html).toMatch(/data-testid="inbox-title".*?<h1[^>]*>support<\/h1>/s);
    // The trail ends at the inbox, and the facts stay above the tabs.
    expect(html).toContain('<span aria-current="page"><span class="[unicode-bidi:isolate]">\u2068support\u2069 (owner@example.test)</span></span>');
    expect(html).toContain(`href="/orgs/${ORG}/inboxes"`);
    const facts = html.indexOf('data-testid="inbox-header"');
    const tabs = html.indexOf('data-testid="inbox-tabs"');
    expect(facts).toBeGreaterThan(-1);
    expect(tabs).toBeGreaterThan(facts);
    expect(html.indexOf('data-testid="inbox-tab-content"')).toBeGreaterThan(tabs);
    // The principal is the email from BatchGetUsers.
    expect(html).toContain('data-testid="inbox-principal">owner@example.test<');
    expect(html).toContain('data-testid="inbox-access">Owner<');
    expect(html).toContain('data-testid="event-table"');
    expect(html).toContain('ticket.created');
    expect(html).toContain('Maximum attempts reached');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListInboxEvents']);
    expect(lastRequest<{ status: number; inboxPrn: string; pageSize: number }>('ListInboxEvents')).toMatchObject({ status: InboxEventStatus.DEAD, inboxPrn: inboxPrnOf(), pageSize: 50 });
    // A tab is a link with aria-current, and the page has one h1.
    expect(html).toMatch(/<a[^>]*aria-current="page"[^>]*data-testid="tab-events"|<a[^>]*data-testid="tab-events"[^>]*aria-current="page"/);
    expect(html).not.toMatch(/aria-current="page"[^>]*data-testid="tab-runs"/);
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<table [^>]*aria-label="Events of the inbox"/);
  });

  it('puts the filter into the actions of the card, and the pager below the table', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary()], nextPageToken: 'next-1', access: InboxAccess.OWNER }),
    });
    const card = divWith(await renderPage(), 'data-testid="inbox-tab-content"');
    expect(divWith(card, 'data-slot="section-card-actions"')).toContain('data-testid="event-filter"');
    expect(card).toMatch(/<\/table><\/div><div><nav aria-label="Events pages"/);
    expect(card).not.toContain('data-slot="card-footer"');
  });

  it('says that there are no more rows on a page after the end of the events, and links the first page', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [] }) });
    const html = await renderPage({ pageToken: 'abc' });
    expect(html).toContain('No more rows.');
    expect(html).toMatch(new RegExp(`<a [^>]*href="/agents/orgs/${ORG}/inboxes/${INBOX}\\?tab=events&amp;status=dead"[^>]*>First page</a>`));
    expect(html).not.toContain('No event has this status.');
  });

  it('shows "unknown" for a dead event with no reason, and no reason for an event that is not dead', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary({ deadReason: 0 }), eventSummary({ eventId: '0190a1e1-0000-7000-8000-0000000000c2', status: InboxEventStatus.DONE, deadReason: 0 })] }),
    });
    const html = await renderPage();
    expect(html).toContain('<span data-testid="dead-reason"> (unknown)</span>');
    expect(html.match(/data-testid="dead-reason"/g)).toHaveLength(1);
  });

  it.each([
    ['pending', InboxEventStatus.PENDING],
    ['done', InboxEventStatus.DONE],
    ['dead', InboxEventStatus.DEAD],
  ])('sends the status %s of the query', async (status, expected) => {
    await renderPage({ status });
    expect(lastRequest<{ status: number }>('ListInboxEvents').status).toBe(expected);
  });

  it.each([
    ['an unknown tab', { tab: 'memory' }, 'events'],
    ['an array tab', { tab: ['runs', 'approvals'] }, 'events'],
    ['an empty tab', { tab: '' }, 'events'],
  ])('shows the events tab for %s', async (_label, query, tab) => {
    const html = await renderPage(query);
    expect(html).toContain(`data-tab="${tab}"`);
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListInboxEvents']);
  });

  it.each([
    ['an array status', { status: ['done', 'pending'] }],
    ['a junk status', { status: 'x<script>' }],
  ])('uses the dead filter for %s', async (_label, query) => {
    await renderPage(query);
    expect(lastRequest<{ status: number }>('ListInboxEvents').status).toBe(InboxEventStatus.DEAD);
  });

  it('marks the filter in use, and its links carry the tab but no page token', async () => {
    const html = await renderPage({ status: 'pending', pageToken: 'abc' });
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="status-pending"|data-testid="status-pending"[^>]*aria-current="page"/);
    const filterLinks = html.match(/<a [^>]*data-testid="status-[a-z]+"[^>]*>/g) ?? [];
    expect(filterLinks).toHaveLength(3);
    for (const link of filterLinks) {
      expect(link).toContain('tab=events&amp;status=');
      expect(link).not.toContain('pageToken');
    }
    const tabLinks = html.match(/<a [^>]*data-testid="tab-[a-z]+"[^>]*>/g) ?? [];
    expect(tabLinks).toHaveLength(3);
    for (const link of tabLinks) expect(link).not.toContain('pageToken');
  });

  it('passes the page token to the host, and offers the first page and the next page', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary()], nextPageToken: 'next-1' }),
    });
    const html = await renderPage({ status: 'done', pageToken: 'stale-1' });
    expect(lastRequest<{ pageToken: string }>('ListInboxEvents').pageToken).toBe('stale-1');
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=events&amp;status=done&amp;pageToken=next-1"`);
    expect(html).toContain('First page');
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=events&amp;status=done"`);
  });

  it('shows the first page link, and no error, for a page token that the host refuses', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage({ pageToken: 'stale' });
    expect(html).toContain('data-testid="bad-token"');
    expect(html).toContain('This page link is not valid any more.');
    expect(html).not.toContain('data-testid="section-error"');
    // The header stays.
    expect(html).toContain('data-testid="inbox-header"');
  });

  it('shows an error state, never an empty list, when the host cannot reach IAM', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('No event has this status.');
    expect(html).not.toContain('upstream text 4711');
    // The header still shows.
    expect(html).toContain('data-testid="inbox-header"');
  });

  it('shows an empty state for an inbox with no event of that status', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [] }) });
    expect(await renderPage()).toMatch(/<h3[^>]*>No event has this status\.<\/h3>/);
  });

  it('shows the replay count with the person who replayed, named by BatchGetUsers or by PRN', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary({ replayCount: 2, replayedAt: { seconds: 1_700_000_100n, nanos: 0 }, replayedBy: REPLAYER })] }),
    });
    const html = await renderPage();
    expect(html).toContain(`by ${REPLAYER}`);
  });

  it('shows the PRN, and the page, when BatchGetUsers fails', async () => {
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain(`data-testid="inbox-principal">${PRINCIPAL}<`);
    expect(html).toContain('data-testid="event-table"');
  });

  it('renders the type and the source of an event as text', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary({ type: '<script>alert(1)</script>', source: '<img src=x onerror=alert(2)>' })] }),
    });
    const html = await renderPage();
    expect(html).not.toContain('<script>alert');
    expect(html).not.toContain('<img');
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
  });

  it('links the agent to its page when the host has the registry and the caller can open the agent', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [], nextPageToken: '' }),
      getAgent: () => ({ agent: { agentPrn: agentPrn(ORG, AGENT), orgPrn: organizationPrn(ORG), name: 'support' } }),
    });
    const html = await renderPage();
    expect(html).toContain(`<a href="/agents/orgs/${ORG}/agents/${AGENT}"><bdi>support</bdi></a>`);
    expect(env.agents.registryCalls.map((call) => call.method)).toEqual(['GetAgent']);
  });

  it('shows the agent name as plain text for an owner with no ReadAgents, and the page still renders', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [], nextPageToken: '' }),
      getAgent: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="inbox-agent"><bdi>support</bdi><');
    expect(html).not.toContain(`/agents/${AGENT}`);
    expect(html).toContain('data-testid="inbox-header"');
  });

  it('shows plain text, and no error page, when the agent check fails because IAM is down', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [], nextPageToken: '' }),
      getAgent: () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="inbox-agent"><bdi>support</bdi><');
    expect(html).toContain('data-testid="inbox-header"');
    expect(forbiddenMock).not.toHaveBeenCalled();
  });

  it('does not hold the page when the host does not answer GetAgent: the call has a deadline', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [], nextPageToken: '' }),
      getAgent: async () => {
        await new Promise((resolve) => setTimeout(resolve, 6000));
        return { agent: { agentPrn: agentPrn(ORG, AGENT), orgPrn: organizationPrn(ORG), name: 'support' } };
      },
    });
    const started = Date.now();
    const html = await renderPage();
    expect(Date.now() - started).toBeLessThan(4500);
    expect(html).toContain('data-testid="inbox-agent"><bdi>support</bdi><');
    expect(html).toContain('data-testid="inbox-header"');
  }, 15_000);

  it('shows plain text, with no GetAgent call, when the host has no registry', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [], nextPageToken: '' }) });
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.operations'] });
    const html = await renderPage();
    expect(html).toContain('data-testid="inbox-agent"><bdi>support</bdi><');
    expect(env.agents.registryCalls).toHaveLength(0);
  });
});

describe('the inbox page: the runs tab', () => {
  it('lists the runs of this inbox with ListRuns, and shows the private fields to the owner', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listRuns: () => ({ runs: [run(), run({ runId: '0190a1e2-0000-7000-8000-0000000000d2', inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9') })] }),
    });
    const html = await renderPage({ tab: 'runs' });
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListRuns']);
    expect(lastRequest<{ scope: { case: string; value: string } }>('ListRuns').scope).toEqual({ case: 'inboxPrn', value: inboxPrnOf() });
    expect(html).toContain('data-testid="run-table"');
    // The run of another inbox is dropped.
    expect(html.match(/<tr/g)).toHaveLength(2);
    expect(html).toContain(SECRET.output);
    expect(html).toContain(SECRET.runError);
    expect(html).toContain('120 in, 30 out');
    expect(html).toMatch(/data-testid="tab-runs"/);
  });

  it('shows "None" and not the owner text for an owner whose run has no output', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run({ finalOutput: undefined, error: '' })] }) });
    const html = await renderPage({ tab: 'runs' });
    expect(html).not.toContain('Only the owner can see this');
    expect(html).toContain('None');
  });

  it('shows an error state for a failed ListRuns', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listRuns: () => {
        throw new ConnectError('text', Code.Unavailable);
      },
    });
    const html = await renderPage({ tab: 'runs' });
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('This inbox has no runs.');
  });

  it('has the pager of the runs below the table, and no footer of the card', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run()], nextPageToken: 'next-1' }) });
    const card = divWith(await renderPage({ tab: 'runs' }), 'data-testid="inbox-tab-content"');
    expect(card).toMatch(/<\/table><\/div><div><nav aria-label="Runs pages"/);
    expect(card).not.toContain('data-slot="card-footer"');
  });

  it('shows an empty state for an inbox with no run', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [] }) });
    expect(await renderPage({ tab: 'runs' })).toMatch(/<h3[^>]*>This inbox has no runs\.<\/h3>/);
  });

  it('links the first page and the next page of the runs', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run()], nextPageToken: 'next-1' }) });
    const html = await renderPage({ tab: 'runs', pageToken: 'stale-1' });
    expect(html).toMatch(new RegExp(`<a [^>]*href="/agents/orgs/${ORG}/inboxes/${INBOX}\\?tab=runs"[^>]*>First page</a>`));
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=runs&amp;pageToken=next-1"`);
  });
});

describe('the inbox page: the approvals tab', () => {
  it('shows the request to the owner, with ApprovalDetails under the h2 of the tab', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listPendingApprovals: () => ({ approvals: [pending()] }) });
    const html = await renderPage({ tab: 'approvals' });
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListPendingApprovals']);
    expect(lastRequest<{ inboxPrn: string; orgPrn: string }>('ListPendingApprovals')).toMatchObject({ inboxPrn: inboxPrnOf(), orgPrn: `prn:pgs:iam:::organization/${ORG}` });
    expect(html).toContain(SECRET.tool);
    expect(html).toContain(SECRET.prompt);
    expect(html).toContain('data-testid="approval-details"');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<h3 class="text-lg font-semibold">Approval request<\/h3>/);
    // The expiry is a server-formatted time.
    expect(html).toContain('<dd data-testid="approval-expires"><time dateTime="2100-01-01T00:00:00Z" title="2100-01-01T00:00:00Z">1 Jan 2100, 00:00 UTC</time></dd>');
  });

  it('says that approvals are not configured, with no call, when the host has no agents.approvals; the other tabs work', async () => {
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.registry', 'agents.operations'] });
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [eventSummary()] }) });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('Approvals are not configured on this host');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox']);
    resetDiscoveryForTest();
    expect(await renderPage()).toContain('data-testid="event-table"');
  });

  it('says that approvals are not configured when the host has the capability but ApprovalService answers Unimplemented', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listPendingApprovals: () => {
        throw new ConnectError('no service', Code.Unimplemented);
      },
    });
    expect(await renderPage({ tab: 'approvals' })).toContain('Approvals are not configured on this host');
  });

  it('shows "Only the owner can see this" for a hidden approval of an admin, from the access and the hidden value', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.ADMIN }) }),
      listPendingApprovals: () => ({ approvals: [hiddenPending(InboxAccess.ADMIN, PendingApprovalHidden.NOT_OWNER)] }),
    });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('<p data-testid="approval-hidden">Only the owner can see this</p>');
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });

  it('shows the text of the approver client for an owner of a console that is not an approver client', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listPendingApprovals: () => ({ approvals: [hiddenPending(InboxAccess.OWNER, PendingApprovalHidden.APPROVER_CLIENT_REQUIRED)] }),
    });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('This console is not an approver client of the agent host. Ask your administrator.');
    expect(html).not.toContain('Only the owner can see this');
  });

  it('does not show an approval of another inbox', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listPendingApprovals: () => ({ approvals: [pending({ inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9') })] }),
    });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).not.toContain(SECRET.tool);
    expect(html).toContain('No approval waits for a decision.');
  });

  it('shows an error state, never an empty list, for a failed ListPendingApprovals', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listPendingApprovals: () => {
        throw new ConnectError('text', Code.Unavailable);
      },
    });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('No approval waits for a decision.');
    expect(html).not.toContain('Approvals are not configured');
  });

  it('keeps the pager of the approvals in the footer of the card', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listPendingApprovals: () => ({ approvals: [pending()], nextPageToken: 'next-1' }) });
    const card = divWith(await renderPage({ tab: 'approvals' }), 'data-testid="inbox-tab-content"');
    expect(divWith(card, 'data-slot="card-footer"')).toContain('aria-label="Approvals pages"');
  });
});

describe('the inbox page: the states of the host', () => {
  it('says that the host has no operations, with no call to OperatorService, for a host with only agents.registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '0.6.0', capabilities: ['agents.registry'] });
    const html = await renderPage();
    expect(html).toContain('Inboxes are not configured on this host');
    expect(html).not.toContain('Agents are not available');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that the agent host is not available, which is not the same text, when the host does not answer', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('Inboxes are not configured on this host');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('calls notFound(), and reads nothing more, for an inbox that is of another organization', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG), agentName: 'other-org-agent' }) }),
      listInboxEvents: () => ({ events: [eventSummary()] }),
    });
    await expect(renderPage()).rejects.toThrow('called notFound()');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox']);
  });

  it('calls notFound() for an answer whose agent is of another organization', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox({ agentPrn: `prn:pgs:agents::${OTHER_ORG}:agent/${AGENT}` }) }) });
    await expect(renderPage()).rejects.toThrow('called notFound()');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox']);
  });

  it('calls notFound() for an answer with another inbox id', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox({ inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9') }) }) });
    await expect(renderPage()).rejects.toThrow('called notFound()');
  });

  it('calls notFound(), with no call, for an org or an inbox that is not a UUID', async () => {
    await expect(renderPage({}, 'not-a-uuid')).rejects.toThrow('called notFound()');
    await expect(renderPage({}, ORG, 'not-a-uuid')).rejects.toThrow('called notFound()');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('calls forbidden() when the host refuses the inbox', async () => {
    await expect(renderPage()).rejects.toThrow('called forbidden()');
    expect(forbiddenMock).toHaveBeenCalledTimes(1);
  });

  it('shows the sign-in link for an unauthenticated answer of the host', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-presentation="relogin"');
    expect(html).toContain('Sign in again');
  });

  it('shows the error state, with no text of the host, for an unavailable host', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => {
        throw new ConnectError('internal text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text 4711');
  });

  it('writes no text of the host and no content into the log', async () => {
    const written: string[] = [];
    vi.spyOn(process.stdout, 'write').mockImplementation((chunk) => {
      written.push(String(chunk));
      return true;
    });
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => {
        throw agentsError(Code.Unavailable, 'iam-unavailable', `leak ${SECRET.subject} ${inboxPrnOf()}`);
      },
    });
    await renderPage();
    const log = written.join('');
    expect(log).toContain('agents.call_failed');
    expect(log).toContain('ListInboxEvents');
    expect(log).not.toContain(SECRET.subject);
    expect(log).not.toContain(inboxPrnOf());
    expect(log).not.toContain('prn:pgs');
  });
});

describe('what an admin sees', () => {
  it('shows the access level, the events, and "Only the owner can see this" for each private field of a run', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.ADMIN }) }),
      // A host that wrongly sends the private fields: the page must not show them.
      listRuns: () => ({ runs: [run({ access: InboxAccess.ADMIN })] }),
    });
    const html = await renderPage({ tab: 'runs' });
    expect(html).toContain('data-testid="inbox-access">Administrator<');
    expect(html.match(/Only the owner can see this/g)).toHaveLength(2);
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });

  it('keeps every private text out of the HTML and of the props of every element for an admin', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.ADMIN }) }),
      listRuns: () => ({ runs: [run({ access: InboxAccess.ADMIN })] }),
      listPendingApprovals: () => ({ approvals: [pending({ access: InboxAccess.ADMIN, hidden: PendingApprovalHidden.NOT_OWNER })] }),
    });
    for (const tab of ['runs', 'approvals']) {
      const flight = await flightOf(await element({ tab }));
      for (const secret of SECRETS) {
        expect(flight.text).not.toContain(secret);
        expect(inZone(await element({ tab }))).not.toContain(secret);
      }
      // No whole proto message is a prop.
      expect(flight.protoMessages).toBe(0);
    }
  });

  it('shows the approval of an owner and the output of an admin of a service account', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT, principalPrn: PRINCIPAL }) }),
      listRuns: () => ({ runs: [run({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT })] }),
    });
    const html = await renderPage({ tab: 'runs' });
    expect(html).toContain('data-testid="inbox-access">Administrator of a service account<');
    expect(html).toContain(SECRET.output);
    expect(html).not.toContain('Only the owner can see this');
  });

  it('shows no approval content to an admin of a service account, with the text from the access', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }) }),
      // The host sets no `hidden` value here: the ACCESS decides the text.
      listPendingApprovals: () => ({ approvals: [pending({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT })] }),
    });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('Only the owner can see this');
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });
});

describe('the inbox page: a long run text in the list of runs', () => {
  const LIMIT = 20_000;
  const showRuns = async (finalOutput: string): Promise<string> => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run({ finalOutput, error: '' })] }) });
    return await renderPage({ tab: 'runs' });
  };

  it('shows an output of exactly 20 000 characters whole, with no note', async () => {
    const html = await showRuns(`${'a'.repeat(LIMIT - 3)}END`);
    expect(html).toContain('END');
    expect(html).not.toContain('is cut.');
  });

  it('cuts an output of 20 001 characters and says so', async () => {
    const html = await showRuns(`${'a'.repeat(LIMIT)}END`);
    expect(html).not.toContain('END');
    expect(html).toContain('data-testid="run-output-cut">The output is cut.<');
    expect(html.match(/a/g)?.length ?? 0).toBeGreaterThanOrEqual(LIMIT);
  });

  it('never cuts in the middle of a surrogate pair', async () => {
    // The emoji is two UTF-16 units at the places 19 999 and 20 000.
    const text = `${'a'.repeat(LIMIT - 1)}\u{1F600}TAIL-MARK`;
    const cut = cutText(text, LIMIT);
    expect(cut.cut).toBe(true);
    expect(cut.text).toBe('a'.repeat(LIMIT - 1));
    const html = await showRuns(text);
    expect(html).not.toContain('\u{1F600}');
    expect(html).not.toMatch(/[\ud800-\udbff](?![\udc00-\udfff])/);
    expect(html).toContain('The output is cut.');
  });

  it('says "The error is cut." and not the output note when only the error is long', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run({ finalOutput: 'short', error: 'e'.repeat(LIMIT + 1) })] }) });
    const html = await renderPage({ tab: 'runs' });
    expect(html).toContain('data-testid="run-error-cut">The error is cut.<');
    expect(html).not.toContain('The output is cut.');
  });

  it('keeps a whole pair that ends exactly at the border', async () => {
    const text = `${'a'.repeat(LIMIT - 2)}\u{1F600}TAIL-MARK`;
    const html = await showRuns(text);
    expect(html).toContain('\u{1F600}');
    expect(html).not.toContain('TAIL-MARK');
  });

  it('cuts the text of the server, not only the page: the prop has no more than 20 000 characters', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run({ finalOutput: 'b'.repeat(500_000) })] }) });
    const flight = await flightOf(await element({ tab: 'runs' }));
    expect(flight.text).not.toContain('b'.repeat(LIMIT + 1));
    expect(flight.text.length).toBeLessThan(150_000);
  });
});

describe('the inbox page: the facts of a run, an approval and an inbox', () => {
  it('shows the report of a run in the list', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listRuns: () => ({ runs: [run({ report: 'silent' })] }) });
    expect(await renderPage({ tab: 'runs' })).toContain('data-testid="run-report">silent<');
  });

  it('shows each error class of the host: transient, deterministic and host_fault', async () => {
    const runs = ['transient', 'deterministic', 'host_fault'].map((errorClass, i) => run({ runId: `0190a1e2-0000-7000-8000-00000000020${i}`, errorClass }));
    env.agents.setHandlers(operatorHost({ inboxes: [operatedInbox()], runs }));
    const html = await renderPage({ tab: 'runs' });
    for (const errorClass of ['transient', 'deterministic', 'host_fault']) expect(html).toContain(`>${errorClass}<`);
  });

  it('shows the creation time and the access of a pending approval', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listPendingApprovals: () => ({ approvals: [pending()] }) });
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('data-testid="pending-created">Created <time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">');
    expect(html).toContain('data-testid="pending-access">Your access: Owner<');
  });

  it('shows "Archived" in the header of an inbox of an archived agent, and only then', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox({ agentArchived: true }) }), listInboxEvents: () => ({ events: [] }) });
    expect(await renderPage()).toContain('data-testid="inbox-archived"');
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [] }) });
    expect(await renderPage()).not.toContain('data-testid="inbox-archived"');
  });
});

describe('the inbox page against a host that behaves as the real one', () => {
  const OTHER = '0190a1e0-0000-7000-8000-0000000000b9';
  const data = {
    inboxes: [operatedInbox()],
    events: Array.from({ length: 3 }, (_, i) => ({ inboxPrn: inboxPrnOf(), summary: eventSummary({ eventId: `0190a1e1-0000-7000-8000-00000000010${i}` }) })),
    runs: Array.from({ length: 3 }, (_, i) => run({ runId: `0190a1e2-0000-7000-8000-00000000010${i}` })),
    pending: [pending()],
  };

  it('shows the first page link for a runs token that is of another list, and for one of another inbox', async () => {
    env.agents.setHandlers(operatorHost(data));
    for (const token of [tokenOf('events', [inboxPrnOf(), '3'], 1), tokenOf('runs-inbox', [inboxPrnOf(OTHER)], 1), 'v2.junk', 'x']) {
      const html = await renderPage({ tab: 'runs', pageToken: token });
      expect(html, token).toContain('data-testid="bad-token"');
      expect(html, token).not.toContain('data-testid="run-table"');
    }
    expect(await renderPage({ tab: 'runs', pageToken: tokenOf('runs-inbox', [inboxPrnOf()], 1) })).toContain('data-testid="run-table"');
  });

  it('shows the first page link for an approvals token that the host refuses', async () => {
    env.agents.setHandlers(operatorHost(data));
    const html = await renderPage({ tab: 'approvals', pageToken: tokenOf('approvals', [`prn:pgs:iam:::organization/${ORG}`, inboxPrnOf(OTHER)], 1) });
    expect(html).toContain('data-testid="bad-token"');
    expect(html).not.toContain('data-testid="pending-approvals"');
  });

  it('filters the approvals by inbox, as the host does', async () => {
    env.agents.setHandlers(
      operatorHost({ ...data, pending: [pending(), pending({ approvalId: '0190a1e3-0000-7000-8000-0000000000f9', inboxPrn: inboxPrnOf(OTHER), agentName: 'other-inbox-agent' })] }),
    );
    const html = await renderPage({ tab: 'approvals' });
    expect(html).toContain('data-testid="pending-approvals"');
    expect(html).not.toContain('other-inbox-agent');
  });

  it('refuses an events token of another status filter, so a change of filter starts at the first page', async () => {
    env.agents.setHandlers(operatorHost(data));
    const dead = tokenOf('events', [inboxPrnOf(), String(InboxEventStatus.DEAD)], 1);
    expect(await renderPage({ tab: 'events', status: 'done', pageToken: dead })).toContain('data-testid="bad-token"');
  });
});

describe('an unauthenticated answer inside a tab', () => {
  const expired = (): never => {
    throw new ConnectError('token', Code.Unauthenticated);
  };

  it.each([
    ['events', { listInboxEvents: expired }],
    ['runs', { listRuns: expired }],
    ['approvals', { listPendingApprovals: expired }],
  ] as const)('shows the sign-in link in the %s tab, once', async (tab, handler) => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), ...handler });
    const html = await renderPage({ tab });
    expect(html).toContain('data-presentation="relogin"');
    expect(html.match(/>Sign in again</g)).toHaveLength(1);
  });
});

describe('the inbox page: the memory tab', () => {
  const FILES = [
    { inboxPrn: inboxPrnOf(), path: '/notes/todo.md', content: 'SECRET-MEMORY-CONTENT-4711' },
    { inboxPrn: inboxPrnOf(), path: '/a.md', content: 'héllo' },
  ];
  const serveMemory = (inbox: Record<string, unknown>, data: Partial<Parameters<typeof operatorHost>[0]> = {}): void => {
    env.agents.setHandlers(operatorHost({ inboxes: [inbox], memory: FILES, ...data }));
  };
  beforeEach(() => {
    resetHost(env, MEMORY_CAPABILITIES);
  });

  it('shows the files of the owner with path and size, in byte order, and reads only the list', async () => {
    serveMemory(operatedInbox());
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('data-tab="memory"');
    expect(html).toContain('data-testid="memory-files"');
    expect(html.indexOf('/a.md')).toBeGreaterThan(-1);
    expect(html.indexOf('/a.md')).toBeLessThan(html.indexOf('/notes/todo.md'));
    // `héllo` is 6 bytes in UTF-8.
    const rows = html.match(/<tr[^>]*data-testid="memory-file"[^>]*>[\s\S]*?<\/tr>/g) ?? [];
    const row = rows.find((candidate) => candidate.includes('/a.md'));
    expect(row).toBeDefined();
    expect(row).toMatch(/<td[^>]*>6 bytes<\/td>/);
    expect(html).not.toContain('SECRET-MEMORY-CONTENT-4711');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListMemoryFiles']);
    expect(lastRequest<{ inboxPrn: string }>('ListMemoryFiles').inboxPrn).toBe(inboxPrnOf());
    expect(html).toMatch(/data-testid="tab-memory"/);
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="tab-memory"|data-testid="tab-memory"[^>]*aria-current="page"/);
    expect(html).not.toContain('data-testid="memory-owner-only"');
  });

  it('shows no path in any link or URL of the page', async () => {
    serveMemory(operatedInbox());
    const html = await renderPage({ tab: 'memory' });
    for (const href of html.match(/href="[^"]*"/g) ?? []) expect(href).not.toMatch(/todo\.md|a\.md|notes/);
  });

  it('shows the list and the owner text to an admin of a person, with no content', async () => {
    serveMemory(operatedInbox({ access: InboxAccess.ADMIN }));
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('/notes/todo.md');
    expect(html).toContain('data-testid="memory-owner-only"');
    expect(html).toContain('Only the owner can read or change a file.');
    expect(html).not.toContain('SECRET-MEMORY-CONTENT-4711');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListMemoryFiles']);
  });

  it('does not show the owner text to an admin of a service account, who can edit', async () => {
    serveMemory(operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }));
    expect(await renderPage({ tab: 'memory' })).not.toContain('data-testid="memory-owner-only"');
  });

  it('hides the tab without the capability, and ?tab=memory shows the events tab with no memory call', async () => {
    resetHost(env);
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [eventSummary()] }) });
    const html = await renderPage({ tab: 'memory' });
    expect(html).not.toContain('data-testid="tab-memory"');
    expect(html).toContain('data-tab="events"');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListInboxEvents']);
  });

  it('shows the tab with the capability on every other tab', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [] }) });
    expect(await renderPage()).toContain('data-testid="tab-memory"');
  });

  it('shows an empty state for an inbox with no file', async () => {
    serveMemory(operatedInbox(), { memory: [] });
    expect(await renderPage({ tab: 'memory' })).toContain('This agent has no memory files.');
  });

  it('shows the section error, never an empty list, when the list fails', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listMemoryFiles: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('This agent has no memory files.');
    expect(html).not.toContain('upstream text 4711');
    expect(html).toContain('data-testid="inbox-header"');
  });

  it('lists the files of an archived agent', async () => {
    serveMemory(operatedInbox({ agentArchived: true }));
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('data-testid="inbox-archived"');
    expect(html).toContain('/notes/todo.md');
  });

  it('shows a path with markup as text', async () => {
    // The real host refuses such a path. The fake sends one, as a leaky host could.
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listMemoryFiles: () => ({ files: [{ path: '/<b>x</b>.md', sizeBytes: 1n }], access: InboxAccess.OWNER, maxFileBytes: 65_536n }),
    });
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('&lt;b&gt;x&lt;/b&gt;.md');
    expect(html).not.toContain('<b>x</b>');
  });

  it('says whether a run is active, and the file limit', async () => {
    serveMemory(operatedInbox(), { runActive: true, maxFileBytes: 1000 });
    const html = await renderPage({ tab: 'memory' });
    expect(html).toContain('data-testid="memory-run-active"');
    expect(html).toContain('1000 bytes');
    serveMemory(operatedInbox(), { runActive: false });
    expect(await renderPage({ tab: 'memory' })).not.toContain('data-testid="memory-run-active"');
  });

  it('puts no path and no content in a log line', async () => {
    const lines: string[] = [];
    const spy = vi.spyOn(process.stdout, 'write').mockImplementation((chunk: unknown) => {
      lines.push(String(chunk));
      return true;
    });
    try {
      env.agents.setHandlers({
        getOperatedInbox: () => ({ inbox: operatedInbox() }),
        listMemoryFiles: () => {
          throw agentsError(Code.Unavailable, 'iam-unavailable', 'leak /notes/todo.md SECRET-MEMORY-CONTENT-4711');
        },
      });
      await renderPage({ tab: 'memory' });
    } finally {
      spy.mockRestore();
    }
    const log = lines.join('');
    expect(log).toContain('agents.call_failed');
    expect(log).toContain('ListMemoryFiles');
    expect(log).not.toMatch(/todo\.md|SECRET-MEMORY|\/notes/);
  });

  it('sends no whole proto message to a component', async () => {
    serveMemory(operatedInbox());
    const flight = await flightOf(await element({ tab: 'memory' }));
    expect(flight.protoMessages).toBe(0);
    expect(flight.text).not.toContain('SECRET-MEMORY-CONTENT-4711');
  });
});

describe('the inbox page: the timers tab', () => {
  // R1: the console reads the real clock for `duePast`, so a seed is far in the past or far ahead.
  const PAST = 1577836800n; // 2020-01-01T00:00Z
  const FUTURE = 4070908800n; // 2099-01-01T00:00Z
  const T1 = '0190a1e1-0000-7000-8000-0000000000a1';
  const T2 = '0190a1e1-0000-7000-8000-0000000000a2';
  const T3 = '0190a1e1-0000-7000-8000-0000000000a3';
  const SEEDS = [
    { inboxPrn: inboxPrnOf(), seed: { timerId: T1, kind: 'follow-up', createdAt: 1n, scheduledAt: FUTURE, note: 'SECRET-TIMER-NOTE-4711' } },
    { inboxPrn: inboxPrnOf(), seed: { timerId: T2, kind: 'follow-up', status: 'paused', createdAt: 2n, scheduledAt: PAST } },
    {
      inboxPrn: inboxPrnOf(),
      seed: { timerId: T3, kind: 'schedule', status: 'failed', createdAt: 3n, scheduledAt: PAST, cron: '0 9 * * *', tz: 'Europe/Berlin', fireAttempts: 5, failure: 'SECRET-TIMER-FAILURE-4711' },
    },
  ] as const;
  const serveTimers = (inbox: Record<string, unknown>, data: Partial<Parameters<typeof operatorHost>[0]> = {}): void => {
    env.agents.setHandlers(operatorHost({ inboxes: [inbox], timers: SEEDS, ...data }));
  };
  beforeEach(() => {
    resetHost(env, TIMER_CAPABILITIES);
  });

  it('lists the live timers with ListTimers only', async () => {
    serveTimers(operatedInbox());
    const html = await renderPage({ tab: 'timers' });
    expect(html).toContain('data-tab="timers"');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListTimers']);
    expect(lastRequest<{ filter: number; inboxPrn: string; pageSize: number }>('ListTimers')).toMatchObject({ filter: TimerListFilter.LIVE, inboxPrn: inboxPrnOf(), pageSize: 50 });
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="tab-timers"|data-testid="tab-timers"[^>]*aria-current="page"/);
    expect(html.match(/data-testid="timer-row"/g)).toHaveLength(2);
    expect(html).toContain(`data-timer-id="${T1}"`);
    expect(html).toContain(`data-timer-id="${T2}"`);
    expect(html).not.toContain(`data-timer-id="${T3}"`);
    expect(html).toContain('Next 1 Jan 2099, 00:00 UTC');
    expect(html).toContain('It fires at once when you resume it.');
    expect(html).toContain('A pause stops this timer.');
  });

  it('?timers=failed sends the failed filter', async () => {
    serveTimers(operatedInbox());
    const html = await renderPage({ tab: 'timers', timers: 'failed' });
    expect(lastRequest<{ filter: number }>('ListTimers').filter).toBe(TimerListFilter.FAILED);
    expect(html).toContain(`data-timer-id="${T3}"`);
    expect(html).toContain('data-status="failed"');
    expect(html).toContain('Tried 5 times');
    expect(html).toMatch(/aria-current="page"[^>]*data-testid="timers-failed"|data-testid="timers-failed"[^>]*aria-current="page"/);
  });

  it('uses the live filter for a junk or array timers value', async () => {
    serveTimers(operatedInbox());
    await renderPage({ tab: 'timers', timers: ['failed', 'live'] });
    expect(lastRequest<{ filter: number }>('ListTimers').filter).toBe(TimerListFilter.LIVE);
    await renderPage({ tab: 'timers', timers: 'x<script>' });
    expect(lastRequest<{ filter: number }>('ListTimers').filter).toBe(TimerListFilter.LIVE);
  });

  it('shows the note to the owner and "Only the owner can see this" to an admin, with no note in the HTML', async () => {
    serveTimers(operatedInbox());
    const owner = await renderPage({ tab: 'timers' });
    expect(owner).toContain('SECRET-TIMER-NOTE-4711');
    // A leaky host sends the note to the admin too. The view drops it.
    serveTimers(operatedInbox({ access: InboxAccess.ADMIN }), { leakyTimers: true });
    const admin = await renderPage({ tab: 'timers' });
    expect(admin).toContain('Only the owner can see this');
    expect(admin).not.toContain('SECRET-TIMER-NOTE-4711');
    const failed = await renderPage({ tab: 'timers', timers: 'failed' });
    expect(failed).not.toContain('SECRET-TIMER-FAILURE-4711');
  });

  it('shows the failure text to the owner', async () => {
    serveTimers(operatedInbox());
    const html = await renderPage({ tab: 'timers', timers: 'failed' });
    expect(html).toContain('SECRET-TIMER-FAILURE-4711');
    expect(html).toContain('Failure');
  });

  it('hides the tab without agents.timers, and ?tab=timers shows events with no timer call', async () => {
    resetHost(env, MEMORY_CAPABILITIES);
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listInboxEvents: () => ({ events: [eventSummary()] }) });
    const html = await renderPage({ tab: 'timers' });
    expect(html).not.toContain('data-testid="tab-timers"');
    expect(html).toContain('data-tab="events"');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'ListInboxEvents']);
  });

  it('shows the tab order Events Runs Approvals Timers Memory', async () => {
    serveTimers(operatedInbox());
    const html = await renderPage({ tab: 'timers' });
    const order = ['events', 'runs', 'approvals', 'timers', 'memory'].map((tab) => html.indexOf(`data-testid="tab-${tab}"`));
    expect(order.every((index) => index > -1)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
  });

  it('shows a failed schedule with an unknown zone', async () => {
    serveTimers(operatedInbox(), {
      timers: [{ inboxPrn: inboxPrnOf(), seed: { timerId: T3, kind: 'schedule', status: 'failed', createdAt: 3n, scheduledAt: PAST, cron: '0 9 * * *', tz: 'Mars/Olympus', fireAttempts: 2 } }],
    });
    const html = await renderPage({ tab: 'timers', timers: 'failed' });
    expect(html).toContain('Due 1 Jan 2020, 00:00 UTC');
    expect(html).toContain('The console does not know this zone. The times are in UTC.');
    expect(html).toContain('Mars/Olympus');
  });

  it('renders a cron with <b> as text', async () => {
    serveTimers(operatedInbox(), {
      timers: [{ inboxPrn: inboxPrnOf(), seed: { timerId: T1, kind: 'schedule', createdAt: 1n, scheduledAt: FUTURE, cron: '<b>x</b> * * * *', tz: 'UTC', note: '<i>n</i>' } }],
    });
    const html = await renderPage({ tab: 'timers' });
    expect(html).toContain('&lt;b&gt;x&lt;/b&gt; * * * *');
    expect(html).toContain('&lt;i&gt;n&lt;/i&gt;');
    expect(html).not.toContain('<b>x</b>');
    expect(html).not.toContain('<i>n</i>');
  });

  it('shows the empty text', async () => {
    serveTimers(operatedInbox(), { timers: [] });
    expect(await renderPage({ tab: 'timers' })).toContain('This inbox has no live timers.');
    expect(await renderPage({ tab: 'timers', timers: 'failed' })).toContain('This inbox has no failed timers.');
  });

  it('shows the section error, never an empty list, for a failed ListTimers', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listTimers: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage({ tab: 'timers' });
    expect(html).toContain('data-testid="section-error"');
    expect(html).not.toContain('This inbox has no live timers.');
    expect(html).not.toContain('upstream text 4711');
    expect(html).toContain('data-testid="inbox-header"');
  });

  it('shows the first page link for a refused token', async () => {
    serveTimers(operatedInbox());
    const html = await renderPage({ tab: 'timers', timers: 'failed', pageToken: 'stale' });
    expect(html).toContain('data-testid="bad-token"');
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=timers&amp;timers=failed"`);
  });

  it('keeps the tab and the filter in the next page link', async () => {
    env.agents.setHandlers({ getOperatedInbox: () => ({ inbox: operatedInbox() }), listTimers: () => ({ timers: [], nextPageToken: 'next-1', access: InboxAccess.OWNER }) });
    const html = await renderPage({ tab: 'timers', timers: 'failed' });
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=timers&amp;timers=failed&amp;pageToken=next-1"`);
  });

  it('shows the archived text for an archived agent', async () => {
    serveTimers(operatedInbox({ agentArchived: true }));
    const html = await renderPage({ tab: 'timers' });
    expect(html).toContain('This agent is archived. Its timers cannot change.');
    expect(html).not.toContain('A pause stops this timer.');
    expect(html.match(/data-testid="timer-row"/g)).toHaveLength(2);
  });
});
