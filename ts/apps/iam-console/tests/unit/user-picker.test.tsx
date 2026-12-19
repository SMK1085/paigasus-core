// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The user picker of "Add member" (SMA-928 spec § 6.2). `search` and `lookup` are fakes, and the
// 250 ms debounce runs on fake timers. The label test renders the real form, so it proves the
// label is wired to the field in both modes.
import type { ReactNode } from 'react';
import { act, cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState, IamResult } from '@paigasus/console-core';
import { ErrorDomain, ErrorReason, type PaigasusError } from '@paigasus/sdk/errors/types';
import { AttachMembershipForm } from '../../app/_components/membership-form';
import type { PickerUser } from '../../app/(console)/orgs/commands';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

// cmdk's list measures itself with ResizeObserver in a mount effect, and jsdom has none
// (the same stub as ts/packages/paigasus-ui/tests/setup.ts).
class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;

const TEAM_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:team/0190a1b2-0000-7000-8000-0000000000e2';
const ANN: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a1', email: 'ann@example.com', displayName: 'Ann Lee', status: 'active' };
const ANNA: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a2', email: 'anna@example.com', displayName: 'Anna Ray', status: 'active' };

function failure(presentation: PaigasusError['presentation'], reason: ErrorReason | null): { ok: false; error: PaigasusError } {
  return {
    ok: false,
    error: {
      presentation,
      domain: ErrorDomain.IAM,
      reason,
      rawReason: 'raw',
      rawDomain: 'iam.paigasus.io',
      message: 'IAM text that must never show',
      correlationId: 'corr-picker',
      requestId: null,
      retryable: false,
      metadata: {},
      transport: { kind: 'grpc', code: 7 },
    } as PaigasusError,
  };
}

type Search = (nodePrn: string, text: string, all: boolean) => Promise<IamResult<readonly PickerUser[]>>;
type Lookup = (nodePrn: string, email: string) => Promise<IamResult<PickerUser>>;

function mount(search: Search, lookup: Lookup, canSearchAll = false) {
  return render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <AttachMembershipForm nodePrn={TEAM_PRN} action={() => Promise.resolve({ ok: true })} canSearchAll={canSearchAll} search={search} lookup={lookup} />
    </ZoneProvider>,
  );
}

const NOT_FOUND_TEXT = 'No user has this email, or this organization, team or project no longer exists.';
const ok = <T,>(value: T): Promise<IamResult<T>> => Promise.resolve({ ok: true, value });
const hidden = (): string => (document.querySelector('input[type="hidden"][name="principalPrn"]') as HTMLInputElement).value;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function typer() {
  return userEvent.setup({ delay: null });
}

/** Opens the list first, as a person does, then types. Typing into a closed list loses keys. */
async function enter(user: ReturnType<typeof typer>, text: string): Promise<void> {
  const input = screen.getByLabelText('User');
  await user.click(input);
  await user.type(input, text);
}

async function settle(ms = 300): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

describe('UserPicker', () => {
  it('does not search for one character', async () => {
    const user = typer();
    const search = vi.fn<Search>(() => ok([]));
    mount(search, vi.fn<Lookup>());
    await enter(user, 'a');
    await settle();
    expect(search).not.toHaveBeenCalled();
  });

  it('searches with all=true for a Root caller and all=false otherwise', async () => {
    const user = typer();
    const root = vi.fn<Search>(() => ok([]));
    const view = mount(root, vi.fn<Lookup>(), true);
    await enter(user, 'an');
    await settle();
    expect(root).toHaveBeenCalledWith(TEAM_PRN, 'an', true);
    view.unmount();

    const other = vi.fn<Search>(() => ok([]));
    mount(other, vi.fn<Lookup>(), false);
    await enter(user, 'an');
    await settle();
    expect(other).toHaveBeenCalledWith(TEAM_PRN, 'an', false);
  });

  it('a_late_answer_for_an_old_query_is_ignored', async () => {
    const user = typer();
    const resolvers = new Map<string, (value: IamResult<readonly PickerUser[]>) => void>();
    const search = vi.fn<Search>((_node, text) => new Promise((resolve) => resolvers.set(text, resolve)));
    mount(search, vi.fn<Lookup>());

    await enter(user, 'an');
    await settle();
    await enter(user, 'n');
    await settle();
    expect(search.mock.calls.map((call) => call[1])).toEqual(['an', 'ann']);

    await act(async () => {
      resolvers.get('ann')?.({ ok: true, value: [ANN] });
      await Promise.resolve();
    });
    await act(async () => {
      resolvers.get('an')?.({ ok: true, value: [ANNA] });
      await Promise.resolve();
    });

    expect(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' })).toBeTruthy();
    expect(screen.queryByRole('option', { name: 'Anna Ray <anna@example.com>' })).toBeNull();
  });

  it('offers Find <email> when an email has no search match, and selects the user on a lookup hit', async () => {
    const user = typer();
    const search = vi.fn<Search>(() => ok([]));
    const lookup = vi.fn<Lookup>(() => ok(ANN));
    mount(search, lookup);

    await enter(user, 'ann@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find ann@example.com' }));
    await settle(10);

    expect(lookup).toHaveBeenCalledWith(TEAM_PRN, 'ann@example.com');
    expect(hidden()).toBe(ANN.prn);
    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe('Ann Lee <ann@example.com>');
  });

  it('offers Find <email> when the search returns only a longer email that contains the text', async () => {
    const user = typer();
    const ELI: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a3', email: 'eli@corp.com', displayName: 'Eli Fox', status: 'active' };
    mount(
      vi.fn<Search>(() => ok([ELI])),
      vi.fn<Lookup>(),
    );

    await enter(user, 'li@corp.com');
    await settle();

    expect(await screen.findByRole('option', { name: 'Eli Fox <eli@corp.com>' })).toBeTruthy();
    expect(screen.getByRole('option', { name: 'Find li@corp.com' })).toBeTruthy();
  });

  it('offers no Find entry when a result has the typed email, compared without case', async () => {
    const user = typer();
    const LI: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000a4', email: 'Li@Corp.com', displayName: 'Li Wu', status: 'active' };
    mount(
      vi.fn<Search>(() => ok([LI])),
      vi.fn<Lookup>(),
    );

    await enter(user, 'li@corp.com');
    await settle();

    expect(await screen.findByRole('option', { name: 'Li Wu <Li@Corp.com>' })).toBeTruthy();
    expect(screen.queryByRole('option', { name: 'Find li@corp.com' })).toBeNull();
  });

  it('shows a not-found message on a lookup miss', async () => {
    const user = typer();
    const search = vi.fn<Search>(() => ok([]));
    const lookup = vi.fn<Lookup>(() => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND)));
    mount(search, lookup);

    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));

    expect(await screen.findByText(NOT_FOUND_TEXT)).toBeTruthy();
    expect(hidden()).toBe('');
  });

  it('says_the_organization_may_be_gone_on_a_not_found_lookup', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(() => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND))),
    );
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    expect(await screen.findByText('No user has this email, or this organization, team or project no longer exists.')).toBeTruthy();
  });

  it('a denied scoped search shows no results and still offers the email lookup', async () => {
    const user = typer();
    const search = vi.fn<Search>(() => Promise.resolve(failure('forbidden', ErrorReason.FORBIDDEN)));
    mount(search, vi.fn<Lookup>());

    await enter(user, 'ann@example.com');
    await settle();

    expect(await screen.findByRole('option', { name: 'Find ann@example.com' })).toBeTruthy();
    expect(screen.getAllByRole('option')).toHaveLength(1);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('the PRN toggle restores the text field with the label wired to it', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(),
    );
    await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));

    const field = screen.getByLabelText<HTMLInputElement>('User');
    expect(field.getAttribute('name')).toBe('principalPrn');
    expect(field.required).toBe(true);
    await user.type(field, 'prn:pgs:iam:::principal/x');
    expect(field.value).toBe('prn:pgs:iam:::principal/x');
  });

  it('shows a failure message, not "No results found.", when the search call rejects', async () => {
    const user = typer();
    const search = vi.fn<Search>(() => Promise.reject(new Error('network')));
    mount(search, vi.fn<Lookup>());
    await enter(user, 'ann');
    await settle();

    expect(await screen.findByText('The search failed. Try again.')).toBeTruthy();
    expect(screen.queryByText('No results found.')).toBeNull();
  });

  it('shows a failure message when the lookup call rejects', async () => {
    const user = typer();
    const lookup = vi.fn<Lookup>(() => Promise.reject(new Error('network')));
    mount(
      vi.fn<Search>(() => ok([])),
      lookup,
    );
    await enter(user, 'ann@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find ann@example.com' }));

    expect(await screen.findByText('The lookup failed. Try again.')).toBeTruthy();
  });

  it('a_late_lookup_does_not_replace_a_later_selection', async () => {
    const user = typer();
    const BOB: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000b1', email: 'bob@example.com', displayName: 'Bob Kim', status: 'active' };
    let finishLookup: (value: IamResult<PickerUser>) => void = () => {};
    const lookup = vi.fn<Lookup>(() => new Promise((resolve) => (finishLookup = resolve)));
    const search = vi.fn<Search>((_node, text) => ok(text === 'bob' ? [BOB] : []));
    mount(search, lookup);

    await enter(user, 'ann@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find ann@example.com' }));
    expect(lookup).toHaveBeenCalledTimes(1);

    await user.clear(screen.getByLabelText('User'));
    await enter(user, 'bob');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Bob Kim <bob@example.com>' }));
    expect(hidden()).toBe(BOB.prn);

    await act(async () => {
      finishLookup({ ok: true, value: ANN });
      await Promise.resolve();
    });
    await settle(10);
    expect(hidden()).toBe(BOB.prn);
    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe('Bob Kim <bob@example.com>');
  });

  it('a_late_lookup_failure_after_a_new_selection_shows_no_error', async () => {
    const user = typer();
    const BOB: PickerUser = { prn: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000b1', email: 'bob@example.com', displayName: 'Bob Kim', status: 'active' };
    let failLookup: (reason: Error) => void = () => {};
    const lookup = vi.fn<Lookup>(() => new Promise((_resolve, reject) => (failLookup = reject)));
    const search = vi.fn<Search>((_node, text) => ok(text === 'bob' ? [BOB] : []));
    mount(search, lookup);

    await enter(user, 'ann@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find ann@example.com' }));
    await user.clear(screen.getByLabelText('User'));
    await enter(user, 'bob');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Bob Kim <bob@example.com>' }));

    await act(async () => {
      failLookup(new Error('network'));
      await Promise.resolve();
    });
    await settle(10);
    expect(screen.queryByText('The lookup failed. Try again.')).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(hidden()).toBe(BOB.prn);
  });

  it('editing_the_text_after_a_choice_clears_the_chosen_user', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([ANN])),
      vi.fn<Lookup>(),
    );
    await enter(user, 'ann');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    expect(hidden()).toBe(ANN.prn);

    await user.type(screen.getByLabelText('User'), 'x');
    await settle();
    expect(hidden()).toBe('');
    // The typed text stays in the box. It does not vanish with the choice.
    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe('Ann Lee <ann@example.com>x');
  });

  it('keeps_the_typed_email_in_the_box_when_the_lookup_finds_no_user', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(() => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND))),
    );
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    await settle(10);

    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe('nobody@example.com');
    expect(hidden()).toBe('');
  });

  it('keeps_spaces_that_the_user_types_in_the_box', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(),
    );
    await enter(user, 'Ann Lee');
    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe('Ann Lee');
  });

  it('the_add_member_button_is_disabled_until_a_user_is_chosen_in_search_mode', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([ANN])),
      vi.fn<Lookup>(),
    );
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' });
    expect(button.disabled).toBe(true);

    await enter(user, 'ann');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    expect(button.disabled).toBe(false);

    await user.type(screen.getByLabelText('User'), 'x');
    await settle();
    expect(button.disabled).toBe(true);
  });

  it('the_add_member_button_is_enabled_in_prn_mode', async () => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(),
    );
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(true);
    await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));
    // The PRN field has `required`, so the browser blocks an empty submit.
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(false);
  });

  it('a_failed_lookup_after_editing_leaves_no_chosen_user', async () => {
    const user = typer();
    const lookup = vi.fn<Lookup>(() => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND)));
    mount(
      vi.fn<Search>((_node, text) => ok(text === 'ann' ? [ANN] : [])),
      lookup,
    );
    await enter(user, 'ann');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    expect(hidden()).toBe(ANN.prn);

    await user.clear(screen.getByLabelText('User'));
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    expect(await screen.findByText(NOT_FOUND_TEXT)).toBeTruthy();
    expect(hidden()).toBe('');
  });

  it('a_search_that_rejects_after_a_choice_shows_no_failure_next_to_the_chosen_user', async () => {
    const user = typer();
    const rejectors = new Map<string, (reason: Error) => void>();
    const search = vi.fn<Search>((_node, text) => (text === 'an' ? ok([ANN]) : new Promise((_resolve, reject) => rejectors.set(text, reject))));
    mount(search, vi.fn<Lookup>());

    await enter(user, 'an');
    await settle();
    // Type more: a second search starts and stays pending. Pick the old result before it answers.
    await enter(user, 'n');
    await settle();
    expect(search.mock.calls.map((call) => call[1])).toEqual(['an', 'ann']);
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    expect(hidden()).toBe(ANN.prn);

    await act(async () => {
      rejectors.get('ann')?.(new Error('network'));
      await Promise.resolve();
    });
    await settle(10);
    expect(screen.queryByText('The search failed. Try again.')).toBeNull();
    expect(hidden()).toBe(ANN.prn);
  });

  it('a_lookup_with_no_later_interaction_still_selects_its_result', async () => {
    const user = typer();
    let finishLookup: (value: IamResult<PickerUser>) => void = () => {};
    const lookup = vi.fn<Lookup>(() => new Promise((resolve) => (finishLookup = resolve)));
    mount(
      vi.fn<Search>(() => ok([])),
      lookup,
    );
    await enter(user, 'ann@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find ann@example.com' }));
    await act(async () => {
      finishLookup({ ok: true, value: ANN });
      await Promise.resolve();
    });
    await settle(10);
    expect(hidden()).toBe(ANN.prn);
  });
});

// SMA-930 spec § 9.1: the invite after a lookup miss. The form posts `inviteEmail` only for the email that
// the admin saw in the choice, and never together with `principalPrn`.
describe('UserPicker invite', () => {
  type Act = (previous: ActionState, form: FormData) => Promise<ActionState>;
  const MISS = 'No user has this email.';
  const HINT = 'The person gets access at the first login. Paigasus sends no email, so tell them to log in. The invite expires in 14 days.';
  const miss = (): Promise<IamResult<PickerUser>> => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND));

  function mountInvite(search: Search, lookup: Lookup, options: { readonly offered?: boolean; readonly withRole?: boolean; readonly result?: ActionState } = {}) {
    const { offered = true, withRole = true, result = { ok: true } } = options;
    const invite = vi.fn<Act>(() => Promise.resolve(result));
    const action = vi.fn<Act>(() => Promise.resolve({ ok: true }));
    const tree = (withInvite: boolean, withRoleMenu: boolean) => (
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <AttachMembershipForm
          nodePrn={TEAM_PRN}
          action={action}
          invite={withInvite ? invite : null}
          canSearchAll={false}
          search={search}
          lookup={lookup}
          roleChoice={withRoleMenu ? { level: 'team' } : null}
        />
      </ZoneProvider>
    );
    const view = render(tree(offered, withRole));
    // The same form with another `canInvite`: the refresh of a page that lost the role read.
    const rerenderWith = (withInvite: boolean, withRoleMenu: boolean): void => view.rerender(tree(withInvite, withRoleMenu));
    return { invite, action, rerenderWith };
  }

  const inviteField = (): HTMLInputElement | null => document.querySelector('input[type="hidden"][name="inviteEmail"]');
  const principalField = (): HTMLInputElement | null => document.querySelector('input[type="hidden"][name="principalPrn"]');

  async function missFor(user: ReturnType<typeof typer>, email: string): Promise<void> {
    await enter(user, email);
    await settle();
    await user.click(await screen.findByRole('option', { name: `Find ${email.trim()}` }));
    await settle(10);
  }

  it('offers_the_invite_after_a_lookup_miss', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, 'nobody@example.com');

    expect(await screen.findByText(MISS)).toBeTruthy();
    expect(screen.queryByText(NOT_FOUND_TEXT)).toBeNull();
    expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Invite nobody@example.com' }).checked).toBe(true);
    expect(inviteField()?.value).toBe('nobody@example.com');
    expect(principalField()).toBeNull();
    expect(screen.getByText(HINT)).toBeTruthy();
    const button = screen.getByRole<HTMLButtonElement>('button', { name: 'Invite' });
    expect(button.disabled).toBe(false);
    expect(screen.queryByRole('button', { name: 'Add member' })).toBeNull();
  });

  it('posts_the_trimmed_email_with_its_letter_case', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, '  New.Person@Example.com ');

    expect(screen.getByRole('radio', { name: 'Invite New.Person@Example.com' })).toBeTruthy();
    expect(inviteField()?.value).toBe('New.Person@Example.com');
  });

  it('does_not_offer_the_invite_without_canInvite', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
      { offered: false },
    );
    await missFor(user, 'nobody@example.com');

    expect(await screen.findByText(NOT_FOUND_TEXT)).toBeTruthy();
    expect(screen.queryByText(MISS)).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(inviteField()).toBeNull();
    expect(screen.queryByText(HINT)).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(true);
  });

  it('does_not_offer_the_invite_for_another_lookup_error', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(() => Promise.resolve(failure('forbidden', ErrorReason.FORBIDDEN))),
    );
    await missFor(user, 'nobody@example.com');
    expect(await screen.findByText('You do not have permission to do this.')).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(inviteField()).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(true);
    cleanup();

    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(() => Promise.reject(new Error('network'))),
    );
    await missFor(user, 'nobody@example.com');
    expect(await screen.findByText('The lookup failed. Try again.')).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(inviteField()).toBeNull();
  });

  it('drops_the_invite_when_the_email_is_edited', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, 'nobody@example.com');
    expect(inviteField()?.value).toBe('nobody@example.com');

    await user.type(screen.getByLabelText('User'), 'x');
    await settle();

    expect(inviteField()).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.queryByText(HINT)).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(true);
  });

  it('drops_the_invite_for_a_chosen_user_and_for_the_PRN_mode', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>((_node, text) => ok(text === 'ann' ? [ANN] : [])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, 'nobody@example.com');
    expect(inviteField()).not.toBeNull();

    await user.clear(screen.getByLabelText('User'));
    await enter(user, 'ann');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    expect(inviteField()).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(principalField()?.value).toBe(ANN.prn);
    expect(screen.getByRole('button', { name: 'Add member' })).toBeTruthy();

    await user.clear(screen.getByLabelText('User'));
    await missFor(user, 'nobody@example.com');
    expect(inviteField()?.value).toBe('nobody@example.com');
    await user.click(screen.getByRole('button', { name: 'Enter a PRN' }));
    expect(inviteField()).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.getByRole('button', { name: 'Add member' })).toBeTruthy();
    expect(screen.queryByText(HINT)).toBeNull();
  });

  it('ignores_a_late_lookup_miss_after_a_new_draft', async () => {
    const user = typer();
    let finishLookup: (value: IamResult<PickerUser>) => void = () => {};
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(() => new Promise((resolve) => (finishLookup = resolve))),
    );
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    await user.type(screen.getByLabelText('User'), 'x');

    await act(async () => {
      finishLookup(await miss());
      await Promise.resolve();
    });
    await settle(10);

    expect(inviteField()).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.queryByText(MISS)).toBeNull();
  });

  it('has_no_invite_without_the_role_menu', async () => {
    const user = typer();
    mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
      { withRole: false },
    );
    await missFor(user, 'nobody@example.com');

    expect(await screen.findByText(NOT_FOUND_TEXT)).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(inviteField()).toBeNull();
  });

  it('posts_the_invite_with_the_chosen_role_and_not_the_add_action', async () => {
    const user = typer();
    const { invite, action } = mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, 'nobody@example.com');
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    await settle(10);

    expect(invite).toHaveBeenCalledTimes(1);
    expect(action).not.toHaveBeenCalled();
    const form = invite.mock.calls[0]?.[1];
    expect(form?.get('inviteEmail')).toBe('nobody@example.com');
    expect(form?.get('nodePrn')).toBe(TEAM_PRN);
    expect(form?.get('role')).toBe('admin');
    expect(form?.has('principalPrn')).toBe(false);
  });

  it('keeps_the_role_and_the_email_after_a_refused_invite', async () => {
    const user = typer();
    const refused = { ok: false, error: failure('conflict', ErrorReason.INVITATION_ALREADY_EXISTS).error } as const;
    const { invite } = mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
      { result: refused },
    );
    await missFor(user, 'nobody@example.com');
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    await user.click(screen.getByRole('button', { name: 'Invite' }));

    expect(await screen.findByTestId('form-error')).toBeTruthy();
    expect(screen.getByLabelText<HTMLSelectElement>('Role').value).toBe('admin');
    expect(screen.getByRole<HTMLInputElement>('radio', { name: 'Invite nobody@example.com' }).checked).toBe(true);
    expect(inviteField()?.value).toBe('nobody@example.com');

    // The admin can try again with the same email and role.
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    await settle(10);
    expect(invite).toHaveBeenCalledTimes(2);
    expect(invite.mock.calls[1]?.[1].get('inviteEmail')).toBe('nobody@example.com');
    expect(invite.mock.calls[1]?.[1].get('role')).toBe('admin');
  });

  // The observer runs right after the commit that shows the error, before React runs a passive effect.
  it('shows_and_posts_the_chosen_role_from_the_first_moment_of_a_refused_invite', async () => {
    const user = typer();
    const refused = { ok: false, error: failure('conflict', ErrorReason.INVITATION_ALREADY_EXISTS).error } as const;
    const { invite } = mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
      { result: refused },
    );
    await missFor(user, 'nobody@example.com');
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    const shown: string[] = [];
    const observer = new MutationObserver(() => {
      if (screen.queryByTestId('form-error') === null) return;
      observer.disconnect();
      shown.push(screen.getByLabelText<HTMLSelectElement>('Role').value);
      screen.getByRole('button', { name: 'Invite' }).click();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    await vi.waitFor(() => {
      expect(invite).toHaveBeenCalledTimes(2);
    });
    await settle(10);

    expect(shown).toEqual(['admin']);
    expect(invite.mock.calls.map(([, form]) => form.get('role'))).toEqual(['admin', 'admin']);
  });

  it('drops_the_invite_and_disables_the_button_when_invites_become_unavailable', async () => {
    const user = typer();
    const { rerenderWith } = mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
    );
    await missFor(user, 'nobody@example.com');
    expect(inviteField()?.value).toBe('nobody@example.com');

    rerenderWith(false, false);
    await settle(10);

    expect(inviteField()).toBeNull();
    expect(screen.queryByRole('radio')).toBeNull();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add member' }).disabled).toBe(true);
  });

  it('keeps_the_invite_after_a_refusal_while_invites_stay_available', async () => {
    const user = typer();
    const refused = { ok: false, error: failure('conflict', ErrorReason.INVITATION_ALREADY_EXISTS).error } as const;
    const { rerenderWith } = mountInvite(
      vi.fn<Search>(() => ok([])),
      vi.fn<Lookup>(miss),
      { result: refused },
    );
    await missFor(user, 'nobody@example.com');
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    expect(await screen.findByTestId('form-error')).toBeTruthy();

    rerenderWith(true, true);
    await settle(10);

    expect(inviteField()?.value).toBe('nobody@example.com');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Invite' }).disabled).toBe(false);
  });

  it('hides_the_error_of_a_refused_invite_when_another_person_is_chosen_and_keeps_it_otherwise', async () => {
    const user = typer();
    const refused = { ok: false, error: failure('conflict', ErrorReason.INVITATION_ALREADY_EXISTS).error } as const;
    mountInvite(
      vi.fn<Search>((_node, text) => ok(text === 'ann' ? [ANN] : [])),
      vi.fn<Lookup>(miss),
      { result: refused },
    );
    await missFor(user, 'nobody@example.com');
    await user.click(screen.getByRole('button', { name: 'Invite' }));
    expect(await screen.findByTestId('form-error')).toBeTruthy();

    // The same selection: the error stays, also after the form reset of React and a later render.
    await settle(10);
    expect(screen.getByTestId('form-error')).toBeTruthy();

    // Another person: the old error goes away.
    await user.clear(screen.getByLabelText('User'));
    await enter(user, 'ann');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.com>' }));
    await settle(10);
    expect(screen.queryByTestId('form-error')).toBeNull();
  });
});
