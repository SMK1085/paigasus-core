// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Add organization" dialog. The form sits inside the dialog and reports a success through
// `onCreated`, so the dialog closes. A refused action keeps the dialog open and shows the error.
import type { ReactElement } from 'react';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { ActionState } from '@paigasus/console-core';
import { CreateForm } from '../../app/_components/create-form';
import { CreateOrganizationDialog } from '../../app/(console)/orgs/create-organization-dialog';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs' }));

function zoned(child: ReactElement): ReactElement {
  return (
    <ZoneProvider zone="iam" zones={{ iam: '/iam' }}>
      {child}
    </ZoneProvider>
  );
}

class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;

afterEach(() => {
  cleanup();
});

function stubAction(state: ActionState) {
  return vi.fn<(previous: ActionState, form: FormData) => Promise<ActionState>>(() => Promise.resolve(state));
}

async function fillAndSubmit(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.type(screen.getByLabelText('Slug'), 'acme');
  await user.type(screen.getByLabelText('Name'), 'Acme');
  await user.click(screen.getByRole('button', { name: 'Create' }));
}

describe('CreateOrganizationDialog', () => {
  it('opens from "Add organization" and closes when the action succeeds', async () => {
    const action = stubAction({ ok: true });
    const user = userEvent.setup();
    render(zoned(<CreateOrganizationDialog action={action} />));
    await user.click(screen.getByRole('button', { name: 'Add organization' }));
    expect(screen.getByRole('dialog')).toBeTruthy();
    await fillAndSubmit(user);
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(action).toHaveBeenCalledTimes(1);
  });
});

describe('CreateForm onCreated', () => {
  it('calls onCreated once per successful result and shows the title unless hidden', async () => {
    const onCreated = vi.fn();
    const user = userEvent.setup();
    render(zoned(<CreateForm testId="t" title="Create thing" submitLabel="Create" action={stubAction({ ok: true })} onCreated={onCreated} />));
    expect(screen.getByRole('heading', { name: 'Create thing' })).toBeTruthy();
    await fillAndSubmit(user);
    await waitFor(() => {
      expect(onCreated).toHaveBeenCalledTimes(1);
    });
  });

  it('does not call onCreated for a refused action, and hideTitle drops the heading', async () => {
    const onCreated = vi.fn();
    const user = userEvent.setup();
    const refused = { ok: false, error: { presentation: 'invalid-input', message: 'No', correlationId: null, metadata: {}, transport: { kind: 'http', status: 400 } } } as unknown as ActionState;
    render(zoned(<CreateForm testId="t" title="Create thing" submitLabel="Create" action={stubAction(refused)} onCreated={onCreated} hideTitle />));
    expect(screen.queryByRole('heading', { name: 'Create thing' })).toBeNull();
    await fillAndSubmit(user);
    // FormError renders role="alert" only once the refused result arrives; the t-error wrapper is always there.
    const alert = await screen.findByRole('alert');
    expect(alert.getAttribute('data-presentation')).toBe('invalid-input');
    expect(onCreated).not.toHaveBeenCalled();
  });
});
