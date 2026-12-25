// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The Accept form of the invite page (SMA-974 spec § 9.3, Review Focus 4 and 5). The form gets the action and
// the org name, never the token. It disables Accept while the action runs, shows the text of a refusal, reloads
// the page when the session ended, and goes to the node page on success. `window.location` cannot be replaced
// in jsdom, so the form goes through the small `browser` module, and the test mocks that module.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const browser = vi.hoisted(() => ({ assign: vi.fn(), reload: vi.fn() }));
vi.mock('../../app/(invite)/invite/[token]/browser', () => ({ browserLocation: browser }));

const { AcceptForm } = await import('../../app/(invite)/invite/[token]/accept-form');
type AcceptState = import('../../app/(invite)/invite/[token]/actions').AcceptState;

afterEach(() => {
  cleanup();
});

beforeEach(() => {
  browser.assign.mockReset();
  browser.reload.mockReset();
});

const accept = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Accept' });

describe('AcceptForm', () => {
  it('disables_accept_while_the_action_runs', async () => {
    let finish: (state: AcceptState) => void = () => undefined;
    const action = vi.fn(() => new Promise<AcceptState>((resolve) => (finish = resolve)));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    await waitFor(() => expect(accept().disabled).toBe(true));
    // A second click on the disabled button does not run the action again.
    await user.click(accept());
    expect(action).toHaveBeenCalledTimes(1);
    finish({ ok: false, reason: 'generic' });
    await waitFor(() => expect(accept().disabled).toBe(false));
  });

  it('a_second_accept_shows_the_invalid_text', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: false, reason: 'invitation-invalid' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    expect((await screen.findByRole('alert')).textContent).toBe('This link does not work. It was used, cancelled or replaced, or it is wrong. Ask the person who invited you for a new link.');
    // The link is dead: there is nothing to try again.
    expect(screen.queryByRole('button', { name: 'Accept' })).toBeNull();
    expect(browser.assign).not.toHaveBeenCalled();
  });

  it('a_refused_mismatch_shows_the_log_out_form_and_no_accept', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: false, reason: 'invitation-email-mismatch' }));
    const user = userEvent.setup();
    const { container } = render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    expect((await screen.findByRole('alert')).textContent).toContain('Log out and log in with the invited email.');
    expect(screen.getByRole('button', { name: 'Log out' })).toBeTruthy();
    expect(container.querySelector('form[method="post"][action="/iam/auth/logout"]')).not.toBeNull();
    expect(screen.queryByRole('button', { name: 'Accept' })).toBeNull();
  });

  it('uses the org name in the org membership text', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: false, reason: 'invitation-org-membership-required' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    expect((await screen.findByRole('alert')).textContent).toContain('Ask an admin of Acme to invite you to the organization first.');
  });

  it('a_missing_session_reloads_the_page', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: false, reason: 'relogin' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    await waitFor(() => expect(browser.reload).toHaveBeenCalledTimes(1));
    expect(browser.assign).not.toHaveBeenCalled();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('success_navigates_to_the_node_page', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: true, href: '/iam/orgs/0190a100-0000-7000-8000-00000000000a' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName={null} logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    await waitFor(() => expect(browser.assign).toHaveBeenCalledWith('/iam/orgs/0190a100-0000-7000-8000-00000000000a'));
    // The page stays until the browser leaves it, and Accept stays off.
    expect(accept().disabled).toBe(true);
    expect(browser.reload).not.toHaveBeenCalled();
  });

  it('keeps Accept for an error that a retry can fix', async () => {
    const action = vi.fn((): Promise<AcceptState> => Promise.resolve({ ok: false, reason: 'generic' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    expect((await screen.findByRole('alert')).textContent).toBe('Something went wrong. Try again.');
    expect(accept().disabled).toBe(false);
  });

  it('sends no field with the form', async () => {
    const action = vi.fn<(previous: AcceptState, form: FormData) => Promise<AcceptState>>(() => Promise.resolve({ ok: false, reason: 'generic' }));
    const user = userEvent.setup();
    render(<AcceptForm action={action} orgName="Acme" logOutAction="/iam/auth/logout" />);

    await user.click(accept());

    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    const form = action.mock.calls[0]?.[1];
    expect(form === undefined ? [] : [...form.keys()]).toEqual([]);
  });
});
