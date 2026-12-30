// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The two tables of the user page (SMA-1137). The test renders the page, so it proves the `mode` that
// each card gives to its table: a complete list sorts, filters and groups, a cut list does not.
import type { ReactNode } from 'react';
import { Code, ConnectError } from '@connectrpc/connect';
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  iamClients: vi.fn(),
  batchGetUsers: vi.fn(),
  findUserByEmail: vi.fn(),
  listRoleGrants: vi.fn(),
  listMemberships: vi.fn(),
  listOrganizations: vi.fn(),
  getServiceState: vi.fn(),
  dataTable: vi.fn(),
}));

vi.mock('server-only', () => ({}));
vi.mock('next/link', () => ({
  default: ({ href, prefetch, children, ...rest }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a {...rest} href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));
// The real table renders. The spy records the props that the page gives to it.
vi.mock('@paigasus/ui/data-table', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/ui/data-table')>();
  mocks.dataTable.mockImplementation(actual.DataTable);
  return { ...actual, DataTable: mocks.dataTable };
});
vi.mock('../../lib/console', () => ({
  iamClients: mocks.iamClients,
  sessionToken: () => Promise.resolve('token'),
  discovery: () => ({ getServiceState: mocks.getServiceState }),
}));

const { default: UserPage } = await import('../../app/(console)/users/[user]/page');
const { Providers } = await import('../../app/providers');

const USER_ID = '0190a1e5-0000-7000-8000-0000000000f1';
const PRN = `prn:pgs:iam:::principal/${USER_ID}`;
const ORG_A = '0190a100-0000-7000-8000-00000000000a';
const ORG_B = '0190a100-0000-7000-8000-00000000000b';
const TEAM = '0190a1b2-0000-7000-8000-0000000000a1';
const ORG_PRN = `prn:pgs:iam:::organization/${ORG_A}`;
const ORG_B_PRN = `prn:pgs:iam:::organization/${ORG_B}`;
const TEAM_PRN = `prn:pgs:iam::${ORG_A}:team/${TEAM}`;
const ROOT = 'prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000';
const ISSUER = 'https://idp.example.com';
const at = { seconds: 1_788_000_000n, nanos: 0 };
const summary = { prn: PRN, email: 'ada@example.com', displayName: 'Ada Lovelace', status: 'active' };

const iamWith = (capabilities: string[]) => ({ state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities }, capabilities });

const identity = (index: number) => ({ id: `i${String(index)}`, issuer: ISSUER, subject: `sub-${String(index)}`, audit: { createdAt: at } });
const giveIdentities = (count: number): void => {
  mocks.findUserByEmail.mockResolvedValue({ user: { ...summary, audit: { createdAt: at }, externalIdentities: Array.from({ length: count }, (_, index) => identity(index)) } });
};
const giveMemberships = (nodePrns: readonly string[]): void => {
  mocks.listMemberships.mockResolvedValue({ memberships: nodePrns.map((nodePrn, index) => ({ id: `m${String(index)}`, nodePrn, audit: { createdAt: at } })) });
};

async function mount() {
  return render(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {await UserPage({ params: Promise.resolve({ user: USER_ID }) })}
    </Providers>,
  );
}

const card = (name: string): HTMLElement => screen.getByRole('region', { name });
// A role query over 1000 rows is slow, so this reads the elements.
const rowsOf = (region: HTMLElement): string[][] =>
  [...region.querySelectorAll('tbody tr')].filter((row) => row.querySelector('td') !== null).map((row) => [...row.querySelectorAll('td')].map((cell) => cell.textContent));

/** The keys of the first row that the page gave to the table with this name. */
function rowKeys(label: string): string[] {
  const calls = mocks.dataTable.mock.calls as unknown as [{ readonly label?: string; readonly rows: readonly Record<string, unknown>[] }][];
  const found = calls.find(([props]) => props.label === label);
  return Object.keys(found?.[0].rows[0] ?? {}).sort();
}

beforeEach(() => {
  for (const mock of Object.values(mocks)) if (mock !== mocks.dataTable) mock.mockReset();
  mocks.dataTable.mockClear();
  mocks.getServiceState.mockResolvedValue(iamWith(['iam.authz.cedar']));
  mocks.iamClients.mockResolvedValue({
    users: { batchGetUsers: mocks.batchGetUsers, findUserByEmail: mocks.findUserByEmail },
    authz: { listRoleGrants: mocks.listRoleGrants },
    tenancy: { listMemberships: mocks.listMemberships, listOrganizations: mocks.listOrganizations },
  });
  mocks.batchGetUsers.mockResolvedValue({ users: [summary] });
  giveIdentities(1);
  mocks.listRoleGrants.mockResolvedValue({
    grants: [
      { id: 'g1', roleKey: 'org_admin', scopePrn: ORG_PRN },
      { id: 'g2', roleKey: 'team_admin', scopePrn: TEAM_PRN },
      { id: 'g3', roleKey: 'platform_admin', scopePrn: ROOT },
    ],
  });
  giveMemberships([TEAM_PRN]);
  mocks.listOrganizations.mockResolvedValue({ organizations: [{ prn: ORG_PRN, name: 'Acme' }] });
});

afterEach(() => {
  cleanup();
});

describe('the table of the external identities', () => {
  it('shows 51 identities on one page, with a filter', async () => {
    giveIdentities(51);
    await mount();
    const identities = card('External identities');
    expect(rowsOf(identities)).toHaveLength(51);
    expect(within(identities).getByRole('searchbox', { name: 'Filter identities' })).toBeTruthy();
    expect(within(identities).queryByRole('navigation')).toBeNull();
    const issuer = identities.querySelector('tbody td > bdi');
    expect(issuer?.getAttribute('dir')).toBe('ltr');
    expect(issuer?.parentElement?.classList.contains('break-all')).toBe(true);
    expect(issuer?.textContent).toBe(ISSUER);
  });

  it('has a sort button in each header, and the filter finds a subject', async () => {
    giveIdentities(11);
    const user = userEvent.setup();
    await mount();
    const identities = card('External identities');
    for (const name of ['Issuer', 'Subject', 'Linked']) expect(within(identities).getByRole('button', { name })).toBeTruthy();
    await user.type(within(identities).getByRole('searchbox', { name: 'Filter identities' }), 'sub-7');
    expect(rowsOf(identities).map((cells) => cells[1])).toEqual(['sub-7']);
  });

  it('passes only the fields of the view type', async () => {
    await mount();
    expect(rowKeys('External identities')).toEqual(['id', 'issuer', 'linkedAt', 'subject']);
    expect(screen.getByRole('table', { name: 'External identities' })).toBeTruthy();
  });
});

describe('the table of the memberships', () => {
  it('shows 51 memberships on one page, with a filter', async () => {
    giveMemberships(Array.from({ length: 51 }, () => TEAM_PRN));
    await mount();
    const memberships = card('Memberships');
    expect(rowsOf(memberships)).toHaveLength(51);
    expect(within(memberships).getByRole('searchbox', { name: 'Filter memberships' })).toBeTruthy();
    expect(within(memberships).queryByRole('navigation')).toBeNull();
  });

  it('has a sort button in each header, and the filter finds a node', async () => {
    giveMemberships([...Array.from({ length: 10 }, () => ORG_PRN), TEAM_PRN]);
    const user = userEvent.setup();
    await mount();
    const memberships = card('Memberships');
    for (const name of ['Organization', 'Node', 'Since']) expect(within(memberships).getByRole('button', { name })).toBeTruthy();
    const nodes = (): (string | undefined)[] => rowsOf(memberships).map((cells) => cells[1]);
    const teamNode = nodes().at(-1) as string;
    expect(nodes().filter((node) => node === teamNode)).toHaveLength(1);
    await user.type(within(memberships).getByRole('searchbox', { name: 'Filter memberships' }), teamNode);
    expect(nodes()).toEqual([teamNode]);
  });

  it('a cut list shows all its 1000 rows and no control', async () => {
    mocks.listMemberships.mockImplementation(({ limit, offset }: { limit: number; offset: bigint }) =>
      Promise.resolve({ memberships: Array.from({ length: limit }, (_, index) => ({ id: `m${String(offset)}-${String(index)}`, nodePrn: ORG_PRN })) }),
    );
    await mount();
    const memberships = card('Memberships');
    expect(rowsOf(memberships)).toHaveLength(1000);
    expect(memberships.querySelectorAll('button, [role="button"], input, select, [role="combobox"], nav, [role="navigation"]')).toHaveLength(0);
    expect(screen.getByRole('table', { name: 'Memberships' })).toBeTruthy();
  }, 60_000);

  it('passes only the fields of the view type', async () => {
    await mount();
    expect(rowKeys('Memberships')).toEqual(['id', 'node', 'nodePrn', 'orgId', 'organization', 'since']);
  });

  it('with no membership and no organization names, only the empty state shows', async () => {
    giveMemberships([]);
    mocks.listOrganizations.mockRejectedValue(new ConnectError('no names', Code.Unavailable));
    await mount();
    const memberships = within(card('Memberships'));
    expect(memberships.getByRole('heading', { name: 'No memberships' })).toBeTruthy();
    expect(memberships.queryByText('Organization names are not available.')).toBeNull();
  });

  it('an unreadable PRN shows "—" and is last in both directions', async () => {
    giveMemberships(['not-a-prn', TEAM_PRN]);
    const user = userEvent.setup();
    await mount();
    const memberships = card('Memberships');
    for (let click = 0; click < 2; click += 1) {
      await user.click(within(memberships).getByRole('button', { name: 'Organization' }));
      expect(rowsOf(memberships).map((cells) => cells[0])).toEqual(['Acme', '—']);
    }
  });

  it('two organizations with one name are two groups, and no header shows an id', async () => {
    mocks.listOrganizations.mockResolvedValue({
      organizations: [
        { prn: ORG_PRN, name: 'Acme' },
        { prn: ORG_B_PRN, name: 'Acme' },
      ],
    });
    giveMemberships([ORG_PRN, ORG_B_PRN, TEAM_PRN, 'not-a-prn']);
    const user = userEvent.setup();
    await mount();
    const memberships = within(card('Memberships'));
    await user.selectOptions(memberships.getByLabelText('Group by'), 'Organization');
    const groups = memberships.getAllByRole('button', { expanded: true }).map((button) => button.textContent.replace('▾', ''));
    expect(groups).toEqual(['Organization: Acme (2)', 'Organization: Acme (1)', 'Organization: None (1)']);
  });
});
