// SPDX-License-Identifier: Apache-2.0
//
// The node pages and their sub-pages (SMA-1097): each one gives its header and its tabs to the page frame.
// The page's own accessors are mocked at the lib/console boundary, and the test reads the element that the
// page function returns. A later table row adds a page.
import type { ReactElement } from 'react';
import { renderToReadableStream, renderToStaticMarkup } from 'react-dom/server';
import { Code, ConnectError } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { isValidElement, type ReactNode } from 'react';
import { organizationPrn, projectPrn, teamPrn } from '@paigasus/console-core';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import type { NodeLevel } from '../../app/(console)/orgs/_members/roles';
import type { NodeTabId } from '../../app/(console)/orgs/node-tabs';
import { ToastProvider } from '@paigasus/ui';
import { tableProps } from '../support/data-table-spy';

type May = (action: string, resourcePrn: string) => Promise<boolean>;

const mocks = vi.hoisted(() => ({
  getOrganization: vi.fn(),
  getTeam: vi.fn(),
  getProject: vi.fn(),
  listTeams: vi.fn(),
  listProjects: vi.fn(),
  listMemberships: vi.fn(),
  listRoleGrants: vi.fn(),
  getToolGrant: vi.fn(),
  may: vi.fn<May>(),
  getServiceState: vi.fn(),
}));

// Not in `mocks`: the `beforeEach` resets each function there, and a reset removes the real table.
const spies = vi.hoisted(() => ({ dataTable: vi.fn() }));

// The real table renders. The spy records the props that the page gives to it.
vi.mock('@paigasus/ui/data-table', async (importOriginal) => (await import('../support/data-table-spy')).spyOnDataTable(importOriginal, spies.dataTable));

vi.mock('../../lib/console', () => ({
  iamClients: () =>
    Promise.resolve({
      tenancy: {
        getOrganization: mocks.getOrganization,
        getTeam: mocks.getTeam,
        getProject: mocks.getProject,
        listTeams: mocks.listTeams,
        listProjects: mocks.listProjects,
        listMemberships: mocks.listMemberships,
      },
      authz: { listRoleGrants: mocks.listRoleGrants },
      toolPolicies: { getToolGrant: mocks.getToolGrant },
      users: {},
      invitations: {},
    }),
  iamClientsForAction: vi.fn(),
  mayI: () => Promise.resolve(mocks.may),
  sessionToken: () => Promise.resolve('tok-page'),
  currentPrincipal: () => Promise.resolve({ ok: false }),
  discovery: () => ({ getServiceState: mocks.getServiceState }),
}));

const { default: OrganizationPage } = await import('../../app/(console)/orgs/[org]/page');
const { default: OrganizationGeneralPage } = await import('../../app/(console)/orgs/[org]/general/page');
const { default: OrganizationMembersPage } = await import('../../app/(console)/orgs/[org]/members/page');
const { default: OrganizationTeamsPage } = await import('../../app/(console)/orgs/[org]/teams/page');
const { default: TeamPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/page');
const { default: TeamGeneralPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/general/page');
const { default: TeamMembersPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/members/page');
const { default: TeamProjectsPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/page');
const { default: TeamToolsPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/tools/page');
const { default: ProjectPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/page');
const { default: ProjectGeneralPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/general/page');
const { default: ProjectMembersPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/members/page');
const { default: ProjectToolsPage } = await import('../../app/(console)/orgs/[org]/teams/[team]/projects/[project]/tools/page');
const { NodeHeader } = await import('../../app/(console)/orgs/node-header');
const { NodeTabs } = await import('../../app/(console)/orgs/node-tabs');
const { NodeStats } = await import('../../app/(console)/orgs/node-stats');
const { MembersPage } = await import('../../app/(console)/orgs/_members/members-page');
const { PageError } = await import('../../app/_components/page-error');
const { Providers } = await import('../../app/providers');
const { ConsolePage } = await import('@paigasus/app-shell');

const ORG_ID = '0190a100-0000-7000-8000-00000000000a';
const TEAM_ID = '0190a1b2-0000-7000-8000-0000000000a1';

type PageProps = { params: Promise<never>; searchParams: Promise<Record<string, string | string[] | undefined>> };
type PageFunction = (props: PageProps) => Promise<ReactElement>;
type FrameProps = { readonly header: ReactElement; readonly tabs: ReactElement };

type Row = {
  name: string;
  page: PageFunction;
  params: Record<string, string>;
  level: NodeLevel;
  base: string;
  current: NodeTabId;
  node: 'getOrganization' | 'getTeam' | 'getProject';
  /** The list calls that the page function itself makes. Members loads its rows inside MembersPage. */
  lists: string[];
};

const ORGANIZATION = { params: { org: ORG_ID }, level: 'organization', base: `/iam/orgs/${ORG_ID}`, node: 'getOrganization' } as const;

const TEAM = { params: { org: ORG_ID, team: TEAM_ID }, level: 'team', base: `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}`, node: 'getTeam' } as const;

const PROJECT_ID = '0190a1c3-0000-7000-8000-0000000000c1';
const PROJECT = {
  params: { org: ORG_ID, team: TEAM_ID, project: PROJECT_ID },
  level: 'project',
  base: `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}/projects/${PROJECT_ID}`,
  node: 'getProject',
} as const;

const ROWS: Row[] = [
  { name: 'organization overview', page: OrganizationPage, current: 'overview', lists: [], ...ORGANIZATION },
  { name: 'organization settings', page: OrganizationGeneralPage, current: 'settings', lists: [], ...ORGANIZATION },
  { name: 'organization members', page: OrganizationMembersPage, current: 'members', lists: [], ...ORGANIZATION },
  { name: 'organization teams', page: OrganizationTeamsPage, current: 'teams', lists: ['listTeams'], ...ORGANIZATION },
  { name: 'team overview', page: TeamPage, current: 'overview', lists: [], ...TEAM },
  { name: 'team settings', page: TeamGeneralPage, current: 'settings', lists: [], ...TEAM },
  { name: 'team members', page: TeamMembersPage, current: 'members', lists: [], ...TEAM },
  { name: 'team projects', page: TeamProjectsPage, current: 'projects', lists: ['listProjects'], ...TEAM },
  { name: 'team tools', page: TeamToolsPage, current: 'tools', lists: [], ...TEAM },
  { name: 'project overview', page: ProjectPage, current: 'overview', lists: [], ...PROJECT },
  { name: 'project settings', page: ProjectGeneralPage, current: 'settings', lists: [], ...PROJECT },
  { name: 'project members', page: ProjectMembersPage, current: 'members', lists: [], ...PROJECT },
  { name: 'project tools', page: ProjectToolsPage, current: 'tools', lists: [], ...PROJECT },
];

function visit(row: Row, searchParams: Record<string, string> = {}): Promise<ReactElement> {
  return row.page({ params: Promise.resolve(row.params as never), searchParams: Promise.resolve(searchParams) });
}

beforeEach(() => {
  const active = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
  for (const mock of Object.values(mocks)) mock.mockReset();
  spies.dataTable.mockClear();
  mocks.may.mockResolvedValue(true);
  mocks.getServiceState.mockResolvedValue({
    state: 'available',
    service: 'iam',
    descriptor: { service: 'iam', version: '1.0.0', capabilities: ['iam.tool.policies'] },
    capabilities: ['iam.tool.policies'],
  });
  mocks.getOrganization.mockImplementation((request: { prn: string }) => Promise.resolve({ organization: { prn: request.prn, slug: 'acme', name: 'Acme', ...active } }));
  mocks.getTeam.mockImplementation((request: { prn: string }) => Promise.resolve({ team: { prn: request.prn, orgPrn: organizationPrn(ORG_ID), slug: 'core', name: 'Core', ...active } }));
  mocks.getProject.mockImplementation((request: { prn: string }) =>
    Promise.resolve({ project: { prn: request.prn, teamPrn: teamPrn(ORG_ID, TEAM_ID), orgPrn: organizationPrn(ORG_ID), slug: 'models', name: 'Models', ...active } }),
  );
  // The Tools page reads the grant; a denied read is a view, not a failure of the page.
  mocks.getToolGrant.mockRejectedValue(new ConnectError('denied', Code.PermissionDenied));
  mocks.listTeams.mockResolvedValue({ teams: [] });
  mocks.listProjects.mockResolvedValue({ projects: [] });
  mocks.listMemberships.mockResolvedValue({ memberships: [] });
  mocks.listRoleGrants.mockResolvedValue({ grants: [] });
});

/** Every element below `node`, through `children` only. Components are not rendered. */
function elements(node: ReactNode): ReactElement[] {
  if (Array.isArray(node)) return (node as ReactNode[]).flatMap(elements);
  if (!isValidElement(node)) return [];
  return [node, ...elements((node.props as { children?: ReactNode }).children)];
}

const childrenOf = (root: ReactElement) => elements((root.props as { children?: ReactNode }).children);

describe('the node pages', () => {
  it.each(ROWS)('$name gives the header and its tab to the frame', async (row) => {
    const root = await visit(row);
    const { header, tabs } = root.props as FrameProps;

    expect(header.type).toBe(NodeHeader);
    expect(tabs.type).toBe(NodeTabs);
    expect(tabs.props).toMatchObject({ level: row.level, base: row.base, current: row.current });
    // Every mayI() question answered yes. Only a team and a project have a Tools page.
    expect(tabs.props).toMatchObject({ access: { settings: true, members: true, tools: row.level !== 'organization' } });
  });

  it.each(ROWS.filter((row) => row.current === 'overview'))('$name holds the stat cards, and no second header', async (row) => {
    const children = childrenOf(await visit(row));

    const stats = children.filter((element) => element.type === NodeStats);
    expect(stats).toHaveLength(1);
    expect(stats[0]?.props).toMatchObject({ level: row.level, base: row.base });
    expect(children.filter((element) => element.type === NodeHeader)).toHaveLength(0);
  });

  it.each(ROWS.filter((row) => row.current === 'settings'))('$name ends its breadcrumbs and its title with "Settings"', async (row) => {
    const root = await visit(row);

    const { crumbs } = root.props as { crumbs: { label: string; href?: string }[] };
    expect(crumbs.at(-1)).toEqual({ label: 'Settings' });
    const titles = childrenOf(root).filter((element) => element.type === 'h2');
    expect(titles.map((title) => (title.props as { children: ReactNode }).children)).toEqual(['Settings']);
  });

  it.each(ROWS.filter((row) => row.current === 'members'))('MembersPage on the $name page gives the header and the tabs to the frame', async (row) => {
    const page = await visit(row);

    const frame = await MembersPage(page.props as Parameters<typeof MembersPage>[0]);

    const { header, tabs } = page.props as FrameProps;
    expect(frame.type).toBe(ConsolePage);
    expect((frame.props as FrameProps).header).toBe(header);
    expect((frame.props as FrameProps).tabs).toBe(tabs);
    // One read of the IAM state for the whole page.
    expect(mocks.getServiceState).toHaveBeenCalledTimes(1);
  });

  it.each(ROWS.filter((row) => row.current !== 'overview'))('$name loads no count', async (row) => {
    await visit(row);

    const lists = (['listTeams', 'listProjects', 'listMemberships', 'listRoleGrants'] as const).filter((method) => mocks[method].mock.calls.length > 0);
    expect(lists).toEqual(row.lists);
  });

  it.each(ROWS)('$name asks no permission question for a denied node', async (row) => {
    mocks[row.node].mockRejectedValue(new ConnectError('denied', Code.PermissionDenied));

    const root = await visit(row);

    expect(root.type).toBe(PageError);
    expect((root.props as { error: { presentation: string } }).error.presentation).toBe('forbidden');
    expect(mocks.may).not.toHaveBeenCalled();
  });

  it('still opens the Members page when mayI says no', async () => {
    mocks.may.mockResolvedValue(false);

    const root = await visit(ROWS.find((row) => row.current === 'members') as Row);

    expect(root.type).toBe(MembersPage);
  });

  it('NodeHeader renders one h1, the badge and the slug', () => {
    const archived = renderToStaticMarkup(<NodeHeader name="Acme" slug="acme-slug" lifecycle={{ own: 'archived', effective: 'archived' }} />);
    expect(archived.match(/<h1/g)).toHaveLength(1);
    expect(archived).toContain('Acme');
    expect(archived).toContain('Archived');
    expect(archived).toContain('acme-slug');

    const active = renderToStaticMarkup(<NodeHeader name="Acme" slug="acme-slug" lifecycle={{ own: 'active', effective: 'active' }} />);
    expect(active).not.toContain('data-slot="page-header-badge"');
  });
});

type ListPage = {
  name: string;
  row: string;
  title: string;
  button: string;
  action: string;
  pager: string;
  /** The path that each row link starts with. */
  base: string;
  list: 'listTeams' | 'listProjects';
  fill: (count: number, statuses?: NodeStatuses) => void;
};

type NodeStatuses = { readonly status?: NodeStatus; readonly effectiveStatus?: NodeStatus };

const nodes = (count: number, prn: (id: string) => string, statuses: NodeStatuses = {}) =>
  Array.from({ length: count }, (_, index) => ({ prn: prn(`0190a1c3-0000-7000-8000-${String(index).padStart(12, '0')}`), slug: `n-${String(index)}`, name: `Node ${String(index)}`, ...statuses }));

const LIST_PAGES: ListPage[] = [
  {
    name: 'the teams page',
    row: 'organization teams',
    title: 'Teams',
    button: 'Create team',
    action: 'CreateTeam',
    pager: 'Team pages',
    base: `/iam/orgs/${ORG_ID}/teams`,
    list: 'listTeams',
    fill: (count, statuses) => mocks.listTeams.mockResolvedValue({ teams: nodes(count, (id) => teamPrn(ORG_ID, id), statuses) }),
  },
  {
    name: 'the projects page',
    row: 'team projects',
    title: 'Projects',
    button: 'Create project',
    action: 'CreateProject',
    pager: 'Project pages',
    base: `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}/projects`,
    list: 'listProjects',
    fill: (count, statuses) => mocks.listProjects.mockResolvedValue({ projects: nodes(count, (id) => projectPrn(ORG_ID, id), statuses) }),
  },
];

async function framed(page: ListPage, searchParams?: Record<string, string>): Promise<ReactElement> {
  const root = await visit(ROWS.find((row) => row.name === page.row) as Row, searchParams);
  return (
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      <ToastProvider>{root}</ToastProvider>
    </Providers>
  );
}

const markup = async (page: ListPage, searchParams?: Record<string, string>) => renderToStaticMarkup(await framed(page, searchParams));

/** SectionError is an async component, which renderToStaticMarkup cannot wait for. */
async function streamedMarkup(page: ListPage): Promise<string> {
  const stream = await renderToReadableStream(await framed(page));
  await stream.allReady;
  return new Response(stream).text();
}

/** The titles of the elements with role="region". */
function regionTitles(html: string): string[] {
  return [...html.matchAll(/<[^>]*role="region"[^>]*>/g)].map(([tag]) => {
    const id = /aria-labelledby="([^"]+)"/.exec(tag)?.[1] ?? '';
    const after = html.slice(html.indexOf(`id="${id}"`));
    return after.slice(after.indexOf('>') + 1, after.indexOf('<'));
  });
}

const button = (label: string) => new RegExp(`<button[^>]*>${label}</button>`);

describe.each(LIST_PAGES)('$name', (page) => {
  it('has one h1, one list card with the create button, and no form', async () => {
    page.fill(1);

    const html = await markup(page);

    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(regionTitles(html)).toEqual([page.title]);
    expect(html).toContain('Node 0');
    expect(html).toMatch(button(page.button));
    expect(html).not.toContain('<form');
  });

  it('has no create button without the permission', async () => {
    page.fill(1);
    mocks.may.mockImplementation((action) => Promise.resolve(action !== page.action));

    expect(await markup(page)).not.toMatch(button(page.button));
  });

  it('gives the empty list a title below the card title', async () => {
    const html = await markup(page);

    expect(html).toMatch(new RegExp(`<h3[^>]*>No ${page.title.toLowerCase()} yet</h3>`));
  });

  it('gives a missing list a title below the card title', async () => {
    mocks[page.list].mockRejectedValue(new ConnectError('gone', Code.NotFound));

    const html = await streamedMarkup(page);

    expect(html).toContain('data-testid="section-error"');
    expect(html).toContain('<h3');
    expect(html.match(/<h2/g)).toHaveLength(1);
  });

  it('keeps the create button beside a failed list, with no footer', async () => {
    mocks[page.list].mockRejectedValue(new ConnectError('denied', Code.PermissionDenied));

    const html = await streamedMarkup(page);

    expect(html).toContain('data-testid="section-error"');
    expect(html).toMatch(button(page.button));
    expect(html).not.toContain('data-slot="card-footer"');
    expect(html).not.toContain(`aria-label="${page.pager}"`);
  });

  it('has no card footer for a short list', async () => {
    page.fill(1);

    const html = await markup(page);

    expect(html).not.toContain(`aria-label="${page.pager}"`);
    expect(html).not.toContain('data-slot="card-footer"');
  });

  it('puts the pager below the table for a full list, not in the card footer', async () => {
    page.fill(50);

    const html = await markup(page);

    expect(html).toMatch(new RegExp(`<table[^>]*aria-label="${page.title}"`));
    expect(html.indexOf(`aria-label="${page.pager}"`)).toBeGreaterThan(html.indexOf('</table>'));
    expect(html).not.toContain('data-slot="card-footer"');
  });

  it('shows the empty text for an empty list, with no table and no pager', async () => {
    page.fill(0);

    const html = await markup(page);

    expect(html).toContain(`No ${page.title.toLowerCase()} yet`);
    expect(html).not.toContain('<table');
    expect(html).not.toContain(`aria-label="${page.pager}"`);
  });

  it('says that there are no more rows for an offset after the end', async () => {
    const html = await markup(page, { offset: '50' });

    expect(html).toContain('No more rows.');
    expect(html).toContain(`aria-label="${page.pager}"`);
    expect(html).toContain('Previous');
    // The zone link renders a same-zone href without `/iam`. Next adds that prefix at run time.
    expect(html).toContain(`href="${page.base.slice('/iam'.length)}?offset=0"`);
    expect(html).not.toContain('<table');
    expect(html).not.toContain(`No ${page.title.toLowerCase()} yet`);
  });

  it('passes only the fields of the view type', async () => {
    // The two status fields differ, so the label shows that the row reads both of them.
    page.fill(1, { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ARCHIVED });
    await markup(page);

    const { prn, ...row } = tableProps(spies.dataTable).rows[0] ?? {};
    expect(typeof prn).toBe('string');
    expect(row).toEqual({ href: `${page.base}/0190a1c3-0000-7000-8000-000000000000`, name: 'Node 0', slug: 'n-0', status: 'Archived (parent)' });
  });
});
