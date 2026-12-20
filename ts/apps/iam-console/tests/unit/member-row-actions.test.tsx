// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The row menu of the members table (SMA-931 spec § 7.5-7.6). The two dialogs are siblings of the menu,
// so they stay open when the menu closes.
import type { ReactNode } from 'react';
import { cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { MemberRowActions } from '../../app/(console)/orgs/_members/member-row-actions';
import { MEMBERS_COPY } from '../../app/(console)/orgs/_members/roles';
import type { MemberRowView } from '../../app/(console)/orgs/_members/load';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

afterEach(() => {
  cleanup();
});

const NODE = { prn: 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:team/0190a1b2-0000-7000-8000-0000000000e2', name: 'Core', level: 'team' as const };
const ANN_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a1';

function view(over: Partial<Omit<MemberRowView, 'actions'>> & { actions?: Partial<MemberRowView['actions']> } = {}): MemberRowView {
  const { actions, ...rest } = over;
  return {
    principalPrn: ANN_PRN,
    kind: 'user',
    membershipId: 'mem-1',
    grants: [{ id: 'g1', roleKey: 'team_admin' }],
    user: { kind: 'found', user: { prn: ANN_PRN, email: 'ann@example.com', displayName: 'Ann Lee', status: 'active' } },
    actions: { changeRole: true, toMemberBlocked: false, remove: true, removeBlocked: false, ownRow: false, ...actions },
    ...rest,
  };
}

function consoleError(rule: string, message: string): PaigasusError {
  return {
    presentation: 'invalid-input',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message,
    correlationId: 'corr-r',
    requestId: null,
    retryable: false,
    metadata: { consoleRule: rule },
    transport: { kind: 'http', status: 400 },
  };
}

const NOOP = (): Promise<ActionState> => Promise.resolve({ ok: true });
function stub() {
  return vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: true }));
}

function mount(row: MemberRowView, changeRole: (previous: ActionState, form: FormData) => Promise<ActionState> = NOOP, remove: (previous: ActionState, form: FormData) => Promise<ActionState> = NOOP) {
  return render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <MemberRowActions row={row} node={NODE} changeRole={changeRole} remove={remove} />
    </ZoneProvider>,
  );
}

async function openMenu(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
}

describe('MemberRowActions', () => {
  it('shows_change_role_and_remove_by_the_affordances', async () => {
    const user = userEvent.setup();
    mount(view());
    await openMenu(user);
    expect(screen.getByRole('menuitem', { name: 'Change role' })).toBeTruthy();
    expect(screen.getByRole('menuitem', { name: 'Remove' })).toBeTruthy();
    cleanup();

    mount(view({ actions: { changeRole: false } }));
    await openMenu(user);
    expect(screen.queryByRole('menuitem', { name: 'Change role' })).toBeNull();
    expect(screen.getByRole('menuitem', { name: 'Remove' })).toBeTruthy();
  });

  it('the_blocked_remove_is_disabled_and_says_why', async () => {
    const user = userEvent.setup();
    mount(view({ actions: { removeBlocked: true } }));
    await openMenu(user);
    const item = screen.getByRole('menuitem', { name: /Remove/ });
    expect(item.getAttribute('aria-disabled')).toBe('true');
    expect(item.textContent).toContain(MEMBERS_COPY.lastAdmin('team'));
  });

  it('change_role_item_is_disabled_and_says_why_for_the_only_admin', async () => {
    const user = userEvent.setup();
    mount(view({ actions: { toMemberBlocked: true } }));
    await openMenu(user);
    const item = screen.getByRole('menuitem', { name: /Change role/ });
    expect(item.getAttribute('aria-disabled')).toBe('true');
    expect(item.textContent).toContain(MEMBERS_COPY.lastAdmin('team'));
    await user.click(item);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('change_role_preselects_the_other_role_and_posts_it', async () => {
    const user = userEvent.setup();
    const changeRole = stub();
    mount(view(), changeRole);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    const dialog = screen.getByRole('dialog');
    expect(within(dialog).getByLabelText<HTMLSelectElement>('Role').value).toBe('member');
    expect(within(dialog).getByRole<HTMLOptionElement>('option', { name: 'Member' }).disabled).toBe(false);
    await user.click(within(dialog).getByRole('button', { name: 'Change role' }));
    await waitFor(() => expect(changeRole).toHaveBeenCalledTimes(1));
    expect(changeRole.mock.calls[0]?.[1].get('role')).toBe('member');
  });

  it('change_role_shows_the_own_row_warning', async () => {
    const user = userEvent.setup();
    mount(view({ actions: { ownRow: true } }));
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    expect(screen.getByRole('dialog').textContent).toContain(MEMBERS_COPY.ownRow('team'));
  });

  it('shows_the_last_admin_message_of_a_refused_change', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Only admin of this team.') }));
    mount(view(), refused);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Change role' }));
    expect((await screen.findByTestId('form-error')).textContent).toContain('Only admin of this team.');
  });

  // The observer runs right after the commit that shows the error, before React runs a passive effect.
  it('shows_the_chosen_role_from_the_first_moment_of_a_refused_change', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Only admin of this team.') }));
    mount(view(), refused);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    const shown: string[] = [];
    const observer = new MutationObserver(() => {
      if (screen.queryByTestId('form-error') === null) return;
      observer.disconnect();
      shown.push(screen.getByLabelText<HTMLSelectElement>('Role').value);
    });
    observer.observe(document.body, { childList: true, subtree: true });
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Change role' }));
    await screen.findByTestId('form-error');
    expect(shown).toEqual(['admin']);
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('admin');
  });

  it('shows_the_too_many_roles_copy_of_a_refused_change', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('too-many-grants', 'The console message') }));
    mount(view(), refused);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Change role' }));
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain(MEMBERS_COPY.tooManyGrants);
    expect(error.textContent).not.toContain('The console message');
  });

  it('shows_the_caller_unknown_copy_of_a_refused_removal', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('caller-unknown', 'The console message') }));
    mount(view(), NOOP, refused);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' }));
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain(MEMBERS_COPY.callerUnknown);
    expect(error.textContent).not.toContain('The console message');
  });

  it('a_second_open_after_a_refused_action_shows_no_old_error', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Refused.') }));
    mount(view(), refused, refused);
    for (const item of ['Change role', 'Remove']) {
      await openMenu(user);
      await user.click(screen.getByRole('menuitem', { name: item }));
      await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: item }));
      await screen.findByTestId('form-error');
      await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel' }));
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
      await openMenu(user);
      await user.click(screen.getByRole('menuitem', { name: item }));
      expect(screen.queryByTestId('form-error')).toBeNull();
      await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel' }));
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    }
  });

  it('a_second_open_with_new_row_props_preselects_the_new_other_role', async () => {
    const user = userEvent.setup();
    const props = (row: MemberRowView) => (
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <MemberRowActions row={row} node={NODE} changeRole={NOOP} remove={NOOP} />
      </ZoneProvider>
    );
    const view1 = render(props(view()));
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('member');
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    view1.rerender(props(view({ grants: [{ id: 'g3', roleKey: 'team_member' }] })));
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('admin');
  });

  it('change_role_posts_principal_node_and_role', async () => {
    const user = userEvent.setup();
    const changeRole = stub();
    mount(view(), changeRole);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Change role' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Change role' }));
    await waitFor(() => expect(changeRole).toHaveBeenCalledTimes(1));
    const form = changeRole.mock.calls[0]?.[1];
    expect(form?.get('principalPrn')).toBe(ANN_PRN);
    expect(form?.get('nodePrn')).toBe(NODE.prn);
    expect(form?.get('role')).toBe('member');
  });

  it('remove_lists_every_role_it_revokes', async () => {
    const user = userEvent.setup();
    mount(
      view({
        grants: [
          { id: 'g1', roleKey: 'team_admin' },
          { id: 'g2', roleKey: 'agent_host' },
        ],
      }),
    );
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    const dialog = screen.getByRole('dialog');
    expect(dialog.textContent).toContain(MEMBERS_COPY.removeConfirm('Ann Lee', 'Core', 'team'));
    expect(within(dialog).getByText('Team admin')).toBeTruthy();
    expect(within(dialog).getByText('Agent host')).toBeTruthy();
  });

  it('remove_shows_the_own_row_warning', async () => {
    const user = userEvent.setup();
    mount(view({ actions: { ownRow: true } }));
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    expect(screen.getByRole('dialog').textContent).toContain(MEMBERS_COPY.ownRow('team'));
  });

  it('remove_posts_principal_node_and_membership_id', async () => {
    const user = userEvent.setup();
    const remove = stub();
    mount(view(), NOOP, remove);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(remove).toHaveBeenCalledTimes(1));
    const form = remove.mock.calls[0]?.[1];
    expect(form?.get('principalPrn')).toBe(ANN_PRN);
    expect(form?.get('nodePrn')).toBe(NODE.prn);
    expect(form?.get('membershipId')).toBe('mem-1');
  });

  it('remove_posts_an_empty_membership_id_for_a_grant_only_row', async () => {
    const user = userEvent.setup();
    const remove = stub();
    mount(view({ membershipId: null }), NOOP, remove);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(remove).toHaveBeenCalledTimes(1));
    expect(remove.mock.calls[0]?.[1].get('membershipId')).toBe('');
  });

  it('the_row_without_a_found_user_is_named_by_its_prn', async () => {
    const user = userEvent.setup();
    mount(view({ user: { kind: 'unknown' } }));
    await user.click(screen.getByRole('button', { name: `Actions for ${ANN_PRN}` }));
    expect(screen.getByRole('menuitem', { name: 'Remove' })).toBeTruthy();
  });
});
