// SPDX-License-Identifier: Apache-2.0
//
// /agents/orgs/[org]/inboxes/[inbox]/events/[event], with the REAL discovery(), the real clients, a fake
// agent host and a fake IAM. forbidden() and notFound() of next/navigation are MOCKED.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { EventDeadReason, InboxAccess, InboxEventStatus } from '@paigasus/sdk/agents';
import { operatorHost } from './host-fake';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import {
  EVENT,
  INBOX,
  ORG,
  OTHER_ORG,
  PRINCIPAL,
  REPLAYER,
  SECRET,
  SECRETS,
  content,
  eventSummary,
  flightOf,
  inZone,
  inboxPrnOf,
  operatedInbox,
  operatorMethods,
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

const { default: EventPage } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/events/[event]/page');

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

async function element(org: string = ORG, inbox: string = INBOX, event: string = EVENT): Promise<ReactNode> {
  return await EventPage({ params: Promise.resolve({ org, inbox, event }) });
}
async function renderPage(org: string = ORG, inbox: string = INBOX, event: string = EVENT): Promise<string> {
  return inZone(await element(org, inbox, event));
}

type Detail = { event?: Record<string, unknown>; access?: InboxAccess; content?: Record<string, unknown> | undefined; runs?: Record<string, unknown>[] };

/** `canApprove`: the field `callerCanApprove` of GetOperatedInbox. `undefined`: an older host that does not set it. */
function serve(detail: Detail = {}, inbox: Record<string, unknown> = operatedInbox(), canApprove?: boolean): void {
  env.agents.setHandlers({
    getOperatedInbox: () => ({ inbox, ...(canApprove === undefined ? {} : { callerCanApprove: canApprove }) }),
    getInboxEvent: () => ({ event: eventSummary(), access: InboxAccess.OWNER, content: content(), runs: [run()], ...detail }),
  });
}

describe('the event page for an owner', () => {
  it('shows the facts, the body in a pre, and the runs', async () => {
    serve();
    const html = await renderPage();
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox', 'GetInboxEvent']);
    expect(html).toContain('data-testid="event-status">Dead<');
    expect(html).toContain('data-testid="event-dead-reason">Maximum attempts reached<');
    expect(html).toContain('ticket.created');
    expect(html).toContain('helpdesk');
    expect(html).toContain('owner@example.test');
    expect(html).toContain('<time dateTime="2023-11-14T22:13:20Z" title="2023-11-14T22:13:20Z">14 Nov 2023, 22:13 UTC</time>');
    expect(html).toMatch(/<pre[^>]*>\{&quot;note&quot;:&quot;SECRET-BODY-4711&quot;\}<\/pre>/);
    expect(html).toContain(SECRET.subject);
    expect(html).toContain(SECRET.lastError);
    expect(html).toContain('data-testid="event-run"');
    expect(html).toContain(SECRET.output);
    expect(html).toContain(SECRET.runError);
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(html).toMatch(new RegExp(`<a [^>]*href="/orgs/${ORG}/inboxes/${INBOX}"[^>]*><span class="\\[unicode-bidi:isolate\\]">\u2068support\u2069 \\(owner@example\\.test\\)</span></a>`));
    expect(html).not.toContain('Only the owner can see this');
  });

  it('shows "unknown" for a dead event with no reason', async () => {
    serve({ event: eventSummary({ deadReason: EventDeadReason.UNSPECIFIED }) });
    expect(await renderPage()).toContain('data-testid="event-dead-reason">unknown<');
  });

  it('shows no reason for an event that is not dead', async () => {
    serve({ event: eventSummary({ status: InboxEventStatus.DONE, deadReason: EventDeadReason.UNSPECIFIED }) });
    expect(await renderPage()).not.toContain('data-testid="event-dead-reason"');
  });

  it('shows the body, the subject and the error as text: no HTML, no link', async () => {
    serve({
      content: content({
        subject: '<b>bold</b> https://evil.example/subject',
        dataJson: '<script>alert(1)</script> [click](https://evil.example/md) https://evil.example/raw',
        lastError: '<a href="https://evil.example/err">x</a>',
      }),
      runs: [run({ finalOutput: '<iframe src=x></iframe> https://evil.example/out', error: '<a href="https://evil.example/runerr">y</a>' })],
    });
    const html = await renderPage();
    expect(html).not.toContain('<script>');
    expect(html).not.toContain('<b>');
    expect(html).not.toContain('<iframe');
    expect(html).not.toContain('evil.example"');
    expect(html).not.toMatch(/<a [^>]*evil\.example/);
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
    expect(html).toContain('https://evil.example/raw');
  });

  it('shows a body that is not JSON as the host sent it', async () => {
    serve({ content: content({ dataJson: 'plain text, line 1\nline 2 \u0000 <not json' }) });
    const html = await renderPage();
    expect(html).toContain('plain text, line 1\nline 2 \u0000 &lt;not json');
  });

  it('shows the note when the host cut the body', async () => {
    serve({ content: content({ dataJson: '{"a":"b', dataTruncated: true }) });
    const html = await renderPage();
    expect(html).toContain('data-testid="event-body-cut"');
    expect(html).toContain('The agent host cut this body.');
    // The note says "The text below". It must stand BEFORE the body, so that "below" points at the body.
    const note = html.indexOf('data-testid="event-body-cut"');
    const body = html.indexOf('{&quot;a&quot;:&quot;b');
    expect(body).toBeGreaterThan(-1);
    expect(note).toBeLessThan(body);
    expect(html.indexOf('data-testid="event-last-error"')).toBeGreaterThan(body);
  });

  it('shows no cut note for a body that is whole', async () => {
    serve();
    expect(await renderPage()).not.toContain('data-testid="event-body-cut"');
  });

  it('does not show "Only the owner can see this" for an owner with empty fields', async () => {
    serve({ content: content({ subject: '', dataJson: '', lastError: '' }), runs: [run({ finalOutput: '', error: undefined })] });
    const html = await renderPage();
    expect(html).not.toContain('Only the owner can see this');
    expect(html).toContain('None');
  });

  it('shows the replays and the person who replayed', async () => {
    serve({ event: eventSummary({ replayCount: 3, replayedAt: { seconds: 1_700_000_100n, nanos: 0 }, replayedBy: REPLAYER }) });
    const html = await renderPage();
    expect(html).toContain(`by ${REPLAYER}`);
    expect(html).toMatch(/data-testid="event-replays">3/);
  });

  it('shows an empty state for an event that no run has claimed', async () => {
    serve({ runs: [] });
    expect(await renderPage()).toMatch(/<h3[^>]*>No run has claimed this event\.<\/h3>/);
  });

  it('shows the PRN of the principal when BatchGetUsers fails, and the page still shows', async () => {
    serve();
    env.iam.setHandlers({
      'users.batchGetUsers': () => {
        throw new ConnectError('iam down', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain(PRINCIPAL);
    expect(html).toContain('data-testid="event-facts"');
  });

  it('drops a run of another inbox', async () => {
    serve({ runs: [run({ inboxPrn: inboxPrnOf('0190a1e0-0000-7000-8000-0000000000b9'), finalOutput: 'OTHER-INBOX-OUTPUT' })] });
    const html = await renderPage();
    expect(html).not.toContain('OTHER-INBOX-OUTPUT');
    expect(html).toContain('No run has claimed this event.');
  });
});

describe('what an admin sees on the event page', () => {
  const admin = (): void => {
    serve(
      // A host that wrongly sends the private fields too: the page must not show them.
      { access: InboxAccess.ADMIN, runs: [run({ access: InboxAccess.ADMIN })] },
      operatedInbox({ access: InboxAccess.ADMIN }),
    );
  };

  it('shows "Only the owner can see this" for each private field, and no private text', async () => {
    admin();
    const html = await renderPage();
    // The subject, the body and the last error, and the output and the error of one run.
    expect(html.match(/Only the owner can see this/g)).toHaveLength(5);
    for (const secret of SECRETS) expect(html).not.toContain(secret);
    expect(html).toContain('data-testid="event-access">Administrator<');
    // The facts that are safe stay.
    expect(html).toContain('ticket.created');
  });

  it('has no private text in the props of any element, and no whole proto message', async () => {
    admin();
    const flight = await flightOf(await element());
    for (const secret of SECRETS) expect(flight.text).not.toContain(secret);
    expect(flight.protoMessages).toBe(0);
  });

  it('shows the private fields for an admin of a service account', async () => {
    serve({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT, runs: [run({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT })] }, operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }));
    const html = await renderPage();
    expect(html).toContain(SECRET.subject);
    expect(html).toContain(SECRET.output);
    expect(html).not.toContain('Only the owner can see this');
  });

  it('shows "Not available", and no private text, for an access level that it does not know', async () => {
    serve({ access: InboxAccess.UNSPECIFIED, runs: [run({ access: InboxAccess.UNSPECIFIED })] });
    const html = await renderPage();
    expect(html).toContain('data-testid="private-unknown"');
    for (const secret of SECRETS) expect(html).not.toContain(secret);
  });
});

describe('the checks of the event page', () => {
  it('calls notFound(), and does not read the event, for an inbox of another organization', async () => {
    serve({}, operatedInbox({ inboxPrn: inboxPrnOf(INBOX, OTHER_ORG) }));
    await expect(renderPage()).rejects.toThrow('called notFound()');
    expect(operatorMethods(env)).toEqual(['GetOperatedInbox']);
  });

  it('calls notFound() for an answer with another event', async () => {
    serve({ event: eventSummary({ eventId: '0190a1e1-0000-7000-8000-0000000000c9' }) });
    await expect(renderPage()).rejects.toThrow('called notFound()');
  });

  it('calls notFound() when the host says that the event is not in this inbox', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      getInboxEvent: () => {
        throw agentsError(Code.NotFound, 'not-found');
      },
    });
    await expect(renderPage()).rejects.toThrow('called notFound()');
  });

  it('calls notFound(), with no call, for an org, an inbox or an event that is not a UUID', async () => {
    await expect(renderPage('x')).rejects.toThrow('called notFound()');
    await expect(renderPage(ORG, 'x')).rejects.toThrow('called notFound()');
    await expect(renderPage(ORG, INBOX, 'x')).rejects.toThrow('called notFound()');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that the host has no operations, with no call, for a host with only agents.registry', async () => {
    env.agentsHttp.setServiceInfo({ service: 'agents', version: '0.6.0', capabilities: ['agents.registry'] });
    const html = await renderPage();
    expect(html).toContain('Inboxes are not configured on this host');
    expect(html.match(/<h1[ >]/g)).toHaveLength(1);
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('says that the agent host is not available when the host does not answer', async () => {
    env.agentsHttp.setReachable(false);
    const html = await renderPage();
    expect(html).toContain('Agents are not available');
    expect(env.agents.operatorCalls).toEqual([]);
  });

  it('shows the error state, with no text of the host, for a failed GetInboxEvent', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      getInboxEvent: () => {
        throw new ConnectError('internal text 4711', Code.Unavailable);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-testid="page-error"');
    expect(html).not.toContain('internal text 4711');
  });

  it('calls forbidden() when the host refuses the inbox', async () => {
    await expect(renderPage()).rejects.toThrow('called forbidden()');
  });
});

describe('the facts of a run on the event page', () => {
  it('shows the finish time, the tokens and the report of each run', async () => {
    serve({ runs: [run({ report: 'message' })] });
    const html = await renderPage();
    expect(html).toContain('data-testid="run-finished"><time dateTime="2023-11-14T22:14:20Z" title="2023-11-14T22:14:20Z">14 Nov 2023, 22:14 UTC</time>');
    expect(html).toContain('data-testid="run-tokens">120 in, 30 out<');
    expect(html).toContain('data-testid="run-report">message<');
  });

  it('shows "None" for the tokens that the host does not give, and no report row for an empty report', async () => {
    serve({ runs: [run({ inputTokens: undefined, outputTokens: undefined, report: '' })] });
    const html = await renderPage();
    expect(html).toContain('data-testid="run-tokens">None<');
    expect(html).not.toContain('data-testid="run-report"');
  });

  it('shows the whole output of a run, also a very long one', async () => {
    const long = `${'x'.repeat(30_000)}END-OF-OUTPUT`;
    serve({ runs: [run({ finalOutput: long })] });
    const html = await renderPage();
    expect(html).toContain('END-OF-OUTPUT');
    expect(html).not.toContain('is cut.');
  });
});

describe('the number of runs on the event page', () => {
  const runs = (count: number): Record<string, unknown>[] => Array.from({ length: count }, (_, i) => run({ runId: `0190a1e2-0000-7000-8000-0000000001${String(i).padStart(2, '0')}` }));

  it('says that only the last 20 runs are shown when the host sent 20', async () => {
    serve({ runs: runs(20) });
    const html = await renderPage();
    expect(html).toContain('Only the last 20 runs are shown.');
    expect(html.match(/data-testid="event-run"/g)).toHaveLength(20);
  });

  it('has no such note for 19 runs', async () => {
    serve({ runs: runs(19) });
    expect(await renderPage()).not.toContain('Only the last 20 runs are shown.');
  });

  it('gets at most 20 runs from a host that holds more, and says so', async () => {
    env.agents.setHandlers(
      operatorHost({
        inboxes: [operatedInbox()],
        events: [{ inboxPrn: inboxPrnOf(), summary: eventSummary(), content: content(), runs: runs(25) }],
      }),
    );
    const html = await renderPage();
    expect(html.match(/data-testid="event-run"/g)).toHaveLength(20);
    expect(html).toContain('Only the last 20 runs are shown.');
  });
});

describe('a content that is missing from the answer', () => {
  it('shows "Not available", and not "None", for an owner whose answer has no content', async () => {
    serve({ content: undefined });
    const html = await renderPage();
    for (const id of ['event-subject', 'event-body', 'event-last-error']) expect(html).toMatch(new RegExp(`data-testid="${id}"[^>]*><span data-testid="private-unknown">Not available</span>`));
    expect(html).not.toContain('>None<');
    expect(html).not.toContain('Only the owner can see this');
  });
});

describe('the event page against a host that behaves as the real one', () => {
  const OTHER_EVENT = '0190a1e1-0000-7000-8000-0000000000c9';

  it('calls notFound() for an event id of the right inbox that the host does not hold (NotFound)', async () => {
    env.agents.setHandlers(operatorHost({ inboxes: [operatedInbox()], events: [{ inboxPrn: inboxPrnOf(), summary: eventSummary(), content: content() }] }));
    expect(await renderPage()).toContain('data-testid="event-page"');
    await expect(renderPage(ORG, INBOX, OTHER_EVENT)).rejects.toThrow('called notFound()');
  });

  it('shows the sign-in link when GetInboxEvent is unauthenticated', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => ({ inbox: operatedInbox() }),
      getInboxEvent: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    const html = await renderPage();
    expect(html).toContain('data-presentation="relogin"');
    expect(html.match(/>Sign in again</g)).toHaveLength(1);
  });

  it('shows the sign-in link when GetOperatedInbox is unauthenticated', async () => {
    env.agents.setHandlers({
      getOperatedInbox: () => {
        throw new ConnectError('token', Code.Unauthenticated);
      },
    });
    expect(await renderPage()).toContain('data-presentation="relogin"');
  });
});

describe('the labels of the event page', () => {
  it('asks IAM for the principal of the inbox, and again only for a replayer who is another principal', async () => {
    serve({ event: eventSummary({ replayCount: 1, replayedAt: { seconds: 1_700_000_100n, nanos: 0 }, replayedBy: REPLAYER }) });
    const before = env.iam.callsTo('users.batchGetUsers').length;
    await renderPage();
    const calls = env.iam
      .callsTo('users.batchGetUsers')
      .slice(before)
      .map((call) => (call.request as { principalPrns: string[] }).principalPrns);
    expect(calls).toEqual([[PRINCIPAL], [REPLAYER]]);
  });

  it('asks IAM once when nobody replayed the event', async () => {
    serve();
    const before = env.iam.callsTo('users.batchGetUsers').length;
    await renderPage();
    expect(env.iam.callsTo('users.batchGetUsers').length - before).toBe(1);
  });

  it('shows the PRN, and the page, when IAM is slow: the call has a deadline', async () => {
    serve();
    env.iam.setHandlers({
      'users.batchGetUsers': async () => {
        await new Promise((resolve) => setTimeout(resolve, 2600));
        return { users: [{ prn: PRINCIPAL, email: 'late@example.test', displayName: 'Late', status: 'active' }] };
      },
    });
    const html = await renderPage();
    expect(html).toContain(PRINCIPAL);
    expect(html).not.toContain('late@example.test');
  }, 10_000);
});

describe('the agent text on the event page is isolated', () => {
  it('puts the type, the source and the agent name in <bdi>, and the body in a block with its own bidirectional run', async () => {
    serve({ event: eventSummary({ type: 'a\u202Eb', source: 'c\u202Ed' }), content: content({ dataJson: 'x\u202Ey' }) }, operatedInbox({ agentName: 'e\u202Ef' }));
    const html = await renderPage();
    for (const text of ['a\u202Eb', 'c\u202Ed', 'e\u202Ef']) expect(html).toContain(`<bdi>${text}</bdi>`);
    expect(html).toMatch(/<pre style="unicode-bidi:isolate"[^>]*>x\u202Ey<\/pre>/);
  });
});

describe('the link to the approvals on the event page', () => {
  const LINK = 'data-testid="event-approvals-link"';
  const older = (over: Record<string, unknown> = {}): Record<string, unknown> => run({ runId: '0190a1e2-0000-7000-8000-0000000000d0', ...over });

  it('shows the link to the owner when the event waits on an approval', async () => {
    serve({ event: eventSummary({ status: InboxEventStatus.PENDING, deadReason: EventDeadReason.UNSPECIFIED, waitingOnApproval: true }) });
    const html = await renderPage();
    expect(html).toContain(LINK);
    expect(html).toContain(`href="/agents/orgs/${ORG}/inboxes/${INBOX}?tab=approvals"`);
  });

  it('shows the link to the owner when the newest run is deferred', async () => {
    serve({ runs: [run({ status: 'deferred' }), older({ status: 'failed' })] });
    expect(await renderPage()).toContain(LINK);
  });

  it('shows no link to an owner whose token does not come from an approver client', async () => {
    serve({ event: eventSummary({ status: InboxEventStatus.PENDING, deadReason: EventDeadReason.UNSPECIFIED, waitingOnApproval: true }), runs: [run({ status: 'deferred' })] }, operatedInbox(), false);
    expect(await renderPage()).not.toContain(LINK);
  });

  it('shows the link to an owner when the host says that the caller can approve', async () => {
    serve({ runs: [run({ status: 'deferred' })] }, operatedInbox(), true);
    expect(await renderPage()).toContain(LINK);
  });

  it('shows the link to an owner when an older host does not say if the caller can approve', async () => {
    serve({ runs: [run({ status: 'deferred' })] }, operatedInbox());
    expect(await renderPage()).toContain(LINK);
  });

  it('shows no link when only an older run is deferred', async () => {
    serve({ runs: [run({ status: 'completed' }), older({ status: 'deferred' })] });
    expect(await renderPage()).not.toContain(LINK);
  });

  it('shows no link when nothing waits for an approval', async () => {
    serve();
    expect(await renderPage()).not.toContain(LINK);
  });

  it('shows no link when the host has no agents.approvals', async () => {
    resetHost(env, ['agents.registry', 'agents.operations']);
    serve({ runs: [run({ status: 'deferred' })] });
    expect(await renderPage()).not.toContain(LINK);
  });

  it('shows no link to an admin, who does not decide', async () => {
    serve(
      { access: InboxAccess.ADMIN, event: eventSummary({ waitingOnApproval: true }), runs: [run({ status: 'deferred', access: InboxAccess.ADMIN })] },
      operatedInbox({ access: InboxAccess.ADMIN }),
    );
    expect(await renderPage()).not.toContain(LINK);
  });

  it('shows no link to an admin of a service account', async () => {
    serve(
      { access: InboxAccess.ADMIN_SERVICE_ACCOUNT, event: eventSummary({ waitingOnApproval: true }), runs: [run({ status: 'deferred', access: InboxAccess.ADMIN_SERVICE_ACCOUNT })] },
      operatedInbox({ access: InboxAccess.ADMIN_SERVICE_ACCOUNT }),
    );
    expect(await renderPage()).not.toContain(LINK);
  });
});
