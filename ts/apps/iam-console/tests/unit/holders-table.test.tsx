// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The table of the holders of a role (SMA-1137). The test renders the role page, so it proves the
// `mode` that the page gives to the table: a complete list sorts and filters, a cut list does not.
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';

const mocks = vi.hoisted(() => ({
  state: { current: null as ServiceState | null },
  listPolicies: vi.fn(),
  listRoleGrants: vi.fn(),
  batchGetUsers: vi.fn(),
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
  iamClients: () =>
    Promise.resolve({
      authz: { listPolicies: mocks.listPolicies, listRoleGrants: mocks.listRoleGrants },
      users: { batchGetUsers: mocks.batchGetUsers },
    }),
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: () => ({ getServiceState: () => Promise.resolve(mocks.state.current) }),
}));

const { default: RolePage } = await import('../../app/(console)/roles/[role]/page');
const { Providers } = await import('../../app/providers');

const CAPABILITIES = ['iam.authz.cedar'];
const AVAILABLE: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: CAPABILITIES }, capabilities: CAPABILITIES };
const PLATFORM_ADMIN = { policyId: 'platform_admin', kind: 'template', source: 'permit(principal == ?principal, action, resource in ?resource);', description: 'All actions.', system: true };

const principal = (index: number): string => `prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-${String(index).padStart(12, '0')}`;

/** One grant for each holder. A holder with a name is a user. A holder with no name is not. */
async function mount(holders: readonly { readonly name: string | null }[]) {
  mocks.listRoleGrants.mockResolvedValue({ grants: holders.map((_holder, index) => ({ id: `g${String(index)}`, principalPrn: principal(index), roleKey: 'platform_admin', scopePrn: 'root' })) });
  mocks.batchGetUsers.mockResolvedValue({
    users: holders.flatMap(({ name }, index) => (name === null ? [] : [{ prn: principal(index), email: `${name}@example.com`, displayName: name, status: 'active' }])),
  });
  return render(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {await RolePage({ params: Promise.resolve({ role: 'platform_admin' }) })}
    </Providers>,
  );
}

const card = () => within(screen.getByRole('region', { name: 'Who has this role' }));

const names = (): string[] =>
  card()
    .getAllByRole('row')
    .slice(1)
    .map((row) => row.querySelector('td')?.textContent ?? '');

beforeEach(() => {
  mocks.state.current = AVAILABLE;
  mocks.listPolicies.mockReset();
  mocks.listPolicies.mockResolvedValue({ policies: [PLATFORM_ADMIN] });
  mocks.listRoleGrants.mockReset();
  mocks.batchGetUsers.mockReset();
  mocks.dataTable.mockClear();
});

afterEach(() => {
  cleanup();
});

describe('the table of the role holders', () => {
  it('sorts by name, and a principal with no user has the name "Service account"', async () => {
    const user = userEvent.setup();
    await mount([{ name: 'Zed' }, { name: null }, { name: 'Ada' }]);
    await user.click(card().getByRole('button', { name: 'Name' }));
    expect(names()).toEqual(['Ada', 'Service account', 'Zed']);
    await user.click(card().getByRole('button', { name: 'Name' }));
    expect(names()).toEqual(['Zed', 'Service account', 'Ada']);
  });

  it('filters more than ten holders', async () => {
    const user = userEvent.setup();
    await mount([...Array.from({ length: 10 }, (_, index) => ({ name: `Person ${String(index)}` })), { name: null }]);
    await user.type(card().getByRole('searchbox', { name: 'Filter holders' }), 'service');
    expect(names()).toEqual(['Service account']);
  });

  it('sorts by email and by principal', async () => {
    const user = userEvent.setup();
    await mount([{ name: 'Zed' }, { name: 'Ada' }]);
    await user.click(card().getByRole('button', { name: 'Email' }));
    expect(names()).toEqual(['Ada', 'Zed']);
    await user.click(card().getByRole('button', { name: 'Principal' }));
    expect(names()).toEqual(['Zed', 'Ada']);
  });

  it('filters by email and by principal', async () => {
    const user = userEvent.setup();
    await mount(Array.from({ length: 11 }, (_, index) => ({ name: `Person ${String(index)}` })));
    const filter = card().getByRole('searchbox', { name: 'Filter holders' });
    await user.type(filter, 'person 7@example');
    expect(names()).toEqual(['Person 7']);
    await user.clear(filter);
    await user.type(filter, principal(3).slice(-12));
    expect(names()).toEqual(['Person 3']);
  });

  it('gives a cut list of 50 holders no control', async () => {
    await mount(Array.from({ length: 50 }, (_, index) => ({ name: `Person ${String(index)}` })));
    expect(screen.getByRole('table', { name: 'Who has this role' })).toBeTruthy();
    expect(names()).toHaveLength(50);
    expect(within(card().getByRole('table')).queryAllByRole('button')).toEqual([]);
    expect(card().queryByRole('searchbox')).toBeNull();
    expect(card().queryByRole('navigation', { name: 'Who has this role pages' })).toBeNull();
    expect(card().getByText('The list shows the first 50 holders.')).toBeTruthy();
  });

  it('passes only the fields of the view type', async () => {
    await mount([{ name: 'Ada' }]);
    const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
    expect(Object.keys(props.rows[0] ?? {}).sort()).toEqual(['email', 'grantId', 'name', 'principalPrn']);
    expect(screen.getByRole('table', { name: 'Who has this role' })).toBeTruthy();
  });
});
