// SPDX-License-Identifier: Apache-2.0
//
// The states that all four usage pages share (SMA-1150): Usage, Spend and the tab "Usage" of a team
// and of a project. One table of pages and one list of cases. It also pins the exact calls of one
// render of each page, which is the control on "no fan-out".
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import { denial, startFakeUsage, usageError, type FakeIamHandlers, type FakeUsage } from '@paigasus/console-core/testing';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { disposeTransports } from '@paigasus/sdk/usage';
import { NodeStatus } from '@paigasus/sdk/iam/types';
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

import ProjectUsagePage from '../../app/(console)/orgs/[org]/projects/[project]/usage/page';
import SpendPage from '../../app/(console)/orgs/[org]/spend/page';
import TeamUsagePage from '../../app/(console)/orgs/[org]/teams/[team]/usage/page';
import UsagePage from '../../app/(console)/orgs/[org]/usage/page';

let env: IntegrationEnv;
let usage: FakeUsage;

beforeAll(async () => {
  env = await startIntegrationEnv();
  usage = await startFakeUsage();
  vi.stubEnv('PAIGASUS_GATEWAY_GRPC_URL', usage.grpcUrl);
});

afterAll(async () => {
  disposeTransports();
  await usage.close();
  await stopIntegrationEnv(env);
});

const ORG_A = organizationPrn(IDS.orgA);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);
const PROJECT_A1 = projectPrn(IDS.orgA, IDS.projectA1);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

const fail = (error: Error) => () => {
  throw error;
};

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'tenancy.getTeam': () => ({ team: { prn: TEAM_A1, orgPrn: ORG_A, slug: 'platform', name: 'Platform Team', ...ACTIVE } }),
    'tenancy.getProject': () => ({ project: { prn: PROJECT_A1, teamPrn: TEAM_A1, orgPrn: ORG_A, slug: 'gw', name: 'Inference', ...ACTIVE } }),
    ...overrides,
  };
}

type Query = Record<string, string>;
type Case = {
  readonly name: string;
  readonly open: (query?: Query, segment?: string) => Promise<ReactElement>;
  /** The IAM calls of one render, sorted. */
  readonly head: readonly string[];
  /** The call of the head that a denial or a missing node answers. */
  readonly first: 'tenancy.getOrganization' | 'tenancy.getTeam' | 'tenancy.getProject';
  readonly scopePrn: string;
  readonly title: string;
  readonly filterPath: string;
  /** The heading of a failed report. */
  readonly errorTitle: string;
};

const PAGES: readonly Case[] = [
  {
    name: 'Usage',
    open: (query = {}, org = IDS.orgA) => UsagePage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) }),
    head: ['tenancy.getOrganization'],
    first: 'tenancy.getOrganization',
    scopePrn: ORG_A,
    title: 'Usage',
    errorTitle: 'Usage is not available',
    filterPath: `/gateway/orgs/${IDS.orgA}/usage`,
  },
  {
    name: 'Spend',
    open: (query = {}, org = IDS.orgA) => SpendPage({ params: Promise.resolve({ org }), searchParams: Promise.resolve(query) }),
    head: ['tenancy.getOrganization'],
    first: 'tenancy.getOrganization',
    scopePrn: ORG_A,
    title: 'Spend',
    errorTitle: 'Spend is not available',
    filterPath: `/gateway/orgs/${IDS.orgA}/spend`,
  },
  {
    name: 'the tab of a team',
    open: (query = {}, team = IDS.teamA1) => TeamUsagePage({ params: Promise.resolve({ org: IDS.orgA, team }), searchParams: Promise.resolve(query) }),
    head: ['tenancy.getOrganization', 'tenancy.getTeam'],
    first: 'tenancy.getTeam',
    scopePrn: TEAM_A1,
    title: 'Platform Team',
    errorTitle: 'Usage is not available',
    filterPath: `/gateway/orgs/${IDS.orgA}/teams/${IDS.teamA1}/usage`,
  },
  {
    name: 'the tab of a project',
    open: (query = {}, project = IDS.projectA1) => ProjectUsagePage({ params: Promise.resolve({ org: IDS.orgA, project }), searchParams: Promise.resolve(query) }),
    head: ['tenancy.getOrganization', 'tenancy.getProject', 'tenancy.getTeam'],
    first: 'tenancy.getProject',
    scopePrn: PROJECT_A1,
    title: 'Inference',
    errorTitle: 'Usage is not available',
    filterPath: `/gateway/orgs/${IDS.orgA}/projects/${IDS.projectA1}/usage`,
  },
];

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

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

const iamCalls = (start: number): string[] =>
  env.iam.calls
    .slice(start)
    .filter((call) => !call.method.startsWith('http.'))
    .map((call) => call.method)
    .sort();

async function expect403(element: ReactElement): Promise<void> {
  expect(element.type).toBe(PageError);
  await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called forbidden()');
}

describe.each(PAGES)('$name', ({ open, head, first, scopePrn, title, filterPath, errorTitle }) => {
  it('makes exactly the calls of the list, with one h1 and its own filter path', async () => {
    const start = env.iam.calls.length;
    const html = render(await open());
    expect(iamCalls(start)).toEqual(head);
    expect(usage.calls.map((call) => call.method).sort()).toEqual(['GetUsageReport', 'ListUsageFacets']);
    expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([scopePrn, scopePrn]);
    expect(usage.calls.every((call) => call.authorization === 'Bearer tok-integration')).toBe(true);
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(new RegExp(`<h1[^>]*>${title}</h1>`));
    expect(html).toContain(`action="${filterPath}"`);
  });

  it('gives 403 when the report is denied', async () => {
    usage.setHandlers(usageAnswers({ getUsageReport: fail(usageError(Code.PermissionDenied, 'forbidden')) }));
    await expect403(await open());
  });

  it('gives 403 for a refused query when the lists are denied', async () => {
    usage.setHandlers(usageAnswers({ listUsageFacets: fail(usageError(Code.PermissionDenied, 'forbidden')) }));
    await expect403(await open({ key: 'x' }));
    expect(usage.calls.map((call) => call.method)).toEqual(['ListUsageFacets']);
  });

  it('gives 403 for a denied head, with no usage call', async () => {
    env.iam.setHandlers(world({ [first]: fail(denial()) }));
    await expect403(await open());
    expect(usage.calls).toEqual([]);
  });

  it('gives 404 for a bad id and for a missing node, with no usage call', async () => {
    await expect(open({}, 'acme')).rejects.toThrow('called notFound()');
    env.iam.setHandlers(world({ [first]: fail(denial({ code: Code.NotFound, reason: 'not-found' })) }));
    await expect(open()).rejects.toThrow('called notFound()');
    expect(usage.calls).toEqual([]);
  });

  it('gives 404 when the gateway does not know the scope', async () => {
    usage.setHandlers(usageAnswers({ getUsageReport: fail(usageError(Code.NotFound, 'not-found')) }));
    const element = await open();
    expect(element.type).toBe(PageError);
    await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called notFound()');
  });

  it('says that usage is not available for a gateway without the capability', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    const html = render(await open());
    expect(html).toContain('data-testid="usage-unavailable"');
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(usage.calls).toEqual([]);
  });

  it('keeps the head and the filter bar for a section error, and shows no message of the gateway', async () => {
    usage.setHandlers(usageAnswers({ getUsageReport: fail(usageError(Code.Unavailable, 'store-unavailable', 'SECRET-TEXT')) }));
    const html = render(await open());
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toContain('aria-label="Filter usage"');
    expect(html).toContain(errorTitle);
    expect(html).toContain('The gateway or its usage store did not answer. Try again in a moment.');
    expect(html).not.toContain('SECRET-TEXT');
    expect(html).not.toContain('IAM');
  });

  it('shows the message of a bad filter, with the facets call only', async () => {
    const html = render(await open({ key: 'x' }));
    expect(html).toContain('A value of the filter is not valid. Select a value from the list.');
    expect(usage.calls.map((call) => call.method)).toEqual(['ListUsageFacets']);
  });
});
