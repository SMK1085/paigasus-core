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
    expect(card.getAllByRole('row')).toHaveLength(3);
    // next/link adds the base path /iam only in a Next build. The e2e row R27 reads the full path.
    expect(card.getByRole('link', { name: 'Org admin' }).getAttribute('href')).toBe('/roles/org_admin');
    expect(mocks.listPolicies).toHaveBeenCalledTimes(1);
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
