// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The members view (SMA-931 spec § 7.2). A server component, rendered here as a plain function with a fixed
// view. There is no axe case: iam-console has no axe-core and the plan adds no dependency (pre-flight M5).
import { ToastProvider } from '@paigasus/ui';
import type { ReactElement, ReactNode } from 'react';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { editRolesAction, removeMemberAction } from '../../app/(console)/orgs/actions';
import { MembersView } from '../../app/(console)/orgs/_members/members-view';
import type { MemberRowView, MembersPageView } from '../../app/(console)/orgs/_members/load';
import { MEMBERS_COPY } from '../../app/(console)/orgs/_members/roles';
import { readAtFirstShow } from '../support/first-show';

const mocks = vi.hoisted(() => ({ dataTable: vi.fn() }));

vi.mock('server-only', () => ({}));
// The real table renders. The spy records the props that the view gives to it.
vi.mock('@paigasus/ui/data-table', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@paigasus/ui/data-table')>();
  mocks.dataTable.mockImplementation(actual.DataTable);
  return { ...actual, DataTable: mocks.dataTable };
});
vi.mock('next/link', () => ({
  default: ({ href, prefetch, children }: { href: string; prefetch?: boolean; children?: ReactNode }) => (
    <a href={href} data-prefetch={String(prefetch)}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('../../app/(console)/orgs/actions', () => ({
  addMemberAction: vi.fn(),
  cancelInviteAction: vi.fn(),
  editRolesAction: vi.fn(),
  inviteMemberAction: vi.fn(),
  removeMemberAction: vi.fn(),
  renewLinkAction: vi.fn(),
  searchUsersAction: vi.fn(),
  lookupUserAction: vi.fn(),
}));

afterEach(() => {
  cleanup();
});

const NODE = { level: 'team' as const, prn: 'prn:pgs:iam::o:team/t', name: 'Core', path: '/orgs/acme/teams/core/members' };
const NO_ACTIONS = { editRoles: false, adminLocked: false, hostRoleLocked: false, remove: false, removeBlocked: false, ownRow: false };
const ANN: MemberRowView = {
  principalPrn: 'prn:pgs:iam:::principal/a1',
  kind: 'user',
  membershipId: 'm1',
  grants: [
    { id: 'g1', roleKey: 'team_admin' },
    { id: 'g2', roleKey: 'agent_host' },
  ],
  user: { kind: 'found', user: { prn: 'prn:pgs:iam:::principal/a1', email: 'ann@example.com', displayName: 'Ann Lee', status: 'active' } },
  actions: { ...NO_ACTIONS, remove: true },
};

function page(over: Partial<MembersPageView> = {}): MembersPageView {
  return {
    node: NODE,
    rows: [ANN],
    offset: 0,
    nextOffset: null,
    total: 1,
    roleChoices: ['team_admin', 'agent_host'],
    notices: { truncated: false, rolesUnavailable: false, namesUnavailable: false },
    add: { allowed: true, withRole: true, invite: false, orgPicker: false },
    invites: null,
    canSearchAll: false,
    level: 'team',
    query: { q: '', role: { kind: 'all' }, offset: 0 },
    ...over,
  };
}

function mount(view: MembersPageView) {
  return render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>{MembersView({ view })}</ToastProvider>
    </ZoneProvider>,
  );
}

function row(over: Partial<Omit<MemberRowView, 'actions'>> & { actions?: Partial<MemberRowView['actions']> }): MemberRowView {
  return { ...ANN, ...over, actions: { ...NO_ACTIONS, ...over.actions } };
}

describe('MembersView', () => {
  it('shows_name_email_and_role_badges', () => {
    mount(page());
    expect(screen.getByRole('heading', { level: 2, name: 'Members' })).toBeTruthy();
    const cells = within(screen.getByRole('row', { name: /Ann Lee/ })).getAllByRole('cell');
    expect(cells[0]?.textContent).toContain('Ann Lee');
    expect(cells[1]?.textContent).toBe('ann@example.com');
    expect(within(cells[2] as HTMLElement).getByText('Team admin')).toBeTruthy();
    expect(within(cells[2] as HTMLElement).getByText('Agent host')).toBeTruthy();
    expect(screen.getByRole('columnheader', { name: 'Role' })).toBeTruthy();
  });

  it('shows_two_roles_and_the_number_of_the_others', () => {
    mount(
      page({
        rows: [
          row({
            grants: [
              { id: 'g1', roleKey: 'mcp_user' },
              { id: 'g2', roleKey: 'gateway_user' },
              { id: 'g3', roleKey: 'team_admin' },
            ],
          }),
        ],
      }),
    );
    const cell = within(screen.getByRole('row', { name: /Ann Lee/ })).getAllByRole('cell')[2] as HTMLElement;
    expect(within(cell).getByText('Team admin')).toBeTruthy();
    expect(within(cell).getByText('Gateway user')).toBeTruthy();
    expect(within(cell).queryByText('MCP user')).toBeNull();
    expect(within(cell).getByRole('button', { name: '+1 more role: MCP user' }).textContent).toBe('+1');
  });

  it('wires_the_edit_roles_action_into_the_row_menu', async () => {
    vi.mocked(editRolesAction).mockClear().mockResolvedValue({ ok: true });
    const user = userEvent.setup();
    mount(page({ rows: [row({ actions: { editRoles: true } })] }));
    await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
    await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
    await user.click(screen.getByRole('button', { name: 'Save roles' }));
    await waitFor(() => expect(editRolesAction).toHaveBeenCalledTimes(1));
  });

  it('shows_a_status_badge_for_a_disabled_user', () => {
    mount(page({ rows: [row({ user: { kind: 'found', user: { prn: 'p', email: 'd@x.test', displayName: 'Dee', status: 'disabled' } } })] }));
    expect(screen.getByText('Disabled')).toBeTruthy();
  });

  it('shows_service_account_unknown_user_and_no_role', () => {
    mount(
      page({
        rows: [
          row({ principalPrn: 'prn:sa/1', kind: 'service-account', user: null, grants: [] }),
          row({ principalPrn: 'prn:pgs:iam:::principal/zz', user: { kind: 'unknown' }, grants: [] }),
          row({ principalPrn: 'prn:pgs:iam:::principal/uu', user: { kind: 'unavailable' }, grants: [] }),
        ],
        total: 3,
      }),
    );
    expect(screen.getByText(MEMBERS_COPY.serviceAccount)).toBeTruthy();
    expect(screen.getByText(MEMBERS_COPY.unknownUser)).toBeTruthy();
    const badges = screen.getAllByText(/No role/).filter((node) => node.getAttribute('data-slot') === 'badge');
    expect(badges).toHaveLength(3);
    expect(badges[0]?.getAttribute('data-tone')).toBe('warning');
    const unavailable = screen.getByRole('row', { name: /principal\/uu/ });
    expect(within(unavailable).getAllByRole('cell')[1]?.textContent).toBe('');
  });

  it('hides_the_role_column_and_filter_when_roles_are_unknown', () => {
    mount(page({ notices: { truncated: false, rolesUnavailable: true, namesUnavailable: false } }));
    expect(screen.queryByRole('columnheader', { name: 'Role' })).toBeNull();
    expect(screen.queryByLabelText('Role')).toBeNull();
    expect(screen.getByLabelText('Search members')).toBeTruthy();
  });

  it('has_a_search_form_with_the_role_filter', () => {
    mount(page({ query: { q: 'ann', role: { kind: 'role', roleKey: 'team_admin' }, offset: 0 } }));
    const form = screen.getByRole('search');
    expect(within(form).getByLabelText<HTMLInputElement>('Search members').value).toBe('ann');
    expect(within(form).getByLabelText<HTMLInputElement>('Search members').placeholder).toBe('Search by name or email');
    const select = within(form).getByLabelText<HTMLSelectElement>('Role');
    expect(select.value).toBe('team_admin');
    expect([...select.options].map((option) => option.text)).toEqual(['All', 'Team admin', 'Agent host', 'No role']);
  });

  it('shows_each_notice', () => {
    mount(page({ notices: { truncated: true, rolesUnavailable: true, namesUnavailable: true } }));
    const notices = screen.getAllByRole('status').map((node) => node.textContent);
    expect(notices).toContain(MEMBERS_COPY.truncated);
    expect(notices).toContain(MEMBERS_COPY.rolesUnavailable);
    expect(notices).toContain(MEMBERS_COPY.namesUnavailable);
  });

  it('shows_no_members_and_no_member_matches', () => {
    mount(page({ rows: [], total: 0 }));
    expect(screen.getByRole('heading', { level: 3, name: 'No members' })).toBeTruthy();
    cleanup();
    mount(page({ rows: [], total: 4, query: { q: 'zzz', role: { kind: 'all' }, offset: 0 } }));
    expect(screen.getByRole('heading', { level: 3, name: 'No member matches' })).toBeTruthy();
  });

  it('pager_links_keep_q_and_role', () => {
    mount(page({ offset: 50, nextOffset: 100, query: { q: 'ann', role: { kind: 'role', roleKey: 'team_admin' }, offset: 50 } }));
    const pager = screen.getByRole('navigation');
    const hrefs = within(pager)
      .getAllByRole('link')
      .map((link) => link.getAttribute('href'));
    expect(hrefs).toEqual([`${NODE.path}?q=ann&role=team_admin`, `${NODE.path}?q=ann&role=team_admin&offset=100`]);
  });

  it('shows_the_add_dialog_only_when_allowed', () => {
    mount(page());
    expect(screen.getByRole('button', { name: 'Add a member' })).toBeTruthy();
    cleanup();
    mount(page({ add: { allowed: false, withRole: false, invite: false, orgPicker: false } }));
    expect(screen.queryByRole('button', { name: 'Add a member' })).toBeNull();
  });

  it('puts_the_add_button_in_the_card_header', () => {
    mount(page());
    const card = screen.getByRole('region', { name: 'Members' });
    const header = card.querySelector<HTMLElement>('[data-slot="card-header"]') as HTMLElement;
    expect(within(header).getByRole('button', { name: 'Add a member' })).toBeTruthy();
    expect(within(header).queryByRole('search')).toBeNull();
    expect(within(card).getByRole('search')).toBeTruthy();
    expect(card.querySelector('[data-slot="card-footer"]')).toBeNull();
    expect(screen.queryByRole('navigation', { name: 'Member pages' })).toBeNull();
    cleanup();
    mount(page({ nextOffset: 50 }));
    const pager = screen.getByRole('navigation', { name: 'Member pages' });
    expect(within(pager).getByRole('link', { name: 'Next' })).toBeTruthy();
    expect(screen.getByRole('region', { name: 'Members' }).querySelector('[data-slot="card-footer"]')).toBeNull();
    expect(screen.getByRole('table', { name: 'Members' }).compareDocumentPosition(pager) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  // SMA-974 D10: with the capability the page shows the invite dialog in place of the add dialog.
  it('shows_the_invite_dialog_in_place_of_the_add_dialog_when_add_invite_is_true', async () => {
    class ResizeObserverStub {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
    globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;
    const user = userEvent.setup();
    mount(page({ add: { allowed: true, withRole: true, invite: true, orgPicker: false } }));
    expect(screen.queryByRole('button', { name: 'Add a member' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    expect(screen.getByRole('dialog', { name: 'Invite a person' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Make invite' })).toBeTruthy();
  });

  it('keeps_the_add_dialog_when_add_invite_is_false', () => {
    mount(page({ add: { allowed: true, withRole: true, invite: false, orgPicker: false } }));
    expect(screen.getByRole('button', { name: 'Add a member' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Invite' })).toBeNull();
  });

  it('shows_the_row_menu_only_when_the_row_has_an_action', () => {
    mount(page({ rows: [row({ principalPrn: 'prn:x/1', actions: { remove: true } }), row({ principalPrn: 'prn:x/2', actions: {} })], total: 2 }));
    expect(screen.getAllByRole('button', { name: /^Actions for/ })).toHaveLength(1);
  });

  it('says_that_there_are_no_more_rows_after_the_end_of_a_search', () => {
    mount(page({ rows: [], total: 4, offset: 50, query: { q: 'zzz', role: { kind: 'all' }, offset: 50 } }));
    expect(screen.getByText('No more rows.')).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Previous' }).getAttribute('href')).toBe(`${NODE.path}?q=zzz`);
    expect(screen.queryByRole('heading', { name: 'No member matches' })).toBeNull();
  });

  it('passes_the_grants_and_the_membership_id_only_for_a_row_with_a_menu', () => {
    mocks.dataTable.mockClear();
    const withMenu = row({ actions: { remove: true } });
    const plain = row({ principalPrn: 'prn:pgs:iam:::principal/b2', membershipId: 'membership-secret', grants: [{ id: 'grant-secret', roleKey: 'team_member' }] });
    mount(page({ rows: [withMenu, plain], total: 2 }));
    const calls = mocks.dataTable.mock.calls as [{ readonly label?: string; readonly rows: readonly Record<string, unknown>[] }][];
    const rows = calls.find(([props]) => props.label === 'Members')?.[0].rows ?? [];
    expect(rows).toEqual([
      { principalPrn: ANN.principalPrn, name: 'Ann Lee', href: null, statusLabel: null, email: 'ann@example.com', roleKeys: ['team_admin', 'agent_host'], menu: withMenu },
      { principalPrn: plain.principalPrn, name: 'Ann Lee', href: null, statusLabel: null, email: 'ann@example.com', roleKeys: ['team_member'], menu: null },
    ]);
    expect(rows[0]?.['menu']).toBe(withMenu);
    expect(JSON.stringify(rows[1])).not.toMatch(/grant-secret|membership-secret/);
  });
});

describe('MembersView: the Invited section', () => {
  const INVITE = { id: 'inv-1', email: 'new@example.com', roleKey: 'team_member', expiresAt: '2027-01-02T00:00:00.000Z', status: 'pending' as const, linkCreatedAt: null };
  const INVITES = { rows: [INVITE], unavailable: false, truncated: false, canCancel: true, canRenew: true };

  it('shows_no_section_for_an_IAM_without_the_capability', () => {
    mount(page({ invites: null }));
    expect(screen.queryByRole('heading', { name: 'Invited' })).toBeNull();
  });

  it('shows_the_section_above_the_member_table', () => {
    mount(page({ invites: INVITES }));
    const tables = screen.getAllByRole('table');
    expect(tables).toHaveLength(2);
    expect(within(tables[0] as HTMLElement).getByRole('row', { name: /new@example.com/ })).toBeTruthy();
    expect(within(tables[1] as HTMLElement).getByRole('row', { name: /Ann Lee/ })).toBeTruthy();
    expect(screen.getByRole('table', { name: 'Invited' })).toBe(tables[0]);
  });

  it('shows_the_section_beside_an_empty_member_list', () => {
    mount(page({ rows: [], total: 0, invites: INVITES }));
    expect(screen.getByRole('heading', { name: 'Invited' })).toBeTruthy();
    expect(screen.getByText(MEMBERS_COPY.noMembers)).toBeTruthy();
  });
});

// SMA-1001: a save can remove its own row from the page (a role filter, a page boundary, or roles that
// the refresh cannot read). The error of the save must stay readable then.
describe('MembersView, a failed role save', () => {
  const PARTIAL: PaigasusError = {
    presentation: 'conflict',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'Only admin of this team.',
    correlationId: 'corr-p',
    requestId: null,
    retryable: false,
    metadata: { consoleRule: 'last-admin', consolePartial: 'yes' },
    transport: { kind: 'http', status: 409 },
  };
  const ROLES = { editRoles: true, remove: true };
  const ann = row({ actions: ROLES, grants: [{ id: 'g1', roleKey: 'team_admin' }] });
  const bob = row({
    principalPrn: 'prn:pgs:iam:::principal/b2',
    membershipId: 'm2',
    grants: [{ id: 'g3', roleKey: 'mcp_user' }],
    user: { kind: 'found', user: { prn: 'prn:pgs:iam:::principal/b2', email: 'bob@example.com', displayName: 'Bob Ray', status: 'active' } },
    actions: ROLES,
  });
  const WITH_ANN = page({ rows: [ann, bob], total: 2 });
  const WITHOUT_ANN = page({ rows: [bob], total: 2 });
  const NO_ROLES = page({
    rows: [row({ grants: [], actions: { editRoles: false, remove: false } })],
    notices: { truncated: false, rolesUnavailable: true, namesUnavailable: false },
  });

  const element = (view: MembersPageView) => (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>{MembersView({ view })}</ToastProvider>
    </ZoneProvider>
  );
  const failed = (): Promise<ActionState> => Promise.resolve({ ok: false, error: PARTIAL });
  const alerts = (): string[] => screen.queryAllByRole('alert').map((node) => node.textContent ?? '');

  async function saveRolesOf(user: ReturnType<typeof userEvent.setup>, name: string): Promise<void> {
    await user.click(screen.getByRole('button', { name: `Actions for ${name}` }));
    await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
    await user.click(screen.getByRole('button', { name: 'Save roles' }));
  }

  function expectTheErrorOfAnn(): void {
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(alerts()).toHaveLength(1);
    expect(alerts()[0]).toContain('The save of the roles of Ann Lee failed.');
    expect(alerts()[0]).toContain('Some roles were changed.');
    expect(alerts()[0]).toContain('Only admin of this team.');
    expect(alerts()[0]).toContain('corr-p');
  }

  const freshRows = (): MembersPageView => page({ rows: [{ ...ann }, { ...bob }], total: 2 });

  it('keeps_the_open_dialog_and_the_selection_when_a_refresh_brings_new_row_objects', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
    await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
    await user.click(screen.getByRole('checkbox', { name: 'Team member' }));
    rerender(element(freshRows()));
    expect(screen.getByRole('dialog').textContent).toContain('Edit the roles of Ann Lee on Core.');
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Team member' }).checked).toBe(true);
  });

  it('keeps_Save_locked_for_the_same_rows_and_unlocks_it_for_new_row_objects', async () => {
    vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await saveRolesOf(user, 'Ann Lee');
    await screen.findByTestId('form-error');
    const locked = (): boolean => screen.getByRole<HTMLButtonElement>('button', { name: 'Save roles' }).disabled;
    expect(locked()).toBe(true);
    // The rows of this render are new, but `menu` is the same object. No refreshed page arrived.
    rerender(element(WITH_ANN));
    expect(locked()).toBe(true);
    rerender(element(freshRows()));
    await waitFor(() => expect(locked()).toBe(false));
  });

  it.each([
    ['the row is gone', WITHOUT_ANN],
    ['the roles are not available', NO_ROLES],
  ])('keeps_the_error_when_%s_after_the_result', async (_label, next) => {
    vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await saveRolesOf(user, 'Ann Lee');
    await screen.findByTestId('form-error');
    // The dialog is open: the message is there one time.
    expect(alerts()).toHaveLength(1);
    expect(alerts()[0]).not.toContain('Ann Lee');
    rerender(element(next));
    await waitFor(expectTheErrorOfAnn);
  });

  it.each([
    ['the row is gone', WITHOUT_ANN],
    ['the roles are not available', NO_ROLES],
  ])('keeps_the_error_when_%s_before_the_result', async (_label, next) => {
    const answer: { give?: (state: ActionState) => void } = {};
    vi.mocked(editRolesAction)
      .mockClear()
      .mockImplementation(() => new Promise<ActionState>((resolve) => (answer.give = resolve)));
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await saveRolesOf(user, 'Ann Lee');
    rerender(element(next));
    answer.give?.({ ok: false, error: PARTIAL });
    await waitFor(expectTheErrorOfAnn);
  });

  it('removes_the_message_when_the_user_closes_the_dialog_that_shows_it', async () => {
    vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
    const user = userEvent.setup();
    render(element(WITH_ANN));
    await saveRolesOf(user, 'Ann Lee');
    await screen.findByTestId('form-error');
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(alerts()).toEqual([]);
  });

  it('removes_an_old_message_after_a_new_save_of_the_same_member', async () => {
    vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await saveRolesOf(user, 'Ann Lee');
    await screen.findByTestId('form-error');
    rerender(element(WITHOUT_ANN));
    await waitFor(expectTheErrorOfAnn);
    rerender(element(WITH_ANN));
    vi.mocked(editRolesAction).mockImplementation(() => Promise.resolve({ ok: true }));
    await saveRolesOf(user, 'Ann Lee');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(alerts()).toEqual([]);
  });

  // Each member has its own message: the result of one member says nothing about the roles of another.
  async function failTheSaveOfAnn(user: ReturnType<typeof userEvent.setup>, rerender: (ui: ReactElement) => void): Promise<void> {
    vi.mocked(editRolesAction).mockClear().mockImplementation(failed);
    await saveRolesOf(user, 'Ann Lee');
    await screen.findByTestId('form-error');
    rerender(element(WITHOUT_ANN));
    await waitFor(expectTheErrorOfAnn);
    rerender(element(WITH_ANN));
  }

  it('keeps_the_message_of_one_member_after_a_successful_save_of_another_member', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    vi.mocked(editRolesAction).mockImplementation(() => Promise.resolve({ ok: true }));
    await saveRolesOf(user, 'Bob Ray');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expectTheErrorOfAnn();
  });

  it('shows_one_message_for_each_failed_member_and_a_later_success_clears_only_its_member', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    await saveRolesOf(user, 'Bob Ray');
    await screen.findByRole('dialog');
    await waitFor(() => expect(editRolesAction).toHaveBeenCalledTimes(2));
    // The row of Bob goes away, so the dialog of Bob goes too.
    rerender(element(page({ rows: [], total: 2 })));
    await waitFor(() => expect(alerts()).toHaveLength(2));
    expect(alerts()[0]).toContain('The save of the roles of Ann Lee failed.');
    expect(alerts()[1]).toContain('The save of the roles of Bob Ray failed.');
    rerender(element(WITH_ANN));
    vi.mocked(editRolesAction).mockImplementation(() => Promise.resolve({ ok: true }));
    await saveRolesOf(user, 'Ann Lee');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(alerts()).toHaveLength(1);
    expect(alerts()[0]).toContain('The save of the roles of Bob Ray failed.');
  });

  it('removes_the_message_when_the_user_dismisses_it_and_keeps_the_others', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    await saveRolesOf(user, 'Bob Ray');
    await waitFor(() => expect(editRolesAction).toHaveBeenCalledTimes(2));
    rerender(element(page({ rows: [], total: 2 })));
    await waitFor(() => expect(alerts()).toHaveLength(2));
    await user.click(screen.getByRole('button', { name: 'Dismiss the error of Ann Lee' }));
    expect(alerts()).toHaveLength(1);
    expect(alerts()[0]).toContain('Bob Ray');
    expect(screen.queryByRole('button', { name: 'Dismiss the error of Ann Lee' })).toBeNull();
  });

  async function failBoth(user: ReturnType<typeof userEvent.setup>): Promise<void> {
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    await saveRolesOf(user, 'Bob Ray');
    await waitFor(() => expect(editRolesAction).toHaveBeenCalledTimes(2));
    rerender(element(page({ rows: [], total: 2 })));
    await waitFor(() => expect(alerts()).toHaveLength(2));
  }
  const dismissOf = (name: string): HTMLElement => screen.getByRole('button', { name: `Dismiss the error of ${name}` });

  it.each([
    ['the next one', 'Ann Lee', 'Bob Ray'],
    ['the previous one when there is no next one', 'Bob Ray', 'Ann Lee'],
  ])('moves_the_focus_after_Dismiss_to_%s', async (_label, dismissed, focused) => {
    const user = userEvent.setup();
    await failBoth(user);
    await user.click(dismissOf(dismissed));
    expect(document.activeElement).toBe(dismissOf(focused));
  });

  it('moves_the_focus_after_the_last_Dismiss_to_the_wrapper_of_the_members', async () => {
    const user = userEvent.setup();
    await failBoth(user);
    await user.click(dismissOf('Ann Lee'));
    await user.click(dismissOf('Bob Ray'));
    expect(alerts()).toEqual([]);
    expect(document.activeElement).toBe(screen.getByTestId('role-saves'));
  });

  async function removeAnn(user: ReturnType<typeof userEvent.setup>): Promise<void> {
    await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }));
  }

  it('removes_the_message_when_the_member_is_removed', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    vi.mocked(removeMemberAction)
      .mockClear()
      .mockImplementation(() => Promise.resolve({ ok: true }));
    await removeAnn(user);
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(alerts()).toEqual([]);
  });

  it('keeps_the_message_when_the_removal_fails', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    vi.mocked(removeMemberAction).mockClear().mockImplementation(failed);
    // The first DOM state that shows the refusal must already let the user close the dialog. The message of
    // Ann is also a `form-error`, so the search stays in the alert dialog.
    const cancelDisabledAtRefusal = readAtFirstShow(
      'form-error',
      () => within(screen.getByRole('alertdialog')).getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled,
      () => screen.queryByRole('alertdialog'),
    );
    await removeAnn(user);
    await waitFor(() => expect(within(screen.getByRole('alertdialog')).getByTestId('form-error')).toBeTruthy());
    expect(cancelDisabledAtRefusal()).toBe(false);
    await user.keyboard('{Escape}');
    await waitFor(expectTheErrorOfAnn);
  });

  it('enables_the_removal_dialog_with_the_failure_of_a_rejected_removal', async () => {
    const user = userEvent.setup();
    render(element(WITH_ANN));
    vi.mocked(removeMemberAction)
      .mockClear()
      .mockImplementation(() => Promise.reject(new Error('network')));
    const cancelDisabledAtFailure = readAtFirstShow('form-error', () => within(screen.getByRole('alertdialog')).getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled);
    await removeAnn(user);
    await waitFor(() => expect(within(screen.getByRole('alertdialog')).getByTestId('form-error')).toBeTruthy());
    expect(cancelDisabledAtFailure()).toBe(false);
  });

  it('keeps_the_message_of_one_member_when_the_user_closes_the_dialog_of_another_member', async () => {
    const user = userEvent.setup();
    const { rerender } = render(element(WITH_ANN));
    await failTheSaveOfAnn(user, rerender);
    await saveRolesOf(user, 'Bob Ray');
    await waitFor(() => expect(within(screen.getByRole('dialog')).getByTestId('form-error')).toBeTruthy());
    await user.keyboard('{Escape}');
    await waitFor(expectTheErrorOfAnn);
  });
});

describe('the links from the member list to the user page', () => {
  const USER_ID = '0198c0de-0000-7000-8000-0000000000a1';
  const USER_PRN = `prn:pgs:iam:::principal/${USER_ID}`;
  const found = (displayName: string): MemberRowView => row({ principalPrn: USER_PRN, user: { kind: 'found', user: { prn: USER_PRN, email: 'ann@example.com', displayName, status: 'active' } } });

  it.each([
    [true, 1],
    [false, 0],
  ])('links a member name only for a caller who can search all users: %s', (canSearchAll, links) => {
    mount(page({ rows: [found('Ann Lee')], canSearchAll }));
    expect(screen.queryAllByRole('link', { name: 'Ann Lee' })).toHaveLength(links);
    expect(screen.getByRole('row', { name: /Ann Lee/ })).toBeTruthy();
  });

  it('points at the user page, without prefetch', () => {
    mount(page({ rows: [found('Ann Lee')], canSearchAll: true }));
    const link = screen.getByRole('link', { name: 'Ann Lee' });
    expect(link.getAttribute('href')).toBe(`/users/${USER_ID}`);
    expect(link.getAttribute('data-prefetch')).toBe('false');
  });

  it.each(['', '   ', '\t', '\u00a0'])('shows the email as the link of a user with no visible name: %j', (displayName) => {
    mount(page({ rows: [found(displayName)], canSearchAll: true }));
    expect(screen.getByRole('link', { name: 'ann@example.com' }).getAttribute('href')).toBe(`/users/${USER_ID}`);
  });

  it('shows the email of a user with no visible name also when there is no link', () => {
    mount(page({ rows: [found('  ')], canSearchAll: false }));
    const cells = within(screen.getByRole('row', { name: /ann@example.com/ })).getAllByRole('cell');
    expect(cells[0]?.textContent).toBe('ann@example.com');
  });

  it('gives no link to a row that is not a found user', () => {
    // A service account also has a principal PRN. The user page gives a 404 for it.
    mount(
      page({
        rows: [
          row({ principalPrn: USER_PRN, kind: 'service-account', user: null }),
          row({ principalPrn: 'prn:pgs:iam:::principal/0198c0de-0000-7000-8000-0000000000a2', membershipId: 'm2', user: { kind: 'unknown' } }),
          row({ principalPrn: 'prn:pgs:iam:::principal/0198c0de-0000-7000-8000-0000000000a3', membershipId: 'm3', user: { kind: 'unavailable' } }),
        ],
        total: 3,
        canSearchAll: true,
      }),
    );
    expect(screen.queryAllByRole('link')).toHaveLength(0);
  });
});
