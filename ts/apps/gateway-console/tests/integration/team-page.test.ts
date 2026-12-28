// SPDX-License-Identifier: Apache-2.0
//
// /gateway/orgs/[org]/teams/[team] — the team page (SMA-1019 spec § 5.1). loadTeamHead follows the
// project loader: the PRN comes from the URL, so a URL that pairs one organization with another
// organization's team never shows the team. A failed GetOrganization keeps the page.
import { createElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { Code } from '@connectrpc/connect';
import { ZoneProvider } from '@paigasus/app-shell';
import { organizationPrn, projectPrn, resetDiscoveryForTest, teamPrn } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { denial, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { PageError } from '../../app/_components/page-error';
import { IDS, callsSince, clientsFor, installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';

const { notFoundMock } = vi.hoisted(() => ({
  notFoundMock: vi.fn(() => {
    throw new Error('called notFound()');
  }),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), notFound: notFoundMock, usePathname: () => '/orgs' }));
vi.mock('next/link', () => ({
  default: ({ href, children, 'aria-current': current }: { href: string; children?: ReactNode; 'aria-current'?: 'page' }) => createElement('a', { href, 'aria-current': current }, children),
}));

// An IAM zone, so the page has its "Manage in IAM" link. A second zone in PAIGASUS_ZONES needs a
// Redis session store, so only the public config is replaced.
vi.mock('../../lib/config', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../lib/config')>()),
  getPublicConfig: () => ({ zones: { gateway: '/gateway', iam: '/iam' } }),
}));

import TeamPage from '../../app/(console)/orgs/[org]/teams/[team]/page';
import { loadTeamHead, loadTeamProjects } from '../../app/(console)/orgs/[org]/teams/[team]/load';

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});

afterAll(async () => {
  await stopIntegrationEnv(env);
});

beforeEach(async () => {
  await installSession();
  notFoundMock.mockClear();
});

afterEach(() => {
  resetDiscoveryForTest();
});

const ORG_A = organizationPrn(IDS.orgA);
const TEAM_A1 = teamPrn(IDS.orgA, IDS.teamA1);
const ACTIVE = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };

const projectId = (index: number): string => `0190a1c3-0000-7000-8000-${String(index).padStart(12, '0')}`;
const projects = (count: number) =>
  Array.from({ length: count }, (_, index) => ({
    prn: projectPrn(IDS.orgA, projectId(index)),
    teamPrn: TEAM_A1,
    orgPrn: ORG_A,
    slug: `p${String(index)}`,
    name: `Project ${String(index)}`,
    ...ACTIVE,
  }));

function world(overrides: FakeIamHandlers = {}): FakeIamHandlers {
  return {
    'tenancy.getTeam': (req) => ({ team: { prn: req.prn, orgPrn: ORG_A, slug: 'platform', name: 'Platform Team', ...ACTIVE } }),
    'tenancy.getOrganization': () => ({ organization: { prn: ORG_A, slug: 'acme', name: 'Acme Corp', ...ACTIVE } }),
    'tenancy.listProjects': () => ({ projects: projects(1) }),
    ...overrides,
  };
}

const fail = (error: Error) => () => {
  throw error;
};

const tenancy = () => clientsFor(env.iam).tenancy;

function render(element: ReactElement): string {
  return renderToStaticMarkup(createElement(ZoneProvider, { zone: 'gateway', zones: { gateway: '/gateway', iam: '/iam' }, children: element }));
}

function page(team: string = IDS.teamA1): Promise<ReactElement> {
  return TeamPage({ params: Promise.resolve({ org: IDS.orgA, team }) });
}

describe('loadTeamHead', () => {
  it('returns the team and the organization name, with a PRN built from the URL', async () => {
    env.iam.setHandlers(world());
    const calls = callsSince(env.iam);

    expect(await loadTeamHead(tenancy(), IDS.orgA.toUpperCase(), IDS.teamA1.toUpperCase())).toEqual({
      kind: 'ok',
      orgId: IDS.orgA,
      teamId: IDS.teamA1,
      teamPrn: TEAM_A1,
      team: { name: 'Platform Team', slug: 'platform', lifecycle: { own: 'active', effective: 'active' } },
      organizationName: 'Acme Corp',
    });
    expect(calls('tenancy.getTeam')[0]?.request).toMatchObject({ prn: TEAM_A1 });
    expect(calls('tenancy.getOrganization')[0]?.request).toMatchObject({ prn: ORG_A });
  });

  it('is not-found for a segment that is not a UUID, and calls IAM not at all', async () => {
    env.iam.setHandlers(world());
    const start = env.iam.calls.length;
    expect(await loadTeamHead(tenancy(), IDS.orgA, 'platform')).toEqual({ kind: 'not-found' });
    expect(await loadTeamHead(tenancy(), 'acme', IDS.teamA1)).toEqual({ kind: 'not-found' });
    expect(env.iam.calls.length).toBe(start);
  });

  it('is not-found for the team of another organization (prn-mismatch) and for a missing team', async () => {
    env.iam.setHandlers(world({ 'tenancy.getTeam': fail(denial({ code: Code.InvalidArgument, reason: 'prn-mismatch' })) }));
    expect(await loadTeamHead(tenancy(), IDS.orgB, IDS.teamA1)).toEqual({ kind: 'not-found' });

    env.iam.setHandlers(world({ 'tenancy.getTeam': fail(denial({ code: Code.NotFound, reason: 'not-found' })) }));
    expect(await loadTeamHead(tenancy(), IDS.orgA, IDS.teamA1)).toEqual({ kind: 'not-found' });
  });

  it('is the error for a denied read', async () => {
    env.iam.setHandlers(world({ 'tenancy.getTeam': fail(denial()) }));
    expect((await loadTeamHead(tenancy(), IDS.orgA, IDS.teamA1)).kind).toBe('error');
  });

  it('keeps the team when GetOrganization fails: the organization name is null', async () => {
    env.iam.setHandlers(world({ 'tenancy.getOrganization': fail(denial()) }));
    expect(await loadTeamHead(tenancy(), IDS.orgA, IDS.teamA1)).toMatchObject({ kind: 'ok', organizationName: null });
  });
});

describe('loadTeamProjects', () => {
  it('asks for 51 projects, shows 50 and says that more exist', async () => {
    env.iam.setHandlers(world({ 'tenancy.listProjects': () => ({ projects: projects(51) }) }));
    const calls = callsSince(env.iam);

    const list = await loadTeamProjects(tenancy(), TEAM_A1);

    if (list.kind !== 'ok') throw new Error('expected ok');
    expect(list.projects).toHaveLength(50);
    expect(list.moreProjects).toBe(true);
    expect(list.projects[0]).toEqual({ projectId: projectId(0), name: 'Project 0', slug: 'p0' });
    expect(calls('tenancy.listProjects')[0]?.request).toMatchObject({ teamPrn: TEAM_A1, limit: 51 });
  });

  it('is the section error for a failed ListProjects', async () => {
    env.iam.setHandlers(world({ 'tenancy.listProjects': fail(denial()) }));
    expect((await loadTeamProjects(tenancy(), TEAM_A1)).kind).toBe('error');
  });
});

/** The name of the region that carries `testId`: the text of the `h2` that labels it. */
function regionName(html: string, testId: string): string | null {
  const tag = new RegExp(`<div[^>]*data-testid="${testId}"[^>]*>`).exec(html)?.[0] ?? '';
  const id = /aria-labelledby="([^"]*)"/.exec(tag)?.[1];
  if (!tag.includes('role="region"') || id === undefined) return null;
  return new RegExp(`<h2[^>]*id="${id}"[^>]*>([^<]*)</h2>`).exec(html)?.[1] ?? null;
}

describe('the team page', () => {
  it('shows the projects in a card that "Projects" names (SMA-1095)', async () => {
    env.iam.setHandlers(world());
    expect(regionName(render(await page()), 'projects')).toBe('Projects');
  });

  it('renders the header, the tabs, the breadcrumbs and the projects as links', async () => {
    env.iam.setHandlers(world());

    const html = render(await page());

    expect(html).toContain('data-testid="team-page"');
    expect(html).toContain('Platform Team');
    expect(html).toContain('>platform</p>');
    expect(/<span data-testid="node-status"[^>]*>([^<]*)</.exec(html)?.[1]).toBe('Active');
    expect(html).toContain(`href="/iam/orgs/${IDS.orgA}/teams/${IDS.teamA1}"`);
    expect(html.match(/<h1/g)).toHaveLength(1);
    const sections = /<nav aria-label="Sections"[^>]*>([\s\S]*?)<\/nav>/.exec(html)?.[1] ?? '';
    expect(sections.match(/<a /g)).toHaveLength(2);
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}" aria-current="page">Overview</a>`);
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}/models">Models</a>`);
    expect(html).toContain('<a href="/overview">Home</a>');
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}">Acme Corp</a>`);
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}/projects/${projectId(0)}">Project 0</a>`);
    expect(html).not.toContain('data-testid="more-projects"');
  });

  it('shows the section error for a failed ListProjects, and the page stays usable', async () => {
    env.iam.setHandlers(world({ 'tenancy.listProjects': fail(denial()) }));

    const html = render(await page());

    expect(html).toContain('data-testid="section-error"');
    expect(html).toContain('data-testid="team-page"');
    expect(html).toContain('Platform Team');
    expect(html).toContain(`<a href="/orgs/${IDS.orgA}/teams/${IDS.teamA1}/models">Models</a>`);
  });

  it('shows the organization UUID in the breadcrumbs when GetOrganization is denied', async () => {
    env.iam.setHandlers(world({ 'tenancy.getOrganization': fail(denial()) }));
    expect(render(await page())).toContain(`<a href="/orgs/${IDS.orgA}">${IDS.orgA}</a>`);
  });

  it('returns the page error for a denied team, and lists no projects', async () => {
    env.iam.setHandlers(world({ 'tenancy.getTeam': fail(denial()) }));
    const calls = callsSince(env.iam);
    expect((await page()).type).toBe(PageError);
    expect(calls('tenancy.listProjects')).toHaveLength(0);
  });

  it('calls notFound() for a non-UUID [team] segment, and makes NO IAM call', async () => {
    env.iam.setHandlers(world());
    const before = env.iam.calls.length;
    await expect(page('platform')).rejects.toThrow('called notFound()');
    expect(env.iam.calls.length).toBe(before);
  });
});
