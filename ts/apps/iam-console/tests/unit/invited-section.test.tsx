// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Invited" section of the Members page (SMA-930 spec § 9.2). The section holds the cancel state at its
// own root. A cancel that gives `not-found` removes the row with the refresh, so the text must live above the
// row: a row-level state would unmount with the row, and the admin would read nothing.
import { formatDate, ToastProvider } from '@paigasus/ui';
import type { ReactNode } from 'react';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { InvitedSection } from '../../app/(console)/orgs/_members/invited-section';
import type { InviteRow } from '../../app/(console)/orgs/_members/invites';
import type { InviteLinkState } from '../../app/(console)/orgs/_members/commands';
import { roleLabel } from '../../app/(console)/orgs/_members/roles';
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

const GONE = 'This invite no longer exists. It was cancelled, or the person has logged in.';
const PENDING: InviteRow = { id: 'inv-1', email: 'new@example.com', roleKey: 'org_member', expiresAt: '2027-01-02T00:00:00.000Z', status: 'pending', linkCreatedAt: null };
const LINKED: InviteRow = { id: 'inv-3', email: 'bob@example.com', roleKey: 'org_member', expiresAt: '2027-01-02T00:00:00.000Z', status: 'pending', linkCreatedAt: new Date().toISOString() };
const EXPIRED: InviteRow = { id: 'inv-2', email: 'old@example.com', roleKey: 'org_admin', expiresAt: '2026-01-02T00:00:00.000Z', status: 'expired', linkCreatedAt: null };
const OPEN = { rows: [PENDING, EXPIRED, LINKED], unavailable: false, truncated: false, canCancel: true, canRenew: true };
const LINK = `https://console.example.com/iam/invite/${'A'.repeat(43)}`;
const MADE: InviteLinkState = { ok: true, link: LINK, email: 'bob@example.com', expiresAt: '2027-01-02T00:00:00.000Z' };

type Invites = Parameters<typeof InvitedSection>[0]['invites'];
type Cancel = (previous: ActionState, form: FormData) => Promise<ActionState>;
type Renew = (previous: InviteLinkState, form: FormData) => Promise<InviteLinkState>;

function error(over: Partial<PaigasusError>): PaigasusError {
  return {
    presentation: 'generic',
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'IAM message',
    correlationId: 'corr-1',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'http', status: 500 },
    ...over,
  };
}
const goneError = (): PaigasusError => error({ presentation: 'not-found', message: GONE, metadata: { consoleRule: 'invite-gone' }, transport: { kind: 'http', status: 404 } });

function stub(result: ActionState = { ok: true }) {
  return vi.fn<Cancel>(() => Promise.resolve(result));
}

function renewStub(result: InviteLinkState = MADE) {
  return vi.fn<Renew>(() => Promise.resolve(result));
}

function tree(invites: Invites, cancel: Cancel, renew: Renew = renewStub()) {
  return (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>
        <InvitedSection invites={invites} cancel={cancel} renew={renew} />
      </ToastProvider>
    </ZoneProvider>
  );
}

describe('InvitedSection', () => {
  it('renders_nothing_for_no_capability_and_for_no_rows_with_no_notice', () => {
    const none = render(tree(null, stub()));
    expect(none.container.textContent).toBe('');
    none.unmount();

    const empty = render(tree({ ...OPEN, rows: [] }, stub()));
    expect(empty.container.textContent).toBe('');
  });

  it('shows_a_heading_column_headers_and_the_rows', () => {
    render(tree(OPEN, stub()));

    expect(screen.getByRole('heading', { name: 'Invited' })).toBeTruthy();
    expect(screen.getAllByRole('columnheader').map((cell) => cell.textContent)).toEqual(['Email', 'Role', 'Status', 'Link', 'Actions']);
    const pending = within(screen.getByRole('row', { name: /new@example.com/ }));
    expect(pending.getByText('Org member')).toBeTruthy();
    expect(pending.getByText('Expires 2 Jan 2027')).toBeTruthy();
    expect(within(screen.getByRole('row', { name: /old@example.com/ })).getByText('Expired')).toBeTruthy();
  });

  it('shows_the_link_column_for_each_row', () => {
    render(tree(OPEN, stub()));

    expect(within(screen.getByRole('row', { name: /new@example.com/ })).getByText('No link yet')).toBeTruthy();
    expect(within(screen.getByRole('row', { name: /bob@example.com/ })).getByText(`Made ${formatDate(LINKED.linkCreatedAt ?? '') ?? ''}`)).toBeTruthy();
    expect(within(screen.getByRole('row', { name: /old@example.com/ })).getByText('—')).toBeTruthy();
  });

  it('names_each_button_by_the_email', () => {
    render(tree(OPEN, stub()));

    expect(screen.getByRole('button', { name: 'Cancel invite for new@example.com' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Remove invite for old@example.com' })).toBeTruthy();
  });

  it('shows_no_button_without_canCancel', () => {
    render(tree({ ...OPEN, canCancel: false }, stub()));

    expect(screen.getAllByRole('row')).toHaveLength(4);
    expect(screen.queryByRole('button', { name: /invite for/ })).toBeNull();
    // The link buttons follow `canRenew`, not `canCancel`.
    expect(screen.getByRole('button', { name: 'Make link for new@example.com' })).toBeTruthy();
  });

  it('asks_for_a_confirmation_and_posts_the_id', async () => {
    const user = userEvent.setup();
    const cancel = stub();
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Cancel the invite for new@example.com?');
    expect(cancel).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole('button', { name: 'Cancel invite' }));

    await waitFor(() => expect(cancel).toHaveBeenCalledTimes(1));
    expect(cancel.mock.calls[0]?.[1].get('invitationId')).toBe('inv-1');
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  });

  it('asks_a_remove_confirmation_for_an_expired_row', async () => {
    const user = userEvent.setup();
    const cancel = stub();
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Remove invite for old@example.com' }));
    const dialog = screen.getByRole('alertdialog');
    expect(dialog.textContent).toContain('Remove the invite for old@example.com?');
    await user.click(within(dialog).getByRole('button', { name: 'Remove' }));

    await waitFor(() => expect(cancel).toHaveBeenCalledTimes(1));
    expect(cancel.mock.calls[0]?.[1].get('invitationId')).toBe('inv-2');
  });

  it('posts_nothing_when_the_admin_closes_the_dialog', async () => {
    const user = userEvent.setup();
    const cancel = stub();
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Keep invite' }));

    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(cancel).not.toHaveBeenCalled();
  });

  it('returns_the_focus_to_the_row_button_when_the_dialog_closes', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));

    const button = screen.getByRole('button', { name: 'Cancel invite for new@example.com' });
    await user.click(button);
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Keep invite' }));

    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it('returns_the_focus_to_the_heading_when_the_row_is_gone', async () => {
    const user = userEvent.setup();
    const cancel = stub({ ok: false, error: goneError() });
    const { rerender } = render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    // The refresh removes the row while the dialog is open.
    rerender(tree({ ...OPEN, rows: [EXPIRED, LINKED] }, cancel));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Invited' })));
  });

  it('keeps_the_not_found_text_after_the_refresh_removes_the_row', async () => {
    const user = userEvent.setup();
    const cancel = stub({ ok: false, error: goneError() });
    const { rerender } = render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel invite' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.getByRole('alert').textContent).toContain(GONE);

    // The refresh: the server renders the section again, now without the row.
    rerender(tree({ ...OPEN, rows: [EXPIRED, LINKED] }, cancel));
    expect(screen.queryByText('new@example.com')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain(GONE);
  });

  it('keeps_the_not_found_text_when_the_last_row_goes_away', async () => {
    const user = userEvent.setup();
    const cancel = stub({ ok: false, error: goneError() });
    const { rerender } = render(tree({ ...OPEN, rows: [PENDING] }, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel invite' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

    rerender(tree({ ...OPEN, rows: [] }, cancel));

    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.getByRole('alert').textContent).toContain(GONE);
  });

  it('shows_another_error_inside_the_dialog_and_keeps_it_open', async () => {
    const user = userEvent.setup();
    const cancel = stub({ ok: false, error: error({ presentation: 'forbidden', message: 'IAM message', transport: { kind: 'http', status: 403 } }) });
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    const dialog = screen.getByRole('alertdialog');
    // The first DOM state that shows the refusal must already let the user close the dialog.
    const closeDisabledAtRefusal = readAtFirstShow('form-error', () => within(dialog).getByRole<HTMLButtonElement>('button', { name: 'Keep invite' }).disabled);
    await user.click(within(dialog).getByRole('button', { name: 'Cancel invite' }));

    const alert = await within(dialog).findByTestId('form-error');
    expect(alert.textContent).not.toContain('IAM message');
    expect(screen.getByRole('alertdialog')).toBe(dialog);
    expect(closeDisabledAtRefusal()).toBe(false);
  });

  it('a_second_dialog_after_a_not_found_does_not_close_at_once', async () => {
    const user = userEvent.setup();
    const cancel = stub({ ok: false, error: goneError() });
    render(tree(OPEN, cancel));
    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel invite' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

    await user.click(screen.getByRole('button', { name: 'Remove invite for old@example.com' }));

    expect(screen.getByRole('alertdialog').textContent).toContain('Remove the invite for old@example.com?');
  });

  it('does_not_show_the_error_of_one_invite_in_the_dialog_of_another', async () => {
    const user = userEvent.setup();
    // A new result object for each call, as a real action gives.
    const cancel = vi.fn<Cancel>(() => Promise.resolve({ ok: false, error: error({ presentation: 'forbidden', transport: { kind: 'http', status: 403 } }) }));
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    const first = screen.getByRole('alertdialog');
    await user.click(within(first).getByRole('button', { name: 'Cancel invite' }));
    expect(await within(first).findByTestId('form-error')).toBeTruthy();
    await user.click(within(first).getByRole('button', { name: 'Keep invite' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

    await user.click(screen.getByRole('button', { name: 'Remove invite for old@example.com' }));
    const second = screen.getByRole('alertdialog');
    expect(second.textContent).toContain('Remove the invite for old@example.com?');
    expect(within(second).queryByTestId('form-error')).toBeNull();
    // An error of this dialog's own cancel still shows.
    await user.click(within(second).getByRole('button', { name: 'Remove' }));
    expect(await within(second).findByTestId('form-error')).toBeTruthy();
  });

  it('keeps_the_dialog_while_a_cancel_is_pending', async () => {
    const user = userEvent.setup();
    let finish: (result: ActionState) => void = () => {};
    const cancel = vi.fn<Cancel>(() => new Promise<ActionState>((resolve) => (finish = resolve)));
    render(tree(OPEN, cancel));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    const dialog = screen.getByRole('alertdialog');
    await user.click(within(dialog).getByRole('button', { name: 'Cancel invite' }));
    await waitFor(() => expect(cancel).toHaveBeenCalledTimes(1));

    expect(within(dialog).getByRole<HTMLButtonElement>('button', { name: 'Keep invite' }).disabled).toBe(true);
    await user.keyboard('{Escape}');
    expect(screen.getByRole('alertdialog')).toBe(dialog);
    expect(dialog.textContent).toContain('Cancel the invite for new@example.com?');

    // End the cancel, so that no action stays pending after the test.
    finish({ ok: true });
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  });

  it('does_not_open_the_dialog_of_a_removed_invite_when_a_new_row_comes', async () => {
    const user = userEvent.setup();
    const cancel = stub();
    const { rerender } = render(tree({ ...OPEN, rows: [PENDING] }, cancel));
    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    expect(screen.getByRole('alertdialog')).toBeTruthy();

    // The refresh removes the last row while the dialog is open. The section renders nothing.
    rerender(tree({ ...OPEN, rows: [] }, cancel));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    // A new invite arrives later.
    rerender(tree({ ...OPEN, rows: [LINKED] }, cancel));

    expect(screen.getByRole('row', { name: /bob@example.com/ })).toBeTruthy();
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('shows_make_link_for_a_row_without_a_link_and_no_confirmation', async () => {
    const user = userEvent.setup();
    const renew = renewStub();
    render(tree({ ...OPEN, rows: [PENDING] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));

    await waitFor(() => expect(renew).toHaveBeenCalledTimes(1));
    expect(renew.mock.calls[0]?.[1].get('invitationId')).toBe('inv-1');
    // No confirmation: the link view is the first dialog.
    const dialog = await screen.findByRole('dialog');
    expect(dialog.textContent).toContain('Invite made');
    expect(dialog.textContent).not.toContain('The old link stops working.');
  });

  it('asks_before_make_new_link_and_then_shows_the_link_view', async () => {
    const user = userEvent.setup();
    const renew = renewStub();
    render(tree({ ...OPEN, rows: [LINKED] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make new link for bob@example.com' }));
    const confirm = screen.getByRole('alertdialog');
    expect(confirm.textContent).toContain('The old link stops working.');
    expect(renew).not.toHaveBeenCalled();
    await user.click(within(confirm).getByRole('button', { name: 'Make new link' }));

    await waitFor(() => expect(renew).toHaveBeenCalledTimes(1));
    expect(renew.mock.calls[0]?.[1].get('invitationId')).toBe('inv-3');
    await waitFor(() => expect(screen.getByRole('textbox', { name: 'Invite link' })).toBeTruthy());
    expect(screen.getByRole<HTMLInputElement>('textbox', { name: 'Invite link' }).value).toBe(LINK);
    expect(screen.getByRole('dialog').textContent).toContain('Send this link to bob@example.com.');
  });

  it('posts_nothing_when_the_admin_closes_the_new_link_dialog', async () => {
    const user = userEvent.setup();
    const renew = renewStub();
    render(tree({ ...OPEN, rows: [LINKED] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make new link for bob@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel' }));

    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(renew).not.toHaveBeenCalled();
  });

  it('closes_the_link_view_with_Done_and_forgets_the_link', async () => {
    const user = userEvent.setup();
    render(tree({ ...OPEN, rows: [PENDING] }, stub(), renewStub()));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await screen.findByRole('dialog');
    await user.click(screen.getByRole('button', { name: 'Done' }));

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.body.textContent).not.toContain(LINK);
  });

  it('returns_the_focus_to_the_button_of_the_direct_Make_link_and_not_to_an_earlier_row', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));

    await user.click(screen.getByRole('button', { name: 'Remove invite for old@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Keep invite' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

    const make = screen.getByRole('button', { name: 'Make link for new@example.com' });
    await user.click(make);
    await user.click(await screen.findByRole('button', { name: 'Done' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    await waitFor(() => expect(document.activeElement).toBe(make));
  });

  it('keeps_the_link_view_open_for_a_click_outside_and_for_Escape_until_Done', async () => {
    const user = userEvent.setup();
    render(tree({ ...OPEN, rows: [PENDING] }, stub(), renewStub()));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await screen.findByRole('dialog');
    // Radix sets `pointer-events: none` on the body, so the click is sent as an event.
    fireEvent.pointerDown(document.body);
    await user.keyboard('{Escape}');

    expect(screen.getByRole('textbox', { name: 'Invite link' })).toBeTruthy();
  });

  it('hides_the_link_buttons_without_AttachMembership', () => {
    render(tree({ ...OPEN, canRenew: false }, stub()));

    expect(screen.queryByRole('button', { name: /Make (new )?link/ })).toBeNull();
    expect(screen.getByRole('button', { name: 'Cancel invite for new@example.com' })).toBeTruthy();
  });

  it('shows_make_new_link_for_an_expired_row_and_asks_before_it', async () => {
    const user = userEvent.setup();
    const renew = renewStub();
    render(tree({ ...OPEN, rows: [EXPIRED] }, stub(), renew));

    expect(screen.getByRole('button', { name: 'Remove invite for old@example.com' })).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Make new link for old@example.com' }));
    const confirm = screen.getByRole('alertdialog');
    expect(confirm.textContent).toContain('The old link stops working.');
    expect(renew).not.toHaveBeenCalled();
    await user.click(within(confirm).getByRole('button', { name: 'Make new link' }));

    await waitFor(() => expect(renew).toHaveBeenCalledTimes(1));
    expect(renew.mock.calls[0]?.[1].get('invitationId')).toBe('inv-2');
    await waitFor(() => expect(screen.getByRole('textbox', { name: 'Invite link' })).toBeTruthy());
  });

  it('never_sends_a_link_back_as_the_previous_state_of_the_next_renew', async () => {
    const user = userEvent.setup();
    const renew = renewStub();
    render(tree({ ...OPEN, rows: [PENDING, LINKED] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await user.click(await screen.findByRole('button', { name: 'Done' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(document.body.textContent).not.toContain(LINK);
    await user.click(screen.getByRole('button', { name: 'Make new link for bob@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Make new link' }));

    await waitFor(() => expect(renew).toHaveBeenCalledTimes(2));
    expect(renew.mock.calls.map((call) => call[0])).toEqual([null, null]);
  });

  it('shows_the_gone_text_when_the_invite_is_gone_and_keeps_it_after_the_refresh', async () => {
    const user = userEvent.setup();
    const renew = renewStub({ ok: false, error: goneError() });
    const { rerender } = render(tree({ ...OPEN, rows: [PENDING] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain(GONE));
    rerender(tree({ ...OPEN, rows: [] }, stub(), renew));

    expect(screen.getByRole('alert').textContent).toContain(GONE);
  });

  it('shows_another_renew_error_above_the_table', async () => {
    const user = userEvent.setup();
    const renew = renewStub({ ok: false, error: error({ presentation: 'forbidden', transport: { kind: 'http', status: 403 } }) });
    render(tree({ ...OPEN, rows: [PENDING] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));

    const alert = await screen.findByTestId('form-error');
    expect(alert.textContent).not.toContain('IAM message');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('shows_a_toast_after_a_cancel_and_moves_the_focus_to_the_heading', async () => {
    const user = userEvent.setup();
    const { rerender } = render(tree(OPEN, stub()));

    await user.click(screen.getByRole('button', { name: 'Cancel invite for new@example.com' }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel invite' }));

    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.getByTestId('toast-region').textContent).toContain('Invite cancelled.');
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Invited' })));
    rerender(tree({ ...OPEN, rows: [EXPIRED, LINKED] }, stub()));
    expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Invited' }));
  });

  it('shows_a_refused_new_link_in_the_dialog_and_no_toast', async () => {
    const user = userEvent.setup();
    const renew = renewStub({ ok: false, error: error({ presentation: 'forbidden', transport: { kind: 'http', status: 403 } }) });
    render(tree({ ...OPEN, rows: [LINKED] }, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make new link for bob@example.com' }));
    const dialog = screen.getByRole('alertdialog');
    // The first DOM state that shows the refusal must already let the user close the dialog.
    const closeDisabledAtRefusal = readAtFirstShow('form-error', () => within(dialog).getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled);
    await user.click(within(dialog).getByRole('button', { name: 'Make new link' }));

    expect(await within(dialog).findByTestId('form-error')).toBeTruthy();
    expect(screen.getByTestId('toast-region').textContent).toBe('');
    expect(closeDisabledAtRefusal()).toBe(false);
  });

  it.each([
    ['cancel', 'Cancel invite for new@example.com', 'Cancel invite', 'Keep invite'],
    ['renew', 'Make new link for bob@example.com', 'Make new link', 'Cancel'],
  ])('enables_the_dialog_with_the_failure_of_a_rejected_%s', async (_label, opener, confirm, close) => {
    const user = userEvent.setup();
    const reject = (): Promise<never> => Promise.reject(new Error('network'));
    render(tree(OPEN, vi.fn<Cancel>(reject), vi.fn<Renew>(reject)));

    await user.click(screen.getByRole('button', { name: opener }));
    const dialog = screen.getByRole('alertdialog');
    const closeDisabledAtFailure = readAtFirstShow('form-error', () => within(dialog).getByRole<HTMLButtonElement>('button', { name: close }).disabled);
    await user.click(within(dialog).getByRole('button', { name: confirm }));

    expect(await within(dialog).findByTestId('form-error')).toBeTruthy();
    expect(closeDisabledAtFailure()).toBe(false);
  });

  it('puts_no_link_in_a_toast', async () => {
    const user = userEvent.setup();
    render(tree({ ...OPEN, rows: [PENDING] }, stub(), renewStub()));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await screen.findByRole('textbox', { name: 'Invite link' });

    expect(screen.getByTestId('toast-region').textContent).not.toContain('/invite/');
  });

  it('sorts_by_email_and_by_expiry', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));
    const emails = (): string[] =>
      screen
        .getAllByRole('row')
        .slice(1)
        .map((row) => row.querySelector('td')?.textContent ?? '');

    await user.click(screen.getByRole('button', { name: 'Email' }));
    expect(emails()).toEqual(['bob@example.com', 'new@example.com', 'old@example.com']);
    expect(screen.getByRole('columnheader', { name: 'Email' }).getAttribute('aria-sort')).toBe('ascending');

    await user.click(screen.getByRole('button', { name: 'Status' }));
    expect(emails()[0]).toBe('old@example.com');
    expect(screen.getByRole('columnheader', { name: 'Status' }).getAttribute('aria-sort')).toBe('ascending');
    expect(screen.getByRole('columnheader', { name: 'Email' }).getAttribute('aria-sort')).toBeNull();
  });

  const emailsInOrder = (): string[] => screen.getAllByRole('row').flatMap((row) => row.querySelector('td')?.textContent ?? []);
  const sortButtons = (): (HTMLElement | null)[] => ['Email', 'Role', 'Status'].map((name) => screen.queryByRole('button', { name }));
  const groupBy = async (user: ReturnType<typeof userEvent.setup>, name: string): Promise<void> => {
    await user.selectOptions(screen.getByRole('combobox', { name: 'Group by' }), name);
  };

  it('a complete list has sort buttons for Email, Role and Status and a group select with Role and Status', () => {
    render(tree(OPEN, stub()));

    expect(sortButtons()).not.toContain(null);
    expect(screen.queryByRole('button', { name: 'Link' })).toBeNull();
    const select = screen.getByRole('combobox', { name: 'Group by' });
    expect(
      within(select)
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['No grouping', 'Role', 'Status']);
  });

  it('a cut list has no sort button and no group select', () => {
    render(tree({ ...OPEN, truncated: true }, stub()));

    expect(screen.getByRole('table', { name: 'Invited' })).toBeTruthy();
    expect(sortButtons()).toEqual([null, null, null]);
    expect(screen.queryByRole('combobox', { name: 'Group by' })).toBeNull();
  });

  it('a grouping by Status gives the groups "Status: Pending (n)" and "Status: Expired (n)"', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));

    await groupBy(user, 'Status');

    expect(screen.getByRole('button', { name: 'Status: Pending (2)' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Status: Expired (1)' })).toBeTruthy();
  });

  it('a grouping by Role uses the role label', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));

    await groupBy(user, 'Role');

    expect(screen.getByRole('button', { name: `Role: ${roleLabel('org_admin')} (1)` })).toBeTruthy();
    expect(screen.getByRole('button', { name: `Role: ${roleLabel('org_member')} (2)` })).toBeTruthy();
    expect(screen.queryByText(/org_admin/)).toBeNull();
  });

  it('an invite with no expiry date sorts last in both directions', async () => {
    const user = userEvent.setup();
    // The row with no date is first in the server order, so only a sort puts it last.
    const undated: InviteRow = { ...PENDING, id: 'inv-4', email: 'undated@example.com', expiresAt: '' };
    render(tree({ ...OPEN, rows: [undated, PENDING, EXPIRED] }, stub()));

    await user.click(screen.getByRole('button', { name: 'Status' }));
    expect(emailsInOrder()).toEqual(['old@example.com', 'new@example.com', 'undated@example.com']);
    await user.click(screen.getByRole('button', { name: 'Status' }));
    expect(emailsInOrder()).toEqual(['new@example.com', 'old@example.com', 'undated@example.com']);
  });

  it('the table has no filter input', () => {
    // More rows than the limit at which a table with a filter column shows its input.
    const rows = Array.from({ length: 12 }, (_, index): InviteRow => ({ ...PENDING, id: `inv-${String(index)}`, email: `person${String(index)}@example.com` }));
    render(tree({ ...OPEN, rows }, stub()));

    expect(screen.getAllByRole('row')).toHaveLength(13);
    expect(screen.queryByRole('searchbox')).toBeNull();
  });

  it('the focus returns to the opener of a row after a cancel dialog closes while the table is grouped', async () => {
    const user = userEvent.setup();
    render(tree(OPEN, stub()));
    await groupBy(user, 'Status');

    const button = screen.getByRole('button', { name: 'Cancel invite for bob@example.com' });
    await user.click(button);
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Keep invite' }));

    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it('shows_the_notices', () => {
    render(tree({ rows: [], unavailable: true, truncated: false, canCancel: true, canRenew: true }, stub()));
    expect(screen.getByRole('status').textContent).toBe('Invites are not available.');
    cleanup();

    render(tree({ ...OPEN, truncated: true }, stub()));
    expect(screen.getByRole('status').textContent).toBe('This list shows the first 1000 invites.');
  });

  // The answer comes while the dialog is open. Radix then hides the page from a screen reader, except
  // the elements with an explicit aria-live attribute. So the region of the answer must exist before.
  it.each([
    ['Cancel invite for new@example.com', 'Cancel invite'],
    ['Make new link for bob@example.com', 'Make new link'],
  ])('keeps_the_not_found_text_visible_to_a_screen_reader_after_%s', async (rowButton, confirm) => {
    const user = userEvent.setup();
    let finish: () => void = () => {};
    const gone = new Promise<{ ok: false; error: PaigasusError }>((resolve) => (finish = () => resolve({ ok: false, error: goneError() })));
    render(
      tree(
        OPEN,
        vi.fn<Cancel>(() => gone),
        vi.fn<Renew>(() => gone),
      ),
    );

    await user.click(screen.getByRole('button', { name: rowButton }));
    const region = screen.getByTestId('invited-results');
    expect(region.getAttribute('aria-live')).toBe('polite');
    expect(region.closest('[aria-hidden="true"]')).toBeNull();
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: confirm }));
    finish();

    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(within(region).getByRole('alert').textContent).toContain(GONE);
  });

  it('starts_no_second_action_while_a_direct_make_link_runs', async () => {
    const user = userEvent.setup();
    let finish: (result: InviteLinkState) => void = () => {};
    const renew = vi.fn<Renew>(() => new Promise<InviteLinkState>((resolve) => (finish = resolve)));
    render(tree(OPEN, stub(), renew));

    await user.click(screen.getByRole('button', { name: 'Make link for new@example.com' }));
    await waitFor(() => expect(renew).toHaveBeenCalledTimes(1));

    for (const name of ['Cancel invite for new@example.com', 'Cancel invite for bob@example.com', 'Remove invite for old@example.com', 'Make new link for bob@example.com']) {
      expect(screen.getByRole<HTMLButtonElement>('button', { name }).disabled, name).toBe(true);
    }

    // End the action, so that no action stays pending after the test.
    finish(null);
    await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel invite for new@example.com' }).disabled).toBe(false));
  });

  it.each([
    ['Cancel invite for bob@example.com', 'Cancel invite'],
    ['Make new link for bob@example.com', 'Make new link'],
  ])('gives_the_combined_pending_to_the_dialog_of_%s', async (rowButton, confirm) => {
    const user = userEvent.setup();
    let finish: (result: InviteLinkState) => void = () => {};
    const renew = vi.fn<Renew>(() => new Promise<InviteLinkState>((resolve) => (finish = resolve)));
    const cancel = stub();
    render(tree(OPEN, cancel, renew));
    // The dialog is modal, so the direct button is reached only by its element.
    const direct = screen.getByRole('button', { name: 'Make link for new@example.com' });

    await user.click(screen.getByRole('button', { name: rowButton }));
    fireEvent.click(direct);
    await waitFor(() => expect(renew).toHaveBeenCalledTimes(1));

    const button = within(screen.getByRole('alertdialog')).getByRole('button', { name: confirm });
    fireEvent.click(button);
    expect(renew).toHaveBeenCalledTimes(1);
    expect(cancel).not.toHaveBeenCalled();
    expect((button as HTMLButtonElement).disabled).toBe(true);

    finish(null);
    await waitFor(() => expect(button.getAttribute('aria-busy')).not.toBe('true'));
  });
});
