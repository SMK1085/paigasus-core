// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The roles pages (SMA-1117). The page's own accessors are mocked at the lib/console boundary, as in
// list-pages.test.tsx.
import type { ReactElement } from 'react';
import { renderToReadableStream } from 'react-dom/server';
import { within } from '@testing-library/react';
import { Code, ConnectError } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { expectNoAxeViolations } from '../support/axe';

const mocks = vi.hoisted(() => ({
  state: { current: null as ServiceState | null },
  listPolicies: vi.fn(),
  listRoleGrants: vi.fn(),
  batchGetUsers: vi.fn(),
}));

vi.mock('server-only', () => ({}));
vi.mock('../../lib/console', () => ({
  iamClients: () =>
    Promise.resolve({
      authz: { listPolicies: mocks.listPolicies, listRoleGrants: mocks.listRoleGrants },
      users: { batchGetUsers: mocks.batchGetUsers },
    }),
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: () => ({ getServiceState: () => Promise.resolve(mocks.state.current) }),
}));

const { default: RolesPage } = await import('../../app/(console)/roles/page');
const { default: RolePage } = await import('../../app/(console)/roles/[role]/page');
const { Providers } = await import('../../app/providers');

const CAPABILITIES = ['iam.authz.cedar'];
const AVAILABLE: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: CAPABILITIES }, capabilities: CAPABILITIES };
const DEGRADED: ServiceState = { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };

const actionList = (names: readonly string[]): string => `permit(principal == ?principal, action in [${names.map((name) => `Pgs::Iam::Action::"${name}"`).join(', ')}], resource in ?resource);`;
const ALL_SOURCE = 'permit(principal == ?principal, action, resource in ?resource);';
const template = (policyId: string, source: string, description = `About ${policyId}`) => ({ policyId, kind: 'template', source, description, system: true });
const POLICIES = [
  template('platform_admin', ALL_SOURCE),
  template('org_admin', actionList(['GetOrganization', 'RenameOrganization']), 'Manage an organization.'),
  template('agent_gateway', 'permit(principal, action, resource);', 'Read agent routes.'),
  template('zz_new', actionList(['GetTeam']), 'A new role.'),
  { policyId: 'forbid-archived-writes', kind: 'static', source: 'forbid(principal, action, resource);', description: 'Archived', system: true },
];

/** SectionError and PageError are async components, which renderToStaticMarkup cannot wait for. */
async function mountStreamed(element: Promise<ReactElement>) {
  const stream = await renderToReadableStream(
    <Providers zone="iam" zones={{ iam: '/iam' }} session={null}>
      {await element}
    </Providers>,
  );
  await stream.allReady;
  document.body.innerHTML = await new Response(stream).text();
  return within(document.body);
}

function headings(): string[] {
  return [...document.body.querySelectorAll('h1')].map((heading) => heading.textContent);
}

beforeEach(() => {
  mocks.state.current = AVAILABLE;
  mocks.listPolicies.mockReset();
  mocks.listPolicies.mockResolvedValue({ policies: POLICIES });
  mocks.listRoleGrants.mockReset();
  mocks.listRoleGrants.mockResolvedValue({ grants: [] });
  mocks.batchGetUsers.mockReset();
  mocks.batchGetUsers.mockResolvedValue({ users: [] });
});

describe('/roles', () => {
  it('shows the card, the text and one row for each role', async () => {
    const view = await mountStreamed(RolesPage());
    expect(headings()).toEqual(['Roles']);
    const card = within(view.getByRole('region', { name: 'System roles' }));
    expect(card.getByText('Paigasus defines these roles. You cannot change them.')).toBeTruthy();
    expect(card.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Role', 'Can be granted on', 'Actions', 'Description']);
    expect(card.getAllByRole('row')).toHaveLength(5);
    // next/link adds the base path /iam only in a Next build. The e2e row R27 reads the full path.
    expect(card.getByRole('link', { name: 'Org admin' }).getAttribute('href')).toBe('/roles/org_admin');
    expect(mocks.listPolicies).toHaveBeenCalledTimes(1);
  });

  it('has no axe violation', async () => {
    await mountStreamed(RolesPage());
    await expectNoAxeViolations();
  });

  it('shows "No roles" for a list with no role', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [] });
    const view = await mountStreamed(RolesPage());
    expect(view.getByRole('heading', { level: 3, name: 'No roles' })).toBeTruthy();
    expect(view.queryByRole('table')).toBeNull();
  });

  it('says that the list is cut when IAM has more policies than the console reads', async () => {
    mocks.listPolicies.mockImplementation(({ limit }: { limit: number }) =>
      Promise.resolve({ policies: Array.from({ length: limit }, (_, i) => ({ policyId: `p${String(i)}`, kind: 'static', source: 'x', description: '', system: false })) }),
    );
    const view = await mountStreamed(RolesPage());
    expect(view.getByText('IAM has more than 1000 policies. A role can be missing here.')).toBeTruthy();
  });

  it('does not say "No roles" when the list is cut before each role', async () => {
    cutPolicies();
    const view = await mountStreamed(RolesPage());
    expect(view.getByText('IAM has more than 1000 policies. A role can be missing here.')).toBeTruthy();
    expect(view.queryByRole('heading', { name: 'No roles' })).toBeNull();
  });

  it('is a 404 without the capability and makes no IAM call', async () => {
    mocks.state.current = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities: ['iam.audit'] }, capabilities: ['iam.audit'] };
    await expect(RolesPage()).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('shows the degraded view and makes no IAM call', async () => {
    mocks.state.current = DEGRADED;
    const view = await mountStreamed(RolesPage());
    expect(headings()).toEqual(['Roles']);
    expect(view.getByTestId('roles-degraded')).toBeTruthy();
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('gives the 403 of IAM to PageError', async () => {
    mocks.listPolicies.mockRejectedValue(new ConnectError('nope', Code.PermissionDenied));
    await expect(mountStreamed(RolesPage())).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });
});

/** IAM with more policies than the console reads: each page is full, and `first` is in the first page. */
function cutPolicies(first: readonly ReturnType<typeof template>[] = []): void {
  mocks.listPolicies.mockImplementation(({ limit, offset }: { limit: number; offset: bigint }) => {
    const custom = Array.from({ length: limit }, (_, i) => ({ policyId: `custom-${String(offset)}-${String(i)}`, kind: 'static', source: 'x', description: '', system: false }));
    return Promise.resolve({ policies: offset === 0n ? [...first, ...custom.slice(first.length)] : custom });
  });
}

const USER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f1';
const ACCOUNT = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000f2';
const grant = (id: string, principalPrn: string) => ({ id, principalPrn, roleKey: 'platform_admin', scopePrn: 'root' });

const role = (key: string): Promise<ReactElement> => RolePage({ params: Promise.resolve({ role: key }) });
const region = (view: Awaited<ReturnType<typeof mountStreamed>>, name: string) => within(view.getByRole('region', { name }));

describe('/roles/[role]', () => {
  it('shows a role that is not Root only, with its actions and the way to its holders', async () => {
    const view = await mountStreamed(role('org_admin'));
    expect(headings()).toEqual(['Org admin']);
    expect(document.body.querySelector('[data-slot="page-header-badge"] code')?.textContent).toBe('org_admin');
    const details = region(view, 'Details');
    expect(details.getByText('Manage an organization.')).toBeTruthy();
    expect(details.getByText('Organization')).toBeTruthy();
    const actions = region(view, 'Actions (2)');
    expect(actions.getAllByRole('listitem').map((item) => item.textContent)).toEqual(['GetOrganization', 'RenameOrganization']);
    expect(actions.getByRole('link', { name: 'Policies' }).closest('p')?.textContent).toBe('A custom policy can permit or forbid more. See Policies.');
    expect(actions.getByRole('link', { name: 'Policies' }).getAttribute('href')).toBe('/policies');
    const holders = region(view, 'Who has this role');
    expect(holders.getByText('Open the Members page of an organization, a team or a project and filter by this role.')).toBeTruthy();
    expect(holders.getByRole('link', { name: 'Organizations' }).getAttribute('href')).toBe('/orgs');
    expect(mocks.listRoleGrants).not.toHaveBeenCalled();
  });

  it('says where a role at one agent shows', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [template('agent_user', actionList(['InvokeAgent']))] });
    const view = await mountStreamed(role('agent_user'));
    expect(region(view, 'Details').getByText('Organization, agent')).toBeTruthy();
    const holders = region(view, 'Who has this role');
    expect(holders.getByText('Open the Members page of an organization and filter by this role.')).toBeTruthy();
    expect(holders.getByText(/^The Members page does not show a role at one agent\./)).toBeTruthy();
    expect(mocks.listRoleGrants).not.toHaveBeenCalled();
  });

  it('shows "All actions" and the table of the holders of platform_admin', async () => {
    mocks.listRoleGrants.mockResolvedValue({ grants: [grant('g0', USER), grant('g1', ACCOUNT)] });
    mocks.batchGetUsers.mockResolvedValue({ users: [{ prn: USER, email: 'ada@example.com', displayName: 'Ada', status: 'active' }] });
    const view = await mountStreamed(role('platform_admin'));
    expect(region(view, 'Actions').getByText('All actions')).toBeTruthy();
    const holders = region(view, 'Who has this role');
    expect(holders.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Name', 'Email', 'Principal']);
    expect(
      holders
        .getAllByRole('row')
        .slice(1)
        .map((row) => [...row.querySelectorAll('td')].map((cell) => cell.textContent)),
    ).toEqual([
      ['Ada', 'ada@example.com', USER],
      ['Service account', '—', ACCOUNT],
    ]);
    expect(holders.queryByText('The list shows the first 50 holders.')).toBeNull();
    expect(mocks.listPolicies).toHaveBeenCalledTimes(1);
    expect(mocks.listRoleGrants).toHaveBeenCalledTimes(1);
    expect(mocks.batchGetUsers).toHaveBeenCalledTimes(1);
  });

  it('has no axe violation with the holders table', async () => {
    mocks.listRoleGrants.mockResolvedValue({ grants: [grant('g0', USER)] });
    await mountStreamed(role('platform_admin'));
    await expectNoAxeViolations();
  });

  it('says when nobody has a Root role', async () => {
    const view = await mountStreamed(role('platform_admin'));
    expect(region(view, 'Who has this role').getByRole('heading', { level: 3, name: 'Nobody has this role' })).toBeTruthy();
  });

  it('says that the list of holders is cut at 50', async () => {
    mocks.listRoleGrants.mockResolvedValue({ grants: Array.from({ length: 50 }, (_, i) => grant(`g${String(i)}`, ACCOUNT)) });
    const view = await mountStreamed(role('platform_admin'));
    expect(region(view, 'Who has this role').getByText('The list shows the first 50 holders.')).toBeTruthy();
  });

  it('keeps the page when the holders read fails', async () => {
    mocks.listRoleGrants.mockRejectedValue(new ConnectError('nope', Code.Unavailable));
    const view = await mountStreamed(role('platform_admin'));
    expect(headings()).toEqual(['Platform admin']);
    const holders = region(view, 'Who has this role');
    expect(holders.getByRole('heading', { level: 3 })).toBeTruthy();
    expect(holders.queryByRole('table')).toBeNull();
    expect(view.getByRole('region', { name: 'Details' })).toBeTruthy();
    expect(view.getByRole('region', { name: 'Actions' })).toBeTruthy();
  });

  it('shows the Cedar text of a template that it cannot read', async () => {
    const view = await mountStreamed(role('agent_gateway'));
    const actions = region(view, 'Actions');
    expect(actions.getByText('The console cannot read the action list.')).toBeTruthy();
    const text = actions.getByRole('region', { name: 'Policy text' });
    expect(text.tagName).toBe('PRE');
    expect(text.getAttribute('tabindex')).toBe('0');
    expect(text.getAttribute('dir')).toBe('ltr');
    expect(text.textContent).toBe('permit(principal, action, resource);');
  });

  it('does not read the holders of a role with an unknown scope', async () => {
    const view = await mountStreamed(role('zz_new'));
    expect(headings()).toEqual(['zz_new']);
    expect(region(view, 'Who has this role').getByText('The console does not know where this role can be granted.')).toBeTruthy();
    expect(mocks.listRoleGrants).not.toHaveBeenCalled();
  });

  it('shows a known role whose template is not in a cut list, with no action list', async () => {
    cutPolicies();
    const view = await mountStreamed(role('tool_policy_reader'));
    expect(headings()).toEqual(['Tool policy reader']);
    const details = region(view, 'Details');
    expect(details.getByText('Platform')).toBeTruthy();
    expect(details.queryByText('Description')).toBeNull();
    const actions = region(view, 'Actions');
    expect(actions.getByText('IAM has more than 1000 policies. The console cannot show the actions of this role.')).toBeTruthy();
    expect(actions.queryByRole('list')).toBeNull();
    expect(region(view, 'Who has this role').getByRole('heading', { level: 3, name: 'Nobody has this role' })).toBeTruthy();
    expect(mocks.listRoleGrants).toHaveBeenCalledTimes(1);
    await expectNoAxeViolations();
  });

  it('shows the actions of a known role that is in a cut list', async () => {
    cutPolicies([template('org_admin', actionList(['GetOrganization']), 'Manage an organization.')]);
    const view = await mountStreamed(role('org_admin'));
    expect(region(view, 'Actions (1)').getByText('GetOrganization')).toBeTruthy();
  });

  it('is a 404 for a name that is not a known role, also when the list is cut', async () => {
    cutPolicies();
    await expect(role('nobody')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it('is a 404 for a known role that a complete list does not have', async () => {
    await expect(role('tool_policy_reader')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it.each(['nobody', 'Org%20Admin', 'forbid-archived-writes'])('is a 404 for /roles/%s', async (key) => {
    await expect(role(key)).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it.each(['Org%20Admin', 'forbid-archived-writes'])('makes no IAM call for the segment %s', async (key) => {
    await expect(role(key)).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('is a 404 without the capability and makes no IAM call', async () => {
    mocks.state.current = { state: 'absent', service: 'iam' };
    await expect(role('org_admin')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('shows the degraded view and makes no IAM call', async () => {
    mocks.state.current = DEGRADED;
    const view = await mountStreamed(role('org_admin'));
    expect(headings()).toEqual(['Org admin']);
    expect(view.getByTestId('role-degraded')).toBeTruthy();
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('gives the 403 of IAM to PageError', async () => {
    mocks.listPolicies.mockRejectedValue(new ConnectError('nope', Code.PermissionDenied));
    await expect(mountStreamed(role('org_admin'))).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });
});
