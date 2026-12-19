// SPDX-License-Identifier: Apache-2.0
//
// What the pages offer for the write actions (SMA-799 Task 11): the Replay button, and the decision form.
// The host decides on access. The page only chooses what it offers: the button props come from the ACCESS
// value of the answer and from the stored dead reason, never from a text or a client value.
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { EventDeadReason, InboxAccess, InboxEventStatus, PendingApprovalHidden } from '@paigasus/sdk/agents';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { EVENT, INBOX, ORG, content, eventSummary, flightOf, hiddenPending, inZone, inboxPrnOf, operatedInbox, pending, resetHost, run } from './operator-support';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode; prefetch?: boolean }) => (
    <a href={href} {...Object.fromEntries(Object.entries(rest).filter(([key]) => key !== 'prefetch'))}>
      {children}
    </a>
  ),
}));

const { default: EventPage } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/events/[event]/page');
const { default: InboxPage } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/page');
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
  resetHost(env);
});
afterEach(() => {
  resetDiscoveryForTest();
});

/** Every element in the tree whose component is called `name`. It walks `children`, and calls no component. */
function elementsNamed(node: ReactNode, name: string, out: ReactElement<Record<string, unknown>>[] = []): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) {
    for (const child of node as ReactNode[]) elementsNamed(child, name, out);
    return out;
  }
  if (!isValidElement(node)) return out;
  const element = node as ReactElement<Record<string, unknown>>;
  if (typeof element.type === 'function' && element.type.name === name) out.push(element);
  elementsNamed(element.props['children'] as ReactNode, name, out);
  return out;
}

const eventElement = async (): Promise<ReactNode> => await EventPage({ params: Promise.resolve({ org: ORG, inbox: INBOX, event: EVENT }) });
const inboxElement = async (): Promise<ReactNode> => await InboxPage({ params: Promise.resolve({ org: ORG, inbox: INBOX }), searchParams: Promise.resolve({}) });

function serveEvent(over: { summary?: Record<string, unknown>; access?: InboxAccess; inbox?: Record<string, unknown> } = {}): void {
  env.agents.setHandlers({
    getOperatedInbox: () => ({ inbox: over.inbox ?? operatedInbox() }),
    getInboxEvent: () => ({ event: eventSummary(over.summary), access: over.access ?? InboxAccess.OWNER, content: content(), runs: [run()] }),
  });
}

describe('the Replay button on the event page', () => {
  it('shows a disabled button for a dead event, before hydration', async () => {
    serveEvent();
    const html = inZone(await eventElement());
    expect(html).toMatch(/<button[^>]*data-testid="replay-button"/);
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*data-testid="replay-button"|<button[^>]*data-testid="replay-button"[^>]*disabled=""/);
  });

  it('keys the button by the event id, the replay count and the status, so a second death gives a new button', async () => {
    serveEvent({ summary: { replayCount: 1 } });
    const [button] = elementsNamed(await eventElement(), 'ReplayButton');
    expect(button?.key).toBe(`${EVENT}:1:dead`);
  });

  it('passes the owner flag, the inbox PRN and the event id, and no screened flag for a max-attempts event', async () => {
    serveEvent();
    const flight = (await flightOf(await eventElement())).text;
    expect(flight).toContain(`"inboxPrn":"${inboxPrnOf()}"`);
    expect(flight).toContain(`"eventId":"${EVENT}"`);
    expect(flight).toMatch(/"noToolRan":false,"owner":true,"archived":false/);
  });

  it('says that no tool ran only for a screened event at its first attempt that was never replayed', async () => {
    serveEvent({ summary: { deadReason: EventDeadReason.SCREENED, attempts: 1, replayCount: 0 } });
    expect((await flightOf(await eventElement())).text).toMatch(/"noToolRan":true/);
  });

  it.each([
    ['more than one attempt (an earlier claim passed the screen)', { attempts: 3, replayCount: 0 }],
    ['an earlier replay (an earlier life may have run a tool)', { attempts: 1, replayCount: 1 }],
  ])('does not say that no tool ran for a screened event with %s', async (_label, over) => {
    serveEvent({ summary: { deadReason: EventDeadReason.SCREENED, ...over } });
    expect((await flightOf(await eventElement())).text).toMatch(/"noToolRan":false/);
  });

  it('decides "screened" from the stored reason of the host, not from a text', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      getInboxEvent: () => ({ event: eventSummary({ attempts: 1 }), access: InboxAccess.OWNER, content: content({ lastError: 'screened: blocked', dataJson: 'screened' }), runs: [] }),
    });
    expect((await flightOf(await eventElement())).text).toMatch(/"noToolRan":false/);
  });

  it('does not offer the owner flag to an administrator, also for a service account', async () => {
    serveEvent({ access: InboxAccess.ADMIN, inbox: operatedInbox({ access: InboxAccess.ADMIN }) });
    expect((await flightOf(await eventElement())).text).toMatch(/"owner":false/);
    serveEvent({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT, inbox: operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }) });
    expect((await flightOf(await eventElement())).text).toMatch(/"owner":false/);
  });

  it('offers no button and says why for an archived agent', async () => {
    serveEvent({ inbox: operatedInbox({ agentArchived: true }) });
    const html = inZone(await eventElement());
    expect(html).not.toContain('data-testid="replay-button"');
    expect(html).toMatch(/data-testid="replay-archived"[^>]*>The agent is archived\. A replay is not possible\.</);
  });

  it.each([InboxEventStatus.PENDING, InboxEventStatus.DONE])('offers no replay for an event with the status %s', async (status) => {
    serveEvent({ summary: { status, deadReason: EventDeadReason.UNSPECIFIED } });
    expect(inZone(await eventElement())).not.toContain('replay-control');
  });
});

describe('the Replay button in the events tab', () => {
  it('shows one button for each dead event and none for an event of another status', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({
        events: [eventSummary(), eventSummary({ eventId: '0190a1e1-0000-7000-8000-0000000000c2', status: InboxEventStatus.PENDING })],
        access: InboxAccess.OWNER,
      }),
    });
    const html = inZone(await inboxElement());
    expect(html.match(/data-testid="replay-button"/g)).toHaveLength(1);
  });

  it('keys each button by the event id, the replay count and the status, and keeps the page token in the reload link', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      listInboxEvents: () => ({ events: [eventSummary({ replayCount: 2 })], access: InboxAccess.OWNER }),
    });
    const page = await InboxPage({ params: Promise.resolve({ org: ORG, inbox: INBOX }), searchParams: Promise.resolve({ pageToken: 'tok-1' }) });
    const [table] = elementsNamed(page, 'EventTable');
    expect(table).toBeDefined();
    const { EventTable } = await import('../../app/_components/event-table');
    const rendered = EventTable(table?.props as never);
    const [button] = elementsNamed(rendered, 'ReplayButton');
    expect(button?.key).toBe(`${EVENT}:2:dead`);
    expect(String(button?.props['reloadHref'])).toContain('pageToken=tok-1');
    expect(String(button?.props['reloadHref'])).toContain('tab=events');
  });

  it('passes the archived flag from the inbox header', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox({ agentArchived: true }) }),
      listInboxEvents: () => ({ events: [eventSummary()], access: InboxAccess.OWNER }),
    });
    const html = inZone(await inboxElement());
    expect(html).toContain('data-testid="replay-archived"');
    expect(html).not.toContain('data-testid="replay-button"');
  });
});

describe('the decision form on the approvals page', () => {
  const approvalsElement = async (): Promise<ReactNode> => await ApprovalsPage({ params: Promise.resolve({ org: ORG }), searchParams: Promise.resolve({}) });

  it('shows the two buttons for the owner with an approver client', async () => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [pending()] }) });
    expect(inZone(await approvalsElement()).match(/name="decision"/g)).toHaveLength(2);
  });

  it.each([
    ['an administrator', hiddenPending(InboxAccess.ADMIN, PendingApprovalHidden.NOT_OWNER)],
    ['an administrator of a service account', hiddenPending(InboxAccess.ADMIN_SERVICE_ACCOUNT, PendingApprovalHidden.NOT_OWNER)],
    ['an owner of a console that is no approver client', hiddenPending(InboxAccess.OWNER, PendingApprovalHidden.APPROVER_CLIENT_REQUIRED)],
  ])('shows no decision form for %s', async (_label, row) => {
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [row] }) });
    const html = inZone(await approvalsElement());
    expect(html).not.toContain('approval-decision');
    expect(html).not.toContain('name="decision"');
  });

  it('shows no decision form for a request that has expired', async () => {
    const row = pending({ expiresAt: { seconds: 1_000n, nanos: 0 } });
    (row['approval'] as Record<string, unknown>)['expiresAt'] = { seconds: 1_000n, nanos: 0 };
    env.agents.setHandlers({ listPendingApprovals: () => ({ approvals: [row] }) });
    expect(inZone(await approvalsElement())).not.toContain('name="decision"');
  });
});
