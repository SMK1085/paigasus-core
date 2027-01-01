// SPDX-License-Identifier: Apache-2.0
//
// The logs and record pages of a team and of a project, and the action "Logs" on the tab "Usage"
// (SMA-1163). An administrator of a team or a project has no right on the organization, so these pages
// read the node only.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code, ConnectError } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import { denial, startFakeUsage, usageError, type FakeIamHandlers, type FakeUsage } from '@paigasus/console-core/testing';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { disposeTransports } from '@paigasus/sdk/usage';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { UsageVisibility } from '@paigasus/sdk/usage/types';
import { ToastProvider } from '@paigasus/ui';
import { PageError } from '../../app/_components/page-error';
import { recordsAnswer, usageRecord } from '../support/usage-answers';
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
  default: ({ href, children, 'aria-current': current }: { href: string; children?: ReactNode; 'aria-current'?: 'page' }) => (
    <a href={href} aria-current={current}>
      {children}
    </a>
  ),
}));

import ProjectRecordPage from '../../app/(console)/orgs/[org]/projects/[project]/logs/[record]/page';
import ProjectLogsPage from '../../app/(console)/orgs/[org]/projects/[project]/logs/page';
import ProjectUsagePage from '../../app/(console)/orgs/[org]/projects/[project]/usage/page';
import TeamRecordPage from '../../app/(console)/orgs/[org]/teams/[team]/logs/[record]/page';
import TeamLogsPage from '../../app/(console)/orgs/[org]/teams/[team]/logs/page';
import TeamUsagePage from '../../app/(console)/orgs/[org]/teams/[team]/usage/page';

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
const ID = '0190a1e6-0000-7000-8000-000000000001';
const PARENT = '0190a1e6-0000-7000-8000-000000000002';
const TEAM_PATH = `/orgs/${IDS.orgA}/teams/${IDS.teamA1}`;
const PROJECT_PATH = `/orgs/${IDS.orgA}/projects/${IDS.projectA1}`;

const deny = (): never => {
  throw denial();
};
/** An administrator of the team with no right on the organization. */
const world: FakeIamHandlers = {
  'tenancy.getOrganization': deny,
  'tenancy.getTeam': () => ({ team: { prn: TEAM_A1, orgPrn: ORG_A, slug: 'platform', name: 'Platform Team', ...ACTIVE } }),
  'tenancy.getProject': () => ({ project: { prn: PROJECT_A1, teamPrn: TEAM_A1, orgPrn: ORG_A, slug: 'gw', name: 'Inference', ...ACTIVE } }),
  'authz.listRoleGrants': () => ({ grants: [{ id: 'g', principalPrn: 'prn:x', roleKey: 'team_admin', scopePrn: TEAM_A1 }] }),
};

const answers = () =>
  usageAnswers({
    listUsageRecords: () => recordsAnswer([usageRecord()]),
    getUsageRecord: () => ({ visibility: UsageVisibility.SCOPE, record: usageRecord({ parentId: PARENT }) }),
  });

beforeEach(async () => {
  await installSession();
  notFoundMock.mockClear();
  forbiddenMock.mockClear();
  env.gateway.setReachable(true);
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.usage'] });
  env.iam.setHandlers(world);
  usage.calls.length = 0;
  usage.setHandlers(answers());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
  resetDiscoveryForTest();
});

const NODES = [
  {
    noun: 'Team',
    prn: TEAM_A1,
    path: TEAM_PATH,
    name: 'Platform Team',
    list: (query: Record<string, string> = {}) => TeamLogsPage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1 }), searchParams: Promise.resolve(query) }),
    record: (record: string = ID) => TeamRecordPage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1, record }) }),
    usage: (query: Record<string, string> = {}) => TeamUsagePage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1 }), searchParams: Promise.resolve(query) }),
  },
  {
    noun: 'Project',
    prn: PROJECT_A1,
    path: PROJECT_PATH,
    name: 'Inference',
    list: (query: Record<string, string> = {}) => ProjectLogsPage({ params: Promise.resolve({ org: IDS.orgA, project: IDS.projectA1 }), searchParams: Promise.resolve(query) }),
    record: (record: string = ID) => ProjectRecordPage({ params: Promise.resolve({ org: IDS.orgA, project: IDS.projectA1, record }) }),
    usage: (query: Record<string, string> = {}) => ProjectUsagePage({ params: Promise.resolve({ org: IDS.orgA, project: IDS.projectA1 }), searchParams: Promise.resolve(query) }),
  },
] as const;

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <ToastProvider>{element}</ToastProvider>
    </ZoneProvider>,
  );
}

const logsAction = (html: string): string | undefined => /<a[^>]*href="([^"]*)"[^>]*>Logs<\/a>/.exec(html)?.[1]?.replaceAll('&amp;', '&');
const refusal = async (element: ReactElement): Promise<string> => {
  expect(element.type).toBe(PageError);
  return PageError(element.props as { error: PaigasusError }).then(
    () => 'a view',
    (error: Error) => error.message,
  );
};

describe.each(NODES)('the logs of a $noun', (node) => {
  it('shows the list with no right on the organization, with the node PRN and no scope field', async () => {
    const html = render(await node.list({ team: 'x', project: 'y' }));
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).toMatch(new RegExp(`<h1[^>]*>${node.name}</h1>`));
    expect(html).toContain(IDS.orgA);
    expect(html).toContain(`<a href="${node.path}/usage" aria-current="page">Usage</a>`);
    expect(html).toContain(`href="${node.path}/logs/${usageRecord().id}"`);
    for (const name of ['team', 'project']) expect(html).not.toContain(`name="${name}"`);
    for (const name of ['calls', 'key', 'model', 'result']) expect(html).toContain(`name="${name}"`);
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn]).sort()).toEqual([
      ['ListUsageFacets', node.prn],
      ['ListUsageRecords', node.prn],
    ]);
  });

  it('gives 403 for a denial of the gateway, and for the record too', async () => {
    usage.setHandlers({});
    expect(await refusal(await node.list())).toBe('called forbidden()');
    expect(await refusal(await node.record())).toBe('called forbidden()');
  });

  it('shows a record of the node, and keeps the parent link and the crumb in the node', async () => {
    const html = render(await node.record());
    expect(html).toMatch(/<h2[^>]*>Tokens and cost<\/h2>/);
    expect(html).toContain(`href="${node.path}/logs/${PARENT}"`);
    expect(html).toContain(`href="${node.path}/logs"`);
    expect(usage.calls.map((call) => [call.method, call.request.scopePrn])).toEqual([['GetUsageRecord', node.prn]]);
  });

  it('gives 404 for an unknown record and for a bad id', async () => {
    usage.setHandlers(
      usageAnswers({
        getUsageRecord: () => {
          throw usageError(Code.NotFound, 'usage-record-not-found');
        },
      }),
    );
    expect(await refusal(await node.record())).toBe('called notFound()');
    await expect(node.record('abc')).rejects.toThrow('called notFound()');
  });

  it('has the action "Logs" on the tab Usage, with the range of the page and no page token', async () => {
    expect(logsAction(render(await node.usage()))).toBe(`${node.path}/logs`);
    expect(logsAction(render(await node.usage({ range: '30d', calls: 'system', pageToken: 't', at: '1' })))).toBe(`${node.path}/logs?range=30d&calls=system`);
  });

  it('has no action "Logs" when usage is not available', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    expect(logsAction(render(await node.usage()))).toBeUndefined();
  });

  it('says that usage is not available on the logs pages of a gateway with no usage', async () => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    for (const element of [await node.list(), await node.record()]) expect(render(element)).toContain('Usage is not available on this deployment.');
    expect(usage.calls).toEqual([]);
  });
});

describe('the logs of a team of another organization', () => {
  it('is 404 and makes no usage call', async () => {
    env.iam.setHandlers({
      ...world,
      'tenancy.getTeam': () => {
        throw new ConnectError('no such team', Code.NotFound);
      },
    });
    await expect(TeamLogsPage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1 }), searchParams: Promise.resolve({}) })).rejects.toThrow('called notFound()');
    expect(usage.calls).toEqual([]);
  });
});
