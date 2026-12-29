// SPDX-License-Identifier: Apache-2.0
//
// /gateway/approvals/[token] (GET) against the REAL lib/agents.ts and a scripted fake agent host
// (SMA-795, plan Task 4). The page is awaited, then the element it returns is rendered with
// renderToStaticMarkup inside a ZoneProvider. The fake IAM has no handlers in most cases: the page
// must not need IAM (spec C31).
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { SESSION_COOKIE } from '@paigasus/auth/server';
import { ZoneProvider } from '@paigasus/app-shell';
import { ApprovalDecisionKind, ApprovalState } from '@paigasus/sdk/agents';
import { agentsError, startFakeAgents, type FakeAgents } from '@paigasus/console-core/testing';
import { setRequestCookies, setRequestHeaders } from '../support/next-headers';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => createElement('a', { href }, children),
}));

// connection() throws outside a Next request scope. The page only awaits it to opt out of prerender.
vi.mock('next/server', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/server')>()), connection: () => Promise.resolve() }));

const { default: ApprovalPage } = await import('../../app/(approval)/approvals/[token]/page');
const { default: ApprovalLayout } = await import('../../app/(approval)/layout');
const { APPROVAL_COPY: COPY } = await import('@paigasus/ui');
const { approvalPath } = await import('../../lib/agents');

const T = `v1.${'A'.repeat(43)}.${'b-_'.repeat(14)}c`;
const HASH = 'ab'.repeat(32);

let env: IntegrationEnv;
let agents: FakeAgents;

beforeAll(async () => {
  env = await startIntegrationEnv();
  agents = await startFakeAgents();
  // A second stubConsoleEnv call would reset the integration values, so stub one variable (F10).
  vi.stubEnv('PAIGASUS_AGENTS_GRPC_URL', agents.grpcUrl);
});

afterAll(async () => {
  await Promise.all([stopIntegrationEnv(env), agents.close()]);
});

beforeEach(async () => {
  await installSession();
  env.iam.setHandlers({});
  agents.setHandlers({});
  agents.calls.length = 0;
  // The logger writes agents.call_failed lines to stdout. Keep the run output clean.
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
});

function seconds(ms: number): { seconds: bigint; nanos: number } {
  return { seconds: BigInt(Math.floor(ms / 1000)), nanos: 0 };
}

function approval(over: Record<string, unknown> = {}): { approval: Record<string, unknown> } {
  return {
    approval: {
      deferralId: 'd-1',
      agentName: 'mailer',
      tool: 'send_email',
      prompt: 'Send the weekly report?',
      displayArgs: '{"to":"a@example.test"}',
      displayArgsTruncated: false,
      argsHash: HASH,
      expiresAt: seconds(Date.now() + 3_600_000),
      state: ApprovalState.OPEN,
      decision: ApprovalDecisionKind.UNSPECIFIED,
      ...over,
    },
  };
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ZoneProvider, { zone: 'gateway', zones: { gateway: '/gateway' }, children: element }));
}

async function renderPage(token = T): Promise<string> {
  return render(await ApprovalPage({ params: Promise.resolve({ token }) }));
}

describe('ApprovalPage', () => {
  it('an open request shows every field and the decision area', async () => {
    agents.setHandlers({ getApproval: () => approval() });

    const html = await renderPage();

    for (const value of ['mailer', 'send_email', 'Send the weekly report?', HASH, 'a@example.test']) expect(html).toContain(value);
    expect(html).toContain(COPY.argsLabel);
    expect(html).toContain('data-testid="approval-args"');
    expect(html).toContain('data-testid="approval-decision"');
    expect(html).toContain('value="approve"');
    expect(html).toContain('value="deny"');
    expect(agents.calls).toHaveLength(1);
    expect(agents.calls[0]).toMatchObject({ method: 'GetApproval', authorization: 'Bearer tok-integration', token: T });
  });

  it('display args are escaped text, never markup or a link', async () => {
    agents.setHandlers({ getApproval: () => approval({ displayArgs: '<script>alert(1)</script> https://evil.example/approve' }) });

    const html = await renderPage();

    expect(html).toContain('&lt;script&gt;');
    expect(html).not.toContain('<script>alert');
    expect(html).not.toContain('href="https://evil.example/approve"');
  });

  it('cut args show the cut notice', async () => {
    agents.setHandlers({ getApproval: () => approval({ displayArgsTruncated: true }) });
    expect(await renderPage()).toContain(COPY.argsCut);

    agents.setHandlers({ getApproval: () => approval({ displayArgsTruncated: false }) });
    expect(await renderPage()).not.toContain(COPY.argsCut);
  });

  it.each([
    ['a not-found answer shows the invalid-link text', Code.NotFound, 'approval-not-found', COPY.invalidLink],
    ['a forbidden answer shows the owner text', Code.PermissionDenied, 'approval-forbidden', COPY.forbidden],
    ['an approval-closed answer shows the no-record closed text', Code.FailedPrecondition, 'approval-closed', COPY.closedNoRecord],
  ])('%s', async (_name, code, reason, copy) => {
    agents.setHandlers({
      getApproval: () => {
        throw agentsError(code, reason, 'SERVER-TEXT');
      },
    });

    const html = await renderPage();

    expect(html).toContain(copy);
    expect(html).not.toContain('SERVER-TEXT');
    expect(html).not.toContain('approval-args');
    expect(html).not.toContain('approval-decision');
  });

  it('an open row past its expiry shows the expired text and no form', async () => {
    agents.setHandlers({ getApproval: () => approval({ expiresAt: seconds(Date.now() - 60_000) }) });

    const html = await renderPage();

    expect(html).toContain(COPY.expired);
    expect(html).toContain('data-testid="approval-args"');
    expect(html).not.toContain('approval-decision');
  });

  it('an expired row shows the expired text', async () => {
    agents.setHandlers({ getApproval: () => approval({ state: ApprovalState.EXPIRED }) });

    const html = await renderPage();

    expect(html).toContain(COPY.expired);
    expect(html).not.toContain('approval-decision');
  });

  it('a closed row with a record shows the closed text', async () => {
    agents.setHandlers({ getApproval: () => approval({ state: ApprovalState.SUPERSEDED }) });

    const html = await renderPage();

    expect(html).toContain(COPY.closed);
    expect(html).not.toContain('approval-decision');
  });

  it.each([
    ['approve', ApprovalDecisionKind.APPROVE, COPY.approvedAt('15 Dec 2026, 09:00 UTC')],
    ['deny', ApprovalDecisionKind.DENY, COPY.deniedAt('15 Dec 2026, 09:00 UTC')],
  ])('a decided row shows the recorded %s decision and no form', async (_name, decision, copy) => {
    agents.setHandlers({ getApproval: () => approval({ state: ApprovalState.DECIDED, decision, decidedAt: seconds(Date.parse('2026-12-15T09:00:00Z')) }) });

    const html = await renderPage();

    expect(html).toContain(copy);
    expect(html).not.toContain('approval-decision');
  });

  it.each([
    ['approve', ApprovalDecisionKind.APPROVE, COPY.approvedNoTime],
    ['deny', ApprovalDecisionKind.DENY, COPY.deniedNoTime],
  ])('a decided %s row with no readable time shows the neutral text', async (_name, decision, copy) => {
    agents.setHandlers({ getApproval: () => approval({ state: ApprovalState.DECIDED, decision }) });

    const html = await renderPage();

    expect(html).toContain(copy);
    expect(html).not.toContain('null');
    expect(html).not.toContain('The agent');
  });

  it('an unreachable agent host shows the unavailable text', async () => {
    agents.setHandlers({
      getApproval: () => {
        throw agentsError(Code.Unavailable, 'store-unavailable');
      },
    });

    const html = await renderPage();

    expect(html).toContain(COPY.unavailable);
    expect(html).not.toContain('approval-args');
  });

  it('an agent host that does not mount the service shows the not-configured text (F2)', async () => {
    agents.setHandlers({
      getApproval: () => {
        throw new ConnectError('', Code.Unimplemented);
      },
    });

    expect(await renderPage()).toContain(COPY.notConfigured);
  });

  it('a malformed token is refused before any call', async () => {
    for (const bad of [`${T}.`, `${T}>`, `${T}=`, T.replace('A', '+')]) {
      expect(await renderPage(bad)).toContain(COPY.invalidLink);
    }
    expect(agents.calls).toEqual([]);
  });

  it('a stale cookie redirects to sign-in with the approval path', async () => {
    setRequestCookies({ [SESSION_COOKIE]: 'unknown-sid' });

    const error = await ApprovalPage({ params: Promise.resolve({ token: T }) }).catch((e: unknown) => e);

    // The target travels in the return-target cookie that the proxy wrote. The redirect names the bare login path.
    const digest = (error as { digest?: string }).digest ?? '';
    expect(digest).toContain('/auth/login');
    expect(digest).not.toContain('returnTo');
    expect(digest).not.toContain(T);
    expect(agents.calls).toEqual([]);
  });

  it('a user with no gateway role and no scope sees the page and makes no IAM call (C31)', async () => {
    agents.setHandlers({ getApproval: () => approval() });
    const before = env.iam.calls.length;

    const html = render(await ApprovalLayout({ children: await ApprovalPage({ params: Promise.resolve({ token: T }) }) }));

    expect(html).toContain('send_email');
    expect(html).toContain('data-testid="approval-decision"');
    expect(env.iam.calls.length).toBe(before);
  });

  it('no log line holds the token or the path (C50)', async () => {
    const lines: string[] = [];
    const capture = (chunk: unknown): boolean => {
      lines.push(typeof chunk === 'string' ? chunk : String(chunk));
      return true;
    };
    vi.spyOn(process.stdout, 'write').mockImplementation(capture);
    vi.spyOn(process.stderr, 'write').mockImplementation(capture);
    for (const method of ['error', 'warn', 'log'] as const) vi.spyOn(console, method).mockImplementation((...args: unknown[]) => void lines.push(args.map(String).join(' ')));
    setRequestHeaders({ 'x-paigasus-request-path': approvalPath(T) });

    for (const [code, reason] of [
      [Code.NotFound, 'approval-not-found'],
      [Code.PermissionDenied, 'approval-forbidden'],
      [Code.Unavailable, 'store-unavailable'],
    ] as const) {
      agents.setHandlers({
        getApproval: () => {
          throw agentsError(code, reason);
        },
      });
      await renderPage();
    }

    const text = lines.join('\n');
    expect(text).toContain('agents.call_failed');
    expect(text).not.toContain(T);
    expect(text).not.toContain('/approvals/');
  });
});
