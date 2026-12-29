// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The row menu of the members table (SMA-931 spec § 7.5-7.6, SMA-1001 spec Part 2). The dialogs are siblings of the menu,
// so they stay open when the menu closes.
import { SectionCard, ToastProvider } from '@paigasus/ui';
import type { ReactNode } from 'react';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { formMessage } from '../../app/_components/error-copy';
import { MemberRowActions } from '../../app/(console)/orgs/_members/member-row-actions';
import { RemoveMemberDialog } from '../../app/(console)/orgs/_members/remove-member';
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
const ORG_NODE = { prn: 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000e1', name: 'Acme', level: 'organization' as const };
const ANN_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a1';

function view(over: Partial<Omit<MemberRowView, 'actions'>> & { actions?: Partial<MemberRowView['actions']> } = {}): MemberRowView {
  const { actions, ...rest } = over;
  return {
    principalPrn: ANN_PRN,
    kind: 'user',
    membershipId: 'mem-1',
    grants: [{ id: 'g1', roleKey: 'team_admin' }],
    user: { kind: 'found', user: { prn: ANN_PRN, email: 'ann@example.com', displayName: 'Ann Lee', status: 'active' } },
    actions: { editRoles: true, adminLocked: false, hostRoleLocked: false, remove: true, removeBlocked: false, ownRow: false, ...actions },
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

type Action = (previous: ActionState, form: FormData) => Promise<ActionState>;

function mount(row: MemberRowView, editRoles: Action = NOOP, remove: Action = NOOP, node: typeof NODE | typeof ORG_NODE = NODE) {
  const element = (next: MemberRowView) => (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>
        <SectionCard title="Members">
          <RemoveMemberDialog node={node} remove={remove}>
            <MemberRowActions row={next} node={node} editRoles={editRoles} />
          </RemoveMemberDialog>
        </SectionCard>
      </ToastProvider>
    </ZoneProvider>
  );
  const rendered = render(element(row));
  // A refresh of the page gives the same component new row props.
  return { ...rendered, refresh: (next: MemberRowView) => rendered.rerender(element(next)) };
}

async function openMenu(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole('button', { name: 'Actions for Ann Lee' }));
}

const grantsOf = (...roleKeys: string[]) => roleKeys.map((roleKey) => ({ id: `g-${roleKey}`, roleKey }));

async function openEditRoles(user: ReturnType<typeof userEvent.setup>) {
  await openMenu(user);
  await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
  return screen.getByRole('dialog');
}

const box = (label: string) => screen.getByRole<HTMLInputElement>('checkbox', { name: label });
const checkedRoles = (): string[] => screen.getAllByRole<HTMLInputElement>('checkbox').flatMap((input) => (input.checked ? [input.labels?.[0]?.textContent ?? ''] : []));
const posted = (form: FormData | undefined, name: string): string[] => (form?.getAll(name) ?? []).map(String).sort();
const save = (user: ReturnType<typeof userEvent.setup>) => user.click(screen.getByRole('button', { name: 'Save roles' }));
const describedBy = (input: HTMLElement): string => document.getElementById(input.getAttribute('aria-describedby') ?? '')?.textContent ?? '';

/** An error that stopped a save after a write. */
function partial(error: PaigasusError): PaigasusError {
  return { ...error, metadata: { ...error.metadata, consolePartial: 'yes' } };
}

describe('Edit roles', () => {
  it('starts_with_the_held_roles_and_posts_them_as_base_and_selected', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ grants: grantsOf('mcp_user', 'team_admin') }), editRoles);
    const dialog = await openEditRoles(user);
    expect(within(dialog).getByRole('heading', { name: 'Edit roles' })).toBeTruthy();
    expect(dialog.textContent).toContain('Edit the roles of Ann Lee on Core.');
    expect(within(dialog).getByRole('group', { name: 'Roles' })).toBeTruthy();
    expect(within(dialog).getByRole('searchbox', { name: 'Search roles' })).toBeTruthy();
    expect(screen.getAllByRole<HTMLInputElement>('checkbox').map((input) => input.labels?.[0]?.textContent)).toEqual(['Team admin', 'Team member', 'Gateway user', 'MCP user']);
    expect(checkedRoles()).toEqual(['Team admin', 'MCP user']);
    expect([...dialog.querySelectorAll<HTMLInputElement>('input[name="base"]')].map((input) => input.value)).toEqual(['team_admin', 'mcp_user']);

    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    const form = editRoles.mock.calls[0]?.[1];
    expect(form?.get('principalPrn')).toBe(ANN_PRN);
    expect(form?.get('nodePrn')).toBe(NODE.prn);
    expect(posted(form, 'base')).toEqual(['mcp_user', 'team_admin']);
    expect(posted(form, 'selected')).toEqual(['mcp_user', 'team_admin']);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('posts_the_changed_selection', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ grants: grantsOf('team_member') }), editRoles);
    await openEditRoles(user);
    await user.click(box('Team member'));
    await user.click(box('Gateway user'));
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'base')).toEqual(['team_member']);
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['gateway_user']);
  });

  it('posts_a_selected_role_that_the_search_hides', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ grants: grantsOf('team_admin', 'mcp_user') }), editRoles);
    await openEditRoles(user);
    await user.type(screen.getByRole('searchbox', { name: 'Search roles' }), 'gate');
    expect(screen.getAllByRole('checkbox')).toHaveLength(1);
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['mcp_user', 'team_admin']);
  });

  it('keeps_the_base_of_the_opening_when_the_page_refreshes_under_the_dialog', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    const mounted = mount(view({ grants: grantsOf('team_member') }), editRoles);
    await openEditRoles(user);
    // Another admin gave a role. The dialog did not show it as held, so it must not be in base.
    mounted.refresh(view({ grants: grantsOf('team_member', 'mcp_user') }));
    expect(checkedRoles()).toEqual(['Team member']);
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'base')).toEqual(['team_member']);
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['team_member']);
  });

  it('opens_for_the_last_admin_with_the_admin_role_locked', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ actions: { adminLocked: true } }), editRoles);
    await openMenu(user);
    expect(screen.getByRole('menuitem', { name: 'Edit roles' }).getAttribute('aria-disabled')).toBeNull();
    await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
    expect(box('Team admin').checked).toBe(true);
    expect(box('Team admin').disabled).toBe(true);
    expect(describedBy(box('Team admin'))).toBe(MEMBERS_COPY.lastAdmin('team'));
    await user.click(box('Gateway user'));
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['gateway_user', 'team_admin']);
  });

  it('keeps_the_locks_of_the_opening_when_a_refresh_brings_a_lock', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    const mounted = mount(view({ grants: grantsOf('org_admin') }), editRoles, NOOP, ORG_NODE);
    await openEditRoles(user);
    await user.click(box('Org admin'));
    mounted.refresh(view({ grants: grantsOf('org_admin'), actions: { adminLocked: true, hostRoleLocked: true } }));
    expect(box('Org admin').disabled).toBe(false);
    expect(box('Agent host').disabled).toBe(false);
  });

  it('locks_agent_host_for_a_caller_who_is_not_a_platform_admin_and_keeps_a_held_one', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ grants: grantsOf('agent_host'), actions: { hostRoleLocked: true } }), editRoles, NOOP, ORG_NODE);
    await openEditRoles(user);
    expect(box('Agent host').checked).toBe(true);
    expect(box('Agent host').disabled).toBe(true);
    expect(describedBy(box('Agent host'))).toBe('Only a platform admin can change this role.');
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'base')).toEqual(['agent_host']);
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['agent_host']);
  });

  it.each([
    [true, true],
    [false, false],
  ])('on_an_organization_hostRoleLocked_%s_disables_agent_host', async (hostRoleLocked, disabled) => {
    const user = userEvent.setup();
    mount(view({ grants: [], actions: { hostRoleLocked } }), NOOP, NOOP, ORG_NODE);
    await openEditRoles(user);
    expect(box('Agent host').disabled).toBe(disabled);
    expect(describedBy(box('Agent host'))).toBe(disabled ? 'Only a platform admin can change this role.' : '');
  });

  it('shows_an_unknown_held_role_as_checked_and_disabled_and_posts_it_in_both_lists', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    mount(view({ grants: grantsOf('future_role') }), editRoles);
    await openEditRoles(user);
    expect(box('future_role').checked).toBe(true);
    expect(box('future_role').disabled).toBe(true);
    expect(describedBy(box('future_role'))).toBe(MEMBERS_COPY.unknownRole);
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(1));
    expect(posted(editRoles.mock.calls[0]?.[1], 'base')).toEqual(['future_role']);
    expect(posted(editRoles.mock.calls[0]?.[1], 'selected')).toEqual(['future_role']);
  });

  it.each([
    ['mem-1', 'The member keeps the membership but has no access from this team.'],
    [null, 'This row disappears from the list.'],
  ])('with_membership_%s_says_what_no_role_means', async (membershipId, text) => {
    const user = userEvent.setup();
    mount(view({ membershipId, grants: grantsOf('team_member') }));
    const dialog = await openEditRoles(user);
    expect(dialog.textContent).not.toContain(text);
    await user.click(box('Team member'));
    expect(dialog.textContent).toContain(text);
  });

  it('warns_on_the_own_row_only_when_the_change_removes_the_admin_role', async () => {
    const user = userEvent.setup();
    const warning = 'You will lose your admin rights on this team.';
    mount(view({ actions: { ownRow: true } }));
    const dialog = await openEditRoles(user);
    expect(dialog.textContent).not.toContain(warning);
    await user.click(box('Team admin'));
    expect(dialog.textContent).toContain(warning);
    await user.click(box('Team admin'));
    expect(dialog.textContent).not.toContain(warning);
  });

  it('keeps_the_selection_after_an_error', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<Action>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Only admin of this team.') }));
    mount(view({ grants: grantsOf('team_member') }), refused);
    await openEditRoles(user);
    await user.click(box('Team member'));
    await user.click(box('Gateway user'));
    await save(user);
    expect((await screen.findByTestId('form-error')).textContent).toContain('Only admin of this team.');
    expect(screen.getByTestId('form-error').textContent).not.toContain(MEMBERS_COPY.partlyChanged);
    expect(checkedRoles()).toEqual(['Gateway user']);
    await save(user);
    await waitFor(() => expect(refused).toHaveBeenCalledTimes(2));
    expect(posted(refused.mock.calls[1]?.[1], 'selected')).toEqual(['gateway_user']);
  });

  describe('after a partial save', () => {
    const failed = (): PaigasusError => partial(consoleError('last-admin', 'Only admin of this team.'));
    const baseInputs = (): string[] => [...screen.getByRole('dialog').querySelectorAll<HTMLInputElement>('input[name="base"]')].map((input) => input.value);
    const saveButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Save roles' });

    /** Held is org_member. The user asks for agent_admin in its place, and the save stops after the grant. */
    async function stopHalfWay(user: ReturnType<typeof userEvent.setup>, editRoles: Action) {
      const mounted = mount(view({ grants: grantsOf('org_member') }), editRoles, NOOP, ORG_NODE);
      await openEditRoles(user);
      await user.click(box('Org member'));
      await user.click(box('Agent admin'));
      await save(user);
      await screen.findByTestId('form-error');
      return mounted;
    }

    it('takes_the_held_roles_of_the_refreshed_page_as_base_and_selection_and_keeps_the_error', async () => {
      const user = userEvent.setup();
      const editRoles = vi.fn<Action>(() => Promise.resolve({ ok: false, error: failed() }));
      const mounted = await stopHalfWay(user, editRoles);
      // mcp_user is from another admin. In base alone, the next save would revoke it.
      mounted.refresh(view({ grants: grantsOf('org_member', 'agent_admin', 'mcp_user') }));
      expect(baseInputs()).toEqual(['org_member', 'agent_admin', 'mcp_user']);
      expect(checkedRoles()).toEqual(['Org member', 'Agent admin', 'MCP user']);
      expect(screen.getByTestId('form-error').textContent).toContain(MEMBERS_COPY.partlyChanged);
      expect(screen.getByTestId('form-error').textContent).toContain('Only admin of this team.');

      // The user reverses the change. The save must post the revoke of agent_admin.
      await user.click(box('Agent admin'));
      await save(user);
      await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(2));
      expect(posted(editRoles.mock.calls[1]?.[1], 'base')).toEqual(['agent_admin', 'mcp_user', 'org_member']);
      expect(posted(editRoles.mock.calls[1]?.[1], 'selected')).toEqual(['mcp_user', 'org_member']);
    });

    it('allows_no_save_before_the_refreshed_roles_arrive', async () => {
      const user = userEvent.setup();
      const editRoles = vi.fn<Action>(() => Promise.resolve({ ok: false, error: failed() }));
      await stopHalfWay(user, editRoles);
      expect(saveButton().disabled).toBe(true);
      expect(box('Agent admin').disabled).toBe(true);
      fireEvent.submit(screen.getByRole('form', { name: 'Edit roles' }));
      expect(editRoles).toHaveBeenCalledTimes(1);
      expect(baseInputs()).toEqual(['org_member']);
      expect(checkedRoles()).toEqual(['Agent admin']);
    });

    it('takes_the_roles_of_a_page_that_refreshed_before_the_result_arrived', async () => {
      const user = userEvent.setup();
      const box_: { finish?: (state: ActionState) => void } = {};
      const editRoles = vi.fn<Action>(() => new Promise<ActionState>((resolve) => (box_.finish = resolve)));
      const mounted = mount(view({ grants: grantsOf('org_member') }), editRoles, NOOP, ORG_NODE);
      await openEditRoles(user);
      await user.click(box('Agent admin'));
      await save(user);
      mounted.refresh(view({ grants: grantsOf('org_member', 'agent_admin') }));
      box_.finish?.({ ok: false, error: failed() });
      await screen.findByTestId('form-error');
      expect(baseInputs()).toEqual(['org_member', 'agent_admin']);
      expect(saveButton().disabled).toBe(false);
    });

    it('says_why_no_save_is_possible_when_the_refreshed_page_gives_no_edit_roles_action', async () => {
      const user = userEvent.setup();
      const mounted = await stopHalfWay(user, () => Promise.resolve({ ok: false, error: failed() }));
      // Not during a normal refresh: that one ends by itself.
      expect(screen.getByRole('dialog').textContent).not.toContain(MEMBERS_COPY.closeDialog);
      // The dialog stays only while the row has another action.
      mounted.refresh(view({ grants: [], actions: { editRoles: false, remove: true } }));
      expect(screen.getByRole('dialog').textContent).toContain('The roles are not available. Close this dialog.');
      expect(saveButton().disabled).toBe(true);
      expect(baseInputs()).toEqual(['org_member']);
      expect(checkedRoles()).toEqual(['Agent admin']);
    });
  });

  describe('after a lost answer to a write', () => {
    const lost = (): PaigasusError => ({ ...consoleError('', 'the deadline is over'), presentation: 'degraded', metadata: { consolePartial: 'unknown' } });

    // IAM committed the first save, but its answer was lost. The second save undoes the change.
    it.each([
      ['an added role', ['org_member'], 'Agent admin', ['org_member', 'agent_admin'], ['agent_admin', 'org_member'], ['org_member']],
      ['a removed role', ['org_member', 'mcp_user'], 'MCP user', ['org_member'], ['org_member'], ['mcp_user', 'org_member']],
    ])('lets_the_user_undo_%s', async (_label, held, role, after, base, selected) => {
      const user = userEvent.setup();
      const editRoles = vi.fn<Action>(() => Promise.resolve({ ok: false, error: lost() }));
      const mounted = mount(view({ grants: grantsOf(...held) }), editRoles, NOOP, ORG_NODE);
      await openEditRoles(user);
      await user.click(box(role));
      await save(user);
      const shown = await screen.findByTestId('form-error');
      mounted.refresh(view({ grants: grantsOf(...after) }));
      expect(shown.textContent).toContain('Some roles may have changed.');
      expect(shown.textContent).not.toContain(MEMBERS_COPY.partlyChanged);

      await user.click(box(role));
      await save(user);
      await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(2));
      expect(posted(editRoles.mock.calls[1]?.[1], 'base')).toEqual(base);
      expect(posted(editRoles.mock.calls[1]?.[1], 'selected')).toEqual(selected);
    });
  });

  // IAM held a role that the form did not show. The command answers a save with no change with this rule.
  it('after_roles_changed_locks_save_until_the_refreshed_roles_arrive_and_starts_from_them', async () => {
    const user = userEvent.setup();
    const editRoles = vi.fn<Action>(() => Promise.resolve({ ok: false, error: consoleError('roles-changed', 'The roles changed.') }));
    const mounted = mount(view({ grants: grantsOf('org_member') }), editRoles, NOOP, ORG_NODE);
    await openEditRoles(user);
    await save(user);
    await screen.findByTestId('form-error');
    const saveButton = screen.getByRole<HTMLButtonElement>('button', { name: 'Save roles' });
    expect(saveButton.disabled).toBe(true);

    mounted.refresh(view({ grants: grantsOf('org_member', 'agent_admin') }));
    expect(saveButton.disabled).toBe(false);
    expect(checkedRoles()).toEqual(['Org member', 'Agent admin']);
    await user.click(box('Agent admin'));
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(2));
    expect(posted(editRoles.mock.calls[1]?.[1], 'base')).toEqual(['agent_admin', 'org_member']);
    expect(posted(editRoles.mock.calls[1]?.[1], 'selected')).toEqual(['org_member']);
  });

  it('keeps_base_and_the_selection_after_an_error_that_is_not_partial', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<Action>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Refused.') }));
    const mounted = mount(view({ grants: grantsOf('team_member') }), refused);
    await openEditRoles(user);
    await user.click(box('Gateway user'));
    await save(user);
    await screen.findByTestId('form-error');
    mounted.refresh(view({ grants: grantsOf('team_member', 'mcp_user') }));
    expect(checkedRoles()).toEqual(['Team member', 'Gateway user']);
    await save(user);
    await waitFor(() => expect(refused).toHaveBeenCalledTimes(2));
    expect(posted(refused.mock.calls[1]?.[1], 'base')).toEqual(['team_member']);
    expect(posted(refused.mock.calls[1]?.[1], 'selected')).toEqual(['gateway_user', 'team_member']);
  });

  it.each([
    ['a console rule', consoleError('too-many-grants', 'The console message'), MEMBERS_COPY.tooManyGrants],
    ['an IAM error', { ...consoleError('', 'IAM text'), presentation: 'forbidden' as const, metadata: {} }, formMessage({ ...consoleError('', 'IAM text'), presentation: 'forbidden', metadata: {} })],
  ])('shows_the_partial_text_together_with_the_error_text_of_%s', async (_label, error, text) => {
    const user = userEvent.setup();
    mount(view(), () => Promise.resolve({ ok: false, error: partial(error) }));
    await openEditRoles(user);
    await save(user);
    const shown = await screen.findByTestId('form-error');
    expect(shown.textContent).toContain('Some roles were changed.');
    expect(shown.textContent).toContain(text);
  });

  it('a_second_open_after_a_save_starts_from_the_refreshed_roles', async () => {
    const user = userEvent.setup();
    const editRoles = stub();
    const mounted = mount(view({ grants: grantsOf('team_member') }), editRoles);
    await openEditRoles(user);
    await user.click(box('Gateway user'));
    await save(user);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    mounted.refresh(view({ grants: grantsOf('mcp_user') }));
    await openEditRoles(user);
    expect(checkedRoles()).toEqual(['MCP user']);
    await save(user);
    await waitFor(() => expect(editRoles).toHaveBeenCalledTimes(2));
    expect(posted(editRoles.mock.calls[1]?.[1], 'base')).toEqual(['mcp_user']);
    expect(posted(editRoles.mock.calls[1]?.[1], 'selected')).toEqual(['mcp_user']);
  });
});

type User = ReturnType<typeof userEvent.setup>;

/** Each way that a user can close a dialog. */
const CLOSE_WAYS: [string, (user: User) => Promise<void>][] = [
  ['Cancel', (user) => user.click(screen.getByRole('button', { name: 'Cancel' }))],
  ['Escape', (user) => user.keyboard('{Escape}')],
  ['the close button', (user) => user.click(screen.getByRole('button', { name: 'Close' }))],
  ['a click outside', (user) => user.click(document.querySelector<HTMLElement>('[data-state="open"].fixed.inset-0') ?? document.body)],
];

/**
 * A first save that waits for `finish`. A later save ends at once: React holds all later transitions until a
 * pending action ends, so a test must leave none open.
 */
function held(): { readonly action: ReturnType<typeof vi.fn<Action>>; finish: (state: ActionState) => void } {
  let resolve: (state: ActionState) => void = () => undefined;
  const action = stub().mockImplementationOnce(() => new Promise<ActionState>((done) => (resolve = done)));
  return { action, finish: (state) => resolve(state) };
}

describe('Edit roles, closing', () => {
  // The I1 scenario: IAM commits, the answer hangs, and the user tries to close and open again.
  it.each(CLOSE_WAYS)('%s_does_not_close_during_a_save_and_the_late_unknown_result_reaches_the_dialog', async (_label, close) => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const save_ = held();
    const mounted = mount(view({ grants: grantsOf('org_member') }), save_.action, NOOP, ORG_NODE);
    await openEditRoles(user);
    await user.click(box('Agent admin'));
    await save(user);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled).toBe(true);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Close' }).disabled).toBe(true);
    await close(user);
    expect(screen.getByRole('dialog')).toBeTruthy();

    save_.finish({ ok: false, error: { ...consoleError('', 'late'), presentation: 'degraded', metadata: { consolePartial: 'unknown' } } });
    await screen.findByTestId('form-error');
    mounted.refresh(view({ grants: grantsOf('org_member', 'agent_admin') }));
    expect(checkedRoles()).toEqual(['Org member', 'Agent admin']);
    await user.click(box('Agent admin'));
    await save(user);
    await waitFor(() => expect(save_.action).toHaveBeenCalledTimes(2));
    expect(posted(save_.action.mock.calls[1]?.[1], 'base')).toEqual(['agent_admin', 'org_member']);
    expect(posted(save_.action.mock.calls[1]?.[1], 'selected')).toEqual(['org_member']);
  });

  it.each(CLOSE_WAYS)('%s_closes_a_dialog_with_no_save_and_the_focus_goes_to_the_row_button', async (_label, close) => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    mount(view());
    await openEditRoles(user);
    await close(user);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Actions for Ann Lee' })));
  });

  it('after_a_success_of_Edit roles_the_focus_goes_to_the_row_button', async () => {
    const user = userEvent.setup();
    mount(view());
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Edit roles' }));
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Save roles' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Actions for Ann Lee' })));
    expect(screen.getByTestId('toast-region').textContent).toContain('Roles saved.');
  });

  it('after_a_Remove_shows_a_toast_and_moves_the_focus_to_the_heading', async () => {
    const user = userEvent.setup();
    const remove = stub();
    mount(view(), NOOP, remove);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    expect(remove).not.toHaveBeenCalled();
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.getByTestId('toast-region').textContent).toContain('Member removed.');
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Members' })));
  });

  it('after_Cancel_of_Remove_the_focus_goes_to_the_row_button', async () => {
    const user = userEvent.setup();
    mount(view());
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Actions for Ann Lee' })));
  });

  it('a_row_that_goes_away_with_an_open_dialog_does_not_throw', async () => {
    const user = userEvent.setup();
    const mounted = mount(view());
    await openEditRoles(user);
    mounted.unmount();
    // The focus handler of the dialog runs in a later task.
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(document.activeElement).toBe(document.body);
  });
});

describe('MemberRowActions', () => {
  it('shows_edit_roles_and_remove_by_the_affordances', async () => {
    const user = userEvent.setup();
    mount(view());
    await openMenu(user);
    expect(screen.getByRole('menuitem', { name: 'Edit roles' })).toBeTruthy();
    expect(screen.getByRole('menuitem', { name: 'Remove' })).toBeTruthy();
    cleanup();

    mount(view({ actions: { editRoles: false } }));
    await openMenu(user);
    expect(screen.queryByRole('menuitem', { name: 'Edit roles' })).toBeNull();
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

  it('shows_the_caller_unknown_copy_of_a_refused_removal', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: false, error: consoleError('caller-unknown', 'The console message') }));
    mount(view(), NOOP, refused);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }));
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain(MEMBERS_COPY.callerUnknown);
    expect(error.textContent).not.toContain('The console message');
  });

  it('a_second_open_after_a_refused_action_shows_no_old_error', async () => {
    const user = userEvent.setup();
    const refused = vi.fn<Action>(() => Promise.resolve({ ok: false, error: consoleError('last-admin', 'Refused.') }));
    mount(view(), refused, refused);
    for (const [item, button, role] of [
      ['Edit roles', 'Save roles', 'dialog'],
      ['Remove', 'Remove', 'alertdialog'],
    ] as const) {
      await openMenu(user);
      await user.click(screen.getByRole('menuitem', { name: item }));
      await user.click(within(screen.getByRole(role)).getByRole('button', { name: button }));
      await screen.findByTestId('form-error');
      await user.click(within(screen.getByRole(role)).getByRole('button', { name: 'Cancel' }));
      await waitFor(() => expect(screen.queryByRole(role)).toBeNull());
      await openMenu(user);
      await user.click(screen.getByRole('menuitem', { name: item }));
      expect(screen.queryByTestId('form-error')).toBeNull();
      await user.click(within(screen.getByRole(role)).getByRole('button', { name: 'Cancel' }));
      await waitFor(() => expect(screen.queryByRole(role)).toBeNull());
    }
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
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain(MEMBERS_COPY.removeConfirm('Ann Lee', 'Core', 'team'));
    expect(within(dialog).getByText('Team admin')).toBeTruthy();
    expect(within(dialog).getByText('Agent host')).toBeTruthy();
  });

  it('remove_shows_the_own_row_warning', async () => {
    const user = userEvent.setup();
    mount(view({ actions: { ownRow: true } }));
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    expect(screen.getByRole('alertdialog').textContent).toContain(MEMBERS_COPY.ownRow('team'));
  });

  it('remove_posts_principal_node_and_membership_id', async () => {
    const user = userEvent.setup();
    const remove = stub();
    mount(view(), NOOP, remove);
    await openMenu(user);
    await user.click(screen.getByRole('menuitem', { name: 'Remove' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }));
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
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Remove' }));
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
