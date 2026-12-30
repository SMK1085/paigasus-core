// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The list pages (SMA-1097): each one has a page header with the only `h1`, and its lists are in cards.
// The page's own accessors are mocked at the lib/console boundary.
import type { ReactElement, ReactNode } from 'react';
import { renderToReadableStream, renderToStaticMarkup } from 'react-dom/server';
import { within } from '@testing-library/react';
import { Code, ConnectError } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { ToastProvider } from '@paigasus/ui';

type May = (action: string, resourcePrn: string) => Promise<boolean>;

const mocks = vi.hoisted(() => ({
  state: { current: { state: 'absent', service: 'iam' } },
  may: vi.fn<May>(),
  listOrganizations: vi.fn(),
  searchUsers: vi.fn(),
  listAuditEntries: vi.fn(),
  listDeadLetters: vi.fn(),
  dataTable: vi.fn(),
}));

vi.mock('server-only', () => ({}));
// The real table renders. The spy records the props that the page gives to it.
vi.mock('@paigasus/ui/data-table', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/ui/data-table')>();
  mocks.dataTable.mockImplementation(actual.DataTable);
  return { ...actual, DataTable: mocks.dataTable };
});
vi.mock('../../lib/console', () => ({
  myScopes: () => Promise.resolve({ ok: true, value: { entries: [], grantsListed: true, hiddenCount: 0 } }),
  iamClients: () =>
    Promise.resolve({
      tenancy: { listOrganizations: mocks.listOrganizations },
      users: { searchUsers: mocks.searchUsers },
      audit: { listAuditEntries: mocks.listAuditEntries },
      outbox: { listDeadLetters: mocks.listDeadLetters },
    }),
  iamClientsForAction: vi.fn(),
  mayI: () => Promise.resolve(mocks.may),
  currentPrincipal: vi.fn(),
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: () => ({ getServiceState: () => Promise.resolve(mocks.state.current) }),
}));

const { default: OrganizationsPage } = await import('../../app/(console)/orgs/page');
const { default: UsersPage } = await import('../../app/(console)/users/page');
const { default: AuditPage } = await import('../../app/(console)/audit/page');
const { default: DeadLettersPage } = await import('../../app/(console)/dead-letters/page');
const { Providers } = await import('../../app/providers');

const CAPABILITIES = ['iam.audit', 'iam.deadletters'];
const AVAILABLE: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: CAPABILITIES }, capabilities: CAPABILITIES };
const DEGRADED: ServiceState = { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };

// The mock shows the prefetch prop: each link to the user page must turn prefetch off.
vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));

const USER_ID = '0198c0de-0000-7000-8000-0000000000a1';
const USER_PRN = `prn:pgs:iam:::principal/${USER_ID}`;

const CAPTION = 'Newest events first. With a parked-time filter set, an event with no parked time is not listed.';

type SearchParams = Record<string, string | string[] | undefined>;
type PageFunction = (props: { searchParams: Promise<SearchParams> }) => Promise<ReactElement>;

async function framed(page: PageFunction, searchParams: SearchParams = {}) {
  const element = await page({ searchParams: Promise.resolve(searchParams) });
  return (
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      <ToastProvider>{element}</ToastProvider>
    </Providers>
  );
}

async function mount(page: PageFunction, searchParams?: SearchParams) {
  document.body.innerHTML = renderToStaticMarkup(await framed(page, searchParams));
  return within(document.body);
}

/** SectionError is an async component, which renderToStaticMarkup cannot wait for. */
async function mountStreamed(page: PageFunction) {
  const stream = await renderToReadableStream(await framed(page));
  await stream.allReady;
  document.body.innerHTML = await new Response(stream).text();
  return within(document.body);
}

function headings(): string[] {
  return [...document.body.querySelectorAll('h1')].map((heading) => heading.textContent);
}

function footerOf(region: HTMLElement): HTMLElement | null {
  return region.querySelector<HTMLElement>('[data-slot="card-footer"]');
}

function organizations(count: number) {
  return Array.from({ length: count }, (_, index) => ({ prn: `prn:o/${String(index)}`, slug: `o${String(index)}`, name: `Org ${String(index)}`, status: 1, effectiveStatus: 1 }));
}

beforeEach(() => {
  mocks.state.current = AVAILABLE;
  mocks.dataTable.mockClear();
  mocks.may.mockReset();
  mocks.may.mockResolvedValue(true);
  mocks.listOrganizations.mockReset();
  mocks.listOrganizations.mockResolvedValue({ organizations: [] });
  mocks.searchUsers.mockReset();
  mocks.searchUsers.mockResolvedValue({ users: [{ prn: 'prn:u/1', email: 'ada@example.com', displayName: 'Ada', status: 'active' }], nextCursor: '' });
  mocks.listAuditEntries.mockReset();
  mocks.listAuditEntries.mockResolvedValue({
    entries: [{ id: 'audit-1', actorPrn: 'prn:u/1', action: 'CreateTeam', resourcePrn: 'prn:o/1', outcome: 'allow', correlationId: 'corr-1' }],
    nextCursor: '',
  });
  mocks.listDeadLetters.mockReset();
  mocks.listDeadLetters.mockResolvedValue({ entries: [], nextCursor: '' });
});

describe('each list page has exactly one h1', () => {
  it.each<[string, PageFunction, string]>([
    ['organizations', OrganizationsPage, 'Your organizations'],
    ['users', UsersPage, 'Users'],
    ['audit', AuditPage, 'Audit log'],
    ['dead letters', DeadLettersPage, 'Dead letters'],
  ])('%s', async (_name, page, title) => {
    await mount(page);
    expect(headings()).toEqual([title]);
  });

  it.each<[string, PageFunction, string, string]>([
    ['audit', AuditPage, 'Audit log', 'audit-degraded'],
    ['dead letters', DeadLettersPage, 'Dead letters', 'dead-letters-degraded'],
  ])('%s, degraded, with no card', async (_name, page, title, testId) => {
    mocks.state.current = DEGRADED;
    const screen = await mount(page);
    expect(headings()).toEqual([title]);
    expect(screen.getByTestId(testId)).toBeTruthy();
    expect(screen.queryByRole('region')).toBeNull();
  });
});

describe('/orgs', () => {
  it('has the two regions and one create button, in the card header', async () => {
    const screen = await mount(OrganizationsPage);
    expect(screen.getByRole('region', { name: 'Your organizations' }).getAttribute('aria-label')).toBe('Your organizations');
    const all = screen.getByRole('region', { name: 'All organizations' });
    expect(screen.getAllByRole('button', { name: 'Add organization' })).toHaveLength(1);
    expect(within(all.querySelector<HTMLElement>('[data-slot="card-header"]') as HTMLElement).getByRole('button', { name: 'Add organization' })).toBeTruthy();
    expect(footerOf(all)).toBeNull();
  });

  it('puts the create button in the page header when the user cannot list', async () => {
    mocks.may.mockImplementation((action) => Promise.resolve(action === 'CreateOrganization'));
    const screen = await mount(OrganizationsPage);
    expect(screen.queryByRole('region', { name: 'All organizations' })).toBeNull();
    expect(screen.getAllByRole('button', { name: 'Add organization' })).toHaveLength(1);
    const header = document.body.querySelector<HTMLElement>('[data-slot="page-header-actions"]') as HTMLElement;
    expect(within(header).getByRole('button', { name: 'Add organization' })).toBeTruthy();
  });

  it('keeps one create button, in the card header, and no footer when the list fails', async () => {
    mocks.listOrganizations.mockRejectedValue(new ConnectError('nope', Code.Unavailable));
    const screen = await mountStreamed(OrganizationsPage);
    const all = screen.getByRole('region', { name: 'All organizations' });
    expect(within(all).queryByRole('table')).toBeNull();
    expect(screen.getAllByRole('button', { name: 'Add organization' })).toHaveLength(1);
    expect(within(all.querySelector<HTMLElement>('[data-slot="card-header"]') as HTMLElement).getByRole('button', { name: 'Add organization' })).toBeTruthy();
    expect(footerOf(all)).toBeNull();
  });

  it('puts the pager in the table footer', async () => {
    mocks.listOrganizations.mockResolvedValue({ organizations: organizations(50) });
    const screen = await mount(OrganizationsPage);
    const all = screen.getByRole('region', { name: 'All organizations' });
    const nav = within(all).getByRole('navigation', { name: 'Organization pages' });
    expect(within(nav).getByRole('link', { name: 'Next' })).toBeTruthy();
    expect(footerOf(all)).toBeNull();
    const table = within(all).getByRole('table', { name: 'All organizations' });
    expect(table.compareDocumentPosition(nav) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('an offset after the end shows "No more rows." and the Previous link', async () => {
    const screen = await mount(OrganizationsPage, { offset: '50' });
    const all = screen.getByRole('region', { name: 'All organizations' });
    expect(within(all).getByText('No more rows.')).toBeTruthy();
    expect(within(all).getByRole('link', { name: 'Previous' })).toBeTruthy();
    expect(within(all).queryByRole('table')).toBeNull();
    expect(within(all).queryByRole('heading', { name: 'No organizations' })).toBeNull();
  });

  it('the page passes only the fields of the view type', async () => {
    mocks.listOrganizations.mockResolvedValue({ organizations: [{ ...organizations(1)[0], createdBy: 'prn:u/secret' }] });
    await mount(OrganizationsPage);
    expect(mocks.dataTable).toHaveBeenCalledTimes(1);
    const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
    const { rows } = props;
    expect(rows.map((row) => Object.keys(row).sort())).toEqual([['name', 'orgId', 'prn', 'slug', 'status']]);
    expect(rows[0]).toMatchObject({ prn: 'prn:o/0', name: 'Org 0', slug: 'o0', status: 'Active' });
  });
});

describe('the empty state of a card', () => {
  it.each<[string, PageFunction, string]>([
    ['organizations', OrganizationsPage, 'No organizations'],
    ['users', UsersPage, 'No users found'],
    ['audit', AuditPage, 'No audit entries'],
    ['dead letters', DeadLettersPage, 'No dead letters'],
  ])('%s: the title is below the card title', async (_name, page, title) => {
    mocks.searchUsers.mockResolvedValue({ users: [], nextCursor: '' });
    mocks.listAuditEntries.mockResolvedValue({ entries: [], nextCursor: '' });
    const screen = await mount(page);
    expect(screen.getByRole('heading', { level: 3, name: title })).toBeTruthy();
  });
});

describe('the cards of the other lists', () => {
  it.each<[string, PageFunction, string, string, string]>([
    ['users', UsersPage, 'User directory', 'User pages', '/users?cursor=c2'],
    ['audit', AuditPage, 'Entries', 'Audit pages', '/audit?cursor=c2'],
  ])('%s: the pager is below the table, not in the footer', async (_name, page, title, pager, next) => {
    mocks.searchUsers.mockResolvedValue({ users: [{ prn: 'prn:u/1', email: 'ada@example.com', displayName: 'Ada', status: 'active' }], nextCursor: 'c2' });
    mocks.listAuditEntries.mockResolvedValue({ entries: [{ id: 'audit-1', actorPrn: '', action: 'CreateTeam', resourcePrn: '', outcome: 'allow', correlationId: '' }], nextCursor: 'c2' });
    const screen = await mount(page);
    const card = screen.getByRole('region', { name: title });
    const table = within(card).getByRole('table', { name: title });
    const nav = within(card).getByRole('navigation', { name: pager });
    expect(within(nav).getByRole('link', { name: 'Next' }).getAttribute('href')).toBe(next);
    expect(within(nav).queryByRole('link', { name: 'First page' })).toBeNull();
    expect(table.compareDocumentPosition(nav) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(footerOf(card)).toBeNull();
  });

  it('dead letters: the pager is below the table, not in the footer', async () => {
    mocks.listDeadLetters.mockResolvedValue({
      entries: [{ id: '0190a1f0-0000-7000-8000-0000000000d1', eventType: 'orders', schemaVersion: 1, aggregatePrn: '', actorPrn: '', payload: '{}', correlationId: '', attempts: 3, lastError: '' }],
      nextCursor: 'c2',
    });
    const screen = await mount(DeadLettersPage);
    const card = screen.getByRole('region', { name: 'Parked events' });
    const table = within(card).getByRole('table', { name: CAPTION });
    const nav = within(card).getByRole('navigation', { name: 'Dead-letter pages' });
    expect(within(nav).getByRole('link', { name: 'Next' }).getAttribute('href')).toBe('/dead-letters?cursor=c2');
    expect(within(nav).queryByRole('link', { name: 'First page' })).toBeNull();
    expect(table.compareDocumentPosition(nav) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(footerOf(card)).toBeNull();
  });

  it('users: the card holds the search form', async () => {
    const screen = await mount(UsersPage);
    expect(within(screen.getByRole('region', { name: 'User directory' })).getByRole('search')).toBeTruthy();
  });

  it.each<[string, PageFunction, string, string, string, string]>([
    ['users', UsersPage, 'User directory', 'No users found', '/users', '/users?cursor=c2'],
    ['audit', AuditPage, 'Entries', 'No audit entries', '/audit', '/audit?cursor=c2'],
  ])('%s: a cursor page with no rows says so, and keeps both links', async (_name, page, title, empty, first, next) => {
    mocks.searchUsers.mockResolvedValue({ users: [], nextCursor: 'c2' });
    mocks.listAuditEntries.mockResolvedValue({ entries: [], nextCursor: 'c2' });
    const card = within((await mount(page, { cursor: 'c1' })).getByRole('region', { name: title }));
    expect(card.getByText('No more rows.')).toBeTruthy();
    expect(card.getByRole('link', { name: 'First page' }).getAttribute('href')).toBe(first);
    expect(card.getByRole('link', { name: 'Next' }).getAttribute('href')).toBe(next);
    expect(card.queryByRole('heading', { name: empty })).toBeNull();
  });

  it('users: the paging links keep the search text', async () => {
    mocks.searchUsers.mockResolvedValue({ users: [{ prn: 'prn:u/1', email: 'ada@example.com', displayName: 'Ada', status: 'active' }], nextCursor: 'c2' });
    const card = within((await mount(UsersPage, { q: 'ada', cursor: 'c1' })).getByRole('region', { name: 'User directory' }));
    expect(card.getByRole('link', { name: 'First page' }).getAttribute('href')).toBe('/users?q=ada');
    expect(card.getByRole('link', { name: 'Next' }).getAttribute('href')).toBe('/users?q=ada&cursor=c2');
  });

  it('dead letters: a cursor page with no rows says so, and keeps both links', async () => {
    mocks.listDeadLetters.mockResolvedValue({ entries: [], nextCursor: 'c2' });
    const card = within((await mount(DeadLettersPage, { cursor: 'c1' })).getByRole('region', { name: 'Parked events' }));
    expect(card.getByText('No more rows.')).toBeTruthy();
    expect(card.getByRole('link', { name: 'First page' }).getAttribute('href')).toBe('/dead-letters');
    expect(card.getByRole('link', { name: 'Next' }).getAttribute('href')).toBe('/dead-letters?cursor=c2');
    expect(card.queryByRole('heading', { name: 'No dead letters' })).toBeNull();
  });

  it('dead letters: the page passes only the fields of the view type', async () => {
    mocks.listDeadLetters.mockResolvedValue({
      entries: [
        {
          id: '0190a1f0-0000-7000-8000-0000000000d1',
          occurredAt: { seconds: 1_788_000_000n, nanos: 0 },
          eventType: 'orders',
          schemaVersion: 1,
          aggregatePrn: 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a',
          actorPrn: '',
          payload: '{}',
          correlationId: '',
          attempts: 3,
          parkedAt: { seconds: 1_788_000_060n, nanos: 0 },
          lastError: '',
          secret: 'x',
        },
      ],
      nextCursor: '',
    });
    const screen = await mount(DeadLettersPage);
    expect(screen.getByRole('table', { name: CAPTION })).toBeTruthy();
    const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
    expect(props.rows.map((row) => Object.keys(row).sort())).toEqual([
      ['actorPrn', 'aggregatePrn', 'attempts', 'correlationId', 'eventType', 'id', 'lastError', 'occurredAt', 'parkedAt', 'payload', 'schemaVersion'],
    ]);
  });

  it('users: the page passes only the fields of the view type', async () => {
    mocks.searchUsers.mockResolvedValue({ users: [{ prn: USER_PRN, email: 'ada@example.com', displayName: 'Ada', status: 'active', createdBy: 'prn:u/secret' }], nextCursor: '' });
    await mount(UsersPage);
    const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: unknown }];
    expect(props.rows).toEqual([{ prn: USER_PRN, href: `/iam/users/${USER_ID}`, name: 'Ada', email: 'ada@example.com', status: 'active' }]);
  });

  it('audit: the page passes only the fields of the view type', async () => {
    mocks.listAuditEntries.mockResolvedValue({
      entries: [{ id: 'a1', actorPrn: 'prn:u/1', action: 'CreateTeam', resourcePrn: 'prn:o/1', outcome: 'allow', correlationId: 'corr-1', determiningPolicies: ['p'], detailJson: '{}' }],
      nextCursor: '',
    });
    await mount(AuditPage);
    const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
    expect(props.rows.map((row) => Object.keys(row).sort())).toEqual([['action', 'actorPrn', 'correlationId', 'id', 'occurredAt', 'outcome', 'resourcePrn']]);
  });

  it.each<[string, PageFunction, string]>([
    ['users', UsersPage, 'User directory'],
    ['audit', AuditPage, 'Entries'],
    ['dead letters', DeadLettersPage, 'Parked events'],
  ])('%s: a single page has no footer', async (_name, page, title) => {
    const screen = await mount(page);
    expect(footerOf(screen.getByRole('region', { name: title }))).toBeNull();
    expect(within(screen.getByRole('region', { name: title })).queryByRole('navigation')).toBeNull();
  });
});

describe('the links to the user page', () => {
  const answer = (user: Partial<{ prn: string; email: string; displayName: string }>) => {
    mocks.searchUsers.mockResolvedValue({ users: [{ prn: USER_PRN, email: 'ada@example.com', displayName: 'Ada', status: 'active', ...user }], nextCursor: '' });
  };

  it('links the name of each user to the user page, without prefetch', async () => {
    answer({});
    const view = await mountStreamed(UsersPage);
    const link = view.getByRole('link', { name: 'Ada' });
    // ZoneLink gives next/link the path without the base path of the zone. Next adds it again.
    expect(link.getAttribute('href')).toBe(`/users/${USER_ID}`);
    expect(link.getAttribute('data-prefetch')).toBe('false');
  });

  it.each(['', '   ', '\t', '\u00a0'])('shows the email as the link of a user with no visible name: %j', async (displayName) => {
    answer({ displayName });
    const view = await mountStreamed(UsersPage);
    expect(view.getByRole('link', { name: 'ada@example.com' }).getAttribute('href')).toBe(`/users/${USER_ID}`);
  });

  it('gives no link for a PRN that is not a principal', async () => {
    answer({ prn: 'prn:u/1' });
    const view = await mountStreamed(UsersPage);
    expect(view.queryByRole('link', { name: 'Ada' })).toBeNull();
    expect(view.getByRole('cell', { name: 'Ada' })).toBeTruthy();
  });
});
