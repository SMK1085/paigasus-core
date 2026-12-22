// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The members view (SMA-931 spec § 7.2). A server component, rendered here as a plain function with a fixed
// view. There is no axe case: iam-console has no axe-core and the plan adds no dependency (pre-flight M5).
import type { ReactNode } from 'react';
import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { editRolesAction, inviteMemberAction, lookupUserAction, searchUsersAction } from '../../app/(console)/orgs/actions';
import { MembersView } from '../../app/(console)/orgs/_members/members-view';
import type { MemberRowView, MembersPageView } from '../../app/(console)/orgs/_members/load';
import { MEMBERS_COPY } from '../../app/(console)/orgs/_members/roles';

vi.mock('server-only', () => ({}));
vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));
vi.mock('../../app/(console)/orgs/actions', () => ({
  addMemberAction: vi.fn(),
  cancelInviteAction: vi.fn(),
  editRolesAction: vi.fn(),
  inviteMemberAction: vi.fn(),
  removeMemberAction: vi.fn(),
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
    add: { allowed: true, withRole: true, invite: false },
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
      {MembersView({ view })}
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
    expect(screen.getByRole('heading', { name: 'No members' })).toBeTruthy();
    cleanup();
    mount(page({ rows: [], total: 4, query: { q: 'zzz', role: { kind: 'all' }, offset: 0 } }));
    expect(screen.getByRole('heading', { name: 'No member matches' })).toBeTruthy();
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
    mount(page({ add: { allowed: false, withRole: false, invite: false } }));
    expect(screen.queryByRole('button', { name: 'Add a member' })).toBeNull();
  });

  // SMA-930: the page wires the invite action into the dialog only when `view.add.invite` is true.
  it.each([
    [true, 1],
    [false, 0],
  ])('wires_the_invite_action_when_add_invite_is_%s', async (invite, calls) => {
    class ResizeObserverStub {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
    globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;
    vi.mocked(inviteMemberAction).mockClear().mockResolvedValue({ ok: true });
    vi.mocked(lookupUserAction).mockResolvedValue({
      ok: false,
      error: {
        presentation: 'not-found',
        domain: null,
        reason: null,
        rawReason: null,
        rawDomain: null,
        message: 'x',
        correlationId: 'c',
        requestId: null,
        retryable: false,
        metadata: {},
        transport: { kind: 'http', status: 404 },
      },
    });
    vi.mocked(searchUsersAction).mockResolvedValue({ ok: true, value: [] });
    const user = userEvent.setup();
    mount(page({ add: { allowed: true, withRole: true, invite } }));
    await user.click(screen.getByRole('button', { name: 'Add a member' }));
    await user.type(screen.getByLabelText('User'), 'nobody@example.com');
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    if (invite) await user.click(await screen.findByRole('button', { name: 'Invite' }));
    else expect(await screen.findByText(/No user has this email, or this organization/)).toBeTruthy();
    await waitFor(() => expect(inviteMemberAction).toHaveBeenCalledTimes(calls));
  });

  it('shows_the_row_menu_only_when_the_row_has_an_action', () => {
    mount(page({ rows: [row({ principalPrn: 'prn:x/1', actions: { remove: true } }), row({ principalPrn: 'prn:x/2', actions: {} })], total: 2 }));
    expect(screen.getAllByRole('button', { name: /^Actions for/ })).toHaveLength(1);
  });
});

describe('MembersView: the Invited section', () => {
  const INVITE = { id: 'inv-1', email: 'new@example.com', roleKey: 'team_member', expiresAt: '2027-01-02T00:00:00.000Z', status: 'pending' as const, failure: null };
  const INVITES = { rows: [INVITE], unavailable: false, truncated: false, canCancel: true };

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
