// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The roles table (SMA-1117, SMA-1137). The test renders the page, so it proves the `mode` that the
// page gives to the table: a complete list sorts, filters and groups in the browser, a cut list does not.
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { ROLE_SCOPES } from '../../app/(console)/roles/role-catalog';

const mocks = vi.hoisted(() => ({
  state: { current: null as ServiceState | null },
  listPolicies: vi.fn(),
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
  iamClients: () => Promise.resolve({ authz: { listPolicies: mocks.listPolicies } }),
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: () => ({ getServiceState: () => Promise.resolve(mocks.state.current) }),
}));

const { default: RolesPage } = await import('../../app/(console)/roles/page');
const { Providers } = await import('../../app/providers');

const CAPABILITIES = ['iam.authz.cedar'];
const AVAILABLE: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: CAPABILITIES }, capabilities: CAPABILITIES };

const list = (names: readonly string[]): string => `permit(principal == ?principal, action in [${names.map((name) => `Pgs::Iam::Action::"${name}"`).join(', ')}], resource in ?resource);`;

/** One policy for each role of ROLE_SCOPES. Each role has a different number of actions, so a sort by "Actions" has one result. */
const POLICIES = Object.keys(ROLE_SCOPES).map((id, index) => ({
  policyId: id,
  kind: 'template',
  source:
    id === 'platform_admin'
      ? 'permit(principal == ?principal, action, resource in ?resource);'
      : id === 'org_admin'
        ? 'x'
        : list(Array.from({ length: index }, (_, i) => `Action${'a'.repeat(i + 1)}`)),
  description: id === 'mcp_user' ? 'Call the zebra tools.' : `About the role number ${String(index)}.`,
  system: true,
}));

async function mount(policies: readonly (typeof POLICIES)[number][] = POLICIES) {
  mocks.listPolicies.mockResolvedValue({ policies });
  return render(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {await RolesPage()}
    </Providers>,
  );
}

/** IAM with more policies than the console reads: each page is full, and `first` is in the first page. */
function cut(first: readonly (typeof POLICIES)[number][]): void {
  mocks.listPolicies.mockImplementation(({ limit, offset }: { limit: number; offset: bigint }) => {
    const custom = Array.from({ length: limit }, (_, i) => ({ policyId: `custom-${String(offset)}-${String(i)}`, kind: 'static', source: 'x', description: '', system: false }));
    return Promise.resolve({ policies: offset === 0n ? [...first, ...custom.slice(first.length)] : custom });
  });
}

const names = (): string[] =>
  within(screen.getByRole('table'))
    .queryAllByRole('link')
    .map((link) => link.textContent ?? '');

const lastRole = (): string | undefined => names().at(-1);

/** The controls in the card "System roles". */
function controls(): HTMLElement[] {
  const card = within(screen.getByRole('region', { name: 'System roles' }));
  return [
    ...within(card.getByRole('table')).queryAllByRole('button'),
    ...card.queryAllByRole('searchbox'),
    ...card.queryAllByRole('combobox', { name: 'Group by' }),
    ...card.queryAllByRole('navigation', { name: 'System roles pages' }),
  ];
}

/** The props of the first render of the table. */
function tableProps(): { readonly rows: readonly Record<string, unknown>[] } {
  const [props] = mocks.dataTable.mock.calls[0] as [{ readonly rows: readonly Record<string, unknown>[] }];
  return props;
}

beforeEach(() => {
  mocks.state.current = AVAILABLE;
  mocks.listPolicies.mockReset();
  mocks.dataTable.mockClear();
});

afterEach(() => {
  cleanup();
});

describe('the roles table', () => {
  it('sorts by the number of actions: All is the highest, Unknown is last in both directions', async () => {
    const user = userEvent.setup();
    await mount();
    expect(names()[0]).toBe('Platform admin');
    await user.click(screen.getByRole('button', { name: 'Actions' }));
    expect(names().slice(-2)).toEqual(['Platform admin', 'Org admin']);
    expect(names()[0]).toBe('Org member');
    await user.click(screen.getByRole('button', { name: 'Actions' }));
    expect(names()[0]).toBe('Platform admin');
    expect(names().at(-1)).toBe('Org admin');
  });

  it('has a sort button in each column header', async () => {
    await mount();
    const table = within(screen.getByRole('table', { name: 'System roles' }));
    for (const name of ['Role', 'Can be granted on', 'Actions', 'Description']) expect(table.getByRole('button', { name })).toBeTruthy();
  });

  it.each([
    ['its label', 'agent gateway', 'Agent gateway'],
    ['its key', 'model_credential', 'Model credential resealer'],
    ['its description', 'zebra', 'MCP user'],
  ])('finds a role by %s', async (_what, text, label) => {
    const user = userEvent.setup();
    await mount();
    await user.type(screen.getByRole('searchbox', { name: 'Filter roles' }), text);
    expect(names()).toEqual([label]);
  });

  it('finds a role by its label and its key together', async () => {
    const user = userEvent.setup();
    await mount();
    await user.type(screen.getByRole('searchbox', { name: 'Filter roles' }), 'gateway agent_gateway');
    expect(names()).toEqual(['Agent gateway']);
    expect(screen.getByText(`1 of ${String(POLICIES.length)} match`)).toBeTruthy();
  });

  it('says when no role matches the filter', async () => {
    const user = userEvent.setup();
    await mount();
    await user.type(screen.getByRole('searchbox', { name: 'Filter roles' }), 'no-such-role');
    expect(screen.getByRole('heading', { name: 'Nothing matches this filter.' })).toBeTruthy();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('puts an empty description last in both directions', async () => {
    const user = userEvent.setup();
    await mount(POLICIES.map((policy) => (policy.policyId === 'mcp_user' ? { ...policy, description: '' } : policy)));
    await user.click(screen.getByRole('button', { name: 'Description' }));
    expect(lastRole()).toBe('MCP user');
    await user.click(screen.getByRole('button', { name: 'Description' }));
    expect(lastRole()).toBe('MCP user');
  });

  it('can group by the place of the grant', async () => {
    await mount();
    const options = within(screen.getByRole('combobox', { name: 'Group by' })).getAllByRole('option');
    expect(options.map((option) => option.textContent)).toEqual(['No grouping', 'Can be granted on']);
  });

  it('gives a cut list no control', async () => {
    cut(POLICIES);
    render(
      <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
        {await RolesPage()}
      </Providers>,
    );
    expect(within(screen.getByRole('table', { name: 'System roles' })).getAllByRole('row')).toHaveLength(POLICIES.length + 1);
    expect(controls()).toEqual([]);
    expect(screen.getByText('IAM has more than 1000 policies. A role can be missing here.')).toBeTruthy();
  });

  it('passes only the fields of the view type', async () => {
    await mount();
    expect(Object.keys(tableProps().rows[0] ?? {}).sort()).toEqual(['actionsRank', 'actionsText', 'description', 'key', 'label', 'scope']);
    expect(screen.getByRole('table', { name: 'System roles' })).toBeTruthy();
  });

  it('sends no policy text to the browser', async () => {
    await mount();
    // `JSON.stringify` leaves out the functions of the definition.
    expect(JSON.stringify(tableProps())).not.toContain('permit(');
  });
});
