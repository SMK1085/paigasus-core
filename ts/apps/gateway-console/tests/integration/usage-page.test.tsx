// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/usage against a fake IAM, a fake gateway discovery and a fake UsageService
// (SMA-1149). The page is awaited, then its element is rendered with renderToStaticMarkup.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import { denial, startFakeUsage, usageError, type FakeIamHandlers, type FakeUsage } from '@paigasus/console-core/testing';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { disposeTransports } from '@paigasus/sdk/usage';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { UsageVisibility } from '@paigasus/sdk/usage/types';
import { PageError } from '../../app/_components/page-error';
import { usageAnswers } from '../support/usage-handlers';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { notFoundMock, forbiddenMock } = vi.hoisted(() => ({
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
  forbiddenMock: vi.fn(() => {
    throw new Error('called forbidden()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), notFound: notFoundMock, forbidden: forbiddenMock, usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

import UsagePage from '../../app/(console)/orgs/[org]/usage/page';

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

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return { 'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }), ...overrides };
}

const fail = (error: Error) => () => {
  throw error;
};

beforeEach(async () => {
  await installSession();
  notFoundMock.mockClear();
  forbiddenMock.mockClear();
  env.gateway.setReachable(true);
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.usage'] });
  env.iam.setHandlers(world());
  usage.calls.length = 0;
  usage.setHandlers(usageAnswers());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
  resetDiscoveryForTest();
});

function page(query: Record<string, string> = {}, org: string = IDS.orgA): Promise<ReactElement> {
  return UsagePage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) });
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

describe('UsagePage', () => {
  it('makes exactly the calls of the list', async () => {
    const start = env.iam.calls.length;
    render(await page());
    expect(
      env.iam.calls
        .slice(start)
        .filter((call) => !call.method.startsWith('http.'))
        .map((call) => call.method),
    ).toEqual(['tenancy.getOrganization']);
    expect(usage.calls.map((call) => call.method).sort()).toEqual(['GetUsageReport', 'ListUsageFacets']);
    expect(usage.calls.every((call) => call.authorization === 'Bearer tok-integration')).toBe(true);
    expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([ORG_A, ORG_A]);
  });

  it('has one h1, the title, the line below it, the filter bar and the trail', async () => {
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(/<h1[^>]*>Usage<\/h1>/);
    expect(html).toContain('Requests and tokens.');
    expect(html).toContain('aria-label="Filter usage"');
    expect(html).toContain('action="/gateway/orgs/' + IDS.orgA + '/usage"');
    expect(html).toContain('Acme Corp');
  });

  it('asks for the team of the query', async () => {
    render(await page({ team: IDS.teamA1 }));
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request.scopePrn).toBe(teamPrn(IDS.orgA, IDS.teamA1));
  });

  it('shows the own view of a member', async () => {
    usage.setHandlers(usageAnswers({ getUsageReport: (request) => ({ visibility: UsageVisibility.OWN, totals: { requests: 1n }, series: [{ start: request.since, totals: { requests: 1n } }] }) }));
    const html = render(await page());
    expect(html).toContain('You see your own calls. Calls of API keys are not included.');
    expect(html).not.toContain('name="team"');
  });

  it('gives 403 to a caller with no right, and does not show a name', async () => {
    usage.setHandlers(
      usageAnswers({
        getUsageReport: () => {
          throw usageError(Code.PermissionDenied, 'forbidden');
        },
      }),
    );
    const element = await page({ team: IDS.teamA1 });
    expect(element.type).toBe(PageError);
    await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called forbidden()');
  });

  it('gives 404 for a bad id and for a missing organization, with no usage call', async () => {
    await expect(page({}, 'acme')).rejects.toThrow('called notFound()');
    env.iam.setHandlers(world({ 'tenancy.getOrganization': fail(denial({ code: Code.NotFound, reason: 'not-found' })) }));
    await expect(page()).rejects.toThrow('called notFound()');
    expect(usage.calls).toEqual([]);
  });

  it('gives 403 for a denied head, with no usage call', async () => {
    env.iam.setHandlers(world({ 'tenancy.getOrganization': fail(denial()) }));
    const element = await page();
    expect(element.type).toBe(PageError);
    expect(usage.calls).toEqual([]);
  });

  it('says that usage is not available for a gateway without the capability', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    const html = render(await page());
    expect(html).toContain('Usage is not available on this deployment.');
    expect(html).toContain('data-testid="usage-unavailable"');
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(usage.calls).toEqual([]);
  });

  it('keeps the head and the filter bar for a section error', async () => {
    usage.setHandlers(
      usageAnswers({
        getUsageReport: () => {
          throw usageError(Code.Unavailable, 'store-unavailable', 'SECRET-TEXT');
        },
      }),
    );
    const html = render(await page());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('aria-label="Filter usage"');
    expect(html).toContain('Usage is not available');
    expect(html).toContain('The gateway or its usage store did not answer. Try again in a moment.');
    expect(html).not.toContain('SECRET-TEXT');
    expect(html).not.toContain('IAM');
  });

  it('shows the message of a bad filter, with the facets call only', async () => {
    const html = render(await page({ key: 'x' }));
    expect(html).toContain('A value of the filter is not valid. Select a value from the list.');
    expect(html).toContain('seeded-bot (pgs_1a2b)');
    expect(usage.calls.map((call) => call.method)).toEqual(['ListUsageFacets']);
  });
});
