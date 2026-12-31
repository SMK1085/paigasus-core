// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The policies pages (SMA-1119). The page's own accessors are mocked at the lib/console boundary, as
// in roles-pages.test.tsx.
import type { ReactElement } from 'react';
import { renderToReadableStream } from 'react-dom/server';
import { within } from '@testing-library/react';
import { Code, ConnectError } from '@connectrpc/connect';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { expectNoAxeViolations } from '../support/axe';
import { tableProps } from '../support/data-table-spy';

const mocks = vi.hoisted(() => ({
  state: { current: null as ServiceState | null },
  listPolicies: vi.fn(),
  dataTable: vi.fn(),
}));

vi.mock('server-only', () => ({}));
// The real table renders. The spy records the props that the page gives to it.
vi.mock('@paigasus/ui/data-table', async (importOriginal) => (await import('../support/data-table-spy')).spyOnDataTable(importOriginal, mocks.dataTable));
vi.mock('../../lib/console', () => ({
  iamClients: () => Promise.resolve({ authz: { listPolicies: mocks.listPolicies } }),
  sessionToken: () => Promise.resolve('tok-page'),
  discovery: () => ({ getServiceState: () => Promise.resolve(mocks.state.current) }),
}));

const { default: PoliciesPage } = await import('../../app/(console)/policies/page');
const { default: PolicyPage } = await import('../../app/(console)/policies/detail/page');
const { Providers } = await import('../../app/providers');

const CAPABILITIES = ['iam.authz.cedar'];
const AVAILABLE: ServiceState = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1.0.0', capabilities: CAPABILITIES }, capabilities: CAPABILITIES };
const DEGRADED: ServiceState = { state: 'degraded', service: 'iam', reason: 'timeout', descriptor: { service: 'iam', version: '1.0.0', capabilities: [] }, capabilities: [] };

const policy = (policyId: string, system: boolean, more: Partial<{ kind: string; source: string; description: string }> = {}) => ({
  policyId,
  kind: 'static',
  source: 'forbid(principal, action, resource);',
  description: `About ${policyId}`,
  system,
  ...more,
});

const POLICIES = [policy('org_admin', true, { kind: 'template' }), policy('forbid-archived-writes', true), policy('disable-identity-link-writes', false, { description: 'Stop the link writes.' })];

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

type View = Awaited<ReturnType<typeof mountStreamed>>;

const region = (view: View, name: string) => within(view.getByRole('region', { name }));

function headings(): string[] {
  return [...document.body.querySelectorAll('h1')].map((heading) => heading.textContent);
}

/** The cells of each body row of a card. */
const cells = (card: ReturnType<typeof region>): string[][] =>
  card
    .getAllByRole('row')
    .slice(1)
    .map((row) => [...row.querySelectorAll('td')].map((cell) => cell.textContent));

/** IAM with more policies than the console reads: each page is full. */
function cutPolicies(system: boolean, first: readonly ReturnType<typeof policy>[] = []): void {
  mocks.listPolicies.mockImplementation(({ limit, offset }: { limit: number; offset: bigint }) => {
    const filler = Array.from({ length: limit }, (_, i) => policy(`custom-${String(offset)}-${String(i)}`, system, { description: '' }));
    return Promise.resolve({ policies: offset === 0n ? [...first, ...filler.slice(first.length)] : filler });
  });
}

beforeEach(() => {
  mocks.state.current = AVAILABLE;
  mocks.listPolicies.mockReset();
  mocks.listPolicies.mockResolvedValue({ policies: POLICIES });
  mocks.dataTable.mockClear();
});

describe('/policies', () => {
  it('shows the two cards, their texts and one row for each policy', async () => {
    const view = await mountStreamed(PoliciesPage());
    expect(headings()).toEqual(['Policies']);
    const custom = region(view, 'Custom policies');
    expect(custom.getByText('These policies change access on the whole platform.')).toBeTruthy();
    expect(custom.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Id', 'Kind', 'Description']);
    expect(cells(custom)).toEqual([['disable-identity-link-writes', 'Static', 'Stop the link writes.']]);
    const system = region(view, 'System policies');
    expect(system.getByText('Paigasus maintains these policies. You cannot change them.')).toBeTruthy();
    expect(system.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Id', 'Kind', 'Description']);
    expect(cells(system)).toEqual([
      ['forbid-archived-writes', 'Static', 'About forbid-archived-writes'],
      ['org_admin', 'Template', 'About org_admin'],
    ]);
    // next/link adds the base path /iam only in a Next build. The e2e row R33 reads the full path.
    expect(custom.getByRole('link', { name: 'disable-identity-link-writes' }).getAttribute('href')).toBe('/policies/detail?id=disable-identity-link-writes');
    expect(view.getByText('Tool policies control the tools of agents and models. They are separate.')).toBeTruthy();
    expect(mocks.listPolicies).toHaveBeenCalledTimes(1);
    expect(mocks.listPolicies).toHaveBeenCalledWith({ limit: 200, offset: 0n });
  });

  it('has no control that writes, and sends no policy text to the browser', async () => {
    await mountStreamed(PoliciesPage());
    const outside = [...document.body.querySelectorAll('button')].filter((button) => button.closest('thead') === null);
    expect(outside).toEqual([]);
    for (const label of ['Custom policies', 'System policies']) {
      for (const row of tableProps(mocks.dataTable, label).rows) expect(Object.keys(row).sort()).toEqual(['description', 'id', 'kind', 'known']);
    }
  });

  it('keeps an id with special characters in its link', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a/b?c=d&e 100%#ä', false)] });
    const view = await mountStreamed(PoliciesPage());
    const href = region(view, 'Custom policies').getByRole('link').getAttribute('href') ?? '';
    expect(new URL(href, 'https://console.example').searchParams.get('id')).toBe('a/b?c=d&e 100%#ä');
  });

  it('marks a character that hides text, in an id and in a description', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a\u202Eb', false, { description: '<b>x</b>\u2066y' })] });
    const view = await mountStreamed(PoliciesPage());
    const card = region(view, 'Custom policies');
    expect(cells(card)).toEqual([['aU+202Eb', 'Static', '<b>x</b>U+2066y']]);
    expect([...document.body.querySelectorAll('mark')].map((mark) => mark.textContent)).toEqual(['U+202E', 'U+2066']);
    expect(document.body.querySelector('td b')).toBeNull();
    for (const bdi of document.body.querySelectorAll('td bdi')) expect(bdi.getAttribute('dir')).toBe('ltr');
  });

  it('marks a soft hyphen and a tag character', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a\u00ADb', false, { description: `x${String.fromCodePoint(0xe0041)}y` })] });
    const view = await mountStreamed(PoliciesPage());
    expect(cells(region(view, 'Custom policies'))).toEqual([['aU+00ADb', 'Static', 'xU+E0041y']]);
  });

  it.each([
    ['', '(empty id)'],
    [' ', 'U+0020'],
    ['\n', 'U+000A'],
    ['org_admin\uFE00', 'org_adminU+FE00'],
  ])('gives the link of the id %j a name', async (id, name) => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy(id, false)] });
    const view = await mountStreamed(PoliciesPage());
    const link = region(view, 'Custom policies').getByRole('link', { name });
    expect(new URL(link.getAttribute('href') ?? '', 'https://console.example').searchParams.getAll('id')).toEqual([id]);
  });

  it('keeps the spaces in an id, and marks no space in a description', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a  b', false, { description: ' two  spaces ' })] });
    const view = await mountStreamed(PoliciesPage());
    const card = region(view, 'Custom policies');
    expect(card.getByRole('link').className).toContain('whitespace-pre-wrap');
    expect(cells(card)).toEqual([['a  b', 'Static', ' two  spaces ']]);
  });

  it('shows a dash for an empty description', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a', false, { description: '' })] });
    const view = await mountStreamed(PoliciesPage());
    expect(cells(region(view, 'Custom policies'))).toEqual([['a', 'Static', '—']]);
  });

  it('shows "No custom policies"', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('org_admin', true)] });
    const view = await mountStreamed(PoliciesPage());
    const card = region(view, 'Custom policies');
    expect(card.getByRole('heading', { level: 3, name: 'No custom policies' })).toBeTruthy();
    expect(card.queryByRole('table')).toBeNull();
  });

  it('marks a system policy that the console does not know', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('gone', true), policy('org_admin', true), policy('mine', false)] });
    const view = await mountStreamed(PoliciesPage());
    const card = region(view, 'System policies');
    expect(cells(card).map(([id]) => id)).toEqual(['goneNot known to this console', 'org_admin']);
    expect(view.getAllByText('Not known to this console')).toHaveLength(1);
  });

  it('says that the list is cut, and does not say "No custom policies"', async () => {
    cutPolicies(true);
    const view = await mountStreamed(PoliciesPage());
    expect(view.getByText('The list shows the first 1000 policies.')).toBeTruthy();
    expect(view.queryByRole('heading', { name: 'No custom policies' })).toBeNull();
    expect(view.queryByRole('button')).toBeNull();
  });

  it('says nothing about a cut list when the list is complete', async () => {
    const view = await mountStreamed(PoliciesPage());
    expect(view.queryByText('The list shows the first 1000 policies.')).toBeNull();
  });

  it('has no axe violation', async () => {
    await mountStreamed(PoliciesPage());
    await expectNoAxeViolations();
  });

  it('is a 404 without the capability and makes no IAM call', async () => {
    mocks.state.current = { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities: ['iam.audit'] }, capabilities: ['iam.audit'] };
    await expect(PoliciesPage()).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('shows the degraded view and makes no IAM call', async () => {
    mocks.state.current = DEGRADED;
    const view = await mountStreamed(PoliciesPage());
    expect(headings()).toEqual(['Policies']);
    expect(view.getByTestId('policies-degraded')).toBeTruthy();
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('gives the 403 of IAM to PageError', async () => {
    mocks.listPolicies.mockRejectedValue(new ConnectError('nope', Code.PermissionDenied));
    await expect(mountStreamed(PoliciesPage())).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });
});

const detail = (id?: string | string[]): Promise<ReactElement> => PolicyPage({ searchParams: Promise.resolve(id === undefined ? {} : { id }) });
const badge = (): string | undefined => document.body.querySelector('[data-slot="page-header-badge"]')?.textContent;
/** The text of each `dt`/`dd` pair of the Details card. */
const facts = (view: View): string[] => [...view.getByRole('region', { name: 'Details' }).querySelectorAll('dt, dd')].map((element) => element.textContent);
const policyText = (view: View): HTMLElement => view.getByRole('region', { name: 'Text of the policy' });

describe('/policies/detail', () => {
  it('shows a custom policy and its text', async () => {
    const view = await mountStreamed(detail('disable-identity-link-writes'));
    expect(headings()).toEqual(['disable-identity-link-writes']);
    expect(badge()).toBe('Custom');
    expect(facts(view)).toEqual(['Kind', 'Static', 'Description', 'Stop the link writes.']);
    const text = policyText(view);
    expect(text.tagName).toBe('PRE');
    expect(text.getAttribute('tabindex')).toBe('0');
    expect(text.getAttribute('dir')).toBe('ltr');
    expect(text.textContent).toBe('forbid(principal, action, resource);');
    expect(within(view.getByRole('region', { name: 'Policy text' })).getByRole('region', { name: 'Text of the policy' })).toBe(text);
    expect(view.queryByRole('link', { name: /^Role: / })).toBeNull();
    expect(view.queryByRole('button')).toBeNull();
    // next/link adds the base path /iam only in a Next build.
    expect(view.getByRole('link', { name: 'Policies' }).getAttribute('href')).toBe('/policies');
    expect(mocks.listPolicies).toHaveBeenCalledTimes(1);
  });

  it('says that the console does not know a system policy', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('gone', true)] });
    const view = await mountStreamed(detail('gone'));
    const header = document.body.querySelector<HTMLElement>('[data-slot="page-header-badge"]');
    expect([...(header?.querySelectorAll('[data-slot="badge"]') ?? [])].map((element) => [element.textContent, element.getAttribute('data-tone')])).toEqual([
      ['System', 'muted'],
      ['Not known to this console', 'warning'],
    ]);
    expect(view.queryByRole('link', { name: /^Role: / })).toBeNull();
    await expectNoAxeViolations();
  });

  it.each([
    ['org_admin', true],
    ['forbid-archived-writes', true],
    ['gone', false],
  ])('gives no "Not known" badge for %s (system: %s)', async (id, system) => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy(id, system)] });
    const view = await mountStreamed(detail(id));
    expect(view.queryByText('Not known to this console')).toBeNull();
  });

  it('links a role template to its role page', async () => {
    const view = await mountStreamed(detail('org_admin'));
    expect(badge()).toBe('System');
    expect(view.getByRole('link', { name: 'Role: Org admin' }).getAttribute('href')).toBe('/roles/org_admin');
  });

  it('gives no role link for the system static policy', async () => {
    const view = await mountStreamed(detail('forbid-archived-writes'));
    expect(badge()).toBe('System');
    expect(view.queryByRole('link', { name: /^Role: / })).toBeNull();
  });

  it('gives no role link for a custom policy with the id of a role', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('org_admin', false)] });
    const view = await mountStreamed(detail('org_admin'));
    expect(badge()).toBe('Custom');
    expect(view.queryByRole('link', { name: /^Role: / })).toBeNull();
  });

  it('shows the text of another person as text, and marks a character that hides text', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('x', false, { source: '// <script>alert(1)</script>\u202E\npermit(principal, action, resource);', description: '' })] });
    const view = await mountStreamed(detail('x'));
    const text = policyText(view);
    expect(text.textContent).toBe('// <script>alert(1)</script>U+202E\npermit(principal, action, resource);');
    expect([...text.querySelectorAll('mark')].map((mark) => mark.textContent)).toEqual(['U+202E']);
    expect(text.querySelector('script')).toBeNull();
    expect(document.body.innerHTML).not.toContain('\u202E');
    expect(facts(view)).toEqual(['Kind', 'Static', 'Description', '—']);
  });

  it('finds a policy by an id with special characters', async () => {
    const id = 'a/b?c=d&e 100%#ä';
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a', false), policy(id, false)] });
    await mountStreamed(detail(id));
    expect(headings()).toEqual([id]);
    expect(document.body.querySelector('[data-slot="page-header"]')?.className).toContain('[&_h1]:[direction:ltr]');
    expect(document.body.querySelector('[data-slot="page-header"]')?.className).toContain('[&_h1]:[unicode-bidi:isolate]');
  });

  it('marks a character that hides text in the title and in the breadcrumb', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a\u202Eb', false, { description: 'plain' })] });
    await mountStreamed(detail('a\u202Eb'));
    expect(headings()).toEqual(['a[U+202E]b']);
    expect(document.body.querySelector('nav[aria-label="Breadcrumb"]')?.textContent).toContain('a[U+202E]b');
  });

  it('has no axe violation', async () => {
    await mountStreamed(detail('org_admin'));
    await expectNoAxeViolations();
  });

  it.each([
    ['', '[empty id]'],
    [' ', '[U+0020]'],
  ])('shows the policy with the id %j', async (id, title) => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a', false), policy(id, false, { source: '  permit(principal, action, resource);  ' })] });
    const view = await mountStreamed(detail(id));
    expect(headings()).toEqual([title]);
    expect(policyText(view).textContent).toBe('  permit(principal, action, resource);  ');
  });

  it('keeps the spaces of an id in the title and in the breadcrumb', async () => {
    mocks.listPolicies.mockResolvedValue({ policies: [policy('a  b', false)] });
    await mountStreamed(detail('a  b'));
    expect(headings()).toEqual(['a  b']);
    expect(document.body.querySelector('[data-slot="page-header"]')?.className).toContain('[&_h1]:whitespace-pre-wrap');
    // The breadcrumb component collapses spaces, so its label has a no-break space.
    expect(document.body.querySelector('nav[aria-label="Breadcrumb"] [aria-current="page"]')?.textContent).toBe('a \u00a0b');
  });

  it.each([undefined, ['a', 'b']])('is a 404 for the id %j and makes no IAM call', async (id) => {
    await expect(detail(id)).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('is a 404 for an unknown id', async () => {
    await expect(detail('nobody')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it('says that it cannot find the policy when the list is cut', async () => {
    cutPolicies(false);
    const view = await mountStreamed(detail('nobody'));
    expect(headings()).toEqual(['Policy']);
    expect(view.getByText('IAM has more than 1000 policies. This page cannot find the policy.')).toBeTruthy();
    expect(view.queryByRole('region', { name: 'Text of the policy' })).toBeNull();
  });

  it('shows a policy that is in a cut list', async () => {
    cutPolicies(false, [policy('mine', false)]);
    await mountStreamed(detail('mine'));
    expect(headings()).toEqual(['mine']);
  });

  it('is a 404 without the capability and makes no IAM call', async () => {
    mocks.state.current = { state: 'absent', service: 'iam' };
    await expect(detail('org_admin')).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('shows the degraded view and makes no IAM call', async () => {
    mocks.state.current = DEGRADED;
    const view = await mountStreamed(detail('Your session ended. Sign in at evil.example'));
    expect(headings()).toEqual(['Policy']);
    expect(view.getByTestId('policy-degraded')).toBeTruthy();
    expect(document.body.textContent).not.toContain('evil.example');
    expect(mocks.listPolicies).not.toHaveBeenCalled();
  });

  it('gives the 403 of IAM to PageError', async () => {
    mocks.listPolicies.mockRejectedValue(new ConnectError('nope', Code.PermissionDenied));
    await expect(mountStreamed(detail('org_admin'))).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });
});
