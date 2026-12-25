// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The link view of an invite (SMA-974 spec § 9.1): the link shows once, with its email and expiry date.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Dialog, DialogContent } from '@paigasus/ui';
import { LinkView } from '../../app/(console)/orgs/_members/link-dialog';

afterEach(() => {
  cleanup();
});

const LINK = `https://console.example.com/iam/invite/${'A'.repeat(43)}`;

function view(onDone: () => void = () => {}) {
  return (
    <Dialog open>
      <DialogContent>
        <LinkView link={LINK} email="new@example.com" expiresAt="2027-01-02T00:00:00.000Z" onDone={onDone} />
      </DialogContent>
    </Dialog>
  );
}

describe('LinkView', () => {
  it('shows_the_title_the_text_and_the_link', () => {
    render(view());

    expect(screen.getByRole('dialog').textContent).toContain('Invite made');
    expect(screen.getByRole('dialog').textContent).toContain('Send this link to new@example.com. It works one time and expires on 2 Jan 2027.');
    expect(screen.getByRole<HTMLInputElement>('textbox', { name: 'Invite link' }).value).toBe(LINK);
    expect(screen.getByRole('dialog').textContent).toContain('You cannot see this link again. If you lose it, make a new link.');
  });

  it('copies_the_link_with_the_clipboard_and_says_Copied', async () => {
    const user = userEvent.setup();
    render(view());

    await user.click(screen.getByRole('button', { name: 'Copy' }));

    await waitFor(() => expect(screen.getByRole('button', { name: 'Copied' })).toBeTruthy());
    expect(await navigator.clipboard.readText()).toBe(LINK);
  });

  it('keeps_the_Copy_label_when_the_clipboard_refuses', async () => {
    const user = userEvent.setup();
    render(view());
    vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValueOnce(new Error('denied'));

    await user.click(screen.getByRole('button', { name: 'Copy' }));

    expect(screen.getByRole('button', { name: 'Copy' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Copied' })).toBeNull();
  });

  it('calls_onDone_with_the_Done_button', async () => {
    const user = userEvent.setup();
    const onDone = vi.fn();
    render(view(onDone));

    await user.click(screen.getByRole('button', { name: 'Done' }));

    expect(onDone).toHaveBeenCalledTimes(1);
  });
});
