// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Add a member" dialog (SMA-931 spec § 7.4). React 19 resets a form before every action, so the role
// menu is controlled: a refused action must not put the default role back. The result renders in the form,
// inside the dialog, and the dialog closes on a success.
import type { ReactNode } from 'react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState, IamResult } from '@paigasus/console-core';
import { ErrorDomain, ErrorReason } from '@paigasus/sdk/errors/types';
import type { PickerUser } from '../../app/(console)/orgs/commands';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { AddMemberDialog } from '../../app/(console)/orgs/_members/add-member-dialog';
import { MEMBERS_COPY } from '../../app/(console)/orgs/_members/roles';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;

afterEach(() => {
  cleanup();
});

const TEAM_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:team/0190a1b2-0000-7000-8000-0000000000e2';
const NEVER = (): Promise<never> => new Promise(() => undefined);

function consoleError(rule: string): PaigasusError {
  return {
    presentation: 'invalid-input',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'The console message',
    correlationId: 'corr-x',
    requestId: null,
    retryable: false,
    metadata: { consoleRule: rule },
    transport: { kind: 'http', status: 400 },
  };
}

function stubAction(state: ActionState) {
  return vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve(state));
}

function mount(action: (previous: ActionState, form: FormData) => Promise<ActionState>, withRole = true) {
  return render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <AddMemberDialog nodePrn={TEAM_PRN} level="team" withRole={withRole} canSearchAll={false} action={action} search={NEVER} lookup={NEVER} />
    </ZoneProvider>,
  );
}

async function open(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(screen.getByRole('button', { name: 'Add a member' }));
}

async function typePrn(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));
  await user.type(screen.getByLabelText('User'), 'prn:pgs:iam:::principal/x');
}

const submit = (): HTMLElement => screen.getByRole('button', { name: 'Add member' });

describe('AddMemberDialog', () => {
  it('opens_from_the_add_a_member_button', async () => {
    const user = userEvent.setup();
    mount(stubAction({ ok: true }));
    expect(screen.queryByRole('dialog')).toBeNull();
    await open(user);
    expect(screen.getByRole('dialog', { name: 'Add a member' })).toBeTruthy();
    expect(screen.getByRole('form', { name: 'Add member' })).toBeTruthy();
  });

  it('keeps_the_user_search_closed_when_the_dialog_opens', async () => {
    const user = userEvent.setup();
    mount(stubAction({ ok: true }));
    await open(user);
    // Radix focuses the first tabbable element on open. If that is the search input, its list opens and covers
    // the "Enter a PRN" button, so a mouse user cannot reach it.
    await waitFor(() => expect(screen.getByRole('dialog', { name: 'Add a member' })).toBeTruthy());
    expect(document.querySelector('[data-radix-popper-content-wrapper]')).toBeNull();
    expect(screen.queryByRole('listbox')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));
    expect(screen.getByLabelText('User').getAttribute('name')).toBe('principalPrn');
    expect(screen.getByRole('button', { name: 'Search for a user' })).toBeTruthy();
  });

  it('posts_role_member_by_default_and_admin_when_chosen', async () => {
    const user = userEvent.setup();
    const action = stubAction({ ok: false, error: consoleError('last-admin') });
    mount(action);
    await open(user);
    await typePrn(user);
    await user.click(submit());
    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    expect(action.mock.calls[0]?.[1].get('role')).toBe('member');
    expect(action.mock.calls[0]?.[1].get('nodePrn')).toBe(TEAM_PRN);

    // React 19 reset the uncontrolled PRN field, so the person types it again.
    await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe(''));
    await user.type(screen.getByLabelText('User'), 'prn:pgs:iam:::principal/x');
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(submit());
    await waitFor(() => expect(action).toHaveBeenCalledTimes(2));
    expect(action.mock.calls[1]?.[1].get('role')).toBe('admin');
  });

  it('has_no_role_menu_when_withRole_is_false', async () => {
    const user = userEvent.setup();
    const action = stubAction({ ok: false, error: consoleError('last-admin') });
    mount(action, false);
    await open(user);
    expect(screen.queryByLabelText('Role')).toBeNull();
    await typePrn(user);
    await user.click(submit());
    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    expect(action.mock.calls[0]?.[1].has('role')).toBe(false);
  });

  it('keeps_the_chosen_role_after_a_refused_action', async () => {
    const user = userEvent.setup();
    const action = stubAction({ ok: false, error: consoleError('role-not-given') });
    mount(action);
    await open(user);
    await typePrn(user);
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(submit());
    await screen.findByTestId('form-error');
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('admin');
  });

  it('add_dialog_shows_the_role_not_given_sentence_and_the_reference', async () => {
    const user = userEvent.setup();
    mount(stubAction({ ok: false, error: consoleError('role-not-given') }));
    await open(user);
    await typePrn(user);
    await user.click(submit());
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain(MEMBERS_COPY.roleNotGiven);
    expect(error.textContent).not.toContain('The console message');
    expect(screen.getByTestId('correlation-id').textContent).toBe('corr-x');
  });

  it.each([
    ['member-exists-role-not-given', MEMBERS_COPY.alreadyMemberRoleNotGiven],
    ['too-many-grants', MEMBERS_COPY.tooManyGrants],
  ])('add_dialog_shows_the_copy_of_the_%s_rule', async (rule, copy) => {
    const user = userEvent.setup();
    mount(stubAction({ ok: false, error: consoleError(rule) }));
    await open(user);
    await typePrn(user);
    await user.click(submit());
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain(copy);
    expect(error.textContent).not.toContain('The console message');
  });

  it('shows_the_last_admin_message_of_the_error', async () => {
    const user = userEvent.setup();
    mount(stubAction({ ok: false, error: { ...consoleError('last-admin'), message: 'Only admin of this team.' } }));
    await open(user);
    await typePrn(user);
    await user.click(submit());
    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain('Only admin of this team.');
  });

  it('closes_after_a_success', async () => {
    const user = userEvent.setup();
    const action = stubAction({ ok: true });
    mount(action);
    await open(user);
    await typePrn(user);
    await user.click(submit());
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(action).toHaveBeenCalledTimes(1);
  });
});

// SMA-930 spec § 9.1: the invite from the dialog. The lookup answers `not-found`, so the picker offers it.
describe('AddMemberDialog invite', () => {
  const missingUser: PaigasusError = {
    presentation: 'not-found',
    domain: ErrorDomain.IAM,
    reason: ErrorReason.NOT_FOUND,
    rawReason: 'not-found',
    rawDomain: 'iam.paigasus.io',
    message: 'IAM text',
    correlationId: 'corr-miss',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'http', status: 404 },
  };
  const lookup = (): Promise<IamResult<PickerUser>> => Promise.resolve({ ok: false, error: missingUser });
  const search = (): Promise<IamResult<readonly PickerUser[]>> => Promise.resolve({ ok: true, value: [] });

  function mountInvite(add: ReturnType<typeof stubAction>, invite: ReturnType<typeof stubAction> | null, withRole = true) {
    return render(
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <AddMemberDialog nodePrn={TEAM_PRN} level="team" withRole={withRole} canSearchAll={false} action={add} invite={invite} search={search} lookup={lookup} />
      </ZoneProvider>,
    );
  }

  async function miss(user: ReturnType<typeof userEvent.setup>): Promise<void> {
    await user.click(screen.getByRole('button', { name: 'Add a member' }));
    await user.click(screen.getByLabelText('User'));
    await user.type(screen.getByLabelText('User'), 'nobody@example.com');
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    await screen.findByRole('radio', { name: 'Invite nobody@example.com' });
  }

  it('posts_the_invite_with_the_chosen_role_and_closes', async () => {
    const user = userEvent.setup();
    const add = stubAction({ ok: true });
    const invite = stubAction({ ok: true });
    mountInvite(add, invite);
    await miss(user);
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(screen.getByRole('button', { name: 'Invite' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(add).not.toHaveBeenCalled();
    expect(invite).toHaveBeenCalledTimes(1);
    const form = invite.mock.calls[0]?.[1];
    expect(form?.get('inviteEmail')).toBe('nobody@example.com');
    expect(form?.get('nodePrn')).toBe(TEAM_PRN);
    expect(form?.get('role')).toBe('admin');
    expect(form?.has('principalPrn')).toBe(false);
  });

  it('shows_the_error_of_a_refused_invite_and_keeps_the_dialog_open', async () => {
    const user = userEvent.setup();
    const refused = { ...consoleError('invite-forbidden'), presentation: 'forbidden' as const };
    mountInvite(stubAction({ ok: true }), stubAction({ ok: false, error: refused }));
    await miss(user);
    await user.click(screen.getByRole('button', { name: 'Invite' }));

    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain('You cannot invite this person. An organization admin must invite a person from outside the organization.');
    expect(screen.getByRole('dialog', { name: 'Add a member' })).toBeTruthy();
    expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Invite nobody@example.com' }).checked).toBe(true);
  });

  it('has_no_invite_without_the_role_menu', async () => {
    const user = userEvent.setup();
    mountInvite(stubAction({ ok: true }), stubAction({ ok: true }), false);
    await user.click(screen.getByRole('button', { name: 'Add a member' }));
    await user.click(screen.getByLabelText('User'));
    await user.type(screen.getByLabelText('User'), 'nobody@example.com');
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    expect(await screen.findByText(/No user has this email, or this organization/)).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
  });
});
