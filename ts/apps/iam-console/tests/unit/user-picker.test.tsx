// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The user picker of "Add member" (SMA-928 spec § 6.2). `search` and `lookup` are fakes, and the
// 250 ms debounce runs on fake timers. The label test renders the real form, so it proves the
// label is wired to the field in both modes.
import { ToastProvider } from '@paigasus/ui';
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

function mount(search: Search, lookup: Lookup, canSearchAll = false, inviteAvailable = false) {
  return render(
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      <ToastProvider>
        <AttachMembershipForm nodePrn={TEAM_PRN} action={() => Promise.resolve({ ok: true })} canSearchAll={canSearchAll} search={search} lookup={lookup} inviteAvailable={inviteAvailable} />
      </ToastProvider>
    </ZoneProvider>,
  );
}

const NOT_FOUND_TEXT = 'No user in this organization has this email, or this organization, team or project no longer exists.';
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

  it.each([
    ['   ', 'ann@example.com'],
    ['  Ann Lee ', 'Ann Lee <ann@example.com>'],
  ])('labels a user with the name %j as %j, and keeps the choice', async (displayName, label) => {
    const user = typer();
    mount(
      vi.fn<Search>(() => ok([{ ...ANN, displayName }])),
      vi.fn<Lookup>(),
    );
    await enter(user, 'an');
    await settle();
    const option = screen.getByRole('option');
    expect(option.textContent).toBe(label);
    await user.click(option);
    expect(screen.getByLabelText<HTMLInputElement>('User').value).toBe(label);
    expect(hidden()).toBe(ANN.prn);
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
    expect(await screen.findByText('No user in this organization has this email, or this organization, team or project no longer exists.')).toBeTruthy();
  });

  it('names Invite for a person outside the organization only when the dialog offers it (SMA-974)', async () => {
    const hint = 'To add a person outside this organization, use Invite by email.';
    const miss = () => vi.fn<Lookup>(() => Promise.resolve(failure('not-found', ErrorReason.NOT_FOUND)));
    const user = typer();
    const withInvite = mount(
      vi.fn<Search>(() => ok([])),
      miss(),
      false,
      true,
    );
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    expect(await screen.findByText(new RegExp(hint))).toBeTruthy();
    withInvite.unmount();

    mount(
      vi.fn<Search>(() => ok([])),
      miss(),
      false,
      false,
    );
    await enter(user, 'nobody@example.com');
    await settle();
    await user.click(await screen.findByRole('option', { name: 'Find nobody@example.com' }));
    expect(await screen.findByText(NOT_FOUND_TEXT)).toBeTruthy();
    expect(screen.queryByText(new RegExp(hint))).toBeNull();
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

// The attach form after a refusal (SMA-974: ported from the SMA-930 invite tests, whose code stays in the form).
describe('AttachMembershipForm after a refused attach', () => {
  type Act = (previous: ActionState, form: FormData) => Promise<ActionState>;
  const refusedState: ActionState = { ok: false, error: failure('conflict', ErrorReason.DUPLICATE_MEMBERSHIP).error };

  function mountRefused() {
    const action = vi.fn<Act>(() => Promise.resolve(refusedState));
    const search = vi.fn<Search>((_node, text) => ok(text === 'ann' ? [ANN] : [ANNA]));
    render(
      <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
        <ToastProvider>
          <AttachMembershipForm nodePrn={TEAM_PRN} action={action} canSearchAll={false} search={search} lookup={vi.fn<Lookup>()} roleChoice={{ level: 'team' }} />
        </ToastProvider>
      </ZoneProvider>,
    );
    return action;
  }

  async function choose(user: ReturnType<typeof typer>, text: string, label: string): Promise<void> {
    await user.clear(screen.getByLabelText('User'));
    await enter(user, text);
    await settle();
    await user.click(await screen.findByRole('option', { name: label }));
    await settle(10);
  }

  it('hides_the_error_when_another_person_is_chosen_and_shows_it_again_for_the_first', async () => {
    const user = typer();
    mountRefused();
    await choose(user, 'ann', 'Ann Lee <ann@example.com>');
    await user.click(screen.getByRole('button', { name: 'Add member' }));
    expect(await screen.findByTestId('form-error')).toBeTruthy();

    // The same selection: the error stays, also after the form reset of React and a later render.
    await settle(10);
    expect(screen.getByTestId('form-error')).toBeTruthy();

    // Another person: the old error goes away.
    await choose(user, 'anna', 'Anna Ray <anna@example.com>');
    expect(screen.queryByTestId('form-error')).toBeNull();

    // The first person again: the error belongs to that selection, so it shows again.
    await choose(user, 'ann', 'Ann Lee <ann@example.com>');
    expect(screen.getByTestId('form-error')).toBeTruthy();
  });

  // The observer runs right after the commit that shows the error, before React runs a passive effect.
  it('shows_and_posts_the_chosen_role_from_the_first_moment_of_a_refused_attach', async () => {
    const user = typer();
    const action = mountRefused();
    await choose(user, 'ann', 'Ann Lee <ann@example.com>');
    await user.selectOptions(screen.getByLabelText('Role'), 'admin');
    const shown: string[] = [];
    const observer = new MutationObserver(() => {
      if (screen.queryByTestId('form-error') === null) return;
      observer.disconnect();
      shown.push(screen.getByLabelText<HTMLSelectElement>('Role').value);
      screen.getByRole('button', { name: 'Add member' }).click();
    });
    observer.observe(document.body, { childList: true, subtree: true });
    await user.click(screen.getByRole('button', { name: 'Add member' }));
    await vi.waitFor(() => {
      expect(action).toHaveBeenCalledTimes(2);
    });
    await settle(10);

    expect(shown).toEqual(['admin']);
    expect(action.mock.calls.map(([, form]) => form.get('role'))).toEqual(['admin', 'admin']);
  });
});
