// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/spend (SMA-1150): the names of the users come from one BatchGetUsers call, and
// a failure keeps the PRN. The states that all usage pages share are in usage-page-cases.test.tsx.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest } from '@paigasus/console-core';
import { denial, iamError, startFakeUsage, type FakeIamHandlers, type FakeUsage, type FakeUsageHandlers } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/usage';
import { Code } from '@connectrpc/connect';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { UsageBreakdownOrder, UsageDimension, UsageVisibility } from '@paigasus/sdk/usage/types';
import { usageAnswers } from '../support/usage-handlers';
import { callsSince, IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

import SpendPage from '../../app/(console)/orgs/[org]/spend/page';

let env: IntegrationEnv;
let usage: FakeUsage;

beforeAll(async () => {
  env = await startIntegrationEnv();
  usage = await startFakeUsage();
  // Before the first read of the config, which memoizes its parse.
  vi.stubEnv('PAIGASUS_GATEWAY_GRPC_URL', usage.grpcUrl);
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
  await stopIntegrationEnv(env);
});

const ORG_A = organizationPrn(IDS.orgA);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
const USER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c1';
const OTHER_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c2';
const BOT_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c3';
const COST = { requests: 1n, pricedRequests: 1n, costUsd: '1' };

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'users.batchGetUsers': () => ({ users: [{ prn: USER_PRN, email: 'ada@example.test' }] }),
    ...overrides,
  };
}

function principals(visibility: UsageVisibility = UsageVisibility.SCOPE, rows = [USER_PRN, BOT_PRN, OTHER_PRN]): FakeUsageHandlers {
  return usageAnswers({
    getUsageReport: () => ({
      visibility,
      totals: COST,
      breakdowns: [{ dimension: UsageDimension.PRINCIPAL, rows: rows.map((id) => ({ id, name: id === BOT_PRN ? 'seeded-bot' : '', totals: COST })), other: COST }],
    }),
  });
}

beforeEach(async () => {
  await installSession();
  env.gateway.setReachable(true);
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.usage'] });
  env.iam.setHandlers(world());
  usage.calls.length = 0;
  usage.setHandlers(principals());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
  resetDiscoveryForTest();
});

function page(query: Record<string, string> = {}): Promise<ReactElement> {
  return SpendPage({ params: Promise.resolve({ org: IDS.orgA }), searchParams: Promise.resolve(query) });
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

describe('SpendPage', () => {
  it('has one h1, the title, the line below it, the filter bar with its own path and the trail', async () => {
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Spend<\/h1>/);
    expect(html).toContain('Calculated from the prices in Models. It is not an invoice.');
    expect(html).toContain('action="/gateway/orgs/' + IDS.orgA + '/spend"');
    expect(html).toContain('Acme Corp');
  });

  it('asks for the order by cost', async () => {
    render(await page());
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({ breakdownOrder: UsageBreakdownOrder.COST });
  });

  it('asks for the breakdown by principal', async () => {
    render(await page());
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({
      breakdowns: [UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.TEAM, UsageDimension.PROJECT, UsageDimension.PRINCIPAL],
    });
  });

  it('names the users with one call, and keeps the mark of a service account', async () => {
    const calls = callsSince(env.iam);
    const html = render(await page());
    expect(calls('users.batchGetUsers').map((call) => call.request)).toEqual([expect.objectContaining({ scopePrn: ORG_A, principalPrns: [USER_PRN, OTHER_PRN] })]);
    expect(html).toContain('ada@example.test');
    expect(html).not.toContain(USER_PRN);
    // IAM did not name this one.
    expect(html).toContain(OTHER_PRN);
    expect(html).toContain('seeded-bot');
    expect(html).toContain('service account');
  });

  it.each([
    ['refused', () => denial()],
    ['failed', () => iamError(Code.Unavailable, 'unavailable', 'IAM is down')],
    ['refused as not signed in', () => iamError(Code.Unauthenticated, 'unauthenticated', 'the token is not valid')],
  ])('shows the page with each PRN when BatchGetUsers is %s', async (_name, error) => {
    // A PRN with a bidi mark: it shows as a code, not as the character.
    const hidden = 'prn:pgs:iam:::principal/a\u202Eb';
    usage.setHandlers(principals(UsageVisibility.SCOPE, [USER_PRN, hidden]));
    env.iam.setHandlers(
      world({
        'users.batchGetUsers': () => {
          throw error();
        },
      }),
    );
    const calls = callsSince(env.iam);
    const html = render(await page());
    expect(calls('users.batchGetUsers')).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Spend<\/h1>/);
    expect(html).toContain('By user');
    expect(html).toContain(USER_PRN);
    expect(html).toContain('prn:pgs:iam:::principal/a[U+202E]b');
    expect(html).not.toContain(hidden);
  });

  it('makes no call when each row has a name', async () => {
    usage.setHandlers(principals(UsageVisibility.SCOPE, [BOT_PRN]));
    const calls = callsSince(env.iam);
    render(await page());
    expect(calls('users.batchGetUsers')).toHaveLength(0);
  });

  it('does not ask for names in the own view', async () => {
    usage.setHandlers(principals(UsageVisibility.OWN));
    const calls = callsSince(env.iam);
    const html = render(await page());
    expect(calls('users.batchGetUsers')).toHaveLength(0);
    expect(html).not.toContain('By user');
  });
});
