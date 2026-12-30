// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The invite dialog (SMA-974 spec § 9.1). At the org level it holds only the invite form. At a team or project
// an org admin also gets "Someone in this organization". After "Make invite" the dialog shows the link view.
import { ToastProvider } from '@paigasus/ui';
import type { ReactNode } from 'react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState, IamResult } from '@paigasus/console-core';
import { ErrorDomain, ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import type { InviteLinkState } from '../../app/(console)/orgs/_members/commands';
import { InviteDialog } from '../../app/(console)/orgs/_members/invite-dialog';
import type { PickerUser } from '../../app/(console)/orgs/commands';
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

const ORG_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:org/0190a100-0000-7000-8000-0000000000e1';
const TEAM_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:team/0190a1b2-0000-7000-8000-0000000000e2';
const LINK = `https://console.example.com/iam/invite/${'A'.repeat(43)}`;
const MADE: InviteLinkState = { ok: true, link: LINK, email: 'anna@example.com', expiresAt: '2027-01-04T00:00:00.000Z' };

type Invite = (previous: InviteLinkState, form: FormData) => Promise<InviteLinkState>;
type Add = (previous: ActionState, form: FormData) => Promise<ActionState>;
type Search = (nodePrn: string, text: string, all: boolean) => Promise<IamResult<readonly PickerUser[]>>;
type Lookup = (nodePrn: string, email: string) => Promise<IamResult<PickerUser>>;

function inviteStub(result: InviteLinkState = MADE) {
  return vi.fn<Invite>(() => Promise.resolve(result));
}

function conflict(): PaigasusError {
  return {
    presentation: 'conflict',
    domain: ErrorDomain.IAM,
    reason: ErrorReason.INVITATION_ALREADY_EXISTS,
    rawReason: 'invitation-already-exists',
    rawDomain: 'iam.paigasus.io',
    message: 'IAM text that must never show',
    correlationId: 'corr-invite',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'http', status: 409 },
  };
}

const NEVER_SEARCH: Search = () => new Promise(() => undefined);
const NEVER_LOOKUP: Lookup = () => new Promise(() => undefined);

function mount(options: { readonly invite?: ReturnType<typeof inviteStub>; readonly level?: 'organization' | 'team'; readonly picker?: { readonly search?: Search } | null } = {}) {
  const { invite = inviteStub(), level = 'team', picker = null } = options;
  const add = vi.fn<Add>(() => Promise.resolve({ ok: true }));
  const orgPicker = picker === null ? null : { add, search: picker.search ?? NEVER_SEARCH, lookup: NEVER_LOOKUP };
  render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>
        <InviteDialog nodePrn={level === 'organization' ? ORG_PRN : TEAM_PRN} level={level} invite={invite} orgPicker={orgPicker} />
      </ToastProvider>
    </ZoneProvider>,
  );
  return { invite, add };
}

async function open(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(screen.getByRole('button', { name: 'Invite' }));
}

async function fill(user: ReturnType<typeof userEvent.setup>, email = 'anna@example.com'): Promise<void> {
  await user.type(screen.getByLabelText('Email'), email);
}

const makeInvite = (): HTMLElement => screen.getByRole('button', { name: 'Make invite' });

describe('InviteDialog', () => {
  it('opens_with_the_title_the_fields_and_the_hint', async () => {
    const user = userEvent.setup();
    mount();
    await open(user);

    expect(screen.getByRole('dialog', { name: 'Invite a person' })).toBeTruthy();
    expect(screen.getByLabelText('Email')).toBeTruthy();
    expect(screen.getByLabelText('Role')).toBeTruthy();
    expect(screen.getByRole('dialog').textContent).toContain('Paigasus sends no email. You get a link to send to the person.');
  });

  it('shows_only_the_invite_form_at_the_org_level', async () => {
    const user = userEvent.setup();
    mount({ level: 'organization' });
    await open(user);

    expect(screen.queryByRole('button', { name: 'Enter a PRN' })).toBeNull();
    expect(screen.queryByLabelText('User')).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.getByRole('button', { name: 'Make invite' })).toBeTruthy();
  });

  it('offers_the_org_member_choice_only_with_orgPicker', async () => {
    const user = userEvent.setup();
    mount({ picker: null });
    await open(user);
    expect(screen.queryByRole('radio', { name: 'Someone in this organization' })).toBeNull();
    cleanup();

    mount({ picker: {} });
    await open(user);
    expect(screen.getByRole('radio', { name: 'Someone in this organization' })).toBeTruthy();
    await user.click(screen.getByRole('radio', { name: 'Someone in this organization' }));
    expect(screen.getByRole('form', { name: 'Add member' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Make invite' })).toBeNull();
  });

  it('the_org_member_picker_never_searches_all_users', async () => {
    const user = userEvent.setup();
    const search = vi.fn<Search>(() => Promise.resolve({ ok: true, value: [] }));
    mount({ picker: { search } });
    await open(user);
    await user.click(screen.getByRole('radio', { name: 'Someone in this organization' }));
    await user.type(screen.getByLabelText('User'), 'ann');

    await waitFor(() => expect(search).toHaveBeenCalled());
    for (const call of search.mock.calls) expect(call[2]).toBe(false);
  });

  it('shows_the_link_view_after_make_invite', async () => {
    const user = userEvent.setup();
    const { invite } = mount();
    await open(user);
    await fill(user);
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(makeInvite());

    const dialog = await screen.findByRole('dialog');
    await waitFor(() => expect(dialog.textContent).toContain('Invite made'));
    expect(dialog.textContent).toContain('Send this link to anna@example.com. It works one time and expires on 4 Jan 2027.');
    expect(screen.getByRole<HTMLInputElement>('textbox', { name: 'Invite link' }).value).toBe(LINK);
    const form = invite.mock.calls[0]?.[1];
    expect(form?.get('inviteEmail')).toBe('anna@example.com');
    expect(form?.get('nodePrn')).toBe(TEAM_PRN);
    expect(form?.get('role')).toBe('admin');
  });

  it('keeps_the_link_view_open_for_Escape_and_closes_with_Done', async () => {
    const user = userEvent.setup();
    mount();
    await open(user);
    await fill(user);
    await user.click(makeInvite());
    await screen.findByRole('textbox', { name: 'Invite link' });

    await user.keyboard('{Escape}');
    expect(screen.getByRole('textbox', { name: 'Invite link' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Done' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.body.textContent).not.toContain(LINK);
  });

  it('starts_with_an_empty_form_after_Done', async () => {
    const user = userEvent.setup();
    mount();
    await open(user);
    await fill(user);
    await user.click(makeInvite());
    await user.click(await screen.findByRole('button', { name: 'Done' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    await open(user);

    expect(screen.getByLabelText<HTMLInputElement>('Email').value).toBe('');
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('member');
  });

  it('keeps_the_email_and_the_role_after_a_refused_invite', async () => {
    const user = userEvent.setup();
    const invite = inviteStub({ ok: false, error: conflict() });
    mount({ invite });
    await open(user);
    await fill(user);
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(makeInvite());

    await screen.findByTestId('form-error');
    expect(screen.getByLabelText<HTMLInputElement>('Email').value).toBe('anna@example.com');
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('admin');
    expect(screen.getByRole('dialog', { name: 'Invite a person' })).toBeTruthy();
  });

  it('maps_invitation_already_exists_to_its_text', async () => {
    const user = userEvent.setup();
    mount({ invite: inviteStub({ ok: false, error: conflict() }) });
    await open(user);
    await fill(user);
    await user.click(makeInvite());

    const error = await screen.findByTestId('form-error');
    expect(error.textContent).toContain('An invite for this email is open. Make a new link in the list.');
    expect(error.textContent).not.toContain('IAM text that must never show');
  });

  it('disables_the_two_choices_while_an_invite_runs', async () => {
    const user = userEvent.setup();
    let release: (state: InviteLinkState) => void = () => undefined;
    const invite = vi.fn<Invite>(() => new Promise<InviteLinkState>((resolve) => (release = resolve)));
    mount({ invite, picker: {} });
    await open(user);
    await fill(user);
    await user.click(makeInvite());
    await waitFor(() => expect(invite).toHaveBeenCalledTimes(1));
    expect(screen.getByRole('radio', { name: 'Someone in this organization' })).toHaveProperty('disabled', true);
    expect(screen.getByRole('radio', { name: 'Invite by email' })).toHaveProperty('disabled', true);
    release(MADE);
    expect(await screen.findByRole('button', { name: 'Done' })).toBeTruthy();
  });

  it('never_sends_a_link_back_as_the_previous_state_of_the_next_invite', async () => {
    const user = userEvent.setup();
    const invite = inviteStub();
    mount({ invite });
    await open(user);
    await fill(user);
    await user.click(makeInvite());
    await user.click(await screen.findByRole('button', { name: 'Done' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await open(user);
    await fill(user, 'bob@example.com');
    await user.click(makeInvite());

    await waitFor(() => expect(invite).toHaveBeenCalledTimes(2));
    expect(invite.mock.calls.map((call) => call[0])).toEqual([null, null]);
  });

  it('cannot_close_or_change_the_mode_while_an_org_member_is_added', async () => {
    const user = userEvent.setup();
    let finish: (state: ActionState) => void = () => undefined;
    const { add } = mount({ picker: {} });
    add.mockImplementation(() => new Promise<ActionState>((resolve) => (finish = resolve)));
    await open(user);
    await user.click(screen.getByRole('radio', { name: 'Someone in this organization' }));
    await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));
    await user.type(screen.getByLabelText('User'), 'prn:pgs:iam:::principal/x');
    await user.click(screen.getByRole('button', { name: 'Add member' }));
    await waitFor(() => expect(add).toHaveBeenCalledTimes(1));
    const dialog = screen.getByRole('dialog', { name: 'Invite a person' });

    await user.keyboard('{Escape}');
    expect(screen.queryByRole('dialog')).toBe(dialog);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Close' }).disabled).toBe(true);
    expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Invite by email' }).disabled).toBe(true);
    expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Someone in this organization' }).disabled).toBe(true);

    // The first DOM state that shows the refusal must already have the controls enabled.
    const atRefusal = readAtFirstShow('form-error', () => ({
      close: screen.getByRole<HTMLButtonElement>('button', { name: 'Close' }).disabled,
      byEmail: screen.getByRole<HTMLInputElement>('radio', { name: 'Invite by email' }).disabled,
      inOrg: screen.getByRole<HTMLInputElement>('radio', { name: 'Someone in this organization' }).disabled,
    }));
    finish({ ok: false, error: conflict() });
    const error = await screen.findByTestId('form-error');
    expect(dialog.contains(error)).toBe(true);
    expect(atRefusal()).toEqual({ close: false, byEmail: false, inOrg: false });
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('disables_the_invite_fields_while_an_invite_runs', async () => {
    const user = userEvent.setup();
    let release: (state: InviteLinkState) => void = () => undefined;
    const invite = vi.fn<Invite>(() => new Promise<InviteLinkState>((resolve) => (release = resolve)));
    mount({ invite });
    await open(user);
    await fill(user);
    await user.click(makeInvite());
    await waitFor(() => expect(invite).toHaveBeenCalledTimes(1));
    expect(screen.getByLabelText('Email').matches(':disabled')).toBe(true);
    expect(screen.getByLabelText('Role').matches(':disabled')).toBe(true);
    release(MADE);
    expect(await screen.findByRole('button', { name: 'Done' })).toBeTruthy();
  });
});
