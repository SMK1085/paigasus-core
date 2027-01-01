// SPDX-License-Identifier: Apache-2.0
//
// The tab "Usage" of a team and of a project (SMA-1150): the usage part and then the spend part from
// one report, with no table by team and no table by user. The states that all usage pages share are
// in usage-page-cases.test.tsx.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import { startFakeUsage, type FakeIamHandlers, type FakeUsage } from '@paigasus/console-core/testing';
import { disposeTransports } from '@paigasus/sdk/usage';
import { ToastProvider } from '@paigasus/ui';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { UsageBreakdownOrder, UsageDimension } from '@paigasus/sdk/usage/types';
import { usageAnswers } from '../support/usage-handlers';
import { IDS, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children, 'aria-current': current }: { href: string; children?: ReactNode; 'aria-current'?: 'page' }) => (
    <a href={href} aria-current={current}>
      {children}
    </a>
  ),
}));

import ProjectModelsPage from '../../app/(console)/orgs/[org]/projects/[project]/models/page';
import ProjectPage from '../../app/(console)/orgs/[org]/projects/[project]/page';
import ProjectUsagePage from '../../app/(console)/orgs/[org]/projects/[project]/usage/page';
import TeamModelsPage from '../../app/(console)/orgs/[org]/teams/[team]/models/page';
import TeamPage from '../../app/(console)/orgs/[org]/teams/[team]/page';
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

const world: FakeIamHandlers = {
  'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
  'tenancy.getTeam': () => ({ team: { prn: TEAM_A1, orgPrn: ORG_A, slug: 'platform', name: 'Platform Team', ...ACTIVE } }),
  'tenancy.getProject': () => ({ project: { prn: PROJECT_A1, teamPrn: TEAM_A1, orgPrn: ORG_A, slug: 'gw', name: 'Inference', ...ACTIVE } }),
  // An administrator of the organization: the tab "Usage" is for an administrator (SMA-1159).
  'authz.listRoleGrants': () => ({ grants: [{ id: 'g0', principalPrn: 'prn:pgs:iam:::principal/u', roleKey: 'org_admin', scopePrn: ORG_A }] }),
};

beforeEach(async () => {
  await installSession();
  env.gateway.setReachable(true);
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.usage'] });
  env.iam.setHandlers(world);
  usage.calls.length = 0;
  usage.setHandlers(usageAnswers());
  vi.spyOn(process.stdout, 'write').mockImplementation(() => true);
});

afterEach(() => {
  vi.restoreAllMocks();
  resetDiscoveryForTest();
});

const teamPage = (query: Record<string, string> = {}): Promise<ReactElement> => TeamUsagePage({ params: Promise.resolve({ org: IDS.orgA, team: IDS.teamA1 }), searchParams: Promise.resolve(query) });
const projectPage = (query: Record<string, string> = {}): Promise<ReactElement> =>
  ProjectUsagePage({ params: Promise.resolve({ org: IDS.orgA, project: IDS.projectA1 }), searchParams: Promise.resolve(query) });

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <ToastProvider>{element}</ToastProvider>
    </ZoneProvider>,
  );
}

/** The titles of the section cards, in document order. */
function regionNames(html: string): string[] {
  const ids = [...html.matchAll(/<div[^>]*role="region"[^>]*>/g)].map((match) => /aria-labelledby="([^"]+)"/.exec(match[0])?.[1] ?? '');
  return ids.map((id) => new RegExp(`id="${id.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}"[^>]*>([^<]*)<`).exec(html)?.[1] ?? '');
}

describe('the tab Usage of a team', () => {
  it('shows the usage part and then the spend part, with no table by team or by user', async () => {
    const html = render(await teamPage());
    expect(regionNames(html)).toEqual(['Requests', 'Tokens', 'Usage by model', 'Usage by API key', 'Usage by project', 'Spend', 'Spend by model', 'Spend by API key', 'Spend by project']);
    expect(html).toContain('Calculated from the prices in Models. It is not an invoice.');
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({
      breakdowns: [UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PROJECT],
      breakdownOrder: UsageBreakdownOrder.REQUESTS,
    });
  });

  it('has the tabs with Usage as the current one', async () => {
    const html = render(await teamPage());
    expect(html).toMatch(new RegExp(`<a href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}/usage" aria-current="page">Usage</a>`));
    expect(html).toContain('>Overview</a>');
    expect(html).toContain('>Models</a>');
  });

  it('does not read a team or a project of the query', async () => {
    render(await teamPage({ team: 'x', project: 'y' }));
    expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([TEAM_A1, TEAM_A1]);
    expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({ filter: { teamId: '' } });
  });

  it.each([
    ['system', 'The operator pays for these calls.'],
    ['all', 'System calls have no price and are not in the sum.'],
  ])('names what the spend includes for the choice %s', async (calls, text) => {
    expect(render(await teamPage({ calls }))).toContain(text);
  });

  it('has the empty view once for both parts', async () => {
    usage.setHandlers(usageAnswers({ getUsageReport: () => ({ visibility: 1, totals: {} }) }));
    const html = render(await teamPage());
    expect(html.match(/No requests in this period\./g)).toHaveLength(1);
    expect(html).not.toContain('It is not an invoice.');
  });
});

describe('the tab Usage of a project', () => {
  it('has no table by team, project or user', async () => {
    const html = render(await projectPage());
    expect(regionNames(html)).toEqual(['Requests', 'Tokens', 'Usage by model', 'Usage by API key', 'Spend', 'Spend by model', 'Spend by API key']);
    expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([PROJECT_A1, PROJECT_A1]);
  });
});

describe('the tab Usage for a caller whose grants the console knows', () => {
  const team = { org: IDS.orgA, team: IDS.teamA1 };
  const project = { org: IDS.orgA, project: IDS.projectA1 };
  const PAGES = [
    ['the Overview tab of a team', () => TeamPage({ params: Promise.resolve(team) })],
    ['the Models tab of a team', () => TeamModelsPage({ params: Promise.resolve(team) })],
    ['the Overview tab of a project', () => ProjectPage({ params: Promise.resolve(project), searchParams: Promise.resolve({}) })],
    ['the Models tab of a project', () => ProjectModelsPage({ params: Promise.resolve(project) })],
  ] as const;

  const withGrant = (roleKey: string, scopePrn: string): void => {
    env.iam.setServiceInfo({ service: 'iam', version: '1', capabilities: ['iam.authz.cedar'] });
    env.iam.setHandlers({ ...world, 'authz.listRoleGrants': () => ({ grants: [{ id: 'g', principalPrn: 'prn:x', roleKey, scopePrn }] }) });
  };

  it.each(PAGES)('%s does not have it for a member, and asks no usage', async (_name, open) => {
    withGrant('org_member', ORG_A);
    const html = render(await open());
    expect(html).toContain('>Models</a>');
    expect(html).not.toContain('>Usage</a>');
    expect(usage.calls).toEqual([]);
  });

  it.each(PAGES)('%s has it for an administrator of the team', async (_name, open) => {
    withGrant('team_admin', TEAM_A1);
    expect(render(await open())).toContain('>Usage</a>');
  });
});

describe('the tab Usage on the other tabs of a node', () => {
  const team = { org: IDS.orgA, team: IDS.teamA1 };
  const project = { org: IDS.orgA, project: IDS.projectA1 };
  const teamHref = `href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}/usage"`;
  const projectHref = `href="/orgs/${IDS.orgA}/projects/${IDS.projectA1}/usage"`;
  const PAGES = [
    ['the Overview tab of a team', () => TeamPage({ params: Promise.resolve(team) }), teamHref],
    ['the Models tab of a team', () => TeamModelsPage({ params: Promise.resolve(team) }), teamHref],
    ['the Overview tab of a project', () => ProjectPage({ params: Promise.resolve(project), searchParams: Promise.resolve({}) }), projectHref],
    ['the Models tab of a project', () => ProjectModelsPage({ params: Promise.resolve(project) }), projectHref],
  ] as const;

  it.each(PAGES)('%s has it when usage is available, with no usage call', async (_name, open, href) => {
    expect(render(await open())).toContain(href);
    expect(usage.calls).toEqual([]);
  });

  it.each(PAGES)('%s does not have it for a gateway without the capability', async (_name, open, href) => {
    env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
    const html = render(await open());
    expect(html).toContain('>Models</a>');
    expect(html).not.toContain(href);
  });
});
