// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/approvals, with the REAL discovery(), the real clients, a fake agent host and a
// fake IAM. forbidden() and notFound() of next/navigation are MOCKED.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { InboxAccess, PendingApprovalHidden } from '@paigasus/sdk/agents';
import { operatorHost, tokenOf } from './host-fake';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { INBOX, ORG, OTHER_ORG, SECRET, SECRETS, flightOf, hiddenPending, inZone, inboxPrnOf, operatorMethods, pending, resetHost } from './operator-support';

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

const { default: ApprovalsPage } = await import('../../app/(console)/orgs/[org]/approvals/page');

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
});

type Query = Record<string, string | string[] | undefined>;

async function element(query: Query = {}, org: string = ORG): Promise<ReactNode> {
  return await ApprovalsPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
}
async function renderPage(query: Query = {}, org: string = ORG): Promise<string> {
  return inZone(await element(query, org));
}

describe('the approvals page', () => {
  it('shows the request to the owner, with one h1 and the approvals under h3', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending()] }) });
    const html = await renderPage();
    expect(operatorMethods(env)).toEqual(['ListPendingApprovals']);
    expect(html).toContain(SECRET.tool);
    expect(html).toContain(SECRET.prompt);
    expect(html).toContain(SECRET.args);
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(/<h3 class="text-lg font-semibold">Approval request<\/h3>/);
    // The expiry has the same text on the server and in the browser: it is a server-made time.
    expect(html).toContain('<time dateTime="2100-01-01T00:00:00Z" title="2100-01-01T00:00:00Z">1 Jan 2100, 00:00 UTC</time>');
    expect(html).toContain('<dd data-testid="approval-expires"><time dateTime="2100-01-01T00:00:00Z" title="2100-01-01T00:00:00Z">1 Jan 2100, 00:00 UTC</time></dd>');
    // The owner gets the decision form. Both buttons are disabled in the server render, until hydration.
    expect(html).toContain('data-testid="approval-decision"');
    expect(html.match(/<button[^>]*disabled=""[^>]*name="decision"/g)).toHaveLength(2);
    // The hidden fields are the inbox PRN and the approval id. `decision` belongs to the buttons.
    expect(html).toContain('name="inboxPrn"');
    expect(html).toContain('name="approvalId"');
    expect(html).not.toContain('type="hidden" name="decision"');
    // The decision replaces the form, and the page keeps the details. A State row of "open" would be wrong then.
    expect(html).not.toContain('data-testid="approval-state"');
  });

  it('asks the host for the organization, with the page size', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [] }) });
    await renderPage();
    expect(env.agents.operatorCalls[0]?.request).toMatchObject({ orgPrn: `prn:pgs:iam:::organization/${ORG}`, pageSize: 50, pageToken: '' });
  });

  it('links the agent name to its inbox when the host has operations, and shows text when it has not', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending()] }) });
    expect(await renderPage()).toContain(`<a href="/agents/orgs/${ORG}/inboxes/${INBOX}"><bdi>support</bdi></a>`);
    resetDiscoveryForTest();
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '1', capabilities: ['agents.approvals'] });
    const html = await renderPage();
    expect(html).not.toContain('/inboxes/');
    expect(html).toContain('support');
  });

  it('says "Only the owner can see this" for an admin, and shows no private text', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [hiddenPending(InboxAccess.ADMIN, PendingApprovalHidden.NOT_OWNER)] }) });
    const html = await renderPage();
    expect(html).toContain('Only the owner can see this');
    expect(html).toContain('support');
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });

  it('says it for an admin of a service account, from the access when the host gives no hidden value', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT })] }) });
    const html = await renderPage();
    expect(html).toContain('Only the owner can see this');
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });

  it('shows no private text for an admin even when the host sends the approval (a second layer), in the HTML and in every prop', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending({ access: InboxAccess.ADMIN, hidden: PendingApprovalHidden.NOT_OWNER })] }) });
    const html = await renderPage();
    const flight = await flightOf(await element());
    for (const secret of SECRETS) {
      expect(html).not.toContain(secret);
      expect(flight.text).not.toContain(secret);
    }
    expect(flight.protoMessages).toBe(0);
    expect(html).toContain('Only the owner can see this');
  });

  it('shows the text of the approver client for an owner of a console that is not an approver client', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [hiddenPending(InboxAccess.OWNER, PendingApprovalHidden.APPROVER_CLIENT_REQUIRED)] }) });
    const html = await renderPage();
    expect(html).toContain('This console is not an approver client of the agent host. Ask your administrator.');
    expect(html).not.toContain('Only the owner can see this');
  });

  it('shows "not available", not the owner text, for a hidden approval of an unknown access', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [hiddenPending(InboxAccess.UNSPECIFIED, PendingApprovalHidden.UNSPECIFIED)] }) });
    const html = await renderPage();
    expect(html).toContain('The details of this request are not available.');
    expect(html).not.toContain('Only the owner can see this');
  });

  it('shows the text from the agent as text, with no link and no markup', async () => {
    const base = pending() as { approval: Record<string, unknown> };
    env.agents.setHandlers({
      listPendingApprovals: () => ({
        approvals: [{ ...base, approval: { ...base.approval, prompt: '<a href="https://evil.example/p">p</a>', displayArgs: '<script>x</script> https://evil.example/a' } }],
      }),
    });
    const html = await renderPage();
    // The text of the agent is escaped. (React adds its own form replay script after the markup.)
    expect(html).not.toContain('<script>x');
    expect(html).not.toMatch(/<a [^>]*evil\.example/);
    expect(html).toContain('&lt;script&gt;x&lt;/script&gt; https://evil.example/a');
  });

  it('drops a row of an inbox of another organization', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG) })] }) });
    const html = await renderPage();
    expect(html).not.toContain(SECRET.tool);
    expect(html).toMatch(/<h3[^>]*>No approval waits for a decision\.<\/h3>/);
  });

  it('says that approvals are not configured, with no call, when the host has no agents.approvals', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '0.6.0', capabilities: ['agents.registry'] });
    const html = await renderPage();
    expect(html).toContain('Approvals are not configured on this host');
    expect(html).not.toContain('Agents are not available');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that the agent host is not available, with another text, when the host does not answer', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(html).not.toContain('Approvals are not configured on this host');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that approvals are not configured when ApprovalService answers Unimplemented', async () => {
    env.agents.setHandlers({
      listPendingApprovals: () => {
        throw new ConnectError('no service', Code.Unimplemented);
      },
    });
    expect(await renderPage()).toContain('Approvals are not configured on this host');
  });

  it('offers the first page for a page token that the host refuses', async () => {
    env.agents.setHandlers({
      listPendingApprovals: () => {
        throw agentsError(Code.InvalidArgument, 'invalid-cursor');
      },
    });
    const html = await renderPage({ pageToken: 'stale' });
    expect(html).toContain('data-testid="bad-token"');
    expect(html).toContain(`href="/agents/orgs/${ORG}/approvals"`);
    expect(html).not.toContain('data-testid="page-error"');
    expect((env.agents.operatorCalls[0]?.request as { pageToken: string }).pageToken).toBe('stale');
  });

  it('links to the next page, and to the first page when the URL has a token', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending()], nextPageToken: 'next-1' }) });
    const first = await renderPage();
    expect(first).toContain(`href="/agents/orgs/${ORG}/approvals?pageToken=next-1"`);
    expect(first).not.toContain('First page');
    expect(await renderPage({ pageToken: 'later' })).toContain('First page');
  });

  it('shows an error state, never an empty list, when the host cannot reach IAM', async () => {
    env.agents.setHandlers({
      listPendingApprovals: () => {
        throw new ConnectError('upstream text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('No approval waits for a decision.');
    expect(html).not.toContain('upstream text 4711');
  });

  it('shows the sign-in link for an unauthenticated answer', async () => {
    env.agents.setHandlers({
      listPendingApprovals: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-presentation="relogin"');
    expect(html).toContain('Sign in again');
  });

  it('calls forbidden() when the host refuses the caller', async () => {
    env.agents.setHandlers({
      listPendingApprovals: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    });
    await expect(renderPage()).rejects.toThrow('called forbidden()');
  });

  it('calls notFound(), with no call, for an org that is not a UUID', async () => {
    await expect(renderPage({}, 'x')).rejects.toThrow('called notFound()');
    expect(env.agents.operatorCalls).toEqual([]);
  });
});

describe('the facts of a pending approval', () => {
  it('shows the creation time and the access of the caller, with the agent name isolated', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending({ agentName: 'a\u202Eb' })] }) });
    const html = await renderPage();
    expect(html).toContain('data-testid="pending-created">Created <time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">14 Nov 2023, 22:13 UTC</time>');
    expect(html).toContain('data-testid="pending-access">Your access: Owner<');
    expect(html).toContain('<bdi>a\u202Eb</bdi>');
  });

  it('breaks a long word in the row text', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending({ agentName: 'x'.repeat(300) })] }) });
    expect(await renderPage()).toMatch(/<p [^>]*class="break-words text-sm" data-testid="pending-row">/);
  });
});

describe('the approvals page against a host that behaves as the real one', () => {
  it('shows the first page link for a token of another list or another inbox filter, and the page for its own token', async () => {
    const rows = Array.from({ length: 3 }, (_, i) => pending({ approvalId: `0190a1e3-0000-7000-8000-00000000010${i}` }));
    env.agents.setHandlers(operatorHost({ pending: rows }));
    const org = `prn:pgs:iam:::organization/${ORG}`;
    expect(await renderPage({ pageToken: tokenOf('approvals', [org, inboxPrnOf()], 1) })).toContain('data-testid="bad-token"');
    expect(await renderPage({ pageToken: tokenOf('runs-inbox', [org, ''], 1) })).toContain('data-testid="bad-token"');
    expect(await renderPage({ pageToken: tokenOf('approvals', [org, ''], 1) })).toContain('data-testid="pending-approvals"');
  });
});
