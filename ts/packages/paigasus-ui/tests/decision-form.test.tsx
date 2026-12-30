// SPDX-License-Identifier: Apache-2.0
//
// The decision form (SMA-795, SMA-799): two submit buttons, both disabled while the action runs, a
// result that replaces the form, hidden fields from the caller and a failure tail from the caller.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { APPROVAL_COPY, DecisionForm, type ApprovalView, type DecideState } from '../src/index';

afterEach(() => {
  cleanup();
});

const T = `v1.${'A'.repeat(43)}.${'b-_'.repeat(14)}c`;

const VIEW: ApprovalView = {
  agentName: 'mailer',
  tool: 'send_email',
  prompt: 'Send?',
  displayArgs: '{}',
  displayArgsTruncated: false,
  argsHash: 'ab'.repeat(32),
  expiresAt: '2026-12-18T10:00:00Z',
  state: 'decided',
  decision: 'approve',
  decidedAt: '2026-12-15T09:00:00Z',
};

type Action = (previous: DecideState, form: FormData) => Promise<DecideState>;

function renderForm(action: Action, extra: Partial<Parameters<typeof DecisionForm>[0]> = {}) {
  return render(<DecisionForm fields={{ token: T }} action={action} {...extra} />);
}

describe('DecisionForm', () => {
  it('points both buttons at the description that the caller names, and keeps their names', () => {
    render(
      <>
        <p id="what">The request of mailer</p>
        <DecisionForm fields={{ token: T }} action={() => Promise.resolve(null)} describedBy="what" />
      </>,
    );
    for (const name of ['Approve', 'Deny']) {
      const button = screen.getByRole('button', { name });
      expect(button.getAttribute('aria-describedby')).toBe('what');
    }
    expect(screen.getByRole('button', { name: 'Approve' })).toHaveAccessibleDescription('The request of mailer');
  });

  it('sets no aria-describedby when the caller names none', () => {
    renderForm(() => Promise.resolve(null));
    expect(screen.getByRole('button', { name: 'Approve' }).hasAttribute('aria-describedby')).toBe(false);
    expect(screen.getByRole('button', { name: 'Deny' }).hasAttribute('aria-describedby')).toBe(false);
  });

  it('shows two buttons and the hidden token', () => {
    const { container } = renderForm(() => Promise.resolve(null));

    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).value).toBe('approve');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Deny' }).value).toBe('deny');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).name).toBe('decision');
    expect(container.querySelector<HTMLInputElement>('input[type="hidden"][name="token"]')?.value).toBe(T);
    expect(container.querySelector('[data-testid="approval-decision"]')).not.toBeNull();
  });

  it('disables both buttons from outside, for example until hydration', () => {
    renderForm(() => Promise.resolve(null), { disabled: true });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).disabled).toBe(true);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Deny' }).disabled).toBe(true);
  });

  it('shows the approver client text, and never the recorded text, for a refused decision', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve<DecideState>({ kind: 'failure', failure: 'approver-client-required', correlationId: null }));
    await user.click(screen.getByRole('button', { name: 'Approve' }));
    expect(await screen.findByText(APPROVAL_COPY.approverClientRequired)).toBeTruthy();
    expect(screen.queryByText(APPROVAL_COPY.recordedApprove)).toBeNull();
    expect(screen.queryByTestId('approval-outcome')).toBeNull();
  });

  it('renders one hidden input for each field', () => {
    const { container } = renderForm(() => Promise.resolve(null), { fields: { approvalId: 'ap-1', inbox: 'ib-9' } });

    const hidden = [...container.querySelectorAll<HTMLInputElement>('input[type="hidden"]')].map((input) => [input.name, input.value]);
    expect(hidden).toEqual([
      ['approvalId', 'ap-1'],
      ['inbox', 'ib-9'],
    ]);
  });

  it('sends the pressed decision and every hidden field to the action', async () => {
    const user = userEvent.setup();
    const action = vi.fn<Action>(() => Promise.resolve(null));
    renderForm(action, { fields: { token: T, second: 'two' } });

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    const data = action.mock.calls[0]?.[1];
    expect(data?.get('decision')).toBe('deny');
    expect(data?.get('token')).toBe(T);
    expect(data?.get('second')).toBe('two');
  });

  it('refuses a field named decision, so a caller cannot override a button', () => {
    const bad = { decision: 'approve' } as unknown as Parameters<typeof DecisionForm>[0]['fields'];
    const spy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    expect(() => renderForm(() => Promise.resolve(null), { fields: bad })).toThrow(/decision/);
    spy.mockRestore();
  });

  it('refuses a field named decision at the type level', () => {
    // @ts-expect-error A field named "decision" is not allowed.
    const bad: Parameters<typeof DecisionForm>[0]['fields'] = { decision: 'approve' };
    expect(bad).toBeDefined();
  });

  it('both buttons are disabled while the action runs', async () => {
    const user = userEvent.setup();
    let release: (state: DecideState) => void = () => undefined;
    const action = (): Promise<DecideState> => new Promise((resolve) => (release = resolve));
    renderForm(action);

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    await waitFor(() => expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).disabled).toBe(true));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Deny' }).disabled).toBe(true);
    release(null);
  });

  it.each([
    ['Approve', 'Deny'],
    ['Deny', 'Approve'],
  ] as const)('only the pressed button %s is pending while the action runs', async (pressed, other) => {
    const user = userEvent.setup();
    let release: (state: DecideState) => void = () => undefined;
    renderForm(() => new Promise<DecideState>((resolve) => (release = resolve)));

    await user.click(screen.getByRole('button', { name: pressed }));

    await waitFor(() => expect(screen.getByRole('button', { name: pressed })).toHaveAttribute('aria-busy', 'true'));
    expect(screen.getByRole('button', { name: pressed })).toBeDisabled();
    expect(screen.getByRole('button', { name: other })).toBeDisabled();
    expect(screen.getByRole('button', { name: other })).not.toHaveAttribute('aria-busy');
    release(null);
  });

  it('shows Approve as the primary button and Deny as the secondary button, both type submit', () => {
    renderForm(() => Promise.resolve(null));
    const approve = screen.getByRole('button', { name: 'Approve' });
    const deny = screen.getByRole('button', { name: 'Deny' });
    expect(approve).toHaveClass('bg-primary');
    expect(deny).toHaveClass('border-input');
    expect(deny).not.toHaveClass('bg-primary');
    expect(approve).toHaveAttribute('type', 'submit');
    expect(deny).toHaveAttribute('type', 'submit');
  });

  it.each([
    ['approve', APPROVAL_COPY.recordedApprove],
    ['deny', APPROVAL_COPY.recordedDeny],
  ] as const)('the %s result replaces the buttons', async (decision, copy) => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'recorded', approval: { ...VIEW, decision } }));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(copy)).toBeDefined();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it.each([
    ['a stored approve', { kind: 'closed', approval: VIEW }, APPROVAL_COPY.approvedAt('15 Dec 2026, 09:00 UTC')],
    ['a stored deny', { kind: 'closed', approval: { ...VIEW, decision: 'deny' } }, APPROVAL_COPY.deniedAt('15 Dec 2026, 09:00 UTC')],
    ['a stored approve with no time', { kind: 'closed', approval: { ...VIEW, decidedAt: null } }, APPROVAL_COPY.approvedNoTime],
    ['a stored deny with no time', { kind: 'closed', approval: { ...VIEW, decision: 'deny', decidedAt: null } }, APPROVAL_COPY.deniedNoTime],
    ['a closed row with no decision', { kind: 'closed', approval: { ...VIEW, decision: null, decidedAt: null, state: 'superseded' } }, APPROVAL_COPY.closed],
    ['a closed answer with no row', { kind: 'closed', approval: null }, APPROVAL_COPY.closedNoRecord],
  ] as const)('a closed result with %s', async (_name, state, copy) => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve(state as DecideState));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(copy)).toBeDefined();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('a failure shows the fixed text and the failure kind, and no tail without failureTail', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'relogin', correlationId: null }));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(APPROVAL_COPY.relogin)).toBeDefined();
    expect(screen.getByTestId('approval-failure').getAttribute('data-failure')).toBe('relogin');
    expect(screen.queryByRole('link')).toBeNull();
  });

  it('a failure shows what failureTail returns, and failureTail gets the failure state', async () => {
    const user = userEvent.setup();
    const tail = vi.fn((state: Extract<DecideState, { kind: 'failure' }>) => <span data-testid="tail">{`${state.failure}:${state.correlationId ?? '-'}`}</span>);
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'unavailable', correlationId: 'corr-1' }), { failureTail: tail });

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(APPROVAL_COPY.unavailable)).toBeDefined();
    expect(screen.getByTestId('tail').textContent).toBe('unavailable:corr-1');
  });

  it('a closed failure with no row shows the no-record text', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'closed', correlationId: null }));

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(APPROVAL_COPY.closedNoRecord)).toBeDefined();
  });
});

describe('DecisionForm focus', () => {
  it('moves the focus to the outcome when a decision replaces the form', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve<DecideState>({ kind: 'recorded', approval: { ...VIEW, decision: 'approve' } }));
    await user.click(screen.getByRole('button', { name: 'Approve' }));
    const outcome = await screen.findByTestId('approval-outcome');
    await waitFor(() => {
      expect(document.activeElement).toBe(outcome);
    });
  });

  it('moves the focus to the failure text', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve<DecideState>({ kind: 'failure', failure: 'unavailable', correlationId: null }));
    await user.click(screen.getByRole('button', { name: 'Deny' }));
    const failure = await screen.findByTestId('approval-failure');
    await waitFor(() => {
      expect(document.activeElement).toBe(failure);
    });
  });

  it('keeps the focus on another control when the user moved there while the request ran', async () => {
    const user = userEvent.setup();
    let release: (state: DecideState) => void = () => undefined;
    const slow = (): Promise<DecideState> =>
      new Promise((resolve) => {
        release = resolve;
      });
    render(
      <>
        <DecisionForm fields={{ token: T }} action={slow} />
        <button type="button">other</button>
      </>,
    );
    await user.click(screen.getByRole('button', { name: 'Approve' }));
    screen.getByRole('button', { name: 'other' }).focus();
    release({ kind: 'recorded', approval: { ...VIEW, decision: 'approve' } });
    const outcome = await screen.findByTestId('approval-outcome');
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'other' }));
    expect(document.activeElement).not.toBe(outcome);
  });
});
