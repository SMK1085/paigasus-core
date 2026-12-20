// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The gateway wrapper of the shared decision form (SMA-795, SMA-799): it passes the token field and
// the failure tail. The form itself is tested in @paigasus/ui.
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { ZoneProvider } from '@paigasus/app-shell';
import { APPROVAL_COPY, type DecideState } from '@paigasus/ui';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { GatewayDecisionForm } from '../../app/(approval)/approvals/[token]/decision-form';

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

function renderForm(action: (previous: DecideState, form: FormData) => Promise<DecideState>) {
  return render(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      <GatewayDecisionForm token={T} returnTo={RETURN_TO} action={action} />
    </ZoneProvider>,
  );
}

describe('GatewayDecisionForm', () => {
  it('shows two buttons and the hidden token', () => {
    const { container } = renderForm(() => Promise.resolve(null));

    expect(screen.getByRole('button', { name: 'Approve' })).toBeDefined();
    expect(screen.getByRole('button', { name: 'Deny' })).toBeDefined();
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

  it('the relogin result links back to the approval path', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'relogin', correlationId: null }));

    await user.click(screen.getByRole('button', { name: 'Approve' }));

    expect(await screen.findByText(APPROVAL_COPY.relogin)).toBeDefined();
    const link = screen.getByRole('link', { name: 'Sign in again' });
    expect(link.getAttribute('href')).toContain(`returnTo=${encodeURIComponent(RETURN_TO)}`);
  });

  it('the unavailable result shows the reference', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'unavailable', correlationId: 'corr-1' }));

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(APPROVAL_COPY.unavailable)).toBeDefined();
    expect(screen.getByTestId('correlation-id').textContent).toBe('corr-1');
  });

  it('a failure of another kind shows neither the link nor the reference', async () => {
    const user = userEvent.setup();
    renderForm(() => Promise.resolve({ kind: 'failure', failure: 'forbidden', correlationId: 'corr-2' }));

    await user.click(screen.getByRole('button', { name: 'Deny' }));

    expect(await screen.findByText(APPROVAL_COPY.forbidden)).toBeDefined();
    expect(screen.queryByRole('link')).toBeNull();
    expect(screen.queryByTestId('correlation-id')).toBeNull();
  });
});
