// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Model access for people" block in each state (SMA-676 spec § 5.1, § 7.2): disabled, denied,
// error, holders and candidates, empty, read-only, each truncation line, the not-a-member mark and its
// hiding, and the two forms carrying the right fields to their actions.
//
// Two controller rulings get their own tests here (F10 wording, controller review of task 11):
// - Copy only: a form that receives a failed result must show only the presentation's copy, never
//   IAM's message text, even when that text carries a marker unique to the test.
// - Remount: a `revalidatePath` follows every grant and revoke result, an error included. The error
//   text must stay visible after that revalidated render, because the form keeping it is not
//   remounted when its key (the grant id, or the candidate set) is unchanged.
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { ActionState } from '@paigasus/console-core';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { peopleModelAccessBlock } from '../../app/(console)/people-model-access/block';
import { PEOPLE_COPY, type PeopleModelAccessOk, type PeopleModelAccessView } from '../../app/(console)/people-model-access/view';

// An explicit type argument gives each mock its 2-argument arity (so `.mock.calls[0]?.[1]` below
// type-checks) without a named-but-unused parameter, which would trip @typescript-eslint/no-unused-vars
// — this repo's eslint config carries no `argsIgnorePattern: '^_'` (paigasus-sdk/tests/transport-wiring.test.ts).
const actions = vi.hoisted(() => ({
  grant: vi.fn<(previous: unknown, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: true as const })),
  revoke: vi.fn<(previous: unknown, form: FormData) => Promise<ActionState>>(() => Promise.resolve({ ok: true as const })),
}));
vi.mock('../../app/(console)/people-model-access/actions', () => ({ grantModelAccessAction: actions.grant, revokeModelAccessAction: actions.revoke }));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/0190a100-0000-7000-8000-00000000000a' }));

// cmdk's CommandList measures itself with ResizeObserver, which jsdom lacks (the same stub
// ts/packages/paigasus-ui/tests/setup.ts installs for its combobox tests).
beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  } as unknown as typeof ResizeObserver;
});
afterEach(() => {
  cleanup();
  actions.grant.mockClear();
  actions.revoke.mockClear();
});

const ORG = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';
const HOLDER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000d1';
const OUTSIDER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000d2';
const CANDIDATE = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000d3';
const GRANT_ID = '0190a1d4-0000-7000-8000-0000000000d4';
const ERROR: PaigasusError = {
  presentation: 'degraded',
  domain: null,
  reason: null,
  rawReason: null,
  rawDomain: null,
  message: 'IAM text that must never show',
  correlationId: 'corr-unit-people',
  requestId: null,
  retryable: true,
  metadata: {},
  transport: { kind: 'grpc', code: 14, codeName: 'Unavailable' },
};

/** The revoke control asks in the dialog. */
async function revoke(user: ReturnType<typeof userEvent.setup>, row: HTMLElement): Promise<void> {
  await user.click(within(row).getByRole('button', { name: /^Revoke / }));
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: PEOPLE_COPY.revoke }));
}

const people = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
const holders = (length: number) => Array.from({ length }, (_, index) => ({ grantId: `g${String(index)}`, principalPrn: `prn:p${String(index)}`, member: true }));

function ok(patch: Partial<PeopleModelAccessOk> = {}): PeopleModelAccessOk {
  return {
    kind: 'ok',
    orgPrn: ORG,
    readOnly: false,
    holders: [
      { grantId: GRANT_ID, principalPrn: HOLDER, member: true },
      { grantId: '0190a1d4-0000-7000-8000-0000000000d5', principalPrn: OUTSIDER, member: false },
    ],
    candidates: [{ principalPrn: CANDIDATE }],
    flags: { canGrant: true, canRevoke: true, grantsTruncated: false, membersTruncated: false },
    ...patch,
  };
}

async function block(view: PeopleModelAccessView): Promise<ReactElement> {
  return (
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <ToastProvider>{await peopleModelAccessBlock({ view })}</ToastProvider>
    </ZoneProvider>
  );
}

describe('peopleModelAccessBlock', () => {
  it.each<[string, PeopleModelAccessView]>([
    ['disabled', { kind: 'disabled' }],
    ['denied', { kind: 'denied' }],
    ['error', { kind: 'error', error: ERROR }],
    ['ok', ok()],
  ])('is one card that the section title names (%s)', async (_kind, view) => {
    render(await block(view));
    const region = screen.getByRole('region', { name: PEOPLE_COPY.title });
    expect(region.getAttribute('data-testid')).toBe('people-model-access');
    expect(region.getAttribute('data-slot')).toBe('card');
  });

  it('shows the disabled line (D15)', async () => {
    render(await block({ kind: 'disabled' }));
    expect(screen.getByTestId('people-model-access-disabled').textContent).toBe(PEOPLE_COPY.disabled);
    expect(screen.getByRole('heading', { name: PEOPLE_COPY.title })).toBeDefined();
  });

  it('shows the denied line', async () => {
    render(await block({ kind: 'denied' }));
    expect(screen.getByTestId('people-model-access-denied').textContent).toBe(PEOPLE_COPY.denied);
  });

  it('shows the section error, never IAM’s message', async () => {
    render(await block({ kind: 'error', error: ERROR }));
    expect(screen.getByTestId('section-error')).toBeDefined();
    expect(screen.queryByText('IAM text that must never show')).toBeNull();
  });

  it('lists holders with the not-a-member mark, and a Revoke per row', async () => {
    render(await block(ok()));
    const rows = screen.getAllByTestId('people-holder-row');
    expect(rows.map((row) => row.getAttribute('data-principal'))).toEqual([HOLDER, OUTSIDER]);
    expect(within(rows[0] as HTMLElement).queryByTestId('people-not-member')).toBeNull();
    expect(within(rows[1] as HTMLElement).getByTestId('people-not-member').textContent).toBe(PEOPLE_COPY.notMember);
    expect(within(rows[0] as HTMLElement).getByRole('button', { name: `${PEOPLE_COPY.revoke} ${HOLDER}` })).toBeDefined();
  });

  it('hides the mark when the member list is truncated (member: null), and shows both truncation lines', async () => {
    render(await block(ok({ holders: [{ grantId: GRANT_ID, principalPrn: HOLDER, member: null }], flags: { canGrant: true, canRevoke: true, grantsTruncated: true, membersTruncated: true } })));
    expect(screen.queryByTestId('people-not-member')).toBeNull();
    expect(screen.getByTestId('people-grants-truncated').textContent).toBe(PEOPLE_COPY.grantsTruncated);
    expect(screen.getByTestId('people-members-truncated').textContent).toBe(PEOPLE_COPY.membersTruncated);
  });

  it('shows the empty states', async () => {
    render(await block(ok({ holders: [], candidates: [] })));
    expect(screen.getByRole('heading', { level: 3, name: PEOPLE_COPY.noHolders })).toBeDefined();
    expect(screen.getByText(PEOPLE_COPY.noCandidates)).toBeDefined();
    expect(screen.queryByRole('combobox')).toBeNull();
  });

  it('is read-only: a note, and no control', async () => {
    render(await block(ok({ readOnly: true, flags: { canGrant: false, canRevoke: false, grantsTruncated: false, membersTruncated: false } })));
    expect(screen.getByTestId('people-read-only').textContent).toBe(PEOPLE_COPY.readOnly);
    expect(screen.queryByRole('button', { name: /^Revoke / })).toBeNull();
    expect(screen.queryByRole('button', { name: PEOPLE_COPY.grant })).toBeNull();
  });

  it('grants the chosen candidate at the org', async () => {
    const user = userEvent.setup();
    render(await block(ok()));
    await user.click(within(screen.getByTestId('people-grant-form')).getByRole('combobox'));
    await user.click(await screen.findByRole('option', { name: CANDIDATE }));
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.grant }));
    expect(actions.grant).toHaveBeenCalledTimes(1);
    const form = actions.grant.mock.calls[0]?.[1];
    expect(form?.get('principalPrn')).toBe(CANDIDATE);
    expect(form?.get('orgPrn')).toBe(ORG);
  });

  it('needs the confirm step before it revokes (a single click does not call the action)', async () => {
    const user = userEvent.setup();
    render(await block(ok()));
    await user.click(screen.getByRole('button', { name: `${PEOPLE_COPY.revoke} ${HOLDER}` }));
    expect(actions.revoke).not.toHaveBeenCalled();
    expect(screen.getByRole('alertdialog').textContent).toContain(HOLDER);
  });

  it('puts the focus back on the Revoke button after a cancel', async () => {
    const user = userEvent.setup();
    render(await block(ok()));
    const opener = screen.getByRole('button', { name: `${PEOPLE_COPY.revoke} ${HOLDER}` });
    await user.click(opener);
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    await waitFor(() => {
      expect(document.activeElement).toBe(opener);
    });
    expect(actions.revoke).not.toHaveBeenCalled();
  });

  it('closes the dialog, shows a toast and moves the focus to the section after a revoke', async () => {
    const user = userEvent.setup();
    render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    expect(screen.getByTestId('toast-region').textContent).toContain(PEOPLE_COPY.revoked);
    expect(document.activeElement).not.toBe(document.body);
  });

  it('shows an unknown result in the dialog', async () => {
    const user = userEvent.setup();
    actions.revoke.mockRejectedValueOnce(new Error('network'));
    render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    expect(await within(screen.getByRole('alertdialog')).findByRole('alert')).toBeDefined();
    expect(screen.getByTestId('toast-region').textContent).toBe('');
  });

  it('sorts by person and filters a long list', async () => {
    const user = userEvent.setup();
    render(await block(ok({ holders: holders(11).reverse() })));
    expect(people()[0]).toBe('prn:p10');
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.columnPerson }));
    expect(people()[0]).toBe('prn:p0');
    await user.type(screen.getByRole('searchbox', { name: PEOPLE_COPY.filter }), 'p10');
    expect(people()).toEqual(['prn:p10']);
  });

  it('groups and sorts by membership, and says "Not known" for a cut member list', async () => {
    const user = userEvent.setup();
    const member = (principalPrn: string, value: boolean | null) => ({ grantId: principalPrn, principalPrn, member: value });
    render(await block(ok({ holders: [member('prn:unknown', null), member('prn:outside', false), member('prn:member', true)] })));
    const header = () => screen.getByRole('button', { name: 'Membership' });
    await user.click(header());
    expect(people()).toEqual(['prn:member', 'prn:outside', 'prn:unknown']);
    await user.click(header());
    expect(people()).toEqual(['prn:outside', 'prn:member', 'prn:unknown']);

    const select = screen.getByLabelText<HTMLSelectElement>('Group people by');
    expect([...select.options].map((option) => option.textContent)).toEqual(['No grouping', 'Membership']);
    await user.selectOptions(select, 'Membership');
    for (const group of ['Member', PEOPLE_COPY.notMember, 'Not known']) expect(screen.getByRole('button', { name: `Membership: ${group} (1)` })).toBeDefined();
    expect(screen.queryByText(/Membership: None/)).toBeNull();
  });

  it('has no sort, no filter and no group control for a cut list', async () => {
    render(await block(ok({ holders: holders(60), flags: { canGrant: true, canRevoke: true, grantsTruncated: true, membersTruncated: false } })));
    expect(screen.queryByRole('searchbox')).toBeNull();
    expect(screen.queryByRole('button', { name: PEOPLE_COPY.columnPerson })).toBeNull();
    expect(screen.queryByLabelText('Group people by')).toBeNull();
    expect(screen.getAllByTestId('people-holder-row')).toHaveLength(60);
    expect(screen.queryByRole('navigation')).toBeNull();
  });

  it('disables each Revoke while a revoke runs', async () => {
    const user = userEvent.setup();
    let end: (state: ActionState) => void = () => undefined;
    actions.revoke.mockReturnValueOnce(
      new Promise<ActionState>((resolve) => {
        end = resolve;
      }),
    );
    render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    // The open dialog hides the page from the accessibility tree.
    for (const person of [HOLDER, OUTSIDER]) expect(screen.getByRole<HTMLButtonElement>('button', { name: `${PEOPLE_COPY.revoke} ${person}`, hidden: true }).disabled).toBe(true);
    // An action that stays open also holds the transitions of the later tests.
    await act(async () => {
      end({ ok: true });
      await Promise.resolve();
    });
  });

  it('has the name of its card', async () => {
    render(await block(ok()));
    expect(screen.getByRole('table', { name: 'Model access for people' })).toBeDefined();
  });

  it('keeps the chosen person after a refused grant', async () => {
    const user = userEvent.setup();
    actions.grant.mockResolvedValueOnce({ ok: false, error: ERROR });
    render(await block(ok()));
    await user.click(within(screen.getByTestId('people-grant-form')).getByRole('combobox'));
    await user.click(await screen.findByRole('option', { name: CANDIDATE }));
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.grant }));
    await screen.findByTestId('form-error');
    expect(within(screen.getByTestId('people-grant-form')).getByRole<HTMLInputElement>('combobox').value).toBe(CANDIDATE);
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.grant }));
    expect(actions.grant.mock.calls[1]?.[1].get('principalPrn')).toBe(CANDIDATE);
  });

  it('revokes with the principal, the org and the grant id of the row', async () => {
    const user = userEvent.setup();
    render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    const form = actions.revoke.mock.calls[0]?.[1];
    expect([form?.get('principalPrn'), form?.get('orgPrn'), form?.get('grantId')]).toEqual([HOLDER, ORG, GRANT_ID]);
  });

  it('shows only the presentation copy for a failed grant, never IAM’s message (copy-only ruling)', async () => {
    const user = userEvent.setup();
    actions.grant.mockResolvedValueOnce({ ok: false, error: { ...ERROR, message: 'MARKER-GRANT-DO-NOT-SHOW' } });
    render(await block(ok()));
    await user.click(within(screen.getByTestId('people-grant-form')).getByRole('combobox'));
    await user.click(await screen.findByRole('option', { name: CANDIDATE }));
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.grant }));
    expect(await screen.findByTestId('form-error')).toBeDefined();
    expect(screen.queryByText('MARKER-GRANT-DO-NOT-SHOW')).toBeNull();
  });

  it('shows only the presentation copy for a failed revoke, never IAM’s message (copy-only ruling)', async () => {
    const user = userEvent.setup();
    actions.revoke.mockResolvedValueOnce({ ok: false, error: { ...ERROR, message: 'MARKER-REVOKE-DO-NOT-SHOW' } });
    render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    expect(await within(screen.getByRole('alertdialog')).findByTestId('form-error')).toBeDefined();
    expect(screen.queryByText('MARKER-REVOKE-DO-NOT-SHOW')).toBeNull();
  });

  it('keeps the grant form error across a revalidated render with the same candidates (remount ruling)', async () => {
    const user = userEvent.setup();
    actions.grant.mockResolvedValueOnce({ ok: false, error: ERROR });
    const { rerender } = render(await block(ok()));
    await user.click(within(screen.getByTestId('people-grant-form')).getByRole('combobox'));
    await user.click(await screen.findByRole('option', { name: CANDIDATE }));
    await user.click(screen.getByRole('button', { name: PEOPLE_COPY.grant }));
    expect(await screen.findByTestId('form-error')).toBeDefined();

    // The action's revalidatePath re-renders the server tree. The candidates are unchanged (the
    // grant failed), so GrantForm's key is unchanged, and its useActionState result survives.
    await act(async () => {
      rerender(await block(ok()));
    });

    expect(screen.getByTestId('form-error')).toBeDefined();
  });

  it('keeps the revoke refusal across a revalidated render (the dialog is outside the rows)', async () => {
    const user = userEvent.setup();
    actions.revoke.mockResolvedValueOnce({ ok: false, error: ERROR });
    const { rerender } = render(await block(ok()));
    await revoke(user, screen.getAllByTestId('people-holder-row')[0] as HTMLElement);
    expect(await within(screen.getByRole('alertdialog')).findByTestId('form-error')).toBeDefined();

    await act(async () => {
      rerender(await block(ok()));
    });

    expect(within(screen.getByRole('alertdialog')).getByTestId('form-error')).toBeDefined();
  });
});
