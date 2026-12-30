// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The page /iam/users/[user] (SMA-1118): the header, the four cards, their empty states and their
// errors. The page's own accessors are mocked at the lib/console boundary.
import type { ReactElement, ReactNode } from 'react';
import { renderToReadableStream } from 'react-dom/server';
import { within } from '@testing-library/react';
import { Code, ConnectError } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from '../support/axe';

const mocks = vi.hoisted(() => ({
  iamClients: vi.fn(),
  batchGetUsers: vi.fn(),
  findUserByEmail: vi.fn(),
  listRoleGrants: vi.fn(),
  listMemberships: vi.fn(),
  listOrganizations: vi.fn(),
  getServiceState: vi.fn(),
}));

vi.mock('server-only', () => ({}));
// The mock shows the prefetch prop: each link from this page must turn prefetch off.
vi.mock('next/link', () => ({
  default: ({ href, prefetch, children, ...rest }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a {...rest} href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));
vi.mock('../../lib/console', () => ({
  iamClients: mocks.iamClients,
  sessionToken: () => Promise.resolve('token'),
  discovery: () => ({ getServiceState: mocks.getServiceState }),
}));

const { default: UserPage, metadata } = await import('../../app/(console)/users/[user]/page');
const { PageError } = await import('../../app/_components/page-error');
const { Providers } = await import('../../app/providers');

const USER_ID = '0190a1e5-0000-7000-8000-0000000000f1';
const PRN = `prn:pgs:iam:::principal/${USER_ID}`;
const ORG_A = '0190a100-0000-7000-8000-00000000000a';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const ORG_PRN = `prn:pgs:iam:::organization/${ORG_A}`;
const TEAM_PRN = `prn:pgs:iam::${ORG_A}:team/${TEAM}`;
const ROOT = 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000';
const ISSUER = 'https://idp.example.com';
const at = { seconds: 1_788_000_000n, nanos: 0 };
const summary = { prn: PRN, email: 'ada@example.com', displayName: 'Ada Lovelace', status: 'active' };

const iamWith = (capabilities: string[]) => ({ state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities }, capabilities });

const page = (user: string = USER_ID): Promise<ReactElement> => UserPage({ params: Promise.resolve({ user }) });

/** SectionError is an async component, which renderToStaticMarkup cannot wait for. */
async function mount(user?: string) {
  const element = await page(user);
  const stream = await renderToReadableStream(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {element}
    </Providers>,
  );
  await stream.allReady;
  document.body.innerHTML = await new Response(stream).text();
  return within(document.body);
}

type Screen = Awaited<ReturnType<typeof mount>>;

const card = (screen: Screen, name: string): HTMLElement => screen.getByRole('region', { name });
const cellTexts = (row: HTMLElement): string[] => [...row.querySelectorAll('th, td')].map((cell) => cell.textContent);
const tableOf = (region: HTMLElement): string[][] => within(region).getAllByRole('row').map(cellTexts);
const fact = (region: HTMLElement, term: string): HTMLElement => {
  const found = [...region.querySelectorAll('dt')].find((dt) => dt.textContent === term)?.nextElementSibling;
  if (!(found instanceof HTMLElement)) throw new Error(`no fact ${term}`);
  return found;
};
const headings = (): string[] => [...document.body.querySelectorAll('h1')].map((heading) => heading.textContent);

beforeEach(() => {
  for (const mock of Object.values(mocks)) mock.mockReset();
  mocks.getServiceState.mockResolvedValue(iamWith(['iam.authz.cedar']));
  mocks.iamClients.mockResolvedValue({
    users: { batchGetUsers: mocks.batchGetUsers, findUserByEmail: mocks.findUserByEmail },
    authz: { listRoleGrants: mocks.listRoleGrants },
    tenancy: { listMemberships: mocks.listMemberships, listOrganizations: mocks.listOrganizations },
  });
  mocks.batchGetUsers.mockResolvedValue({ users: [summary] });
  mocks.findUserByEmail.mockResolvedValue({ user: { ...summary, audit: { createdAt: at }, externalIdentities: [{ id: 'i1', issuer: ISSUER, subject: 'ada-sub', audit: { createdAt: at } }] } });
  mocks.listRoleGrants.mockResolvedValue({
    grants: [
      { id: 'g1', roleKey: 'org_admin', scopePrn: ORG_PRN },
      { id: 'g2', roleKey: 'team_admin', scopePrn: TEAM_PRN },
      { id: 'g3', roleKey: 'platform_admin', scopePrn: ROOT },
    ],
  });
  mocks.listMemberships.mockResolvedValue({ memberships: [{ id: 'm1', nodePrn: TEAM_PRN, audit: { createdAt: at } }] });
  mocks.listOrganizations.mockResolvedValue({ organizations: [{ prn: ORG_PRN, name: 'Acme' }] });
});

describe('the header', () => {
  it('has the name as the only h1, the status badge and the email', async () => {
    const screen = await mount();
    expect(headings()).toEqual(['Ada Lovelace']);
    const header = document.body.querySelector<HTMLElement>('[data-slot="page-header"]') as HTMLElement;
    expect(header.querySelector('[data-slot="badge"]')?.textContent).toBe('Active');
    expect(header.querySelector('[data-slot="page-header-meta"]')?.textContent).toBe('ada@example.com');
    expect(screen.getAllByRole('region').map((region) => region.querySelector('h2')?.textContent)).toEqual(['Profile', 'External identities', 'Roles', 'Memberships']);
    // ZoneLink gives next/link the path without the base path of the zone. The app adds it again.
    expect(screen.getByRole('link', { name: 'Users' }).getAttribute('href')).toBe('/users');
    expect(metadata.title).toBe('User');
  });

  it('removes the outer spaces of the name', async () => {
    mocks.batchGetUsers.mockResolvedValue({ users: [{ ...summary, displayName: '  Ada Lovelace ' }] });
    const screen = await mount();
    expect(headings()).toEqual(['Ada Lovelace']);
    expect(fact(card(screen, 'Profile'), 'Name').textContent).toBe('Ada Lovelace');
  });

  it('shows Disabled for a disabled user', async () => {
    mocks.batchGetUsers.mockResolvedValue({ users: [{ ...summary, status: 'disabled' }] });
    const screen = await mount();
    expect(document.body.querySelector('[data-slot="page-header"] [data-slot="badge"]')?.textContent).toBe('Disabled');
    expect(fact(card(screen, 'Profile'), 'Status').textContent).toBe('Disabled');
  });

  it.each(['', '   ', '\t', '\u00a0'])('uses the email when the user has no visible display name: %j', async (displayName) => {
    mocks.batchGetUsers.mockResolvedValue({ users: [{ ...summary, displayName }] });
    const screen = await mount();
    expect(fact(card(screen, 'Profile'), 'Name').textContent).toBe('—');
    expect(headings()).toEqual(['ada@example.com']);
    expect(document.body.querySelector('[aria-current="page"]')?.textContent).toBe('ada@example.com');
    expect(document.body.querySelector('[data-slot="page-header-meta"]')).toBeNull();
  });
});

describe('the profile card', () => {
  it('shows the facts of the user', async () => {
    const profile = card(await mount(), 'Profile');
    expect(fact(profile, 'Name').textContent).toBe('Ada Lovelace');
    expect(fact(profile, 'Email').textContent).toBe('ada@example.com');
    expect(fact(profile, 'Status').textContent).toBe('Active');
    expect(fact(profile, 'Principal').querySelector('code')?.textContent).toBe(PRN);
    expect(fact(profile, 'Created').querySelector('time')?.getAttribute('datetime')).toBe('2026-08-29T10:40:00Z');
  });
});

describe('the identities card', () => {
  it('lists issuer, subject and the link date', async () => {
    const identities = card(await mount(), 'External identities');
    expect(tableOf(identities)).toEqual([
      ['Issuer', 'Subject', 'Linked'],
      [ISSUER, 'ada-sub', '29 Aug 2026, 10:40 UTC'],
    ]);
  });

  it('says that a person with no identity cannot sign in', async () => {
    mocks.findUserByEmail.mockResolvedValue({ user: { ...summary, externalIdentities: [] } });
    const identities = card(await mount(), 'External identities');
    expect(within(identities).getByRole('heading', { level: 3, name: 'No external identity. This person cannot sign in.' })).toBeTruthy();
  });

  it('shows nothing of another person', async () => {
    mocks.findUserByEmail.mockResolvedValue({
      user: { ...summary, prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0', externalIdentities: [{ id: 'i9', issuer: ISSUER, subject: 'other' }] },
    });
    const screen = await mount();
    expect(card(screen, 'External identities').textContent).toContain('Not available');
    expect(fact(card(screen, 'Profile'), 'Created').textContent).toBe('Not available');
    expect(document.body.textContent).not.toContain(ISSUER);
  });
});

describe('the roles card', () => {
  it('has one heading for each group and one line for each role', async () => {
    const roles = card(await mount(), 'Roles');
    expect(
      within(roles)
        .getAllByRole('heading', { level: 3 })
        .map((heading) => heading.textContent),
    ).toEqual(['Platform', 'Acme']);
    expect(
      within(roles)
        .getAllByRole('listitem')
        .map((item) => item.textContent),
    ).toEqual(['Platform admin', 'Organization: Org adminMembers', `Team ${TEAM}: Team adminMembers`]);
    expect(
      within(roles)
        .getAllByRole('link', { name: 'Members' })
        .map((link) => link.getAttribute('href')),
    ).toEqual([`/orgs/${ORG_A}/members`, `/orgs/${ORG_A}/teams/${TEAM}/members`]);
    expect(within(roles).getByText(`Team ${TEAM}`).getAttribute('title')).toBe(TEAM_PRN);
    expect(within(roles).getByText('Custom policies can also permit or forbid access.')).toBeTruthy();
  });

  it('links the name of Platform admin to its role page, without prefetch', async () => {
    mocks.listRoleGrants.mockResolvedValue({
      grants: [
        { id: 'g1', roleKey: 'org_admin', scopePrn: ORG_PRN },
        { id: 'g3', roleKey: 'platform_admin', scopePrn: ROOT },
        { id: 'g4', roleKey: 'tool_policy_reader', scopePrn: ROOT },
      ],
    });
    const roles = card(await mount(), 'Roles');
    const link = within(roles).getByRole('link', { name: 'Platform admin' });
    // ZoneLink gives next/link the path without the base path of the zone. The app adds it again.
    expect(link.getAttribute('href')).toBe('/roles/platform_admin');
    expect(link.getAttribute('data-prefetch')).toBe('false');
    // No other role has a link on its name.
    expect(
      within(roles)
        .getAllByRole('link')
        .map((found) => found.textContent),
    ).toEqual(['Platform admin', 'Members']);
  });

  it('shows the empty state for no role', async () => {
    mocks.listRoleGrants.mockResolvedValue({ grants: [] });
    const roles = card(await mount(), 'Roles');
    expect(within(roles).getByRole('heading', { level: 3, name: 'No roles' })).toBeTruthy();
    expect(within(roles).getByText('Custom policies can also permit or forbid access.')).toBeTruthy();
  });
});

describe('an IAM without iam.authz.cedar', () => {
  // IAM answers UNIMPLEMENTED to ListRoleGrants then, and the role page of platform_admin is a 404.
  it.each([
    ['without the capability', iamWith([])],
    ['degraded', { state: 'degraded', service: 'iam', reason: 'unavailable', descriptor: null, capabilities: [] }],
  ])('%s: says that roles are not available, with no error, no link and no call', async (_case, state) => {
    mocks.getServiceState.mockResolvedValue(state);
    mocks.listRoleGrants.mockRejectedValue(new ConnectError('nope', Code.Unimplemented));
    const roles = card(await mount(), 'Roles');
    expect(within(roles).getByText('Roles are not available')).toBeTruthy();
    expect(roles.querySelector('[data-presentation]')).toBeNull();
    expect(within(roles).queryAllByRole('link')).toEqual([]);
    expect(mocks.listRoleGrants).not.toHaveBeenCalled();
    // The other cards do not need the capability.
    expect(tableOf(card(await mount(), 'Memberships'))).toHaveLength(2);
  });
});

describe('the memberships card', () => {
  it('lists organization, node and the date', async () => {
    const memberships = card(await mount(), 'Memberships');
    expect(tableOf(memberships)).toEqual([
      ['Organization', 'Node', 'Since'],
      ['Acme', `Team ${TEAM}`, '29 Aug 2026, 10:40 UTC'],
    ]);
    expect(within(memberships).getByText(`Team ${TEAM}`).getAttribute('title')).toBe(TEAM_PRN);
    expect(memberships.textContent).not.toContain('The list shows the first');
  });

  it('shows the empty state for no membership', async () => {
    mocks.listMemberships.mockResolvedValue({ memberships: [] });
    expect(within(card(await mount(), 'Memberships')).getByRole('heading', { level: 3, name: 'No memberships' })).toBeTruthy();
  });

  it('says that the list is cut at 1000 memberships', async () => {
    mocks.listMemberships.mockImplementation(({ limit, offset }: { limit: number; offset: bigint }) =>
      Promise.resolve({ memberships: Array.from({ length: limit }, (_, index) => ({ id: `m${String(offset)}-${String(index)}`, nodePrn: ORG_PRN })) }),
    );
    expect(within(card(await mount(), 'Memberships')).getByText('The list shows the first 1000 memberships.')).toBeTruthy();
  });
});

describe('accessibility', () => {
  it('has no axe violation with full data', async () => {
    await mount();
    await expectNoAxeViolations();
  });
});

describe('a failed read', () => {
  const titles = ['Profile', 'External identities', 'Roles', 'Memberships'];
  const unavailable = (): ConnectError => new ConnectError('nope', Code.Unavailable);

  it.each<[string, () => unknown, string]>([
    ['the identities', () => mocks.findUserByEmail.mockRejectedValue(unavailable()), 'External identities'],
    ['the roles', () => mocks.listRoleGrants.mockRejectedValue(unavailable()), 'Roles'],
    ['the memberships', () => mocks.listMemberships.mockRejectedValue(unavailable()), 'Memberships'],
  ])('%s: the error stays in its card', async (_name, fail, failed) => {
    fail();
    const screen = await mount();
    for (const title of titles) {
      expect(card(screen, title).querySelector('[data-presentation]') !== null).toBe(title === failed);
    }
    expect(headings()).toEqual(['Ada Lovelace']);
  });

  it('organization names: the cards stay, with the id', async () => {
    mocks.listOrganizations.mockRejectedValue(unavailable());
    const screen = await mount();
    expect(within(card(screen, 'Roles')).getByRole('heading', { level: 3, name: `Organization ${ORG_A}` })).toBeTruthy();
    expect(tableOf(card(screen, 'Memberships'))[1]?.[0]).toBe(`Organization ${ORG_A}`);
    for (const title of ['Roles', 'Memberships']) {
      expect(within(card(screen, title)).getByText('Organization names are not available.')).toBeTruthy();
    }
  });
});

describe('the page errors', () => {
  it('is a 404 for a segment that is not a UUID, with no IAM call', async () => {
    await expect(page('not-a-uuid')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.iamClients).not.toHaveBeenCalled();
  });

  it('is a 404 for a UUID with no user', async () => {
    mocks.batchGetUsers.mockResolvedValue({ users: [] });
    await expect(page()).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it('is a 403 for a denial of BatchGetUsers', async () => {
    mocks.batchGetUsers.mockRejectedValue(new ConnectError('nope', Code.PermissionDenied));
    const element = await page();
    expect(element.type).toBe(PageError);
    await expect(PageError(element.props as Parameters<typeof PageError>[0])).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });
});
