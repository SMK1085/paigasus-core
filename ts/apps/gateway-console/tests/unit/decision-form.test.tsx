// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The decision form (SMA-795, plan Task 5): two submit buttons, both disabled while the action
// runs, and a result that replaces the form.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { ZoneProvider } from '@paigasus/app-shell';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DecisionForm } from '../../app/(approval)/approvals/[token]/decision-form';
import { COPY, type ApprovalView, type DecideState } from '../../app/(approval)/approvals/[token]/state';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));

afterEach(() => {
  cleanup();
});

const T = `v1.${'A'.repeat(43)}.${'b-_'.repeat(14)}c`;
const RETURN_TO = `/gateway/approvals/${T}`;

it('the return path is the approval path', async () => {
  const { approvalPath } = await import('../../lib/agents');
  expect(approvalPath(T)).toBe(RETURN_TO);
});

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

function renderForm(action: (previous: DecideState, form: FormData) => Promise<DecideState>) {
  return render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <DecisionForm token={T} returnTo={RETURN_TO} action={action} />
    </ZoneProvider>,
  );
}

describe('DecisionForm', () => {
  it('shows two buttons and the hidden token', () => {
    const { container } = renderForm(() => Promise.resolve(null));

    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).value).toBe('approve');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Deny' }).value).toBe('deny');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Approve' }).name).toBe('decision');
    expect(container.querySelector<HTMLInputElement>('input[type="hidden"][name="token"]')?.value).toBe(T);
  });

  it('sends the pressed decision and the token to the action', async () => {
    const user = userEvent.setup();
    const action = vi.fn<(previous: DecideState, form: FormData) => Promise<DecideState>>(() => Promise.resolve(null));
    renderForm(action);

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    await waitFor(() => expect(action).toHaveBeenCalledTimes(1));
    const data = action.mock.calls[0]?.[1];
    expect(data?.get('decision')).toBe('deny');
    expect(data?.get('token')).toBe(T);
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
    ['approve', COPY.recordedApprove],
    ['deny', COPY.recordedDeny],
  ] as const)('the %s result replaces the buttons', async (decision, copy) => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'recorded', approval: { ...VIEW, decision } }));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(copy)).toBeDefined();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it.each([
    ['a stored approve', { kind: 'closed', approval: VIEW }, COPY.approvedAt('2026-12-15T09:00:00Z')],
    ['a stored deny', { kind: 'closed', approval: { ...VIEW, decision: 'deny' } }, COPY.deniedAt('2026-12-15T09:00:00Z')],
    ['a stored approve with no time', { kind: 'closed', approval: { ...VIEW, decidedAt: null } }, COPY.approvedNoTime],
    ['a stored deny with no time', { kind: 'closed', approval: { ...VIEW, decision: 'deny', decidedAt: null } }, COPY.deniedNoTime],
    ['a closed row with no decision', { kind: 'closed', approval: { ...VIEW, decision: null, decidedAt: null, state: 'superseded' } }, COPY.closed],
    ['a closed answer with no row', { kind: 'closed', approval: null }, COPY.closedNoRecord],
  ] as const)('a closed result with %s', async (_name, state, copy) => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve(state as DecideState));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(copy)).toBeDefined();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('the relogin result links back to the approval path', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'relogin', correlationId: null }));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(COPY.relogin)).toBeDefined();
    const link = screen.getByRole('link', { name: 'Sign in again' });
    expect(link.getAttribute('href')).toContain(`returnTo=${encodeURIComponent(RETURN_TO)}`);
  });

  it('the unavailable result shows the reference', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'unavailable', correlationId: 'corr-1' }));

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(COPY.unavailable)).toBeDefined();
    expect(screen.getByTestId('correlation-id').textContent).toBe('corr-1');
  });

  it('a closed failure with no row shows the no-record text', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'closed', correlationId: null }));

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(COPY.closedNoRecord)).toBeDefined();
  });
});
