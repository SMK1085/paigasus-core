// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Add a member" dialog (SMA-931 spec § 7.4). React 19 resets a form before every action, so the role
// menu is controlled: a refused action must not put the default role back. The result renders in the form,
// inside the dialog, and the dialog closes on a success.
import { ToastProvider } from '@paigasus/ui';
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
import { readAtFirstShow } from '../support/first-show';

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
      <ToastProvider>
        <AddMemberDialog nodePrn={TEAM_PRN} level="team" withRole={withRole} canSearchAll={false} action={action} search={NEVER} lookup={NEVER} />
      </ToastProvider>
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
    expect(screen.getByTestId('toast-region').textContent).toContain('Member added: prn:pgs:iam:::principal/x.');
  });

  it('without_the_capability_the_0_9_0_dialog_stays', async () => {
    const user = userEvent.setup();
    const missing: PaigasusError = { ...consoleError('x'), presentation: 'not-found', domain: ErrorDomain.IAM, reason: ErrorReason.NOT_FOUND, metadata: {}, transport: { kind: 'http', status: 404 } };
    const lookup = (): Promise<IamResult<PickerUser>> => Promise.resolve({ ok: false, error: missing });
    const search = (): Promise<IamResult<readonly PickerUser[]>> => Promise.resolve({ ok: true, value: [] });
    render(
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <ToastProvider>
          <AddMemberDialog nodePrn={TEAM_PRN} level="team" withRole canSearchAll={false} action={stubAction({ ok: true })} search={search} lookup={lookup} />
        </ToastProvider>
      </ZoneProvider>,
    );
    await user.click(screen.getByRole('button', { name: 'Add a member' }));
    await user.click(screen.getByLabelText('User'));
    await user.type(screen.getByLabelText('User'), 'nobody@example.com');
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));

    expect(await screen.findByText(/No user in this organization has this email, or this organization/)).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Invite' })).toBeNull();
  });

  it('cannot_close_while_the_add_runs_and_shows_the_refusal_inside', async () => {
    const user = userEvent.setup();
    let finish: (state: ActionState) => void = () => undefined;
    const action = vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => new Promise<ActionState>((resolve) => (finish = resolve)));
    mount(action);
    await open(user);
    await typePrn(user);
    await user.click(submit());
    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    const dialog = screen.getByRole('dialog', { name: 'Add a member' });

    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBe(dialog);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Close' }).disabled).toBe(true);
    for (const control of [screen.getByLabelText('User'), screen.getByRole('button', { name: 'Search for a user' }), screen.getByLabelText('Role'), submit()])
      expect(control.matches(':disabled')).toBe(true);

    // The first DOM state that shows the refusal must already let the user close the dialog.
    const atRefusal = readAtFirstShow('form-error', () => screen.getByRole<HTMLButtonElement>('button', { name: 'Close' }).disabled);
    finish({ ok: false, error: consoleError('role-not-given') });
    const error = await screen.findByTestId('form-error');
    expect(dialog.contains(error)).toBe(true);
    expect(atRefusal()).toBe(false);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('names_the_chosen_person_in_the_success_toast', async () => {
    const user = userEvent.setup();
    const anna: PickerUser = { prn: 'prn:pgs:iam:::principal/anna', displayName: 'Anna Smith', email: 'anna@example.com', status: 'active' };
    const search = (): Promise<IamResult<readonly PickerUser[]>> => Promise.resolve({ ok: true, value: [anna] });
    render(
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <ToastProvider>
          <AddMemberDialog nodePrn={TEAM_PRN} level="team" withRole canSearchAll={false} action={stubAction({ ok: true })} search={search} lookup={NEVER} />
        </ToastProvider>
      </ZoneProvider>,
    );
    await open(user);
    await user.click(screen.getByLabelText('User'));
    await user.type(screen.getByLabelText('User'), 'ann');
    await user.click(await screen.findByRole('option', { name: 'Anna Smith <anna@example.com>' }));
    await user.click(submit());
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(screen.getByTestId('toast-region').textContent).toContain('Member added: Anna Smith <anna@example.com>.');
  });
});
